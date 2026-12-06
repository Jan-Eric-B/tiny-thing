//! What reaches systemd: datagrams on the socket `$NOTIFY_SOCKET` names.
//! Unix only, like the socket itself.

#![cfg(unix)]
// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_watchdog::{Notify, SystemdNotifier};
use std::ffi::OsStr;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::time::Duration;

/// A socket systemd would listen on, at a path of its own that is removed
/// again.
struct Listener {
    socket: UnixDatagram,
    path: PathBuf,
}

impl Listener {
    fn at_a_path(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let socket = UnixDatagram::bind(&path).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        Self { socket, path }
    }

    fn next_datagram(&self) -> String {
        let mut buffer = [0_u8; 64];
        let length = self.socket.recv(&mut buffer).unwrap();
        String::from_utf8(buffer[..length].to_vec()).unwrap()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[test]
fn ready_is_sent_as_ready_1() {
    let listener = Listener::at_a_path("tinything-ready");
    let notifier = SystemdNotifier::new(listener.path.as_os_str());

    notifier.ready();

    assert_eq!(listener.next_datagram(), "READY=1");
}

#[test]
fn a_heartbeat_is_sent_as_watchdog_1() {
    let listener = Listener::at_a_path("tinything-heartbeat");
    let notifier = SystemdNotifier::new(listener.path.as_os_str());

    notifier.heartbeat();
    notifier.heartbeat();

    assert_eq!(listener.next_datagram(), "WATCHDOG=1");
    assert_eq!(listener.next_datagram(), "WATCHDOG=1");
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn an_abstract_socket_is_reached_with_an_at_sign() {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::SocketAddr;

    let name = format!("tinything-abstract-{}", std::process::id());
    let socket =
        UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap()).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();

    SystemdNotifier::new(OsStr::new(&format!("@{name}"))).heartbeat();

    let mut buffer = [0_u8; 64];
    let length = socket.recv(&mut buffer).unwrap();
    assert_eq!(&buffer[..length], b"WATCHDOG=1");
}

/// Smoke test: asserts nothing beyond not panicking; a failed send is only
/// logged.
#[test]
fn smoke_a_socket_nobody_listens_on_does_not_stop_the_program() {
    let notifier = SystemdNotifier::new(OsStr::new("/nonexistent/tinything-notify.sock"));

    notifier.ready();
    notifier.heartbeat();

    // Something systemd would never name; also only logged.
    SystemdNotifier::new(OsStr::new("vsock:2:1234")).heartbeat();
    SystemdNotifier::new(OsStr::new("@")).heartbeat();
}
