//! A Device's OS update history for tests ([`FakeHistory`]): the real
//! [`HistoryFolder`] in a temporary folder, on the data partition of the
//! Device a [`FakeBoot`] stands for, so it shares that Device's power. A test
//! counts its saves, and can cut one short as a power loss does or have it
//! fail ([`FakeHistory::cut_save`], [`SaveCut`]).

use crate::FakeBoot;
use device_daemon::os_update::{HistoryFolder, HistoryStorage};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// How the save of the history a test picked ([`FakeHistory::cut_save`])
/// ends. A power loss during a save ends as one of the first two: the
/// history is replaced all or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveCut {
    /// The power goes just before the save: the old history stays.
    PowerLostBefore,
    /// The save is done, and the power goes just after it.
    PowerLostAfter,
    /// The save fails, saving nothing, and the Device runs on.
    Fails,
}

/// A Device's OS update history for tests ([module docs](self)). Clones
/// share it.
#[derive(Debug, Clone)]
pub struct FakeHistory {
    folder: HistoryFolder,
    /// The Device whose power the data partition shares.
    device: FakeBoot,
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    /// How many saves were tried, whatever became of them.
    attempts: usize,
    /// How many saves reached the storage.
    saves: usize,
    /// The attempt to cut short, and how.
    cut: Option<(usize, SaveCut)>,
    /// The attempt cut short, once it was.
    cut_at: Option<usize>,
}

impl FakeHistory {
    /// The history in `folder` (a [`HistoryFolder`]: made at the first save)
    /// of the Device `device` stands for: no save reaches it while that
    /// Device has no power ([`FakeBoot::power_lost`]), and a save cut short
    /// by a power loss takes the Device's power ([`FakeBoot::lose_power`]).
    pub fn new(folder: &Path, device: &FakeBoot) -> Self {
        Self {
            folder: HistoryFolder::new(folder),
            device: device.clone(),
            state: Arc::default(),
        }
    }

    /// How many saves have been tried so far, also those that failed or were
    /// cut short: the number the next one gets for
    /// [`cut_save`](Self::cut_save).
    pub fn save_attempts(&self) -> usize {
        self.state().attempts
    }

    /// How many saves have reached the storage.
    pub fn saves(&self) -> usize {
        self.state().saves
    }

    /// Cuts the save numbered `attempt` (as [`save_attempts`](Self::save_attempts)
    /// counts) short as `cut` says. A power loss leaves the Device without
    /// power: every save after it, and every write of its boot environment,
    /// fails until the next [`FakeBoot::reboot`].
    pub fn cut_save(&self, attempt: usize, cut: SaveCut) {
        let mut state = self.state();
        state.cut = Some((attempt, cut));
        state.cut_at = None;
    }

    /// The save [`cut_save`](Self::cut_save) picked, once it was cut short.
    pub fn save_cut(&self) -> Option<usize> {
        self.state().cut_at
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl HistoryStorage for FakeHistory {
    fn read(&self) -> io::Result<Option<Vec<u8>>> {
        self.folder.read()
    }

    fn save(&self, bytes: &[u8]) -> io::Result<()> {
        let attempt = {
            let mut state = self.state();
            state.attempts += 1;
            state.attempts - 1
        };
        if self.device.power_lost() {
            return Err(io::Error::other("the Device has no power"));
        }
        let cut = {
            let mut state = self.state();
            match state.cut {
                Some((at, cut)) if at == attempt => {
                    state.cut = None;
                    state.cut_at = Some(attempt);
                    Some(cut)
                }
                _ => None,
            }
        };
        match cut {
            Some(SaveCut::PowerLostBefore) => {
                self.device.lose_power();
                return Err(io::Error::other("the power went before the save"));
            }
            Some(SaveCut::Fails) => return Err(io::Error::other("the fake save failed")),
            Some(SaveCut::PowerLostAfter) | None => {}
        }
        self.folder.save(bytes)?;
        self.state().saves += 1;
        if cut == Some(SaveCut::PowerLostAfter) {
            self.device.lose_power();
        }
        Ok(())
    }

    fn set_aside(&self) -> io::Result<()> {
        self.folder.set_aside()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TempFolder;

    fn history() -> (TempFolder, FakeBoot, FakeHistory) {
        let folder = TempFolder::new("fake-history");
        let boot = FakeBoot::flashed();
        let history = FakeHistory::new(&folder.path().join("os"), &boot);
        (folder, boot, history)
    }

    #[test]
    fn saves_are_counted_and_read_back() {
        let (_folder, _boot, history) = history();
        assert_eq!(history.read().unwrap(), None);

        history.save(b"one").unwrap();
        history.save(b"two").unwrap();

        assert_eq!(history.read().unwrap().as_deref(), Some(&b"two"[..]));
        assert_eq!((history.save_attempts(), history.saves()), (2, 2));
    }

    #[test]
    fn a_failing_save_saves_nothing_once_and_the_device_runs_on() {
        let (_folder, boot, history) = history();
        history.save(b"one").unwrap();
        history.cut_save(1, SaveCut::Fails);

        assert!(history.save(b"two").is_err());
        assert_eq!(history.save_cut(), Some(1));
        assert_eq!(history.read().unwrap().as_deref(), Some(&b"one"[..]));
        assert!(!boot.power_lost());
        history.save(b"three").unwrap();
        assert_eq!((history.save_attempts(), history.saves()), (3, 2));
    }

    #[test]
    fn a_power_loss_before_a_save_keeps_the_old_history_until_the_next_boot() {
        let (_folder, boot, history) = history();
        history.save(b"one").unwrap();
        history.cut_save(1, SaveCut::PowerLostBefore);

        assert!(history.save(b"two").is_err());
        assert!(boot.power_lost());
        assert!(history.save(b"three").is_err());
        assert_eq!(history.read().unwrap().as_deref(), Some(&b"one"[..]));

        boot.reboot();
        history.save(b"four").unwrap();
        assert_eq!(history.read().unwrap().as_deref(), Some(&b"four"[..]));
    }

    #[test]
    fn a_power_loss_after_a_save_keeps_it_and_takes_the_devices_power() {
        let (_folder, boot, history) = history();
        history.cut_save(0, SaveCut::PowerLostAfter);

        history.save(b"one").unwrap();

        assert!(boot.power_lost());
        assert!(history.save(b"two").is_err());
        assert_eq!(history.read().unwrap().as_deref(), Some(&b"one"[..]));
    }

    #[test]
    fn no_save_reaches_the_history_while_the_device_has_no_power() {
        let (_folder, boot, history) = history();
        boot.lose_power();

        assert!(history.save(b"one").is_err());

        assert_eq!(history.read().unwrap(), None);
        assert_eq!((history.save_attempts(), history.saves()), (1, 0));
    }
}
