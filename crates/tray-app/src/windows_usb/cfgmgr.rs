//! The configuration manager (cfgmgr32): the device instances the USB bus
//! enumerated, and a callback whenever any device instance is enumerated,
//! started or removed.

// cfgmgr32 is a C API: windows-rs marks every call `unsafe`, and the event
// callback receives a raw pointer. The calls below are sound for the reasons
// given at each one. Only this module allows `unsafe_code`; the rest of the
// adapter keeps the workspace's deny.
#![allow(unsafe_code)]

use std::ffi::c_void;
use tokio::sync::mpsc;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW,
    CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER,
    CM_NOTIFY_FILTER_FLAG_ALL_DEVICE_INSTANCES, CM_NOTIFY_FILTER_TYPE_DEVICEINSTANCE,
    CM_Register_Notification, CM_Unregister_Notification, CONFIGRET, CR_BUFFER_SMALL,
    CR_NO_SUCH_DEVNODE, CR_NO_SUCH_VALUE, CR_SUCCESS, HCMNOTIFICATION,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_BusReportedDeviceDesc, DEVPROP_TYPE_STRING, DEVPROPTYPE,
};
use windows::core::{PCWSTR, w};

/// A configuration manager call that did not succeed: its `CONFIGRET`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the configuration manager answered CONFIGRET {0}")]
pub struct CmError(pub u32);

fn check(result: CONFIGRET) -> Result<(), CmError> {
    if result == CR_SUCCESS {
        Ok(())
    } else {
        Err(CmError(result.0))
    }
}

/// How often the list of device instances is asked for again when it grew
/// between asking for its size and for the list.
const LIST_TRIES: u32 = 5;

/// The device instances the USB bus enumerated that are present now, each
/// with its bus-reported description (the USB product string), when there
/// is one. A device with no driver is one of them too: it has a device
/// instance, only no enabled device interface. Fails only when the list
/// itself cannot be had; a device gone meanwhile is left out.
pub fn usb_device_instances() -> Result<Vec<(String, Option<String>)>, CmError> {
    Ok(device_instance_ids(w!("USB"))?
        .into_iter()
        .filter_map(|id| match bus_reported_description(&id) {
            Ok(product) => Some((id, product)),
            Err(CmError(code)) if code == CR_NO_SUCH_DEVNODE.0 => None,
            Err(error) => {
                tracing::debug!(%error, id, "cannot read the product string of a USB device");
                Some((id, None))
            }
        })
        .collect())
}

/// The IDs of the present device instances of `enumerator`.
fn device_instance_ids(enumerator: PCWSTR) -> Result<Vec<String>, CmError> {
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut tries = 0;
    loop {
        let mut len = 0u32;
        // SAFETY: `len` is a valid place for the size; `enumerator` is a
        // NUL-terminated string that outlives the call.
        check(unsafe { CM_Get_Device_ID_List_SizeW(&mut len, enumerator, flags) })?;
        let mut buffer = vec![0u16; len as usize];
        // SAFETY: Windows writes at most `buffer.len()` characters, the
        // length the binding passes with the slice; `enumerator` as above.
        let listed = unsafe { CM_Get_Device_ID_ListW(enumerator, &mut buffer, flags) };
        tries += 1;
        // A device arrived between the two calls: ask again.
        if listed == CR_BUFFER_SMALL && tries < LIST_TRIES {
            continue;
        }
        check(listed)?;
        return Ok(strings_of(&buffer));
    }
}

/// The strings of a list of NUL-terminated strings that ends with an empty
/// one.
fn strings_of(list: &[u16]) -> Vec<String> {
    list.split(|&c| c == 0)
        .take_while(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// The bus-reported description of the device instance `id`: for a USB
/// device, its product string. `None` when the device has none.
fn bus_reported_description(id: &str) -> Result<Option<String>, CmError> {
    let id: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    let mut devinst = 0u32;
    // SAFETY: `devinst` is a valid place for the handle; `id` is
    // NUL-terminated and outlives the call.
    check(unsafe {
        CM_Locate_DevNodeW(&mut devinst, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
    })?;
    let key = DEVPKEY_Device_BusReportedDeviceDesc;
    let mut kind = DEVPROPTYPE::default();
    let mut size = 0u32;
    // SAFETY: without a buffer Windows only writes the type and the size it
    // needs, both to valid places; `key` outlives the call.
    let sized = unsafe { CM_Get_DevNode_PropertyW(devinst, &key, &mut kind, None, &mut size, 0) };
    if sized == CR_NO_SUCH_VALUE {
        return Ok(None);
    }
    if sized != CR_BUFFER_SMALL {
        check(sized)?;
        // Success without a buffer: an empty value.
        return Ok(None);
    }
    if kind != DEVPROP_TYPE_STRING {
        return Ok(None);
    }
    // A string property is UTF-16, so a buffer of `u16` is aligned for it.
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    let mut size = u32::try_from(buffer.len() * 2).map_err(|_| CmError(CR_BUFFER_SMALL.0))?;
    // SAFETY: the buffer holds `size` bytes and lives until the call
    // returns; the other pointers as above.
    check(unsafe {
        CM_Get_DevNode_PropertyW(
            devinst,
            &key,
            &mut kind,
            Some(buffer.as_mut_ptr().cast()),
            &mut size,
            0,
        )
    })?;
    Ok(strings_of(&buffer).into_iter().next())
}

/// A registration for device instance events: each one is reported on the
/// channel it was registered with (a full channel already has one pending).
/// Dropping it removes the registration.
pub struct DeviceEvents {
    handle: HCMNOTIFICATION,
    /// The sender handed to Windows as the callback's context, from
    /// `Box::into_raw`; given back to a `Box` only once the registration is
    /// removed.
    events: *mut mpsc::Sender<()>,
}

// SAFETY: the handle and the pointer are only used to remove the
// registration and to free the sender, which any thread may do (only not
// the callback's own thread, which never holds this value).
unsafe impl Send for DeviceEvents {}

impl DeviceEvents {
    /// Registers for the events of every device instance on the computer:
    /// enumerated (a driver or not), started and removed.
    pub fn register(events: mpsc::Sender<()>) -> Result<Self, CmError> {
        let context = Box::into_raw(Box::new(events));
        let filter = CM_NOTIFY_FILTER {
            cbSize: u32::try_from(size_of::<CM_NOTIFY_FILTER>()).unwrap_or(u32::MAX),
            Flags: CM_NOTIFY_FILTER_FLAG_ALL_DEVICE_INSTANCES,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINSTANCE,
            // With the flag above, the instance ID must be empty: zeroes.
            ..CM_NOTIFY_FILTER::default()
        };
        let mut handle = HCMNOTIFICATION(std::ptr::null_mut());
        // SAFETY: `filter` and `handle` are valid for the call;
        // `device_event` matches the callback type; `context` stays valid
        // until the registration is removed (`Drop`), and on failure it is
        // freed below, as no callback ran.
        let registered = check(unsafe {
            CM_Register_Notification(
                &filter,
                Some(context.cast_const().cast()),
                Some(device_event),
                &mut handle,
            )
        });
        if let Err(error) = registered {
            // SAFETY: from `Box::into_raw` above, and Windows holds no copy.
            drop(unsafe { Box::from_raw(context) });
            return Err(error);
        }
        Ok(Self {
            handle,
            events: context,
        })
    }
}

impl Drop for DeviceEvents {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CM_Register_Notification`, and this
        // is not the callback's thread. Removing waits for a callback that
        // is running, which is why it must not run on that thread.
        match check(unsafe { CM_Unregister_Notification(self.handle) }) {
            // SAFETY: no callback runs any more, so nothing else uses the
            // context; it came from `Box::into_raw` in `register`.
            Ok(()) => drop(unsafe { Box::from_raw(self.events) }),
            // A callback may still come: the sender must stay, so it is
            // leaked (a few bytes, once per watch at most).
            Err(error) => tracing::warn!(%error, "cannot stop hearing of USB devices"),
        }
    }
}

/// Called by Windows on a thread of its own for every device instance event.
unsafe extern "system" fn device_event(
    _handle: HCMNOTIFICATION,
    context: *const c_void,
    _action: CM_NOTIFY_ACTION,
    _data: *const CM_NOTIFY_EVENT_DATA,
    _size: u32,
) -> u32 {
    // SAFETY: the context is the sender from `DeviceEvents::register`, which
    // stays alive until the registration is removed, and removing waits for
    // this callback to return.
    let events = unsafe { &*context.cast::<mpsc::Sender<()>>() };
    // Full: an event is pending already, which says the same. Closed: the
    // follower is gone and the registration about to be removed.
    let _pending_or_gone = events.try_send(());
    // ERROR_SUCCESS: the only answer allowed for these events.
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn a_list_of_strings_ends_at_the_empty_one() {
        let list = wide("USB\\A\0USB\\B\0\0");
        assert_eq!(strings_of(&list), ["USB\\A", "USB\\B"]);
    }

    #[test]
    fn an_empty_list_has_no_strings() {
        assert!(strings_of(&wide("\0")).is_empty());
        assert!(strings_of(&[]).is_empty());
    }

    #[test]
    fn a_string_property_ends_at_its_nul() {
        assert_eq!(strings_of(&wide("TinyThing\0\0")), ["TinyThing"]);
    }
}
