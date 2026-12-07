use super::Notifier;
use std::sync::{Arc, Mutex, PoisonError};

/// A notification a [`FakeNotifier`] was asked to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
}

/// A [`Notifier`] that records what it is asked to show, for tests.
///
/// Clones share the same record.
#[derive(Debug, Clone, Default)]
pub struct FakeNotifier {
    shown: Arc<Mutex<Vec<Notification>>>,
}

impl FakeNotifier {
    pub fn new() -> Self {
        Self::default()
    }

    /// Everything shown so far, in order.
    pub fn shown(&self) -> Vec<Notification> {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Notifier for FakeNotifier {
    fn notify(&self, title: &str, body: &str) {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Notification {
                title: title.to_owned(),
                body: body.to_owned(),
            });
    }
}
