//! The Device daemon can listen for the Tray app on one network interface
//! only (ADR-0003, ticket 12). Which packets an interface lets through is
//! checked on the Device itself; here the part that holds anywhere: asking for
//! an interface that cannot be used is an error at bind time, never a daemon
//! that listens on every interface after all.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_daemon::{DaemonConfig, DeviceDaemon};
use std::net::SocketAddr;

fn config(tray_interface: Option<&str>) -> DaemonConfig {
    let loopback_any_port = SocketAddr::from(([127, 0, 0, 1], 0));
    DaemonConfig {
        tray_address: loopback_any_port,
        tray_interface: tray_interface.map(str::to_owned),
        app_address: loopback_any_port,
    }
}

#[tokio::test]
async fn without_an_interface_it_listens_where_it_is_told() {
    let daemon = DeviceDaemon::bind(&config(None)).await.unwrap();

    assert!(daemon.tray_address().unwrap().ip().is_loopback());
}

#[tokio::test]
async fn an_interface_that_does_not_exist_is_an_error() {
    let result = DeviceDaemon::bind(&config(Some("no-such-if0"))).await;

    assert!(result.is_err());
}

#[cfg(not(target_os = "linux"))]
#[tokio::test]
async fn off_linux_an_interface_is_unsupported() {
    let error = DeviceDaemon::bind(&config(Some("usb0"))).await.unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
}
