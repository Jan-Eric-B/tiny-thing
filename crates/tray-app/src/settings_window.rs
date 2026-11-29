//! The settings window: the one window of the Tray app. It exists only while
//! it is open; closing destroys it, which frees its WebView.

use std::sync::{Mutex, PoisonError};
use tauri::async_runtime;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

/// The window's label, which `capabilities/settings.json` names too.
pub const LABEL: &str = "settings";

const TITLE: &str = "TinyThing settings";

/// Opens the settings window, or brings it to the front when it is open.
///
/// The window is built on a spawned task: building a window from an event
/// handler or a synchronous command deadlocks on Windows.
pub fn open(app: &AppHandle) {
    let app = app.clone();
    async_runtime::spawn(async move {
        // One open at a time: a second click then finds the window the first
        // one built and focuses it, instead of failing on the same label.
        let _opening = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = open_now(&app) {
            tracing::error!(%error, "cannot open the settings window");
        }
    });
}

static OPENING: Mutex<()> = Mutex::new(());

fn open_now(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(LABEL) {
        window.unminimize()?;
        window.show()?;
        return window.set_focus();
    }
    WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
        .title(TITLE)
        .inner_size(480.0, 720.0)
        .build()?;
    Ok(())
}
