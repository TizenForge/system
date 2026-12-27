//! The DRM service as a program for a TV that cannot start the service app, for example with Tizen 3.0. Root starts it:
//! `tizenforge-system-drm-server <prefix> <folder of the installed apps>`. It writes its log to stderr and runs until a signal.
use std::time::{Duration, Instant};
use tizenforge_system_drm_server::{Clients, Server, supported};

struct Stderr(Instant);

impl log::Log for Stderr {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        eprintln!("{:.3} {} {}", self.0.elapsed().as_secs_f32(), record.level(), record.args());
    }

    fn flush(&self) {}
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _ = log::set_boxed_logger(Box::new(Stderr(Instant::now())));
    log::set_max_level(log::LevelFilter::Info);
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [prefix, apps] = arguments.as_slice() else { return Err("expected <prefix> <folder of the installed apps>".into()) };
    log::info!("system-drm: Widevine is supported: {:?}", supported(b"com.widevine.alpha"));
    let _server = Server::start(prefix, Clients::new(prefix, apps.into()))?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}
