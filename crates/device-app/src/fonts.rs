//! The fonts the screen is drawn in, the same on the Device and in the
//! Simulator: Inter for Latin, Greek and Cyrillic, and Noto Sans CJK for
//! Chinese, Japanese and Korean titles. The Device has no fonts of its own.
//!
//! The font files are built into the program, so an App update is one file
//! and the Device app has no font file to find. Mapped with the program
//! file, only the pages of the glyphs drawn are read into memory. Fonts in
//! the read-only OS image instead would make the program (and an App update)
//! about 20 MB smaller.

use slint::fontique_012::fontique;
use std::sync::Arc;

static INTER_REGULAR: &[u8] = include_bytes!("../fonts/Inter-Regular.ttf");
static INTER_LIGHT: &[u8] = include_bytes!("../fonts/Inter-Light.ttf");
static INTER_BOLD: &[u8] = include_bytes!("../fonts/Inter-Bold.ttf");
/// All of Noto Sans CJK's regional variants (JP, KR, SC, TC, HK) in one
/// collection, Regular only: CJK titles are drawn regular where Latin ones
/// are bold.
static NOTO_SANS_CJK: &[u8] = include_bytes!("../fonts/NotoSansCJK-Regular.ttc");

/// The family Chinese, Japanese and Korean text falls back to. Han
/// characters take their Japanese forms.
const CJK_FAMILY: &str = "Noto Sans CJK JP";

/// Makes the built-in fonts the only ones Slint draws with: text without a
/// `font-family` is drawn in Inter, and what Inter lacks in Noto Sans CJK.
/// Call before the first window is created.
pub fn install() -> Result<(), slint::PlatformError> {
    let mut collection = fontique::Collection::new(fontique::CollectionOptions {
        system_fonts: false,
        ..Default::default()
    });
    let mut inter = Vec::new();
    for data in [INTER_REGULAR, INTER_LIGHT, INTER_BOLD] {
        for (family, _) in collection.register_fonts(fontique::Blob::new(Arc::new(data)), None) {
            if !inter.contains(&family) {
                inter.push(family);
            }
        }
    }
    let cjk_fonts = collection.register_fonts(fontique::Blob::new(Arc::new(NOTO_SANS_CJK)), None);
    let cjk = collection
        .family_id(CJK_FAMILY)
        .or_else(|| cjk_fonts.first().map(|(family, _)| *family));
    let families: Vec<_> = inter.iter().copied().chain(cjk).collect();
    for generic in [
        fontique::GenericFamily::SystemUi,
        fontique::GenericFamily::SansSerif,
        fontique::GenericFamily::UiSansSerif,
    ] {
        collection.set_generic_families(generic, families.iter().copied());
    }
    slint::fontique_012::set_shared_collection(collection)
}
