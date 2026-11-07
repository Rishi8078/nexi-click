//! macOS: the GATT service through CoreBluetooth's peripheral manager, the way WatchPointer's Mac
//! receiver does it. macOS asks once for Bluetooth access (the usage text is in assets/Info.plist,
//! linked into the binary by build.rs).

use super::{Ble, Refused, CHALLENGE, INPUT, SERVICE, STATE};
use crate::app::lock;
use dispatch2::DispatchQueue;
use objc2::{
    define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject},
    AllocAnyThread, DefinedClass,
};
use objc2_core_bluetooth::{
    CBATTError, CBATTRequest, CBAdvertisementDataLocalNameKey, CBAdvertisementDataServiceUUIDsKey,
    CBAttributePermissions, CBCentral, CBCharacteristic, CBCharacteristicProperties,
    CBManagerState, CBMutableCharacteristic, CBMutableService, CBPeripheralManager,
    CBPeripheralManagerConnectionLatency, CBPeripheralManagerDelegate, CBUUID,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSProcessInfo, NSString};
use std::sync::Arc;

/// "88C20001-313A-…", the form CBUUID prints.
fn uuid(u: u128) -> String {
    let h = format!("{u:032X}");
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

fn cbuuid(u: u128) -> Retained<CBUUID> {
    unsafe { CBUUID::UUIDWithString(&NSString::from_str(&uuid(u))) }
}

fn peer(central: &CBCentral) -> String {
    unsafe { central.identifier().UUIDString() }.to_string()
}

fn error(r: Refused) -> CBATTError {
    match r {
        Refused::NotAuthorized => CBATTError::InsufficientAuthorization,
        Refused::Invalid => CBATTError::UnlikelyError,
    }
}

struct Ivars {
    ble: Arc<Ble>,
    service: Retained<CBMutableService>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "NexiClickPeripheral"]
    #[ivars = Ivars]
    struct Peripheral;

    unsafe impl NSObjectProtocol for Peripheral {}

    unsafe impl CBPeripheralManagerDelegate for Peripheral {
        #[unsafe(method(peripheralManagerDidUpdateState:))]
        fn did_update_state(&self, manager: &CBPeripheralManager) {
            if unsafe { manager.state() } != CBManagerState::PoweredOn {
                eprintln!("[NexiClick] Bluetooth is off, or Nexi Click isn't allowed to use it (System Settings › Privacy & Security › Bluetooth).");
                return;
            }
            let host = NSProcessInfo::processInfo().hostName().to_string();
            let name = NSString::from_str(host.trim_end_matches(".local"));
            let services = NSArray::from_retained_slice(&[cbuuid(SERVICE)]);
            let keys = unsafe { [CBAdvertisementDataServiceUUIDsKey, CBAdvertisementDataLocalNameKey] };
            let values: [&AnyObject; 2] = [&services, &name];
            unsafe {
                manager.removeAllServices();
                manager.addService(&self.ivars().service);
                manager.startAdvertising(Some(&NSDictionary::from_slices(&keys, &values)));
            }
            eprintln!("[NexiClick] Bluetooth ready for an Apple Watch");
        }

        #[unsafe(method(peripheralManager:central:didSubscribeToCharacteristic:))]
        fn did_subscribe(&self, manager: &CBPeripheralManager, central: &CBCentral, _c: &CBCharacteristic) {
            // The shortest Bluetooth interval, so pointer samples arrive as often as possible.
            unsafe {
                manager.setDesiredConnectionLatency_forCentral(CBPeripheralManagerConnectionLatency::Low, central)
            };
        }

        /// CoreBluetooth tells a peripheral nothing when a central disconnects; the watch's
        /// subscription to the state ending is the sign its link closed.
        #[unsafe(method(peripheralManager:central:didUnsubscribeFromCharacteristic:))]
        fn did_unsubscribe(&self, _m: &CBPeripheralManager, central: &CBCentral, _c: &CBCharacteristic) {
            self.ivars().ble.disconnected(&peer(central));
        }

        #[unsafe(method(peripheralManager:didReceiveReadRequest:))]
        fn did_receive_read(&self, manager: &CBPeripheralManager, request: &CBATTRequest) {
            let ble = &self.ivars().ble;
            let who = peer(&*unsafe { request.central() });
            let what = unsafe { request.characteristic().UUID().UUIDString() }.to_string();
            let value = if what == uuid(CHALLENGE) {
                Ok(ble.challenge(&who))
            } else if what == uuid(STATE) {
                ble.state(&who)
            } else {
                Err(Refused::Invalid)
            };
            let offset = unsafe { request.offset() };
            let result = match value {
                Ok(v) if offset <= v.len() => {
                    unsafe { request.setValue(Some(&NSData::with_bytes(&v[offset..]))) };
                    CBATTError::Success
                }
                Ok(_) => CBATTError::InvalidOffset,
                Err(r) => error(r),
            };
            unsafe { manager.respondToRequest_withResult(request, result) };
        }

        #[unsafe(method(peripheralManager:didReceiveWriteRequests:))]
        fn did_receive_writes(&self, manager: &CBPeripheralManager, requests: &NSArray<CBATTRequest>) {
            let ble = &self.ivars().ble;
            let mut result = CBATTError::Success;
            for request in requests.iter() {
                let who = peer(&*unsafe { request.central() });
                let data = unsafe { request.value() }.map(|d| d.to_vec()).unwrap_or_default();
                if let Err(r) = ble.write(&who, &data) {
                    result = error(r);
                    break;
                }
            }
            // One answer covers the batch; only a watch that asked for a response gets it.
            if let Some(first) = requests.firstObject() {
                unsafe { manager.respondToRequest_withResult(&first, result) };
            }
        }
    }
);

/// The manager and the state characteristic, for notifications from other threads. They are
/// only ever touched on the manager's own queue.
struct OnQueue(Retained<CBPeripheralManager>, Retained<CBMutableCharacteristic>);
unsafe impl Send for OnQueue {}
unsafe impl Sync for OnQueue {}

fn characteristic(
    id: u128,
    properties: CBCharacteristicProperties,
    permissions: CBAttributePermissions,
) -> Retained<CBMutableCharacteristic> {
    unsafe {
        CBMutableCharacteristic::initWithType_properties_value_permissions(
            CBMutableCharacteristic::alloc(),
            &cbuuid(id),
            properties,
            None,
            permissions,
        )
    }
}

pub fn run(ble: Arc<Ble>) -> Result<(), String> {
    use CBCharacteristicProperties as P;
    let challenge = characteristic(CHALLENGE, P::Read, CBAttributePermissions::Readable);
    let input = characteristic(INPUT, P::Write | P::WriteWithoutResponse, CBAttributePermissions::Writeable);
    let state = characteristic(STATE, P::Read | P::Notify, CBAttributePermissions::Readable);
    let service = unsafe { CBMutableService::initWithType_primary(CBMutableService::alloc(), &cbuuid(SERVICE), true) };
    let all: [&CBCharacteristic; 3] = [&challenge, &input, &state];
    unsafe { service.setCharacteristics(Some(&NSArray::from_slice(&all))) };

    let delegate: Retained<Peripheral> = {
        let this = Peripheral::alloc().set_ivars(Ivars { ble: ble.clone(), service });
        unsafe { msg_send![super(this), init] }
    };
    let queue = DispatchQueue::new("app.nexiclick.bluetooth", None);
    let manager = unsafe {
        CBPeripheralManager::initWithDelegate_queue(
            CBPeripheralManager::alloc(),
            Some(ProtocolObject::from_ref(&*delegate)),
            Some(&queue),
        )
    };
    let shared = Arc::new(OnQueue(manager.clone(), state));
    let q = queue.clone();
    *lock(&ble.notify) = Some(Box::new(move |v| {
        let s = shared.clone();
        q.exec_async(move || unsafe {
            s.0.updateValue_forCharacteristic_onSubscribedCentrals(&NSData::from_vec(v), &s.1, None);
        });
    }));
    // CoreBluetooth calls the delegate on `queue`; this thread just keeps everything alive.
    let _keep = (delegate, manager);
    loop {
        std::thread::park();
    }
}
