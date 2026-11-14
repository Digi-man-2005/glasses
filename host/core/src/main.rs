use glassesd::api;
use glassesd::config::{default_config_dir, Config};
use glassesd::daemon::{CompositorCmd, Connector, Daemon, Platform, TcpConnector};
#[cfg(not(feature = "hardware"))]
use glassesd::daemon::NoHardwareConnector;
use glassesd::display::{StubAudio, StubDisplay};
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
    let cfg_path = args.iter().position(|a| a == "--config").and_then(|i| args.get(i + 1)).map(PathBuf::from).unwrap_or_else(|| default_config_dir().join("glassesd.toml"));
    let cfg = match Config::load(&cfg_path) {
        Ok(c) => c,
        Err(e) => {
            error!("configuration error: {e}");
            std::process::exit(2);
        }
    };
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
    let (daemon, mut comp_rx) = Daemon::new(cfg, Platform { display: Arc::new(StubDisplay), audio: Arc::new(StubAudio), connector });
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
    tokio::select! {
        _ = daemon.run() => {}
        _ = tokio::signal::ctrl_c() => info!("shutting down"),
    }
}
