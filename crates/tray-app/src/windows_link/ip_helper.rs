//! The IP Helper API: the computer's unicast IP addresses, and a callback
//! whenever one of them is added, removed or changes.

// IP Helper is a C API: windows-rs marks every call `unsafe`, and the change
// callback receives a raw pointer. The calls below are sound for the reasons
// given at each one. Only this module allows `unsafe_code`; the rest of the
// adapter keeps the workspace's deny.
#![allow(unsafe_code)]

use super::subnet::LocalAddress;
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use tokio::sync::Notify;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, FreeMibTable, GetUnicastIpAddressTable, MIB_NOTIFICATION_TYPE,
    MIB_UNICASTIPADDRESS_ROW, MIB_UNICASTIPADDRESS_TABLE, NotifyUnicastIpAddressChange,
};
use windows::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, IpDadStateDeprecated, IpDadStatePreferred, IpDadStateTentative,
    SOCKADDR_INET,
};

/// A registration for address changes: each one wakes the [`Notify`] it was
/// registered with. Dropping it removes the registration.
pub struct AddressChanges {
    handle: HANDLE,
    /// The `Notify` handed to Windows as the callback's context, from
    /// `Arc::into_raw`; given back to an `Arc` only once the registration
    /// is cancelled.
    woken: *const Notify,
}

// SAFETY: the handle and the pointer are only used to cancel the
// registration and to release the `Notify`, which any thread may do (only
// not the callback's own thread, which never holds this value).
unsafe impl Send for AddressChanges {}

impl AddressChanges {
    /// Registers for changes to the computer's IPv4 and IPv6 unicast
    /// addresses, each of which wakes `woken`.
    pub fn register(woken: Arc<Notify>) -> windows::core::Result<Self> {
        let context = Arc::into_raw(woken);
        let mut handle = HANDLE::default();
        // SAFETY: `address_changed` matches the callback type; `context`
        // stays valid until the registration is cancelled (`Drop`), and on
        // failure it is released below, as no callback ran.
        let registered = unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(address_changed),
                Some(context.cast()),
                false,
                &mut handle,
            )
        }
        .ok();
        if let Err(error) = registered {
            // SAFETY: from `Arc::into_raw` above, and Windows holds no copy.
            drop(unsafe { Arc::from_raw(context) });
            return Err(error);
        }
        Ok(Self {
            handle,
            woken: context,
        })
    }
}

impl Drop for AddressChanges {
    fn drop(&mut self) {
        // SAFETY: the handle came from `NotifyUnicastIpAddressChange`, and
        // this is not the callback's thread. Cancelling waits for a callback
        // that is running, which is why it must not run on that thread.
        let cancelled = unsafe { CancelMibChangeNotify2(self.handle) }.ok();
        match cancelled {
            // SAFETY: no callback runs any more, so nothing else uses the
            // context; it came from `Arc::into_raw` in `register`.
            Ok(()) => drop(unsafe { Arc::from_raw(self.woken) }),
            // A callback may still come: the `Notify` must stay, so it is
            // leaked (a few bytes, once per Tray app run at most).
            Err(error) => tracing::warn!(%error, "cannot stop following network address changes"),
        }
    }
}

/// Called by Windows on a thread of its own for every address change.
unsafe extern "system" fn address_changed(
    context: *const c_void,
    _row: *const MIB_UNICASTIPADDRESS_ROW,
    _kind: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: the context is the `Notify` from `AddressChanges::register`,
    // which stays alive until the registration is cancelled, and cancelling
    // waits for this callback to return.
    let woken = unsafe { &*context.cast::<Notify>() };
    woken.notify_one();
}

/// The computer's unicast IP addresses that are in use or about to be:
/// tentative (being checked for duplicates), preferred or deprecated, not
/// those found duplicate or invalid.
pub fn local_addresses() -> windows::core::Result<Vec<LocalAddress>> {
    let mut table: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
    // SAFETY: `table` is a valid place for the pointer Windows allocates.
    unsafe { GetUnicastIpAddressTable(AF_UNSPEC, &mut table) }.ok()?;
    let table = Table(table);
    Ok(table
        .rows()
        .iter()
        .filter(|row| {
            [
                IpDadStateTentative,
                IpDadStatePreferred,
                IpDadStateDeprecated,
            ]
            .contains(&row.DadState)
        })
        .filter_map(|row| {
            Some(LocalAddress {
                ip: ip_address(&row.Address)?,
                prefix_len: row.OnLinkPrefixLength,
            })
        })
        .collect())
}

/// The address in `address`, if it is IPv4 or IPv6.
fn ip_address(address: &SOCKADDR_INET) -> Option<IpAddr> {
    // SAFETY: every variant of the union starts with the family, which says
    // which variant holds; Windows fills in the variant it names.
    unsafe {
        match address.si_family {
            AF_INET => Some(IpAddr::V4(Ipv4Addr::from(
                address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes(),
            ))),
            AF_INET6 => Some(IpAddr::V6(Ipv6Addr::from(address.Ipv6.sin6_addr.u.Byte))),
            _ => None,
        }
    }
}

/// A table Windows allocated, freed when dropped.
struct Table(*mut MIB_UNICASTIPADDRESS_TABLE);

impl Table {
    fn rows(&self) -> &[MIB_UNICASTIPADDRESS_ROW] {
        // SAFETY: `GetUnicastIpAddressTable` succeeded, so the pointer is a
        // table of `NumEntries` rows that lives until `FreeMibTable`.
        unsafe {
            let table = &*self.0;
            std::slice::from_raw_parts(table.Table.as_ptr(), table.NumEntries as usize)
        }
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        // SAFETY: allocated by `GetUnicastIpAddressTable`, freed only here.
        unsafe { FreeMibTable(self.0.cast()) };
    }
}
