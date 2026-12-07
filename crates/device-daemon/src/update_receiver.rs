//! One Tray app connection's side of Device updates (over the update channel
//! or in a session): the parts as they arrive, handed to the transfer of the
//! kind their Begin started.

use crate::app_update::{self, AppUpdates};
use crate::os_update::{self, OsUpdates};
use protocol::{OsUpdateState, RefusedReason, UpdatePart};

/// The Device updates of one Tray app connection. A Begin abandons a
/// transfer under way, and so does dropping this (the connection ended).
#[derive(Debug)]
pub(crate) struct UpdateReceiver {
    app: AppUpdates,
    /// `None` without OS updates: every one is refused as unsupported.
    os: Option<OsUpdates>,
    transfer: Transfer,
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
    pub(crate) fn new(app: AppUpdates, os: Option<OsUpdates>) -> Self {
        Self {
            app,
            os,
            transfer: Transfer::None,
        }
    }

    pub(crate) async fn on_part(&mut self, part: UpdatePart) {
        match part {
            UpdatePart::BeginApp(head) => {
                // Abandoned before the checks: they may depend on it.
                self.transfer = Transfer::None;
                self.started().await;
                self.transfer = match app_update::receive::begin(&self.app, &head).await {
                    Some(receiving) => Transfer::App(Box::new(receiving)),
                    None => Transfer::Refused,
                };
            }
            UpdatePart::BeginOs(head) => {
                self.transfer = Transfer::None;
                self.started().await;
                self.transfer = match &self.os {
                    None => {
                        tracing::warn!("OS update refused: no OS updates on this Device");
                        self.app.answer_begin(|status| {
                            status.os_update = OsUpdateState::Refused {
                                reason: RefusedReason::Unsupported,
                                os: None,
                            };
                        });
                        Transfer::Refused
                    }
                    Some(os) => match os_update::receive::begin(os, &head).await {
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
                    let os = receiving.os();
                    if let Err(reason) = receiving.write(chunk).await {
                        self.transfer = Transfer::Refused;
                        self.refuse_os(reason, os);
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
                Transfer::Os(receiving) => {
                    let os = receiving.os();
                    if let Err(reason) = receiving.end().await {
                        self.refuse_os(reason, os);
                    }
                }
            },
        }
    }

    /// Waits until both kinds of Device update have got ready at start (the
    /// boot decided, a trial resumed): a Begin is checked only then, against
    /// what the start found, instead of being refused as busy while it runs.
    /// A Tray app takes Busy for an answer and does not send again before it
    /// connects anew. What arrives meanwhile waits in the connection.
    async fn started(&self) {
        self.app.opened().await;
        if let Some(os) = &self.os {
            os.opened().await;
        }
    }

    /// A chunk or an End without a Begin: refused in the App update's
    /// status, as no kind is known.
    fn out_of_order(&mut self) {
        self.transfer = Transfer::Refused;
        self.app.refuse(RefusedReason::OutOfOrder, None);
    }

    fn refuse_os(&self, reason: RefusedReason, os: protocol::PackageIdentity) {
        if let Some(updates) = &self.os {
            updates.refuse(reason, Some(os));
        }
    }
}
