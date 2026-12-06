//! The Device app's end of the local socket, against a stand-in Device
//! daemon.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::daemon_link;
use protocol::local::{AppMessage, DaemonMessage};
use protocol::{Backlight, Brightness, InputAction, MessageReader, MessageWriter, SoftwareVersion};
use std::net::SocketAddr;
use std::ops::ControlFlow;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

const PATIENCE: Duration = Duration::from_secs(5);

/// The next input action the Device daemon receives; the version and the
/// backlight the Device app reports on connecting are skipped.
async fn next_input(
    reader: &mut MessageReader<tokio::net::tcp::OwnedReadHalf, AppMessage>,
) -> AppMessage {
    loop {
        let message = tokio::time::timeout(PATIENCE, reader.recv())
            .await
            .unwrap()
            .unwrap()
            .expect("the Device app closed the local socket");
        if matches!(message, AppMessage::Input(_)) {
            return message;
        }
    }
}

/// The next message the Device daemon receives, failing the test after
/// [`PATIENCE`].
async fn next_message(
    reader: &mut MessageReader<tokio::net::tcp::OwnedReadHalf, AppMessage>,
) -> AppMessage {
    tokio::time::timeout(PATIENCE, reader.recv())
        .await
        .unwrap()
        .unwrap()
        .expect("the Device app closed the local socket")
}

#[tokio::test]
async fn input_actions_reach_the_device_daemon_in_order() {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let (actions, pending_actions) = mpsc::channel(8);
    let (received, mut messages) = mpsc::unbounded_channel();
    tokio::spawn(daemon_link::run(
        listener.local_addr().unwrap(),
        pending_actions,
        watch::channel(Backlight::default()).1,
        move |message| match received.send(message) {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        },
    ));
    let (read, write) = listener.accept().await.unwrap().0.into_split();
    let mut reader = MessageReader::<_, AppMessage>::new(read);
    let mut writer = MessageWriter::<_, DaemonMessage>::new(write);

    // Once a message has come through, the link is fully up.
    writer.send(&DaemonMessage::NowPlaying(None)).await.unwrap();
    let first = tokio::time::timeout(PATIENCE, messages.recv()).await;
    assert_eq!(first.unwrap(), Some(DaemonMessage::NowPlaying(None)));

    actions.send(InputAction::PlayPause).await.unwrap();
    actions.send(InputAction::Next).await.unwrap();

    for expected in [InputAction::PlayPause, InputAction::Next] {
        assert_eq!(next_input(&mut reader).await, AppMessage::Input(expected));
    }
}

#[tokio::test]
async fn input_actions_from_while_the_device_daemon_was_away_are_dropped() {
    // A free port with nothing listening on it yet.
    let address = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let (actions, pending_actions) = mpsc::channel(8);
    let (received, mut messages) = mpsc::unbounded_channel();
    tokio::spawn(daemon_link::run(
        address,
        pending_actions,
        watch::channel(Backlight::default()).1,
        move |message| match received.send(message) {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        },
    ));
    actions.send(InputAction::PlayPause).await.unwrap();
    actions.send(InputAction::Previous).await.unwrap();

    // The Device daemon comes up.
    let listener = TcpListener::bind(address).await.unwrap();
    let (read, write) = tokio::time::timeout(PATIENCE, listener.accept())
        .await
        .unwrap()
        .unwrap()
        .0
        .into_split();
    let mut reader = MessageReader::<_, AppMessage>::new(read);
    let mut writer = MessageWriter::<_, DaemonMessage>::new(write);
    writer.send(&DaemonMessage::NowPlaying(None)).await.unwrap();
    let first = tokio::time::timeout(PATIENCE, messages.recv()).await;
    assert_eq!(first.unwrap(), Some(DaemonMessage::NowPlaying(None)));

    actions.send(InputAction::Next).await.unwrap();

    assert_eq!(
        next_input(&mut reader).await,
        AppMessage::Input(InputAction::Next),
        "only the press made while connected arrives"
    );
}

#[tokio::test]
async fn losing_the_device_daemon_counts_as_not_connected() {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let (_actions, pending_actions) = mpsc::channel(8);
    let (received, mut messages) = mpsc::unbounded_channel();
    tokio::spawn(daemon_link::run(
        listener.local_addr().unwrap(),
        pending_actions,
        watch::channel(Backlight::default()).1,
        move |message| match received.send(message) {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        },
    ));
    let (stream, _) = listener.accept().await.unwrap();
    let (_read, write) = stream.into_split();
    let mut writer = MessageWriter::<_, DaemonMessage>::new(write);
    writer.send(&DaemonMessage::Connected(true)).await.unwrap();
    let first = tokio::time::timeout(PATIENCE, messages.recv()).await;
    assert_eq!(first.unwrap(), Some(DaemonMessage::Connected(true)));

    // The Device daemon goes away (it crashed, or restarts).
    drop((writer, _read, listener));

    let next = tokio::time::timeout(PATIENCE, messages.recv()).await;
    assert_eq!(next.unwrap(), Some(DaemonMessage::Connected(false)));
}

/// Starts the link to a stand-in Device daemon and returns what the stand-in
/// receives; the backlight channel is the caller's.
async fn linked(
    backlight: watch::Receiver<Backlight>,
) -> (
    TcpListener,
    MessageReader<tokio::net::tcp::OwnedReadHalf, AppMessage>,
    MessageWriter<tokio::net::tcp::OwnedWriteHalf, DaemonMessage>,
) {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let (actions, pending_actions) = mpsc::channel(8);
    tokio::spawn({
        let address = listener.local_addr().unwrap();
        async move {
            // Keeps the action channel's sender alive for as long as it runs.
            let _actions = actions;
            daemon_link::run(address, pending_actions, backlight, |_| {
                ControlFlow::Continue(())
            })
            .await;
        }
    });
    let (read, write) = listener.accept().await.unwrap().0.into_split();
    (
        listener,
        MessageReader::new(read),
        MessageWriter::new(write),
    )
}

#[tokio::test]
async fn the_device_app_reports_its_version_and_backlight_when_it_connects() {
    let (backlight, receiver) = watch::channel(Backlight::default());
    drop(backlight);
    let (_listener, mut reader, _writer) = linked(receiver).await;

    assert_eq!(
        next_message(&mut reader).await,
        AppMessage::Version(device_app::DEVICE_APP_VERSION)
    );
    assert_eq!(
        next_message(&mut reader).await,
        AppMessage::Backlight(Backlight::On(Brightness::MAX))
    );
}

#[test]
fn the_reported_version_is_the_one_of_this_build() {
    assert_eq!(
        device_app::DEVICE_APP_VERSION,
        SoftwareVersion::from_parts(
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH")
        )
    );
}

#[tokio::test]
async fn a_change_of_the_backlight_reaches_the_device_daemon() {
    let (backlight, receiver) = watch::channel(Backlight::default());
    let (_listener, mut reader, _writer) = linked(receiver).await;
    next_message(&mut reader).await;
    next_message(&mut reader).await;

    backlight.send_replace(Backlight::On(Brightness::new(20).unwrap()));
    assert_eq!(
        next_message(&mut reader).await,
        AppMessage::Backlight(Backlight::On(Brightness::new(20).unwrap()))
    );
    backlight.send_replace(Backlight::Off);
    assert_eq!(
        next_message(&mut reader).await,
        AppMessage::Backlight(Backlight::Off)
    );
}

#[tokio::test]
async fn a_device_daemon_that_comes_back_hears_the_backlight_again() {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let (_actions, pending_actions) = mpsc::channel(8);
    let (backlight, receiver) = watch::channel(Backlight::Off);
    tokio::spawn(daemon_link::run(address, pending_actions, receiver, |_| {
        ControlFlow::Continue(())
    }));
    let (read, _write) = listener.accept().await.unwrap().0.into_split();
    let mut first = MessageReader::<_, AppMessage>::new(read);
    next_message(&mut first).await;
    next_message(&mut first).await;
    // The backlight changes while the Device daemon is away.
    drop((first, _write));
    backlight.send_replace(Backlight::On(Brightness::new(20).unwrap()));

    let (read, _write) = tokio::time::timeout(PATIENCE, listener.accept())
        .await
        .unwrap()
        .unwrap()
        .0
        .into_split();
    let mut second = MessageReader::<_, AppMessage>::new(read);

    assert_eq!(
        next_message(&mut second).await,
        AppMessage::Version(device_app::DEVICE_APP_VERSION)
    );
    assert_eq!(
        next_message(&mut second).await,
        AppMessage::Backlight(Backlight::On(Brightness::new(20).unwrap()))
    );
}

/// Starts the link to a stand-in Device daemon with the UI's first-frame
/// flag `drawn`, and accepts its first connection.
async fn linked_with_drawn(
    drawn: watch::Receiver<bool>,
    backlight: watch::Receiver<Backlight>,
) -> (
    TcpListener,
    MessageReader<tokio::net::tcp::OwnedReadHalf, AppMessage>,
    MessageWriter<tokio::net::tcp::OwnedWriteHalf, DaemonMessage>,
) {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let (actions, pending_actions) = mpsc::channel(8);
    let (_, no_lines) = mpsc::channel(1);
    tokio::spawn({
        let address = listener.local_addr().unwrap();
        async move {
            // Keeps the action channel's sender alive for as long as it runs.
            let _actions = actions;
            daemon_link::run_with_logs(
                address,
                pending_actions,
                backlight,
                no_lines,
                drawn,
                |_| ControlFlow::Continue(()),
            )
            .await;
        }
    });
    let (read, write) = listener.accept().await.unwrap().0.into_split();
    (
        listener,
        MessageReader::new(read),
        MessageWriter::new(write),
    )
}

#[tokio::test]
async fn drawn_goes_out_once_right_after_the_first_frame() {
    let (drawn, drawn_receiver) = watch::channel(false);
    let (backlight, receiver) = watch::channel(Backlight::Off);
    let (_listener, mut reader, _writer) = linked_with_drawn(drawn_receiver, receiver).await;
    assert_eq!(
        next_message(&mut reader).await,
        AppMessage::Version(device_app::DEVICE_APP_VERSION)
    );
    assert_eq!(
        next_message(&mut reader).await,
        AppMessage::Backlight(Backlight::Off)
    );

    drawn.send_replace(true);
    assert_eq!(next_message(&mut reader).await, AppMessage::Drawn);

    // Told again, it stays quiet: the next message is the backlight's.
    drawn.send_replace(true);
    backlight.send_replace(Backlight::On(Brightness::MAX));
    assert_eq!(
        next_message(&mut reader).await,
        AppMessage::Backlight(Backlight::On(Brightness::MAX))
    );
}

#[tokio::test]
async fn a_connection_after_the_first_frame_hears_drawn_at_once() {
    let (_drawn, drawn_receiver) = watch::channel(true);
    let (_backlight, receiver) = watch::channel(Backlight::Off);
    let (_listener, mut reader, _writer) = linked_with_drawn(drawn_receiver, receiver).await;

    assert_eq!(
        next_message(&mut reader).await,
        AppMessage::Version(device_app::DEVICE_APP_VERSION)
    );
    assert_eq!(next_message(&mut reader).await, AppMessage::Drawn);
    assert_eq!(
        next_message(&mut reader).await,
        AppMessage::Backlight(Backlight::Off)
    );
}

#[tokio::test]
async fn a_device_daemon_that_comes_back_hears_drawn_again() {
    let (drawn, drawn_receiver) = watch::channel(false);
    let (_backlight, receiver) = watch::channel(Backlight::Off);
    let (listener, mut first, first_writer) = linked_with_drawn(drawn_receiver, receiver).await;
    next_message(&mut first).await;
    next_message(&mut first).await;
    drawn.send_replace(true);
    assert_eq!(next_message(&mut first).await, AppMessage::Drawn);
    drop((first, first_writer));

    let (read, _write) = tokio::time::timeout(PATIENCE, listener.accept())
        .await
        .unwrap()
        .unwrap()
        .0
        .into_split();
    let mut second = MessageReader::<_, AppMessage>::new(read);

    assert_eq!(
        next_message(&mut second).await,
        AppMessage::Version(device_app::DEVICE_APP_VERSION)
    );
    assert_eq!(next_message(&mut second).await, AppMessage::Drawn);
}
