//! The steps of an App update that touch the disk: blocking, so they run on
//! `spawn_blocking`, and safe to stop at any point.
//!
//! The `state` ([`UpdateState`]) says which Device app each link names.
//! Every change is the same two steps: save the new state, then
//! [`reconcile`] the links with it. A stop between them (a crash, a power
//! loss) is repaired at the next start by [`follow`], which reconciles again;
//! so nothing at start has to guess where a step was cut short. The links
//! lead only once: when there is no state, or it does not decode.

use super::layout::{AppDir, Link, Loaded};
use super::state::{self, UpdateState};
use super::{MAX_INTERRUPTIONS, Staged, identity_of, remove_staged};
use crate::DEVICE_DAEMON_VERSION;
use device_crash::CrashDir;
use protocol::local::LOCAL_PROTOCOL_VERSION;
use protocol::{PackageIdentity, RollbackReason};
use std::io;

/// The `state` the links are to follow, as [`prepare`] found it.
#[derive(Debug, Clone)]
pub(crate) struct Prepared {
    pub(crate) state: UpdateState,
    pub(crate) builtin: Option<PackageIdentity>,
}

/// Why [`prepare`] failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PrepareError {
    /// The folder cannot be used (on the Device: no app partition, so it is
    /// the read-only built-in folder); trying again before a reboot would
    /// not help.
    #[error("the app folder cannot be used: {0}")]
    Unusable(io::Error),
    /// The `state` cannot be read (the disk failed, say); it may be read
    /// when tried again, and nothing was changed.
    #[error("cannot read the App update state: {0}")]
    NotRead(io::Error),
}

/// What [`follow`] found and did on the disk.
#[derive(Debug)]
pub(crate) struct Opened {
    pub(crate) state: UpdateState,
    pub(crate) builtin: Option<PackageIdentity>,
    /// The Device app that runs, or would run.
    pub(crate) installed: Option<PackageIdentity>,
    /// The Device app must be started again: a trial goes on (what runs may
    /// not be the Device app on trial yet), `current` changed, or a rollback
    /// was not followed by its restart.
    pub(crate) restart: bool,
}

/// Gets the folder ready at start, up to the links: empties the staging
/// folder, hashes the built-in copy, counts an interruption of a trial
/// under way (rolling it back at the third, or when its program is gone),
/// and drops the installed Device apps when `current` names one made for
/// another local protocol ([`for_this_daemon`]), saved before this returns.
/// Changes nothing when it fails.
pub(crate) fn prepare(dir: &AppDir, crashes: Option<&CrashDir>) -> Result<Prepared, PrepareError> {
    dir.prepare().map_err(PrepareError::Unusable)?;
    let state = match dir.load_state().map_err(PrepareError::NotRead)? {
        Loaded::Read(state) => after_interruption(dir, &state, crashes),
        Loaded::Missing => state_from_links(dir),
        Loaded::Unreadable => {
            dir.set_aside_state();
            state_from_links(dir)
        }
    };
    let state = for_this_daemon(dir, state);
    if let Err(error) = dir.save_state(&state) {
        // The links still follow it; the next start counts once more.
        tracing::error!(%error, "cannot save the App update state; going on without");
    }
    Ok(Prepared {
        state,
        builtin: builtin_identity(dir),
    })
}

/// Reconciles the links with the state [`prepare`] found: the last step of
/// getting the folder ready at start. Safe to try again when it fails.
pub(crate) fn follow(dir: &AppDir, prepared: &Prepared) -> io::Result<Opened> {
    let state = prepared.state.clone();
    let changed = reconcile(dir, &state)?;
    Ok(Opened {
        installed: installed_identity(dir, &state, prepared.builtin),
        builtin: prepared.builtin,
        restart: state.on_trial().is_some() || changed || state.restart,
        state,
    })
}

/// Saves that the restart `state` left due (`state.restart`) went through:
/// the step the runner takes once the supervisor has restarted the Device
/// app. A failed save only means one restart more at the next start.
pub(crate) fn restart_done(dir: &AppDir, state: &UpdateState) -> io::Result<()> {
    dir.save_state(&state.restarted())
}

/// [`prepare`], then [`follow`]: a whole start, for tests.
#[cfg(test)]
pub(crate) fn open(dir: &AppDir, crashes: Option<&CrashDir>) -> io::Result<Opened> {
    let prepared = prepare(dir, crashes).map_err(|error| match error {
        PrepareError::Unusable(error) | PrepareError::NotRead(error) => error,
    })?;
    follow(dir, &prepared)
}

/// `state`, or [`UpdateState::dropped`] when the Device app `current` names
/// was made for another local protocol than this Device daemon speaks: an
/// OS update brought a Device daemon of a newer one, and the old Device app
/// would fail on its messages. The built-in copy, built into the same
/// TinyThing OS, runs instead, and the Tray app sends its Device app again
/// (its LocalProtocol refusal is retried once the OS changed). A manifest
/// that cannot be read keeps the Device app.
fn for_this_daemon(dir: &AppDir, state: UpdateState) -> UpdateState {
    let Some(current) = state.current else {
        return state;
    };
    match dir.manifest(&AppDir::name_of(current.app.sha256)) {
        Ok(manifest) if manifest.local_protocol != LOCAL_PROTOCOL_VERSION => {
            tracing::warn!(version = %current.app.version, local_protocol = %manifest.local_protocol, "the Device app installed speaks another local protocol; the built-in copy runs instead");
            state.dropped()
        }
        Ok(_) => state,
        Err(error) => {
            tracing::warn!(%error, "cannot read the manifest of the Device app installed; keeping it");
            state
        }
    }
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
/// ([`AppDir::current_program`]) once the links follow `state`: the one
/// `state` names current if its program is there and executable, else the
/// built-in copy (`None` when that could not be hashed).
pub(crate) fn installed_identity(
    dir: &AppDir,
    state: &UpdateState,
    builtin: Option<PackageIdentity>,
) -> Option<PackageIdentity> {
    state
        .current
        .map(|current| current.app)
        .filter(|app| dir.launchable(&AppDir::name_of(app.sha256)))
        .or(builtin)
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
        app_package::build(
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
    /// run takes every step, and after each run checks what the next start
    /// makes of it with `check`.
    fn at_every_step(
        name: &str,
        prepare: impl Fn(&AppDir, &UpdateState) -> UpdateState,
        step: impl Fn(&AppDir, &UpdateState),
        check: impl Fn(&Opened),
    ) {
        for at in 0.. {
            let (_folder, dir, kept) = with_old_kept(&format!("{name}-{at}"));
            let before = prepare(&dir, &kept);
            let faulty = dir.with_faults(Faults::power_lost_at(at));
            step(&faulty, &before);
            let opened = open(&dir, None).unwrap();
            assert_sound(&dir, &opened);
            check(&opened);
            if faulty.steps().unwrap_or_default() <= at {
                assert!(at > 0, "no step of it was cut short");
                return;
            }
        }
    }

    /// A start of the Device daemon as the runner makes it: the folder got
    /// ready, then (after the Device app was started again) the restart a
    /// rollback left due noted as done.
    fn start(dir: &AppDir) {
        if let Ok(opened) = open(dir, None)
            && opened.state.restart
        {
            let _ = restart_done(dir, &opened.state);
        }
    }

    #[test]
    fn an_install_stopped_at_any_step_leaves_the_old_app_or_the_new_one_on_trial() {
        at_every_step(
            "disk-install",
            |_, kept| kept.clone(),
            |dir, before| {
                install(dir, before, &staged(dir, NEW));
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
                let _ = commit(dir, &on_trial.rolled_back(RollbackReason::Crashed, None));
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
            |dir, on_trial| {
                let _ = commit(dir, &on_trial.passed());
            },
            |opened| {
                assert_eq!(
                    opened.state.current.map(|current| current.app),
                    Some(identity(NEW))
                );
            },
        );
    }

    #[test]
    fn a_start_that_rolls_back_stopped_at_any_step_is_finished_at_the_next_start() {
        at_every_step(
            "disk-start-rollback",
            |dir, kept| {
                let on_trial = switched(install(dir, kept, &staged(dir, NEW)));
                // Two interruptions so far: the next start rolls it back.
                for _ in 1..MAX_INTERRUPTIONS {
                    open(dir, None).unwrap();
                }
                on_trial
            },
            |dir, _| start(dir),
            |opened| {
                // A start that did not get to save the rollback counted the
                // same interruption: the next one rolls back anyway.
                let state = &opened.state;
                assert!(state.failed_before(identity(NEW).sha256));
                assert_eq!(
                    state.current.map(|current| current.app),
                    Some(identity(OLD))
                );
                assert_eq!(state.on_trial(), None);
            },
        );
    }

    #[test]
    fn a_start_from_an_unreadable_state_stopped_at_any_step_keeps_the_app_on_trial() {
        at_every_step(
            "disk-start-unreadable",
            |dir, kept| {
                std::fs::write(dir.root().join("state"), [1, 2, 3]).unwrap();
                kept.clone()
            },
            |dir, _| start(dir),
            |opened| {
                assert_eq!(opened.state.on_trial(), Some(identity(OLD)));
                assert!(opened.restart);
            },
        );
    }

    #[test]
    fn a_state_that_cannot_be_read_is_not_set_aside() {
        let (_folder, dir, _) = with_old_kept("disk-state-read-error");
        let state = dir.root().join("state");
        // Reading a folder fails, as a failing disk does.
        std::fs::remove_file(&state).unwrap();
        std::fs::create_dir(&state).unwrap();

        let prepared = prepare(&dir, None);

        assert!(
            matches!(prepared, Err(PrepareError::NotRead(_))),
            "{prepared:?}"
        );
        assert!(state.is_dir());
        assert!(!dir.root().join("state.unreadable").exists());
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

    /// The Device app installed in `dir` from `program` states `local`.
    fn made_for(dir: &AppDir, program: &[u8], local: protocol::local::LocalProtocolVersion) {
        let mut manifest = package(program).manifest().clone();
        manifest.local_protocol = local;
        let path = dir
            .root()
            .join("versions")
            .join(AppDir::name_of(manifest.payload_sha256))
            .join("manifest");
        std::fs::write(path, postcard::to_stdvec(&manifest).unwrap()).unwrap();
    }

    #[test]
    fn a_device_app_for_another_local_protocol_is_dropped_for_the_built_in_copy() {
        let (_folder, dir, kept) = with_old_kept("disk-local-protocol");
        switched(install(&dir, &kept, &staged(&dir, NEW)));
        let other = protocol::local::LocalProtocolVersion(LOCAL_PROTOCOL_VERSION.0 + 1);
        made_for(&dir, NEW, other);

        let opened = open(&dir, None).unwrap();

        assert_eq!(opened.state.current, None);
        assert_eq!(opened.state.previous, None);
        assert_eq!(opened.state.outcome, protocol::AppUpdateState::Idle);
        assert!(opened.state.failed.is_empty());
        assert!(opened.restart);
        assert_eq!(program_of(&dir), b"the built-in Device app");
        assert_sound(&dir, &opened);
        // Kept so from then on.
        let again = open(&dir, None).unwrap();
        assert_eq!(again.state, opened.state);
        assert!(!again.restart);
    }

    #[test]
    fn a_device_app_for_this_local_protocol_is_kept() {
        let (_folder, dir, kept) = with_old_kept("disk-same-protocol");
        made_for(&dir, OLD, LOCAL_PROTOCOL_VERSION);

        let opened = open(&dir, None).unwrap();

        assert_eq!(opened.state, kept);
        assert!(!opened.restart);
        assert_eq!(program_of(&dir), OLD);
    }

    #[test]
    fn an_unreadable_state_puts_the_app_current_names_on_trial() {
        let (_folder, dir, _) = with_old_kept("disk-unreadable");
        std::fs::write(dir.root().join("state"), [1, 2, 3]).unwrap();

        let opened = open(&dir, None).unwrap();

        assert_eq!(opened.state.on_trial(), Some(identity(OLD)));
        assert_eq!(opened.state.interruptions(), Some(0));
        assert_eq!(opened.state.on_trial(), Some(identity(OLD)));
        assert!(opened.restart);
        assert_eq!(program_of(&dir), OLD);
    }

    #[test]
    fn the_third_interruption_rolls_the_trial_back() {
        let (_folder, dir, kept) = with_old_kept("disk-interrupted");
        switched(install(&dir, &kept, &staged(&dir, NEW)));

        for _ in 1..MAX_INTERRUPTIONS {
            assert_eq!(
                open(&dir, None).unwrap().state.on_trial(),
                Some(identity(NEW))
            );
        }
        let opened = open(&dir, None).unwrap();

        assert_eq!(opened.state.on_trial(), None);
        assert!(opened.state.failed_before(identity(NEW).sha256));
        assert_eq!(program_of(&dir), OLD);
    }
}
