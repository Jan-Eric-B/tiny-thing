//! One Tray app connection's side of Device updates (over the update channel
//! or in a session): the parts as they arrive, handed to the transfer of the
//! kind their Begin started.
//!
//! A Begin is checked at once, also while the Device daemon's start still
//! runs: it is then refused as busy, which a Tray app takes as "try again
//! later" (`RETRY_DELAY`), so the connection's other messages (Now Playing,
//! Volume, the Clock) are never held up behind it.

use crate::app_update::{self, AppUpdates};
use crate::os_update::{self, OsUpdates};
use protocol::{DeviceStatus, RefusedReason, UpdatePart};
use tokio::sync::watch;

/// The Device updates of one Tray app connection. A Begin abandons a
/// transfer under way, and so does dropping this (the connection ended).
#[derive(Debug)]
pub(crate) struct UpdateReceiver {
    app: AppUpdates,
    os: Os,
    transfer: Transfer,
}

/// Where a BeginOs goes.
#[derive(Debug)]
enum Os {
    Updates(OsUpdates),
    /// No OS updates: every one is refused as unsupported in this status.
    Without(watch::Sender<DeviceStatus>),
}

#[derive(Debug)]
enum Transfer {
    /// Nothing begun: a chunk or an End is out of order.
    None,
    App(Box<app_update::receive::Receiving>),
    Os(Box<os_update::receive::Receiving>),
    /// The transfer was refused: its remaining parts are dropped quietly.
    Refused,
}

impl UpdateReceiver {
    /// The Device updates of a connection, OS updates `os` if the Device
    /// daemon has them, reporting in `status`.
    pub(crate) fn new(
        app: AppUpdates,
        os: Option<OsUpdates>,
        status: watch::Sender<DeviceStatus>,
    ) -> Self {
        Self {
            app,
            os: os.map_or(Os::Without(status), Os::Updates),
            transfer: Transfer::None,
        }
    }

    pub(crate) async fn on_part(&mut self, part: UpdatePart) {
        match part {
            UpdatePart::BeginApp(head) => {
                // Abandoned before the checks: they may depend on it.
                self.transfer = Transfer::None;
                self.transfer = match app_update::receive::begin(&self.app, &head).await {
                    Some(receiving) => Transfer::App(Box::new(receiving)),
                    None => Transfer::Refused,
                };
            }
            UpdatePart::BeginOs(head) => {
                self.transfer = Transfer::None;
                self.transfer = match &self.os {
                    Os::Without(status) => {
                        os_update::receive::refuse_unsupported(status);
                        Transfer::Refused
                    }
                    Os::Updates(os) => match os_update::receive::begin(os, &head).await {
                        Some(receiving) => Transfer::Os(Box::new(receiving)),
                        None => Transfer::Refused,
                    },
                };
            }
            UpdatePart::Chunk(chunk) => match &mut self.transfer {
                Transfer::None => self.out_of_order(),
                Transfer::Refused => {}
                Transfer::App(receiving) => {
                    let app = receiving.app();
                    if let Err(reason) = receiving.write(chunk).await {
                        self.transfer = Transfer::Refused;
                        self.app.refuse(reason, Some(app));
                    }
                }
                Transfer::Os(receiving) => {
                    if receiving.write(chunk).await.is_err() {
                        self.transfer = Transfer::Refused;
                    }
                }
            },
            UpdatePart::End => match std::mem::replace(&mut self.transfer, Transfer::None) {
                Transfer::None => self.out_of_order(),
                Transfer::Refused => {}
                Transfer::App(receiving) => {
                    let app = receiving.app();
                    if let Err(reason) = receiving.end().await {
                        self.app.refuse(reason, Some(app));
                    }
                }
                Transfer::Os(receiving) => receiving.end().await,
            },
        }
    }

    /// A chunk or an End without a Begin: refused in the App update's
    /// status, as no kind is known.
    fn out_of_order(&mut self) {
        self.transfer = Transfer::Refused;
        self.app.refuse(RefusedReason::OutOfOrder, None);
    }
}
