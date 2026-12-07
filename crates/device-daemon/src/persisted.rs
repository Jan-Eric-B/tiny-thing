//! What the Device daemon keeps in a file across restarts and reboots (the
//! App update `state`, the OS update `state`): a format byte, then the value
//! in postcard, replaced whole by a rename so a reader sees the old or the
//! new file and never a mix.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// A file's bytes that are not a value this Device daemon can read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum FormatError {
    /// Empty, or a format this Device daemon does not know (`None`: empty).
    #[error("a state of unknown format {0:?}")]
    Format(Option<u8>),
    /// The format byte is right, what follows is not.
    #[error("a damaged state: {0}")]
    Damaged(String),
}

/// `format`, then `value` in postcard.
pub(crate) fn encode<T: Serialize>(format: u8, value: &T) -> Vec<u8> {
    let mut bytes = vec![format];
    // Plain data; postcard fails only on types it cannot encode.
    bytes.extend(postcard::to_stdvec(value).unwrap_or_default());
    bytes
}

/// Reads what [`encode`] wrote with `format`: anything else (another format
/// byte, bytes missing or left over) is an error.
pub(crate) fn decode<T: DeserializeOwned>(format: u8, bytes: &[u8]) -> Result<T, FormatError> {
    match bytes.split_first() {
        Some((&first, rest)) if first == format => match postcard::take_from_bytes::<T>(rest) {
            Ok((value, [])) => Ok(value),
            Ok((_, extra)) => Err(FormatError::Damaged(format!(
                "{} bytes after the state",
                extra.len()
            ))),
            Err(error) => Err(FormatError::Damaged(error.to_string())),
        },
        Some((&other, _)) => Err(FormatError::Format(Some(other))),
        None => Err(FormatError::Format(None)),
    }
}

/// Writes `bytes` to a temporary file beside `path`, syncs it and renames it
/// over `path`, then syncs the folder: on disk before this returns.
pub(crate) fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".new");
    let temporary = PathBuf::from(temporary);
    let mut file = File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)?;
    match path.parent() {
        Some(parent) => sync_folder(parent),
        None => Ok(()),
    }
}

/// Puts the entries of the folder at `path` on disk.
#[cfg(unix)]
pub(crate) fn sync_folder(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
pub(crate) fn sync_folder(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct Value {
        number: u32,
        text: String,
    }

    fn value() -> Value {
        Value {
            number: 300,
            text: "kept".to_owned(),
        }
    }

    #[test]
    fn a_value_reads_back_as_written_after_its_format_byte() {
        let bytes = encode(7, &value());

        assert_eq!(bytes[0], 7);
        assert_eq!(decode::<Value>(7, &bytes), Ok(value()));
    }

    #[test]
    fn another_format_or_damaged_bytes_do_not_read() {
        let bytes = encode(7, &value());

        assert_eq!(
            decode::<Value>(8, &bytes),
            Err(FormatError::Format(Some(7)))
        );
        assert_eq!(decode::<Value>(7, &[]), Err(FormatError::Format(None)));
        assert!(matches!(
            decode::<Value>(7, &bytes[..bytes.len() - 1]),
            Err(FormatError::Damaged(_))
        ));
        assert!(matches!(
            decode::<Value>(7, &[bytes.as_slice(), &[0]].concat()),
            Err(FormatError::Damaged(_))
        ));
    }

    #[test]
    fn a_replaced_file_holds_only_the_new_bytes() {
        let folder = test_support::TempFolder::new("persisted-replace");
        let path = folder.path().join("state");
        write_replacing(&path, b"a longer first state").unwrap();

        write_replacing(&path, b"second").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"second");
        assert!(!folder.path().join("state.new").exists());
    }
}
