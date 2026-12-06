//! The fonts the screen is drawn in, the same on the Device and in the
//! Simulator: Inter for Latin, Greek and Cyrillic, and Noto Sans CJK for
//! Chinese, Japanese and Korean titles. The Device has no other fonts.
//!
//! The font files are not part of the program: on the Device they sit in the
//! read-only TinyThing OS image (in [`DEFAULT_DIR`], with their licenses), so
//! an App update carries only the program and fonts change with an OS update.
//! On the Device they are mapped into memory, so only the pages of the
//! glyphs drawn are read. The Simulator and the tests read them whole from
//! the repository, where a mapped file could change underneath.

#[cfg(feature = "device")]
#[allow(unsafe_code)]
mod map;

use slint::fontique_012::fontique;
use std::io;
use std::path::{Path, PathBuf};

/// The font folder in the repository, for the Simulator and the tests.
pub const REPO_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fonts");

/// Where the fonts are unless the Device app is told otherwise: in the OS
/// image on the Device, in the repository for the Simulator.
pub const DEFAULT_DIR: &str = if cfg!(feature = "device") {
    "/usr/share/tinything/fonts"
} else {
    REPO_DIR
};

/// Inter's files, which make up the default family.
const INTER_FILES: [&str; 3] = ["Inter-Regular.ttf", "Inter-Light.ttf", "Inter-Bold.ttf"];
/// All of Noto Sans CJK's regional variants (JP, KR, SC, TC, HK) in one
/// collection, Regular only: CJK titles are drawn regular where Latin ones
/// are bold.
const CJK_FILE: &str = "NotoSansCJK-Regular.ttc";

/// The family Chinese, Japanese and Korean text falls back to. Han
/// characters take their Japanese forms.
const CJK_FAMILY: &str = "Noto Sans CJK JP";

/// Why the fonts could not be installed.
#[derive(Debug, thiserror::Error)]
pub enum FontsError {
    #[error(transparent)]
    Missing(#[from] FontsMissing),
    /// Slint takes the fonts only before its first window.
    #[error("Slint did not take the fonts: {0}")]
    NotTaken(#[from] slint::PlatformError),
}

/// A font file the Device app needs is not in the font folder, or not usable.
#[derive(Debug, thiserror::Error)]
pub enum FontsMissing {
    #[error("cannot read the font file {path}: {error}")]
    Unreadable {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("the font file {path} holds no font")]
    NotAFont { path: PathBuf },
}

/// Makes the fonts in `dir` the only ones Slint draws with: text without a
/// `font-family` is drawn in Inter, and what Inter lacks in Noto Sans CJK.
/// Call before the first window is created, on the thread that draws.
pub fn install_from(dir: &Path) -> Result<(), FontsError> {
    let collection = load(dir)?;
    slint::fontique_012::set_shared_collection(collection)?;
    Ok(())
}

/// [`install_from`] the repository's font folder ([`REPO_DIR`]), as the
/// Seam 3 tests draw.
pub fn install_repo_fonts() -> Result<(), FontsError> {
    install_from(Path::new(REPO_DIR))
}

/// The font collection of the fonts in `dir`, with Inter and then Noto Sans
/// CJK as the generic sans-serif families.
fn load(dir: &Path) -> Result<fontique::Collection, FontsMissing> {
    let mut collection = fontique::Collection::new(fontique::CollectionOptions {
        system_fonts: false,
        ..Default::default()
    });
    let mut inter = Vec::new();
    for file in INTER_FILES {
        for family in register(&mut collection, &dir.join(file))? {
            if !inter.contains(&family) {
                inter.push(family);
            }
        }
    }
    let cjk_fonts = register(&mut collection, &dir.join(CJK_FILE))?;
    let cjk = collection
        .family_id(CJK_FAMILY)
        .or_else(|| cjk_fonts.first().copied());
    let families: Vec<_> = inter.iter().copied().chain(cjk).collect();
    for generic in [
        fontique::GenericFamily::SystemUi,
        fontique::GenericFamily::SansSerif,
        fontique::GenericFamily::UiSansSerif,
    ] {
        collection.set_generic_families(generic, families.iter().copied());
    }
    Ok(collection)
}

/// Maps the font file at `path` and adds its fonts; returns their families.
fn register(
    collection: &mut fontique::Collection,
    path: &Path,
) -> Result<Vec<fontique::FamilyId>, FontsMissing> {
    let data = font_data(path).map_err(|error| FontsMissing::Unreadable {
        path: path.to_owned(),
        error,
    })?;
    let families: Vec<_> = collection
        .register_fonts(data, None)
        .into_iter()
        .map(|(family, _)| family)
        .collect();
    if families.is_empty() {
        return Err(FontsMissing::NotAFont {
            path: path.to_owned(),
        });
    }
    Ok(families)
}

/// The whole font file at `path`: mapped on the Device.
#[cfg(feature = "device")]
#[allow(unsafe_code)]
fn font_data(path: &Path) -> io::Result<fontique::Blob<u8>> {
    // SAFETY: the font folder is the read-only squashfs of the OS image
    // (`DEFAULT_DIR`), which nothing can change while the Device app runs;
    // an OS update writes the other Slot. A `--fonts` folder elsewhere must
    // stay unchanged as long as the Device app runs: that is the operator's
    // responsibility, as the option says.
    unsafe { map::map(path) }
}

/// The whole font file at `path`: read into memory in the Simulator and the
/// tests, whose font folder is writable.
#[cfg(not(feature = "device"))]
fn font_data(path: &Path) -> io::Result<fontique::Blob<u8>> {
    std::fs::read(path).map(fontique::Blob::from)
}

#[cfg(test)]
mod tests {
    // Test code fails loudly on purpose.
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn text_falls_back_from_inter_to_noto_sans_cjk() {
        let mut collection = load(Path::new(REPO_DIR)).unwrap();

        let chain: Vec<_> = collection
            .generic_families(fontique::GenericFamily::SansSerif)
            .collect();
        let names: Vec<_> = chain
            .into_iter()
            .map(|family| collection.family_name(family).unwrap().to_owned())
            .collect();

        assert_eq!(names.first().map(String::as_str), Some("Inter"));
        assert_eq!(names.last().map(String::as_str), Some("Noto Sans CJK JP"));
    }
}
