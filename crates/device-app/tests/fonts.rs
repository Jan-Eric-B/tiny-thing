//! The fonts come from a folder (on the Device, in the read-only OS image),
//! not from the program. A folder without them, or with a damaged one, ends
//! the Device app with an error, so that an App update that does not fit the
//! OS image rolls back.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::fonts::{self, FontsError, FontsMissing};

#[test]
fn the_fonts_in_the_repository_install() {
    fonts::install_repo_fonts().unwrap();
}

#[test]
fn an_empty_folder_has_no_fonts() {
    let empty = tempfile::tempdir().unwrap();

    let result = fonts::install_from(empty.path());

    assert!(
        matches!(
            result,
            Err(FontsError::Missing(FontsMissing::Unreadable { .. }))
        ),
        "{result:?}"
    );
}

#[test]
fn a_damaged_font_file_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(fonts::REPO_DIR).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), folder.path().join(entry.file_name())).unwrap();
    }
    let damaged = folder.path().join("Inter-Bold.ttf");
    std::fs::write(&damaged, b"not a font, just a few bytes of text").unwrap();

    let result = fonts::install_from(folder.path());

    match result {
        Err(FontsError::Missing(FontsMissing::NotAFont { path })) => assert_eq!(path, damaged),
        other => panic!("{other:?}"),
    }
}
