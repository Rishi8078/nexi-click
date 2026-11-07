//! Windows: the GATT service through WinRT's GattServiceProvider. Needs a Bluetooth adapter that
//! can act as a peripheral (most built-in ones from the last several years can).

use super::{Ble, Refused, CHALLENGE, INPUT, SERVICE, STATE};
use crate::app::lock;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use windows::{
    core::{Error, Ref, Result, GUID, HRESULT},
    Devices::Bluetooth::{
        BluetoothAdapter, BluetoothError,
        GenericAttributeProfile::{
            GattCharacteristicProperties, GattLocalCharacteristic,
            GattLocalCharacteristicParameters, GattLocalService, GattProtectionLevel,
            GattProtocolError, GattReadRequestedEventArgs, GattServiceProvider,
            GattServiceProviderAdvertisingParameters, GattSession, GattSessionStatus,
            GattSessionStatusChangedEventArgs, GattWriteOption, GattWriteRequestedEventArgs,
        },
    },
    Foundation::TypedEventHandler,
    Storage::Streams::{DataReader, DataWriter, IBuffer},
};

/// Open sessions by peer, kept so their "closed" events keep arriving.
type Sessions = Arc<Mutex<HashMap<String, GattSession>>>;

fn failed(what: &str) -> Error {
    Error::new(HRESULT(0x8000_4005_u32 as i32), what) // E_FAIL
}

fn buffer(v: &[u8]) -> Result<IBuffer> {
    let w = DataWriter::new()?;
    w.WriteBytes(v)?;
    w.DetachBuffer()
}

fn code(r: Refused) -> Result<u8> {
    match r {
        Refused::NotAuthorized => GattProtocolError::InsufficientAuthorization(),
        Refused::Invalid => GattProtocolError::UnlikelyError(),
    }
}

/// The peer behind a session. The first time a peer shows up, its session's "closed" event is
/// hooked up, so it has to sign in again next time and drops held buttons.
fn peer(session: &GattSession, ble: &Arc<Ble>, sessions: &Sessions) -> Result<String> {
    let id = session.DeviceId()?.Id()?.to_string();
    let mut open = lock(sessions);
    if !open.contains_key(&id) {
        let (ble, all, key) = (ble.clone(), sessions.clone(), id.clone());
        session.SessionStatusChanged(&TypedEventHandler::new(
            move |_, args: Ref<GattSessionStatusChangedEventArgs>| {
                if args.ok()?.Status()? == GattSessionStatus::Closed {
                    lock(&all).remove(&key);
                    ble.disconnected(&key);
                }
                Ok(())
            },
        ))?;
        open.insert(id.clone(), session.clone());
    }
    Ok(id)
}

fn characteristic(
    service: &GattLocalService,
    id: u128,
    properties: GattCharacteristicProperties,
) -> Result<GattLocalCharacteristic> {
    let p = GattLocalCharacteristicParameters::new()?;
    p.SetCharacteristicProperties(properties)?;
    p.SetReadProtectionLevel(GattProtectionLevel::Plain)?;
    p.SetWriteProtectionLevel(GattProtectionLevel::Plain)?;
    let r = service.CreateCharacteristicAsync(GUID::from_u128(id), &p)?.join()?;
    if r.Error()? != BluetoothError::Success {
        return Err(failed("couldn't add a Bluetooth characteristic"));
    }
    r.Characteristic()
}

pub fn run(ble: Arc<Ble>) -> std::result::Result<(), String> {
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    // WinRT needs COM on this thread.
    unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as _) };
    let adapter = BluetoothAdapter::GetDefaultAsync().and_then(|a| a.join());
    match adapter.and_then(|a| a.IsPeripheralRoleSupported()) {
        Ok(true) => {}
        Ok(false) => return Err("this Bluetooth adapter can't act as a peripheral".into()),
        Err(e) => return Err(format!("no Bluetooth adapter: {e}")),
    }
    serve(ble).map_err(|e| e.to_string())
}

fn serve(ble: Arc<Ble>) -> Result<()> {
    use GattCharacteristicProperties as P;
    let made = GattServiceProvider::CreateAsync(GUID::from_u128(SERVICE))?.join()?;
    if made.Error()? != BluetoothError::Success {
        return Err(failed("couldn't create the Bluetooth service"));
    }
    let provider = made.ServiceProvider()?;
    let service = provider.Service()?;
    let challenge = characteristic(&service, CHALLENGE, P::Read)?;
    let input = characteristic(&service, INPUT, P::Write | P::WriteWithoutResponse)?;
    let state = characteristic(&service, STATE, P::Read | P::Notify)?;
    let sessions: Sessions = Arc::default();

    for (c, which) in [(&challenge, CHALLENGE), (&state, STATE)] {
        let (ble, sessions) = (ble.clone(), sessions.clone());
        c.ReadRequested(&TypedEventHandler::new(
            move |_, args: Ref<GattReadRequestedEventArgs>| {
                let args = args.ok()?;
                let deferral = args.GetDeferral()?;
                let who = peer(&args.Session()?, &ble, &sessions)?;
                let request = args.GetRequestAsync()?.join()?;
                let value = if which == CHALLENGE {
                    Ok(ble.challenge(&who))
                } else {
                    ble.state(&who)
                };
                match value {
                    Ok(v) => {
                        let from = (request.Offset()? as usize).min(v.len());
                        request.RespondWithValue(&buffer(&v[from..])?)?
                    }
                    Err(r) => request.RespondWithProtocolError(code(r)?)?,
                }
                deferral.Complete()
            },
        ))?;
    }

    let (b, s) = (ble.clone(), sessions.clone());
    input.WriteRequested(&TypedEventHandler::new(
        move |_, args: Ref<GattWriteRequestedEventArgs>| {
            let args = args.ok()?;
            let deferral = args.GetDeferral()?;
            let who = peer(&args.Session()?, &b, &s)?;
            let request = args.GetRequestAsync()?.join()?;
            let reader = DataReader::FromBuffer(&request.Value()?)?;
            let mut data = vec![0; reader.UnconsumedBufferLength()? as usize];
            reader.ReadBytes(&mut data)?;
            let result = b.write(&who, &data);
            if request.Option()? == GattWriteOption::WriteWithResponse {
                match result {
                    Ok(()) => request.Respond()?,
                    Err(r) => request.RespondWithProtocolError(code(r)?)?,
                }
            }
            deferral.Complete()
        },
    ))?;

    let notify_on = state.clone();
    *lock(&ble.notify) = Some(Box::new(move |v| {
        if let Ok(b) = buffer(&v) {
            let _ = notify_on.NotifyValueAsync(&b);
        }
    }));

    let params = GattServiceProviderAdvertisingParameters::new()?;
    params.SetIsConnectable(true)?;
    params.SetIsDiscoverable(true)?;
    provider.StartAdvertisingWithParameters(&params)?;
    eprintln!("[NexiClick] Bluetooth ready for an Apple Watch");
    // WinRT calls the handlers on its own threads; this one just keeps everything alive.
    let _keep = (provider, challenge, input, state);
    loop {
        std::thread::park();
    }
}
