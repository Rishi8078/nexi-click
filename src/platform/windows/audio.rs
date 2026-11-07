//! Master volume through Core Audio (`IAudioEndpointVolume`), called directly over COM.
//! Replaces the original long-lived PowerShell process.

use crate::platform::VolumeState;
use std::{
    ffi::c_void,
    ptr::null_mut,
    sync::{
        mpsc::{channel, Sender},
        Mutex, OnceLock,
    },
    time::Duration,
};
use windows_sys::{
    core::{GUID, HRESULT},
    Win32::{
        Media::Audio::MMDeviceEnumerator,
        System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
    },
};

const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
const IID_IAUDIO_ENDPOINT_VOLUME: GUID = GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a);

enum Op {
    Get,
    Set(f64),
    Adjust(f64),
    Mute,
}

static TX: OnceLock<Mutex<Sender<(Op, Sender<Option<VolumeState>>)>>> = OnceLock::new();
static CACHE: Mutex<VolumeState> = Mutex::new(VolumeState {
    available: false,
    level: 0,
    muted: false,
});

/// Slot `i` of a COM object's vtable.
unsafe fn slot(obj: *mut c_void, i: usize) -> *const c_void {
    *(*(obj as *const *const *const c_void)).add(i)
}
unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(slot(obj, 2));
        f(obj);
    }
}

struct Endpoint(*mut c_void);
impl Drop for Endpoint {
    fn drop(&mut self) {
        unsafe { release(self.0) }
    }
}

impl Endpoint {
    /// Re-resolved per call so a newly plugged-in headset is picked up.
    unsafe fn default(enumerator: *mut c_void) -> Option<Endpoint> {
        // IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender, eMultimedia, &device)
        let get: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(slot(enumerator, 4));
        let mut device = null_mut();
        if get(enumerator, 0, 1, &mut device) < 0 || device.is_null() {
            return None;
        }
        // IMMDevice::Activate(IID_IAudioEndpointVolume, CLSCTX_ALL, NULL, &endpoint)
        let activate: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            u32,
            *const c_void,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(slot(device, 3));
        let mut epv = null_mut();
        let hr = activate(
            device,
            &IID_IAUDIO_ENDPOINT_VOLUME,
            CLSCTX_ALL,
            std::ptr::null(),
            &mut epv,
        );
        release(device);
        (hr >= 0 && !epv.is_null()).then_some(Endpoint(epv))
    }

    unsafe fn level(&self) -> Option<f32> {
        let f: unsafe extern "system" fn(*mut c_void, *mut f32) -> HRESULT =
            std::mem::transmute(slot(self.0, 9));
        let mut l = 0.0;
        (f(self.0, &mut l) >= 0).then_some(l)
    }
    unsafe fn set_level(&self, l: f32) {
        let f: unsafe extern "system" fn(*mut c_void, f32, *const GUID) -> HRESULT =
            std::mem::transmute(slot(self.0, 7));
        f(self.0, l.clamp(0.0, 1.0), std::ptr::null());
    }
    unsafe fn muted(&self) -> Option<bool> {
        let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT =
            std::mem::transmute(slot(self.0, 15));
        let mut m = 0;
        (f(self.0, &mut m) >= 0).then_some(m != 0)
    }
    unsafe fn set_muted(&self, m: bool) {
        let f: unsafe extern "system" fn(*mut c_void, i32, *const GUID) -> HRESULT =
            std::mem::transmute(slot(self.0, 14));
        f(self.0, m as i32, std::ptr::null());
    }
}

unsafe fn run(enumerator: *mut c_void, op: Op) -> Option<VolumeState> {
    let ep = Endpoint::default(enumerator)?;
    match op {
        Op::Get => {}
        Op::Set(p) => ep.set_level((p / 100.0) as f32),
        Op::Adjust(d) => ep.set_level(ep.level()? + (d / 100.0) as f32),
        Op::Mute => ep.set_muted(!ep.muted()?),
    }
    Some(VolumeState {
        available: true,
        level: (ep.level()? * 100.0).round() as u8,
        muted: ep.muted()?,
    })
}

pub fn start() {
    let (tx, rx) = channel::<(Op, Sender<Option<VolumeState>>)>();
    if TX.set(Mutex::new(tx)).is_err() {
        return;
    }
    std::thread::spawn(move || unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32);
        let mut enumerator = null_mut();
        let hr = CoCreateInstance(
            &MMDeviceEnumerator,
            null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        );
        if hr < 0 || enumerator.is_null() {
            eprintln!("[NexiClick] Core Audio unavailable (0x{hr:08x}); volume control disabled.");
            return;
        }
        for (op, reply) in rx {
            let state = run(enumerator, op);
            if let Some(s) = state {
                *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = s;
            }
            let _ = reply.send(state);
        }
    });
}

fn call(op: Op) -> VolumeState {
    let (rtx, rrx) = channel();
    let sent = TX
        .get()
        .and_then(|tx| tx.lock().ok())
        .is_some_and(|tx| tx.send((op, rtx)).is_ok());
    if sent {
        if let Ok(Some(s)) = rrx.recv_timeout(Duration::from_millis(750)) {
            return s;
        }
    }
    *CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn volume() -> VolumeState {
    call(Op::Get)
}
pub fn volume_set(p: f64) {
    call(Op::Set(p.clamp(0.0, 100.0)));
}
pub fn volume_adjust(d: f64) {
    call(Op::Adjust(d));
}
pub fn volume_toggle_mute() {
    call(Op::Mute);
}
