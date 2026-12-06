//! The Device app's end of the local socket to the Device daemon.

use crate::DEVICE_APP_VERSION;
use protocol::local::{AppMessage, DaemonMessage};
use protocol::{Backlight, FrameError, InputAction, MessageReader, MessageWriter};
use std::net::SocketAddr;
use std::ops::ControlFlow;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, watch};

/// How long to wait before connecting again when the Device daemon is not
/// (or no longer) there, for example while it starts.
pub const RETRY_DELAY: Duration = Duration::from_millis(500);

/// Receives messages from the Device daemon at `address` and hands each to
/// `on_message`, and sends it every input action from `actions`, connecting
/// again whenever the local socket closes.
///
/// On every connection the Device app first tells the Device daemon its
/// version ([`DEVICE_APP_VERSION`]) and the `backlight` it has chosen, then
/// every change of it, so a Device daemon that restarts learns the backlight
/// again. A `backlight` channel that closes just stops changing.
///
/// Input actions that pile up while there is no connection are dropped on
/// connecting: a press is meant for now, not for whenever the Device daemon
/// is back.
///
/// When the local socket closes, `on_message` gets
/// [`DaemonMessage::Connected`]`(false)`: without the Device daemon, the
/// Device is not Connected to the Tray app either. Once the Device daemon is
/// back, it says itself whether the Device is Connected.
///
/// Returns when `on_message` breaks or `actions` closes, which both mean
/// that the UI has shut down.
pub async fn run(
    address: SocketAddr,
    actions: mpsc::Receiver<InputAction>,
    backlight: watch::Receiver<Backlight>,
    on_message: impl FnMut(DaemonMessage) -> ControlFlow<()>,
) {
    // A closed queue: no log lines to send.
    let (_, no_lines) = mpsc::channel(1);
    // A UI that has not drawn and never will: no `Drawn`.
    let (_, never_drawn) = watch::channel(false);
    run_with_logs(
        address,
        actions,
        backlight,
        no_lines,
        never_drawn,
        on_message,
    )
    .await;
}

/// Like [`run`], and sends the Device daemon every log line from `log_lines`
/// ([`log_forwarding`](crate::log_forwarding)) as an [`AppMessage::Log`], in
/// order. Lines that wait while there is no connection are sent once there
/// is one (the queue is bounded, so the newest ones are dropped when it fills
/// up). A queue that closes just stops sending lines.
///
/// `drawn` turns true once the UI has drawn its first frame. On every
/// connection the Device daemon hears [`AppMessage::Drawn`] once: right
/// after the version if the first frame is already drawn, else as soon as it
/// is.
pub async fn run_with_logs(
    address: SocketAddr,
    mut actions: mpsc::Receiver<InputAction>,
    mut backlight: watch::Receiver<Backlight>,
    mut log_lines: mpsc::Receiver<String>,
    mut drawn: watch::Receiver<bool>,
    mut on_message: impl FnMut(DaemonMessage) -> ControlFlow<()>,
) {
    loop {
        match TcpStream::connect(address).await {
            Ok(stream) => {
                tracing::info!(%address, "connected to the Device daemon");
                drop_stale(&mut actions);
                match handle(
                    stream,
                    &mut actions,
                    &mut backlight,
                    &mut log_lines,
                    &mut drawn,
                    &mut on_message,
                )
                .await
                {
                    Ok(ControlFlow::Break(())) => return,
                    Ok(ControlFlow::Continue(())) => {
                        tracing::info!("the Device daemon closed the local socket");
                    }
                    Err(error) => {
                        tracing::warn!(%error, "local socket to the Device daemon failed")
                    }
                }
                if on_message(DaemonMessage::Connected(false)).is_break() {
                    return;
                }
            }
            Err(error) => tracing::debug!(%address, %error, "Device daemon not reachable yet"),
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

fn drop_stale(actions: &mut mpsc::Receiver<InputAction>) {
    let mut dropped = 0_usize;
    while actions.try_recv().is_ok() {
        dropped += 1;
    }
    if dropped > 0 {
        tracing::info!(
            dropped,
            "input actions from while the Device daemon was away dropped"
        );
    }
}

async fn handle(
    stream: TcpStream,
    actions: &mut mpsc::Receiver<InputAction>,
    backlight: &mut watch::Receiver<Backlight>,
    log_lines: &mut mpsc::Receiver<String>,
    drawn: &mut watch::Receiver<bool>,
    on_message: &mut impl FnMut(DaemonMessage) -> ControlFlow<()>,
) -> Result<ControlFlow<()>, FrameError> {
    let (read, write) = stream.into_split();
    let mut reader = MessageReader::new(read);
    let mut writer = MessageWriter::new(write);
    tokio::select! {
        result = send_to_daemon(&mut writer, actions, backlight, log_lines, drawn) => result,
        result = receive_from_daemon(&mut reader, on_message) => result,
    }
}

/// Sends the version, `Drawn` if the first frame is drawn, and the current
/// backlight, then every input action, in order, every change of the
/// backlight, every log line and `Drawn` once the first frame is drawn,
/// until `actions` closes (`Break`).
async fn send_to_daemon(
    writer: &mut MessageWriter<OwnedWriteHalf, AppMessage>,
    actions: &mut mpsc::Receiver<InputAction>,
    backlight: &mut watch::Receiver<Backlight>,
    log_lines: &mut mpsc::Receiver<String>,
    drawn: &mut watch::Receiver<bool>,
) -> Result<ControlFlow<()>, FrameError> {
    writer
        .send(&AppMessage::Version(DEVICE_APP_VERSION))
        .await?;
    let mut drawn_sent = *drawn.borrow_and_update();
    if drawn_sent {
        writer.send(&AppMessage::Drawn).await?;
    }
    // Marked changed, so the current backlight goes out first.
    backlight.mark_changed();
    loop {
        tokio::select! {
            action = actions.recv() => {
                let Some(action) = action else {
                    return Ok(ControlFlow::Break(()));
                };
                writer.send(&AppMessage::Input(action)).await?;
            }
            // A closed channel keeps its last value: nothing more to send.
            Ok(()) = backlight.changed() => {
                let current = *backlight.borrow_and_update();
                writer.send(&AppMessage::Backlight(current)).await?;
            }
            // A closed queue disables this branch: nothing more to send.
            Some(line) = log_lines.recv() => {
                writer.send(&AppMessage::Log(line)).await?;
            }
            // Once per connection; a closed channel disables this branch.
            Ok(()) = drawn.changed(), if !drawn_sent => {
                if *drawn.borrow_and_update() {
                    writer.send(&AppMessage::Drawn).await?;
                    drawn_sent = true;
                }
            }
        }
    }
}

/// Hands every message to `on_message` until the local socket closes
/// (`Continue`) or `on_message` breaks (`Break`).
async fn receive_from_daemon(
    reader: &mut MessageReader<OwnedReadHalf, DaemonMessage>,
    on_message: &mut impl FnMut(DaemonMessage) -> ControlFlow<()>,
) -> Result<ControlFlow<()>, FrameError> {
    while let Some(message) = reader.recv().await? {
        if on_message(message).is_break() {
            return Ok(ControlFlow::Break(()));
        }
    }
    Ok(ControlFlow::Continue(()))
}
