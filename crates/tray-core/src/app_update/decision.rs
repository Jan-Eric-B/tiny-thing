//! Whether the Device gets the bundled Device app, from what the Device
//! daemon reports, and whether a status ends the sending of it.

use protocol::{AppUpdateState, OsUpdateState, PackageIdentity, RefusedReason, UpdateStatus};

/// What to do about the Device app, from what the Device daemon reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Send the bundled package.
    Send,
    /// Send nothing (now).
    Nothing,
}

/// Whether the Device gets the `bundled` Device app, from the Device's
/// `status`: when the Device app it runs has another hash (a downgrade too,
/// ADR-0009), no Device update is under way, and the bundled one has not
/// failed there before: no rollback or refusal as `FailedBefore` names its
/// hash.
pub fn decide(bundled: Option<&PackageIdentity>, status: &UpdateStatus) -> Action {
    let (Some(bundled), Some(installed)) = (bundled, status.installed_app) else {
        return Action::Nothing;
    };
    if installed.sha256 == bundled.sha256 || under_way(status) {
        return Action::Nothing;
    }
    match status.app_update {
        AppUpdateState::RolledBack { app, .. } if app.sha256 == bundled.sha256 => Action::Nothing,
        AppUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            app: Some(app),
        } if app.sha256 == bundled.sha256 => Action::Nothing,
        _ => Action::Send,
    }
}

/// Whether the Device's `status` ends the sending of `bundled`: a refusal
/// that names no package (it could be this one) or this one, this one rolled
/// back, or a Device update the Device daemon would refuse more for: another
/// Device app on trial, or an OS update installed or on trial. A refusal or
/// rollback of another package does not.
pub(super) fn ends_sending(bundled: &PackageIdentity, status: &UpdateStatus) -> bool {
    let busy_otherwise = matches!(
        status.app_update,
        AppUpdateState::Trial { app } if app.sha256 != bundled.sha256
    ) || matches!(
        status.os_update,
        OsUpdateState::Installed { .. } | OsUpdateState::Trial { .. }
    );
    busy_otherwise
        || match status.app_update {
            AppUpdateState::Refused { app: None, .. } => true,
            AppUpdateState::Refused { app: Some(app), .. }
            | AppUpdateState::RolledBack { app, .. } => app.sha256 == bundled.sha256,
            _ => false,
        }
}

/// Whether a Device update is under way: one the Device daemon would refuse a
/// new one for, or one that is still arriving (from another Tray app).
pub(crate) fn under_way(status: &UpdateStatus) -> bool {
    matches!(
        status.app_update,
        AppUpdateState::Receiving | AppUpdateState::Trial { .. }
    ) || matches!(
        status.os_update,
        OsUpdateState::Receiving | OsUpdateState::Installed { .. } | OsUpdateState::Trial { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_update::fixtures::{NEW, OLD, app, bundled, running};
    use protocol::RollbackReason;

    #[test]
    fn a_device_app_with_another_hash_gets_the_bundled_one() {
        assert_eq!(
            decide(Some(&bundled(NEW, 2)), &running(OLD, 1)),
            Action::Send
        );
    }

    #[test]
    fn the_same_version_with_another_hash_differs() {
        assert_eq!(
            decide(Some(&bundled(OLD, 2)), &running(OLD, 1)),
            Action::Send
        );
    }

    #[test]
    fn an_older_bundled_device_app_is_sent_too() {
        assert_eq!(
            decide(Some(&bundled(OLD, 1)), &running(NEW, 2)),
            Action::Send
        );
    }

    #[test]
    fn the_same_hash_needs_nothing() {
        assert_eq!(
            decide(Some(&bundled(NEW, 2)), &running(OLD, 2)),
            Action::Nothing
        );
    }

    #[test]
    fn no_bundled_package_sends_nothing() {
        assert_eq!(decide(None, &running(OLD, 1)), Action::Nothing);
    }

    #[test]
    fn a_device_that_cannot_tell_its_device_app_gets_nothing() {
        assert_eq!(
            decide(Some(&bundled(NEW, 2)), &UpdateStatus::default()),
            Action::Nothing
        );
    }

    #[test]
    fn nothing_while_a_device_update_is_under_way() {
        let busy = [
            (AppUpdateState::Receiving, OsUpdateState::Idle),
            (
                AppUpdateState::Trial { app: app(NEW, 2) },
                OsUpdateState::Idle,
            ),
            (AppUpdateState::Idle, OsUpdateState::Receiving),
            (
                AppUpdateState::Idle,
                OsUpdateState::Installed { os: app(NEW, 9) },
            ),
            (
                AppUpdateState::Idle,
                OsUpdateState::Trial { os: app(NEW, 9) },
            ),
        ];
        for (app_update, os_update) in busy {
            let status = UpdateStatus {
                app_update,
                os_update,
                ..running(OLD, 1)
            };
            assert_eq!(
                decide(Some(&bundled(NEW, 2)), &status),
                Action::Nothing,
                "{app_update:?}, {os_update:?}"
            );
        }
    }

    #[test]
    fn a_bundled_device_app_that_was_rolled_back_is_not_sent_again() {
        let status = UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: app(NEW, 2),
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 1)
        };
        assert_eq!(decide(Some(&bundled(NEW, 2)), &status), Action::Nothing);
    }

    #[test]
    fn another_device_app_that_was_rolled_back_does_not_stop_the_bundled_one() {
        let status = UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: app(OLD, 3),
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 1)
        };
        assert_eq!(decide(Some(&bundled(NEW, 2)), &status), Action::Send);
    }

    #[test]
    fn a_package_refused_as_failed_before_is_not_sent_again() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::FailedBefore,
                app: Some(app(NEW, 2)),
            },
            ..running(OLD, 1)
        };
        assert_eq!(decide(Some(&bundled(NEW, 2)), &status), Action::Nothing);
    }

    #[test]
    fn a_rolled_back_build_does_not_block_another_build_of_the_same_version() {
        // Every dev build is 0.1.0: the hash tells them apart.
        let status = UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: app(OLD, 1),
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 3)
        };
        assert_eq!(decide(Some(&bundled(OLD, 2)), &status), Action::Send);
        assert_eq!(
            decide(Some(&bundled(OLD, 1)), &status),
            Action::Nothing,
            "the build that was rolled back is still blocked"
        );
    }

    #[test]
    fn a_refusal_of_another_build_as_failed_before_does_not_block_the_bundled_one() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::FailedBefore,
                app: Some(app(OLD, 1)),
            },
            ..running(OLD, 3)
        };
        assert_eq!(decide(Some(&bundled(OLD, 2)), &status), Action::Send);
    }

    #[test]
    fn a_package_refused_for_another_reason_is_sent_again() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Storage,
                app: Some(app(NEW, 2)),
            },
            ..running(OLD, 1)
        };
        assert_eq!(decide(Some(&bundled(NEW, 2)), &status), Action::Send);
    }
}
