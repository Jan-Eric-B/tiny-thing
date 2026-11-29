use clap::Parser;
use device_crash::{CrashDir, install_panic_hook};
use device_daemon::{DEVICE_DAEMON_VERSION, DaemonConfig, DeviceDaemon, LoggingBacklight, RamLog};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The always-running TinyThing background program on the Device.
#[derive(Debug, Parser)]
#[command(version)]
struct Args {
    /// Address to listen on for the Tray app: the USB network interface on a
    /// real Device, loopback for the Simulator.
    #[arg(long, default_value_t = SocketAddr::from((Ipv4Addr::LOCALHOST, protocol::DEVICE_PORT)))]
    tray_address: SocketAddr,

    /// Loopback address to listen on for the Device app.
    #[arg(long, default_value_t = SocketAddr::from((Ipv4Addr::LOCALHOST, protocol::LOCAL_APP_PORT)))]
    app_address: SocketAddr,

    /// Folder for crash reports, which survive a reboot (the logs do not: they
    /// are kept in RAM). Without it a panic leaves no report. At most five
    /// small files are kept.
    #[arg(long)]
    crash_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    // Logs go to the output and into a ring in RAM (at most 8 MiB), which
    // Save diagnostics fetches over the connection.
    let ram_log = RamLog::new();
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer())
        .with(ram_log.layer())
        .init();
    let crashes = args.crash_dir.clone().map(CrashDir::new);
    if let Some(crashes) = &crashes {
        install_panic_hook(crashes.clone(), "device-daemon", env!("CARGO_PKG_VERSION"));
    }

    let config = DaemonConfig {
        tray_address: args.tray_address,
        app_address: args.app_address,
    };
    // Ticket 12 replaces this with the display's backlight in sysfs.
    let backlight = Arc::new(LoggingBacklight);
    let daemon = match DeviceDaemon::bind_with(&config, backlight).await {
        Ok(daemon) => daemon.with_logs(ram_log, crashes),
        Err(error) => {
            tracing::error!(%error, ?config, "cannot listen");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(
        version = %DEVICE_DAEMON_VERSION,
        tray_address = %config.tray_address,
        app_address = %config.app_address,
        "Device daemon listening"
    );

    tokio::select! {
        () = daemon.run() => ExitCode::SUCCESS,
        _ = tokio::signal::ctrl_c() => ExitCode::SUCCESS,
    }
}
