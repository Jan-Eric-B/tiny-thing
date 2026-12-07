//! The steps of an App update that touch the disk: blocking, so they run on
//! `spawn_blocking`, and safe to stop at any point.
//!
//! The `state` ([`UpdateState`]) says which Device app each link names.
//! Every change is the same two steps: save the new state, then
//! [`reconcile`] the links with it. A stop between them (a crash, a power
//! loss) is repaired at the next start by [`open`], which reconciles again;
//! so nothing at start has to guess where a step was cut short. The links
//! lead only once: when the state cannot be read at all.

use super::layout::{AppDir, Link, Loaded};
use super::state::{self, UpdateState};
use super::{MAX_INTERRUPTIONS, Staged, identity_of, remove_staged};
use crate::DEVICE_DAEMON_VERSION;
use device_crash::CrashDir;
use protocol::{PackageIdentity, RollbackReason};
use std::io;

/// What [`open`] found and did on the disk.
#[derive(Debug)]
pub(crate) struct Opened {
    pub(crate) state: UpdateState,
    pub(crate) builtin: Option<PackageIdentity>,
    /// The Device app that runs, or would run.
    pub(crate) installed: Option<PackageIdentity>,
    /// The Device app whose trial goes on.
    pub(crate) resume: Option<PackageIdentity>,
    /// The Device app must be started again: a trial goes on (what runs may
    /// not be the Device app on trial yet), `current` changed, or a rollback
    /// was not followed by its restart.
    pub(crate) restart: bool,
}

/// Gets the folder ready at start: empties the staging folder, hashes the
/// built-in copy, counts an interruption of a trial under way (rolling it
/// back at the third, or when its program is gone), and reconciles the
/// links with the state. Fails only when the folder cannot be used.
pub(crate) fn open(dir: &AppDir, crashes: Option<&CrashDir>) -> io::Result<Opened> {
    dir.prepare()?;
    let builtin = builtin_identity(dir);
    let state = match dir.load_state() {
        Loaded::Read(state) => after_interruption(dir, &state, crashes),
        Loaded::Missing => state_from_links(dir),
        Loaded::Unreadable => {
            dir.set_aside_state();
            state_from_links(dir)
        }
    };
    if let Err(error) = dir.save_state(&state) {
        // The links still follow it; the next start counts once more.
        tracing::error!(%error, "cannot save the App update state; going on without");
    }
    let changed = reconcile(dir, &state)?;
    let resume = state.on_trial();
    Ok(Opened {
        installed: installed_identity(dir, &state, builtin),
        builtin,
        resume,
        restart: resume.is_some() || changed || state.restart,
        state,
    })
}

/// The state after the Device daemon stopped with `state` saved: a trial
/// under way counts one more interruption, and is rolled back at the
/// [`MAX_INTERRUPTIONS`]th or when its program is gone.
fn after_interruption(
    dir: &AppDir,
    state: &UpdateState,
    crashes: Option<&CrashDir>,
) -> UpdateState {
    let Some(app) = state.on_trial() else {
        return state.clone();
    };
    let state = state.interrupted();
    let interruptions = state.interruptions().unwrap_or_default();
    let present = dir.launchable(&AppDir::name_of(app.sha256));
    if interruptions < MAX_INTERRUPTIONS && present {
        tracing::info!(version = %app.version, interruptions, "resuming the trial of the new Device app");
        return state;
    }
    tracing::warn!(version = %app.version, interruptions, present, "the trial of the new Device app was interrupted too often");
    state.rolled_back(
        RollbackReason::Interrupted,
        newest_app_crash_report(crashes),
    )
}

/// A state made from the links, when there is no readable one: the Device
/// app `current` names was perhaps never kept, so it goes on trial (as if
/// resumed, with no interruption yet). The failed hashes are lost.
fn state_from_links(dir: &AppDir) -> UpdateState {
    let named = |link| match dir.link(link) {
        Ok(Some(name)) => dir.identity(&name).ok(),
        Ok(None) => None,
        Err(error) => {
            tracing::warn!(%error, "ignoring a link");
            None
        }
    };
    let Some(app) = named(Link::Current) else {
        return UpdateState::default();
    };
    tracing::warn!(version = %app.version, "no App update state; the Device app installed goes on trial");
    UpdateState {
        current: Some(state::Installed {
            app,
            trial: Some(0),
        }),
        previous: named(Link::Previous),
        ..UpdateState::default()
    }
}

/// Points both links at what `state` says (only those that differ), then
/// removes the version folders it does not name. Returns whether `current`
/// changed. Removing never fails it; writing a link may.
pub(crate) fn reconcile(dir: &AppDir, state: &UpdateState) -> io::Result<bool> {
    let current = state
        .current
        .map(|current| AppDir::name_of(current.app.sha256));
    let previous = state.previous.map(|app| AppDir::name_of(app.sha256));
    point(dir, Link::Previous, previous.as_deref())?;
    let changed = point(dir, Link::Current, current.as_deref())?;
    let kept: Vec<&str> = [current.as_deref(), previous.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    dir.remove_all_but(&kept);
    Ok(changed)
}

/// Points `link` at `name` unless it does already; whether it changed.
fn point(dir: &AppDir, link: Link, name: Option<&str>) -> io::Result<bool> {
    // A link this Device daemon did not write is replaced.
    if dir.link(link).ok().as_ref().map(Option::as_deref) == Some(name) {
        return Ok(false);
    }
    dir.point(link, name)?;
    Ok(true)
}

/// Saves `next`, then reconciles the links with it.
pub(crate) fn commit(dir: &AppDir, next: &UpdateState) -> Result<(), CommitError> {
    dir.save_state(next).map_err(CommitError::NotSaved)?;
    reconcile(dir, next).map_err(CommitError::NotLinked)?;
    Ok(())
}

/// Where [`commit`] stopped.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CommitError {
    /// Nothing changed: the old state still holds.
    #[error("cannot save the App update state: {0}")]
    NotSaved(io::Error),
    /// The new state holds, but the links do not follow it yet.
    #[error("cannot switch the Device app links: {0}")]
    NotLinked(io::Error),
}

/// What became of an [`install`].
#[derive(Debug)]
pub(crate) enum Install {
    /// Switched to the new Device app, on trial: the new state.
    Switched(UpdateState),
    /// Nothing switched (the staged file is gone; a version folder made for
    /// it goes at the next reconcile).
    Failed(io::Error),
    /// The new state holds, with the new Device app on trial, but the links
    /// do not follow it yet.
    NotLinked(UpdateState, io::Error),
}

/// Puts the staged program into its version folder, then commits the state
/// with it on trial.
pub(crate) fn install(dir: &AppDir, state: &UpdateState, staged: &Staged) -> Install {
    if let Err(error) = dir.install(&staged.path, &staged.manifest) {
        remove_staged(&staged.path);
        return Install::Failed(error);
    }
    let next = state.installed(identity_of(&staged.manifest));
    match commit(dir, &next) {
        Ok(()) => Install::Switched(next),
        Err(CommitError::NotSaved(error)) => Install::Failed(error),
        Err(CommitError::NotLinked(error)) => Install::NotLinked(next, error),
    }
}

/// The built-in copy's identity: the Device daemon's version (both are built
/// into the same TinyThing OS from one release) and the program's hash.
fn builtin_identity(dir: &AppDir) -> Option<PackageIdentity> {
    match super::layout::hash_file(dir.builtin()) {
        Ok(sha256) => Some(PackageIdentity {
            version: DEVICE_DAEMON_VERSION,
            sha256,
        }),
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::error!(%error, path = %dir.builtin().display(), "cannot hash the built-in Device app");
            }
            None
        }
    }
}

/// The Device app that runs, or would run, by the launcher's rule
/// ([`AppDir::current_program`]): the one `current` names if its program is
/// there and executable, else the built-in copy. `None` when that cannot be
/// told.
pub(crate) fn installed_identity(
    dir: &AppDir,
    state: &UpdateState,
    builtin: Option<PackageIdentity>,
) -> Option<PackageIdentity> {
    match dir.running() {
        Ok(None) => builtin,
        Ok(Some(name)) => state
            .current
            .map(|current| current.app)
            .filter(|app| AppDir::name_of(app.sha256) == name)
            .or_else(|| dir.identity(&name).ok()),
        Err(error) => {
            tracing::error!(%error, "cannot tell which Device app runs");
            None
        }
    }
}

/// The name of the newest Crash report of the Device app, if any.
pub(crate) fn newest_app_crash_report(crashes: Option<&CrashDir>) -> Option<String> {
    crashes?
        .reports()
        .into_iter()
        .rev()
        .map(|report| report.name().to_owned())
        .find(|name| name.ends_with("-device-app.txt"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_update::layout::Faults;
    use app_package::{AppInfo, Package, SigningKey};
    use protocol::SoftwareVersion;
    use protocol::local::LOCAL_PROTOCOL_VERSION;
    use std::path::Path;

    const OLD: &[u8] = b"the Device app kept";
    const NEW: &[u8] = b"the new Device app";

    fn package(program: &[u8]) -> Package {
        Package::build(
            program.to_vec(),
            AppInfo {
                version: SoftwareVersion::new(0, 1, 0),
                target: super::super::DEVICE_TARGET.to_owned(),
                local_protocol: LOCAL_PROTOCOL_VERSION,
            },
            &SigningKey::from_bytes(&[5; 32]),
        )
    }

    fn identity(program: &[u8]) -> PackageIdentity {
        identity_of(package(program).manifest())
    }

    /// `program` staged in `dir`, as a transfer leaves it.
    fn staged(dir: &AppDir, program: &[u8]) -> Staged {
        let (path, file) = dir.new_staging_file().unwrap();
        drop(file);
        std::fs::write(&path, program).unwrap();
        Staged {
            path,
            manifest: package(program).manifest().clone(),
        }
    }

    /// A folder where `OLD` is installed and kept, the built-in copy behind it.
    fn with_old_kept(name: &str) -> (test_support::TempFolder, AppDir, UpdateState) {
        let folder = test_support::TempFolder::new(name);
        let builtin = folder.path().join("builtin");
        std::fs::write(&builtin, b"the built-in Device app").unwrap();
        let dir = AppDir::new(folder.path().join("opt"), builtin);
        let opened = open(&dir, None).unwrap();
        let state = switched(install(&dir, &opened.state, &staged(&dir, OLD)));
        let state = state.passed();
        commit(&dir, &state).unwrap();
        (folder, dir, state)
    }

    fn switched(installed: Install) -> UpdateState {
        match installed {
            Install::Switched(state) => state,
            other => panic!("not switched: {other:?}"),
        }
    }

    fn program_of(dir: &AppDir) -> Vec<u8> {
        std::fs::read(dir.current_program()).unwrap()
    }

    /// What must hold after any stop and the next start, whatever step the
    /// stop cut short.
    fn assert_sound(dir: &AppDir, opened: &Opened) {
        let state = &opened.state;
        // The links follow the state.
        assert_eq!(
            dir.link(Link::Current).unwrap(),
            state
                .current
                .map(|current| AppDir::name_of(current.app.sha256))
        );
        assert_eq!(
            dir.link(Link::Previous).unwrap(),
            state.previous.map(|app| AppDir::name_of(app.sha256))
        );
        // A failed Device app is never current without a trial, and never
        // the one to go back to.
        if let Some(current) = state.current
            && state.failed_before(current.app.sha256)
        {
            assert!(current.trial.is_some(), "a failed Device app is kept");
        }
        if let Some(previous) = state.previous {
            assert!(!state.failed_before(previous.sha256));
        }
        // What runs is what the state says (the built-in copy for none).
        let expected = state
            .current
            .map_or(Path::new("builtin").to_path_buf(), |current| {
                Path::new(AppDir::name_of(current.app.sha256).as_str()).join("device-app")
            });
        assert!(dir.current_program().ends_with(expected));
        assert_eq!(
            opened.installed,
            state.current.map(|current| current.app).or(opened.builtin)
        );
    }

    /// Runs `step` on `dir` with the power lost at step 0, 1, 2, ... until a
    /// run goes through, and after each run checks what the next start
    /// makes of it with `check`.
    fn at_every_step(
        name: &str,
        prepare: impl Fn(&AppDir, &UpdateState) -> UpdateState,
        step: impl Fn(&AppDir, &UpdateState) -> bool,
        check: impl Fn(&Opened),
    ) {
        for at in 0.. {
            let (_folder, dir, kept) = with_old_kept(&format!("{name}-{at}"));
            let before = prepare(&dir, &kept);
            let faulty = dir.with_faults(Faults::power_lost_at(at));
            let done = step(&faulty, &before);
            let opened = open(&dir, None).unwrap();
            assert_sound(&dir, &opened);
            check(&opened);
            if done {
                assert!(at > 0, "no step of it was cut short");
                return;
            }
        }
    }

    #[test]
    fn an_install_stopped_at_any_step_leaves_the_old_app_or_the_new_one_on_trial() {
        at_every_step(
            "disk-install",
            |_, kept| kept.clone(),
            |dir, before| {
                matches!(
                    install(dir, before, &staged(dir, NEW)),
                    Install::Switched(_)
                )
            },
            |opened| {
                let state = &opened.state;
                match state.current.map(|current| current.app) {
                    Some(app) if app == identity(NEW) => {
                        assert_eq!(state.interruptions(), Some(1));
                        assert_eq!(state.previous, Some(identity(OLD)));
                        assert!(opened.restart);
                    }
                    Some(app) => {
                        assert_eq!(app, identity(OLD));
                        assert_eq!(state.on_trial(), None);
                    }
                    None => panic!("the built-in copy after an install over a kept app"),
                }
            },
        );
    }

    #[test]
    fn a_rollback_stopped_at_any_step_is_finished_or_the_trial_goes_on() {
        at_every_step(
            "disk-rollback",
            |dir, kept| switched(install(dir, kept, &staged(dir, NEW))),
            |dir, on_trial| {
                commit(dir, &on_trial.rolled_back(RollbackReason::Crashed, None)).is_ok()
            },
            |opened| {
                let state = &opened.state;
                if state.failed_before(identity(NEW).sha256) {
                    // Once written, the failed hash stays, and the old app
                    // runs again.
                    assert_eq!(
                        state.current.map(|current| current.app),
                        Some(identity(OLD))
                    );
                    assert!(opened.restart);
                } else {
                    assert_eq!(state.on_trial(), Some(identity(NEW)));
                }
            },
        );
    }

    #[test]
    fn a_pass_stopped_at_any_step_keeps_the_new_app_or_tries_it_again() {
        at_every_step(
            "disk-pass",
            |dir, kept| switched(install(dir, kept, &staged(dir, NEW))),
            |dir, on_trial| commit(dir, &on_trial.passed()).is_ok(),
            |opened| {
                assert_eq!(
                    opened.state.current.map(|current| current.app),
                    Some(identity(NEW))
                );
            },
        );
    }

    #[test]
    fn a_failing_removal_does_not_fail_the_step() {
        let (_folder, dir, kept) = with_old_kept("disk-removal");
        let on_trial = switched(install(&dir, &kept, &staged(&dir, NEW)));
        let rolled_back = on_trial.rolled_back(RollbackReason::Crashed, None);
        // Steps: save, point previous, point current, remove NEW.
        let faulty = dir.with_faults(Faults::once_at(3));

        commit(&faulty, &rolled_back).unwrap();

        assert_eq!(faulty.steps(), Some(4));
        assert_eq!(program_of(&dir), OLD);
    }

    #[test]
    fn an_unreadable_state_puts_the_app_current_names_on_trial() {
        let (_folder, dir, _) = with_old_kept("disk-unreadable");
        std::fs::write(dir.root().join("state"), [1, 2, 3]).unwrap();

        let opened = open(&dir, None).unwrap();

        assert_eq!(opened.state.on_trial(), Some(identity(OLD)));
        assert_eq!(opened.state.interruptions(), Some(0));
        assert_eq!(opened.resume, Some(identity(OLD)));
        assert!(opened.restart);
        assert_eq!(program_of(&dir), OLD);
    }

    #[test]
    fn the_third_interruption_rolls_the_trial_back() {
        let (_folder, dir, kept) = with_old_kept("disk-interrupted");
        switched(install(&dir, &kept, &staged(&dir, NEW)));

        for _ in 1..MAX_INTERRUPTIONS {
            assert_eq!(open(&dir, None).unwrap().resume, Some(identity(NEW)));
        }
        let opened = open(&dir, None).unwrap();

        assert_eq!(opened.resume, None);
        assert!(opened.state.failed_before(identity(NEW).sha256));
        assert_eq!(program_of(&dir), OLD);
    }
}
