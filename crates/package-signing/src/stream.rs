//! The check of a stretch of payload against the length and hash a
//! manifest states for it.

use protocol::{RefusedReason, Sha256Hash};
use sha2::{Digest, Sha256};

/// The check of a stretch of payload that arrives in chunks against the
/// length and SHA-256 a manifest states for it.
#[derive(Debug)]
pub struct StreamCheck {
    expected_len: u64,
    expected_sha256: Sha256Hash,
    received: u64,
    hasher: Sha256,
}

impl StreamCheck {
    #[must_use]
    pub fn new(len: u64, sha256: Sha256Hash) -> Self {
        Self {
            expected_len: len,
            expected_sha256: sha256,
            received: 0,
            hasher: Sha256::new(),
        }
    }

    /// The next chunk. A stretch that runs past its length is refused here,
    /// as soon as it does.
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), StreamError> {
        let received = self.received + chunk.len() as u64;
        if received > self.expected_len {
            return Err(StreamError::Length {
                expected: self.expected_len,
                received,
            });
        }
        self.received = received;
        self.hasher.update(chunk);
        Ok(())
    }

    /// How many bytes are still to come.
    #[must_use]
    pub fn remaining(&self) -> u64 {
        self.expected_len - self.received
    }

    /// The end of the stretch: checks its length and hash.
    pub fn finish(self) -> Result<(), StreamError> {
        if self.received != self.expected_len {
            return Err(StreamError::Length {
                expected: self.expected_len,
                received: self.received,
            });
        }
        if Sha256Hash(self.hasher.finalize().into()) != self.expected_sha256 {
            return Err(StreamError::HashMismatch);
        }
        Ok(())
    }
}

/// Why a stretch of payload is not what its manifest states. Its message
/// follows the name of the stretch ("the payload has ...").
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StreamError {
    /// It ended early (at the end) or ran past its length (as it arrived).
    #[error("{received} bytes where the manifest says {expected}")]
    Length { expected: u64, received: u64 },
    #[error("another hash than the manifest's")]
    HashMismatch,
}

/// What a Device reports for a payload that is not what its manifest
/// states, whatever the kind of package.
impl From<StreamError> for RefusedReason {
    fn from(_: StreamError) -> Self {
        Self::Damaged
    }
}
