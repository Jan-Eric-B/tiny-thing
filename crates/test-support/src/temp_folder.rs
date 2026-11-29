//! A folder of its own under the temporary folder, for tests that write files.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// An empty folder that exists until this is dropped, which removes it and
/// everything in it. Its name is unique to the test process and the call, so
/// tests run in parallel without meeting.
#[derive(Debug)]
pub struct TempFolder(PathBuf);

impl TempFolder {
    /// A new empty folder; `name` only tells people looking at the temporary
    /// folder which test it is for.
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "tiny-thing-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
