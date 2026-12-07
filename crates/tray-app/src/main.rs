//! The Tray app: the Tray core with the Tauri shell and the platform
//! adapters. Windows only so far; Linux and macOS follow behind the same
//! interfaces.

// A release build starts without a console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod bundled_app;
#[cfg(windows)]
mod bundled_os;
#[cfg(all(windows, test))]
mod command_names;
#[cfg(windows)]
mod commands;
#[cfg(windows)]
mod connection_icon;
#[cfg(windows)]
mod diagnostics;
#[cfg(windows)]
mod forwarding;
#[cfg(windows)]
mod guidance_words;
#[cfg(windows)]
mod logging;
#[cfg(windows)]
mod retry;
#[cfg(windows)]
mod self_update;
#[cfg(windows)]
mod settings_store;
#[cfg(windows)]
mod settings_window;
#[cfg(windows)]
mod shell;
#[cfg(windows)]
mod single_instance;
#[cfg(windows)]
mod tauri_notifier;
#[cfg(windows)]
mod views;
#[cfg(windows)]
mod windows_clock;
#[cfg(windows)]
mod windows_link;
#[cfg(windows)]
mod windows_media;
#[cfg(windows)]
mod windows_usb;
#[cfg(windows)]
mod windows_volume;

use std::process::ExitCode;

#[cfg(windows)]
#[derive(Debug, clap::Parser)]
#[command(version)]
struct Args {
    /// Address of the Device daemon, instead of the real Device's
    /// (10.42.1.2). Tried only while the computer has an address in the
    /// subnet of it, unless it is a loopback address.
    #[arg(long)]
    device: Option<std::net::SocketAddr>,

    /// Connect to the Simulator on this computer (127.0.0.1), whose link is
    /// always present, instead of the real Device. `--device` wins.
    #[arg(long)]
    simulator: bool,

    /// The Device app package (`app-package pack`) to send to the Device when
    /// the Device runs another Device app, instead of `device-app.ttapp` next
    /// to this program. Without a package there, no App update is sent.
    #[arg(long, value_name = "PATH")]
    device_app_package: Option<std::path::PathBuf>,

    /// The TinyThing OS package (`release-tool`) to send to the Device when
    /// it runs an older TinyThing OS or, for this package, the same version
    /// with another hash, instead of `tinything-os.ttos` next to this
    /// program. Without a package there, no OS update is sent.
    #[arg(long, value_name = "PATH")]
    os_package: Option<std::path::PathBuf>,
}

#[cfg(windows)]
impl Args {
    /// The Device daemon to connect to: `--device`, else the Simulator when
    /// asked for, else the real Device.
    fn device(&self) -> std::net::SocketAddr {
        self.device.unwrap_or_else(|| {
            if self.simulator {
                simulator_device()
            } else {
                default_device()
            }
        })
    }
}

/// The address of the real Device's daemon, which TinyThing OS gives a fixed
/// address on its USB network (the computer gets another one in the same
/// /29 by DHCP). The address of the Device daemon when neither `--device`
/// nor `--simulator` is given.
#[cfg(windows)]
fn default_device() -> std::net::SocketAddr {
    std::net::SocketAddr::from((std::net::Ipv4Addr::new(10, 42, 1, 2), protocol::DEVICE_PORT))
}

/// The address of the Device daemon of the Simulator, on this computer.
#[cfg(windows)]
fn simulator_device() -> std::net::SocketAddr {
    std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, protocol::DEVICE_PORT))
}

#[cfg(windows)]
fn main() -> ExitCode {
    use clap::Parser;

    // Logging starts inside `shell::run`, once the app's log folder is known.
    let args = Args::parse();

    match shell::run(
        args.device(),
        default_device(),
        args.device_app_package.as_deref(),
        args.os_package.as_deref(),
    ) {
        Ok(code) => {
            tracing::info!(code, "Tray app quit");
            u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from)
        }
        Err(error) => {
            tracing::error!(%error, "the Tray app failed");
            // Also where a start that failed before logging began is seen.
            eprintln!("the Tray app failed: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use clap::Parser;

    fn device(arguments: &[&str]) -> std::net::SocketAddr {
        Args::try_parse_from(std::iter::once("tray-app").chain(arguments.iter().copied()))
            .expect("arguments that parse")
            .device()
    }

    fn address(text: &str) -> std::net::SocketAddr {
        text.parse().expect("a socket address")
    }

    #[test]
    fn by_default_the_tray_app_connects_to_the_real_device() {
        assert_eq!(device(&[]), address("10.42.1.2:47800"));
    }

    #[test]
    fn the_simulator_flag_connects_to_this_computer() {
        assert_eq!(device(&["--simulator"]), address("127.0.0.1:47800"));
    }

    #[test]
    fn a_device_address_overrides_the_default() {
        assert_eq!(
            device(&["--device", "10.42.1.58:47800"]),
            address("10.42.1.58:47800")
        );
    }

    #[test]
    fn a_device_address_overrides_the_simulator_flag() {
        assert_eq!(
            device(&["--simulator", "--device", "10.42.1.58:47800"]),
            address("10.42.1.58:47800")
        );
    }

    #[test]
    fn the_simulator_is_kept_in_the_autostart_arguments() {
        // The default is the real Device, so the Simulator has to be spelled out.
        assert_eq!(
            commands::autostart_args(device(&["--simulator"]), default_device(), None, None),
            ["--device", "127.0.0.1:47800"]
        );
    }

    fn device_app_package(arguments: &[&str]) -> Option<std::path::PathBuf> {
        Args::try_parse_from(std::iter::once("tray-app").chain(arguments.iter().copied()))
            .expect("arguments that parse")
            .device_app_package
    }

    #[test]
    fn by_default_no_device_app_package_is_named() {
        // The file next to the program is looked for instead (`bundled_app`).
        assert_eq!(device_app_package(&[]), None);
    }

    #[test]
    fn a_device_app_package_can_be_named() {
        assert_eq!(
            device_app_package(&["--device-app-package", "D:/builds/device-app.ttapp"]),
            Some(std::path::PathBuf::from("D:/builds/device-app.ttapp"))
        );
    }

    #[test]
    fn a_named_device_app_package_is_kept_in_the_autostart_arguments() {
        assert_eq!(
            commands::autostart_args(
                default_device(),
                default_device(),
                Some(std::path::Path::new("D:/builds/device-app.ttapp")),
                None
            ),
            ["--device-app-package", r"D:\builds\device-app.ttapp"]
        );
    }

    fn os_package(arguments: &[&str]) -> Option<std::path::PathBuf> {
        Args::try_parse_from(std::iter::once("tray-app").chain(arguments.iter().copied()))
            .expect("arguments that parse")
            .os_package
    }

    #[test]
    fn by_default_no_os_package_is_named() {
        // The file next to the program is looked for instead (`bundled_os`).
        assert_eq!(os_package(&[]), None);
    }

    #[test]
    fn an_os_package_can_be_named() {
        assert_eq!(
            os_package(&["--os-package", "D:/builds/tinything-os.ttos"]),
            Some(std::path::PathBuf::from("D:/builds/tinything-os.ttos"))
        );
    }

    #[test]
    fn a_named_os_package_is_kept_in_the_autostart_arguments() {
        assert_eq!(
            commands::autostart_args(
                default_device(),
                default_device(),
                None,
                Some(std::path::Path::new("D:/builds/tinything-os.ttos"))
            ),
            ["--os-package", r"D:\builds\tinything-os.ttos"]
        );
    }

    #[test]
    fn the_two_packages_are_named_independently() {
        assert_eq!(device_app_package(&["--os-package", "os.ttos"]), None);
        assert_eq!(os_package(&["--device-app-package", "app.ttapp"]), None);
    }
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("The TinyThing Tray app runs on Windows only so far.");
    ExitCode::FAILURE
}
