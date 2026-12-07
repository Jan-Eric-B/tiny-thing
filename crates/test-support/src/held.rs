//! A point a fake's blocking call waits at while a test holds it
//! ([`HoldPoint`], [`Held`]).

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// Where a fake's blocking call waits while a test holds it. Clones share it.
#[derive(Debug, Clone, Default)]
pub(crate) struct HoldPoint(Arc<(Mutex<bool>, Condvar)>);

impl HoldPoint {
    /// Holds every call that passes here until the returned guard is dropped.
    pub(crate) fn hold(&self) -> Held {
        *lock(&self.0.0) = true;
        Held(self.clone())
    }

    /// Waits here while held. Blocks.
    pub(crate) fn pass(&self) {
        let (held, let_go) = &*self.0;
        let mut held = lock(held);
        while *held {
            held = let_go.wait(held).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Calls held at a fake's point until this is dropped (for example
/// [`FakeBoot::hold_env_reads`](crate::FakeBoot::hold_env_reads)).
#[must_use = "the calls go on as soon as the guard is dropped"]
#[derive(Debug)]
pub struct Held(HoldPoint);

impl Drop for Held {
    fn drop(&mut self) {
        *lock(&self.0.0.0) = false;
        self.0.0.1.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
