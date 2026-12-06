use clap::Parser;
use device_crash::{CrashDir, install_panic_hook};
use device_daemon::{
    BacklightOutput, DEVICE_DAEMON_VERSION, DaemonConfig, DeviceDaemon, LoggingBacklight, RamLog,
    SysfsBacklight,
};
use device_watchdog::Supervisor;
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
    /// Address to listen on for the Tray app. Loopback (for the Simulator)
    /// unless `--tray-interface` is given, then every address on the
    /// Device port.
    #[arg(long)]
    tray_address: Option<SocketAddr>,

    /// Name of the network interface to listen on for the Tray app, and on
    /// no other: the USB network of the Device (Linux only). Nothing on any
    /// other interface can reach the Device daemon.
    #[arg(long)]
    tray_interface: Option<String>,

    /// The display's backlight in sysfs, `/sys/class/backlight/backlight` on
    /// the Device. Without it the backlight is only logged, as for the
    /// Simulator.
    #[arg(long)]
    backlight: Option<PathBuf>,

    /// Loopback address to listen on for the Device app.
    #[arg(long, default_value_t = SocketAddr::from((Ipv4Addr::LOCALHOST, protocol::LOCAL_APP_PORT)))]
    app_address: SocketAddr,

    /// Folder for crash reports, which survive a reboot (the logs do not: they
    /// are kept in RAM). Without it a panic leaves no report. At most five
    /// small files are kept.
    #[arg(long)]
    crash_dir: Option<PathBuf>,
}

impl Args {
    /// Where the Tray app connects: what was asked for, else every address
    /// of the interface on the Device port, else loopback.
    fn tray_address(&self) -> SocketAddr {
        self.tray_address.unwrap_or_else(|| {
            let ip = if self.tray_interface.is_some() {
                Ipv4Addr::UNSPECIFIED
            } else {
                Ipv4Addr::LOCALHOST
            };
            SocketAddr::from((ip, protocol::DEVICE_PORT))
        })
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    // One thread, see `device_daemon::runtime`.
    match device_daemon::runtime() {
        Ok(runtime) => runtime.block_on(serve(args)),
        Err(error) => {
            eprintln!("cannot start the runtime: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(args: Args) -> ExitCode {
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
        tray_address: args.tray_address(),
        tray_interface: args.tray_interface.clone(),
        app_address: args.app_address,
    };
    let backlight: Arc<dyn BacklightOutput> = match &args.backlight {
        Some(dir) => Arc::new(SysfsBacklight::new(dir)),
        None => Arc::new(LoggingBacklight),
    };
    let daemon = match DeviceDaemon::bind_with(&config, backlight).await {
        Ok(daemon) => daemon
            .with_logs(ram_log, crashes)
            .with_supervisor(Supervisor::from_environment()),
        Err(error) => {
            tracing::error!(%error, ?config, "cannot listen");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(
        version = %DEVICE_DAEMON_VERSION,
        tray_address = %config.tray_address,
        tray_interface = ?config.tray_interface,
        app_address = %config.app_address,
        "Device daemon listening"
    );

    tokio::select! {
        () = daemon.run() => ExitCode::SUCCESS,
        _ = tokio::signal::ctrl_c() => ExitCode::SUCCESS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(arguments: &[&str]) -> Args {
        Args::try_parse_from(std::iter::once("device-daemon").chain(arguments.iter().copied()))
            .expect("arguments that parse")
    }

    fn address(text: &str) -> SocketAddr {
        text.parse().expect("a socket address")
    }

    #[test]
    fn by_default_the_tray_app_connects_over_loopback() {
        assert_eq!(args(&[]).tray_address(), address("127.0.0.1:47800"));
        assert_eq!(args(&[]).tray_interface, None);
    }

    #[test]
    fn a_tray_interface_listens_on_every_address_of_it_on_the_device_port() {
        let args = args(&["--tray-interface", "usb0"]);

        assert_eq!(args.tray_address(), address("0.0.0.0:47800"));
        assert_eq!(args.tray_interface.as_deref(), Some("usb0"));
    }

    #[test]
    fn a_tray_address_given_with_an_interface_is_kept() {
        let args = args(&[
            "--tray-interface",
            "usb0",
            "--tray-address",
            "10.42.1.2:5000",
        ]);

        assert_eq!(args.tray_address(), address("10.42.1.2:5000"));
    }

    #[test]
    fn a_tray_address_alone_still_listens_there() {
        assert_eq!(
            args(&["--tray-address", "127.0.0.1:0"]).tray_address(),
            address("127.0.0.1:0")
        );
    }
}
