//! The datagram socket systemd listens on.

use crate::Notify;
use std::ffi::{OsStr, OsString};

/// Sends to the socket systemd listens on (`$NOTIFY_SOCKET`).
#[derive(Debug)]
pub struct SystemdNotifier {
    socket: OsString,
}

impl SystemdNotifier {
    /// Sends to `socket`, a path, or a name with `@` in front for the Linux
    /// abstract namespace (the two forms of `$NOTIFY_SOCKET`).
    pub fn new(socket: &OsStr) -> Self {
        Self {
            socket: socket.to_owned(),
        }
    }

    /// The socket of `$NOTIFY_SOCKET`; `None` outside systemd.
    pub fn from_environment() -> Option<Self> {
        std::env::var_os("NOTIFY_SOCKET").map(|socket| Self::new(&socket))
    }

    /// A failed send is logged, never fatal: the program goes on, and
    /// systemd's watchdog decides.
    fn send(&self, state: &str) {
        if let Err(error) = deliver(&self.socket, state) {
            tracing::warn!(%error, socket = ?self.socket, state, "cannot tell systemd");
        }
    }
}

impl Notify for SystemdNotifier {
    fn ready(&self) {
        self.send("READY=1");
    }

    fn heartbeat(&self) {
        self.send("WATCHDOG=1");
    }
}

/// One datagram holding `state`, to the socket `$NOTIFY_SOCKET` names.
#[cfg(unix)]
fn deliver(socket: &OsStr, state: &str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::UnixDatagram;

    let name = socket.as_bytes();
    let datagram = UnixDatagram::unbound()?;
    match name.split_first() {
        Some((b'/', _)) => datagram.send_to(state.as_bytes(), socket).map(drop),
        Some((b'@', abstract_name)) if !abstract_name.is_empty() => {
            send_to_abstract(&datagram, abstract_name, state)
        }
        _ => Err(Error::new(
            ErrorKind::InvalidInput,
            "not a path or an @name",
        )),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn send_to_abstract(
    datagram: &std::os::unix::net::UnixDatagram,
    name: &[u8],
    state: &str,
) -> std::io::Result<()> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::SocketAddr;

    let address = SocketAddr::from_abstract_name(name)?;
    datagram.send_to_addr(state.as_bytes(), &address).map(drop)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn send_to_abstract(
    _datagram: &std::os::unix::net::UnixDatagram,
    _name: &[u8],
    _state: &str,
) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "abstract sockets need Linux",
    ))
}

/// The Tray app's computer has no systemd.
#[cfg(not(unix))]
fn deliver(_socket: &OsStr, _state: &str) -> std::io::Result<()> {
    Ok(())
}
