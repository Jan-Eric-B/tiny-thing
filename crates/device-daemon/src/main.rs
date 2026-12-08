use app_package::TrustedKeys;
use clap::Parser;
use clap::ValueEnum;
use device_crash::{CrashDir, install_panic_hook};
use device_daemon::os_update::{FwEnv, HistoryFolder};
use device_daemon::{
    AppDir, AppSupervisor, AppUpdateConfig, BacklightOutput, DEVICE_DAEMON_VERSION, DaemonConfig,
    DeviceDaemon, LoggingBacklight, NoRebooter, NoSupervisor, OsUpdateConfig, RamLog, Rebooter,
    SlotDevices, SysfsBacklight, SystemdRebooter, SystemdSupervisor,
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

    /// The Device app's folder on the app partition (`/opt/tinything` on the
    /// Device), where App updates are installed beside the current Device
    /// app. Without it every App update is refused as unsupported (the
    /// Simulator). Needs `--app-supervisor`.
    #[arg(long, requires = "app_supervisor")]
    app_dir: Option<PathBuf>,

    /// The Device app built into TinyThing OS, which runs while no App update
    /// is installed and is the last step of a rollback.
    #[arg(long, default_value = "/usr/lib/tinything/device-app")]
    builtin_app: PathBuf,

    /// Folder of the Device update keys to trust: every `*.pub` file in it,
    /// for App and OS updates alike. Without it, or with no key in it, every
    /// App and OS update is refused.
    #[arg(long)]
    update_keys: Option<PathBuf>,

    /// Who starts the Device app again after an App update switched it:
    /// `systemd` (its unit `tinything-app`, on the Device) or `none` (started
    /// by hand, the Simulator). No default: with `none` on the Device every
    /// App update would be installed, never started, and rolled back.
    #[arg(long, value_enum)]
    app_supervisor: Option<AppSupervisorKind>,

    /// Folder of the OS update history on the data partition, which both
    /// Slots share (`/var/lib/tinything/os` on the Device). Turns OS updates
    /// on: the Slots' partitions by their GPT label, the booted Slot from
    /// `/proc/cmdline` and the root mounted at `/`, the boot environment
    /// through `fw_printenv` and `fw_setenv` (`/etc/fw_env.config`). Without
    /// it every OS update is refused as unsupported (the Simulator). Needs
    /// `--rebooter`.
    #[arg(long, requires = "rebooter")]
    os_updates: Option<PathBuf>,

    /// Who reboots the Device once an OS update has switched Slots:
    /// `systemd` (`systemctl reboot`, on the Device) or `none` (rebooted by
    /// hand). No default: with `none` on the Device an OS update would wait
    /// for the next power cycle, and the Tray app for it.
    #[arg(long, value_enum)]
    rebooter: Option<RebooterKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum AppSupervisorKind {
    Systemd,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum RebooterKind {
    Systemd,
    None,
}

impl Args {
    /// How App updates are applied, if at all (`--app-dir`). Trusts no key
    /// when the key folder cannot be read (logged).
    fn app_updates(&self, crashes: Option<&CrashDir>) -> Option<AppUpdateConfig> {
        let app_dir = self.app_dir.as_ref()?;
        let trusted_keys = self.trusted_keys();
        let supervisor: Arc<dyn AppSupervisor> = match self.app_supervisor? {
            AppSupervisorKind::Systemd => Arc::new(SystemdSupervisor::default()),
            AppSupervisorKind::None => Arc::new(NoSupervisor),
        };
        let mut config = AppUpdateConfig::new(
            AppDir::new(app_dir, &self.builtin_app),
            trusted_keys,
            supervisor,
        );
        config.crashes = crashes.cloned();
        Some(config)
    }

    /// How OS updates are applied, if at all (`--os-updates`): on the
    /// Device's Slots and boot environment. Trusts no key when the key folder
    /// cannot be read (logged).
    fn os_updates(&self) -> Option<OsUpdateConfig> {
        let history_folder = self.os_updates.as_ref()?;
        let rebooter: Arc<dyn Rebooter> = match self.rebooter? {
            RebooterKind::Systemd => Arc::new(SystemdRebooter::default()),
            RebooterKind::None => Arc::new(NoRebooter),
        };
        Some(OsUpdateConfig {
            slots: SlotDevices::device(),
            boot_env: Arc::new(FwEnv::new()),
            history: Arc::new(HistoryFolder::new(history_folder)),
            trusted_keys: self.trusted_keys(),
            rebooter,
            os_release: PathBuf::from("/etc/os-release"),
        })
    }

    /// The Device update keys (`--update-keys`); none when the folder cannot
    /// be read (logged).
    fn trusted_keys(&self) -> TrustedKeys {
        match &self.update_keys {
            Some(folder) => TrustedKeys::load(folder).unwrap_or_else(|error| {
                tracing::error!(%error, "cannot read the Device update keys; trusting none");
                TrustedKeys::none()
            }),
            None => TrustedKeys::none(),
        }
    }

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
    // App updates get their folder ready once the Device daemon serves, off
    // its thread: a slow app partition must not hold up the Tray app or the
    // start reported to systemd (ADR-0004). A folder that cannot be used
    // refuses App updates, and the Device daemon serves on.
    let app_updates = args.app_updates(crashes.as_ref());
    // The same for OS updates: the boot environment and the Slots are read
    // off its thread once it serves.
    let os_updates = args.os_updates();
    let daemon = match DeviceDaemon::bind_with(&config, backlight).await {
        Ok(daemon) => {
            let daemon = daemon
                .with_logs(ram_log, crashes)
                .with_supervisor(Supervisor::from_environment());
            let daemon = match app_updates {
                Some(app_config) => daemon.with_app_updates(app_config),
                None => daemon,
            };
            match os_updates {
                Some(os_config) => daemon.with_os_updates(os_config),
                None => daemon,
            }
        }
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
    use std::path::Path;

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
    fn by_default_app_updates_are_off() {
        let args = args(&[]);

        assert!(args.app_updates(None).is_none());
        assert_eq!(args.app_supervisor, None);
    }

    #[test]
    fn an_app_dir_without_a_supervisor_is_refused() {
        let parsed = Args::try_parse_from(["device-daemon", "--app-dir", "/opt/tinything"]);

        assert_eq!(
            parsed.expect_err("an error").kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn an_app_dir_turns_app_updates_on_with_the_built_in_copy_of_the_os() {
        let config = args(&["--app-dir", "/opt/tinything", "--app-supervisor", "none"])
            .app_updates(None)
            .expect("App updates");

        assert_eq!(config.app_dir.root(), Path::new("/opt/tinything"));
        assert_eq!(
            config.app_dir.current_program(),
            Path::new("/usr/lib/tinything/device-app")
        );
        assert!(config.trusted_keys.is_empty());
    }

    #[test]
    fn the_device_names_its_keys_and_systemd() {
        let args = args(&[
            "--app-dir",
            "/opt/tinything",
            "--update-keys",
            "/usr/share/tinything/update-keys",
            "--app-supervisor",
            "systemd",
        ]);

        assert_eq!(args.app_supervisor, Some(AppSupervisorKind::Systemd));
        assert_eq!(
            args.update_keys.as_deref(),
            Some(Path::new("/usr/share/tinything/update-keys"))
        );
    }

    #[test]
    fn by_default_os_updates_are_off() {
        let args = args(&[]);

        assert!(args.os_updates().is_none());
        assert_eq!(args.rebooter, None);
    }

    #[test]
    fn os_updates_without_a_rebooter_are_refused() {
        let parsed =
            Args::try_parse_from(["device-daemon", "--os-updates", "/var/lib/tinything/os"]);

        assert_eq!(
            parsed.expect_err("an error").kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn os_updates_use_the_devices_slots_and_the_history_folder() {
        let config = args(&[
            "--os-updates",
            "/var/lib/tinything/os",
            "--rebooter",
            "systemd",
        ])
        .os_updates()
        .expect("OS updates");

        assert_eq!(config.slots, SlotDevices::device());
        assert_eq!(
            format!("{:?}", config.history),
            format!("{:?}", HistoryFolder::new("/var/lib/tinything/os"))
        );
        assert!(config.trusted_keys.is_empty());
    }

    #[test]
    fn a_tray_address_alone_still_listens_there() {
        assert_eq!(
            args(&["--tray-address", "127.0.0.1:0"]).tray_address(),
            address("127.0.0.1:0")
        );
    }
}
