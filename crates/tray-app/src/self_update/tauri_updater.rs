//! The real [`Updater`]: the Tauri updater plugin, configured only by
//! `tauri.release.conf.json` (the GitHub Releases endpoint, the public key,
//! the passive install mode). A build without that configuration, and every
//! debug build, does not update itself.

use super::{DeviceUpdates, PendingStore, Release, SelfUpdate, Updater, UpdaterError};
use crate::shell::TRAY_ICON;
use protocol::Percent;
use tauri::{AppHandle, Manager, Runtime, async_runtime};
use tauri_plugin_updater::{Update, UpdaterExt};

/// The folder of the pending update in the app's local data folder. The
/// uninstaller deletes it (`windows/hooks.nsh`).
const PENDING_FOLDER: &str = "self-update";

/// Whether this build updates itself: not a `debug` build, and one whose
/// configuration has the updater's (`has_updater`: the release
/// configuration's).
pub fn configured(debug: bool, has_updater: bool) -> bool {
    !debug && has_updater
}

/// `builder` with the updater plugin when `configured`: the plugin fails to
/// start without its configuration.
pub fn with_plugin<R: Runtime>(builder: tauri::Builder<R>, configured: bool) -> tauri::Builder<R> {
    if configured {
        builder.plugin(tauri_plugin_updater::Builder::new().build())
    } else {
        builder
    }
}

/// Starts the self-update service ([`super::start`]) when the build is
/// `configured`, with checks on or off (`checks`) and reading the
/// connection's Device updates (`devices`) before it installs. A pending
/// update installs here, before the Tray app shows anything; on success the
/// process ends.
pub fn start(
    app: &AppHandle,
    configured: bool,
    checks: bool,
    devices: DeviceUpdates,
) -> SelfUpdate {
    let running = tray_core::TRAY_APP_VERSION;
    if !configured {
        tracing::info!("this build does not update itself");
        return SelfUpdate::unavailable(running);
    }
    let folder = match app.path().app_local_data_dir() {
        Ok(folder) => folder.join(PENDING_FOLDER),
        Err(error) => {
            tracing::error!(%error, "no folder for Tray app updates; updates are off");
            return SelfUpdate::unavailable(running);
        }
    };
    let updater = match TauriUpdater::new(app) {
        Ok(updater) => updater,
        Err(error) => {
            tracing::error!(%error, "cannot set up the updater; updates are off");
            return SelfUpdate::unavailable(running);
        }
    };
    // The service's tasks are spawned inside the runtime.
    async_runtime::block_on(super::start(
        updater,
        PendingStore::new(folder),
        running,
        checks,
        devices,
    ))
}

struct TauriUpdater {
    updater: tauri_plugin_updater::Updater,
    app: AppHandle,
}

impl TauriUpdater {
    fn new(app: &AppHandle) -> Result<Self, tauri_plugin_updater::Error> {
        let exiting = app.clone();
        let updater = app
            .updater_builder()
            // `install` ends the process with `std::process::exit` right
            // after launching the installer: no destructor runs, so what
            // must not be left behind goes here.
            .on_before_exit(move || {
                tracing::info!("the installer starts; the Tray app quits");
                show_tray_icon(&exiting, false);
            })
            .build()?;
        Ok(Self {
            updater,
            app: app.clone(),
        })
    }

    /// The plugin's update for `release`, from its manifest. The plugin then
    /// requires the signature to name the version (the Tauri CLI signs it
    /// in), so an edited manifest cannot pass an older installer off as
    /// `release`.
    fn update(&self, release: &Release) -> Result<Update, UpdaterError> {
        self.updater
            .restore_update(release.manifest().clone())?
            .ok_or_else(|| UpdaterError(format!("{} is not newer any more", release.version())))
    }
}

impl From<tauri_plugin_updater::Error> for UpdaterError {
    fn from(error: tauri_plugin_updater::Error) -> Self {
        Self(error.to_string())
    }
}

impl Updater for TauriUpdater {
    async fn check(&self) -> Result<Option<Release>, UpdaterError> {
        let Some(update) = self.updater.check().await? else {
            return Ok(None);
        };
        Release::from_manifest(update.raw_json).map(Some)
    }

    async fn download(
        &self,
        release: &Release,
        mut progress: impl FnMut(Percent) + Send,
    ) -> Result<Vec<u8>, UpdaterError> {
        let update = self.update(release)?;
        let mut share = DownloadShare::default();
        let installer = update
            .download(
                |chunk, total| {
                    if let Some(percent) = share.add(chunk, total) {
                        progress(percent);
                    }
                },
                || {},
            )
            .await?;
        Ok(installer)
    }

    fn install(&self, release: &Release, installer: Vec<u8>) -> Result<(), UpdaterError> {
        let update = self.update(release)?;
        // On Windows this returns only when the installer was not launched.
        let launched = update.install(installer);
        // The hook may have hidden it already.
        show_tray_icon(&self.app, true);
        Ok(launched?)
    }
}

/// Shows or hides the tray icon: hidden right before the installer starts, so
/// no stale icon stays in the notification area when the process ends.
fn show_tray_icon(app: &AppHandle, visible: bool) {
    let Some(tray_icon) = app.tray_by_id(TRAY_ICON) else {
        // At start, before the icon exists.
        return;
    };
    if let Err(error) = tray_icon.set_visible(visible) {
        tracing::warn!(%error, visible, "cannot show or hide the tray icon");
    }
}

/// The share of a download received so far, from the chunks the plugin
/// reports.
#[derive(Debug, Default)]
struct DownloadShare {
    received: u64,
    last: Option<Percent>,
}

impl DownloadShare {
    /// Adds a `chunk` of bytes of a download of `total` bytes. Returns the
    /// share when it changed; never without a known total.
    fn add(&mut self, chunk: usize, total: Option<u64>) -> Option<Percent> {
        self.received = self
            .received
            .saturating_add(u64::try_from(chunk).unwrap_or(u64::MAX));
        let total = total.filter(|total| *total > 0)?;
        let share = (self.received.saturating_mul(100) / total).min(100);
        let percent = Percent::new(u8::try_from(share).ok()?)?;
        if self.last == Some(percent) {
            return None;
        }
        self.last = Some(percent);
        Some(percent)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn percent(value: u8) -> Option<Percent> {
        Some(Percent::new(value).unwrap())
    }

    #[test]
    fn the_share_grows_with_the_chunks_and_is_told_once_per_change() {
        let mut share = DownloadShare::default();
        assert_eq!(share.add(10, Some(1000)), percent(1));
        assert_eq!(share.add(1, Some(1000)), None);
        assert_eq!(share.add(489, Some(1000)), percent(50));
        assert_eq!(share.add(500, Some(1000)), percent(100));
    }

    #[test]
    fn a_download_of_unknown_size_tells_no_share() {
        let mut share = DownloadShare::default();
        assert_eq!(share.add(10, None), None);
        assert_eq!(share.add(10, Some(0)), None);
    }

    #[test]
    fn only_a_release_build_with_the_updater_configured_updates_itself() {
        assert!(configured(false, true));
        assert!(!configured(true, true));
        assert!(!configured(false, false));
        assert!(!configured(true, false));
    }

    fn config(json: &str) -> serde_json::Value {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn only_the_release_configuration_configures_the_updater() {
        let plain = config(include_str!("../../tauri.conf.json"));
        assert_eq!(plain.pointer("/plugins/updater"), None);
        assert_eq!(plain.pointer("/bundle/createUpdaterArtifacts"), None);

        let release = config(include_str!("../../tauri.release.conf.json"));
        let endpoints = release
            .pointer("/plugins/updater/endpoints")
            .and_then(serde_json::Value::as_array)
            .unwrap();
        assert!(!endpoints.is_empty());
        for endpoint in endpoints {
            assert!(
                endpoint.as_str().unwrap().starts_with("https://"),
                "{endpoint}"
            );
        }
        assert_eq!(
            release.pointer("/plugins/updater/requireSignedVersion"),
            Some(&serde_json::Value::Bool(true))
        );
        assert_eq!(
            release.pointer("/bundle/createUpdaterArtifacts"),
            Some(&serde_json::Value::Bool(true))
        );
    }

    #[test]
    fn the_uninstaller_deletes_the_pending_folder() {
        let hooks = include_str!("../../windows/hooks.nsh");
        let folder = format!(r#"RMDir /r "$LOCALAPPDATA\${{BUNDLEID}}\{PENDING_FOLDER}""#);
        assert!(hooks.contains(&folder), "{folder}");
    }

    #[test]
    fn more_bytes_than_announced_stay_at_100_percent() {
        let mut share = DownloadShare::default();
        assert_eq!(share.add(2000, Some(1000)), percent(100));
        assert_eq!(share.add(10, Some(1000)), None);
    }
}
