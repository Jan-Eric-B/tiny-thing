//! What the tests of the Tray core share about OS packages.

use super::{BundledOs, OsOrigin};
use os_package::SigningKey;
use protocol::SoftwareVersion;
use test_support::TempFolder;

/// An OS package of TinyThing OS `version`, offered from a file in a folder
/// of its own, which goes when this is dropped.
#[derive(Debug)]
pub(crate) struct OfferedOs {
    pub(crate) bundled: BundledOs,
    _folder: TempFolder,
}

impl OfferedOs {
    /// The same package, but its payload cannot be read.
    pub(crate) fn unreadable(self) -> Self {
        Self {
            bundled: self.bundled.unreadable(),
            _folder: self._folder,
        }
    }
}

/// A package with a payload of three chunks and a bit.
pub(crate) fn offered(version: SoftwareVersion) -> OfferedOs {
    let folder = TempFolder::new("offered-os");
    let boot: Vec<u8> = (0..20_000).map(|i| (i % 249) as u8 + 1).collect();
    let root: Vec<u8> = (0..180_000).map(|i| (i % 241) as u8).collect();
    let package =
        os_package::build(version, &boot, &root, &SigningKey::from_bytes(&[7; 32])).unwrap();
    let path = folder.path().join("tinything-os.ttos");
    package
        .write_to(&mut std::fs::File::create(&path).unwrap())
        .unwrap();
    OfferedOs {
        bundled: BundledOs::read(&path, OsOrigin::Bundled).unwrap(),
        _folder: folder,
    }
}
