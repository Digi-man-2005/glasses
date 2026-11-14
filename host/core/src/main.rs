use glassesd::api;
use glassesd::config::{default_config_dir, Config};
use glassesd::daemon::{CompositorCmd, Connector, Daemon, Platform, TcpConnector};
#[cfg(not(feature = "hardware"))]
use glassesd::daemon::NoHardwareConnector;
use glassesd::display::{DisplayBackend, DisplayManager, SimConfig, SimDisplay, StubAudio, StubDisplay};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{error, info};

#[tokio::main]
async fn main() {
    let json_logs = std::env::args().any(|a| a == "--json-logs");
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    if json_logs {
        tracing_subscriber::fmt().json().with_env_filter(filter).init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("glassesd {}", glasses_proto::version_string());
        return;
    }
    let cfg_path = args.iter().position(|a| a == "--config").and_then(|i| args.get(i + 1)).map(PathBuf::from).unwrap_or_else(|| default_config_dir().join("glassesd.toml"));
    let cfg = match Config::load(&cfg_path) {
        Ok(c) => c,
        Err(e) => {
            error!("configuration error: {e}");
            std::process::exit(2);
        }
    };
    // read-only: show what the OS reports, so you can see what the daemon would (not) touch
    if args.iter().any(|a| a == "--list-displays") {
        let b = glassesd::display::os::platform_backend();
        match b.list() {
            Ok(list) => {
                println!("backend: {}   (the daemon only ever changes a display matching device.edid_name = {:?}; built-in displays are never matched)", b.name(), cfg.device.edid_name);
                for d in list {
                    println!("{}  {:<28} {}{}  current {}", d.id, d.name, if d.builtin { "built-in " } else { "" }, "", d.current.label());
                    if let Ok(modes) = b.modes(&d.id) {
                        println!("    modes: {}", modes.iter().map(|m| m.label()).collect::<Vec<_>>().join(" "));
                    }
                }
            }
            Err(e) => eprintln!("cannot list displays: {e}"),
        }
        return;
    }
    // recovery: put back a display mode a previous (crashed/killed) run left behind
    if args.iter().any(|a| a == "--restore-display") {
        let journal = cfg.dir().join("display_restore.json");
        match DisplayManager::recover(&journal) {
            Ok(Some(r)) => println!("restored {} to {}", r.display_id, r.original.label()),
            Ok(None) => println!("nothing to restore (no journal at {})", journal.display()),
            Err(e) => {
                eprintln!("could not restore: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let token_path = cfg.api.token_file.clone().unwrap_or_else(|| cfg.dir().join("token"));
    let token = match api::load_or_create_token(&token_path) {
        Ok(t) => t,
        Err(e) => {
            error!("cannot create API token at {}: {e}", token_path.display());
            std::process::exit(2);
        }
    };
    let connector: Arc<dyn Connector> = match &cfg.device.sim_addr {
        Some(a) => Arc::new(TcpConnector(a.clone())),
        #[cfg(feature = "hardware")]
        None => Arc::new(glassesd::usb::UsbConnector { vid: cfg.device.usb_vid, pid: cfg.device.usb_pid }),
        #[cfg(not(feature = "hardware"))]
        None => Arc::new(NoHardwareConnector),
    };
    #[cfg(feature = "hardware")]
    let hid = (cfg.device.sim_addr.is_none()).then(|| (cfg.device.usb_vid, cfg.device.usb_pid));
    let port = cfg.api.port;
    let display: Arc<dyn DisplayBackend> = match cfg.display.backend.as_deref().unwrap_or("os") {
        "os" => Arc::from(glassesd::display::os::platform_backend()),
        "none" => Arc::new(StubDisplay),
        "sim" => Arc::new(SimDisplay::memory(SimConfig::default())),
        other => match other.strip_prefix("sim:") {
            Some(path) => {
                // a file-backed simulated display, created on first use
                if !std::path::Path::new(path).exists() {
                    let _ = SimDisplay::create_file(path, SimConfig::default());
                }
                Arc::new(SimDisplay::file(path))
            }
            None => {
                error!("display.backend must be \"os\", \"none\", \"sim\" or \"sim:<file>\" (got {other:?})");
                std::process::exit(2);
            }
        },
    };
    let (daemon, mut comp_rx) = Daemon::new(cfg, Platform { display, audio: Arc::new(StubAudio), connector });
    daemon.install_panic_restore();
    #[cfg(feature = "hardware")]
    if let Some((vid, pid)) = hid {
        // Orientation arrives over HID on hardware; restart the reader after unplug/replug.
        let d = daemon.clone();
        tokio::spawn(async move {
            loop {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let h = glassesd::usb::HidImuSource { vid, pid }.run(tx);
                while let Some(s) = rx.recv().await {
                    d.feed_imu(s);
                }
                let _ = tokio::task::spawn_blocking(move || h.join()).await;
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
    }
    // M1: the compositor is a later milestone; drain and log its command stream.
    tokio::spawn(async move {
        while let Some(c) = comp_rx.recv().await {
            if !matches!(c, CompositorCmd::Orientation(_)) {
                tracing::debug!(?c, "compositor cmd");
            }
        }
    });
    if let Err(e) = api::serve(daemon.clone(), port, token).await {
        error!("cannot bind API on 127.0.0.1:{port}: {e}");
        std::process::exit(2);
    }
    info!(token_file = %token_path.display(), "glassesd started");
    // Ctrl-C and SIGTERM both shut down in order: release the glasses, put the display back
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    #[cfg(unix)]
    let term_fut = async {
        match term.as_mut() {
            Some(t) => {
                t.recv().await;
            }
            None => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term_fut = std::future::pending::<()>();
    tokio::select! {
        _ = daemon.run() => {}
        _ = tokio::signal::ctrl_c() => info!("shutting down"),
        _ = term_fut => info!("terminated: shutting down"),
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), daemon.shutdown()).await;
}
