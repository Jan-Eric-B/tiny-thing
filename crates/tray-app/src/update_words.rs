//! The words of the Device info lines about Device updates: a failed App
//! update or OS update says which version failed and why, and which version
//! the Device kept; the TinyThing OS version says which kind of image it is.
//! Pure, so it is tested without a window.

use protocol::{
    FallbackReason, ImageKind, OsIdentity, RefusedReason, RollbackReason, SoftwareVersion,
};
use tray_core::app_update::{AppUpdateProgress, UpdateFailure};
use tray_core::os_update::{OsUpdateFailure, OsUpdateProgress};

/// The Device info's TinyThing OS version: the version, then the kind of
/// image ("0.2.0, dev image"); only the version for an image that does not
/// state its kind.
pub fn os_version_line(os: OsIdentity) -> String {
    let version = os.version;
    match os.image {
        ImageKind::Release => format!("{version}, release image"),
        ImageKind::Dev => format!("{version}, dev image"),
        ImageKind::NotStated => version.to_string(),
        ImageKind::Unknown(_) => format!("{version}, unknown kind of image"),
    }
}

/// The Device info line about the App update `progress`: only a failed one
/// has something to say: which version failed and why, and which version the
/// Device kept when it can tell.
pub fn app_update_line(progress: AppUpdateProgress) -> Option<String> {
    let AppUpdateProgress::Failed {
        version,
        kept,
        reason,
    } = progress
    else {
        return None;
    };
    Some(failed_line("App", version, kept, failure_words(reason)))
}

/// Why an App update failed, in the words the Settings window uses (the
/// reasons of a rolled-back trial as the glossary names its steps, the ones of
/// a refusal in plain English).
fn failure_words(reason: UpdateFailure) -> &'static str {
    match reason {
        UpdateFailure::RolledBack(reason) => match reason {
            RollbackReason::Crashed => "crashed",
            RollbackReason::NeverHealthy => "never showed up",
            RollbackReason::WrongVersion => "wrong version",
            RollbackReason::Interrupted => "interrupted",
            RollbackReason::Unknown(_) => "unknown reason",
        },
        UpdateFailure::Refused(reason) => refusal_words(reason),
    }
}

/// Why the Device refused a package, in plain English.
fn refusal_words(reason: RefusedReason) -> &'static str {
    match reason {
        RefusedReason::Malformed => "not a valid package",
        RefusedReason::UntrustedKey => "signing key not trusted",
        RefusedReason::BadSignature => "bad signature",
        RefusedReason::WrongTarget => "built for another kind of Device",
        RefusedReason::LocalProtocol => "Device app and Device daemon do not match",
        RefusedReason::TooLarge => "too large",
        RefusedReason::Damaged => "damaged",
        RefusedReason::FailedBefore => "rolled back before",
        RefusedReason::Busy => "Device busy",
        RefusedReason::OutOfOrder => "sent out of order",
        RefusedReason::Storage => "Device could not store it",
        RefusedReason::Unsupported => "not supported",
        RefusedReason::Unknown(_) => "unknown reason",
    }
}

/// The Device info line about the OS update `progress`: only a failed one
/// has something to say, in the shape of [`app_update_line`]. An interrupted
/// one is no failure of the package and says the Tray app sends it again.
pub fn os_update_line(progress: OsUpdateProgress) -> Option<String> {
    let OsUpdateProgress::Failed {
        version,
        kept,
        reason,
    } = progress
    else {
        return None;
    };
    if reason == OsUpdateFailure::FellBack(FallbackReason::Interrupted) {
        let what = format!(
            "OS update to {version} was interrupted (the Device restarted before it could check it)"
        );
        return Some(match kept {
            Some(kept) => format!("{what}, kept {kept}; it will be sent again"),
            None => format!("{what}; it will be sent again"),
        });
    }
    Some(failed_line("OS", version, kept, os_failure_words(reason)))
}

/// "`kind` update to `version` failed (`why`), kept `kept`", without the
/// last part when the Device cannot tell what it kept.
fn failed_line(
    kind: &str,
    version: SoftwareVersion,
    kept: Option<SoftwareVersion>,
    why: &str,
) -> String {
    match kept {
        Some(kept) => format!("{kind} update to {version} failed ({why}), kept {kept}"),
        None => format!("{kind} update to {version} failed ({why})"),
    }
}

/// Why an OS update failed, in plain English: the two ways the new Slot gave
/// up as the user sees them, a refusal as for an App update.
fn os_failure_words(reason: OsUpdateFailure) -> &'static str {
    match reason {
        OsUpdateFailure::FellBack(reason) => match reason {
            FallbackReason::NeverConfirmed => "did not start three times",
            FallbackReason::AppUnhealthy => "the Device app did not run on it",
            // Only `os_update_line` shows it, in its own shape.
            FallbackReason::Interrupted => "interrupted",
            FallbackReason::Unknown(_) => "unknown reason",
        },
        // The words for a TinyThing OS, not for a Device app.
        OsUpdateFailure::Refused(RefusedReason::FailedBefore) => "fell back before",
        OsUpdateFailure::Refused(reason) => refusal_words(reason),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn failed(kept: Option<SoftwareVersion>) -> AppUpdateProgress {
        AppUpdateProgress::Failed {
            version: SoftwareVersion::new(0, 3, 0),
            kept,
            reason: UpdateFailure::RolledBack(RollbackReason::Crashed),
        }
    }

    fn os_failed(kept: Option<SoftwareVersion>, reason: OsUpdateFailure) -> OsUpdateProgress {
        OsUpdateProgress::Failed {
            version: SoftwareVersion::new(0, 3, 0),
            kept,
            reason,
        }
    }

    fn os(image: ImageKind) -> OsIdentity {
        OsIdentity {
            version: SoftwareVersion::new(0, 2, 0),
            sha256: None,
            image,
        }
    }

    #[test]
    fn the_tinything_os_version_says_which_kind_of_image_it_is() {
        assert_eq!(os_version_line(os(ImageKind::Dev)), "0.2.0, dev image");
        assert_eq!(
            os_version_line(os(ImageKind::Release)),
            "0.2.0, release image"
        );
        assert_eq!(
            os_version_line(os(ImageKind::Unknown(7))),
            "0.2.0, unknown kind of image"
        );
    }

    #[test]
    fn an_image_that_does_not_state_its_kind_shows_only_the_version() {
        assert_eq!(os_version_line(os(ImageKind::NotStated)), "0.2.0");
    }

    #[test]
    fn a_failed_app_update_says_which_device_app_was_kept() {
        assert_eq!(
            app_update_line(failed(Some(SoftwareVersion::new(0, 2, 0)))).as_deref(),
            Some("App update to 0.3.0 failed (crashed), kept 0.2.0")
        );
    }

    #[test]
    fn a_failed_app_update_of_a_device_that_cannot_tell_its_device_app_says_only_that_it_failed() {
        assert_eq!(
            app_update_line(failed(None)).as_deref(),
            Some("App update to 0.3.0 failed (crashed)")
        );
    }

    #[test]
    fn every_reason_an_app_update_fails_reads_as_plain_words() {
        let failed_with = |reason| {
            app_update_line(AppUpdateProgress::Failed {
                version: SoftwareVersion::new(0, 3, 0),
                kept: Some(SoftwareVersion::new(0, 2, 0)),
                reason,
            })
            .unwrap()
        };
        for (reason, words) in [
            (
                UpdateFailure::RolledBack(RollbackReason::Crashed),
                "crashed",
            ),
            (
                UpdateFailure::RolledBack(RollbackReason::NeverHealthy),
                "never showed up",
            ),
            (
                UpdateFailure::RolledBack(RollbackReason::WrongVersion),
                "wrong version",
            ),
            (
                UpdateFailure::RolledBack(RollbackReason::Interrupted),
                "interrupted",
            ),
            (
                UpdateFailure::RolledBack(RollbackReason::Unknown(99)),
                "unknown reason",
            ),
            (
                UpdateFailure::Refused(RefusedReason::Malformed),
                "not a valid package",
            ),
            (
                UpdateFailure::Refused(RefusedReason::UntrustedKey),
                "signing key not trusted",
            ),
            (
                UpdateFailure::Refused(RefusedReason::BadSignature),
                "bad signature",
            ),
            (
                UpdateFailure::Refused(RefusedReason::WrongTarget),
                "built for another kind of Device",
            ),
            (
                UpdateFailure::Refused(RefusedReason::LocalProtocol),
                "Device app and Device daemon do not match",
            ),
            (UpdateFailure::Refused(RefusedReason::TooLarge), "too large"),
            (UpdateFailure::Refused(RefusedReason::Damaged), "damaged"),
            (
                UpdateFailure::Refused(RefusedReason::FailedBefore),
                "rolled back before",
            ),
            (UpdateFailure::Refused(RefusedReason::Busy), "Device busy"),
            (
                UpdateFailure::Refused(RefusedReason::OutOfOrder),
                "sent out of order",
            ),
            (
                UpdateFailure::Refused(RefusedReason::Storage),
                "Device could not store it",
            ),
            (
                UpdateFailure::Refused(RefusedReason::Unsupported),
                "not supported",
            ),
            (
                UpdateFailure::Refused(RefusedReason::Unknown(99)),
                "unknown reason",
            ),
        ] {
            assert_eq!(
                failed_with(reason),
                format!("App update to 0.3.0 failed ({words}), kept 0.2.0"),
                "{reason:?}"
            );
        }
    }

    #[test]
    fn an_app_update_that_did_not_fail_has_no_line() {
        let sending = AppUpdateProgress::Sending {
            version: SoftwareVersion::new(0, 3, 0),
            percent: protocol::Percent::MIN,
        };
        let done = AppUpdateProgress::Done {
            version: SoftwareVersion::new(0, 3, 0),
        };
        for progress in [AppUpdateProgress::Idle, sending, done] {
            assert_eq!(app_update_line(progress), None);
        }
    }

    #[test]
    fn a_failed_os_update_says_which_tinything_os_was_kept() {
        let fell_back = OsUpdateFailure::FellBack(FallbackReason::NeverConfirmed);
        assert_eq!(
            os_update_line(os_failed(Some(SoftwareVersion::new(0, 2, 0)), fell_back)).as_deref(),
            Some("OS update to 0.3.0 failed (did not start three times), kept 0.2.0")
        );
        assert_eq!(
            os_update_line(os_failed(None, fell_back)).as_deref(),
            Some("OS update to 0.3.0 failed (did not start three times)")
        );
    }

    /// Power lost around the switch or the Confirm: the Device booted the old
    /// Slot, and the Tray app sends the package again. Said so, or the second
    /// send is a surprise; and it is no failure of the package.
    #[test]
    fn an_interrupted_os_update_says_it_is_sent_again() {
        let interrupted = OsUpdateFailure::FellBack(FallbackReason::Interrupted);
        assert_eq!(
            os_update_line(os_failed(Some(SoftwareVersion::new(0, 2, 0)), interrupted)).as_deref(),
            Some(
                "OS update to 0.3.0 was interrupted (the Device restarted before it could check it), kept 0.2.0; it will be sent again"
            )
        );
        assert_eq!(
            os_update_line(os_failed(None, interrupted)).as_deref(),
            Some(
                "OS update to 0.3.0 was interrupted (the Device restarted before it could check it); it will be sent again"
            )
        );
    }

    #[test]
    fn every_reason_an_os_update_fails_reads_as_plain_words() {
        for (reason, words) in [
            (
                OsUpdateFailure::FellBack(FallbackReason::NeverConfirmed),
                "did not start three times",
            ),
            (
                OsUpdateFailure::FellBack(FallbackReason::AppUnhealthy),
                "the Device app did not run on it",
            ),
            (
                OsUpdateFailure::FellBack(FallbackReason::Unknown(99)),
                "unknown reason",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::Malformed),
                "not a valid package",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::UntrustedKey),
                "signing key not trusted",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::BadSignature),
                "bad signature",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::WrongTarget),
                "built for another kind of Device",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::TooLarge),
                "too large",
            ),
            (OsUpdateFailure::Refused(RefusedReason::Damaged), "damaged"),
            (
                OsUpdateFailure::Refused(RefusedReason::FailedBefore),
                "fell back before",
            ),
            (OsUpdateFailure::Refused(RefusedReason::Busy), "Device busy"),
            (
                OsUpdateFailure::Refused(RefusedReason::OutOfOrder),
                "sent out of order",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::Storage),
                "Device could not store it",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::Unsupported),
                "not supported",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::Unknown(99)),
                "unknown reason",
            ),
        ] {
            assert_eq!(
                os_update_line(os_failed(Some(SoftwareVersion::new(0, 2, 0)), reason)),
                Some(format!("OS update to 0.3.0 failed ({words}), kept 0.2.0")),
                "{reason:?}"
            );
        }
    }

    #[test]
    fn an_os_update_that_did_not_fail_has_no_line() {
        let version = SoftwareVersion::new(0, 3, 0);
        for progress in [
            OsUpdateProgress::Idle,
            OsUpdateProgress::Waiting { version },
            OsUpdateProgress::Sending {
                version,
                percent: protocol::Percent::MIN,
            },
            OsUpdateProgress::Installing { version },
            OsUpdateProgress::Restarting { version },
            OsUpdateProgress::Checking { version },
            OsUpdateProgress::Done { version },
        ] {
            assert_eq!(os_update_line(progress), None, "{progress:?}");
        }
    }
}
