//! Device update keys as files: one key signs App and OS packages alike.
//!
//! Both halves of a key pair are text files holding one line: the key's 32
//! bytes as 64 lowercase hex digits. The secret half is `<name>.key` (the
//! Ed25519 seed), the public half `<name>.pub`. Whitespace around the digits
//! is ignored when reading, so a key can be pasted with a line break.
//!
//! A Device trusts the public keys in one folder: every `*.pub` file in it,
//! other files ignored. A folder that does not exist trusts nothing, and
//! with nothing trusted every package is refused.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use ed25519_dalek::{SigningKey, VerifyingKey};

/// The public keys a Device accepts update packages (App and OS) from.
#[derive(Debug, Clone, Default)]
pub struct TrustedKeys {
    pub(crate) keys: Vec<VerifyingKey>,
}

impl TrustedKeys {
    /// No key at all: every package is refused.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    pub fn from_keys(keys: impl IntoIterator<Item = VerifyingKey>) -> Self {
        Self {
            keys: keys.into_iter().collect(),
        }
    }

    /// Every `*.pub` file in `folder`. A missing folder trusts nothing; a
    /// file that is not a public key is an error, so a broken image does not
    /// quietly drop the key it was meant to trust.
    pub fn load(folder: &Path) -> Result<Self, KeyError> {
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::none()),
            Err(source) => return Err(KeyError::io(folder, source)),
        };
        let mut paths = Vec::new();
        for entry in entries {
            let path = entry.map_err(|source| KeyError::io(folder, source))?.path();
            if path.extension().is_some_and(|extension| extension == "pub") {
                paths.push(path);
            }
        }
        paths.sort();
        let keys = paths
            .iter()
            .map(|path| read_verifying_key(path))
            .collect::<Result<_, _>>()?;
        Ok(Self { keys })
    }

    /// How many keys are trusted, for the Device daemon's log.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// A key file that cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: not an update key (expected 64 hex digits)", path.display())]
    Invalid { path: PathBuf },
}

impl KeyError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

/// Reads the secret half of a key pair (`<name>.key`).
pub fn read_signing_key(path: &Path) -> Result<SigningKey, KeyError> {
    let file = fs::File::open(path).map_err(|source| KeyError::io(path, source))?;
    read_signing_key_from(file, path)
}

/// Reads the secret half of a key pair from `reader` (the text of a
/// `<name>.key` file), naming it `name` in errors: a key piped in, which
/// never lands in a file.
pub fn read_signing_key_from(mut reader: impl Read, name: &Path) -> Result<SigningKey, KeyError> {
    let mut text = String::new();
    reader
        .read_to_string(&mut text)
        .map_err(|source| KeyError::io(name, source))?;
    let bytes = decode_hex(text.trim()).ok_or_else(|| KeyError::Invalid {
        path: name.to_path_buf(),
    })?;
    Ok(SigningKey::from_bytes(&bytes))
}

/// Reads the public half of a key pair (`<name>.pub`).
pub fn read_verifying_key(path: &Path) -> Result<VerifyingKey, KeyError> {
    VerifyingKey::from_bytes(&read_key_bytes(path)?).map_err(|_| KeyError::Invalid {
        path: path.to_path_buf(),
    })
}

/// Makes a new key pair from the operating system's random source and
/// writes it to `<stem>.key` and `<stem>.pub`. Never replaces an existing
/// file: losing a release key strands every Device that trusts it. Writes
/// both files or neither. On Unix the `.key` file is made readable by its
/// owner only (0600); on Windows it inherits the folder's ACL, so a release
/// key made there needs its ACL narrowed by hand (keys/README.md).
pub fn write_key_pair(stem: &Path) -> Result<VerifyingKey, KeyError> {
    let secret_path = stem.with_extension("key");
    let public_path = stem.with_extension("pub");
    for path in [&secret_path, &public_path] {
        if path.exists() {
            return Err(KeyError::io(
                path,
                io::Error::new(io::ErrorKind::AlreadyExists, "already exists"),
            ));
        }
    }
    let mut seed = [0; 32];
    getrandom::fill(&mut seed)
        .map_err(|error| KeyError::io(&secret_path, io::Error::other(error.to_string())))?;
    let key = SigningKey::from_bytes(&seed);
    write_new(&secret_path, &hex_line(key.as_bytes()), true)?;
    let public = key.verifying_key();
    if let Err(error) = write_new(&public_path, &hex_line(public.as_bytes()), false) {
        // A secret key without its public half would sign packages no
        // Device can be told to trust; leave neither.
        let _ = fs::remove_file(&secret_path);
        return Err(error);
    }
    Ok(public)
}

fn read_key_bytes(path: &Path) -> Result<[u8; 32], KeyError> {
    let text = fs::read_to_string(path).map_err(|source| KeyError::io(path, source))?;
    decode_hex(text.trim()).ok_or_else(|| KeyError::Invalid {
        path: path.to_path_buf(),
    })
}

fn write_new(path: &Path, contents: &str, secret: bool) -> Result<(), KeyError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = secret;
    let mut file = options
        .open(path)
        .map_err(|source| KeyError::io(path, source))?;
    if let Err(source) = file.write_all(contents.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(KeyError::io(path, source));
    }
    Ok(())
}

fn hex_line(bytes: &[u8; 32]) -> String {
    let mut line: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    line.push('\n');
    line
}

fn decode_hex(text: &str) -> Option<[u8; 32]> {
    let digits = text.as_bytes();
    if digits.len() != 64 || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, pair) in bytes.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
        let pair = std::str::from_utf8(pair).ok()?;
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}
