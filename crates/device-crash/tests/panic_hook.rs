//! The panic hook writes a crash report. The hook is process-wide, so this
//! file holds the one test that installs it.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_crash::{CrashDir, install_panic_hook};
use test_support::TempFolder;

#[test]
fn a_panic_leaves_a_crash_report_with_where_and_why() {
    let folder = TempFolder::new("panic-hook");
    install_panic_hook(CrashDir::new(folder.path()), "device-app", "1.2.3");

    let result = std::panic::catch_unwind(|| {
        panic!("the dial broke");
    });

    assert!(result.is_err());
    let reports = CrashDir::new(folder.path()).reports();
    assert_eq!(reports.len(), 1);
    let text = &reports[0].text();
    assert!(text.contains("device-app 1.2.3"), "{text}");
    assert!(text.contains("the dial broke"), "{text}");
    assert!(text.contains("panic_hook.rs"), "the place: {text}");
}
