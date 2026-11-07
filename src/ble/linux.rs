//! Linux: the GATT service through BlueZ (bluetoothd), with BlueR on a small tokio runtime of its
//! own. `NEXI_CLICK_BT_ADAPTER` picks an adapter (hci0, hci1…); otherwise BlueZ's default.

use super::{Ble, Refused, CHALLENGE, INPUT, SERVICE, STATE};
use crate::app::lock;
use bluer::{
    adv::{Advertisement, Feature},
    gatt::local::{
        Application, Characteristic, CharacteristicNotifier, CharacteristicNotify,
        CharacteristicNotifyMethod, CharacteristicRead, CharacteristicWrite,
        CharacteristicWriteMethod, ReqError, Service,
    },
    Adapter, Address, DeviceEvent, DeviceProperty, Uuid,
};
use futures::{FutureExt, StreamExt};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

pub fn run(ble: Arc<Ble>) -> Result<(), String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(serve(ble))
        .map_err(|e| e.to_string())
}

fn refused(r: Refused) -> ReqError {
    match r {
        Refused::NotAuthorized => ReqError::NotAuthorized,
        Refused::Invalid => ReqError::Failed,
    }
}

/// Tells `ble` when a peer's link closes, so it has to sign in again and drops held buttons.
/// BlueZ only reports this per device, so each peer gets a watcher the first time it shows up.
fn watch(adapter: &Adapter, addr: Address, ble: &Arc<Ble>, watching: &Arc<Mutex<HashSet<Address>>>) {
    if !lock(watching).insert(addr) {
        return;
    }
    let (ble, watching) = (ble.clone(), watching.clone());
    let device = adapter.device(addr);
    tokio::spawn(async move {
        if let Ok(events) = async { device?.events().await }.await {
            futures::pin_mut!(events);
            while let Some(e) = events.next().await {
                if let DeviceEvent::PropertyChanged(DeviceProperty::Connected(false)) = e {
                    break;
                }
            }
        }
        ble.disconnected(&addr.to_string());
        lock(&watching).remove(&addr);
    });
}

async fn serve(ble: Arc<Ble>) -> bluer::Result<()> {
    let session = bluer::Session::new().await?;
    let adapter = match std::env::var("NEXI_CLICK_BT_ADAPTER") {
        Ok(name) => session.adapter(&name)?,
        Err(_) => session.default_adapter().await?,
    };
    adapter.set_powered(true).await?;

    // Notifications go out through whichever watch subscribed last (BlueZ sends them to all).
    let notifier: Arc<tokio::sync::Mutex<Option<CharacteristicNotifier>>> = Arc::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    *lock(&ble.notify) = Some(Box::new(move |v| {
        let _ = tx.send(v);
    }));
    let out = notifier.clone();
    tokio::spawn(async move {
        while let Some(v) = rx.recv().await {
            if let Some(n) = out.lock().await.as_mut() {
                let _ = n.notify(v).await;
            }
        }
    });

    let watching: Arc<Mutex<HashSet<Address>>> = Arc::default();
    let (b1, b2, b3) = (ble.clone(), ble.clone(), ble.clone());
    let (a1, w1) = (adapter.clone(), watching.clone());
    let app = Application {
        services: vec![Service {
            uuid: Uuid::from_u128(SERVICE),
            primary: true,
            characteristics: vec![
                Characteristic {
                    uuid: Uuid::from_u128(CHALLENGE),
                    read: Some(CharacteristicRead {
                        read: true,
                        fun: Box::new(move |req| {
                            watch(&a1, req.device_address, &b1, &w1);
                            let c = b1.challenge(&req.device_address.to_string());
                            async move { Ok(c) }.boxed()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                Characteristic {
                    uuid: Uuid::from_u128(INPUT),
                    write: Some(CharacteristicWrite {
                        write: true,
                        write_without_response: true,
                        method: CharacteristicWriteMethod::Fun(Box::new(move |value, req| {
                            let r = b2.write(&req.device_address.to_string(), &value);
                            async move { r.map_err(refused) }.boxed()
                        })),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                Characteristic {
                    uuid: Uuid::from_u128(STATE),
                    read: Some(CharacteristicRead {
                        read: true,
                        fun: Box::new(move |req| {
                            let r = b3.state(&req.device_address.to_string());
                            async move { r.map_err(refused) }.boxed()
                        }),
                        ..Default::default()
                    }),
                    notify: Some(CharacteristicNotify {
                        notify: true,
                        method: CharacteristicNotifyMethod::Fun(Box::new(move |n| {
                            let slot = notifier.clone();
                            async move { *slot.lock().await = Some(n) }.boxed()
                        })),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    let _app = adapter.serve_gatt_application(app).await?;
    let _adv = adapter
        .advertise(Advertisement {
            service_uuids: [Uuid::from_u128(SERVICE)].into(),
            discoverable: Some(true),
            // The computer's Bluetooth name; BlueZ shortens it to fit beside the 128-bit service ID.
            system_includes: [Feature::LocalName].into(),
            ..Default::default()
        })
        .await?;
    eprintln!(
        "[NexiClick] Bluetooth ready for an Apple Watch ({})",
        adapter.name()
    );
    std::future::pending::<()>().await;
    Ok(())
}
