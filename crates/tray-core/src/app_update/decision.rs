//! Whether the Device gets the bundled Device app, from what the Device
//! daemon reports, and how a status bears on the sending of it.

use crate::delivery::Answer;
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
/// hash. Nor while the status shows it refused for its local protocol: the
/// Device daemon keeps that refusal only while it runs, so the TinyThing OS
/// that refused it still runs, and only another one (with a Device daemon
/// that may speak it) can take it.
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
            reason: RefusedReason::FailedBefore | RefusedReason::LocalProtocol,
            app: Some(app),
        } if app.sha256 == bundled.sha256 => Action::Nothing,
        _ => Action::Send,
    }
}

/// How the Device's `status`, which answers the Begin of `bundled`, bears on
/// the sending of it. The Device was busy when it refused the Begin as
/// `Busy`, or shows a Device update it refuses more for (another Device app
/// on trial, an OS update installed or on trial): the package may go again
/// later. A refusal that names no package (it could be this one) or this
/// one, or this one rolled back, ends it. A refusal or rollback of another
/// package does neither.
pub(super) fn answer(bundled: &PackageIdentity, status: &UpdateStatus) -> Answer {
    let busy_otherwise = matches!(
        status.app_update,
        AppUpdateState::Trial { app } if app.sha256 != bundled.sha256
    ) || matches!(
        status.os_update,
        OsUpdateState::Installed { .. } | OsUpdateState::Trial { .. }
    );
    let names_it =
        |app: Option<PackageIdentity>| app.is_none_or(|app| app.sha256 == bundled.sha256);
    match status.app_update {
        _ if busy_otherwise => Answer::Busy,
        AppUpdateState::Refused {
            reason: RefusedReason::Busy,
            app,
        } if names_it(app) => Answer::Busy,
        AppUpdateState::Refused { app, .. } if names_it(app) => Answer::Refused,
        AppUpdateState::RolledBack { app, .. } if app.sha256 == bundled.sha256 => Answer::Refused,
        _ => Answer::GoesOn,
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

    #[test]
    fn a_package_refused_for_its_local_protocol_waits_while_that_refusal_shows() {
        let refused = |app| UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::LocalProtocol,
                app: Some(app),
            },
            ..running(OLD, 1)
        };
        assert_eq!(
            decide(Some(&bundled(NEW, 2)), &refused(app(NEW, 2))),
            Action::Nothing
        );
        assert_eq!(
            decide(Some(&bundled(NEW, 2)), &refused(app(NEW, 3))),
            Action::Send,
            "another build was refused"
        );
        // A Device daemon that started since (a new OS) shows no refusal.
        assert_eq!(
            decide(Some(&bundled(NEW, 2)), &running(OLD, 1)),
            Action::Send
        );
    }

    #[test]
    fn a_refusal_naming_no_package_or_this_one_ends_the_sending() {
        let refused = |app| UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Storage,
                app,
            },
            ..running(OLD, 1)
        };
        let bundled = bundled(NEW, 2);
        assert_eq!(answer(&bundled, &refused(None)), Answer::Refused);
        assert_eq!(answer(&bundled, &refused(Some(bundled))), Answer::Refused);
        assert_eq!(
            answer(&bundled, &refused(Some(app(NEW, 99)))),
            Answer::GoesOn
        );
        let rolled_back = UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: bundled,
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 1)
        };
        assert_eq!(answer(&bundled, &rolled_back), Answer::Refused);
        assert_eq!(answer(&bundled, &running(OLD, 1)), Answer::GoesOn);
    }

    #[test]
    fn a_busy_device_lets_the_device_app_go_again_later() {
        let bundled = bundled(NEW, 2);
        let busy = [
            (
                AppUpdateState::Refused {
                    reason: RefusedReason::Busy,
                    app: Some(bundled),
                },
                OsUpdateState::Idle,
            ),
            (
                AppUpdateState::Trial { app: app(NEW, 99) },
                OsUpdateState::Idle,
            ),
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
                answer(&bundled, &status),
                Answer::Busy,
                "{app_update:?}, {os_update:?}"
            );
        }
        let busy_for_another = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Busy,
                app: Some(app(NEW, 99)),
            },
            ..running(OLD, 1)
        };
        assert_eq!(answer(&bundled, &busy_for_another), Answer::GoesOn);
    }
}
