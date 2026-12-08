//! Whether the Device gets the bundled TinyThing OS, from what the Device
//! daemon reports and whether something plays, and how a status bears on
//! the sending of it.

use crate::app_update::under_way;
use crate::delivery::Answer;
use protocol::{
    AppUpdateState, FallbackReason, OsUpdateState, PackageIdentity, RefusedReason, UpdateStatus,
};

/// What to do about TinyThing OS, from what the Device daemon reports and
/// whether something plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsAction {
    /// Send the bundled package.
    Send,
    /// The bundled package is due, but something plays: send it once nothing
    /// does.
    Wait,
    /// Send nothing (now).
    Nothing,
}

/// Whether something plays on the computer, as the OS update sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    /// Something plays (or stopped only a moment ago).
    Playing,
    /// Nothing plays.
    Quiet,
}

/// How the Tray app came by the OS package it offers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OsOrigin {
    /// The package that comes with the Tray app: sent only when it carries a
    /// newer version than the Device runs.
    #[default]
    Bundled,
    /// A package the user named (`--os-package`): sent when its version is
    /// newer than the Device runs, or the same with another hash (every dev
    /// build is 0.1.0).
    Explicit,
}

/// Whether the Device gets the `bundled` TinyThing OS, from the Device's
/// `status` and the `playback` on the computer. Never an older version
/// (downgrades only by a Flash), the same version only from an
/// [`Explicit`](OsOrigin::Explicit) package, never the OS the Device already
/// runs (the same identity hash), never one that failed there before, never
/// to a Device daemon that said it cannot apply OS updates (while that
/// Device daemon runs), and never while a Device
/// update is under way (arriving, on trial, or waiting for its reboot).
/// Otherwise it waits while something plays: an OS update ends in a reboot.
pub fn decide_os(
    bundled: Option<&PackageIdentity>,
    status: &UpdateStatus,
    playback: Playback,
    origin: OsOrigin,
) -> OsAction {
    let (Some(bundled), Some(os)) = (bundled, status.os) else {
        return OsAction::Nothing;
    };
    let wanted = bundled.version > os.version
        || (bundled.version == os.version && origin == OsOrigin::Explicit);
    if !wanted
        || os.sha256 == Some(bundled.sha256)
        || failed_before(bundled, status)
        || cannot_apply(status)
        || under_way(status)
    {
        return OsAction::Nothing;
    }
    match playback {
        Playback::Playing => OsAction::Wait,
        Playback::Quiet => OsAction::Send,
    }
}

/// Whether `status` names the `bundled` OS as failed: it fell back from it
/// (other than for a reset boot environment, which judged nothing), or
/// refused it as `FailedBefore`.
fn failed_before(bundled: &PackageIdentity, status: &UpdateStatus) -> bool {
    match status.os_update {
        OsUpdateState::FellBack { os, reason } => {
            os.sha256 == bundled.sha256 && reason != FallbackReason::Interrupted
        }
        OsUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            os: Some(os),
        } => os.sha256 == bundled.sha256,
        _ => false,
    }
}

/// Whether the Device daemon said it cannot apply OS updates at all. It
/// keeps that refusal only while it runs: a Device daemon that cannot apply
/// OS updates gets one more Begin after each of its starts (a reboot, say),
/// which it refuses again. That is accepted.
fn cannot_apply(status: &UpdateStatus) -> bool {
    matches!(
        status.os_update,
        OsUpdateState::Refused {
            reason: RefusedReason::Unsupported,
            ..
        }
    )
}

/// How the Device's `status`, which answers the Begin of the `bundled` OS,
/// bears on the sending of it. The Device was busy when it refused the
/// Begin as `Busy`, or shows another Device update it refuses more for (a
/// Device app on trial, another OS installed or on trial): the package may
/// go again later. A refusal that names no package (it could be this one) or
/// this one, or this one fallen back, ends it.
pub(super) fn answer(bundled: &PackageIdentity, status: &UpdateStatus) -> Answer {
    let busy_otherwise = matches!(status.app_update, AppUpdateState::Trial { .. })
        || matches!(
            status.os_update,
            OsUpdateState::Installed { os } | OsUpdateState::Trial { os }
                if os.sha256 != bundled.sha256
        );
    let names_it = |os: Option<PackageIdentity>| os.is_none_or(|os| os.sha256 == bundled.sha256);
    match status.os_update {
        _ if busy_otherwise => Answer::Busy,
        OsUpdateState::Refused {
            reason: RefusedReason::Busy,
            os,
        } if names_it(os) => Answer::Busy,
        OsUpdateState::Refused { os, .. } if names_it(os) => Answer::Refused,
        OsUpdateState::FellBack { os, .. } if os.sha256 == bundled.sha256 => Answer::Refused,
        _ => Answer::GoesOn,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{OsIdentity, Sha256Hash, SoftwareVersion};

    const OLD: SoftwareVersion = SoftwareVersion::new(0, 1, 0);
    const NEW: SoftwareVersion = SoftwareVersion::new(0, 2, 0);

    fn os(version: SoftwareVersion, hash: u8) -> PackageIdentity {
        PackageIdentity {
            version,
            sha256: Sha256Hash([hash; 32]),
        }
    }

    /// A Device that booted `version` written by a package with `hash`.
    fn booted(version: SoftwareVersion, hash: u8) -> UpdateStatus {
        UpdateStatus {
            os: Some(OsIdentity {
                version,
                sha256: Some(Sha256Hash([hash; 32])),
                image: protocol::ImageKind::Dev,
            }),
            ..UpdateStatus::default()
        }
    }

    fn decided(bundled: PackageIdentity, status: &UpdateStatus, origin: OsOrigin) -> OsAction {
        decide_os(Some(&bundled), status, Playback::Quiet, origin)
    }

    #[test]
    fn a_newer_os_is_sent() {
        let status = booted(OLD, 1);
        assert_eq!(
            decided(os(NEW, 2), &status, OsOrigin::Bundled),
            OsAction::Send
        );
    }

    #[test]
    fn a_newer_os_waits_while_something_plays() {
        let status = booted(OLD, 1);
        assert_eq!(
            decide_os(
                Some(&os(NEW, 2)),
                &status,
                Playback::Playing,
                OsOrigin::Bundled
            ),
            OsAction::Wait
        );
    }

    #[test]
    fn the_same_version_is_sent_only_when_named_explicitly() {
        let status = booted(OLD, 1);
        assert_eq!(
            decided(os(OLD, 2), &status, OsOrigin::Bundled),
            OsAction::Nothing
        );
        assert_eq!(
            decided(os(OLD, 2), &status, OsOrigin::Explicit),
            OsAction::Send
        );
    }

    #[test]
    fn the_same_version_named_explicitly_goes_to_a_flashed_slot_too() {
        let status = UpdateStatus {
            os: Some(OsIdentity {
                version: OLD,
                sha256: None,
                image: protocol::ImageKind::Dev,
            }),
            ..UpdateStatus::default()
        };
        assert_eq!(
            decided(os(OLD, 2), &status, OsOrigin::Explicit),
            OsAction::Send
        );
    }

    #[test]
    fn an_older_os_is_never_sent() {
        let status = booted(NEW, 1);
        for origin in [OsOrigin::Bundled, OsOrigin::Explicit] {
            assert_eq!(
                decided(os(OLD, 2), &status, origin),
                OsAction::Nothing,
                "{origin:?}"
            );
        }
    }

    #[test]
    fn the_os_the_device_runs_is_not_sent_again() {
        let status = booted(OLD, 2);
        assert_eq!(
            decided(os(OLD, 2), &status, OsOrigin::Explicit),
            OsAction::Nothing
        );
    }

    #[test]
    fn nothing_without_a_bundled_os_or_a_device_that_cannot_tell_its_os() {
        assert_eq!(
            decide_os(None, &booted(OLD, 1), Playback::Quiet, OsOrigin::Bundled),
            OsAction::Nothing
        );
        assert_eq!(
            decided(os(NEW, 2), &UpdateStatus::default(), OsOrigin::Bundled),
            OsAction::Nothing
        );
    }

    #[test]
    fn an_os_that_fell_back_is_not_sent_again() {
        for reason in [
            FallbackReason::NeverConfirmed,
            FallbackReason::AppUnhealthy,
            FallbackReason::Unknown(9),
        ] {
            let status = UpdateStatus {
                os_update: OsUpdateState::FellBack {
                    os: os(NEW, 2),
                    reason,
                },
                ..booted(OLD, 1)
            };
            assert_eq!(
                decided(os(NEW, 2), &status, OsOrigin::Explicit),
                OsAction::Nothing,
                "{reason:?}"
            );
        }
    }

    #[test]
    fn an_os_lost_to_a_reset_boot_environment_is_sent_again() {
        let status = UpdateStatus {
            os_update: OsUpdateState::FellBack {
                os: os(NEW, 2),
                reason: FallbackReason::Interrupted,
            },
            ..booted(OLD, 1)
        };
        assert_eq!(
            decided(os(NEW, 2), &status, OsOrigin::Bundled),
            OsAction::Send
        );
    }

    #[test]
    fn an_os_refused_as_failed_before_is_not_sent_again_but_another_build_is() {
        let status = UpdateStatus {
            os_update: OsUpdateState::Refused {
                reason: RefusedReason::FailedBefore,
                os: Some(os(NEW, 2)),
            },
            ..booted(OLD, 1)
        };
        assert_eq!(
            decided(os(NEW, 2), &status, OsOrigin::Bundled),
            OsAction::Nothing
        );
        assert_eq!(
            decided(os(NEW, 3), &status, OsOrigin::Bundled),
            OsAction::Send
        );
    }

    #[test]
    fn an_os_refused_for_another_reason_is_sent_again() {
        let status = UpdateStatus {
            os_update: OsUpdateState::Refused {
                reason: RefusedReason::Busy,
                os: Some(os(NEW, 2)),
            },
            ..booted(OLD, 1)
        };
        assert_eq!(
            decided(os(NEW, 2), &status, OsOrigin::Bundled),
            OsAction::Send
        );
    }

    #[test]
    fn nothing_to_a_device_daemon_that_cannot_apply_os_updates() {
        let status = UpdateStatus {
            os_update: OsUpdateState::Refused {
                reason: RefusedReason::Unsupported,
                os: None,
            },
            ..booted(OLD, 1)
        };
        assert_eq!(
            decided(os(NEW, 2), &status, OsOrigin::Bundled),
            OsAction::Nothing
        );
    }

    #[test]
    fn nothing_while_a_device_update_is_under_way() {
        let busy = [
            (AppUpdateState::Receiving, OsUpdateState::Idle),
            (
                AppUpdateState::Trial { app: os(NEW, 7) },
                OsUpdateState::Idle,
            ),
            (AppUpdateState::Idle, OsUpdateState::Receiving),
            (
                AppUpdateState::Idle,
                OsUpdateState::Installed { os: os(NEW, 9) },
            ),
            (
                AppUpdateState::Idle,
                OsUpdateState::Trial { os: os(NEW, 9) },
            ),
        ];
        for (app_update, os_update) in busy {
            let status = UpdateStatus {
                app_update,
                os_update,
                ..booted(OLD, 1)
            };
            for playback in [Playback::Playing, Playback::Quiet] {
                assert_eq!(
                    decide_os(Some(&os(NEW, 2)), &status, playback, OsOrigin::Bundled),
                    OsAction::Nothing,
                    "{app_update:?}, {os_update:?}, {playback:?}"
                );
            }
        }
    }

    #[test]
    fn a_confirmed_or_fallen_back_other_os_does_not_stop_the_bundled_one() {
        for os_update in [
            OsUpdateState::Confirmed { os: os(OLD, 1) },
            OsUpdateState::FellBack {
                os: os(NEW, 5),
                reason: FallbackReason::AppUnhealthy,
            },
        ] {
            let status = UpdateStatus {
                os_update,
                ..booted(OLD, 1)
            };
            assert_eq!(
                decided(os(NEW, 2), &status, OsOrigin::Bundled),
                OsAction::Send,
                "{os_update:?}"
            );
        }
    }

    #[test]
    fn a_refusal_naming_no_package_or_this_one_ends_the_sending() {
        let bundled = os(NEW, 2);
        let refused = |os| UpdateStatus {
            os_update: OsUpdateState::Refused {
                reason: RefusedReason::Storage,
                os,
            },
            ..booted(OLD, 1)
        };
        assert_eq!(answer(&bundled, &refused(None)), Answer::Refused);
        assert_eq!(answer(&bundled, &refused(Some(bundled))), Answer::Refused);
        assert_eq!(answer(&bundled, &refused(Some(os(NEW, 3)))), Answer::GoesOn);
        assert_eq!(answer(&bundled, &booted(OLD, 1)), Answer::GoesOn);
    }

    #[test]
    fn a_busy_device_lets_the_os_go_again_later() {
        let bundled = os(NEW, 2);
        let busy = [
            (
                AppUpdateState::Idle,
                OsUpdateState::Refused {
                    reason: RefusedReason::Busy,
                    os: Some(bundled),
                },
            ),
            (
                AppUpdateState::Idle,
                OsUpdateState::Refused {
                    reason: RefusedReason::Busy,
                    os: None,
                },
            ),
            (
                AppUpdateState::Trial { app: os(NEW, 7) },
                OsUpdateState::Idle,
            ),
            (
                AppUpdateState::Idle,
                OsUpdateState::Installed { os: os(NEW, 9) },
            ),
        ];
        for (app_update, os_update) in busy {
            let status = UpdateStatus {
                app_update,
                os_update,
                ..booted(OLD, 1)
            };
            assert_eq!(
                answer(&bundled, &status),
                Answer::Busy,
                "{app_update:?}, {os_update:?}"
            );
        }
    }
}
