use super::Notifier;
use crate::guidance::GuidanceKind;
use std::sync::{Arc, Mutex, PoisonError};

/// A [`Notifier`] that records what it is asked to announce, for tests.
///
/// Clones share the same record.
#[derive(Debug, Clone, Default)]
pub struct FakeNotifier {
    shown: Arc<Mutex<Vec<GuidanceKind>>>,
}

impl FakeNotifier {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every kind of guidance announced so far, in order.
    pub fn shown(&self) -> Vec<GuidanceKind> {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Notifier for FakeNotifier {
    fn announce(&self, kind: GuidanceKind) {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(kind);
    }
}
