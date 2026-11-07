// No console window in release builds on Windows; it lives in the tray.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod ble;
mod host_page;
mod lan;
mod pairing;
mod platform;
mod protocol;
mod server;
mod tls;

use app::App;
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{Arc, OnceLock},
    time::Duration,
};

const DEFAULT_PORT: u16 = 6776;
const LOCK_PORT: u16 = 47633; // same single-instance port as the original app
const STARTUP_ARG: &str = "--startup-launch";

static APP: OnceLock<Arc<App>> = OnceLock::new();

pub fn quit() -> ! {
    eprintln!("[NexiClick] Shutting down.");
    platform::remove_tray();
    std::process::exit(0)
}

fn show_pairing() {
    if let Some(app) = APP.get() {
        platform::open_url(&app.host_url());
    }
}

/// Ask an already running instance to show its pairing screen. Same tiny protocol as the original.
fn activate_existing() -> bool {
    let Ok(mut s) = TcpStream::connect_timeout(
        &(Ipv4Addr::LOCALHOST, LOCK_PORT).into(),
        Duration::from_millis(1200),
    ) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(1200)));
    if s.write_all(b"SHOW\n").is_err() {
        return false;
    }
    let _ = s.shutdown(std::net::Shutdown::Write);
    let mut resp = String::new();
    let _ = s.take(8).read_to_string(&mut resp);
    resp == "OK\n"
}

fn single_instance_listener(lock: TcpListener) {
    std::thread::spawn(move || {
        for mut s in lock.incoming().flatten() {
            let _ = s.set_read_timeout(Some(Duration::from_millis(1200)));
            let mut req = String::new();
            let _ = (&mut s).take(8).read_to_string(&mut req);
            if req == "SHOW\n" {
                let _ = s.write_all(b"OK\n");
                show_pairing();
            }
        }
    });
}

fn bind_port(base: u16) -> Option<TcpListener> {
    (base..base.saturating_add(20)).find_map(|p| TcpListener::bind((Ipv4Addr::UNSPECIFIED, p)).ok())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let startup_launch = args.iter().any(|a| a == STARTUP_ARG);
    let no_open = args.iter().any(|a| a == "--no-open");

    let Ok(lock) = TcpListener::bind((Ipv4Addr::LOCALHOST, LOCK_PORT)) else {
        if !startup_launch && !activate_existing() {
            eprintln!("[NexiClick] Another process holds the Nexi Click lock but did not respond.");
            std::process::exit(1);
        }
        return; // already running
    };

    let base = std::env::var("NEXI_CLICK_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let Some(listener) = bind_port(base) else {
        eprintln!(
            "[NexiClick] No free port in {base}..{}.",
            base.saturating_add(19)
        );
        std::process::exit(1);
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(base);

    let system_available = platform::init();
    let pairing = pairing::Pairing::load(pairing::state_path());
    tls::init(
        pairing::state_path()
            .as_deref()
            .and_then(std::path::Path::parent),
    );
    let app = Arc::new(App::new(
        port,
        system_available,
        pairing,
        lan::resolve(None),
    ));
    let _ = APP.set(app.clone());

    eprintln!("[NexiClick] Nexi Click ready.");
    eprintln!("[NexiClick]   Controller : {}", app.controller_url());
    eprintln!(
        "[NexiClick]   Pair code  : {}",
        app::lock(&app.pairing).code()
    );

    single_instance_listener(lock);
    {
        let app = app.clone();
        std::thread::spawn(move || server::serve(app, listener));
    }
    ble::start(app.clone());
    {
        let app = app.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(5));
            app.refresh_network();
        });
    }

    if !startup_launch && !no_open {
        show_pairing();
    }

    platform::run_ui(platform::UiHandlers {
        show: Box::new(show_pairing),
        reset: Box::new(|| {
            if let Some(app) = APP.get() {
                app.reset_pairing();
            }
        }),
        quit: Box::new(|| quit()),
    });
}
