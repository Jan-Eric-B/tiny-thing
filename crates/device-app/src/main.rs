use clap::Parser;
use device_app::screen::Screen;
use device_app::{AppWindow, DEVICE_APP_VERSION, daemon_link, log_forwarding, supervision};
use device_crash::{CrashDir, install_panic_hook};
use device_watchdog::Supervisor;
use protocol::Backlight;
use protocol::InputAction;
use protocol::local::DaemonMessage;
use slint::ComponentHandle;
use std::net::{Ipv4Addr, SocketAddr};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// How many input actions may wait for the local socket. Far more than anyone
/// presses while one goes out; beyond that, presses are dropped.
const ACTION_QUEUE: usize = 32;

/// Whether the window draws the backlight as a black overlay. The Simulator
/// has no hardware backlight, so it does; on the Device the Device daemon sets
/// the real one (ADR-0006).
const DRAWS_BACKLIGHT_OVERLAY: bool = !cfg!(feature = "device");

/// Draws the Device's screen; on the computer it runs as the Simulator.
///
/// In the Simulator, keys stand in for the Device's dial and buttons:
/// Enter is the dial press (play/pause), 1 is button 1 (previous song),
/// 2 is button 2 (play/pause), 3 is button 3 (next song) and Escape is the
/// back button (Now Playing or the Clock). The right and
/// left arrow keys turn the dial clockwise and counter-clockwise (Volume up
/// and down), and so does the mouse wheel. The on-screen controls work with
/// the mouse.
///
/// Built with the `device` feature it draws straight to the Device's display
/// and reads the real dial, buttons and touchscreen. `SLINT_KMS_ROTATION`
/// (0, 90, 180 or 270 degrees clockwise) turns the picture and the touch
/// alike.
#[derive(Debug, Parser)]
#[command(version)]
struct Args {
    /// Loopback address of the Device daemon's local socket.
    #[arg(long, default_value_t = SocketAddr::from((Ipv4Addr::LOCALHOST, protocol::LOCAL_APP_PORT)))]
    daemon_address: SocketAddr,

    /// Folder for crash reports, which survive a reboot. Without it a panic
    /// leaves no report. At most five small files are kept.
    #[arg(long)]
    crash_dir: Option<PathBuf>,

    /// Folder with the font files (Inter and Noto Sans CJK). Without them the
    /// Device app does not start. With the `device` feature the files are
    /// memory-mapped and must not change while the Device app runs: the
    /// default is the read-only OS image; pointing this at a writable folder
    /// makes keeping it unchanged the operator's job.
    #[arg(long, default_value = device_app::fonts::DEFAULT_DIR)]
    fonts: PathBuf,
}

fn main() -> ExitCode {
    let args = Args::parse();
    // Logs go to the output and, as lines, to the Device daemon, which keeps
    // them in RAM (the Device app keeps none of its own).
    let (forwarding, log_lines) = log_forwarding::layer();
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer())
        .with(forwarding)
        .init();
    if let Some(crash_dir) = args.crash_dir {
        install_panic_hook(
            CrashDir::new(crash_dir),
            "device-app",
            env!("CARGO_PKG_VERSION"),
        );
    }
    tracing::info!(version = %DEVICE_APP_VERSION, "Device app starting");
    let started = Instant::now();

    if let Err(error) = device_app::fonts::install_from(&args.fonts) {
        tracing::error!(%error, "cannot install the fonts");
        return ExitCode::FAILURE;
    }

    #[cfg(all(feature = "device", target_os = "linux"))]
    let rotation = match device_app::evdev::Rotation::from_environment() {
        Ok(rotation) => rotation,
        Err(error) => {
            tracing::error!(%error, "cannot read the rotation");
            return ExitCode::FAILURE;
        }
    };

    let window = match AppWindow::new() {
        Ok(window) => window,
        Err(error) => {
            tracing::error!(%error, "cannot create the window");
            return ExitCode::FAILURE;
        }
    };

    window.set_draws_overlay(DRAWS_BACKLIGHT_OVERLAY);
    // Turns true after the first frame, for `Drawn` on every connection.
    let (drawn, drawn_flag) = watch::channel(false);
    on_first_frame(started, drawn);
    // READY=1 and the watchdog heartbeat, from this event loop (ticket 20);
    // kept until the window closes.
    let _supervision = supervision::start(&Supervisor::from_environment());

    #[cfg(all(feature = "device", target_os = "linux"))]
    {
        tracing::info!(degrees = rotation.degrees(), "display rotation");
        device_app::evdev::spawn_readers(window.as_weak(), rotation);
    }

    // The local socket runs on its own thread; the UI thread only draws.
    // Messages, input actions and the backlight cross over through channels.
    let (actions, pending_actions) = mpsc::channel::<InputAction>(ACTION_QUEUE);
    let (messages, mut incoming) = mpsc::unbounded_channel::<DaemonMessage>();
    let screen = Screen::new(&window, move |action| {
        if let Err(error) = actions.try_send(action) {
            tracing::warn!(?action, %error, "input action dropped");
        }
    });
    let backlight = screen.backlight();
    let link = std::thread::Builder::new()
        .name("daemon-link".to_owned())
        .spawn(move || {
            run_link(
                args.daemon_address,
                pending_actions,
                backlight,
                log_lines,
                drawn_flag,
                messages,
            );
        });
    if let Err(error) = link {
        tracing::error!(%error, "cannot start the local socket thread");
        return ExitCode::FAILURE;
    }
    let showing = slint::spawn_local(async move {
        while let Some(message) = incoming.recv().await {
            screen.show(message);
        }
    });
    if let Err(error) = showing {
        tracing::error!(%error, "cannot show messages from the Device daemon");
        return ExitCode::FAILURE;
    }

    match window.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "the window failed");
            ExitCode::FAILURE
        }
    }
}

/// Logs once the first frame has gone to the display, for measuring the time
/// from boot to the first screen. Best effort: the event loop draws right
/// after the timers of its first round, so a callback queued from one of them
/// runs after the first frame. `READY=1` does not wait for this
/// ([`supervision::start`]).
///
/// Then sets `drawn`, so the Device daemon hears
/// [`AppMessage::Drawn`](protocol::local::AppMessage::Drawn).
fn on_first_frame(started: Instant, drawn: watch::Sender<bool>) {
    slint::Timer::single_shot(Duration::ZERO, move || {
        let queued = slint::invoke_from_event_loop(move || {
            tracing::info!(
                after_ms = started.elapsed().as_millis(),
                "first frame drawn"
            );
            drawn.send_replace(true);
        });
        if let Err(error) = queued {
            tracing::warn!(%error, "cannot log the first frame");
        }
    });
}

/// Runs the local socket until the UI shuts down.
fn run_link(
    address: SocketAddr,
    actions: mpsc::Receiver<InputAction>,
    backlight: watch::Receiver<Backlight>,
    log_lines: mpsc::Receiver<String>,
    drawn: watch::Receiver<bool>,
    messages: mpsc::UnboundedSender<DaemonMessage>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(%error, "cannot start the local socket runtime");
            return;
        }
    };
    runtime.block_on(daemon_link::run_with_logs(
        address,
        actions,
        backlight,
        log_lines,
        drawn,
        |message| match messages.send(message) {
            Ok(()) => ControlFlow::Continue(()),
            // The UI has shut down.
            Err(_) => ControlFlow::Break(()),
        },
    ));
}
