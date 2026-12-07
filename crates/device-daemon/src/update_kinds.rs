//! What App and OS updates share: which kind is under way, so that each
//! refuses the other's Begin as busy (ticket 14), and the answer to a Begin
//! of either kind, counted in the Device status (ADR-0009).
//!
//! An App update installed into an OS that is about to be left, or a Slot
//! switch under a Device app on trial, would judge the wrong thing: the
//! Device app would be tried on another OS than the one it runs on from
//! then on.

use protocol::{DeviceStatus, UpdateStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;

/// A kind of Device update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateKind {
    App,
    Os,
}

/// Which kinds of Device update are under way; cheap to clone, clones share
/// it. A kind is under way from the moment it can no longer be abandoned by
/// a Begin of the other kind: while it gets ready at start, while it
/// installs, and until it is kept or rolled back (App) or the Device has
/// rebooted into it and Confirmed it (OS). A transfer still arriving is not:
/// a Begin abandons it (ADR-0009).
#[derive(Debug, Clone, Default)]
pub(crate) struct UnderWay(Arc<[AtomicBool; 2]>);

impl UnderWay {
    pub(crate) fn set(&self, kind: UpdateKind, under_way: bool) {
        self.flag(kind).store(under_way, Ordering::SeqCst);
    }

    pub(crate) fn is(&self, kind: UpdateKind) -> bool {
        self.flag(kind).load(Ordering::SeqCst)
    }

    fn flag(&self, kind: UpdateKind) -> &AtomicBool {
        match kind {
            UpdateKind::App => &self.0[0],
            UpdateKind::Os => &self.0[1],
        }
    }
}

/// Publishes the answer to a Begin of either kind: `change`, with the Begin
/// counted ([`UpdateStatus::begins`]), so the answer always goes out, also
/// when it shows what the status showed before (ADR-0009).
pub(crate) fn answer_begin(
    status: &watch::Sender<DeviceStatus>,
    change: impl FnOnce(&mut UpdateStatus),
) {
    status.send_modify(|status| {
        change(&mut status.update);
        status.update.begins = status.update.begins.wrapping_add(1);
    });
}

/// Changes the update fields of the Device status; sent only if they
/// changed.
pub(crate) fn set_status(
    status: &watch::Sender<DeviceStatus>,
    change: impl FnOnce(&mut UpdateStatus),
) {
    status.send_if_modified(|status| {
        let before = status.update.clone();
        change(&mut status.update);
        status.update != before
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_is_under_way_on_its_own_and_clones_share_it() {
        let under_way = UnderWay::default();
        let clone = under_way.clone();

        clone.set(UpdateKind::Os, true);

        assert!(under_way.is(UpdateKind::Os));
        assert!(!under_way.is(UpdateKind::App));
        clone.set(UpdateKind::Os, false);
        assert!(!under_way.is(UpdateKind::Os));
    }
}
