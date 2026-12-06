//! Maps a font file into memory instead of reading it: only the pages of the
//! glyphs drawn are read, and the kernel can drop them again under memory
//! pressure. Only with the `device` feature, where the fonts sit on the
//! read-only OS image.

use slint::fontique_012::fontique::Blob;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

/// The whole file at `path`, mapped read-only, as font data.
///
/// # Safety
///
/// The file must not change (be written, shortened or replaced in place) for
/// as long as the returned data or any copy of it lives, which for installed
/// fonts is until the program ends: a mapped file that changes underneath is
/// undefined behavior.
pub unsafe fn map(path: &Path) -> io::Result<Blob<u8>> {
    let file = File::open(path)?;
    // SAFETY: the caller guarantees the file does not change while mapped.
    let mapped = unsafe { memmap2::Mmap::map(&file) }?;
    Ok(Blob::new(Arc::new(mapped)))
}
