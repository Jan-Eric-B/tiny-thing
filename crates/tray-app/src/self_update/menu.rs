//! The tray menu's "Install update" item: it shows while an update is ready
//! and does what the settings window's "Install and restart" does.

use super::commands::{SelfUpdateState, SelfUpdateView};
use tauri::menu::{Menu, MenuItem};
use tauri::{AppHandle, Wry};
use tokio::sync::watch;

/// The item's menu id.
pub const INSTALL_UPDATE: &str = "install-update";

/// Where the item goes: after "Settings...", before "Quit".
const POSITION: usize = 1;

/// How the "Install update" item looks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallItem {
    pub text: String,
    /// False while a Device update is being sent: the update waits for it
    /// (the settings window says so).
    pub enabled: bool,
}

/// The item for `state`: only a ready update has one.
pub fn install_item(state: &SelfUpdateState) -> Option<InstallItem> {
    match state {
        SelfUpdateState::Ready {
            version,
            can_install,
        } => Some(InstallItem {
            text: format!("Install update {version}"),
            enabled: *can_install,
        }),
        _ => None,
    }
}

/// Keeps the item in `menu` as `view` says, until the service has ended.
pub async fn follow(app: AppHandle, menu: Menu<Wry>, mut view: watch::Receiver<SelfUpdateView>) {
    let mut shown: Option<(MenuItem<Wry>, InstallItem)> = None;
    loop {
        let wanted = install_item(&view.borrow_and_update().state);
        if let Err(error) = show(&app, &menu, &mut shown, wanted) {
            tracing::warn!(%error, "cannot show the update in the tray menu");
        }
        if view.changed().await.is_err() {
            return;
        }
    }
}

/// Brings the item in `menu` to `wanted`; `shown` is what is there.
fn show(
    app: &AppHandle,
    menu: &Menu<Wry>,
    shown: &mut Option<(MenuItem<Wry>, InstallItem)>,
    wanted: Option<InstallItem>,
) -> tauri::Result<()> {
    match (shown.as_mut(), wanted) {
        (None, None) => {}
        (Some((item, _)), None) => {
            menu.remove(&*item)?;
            *shown = None;
        }
        (None, Some(wanted)) => {
            let item = MenuItem::with_id(
                app,
                INSTALL_UPDATE,
                &wanted.text,
                wanted.enabled,
                None::<&str>,
            )?;
            menu.insert(&item, POSITION)?;
            *shown = Some((item, wanted));
        }
        (Some((item, current)), Some(wanted)) => {
            if current.text != wanted.text {
                item.set_text(&wanted.text)?;
                current.text = wanted.text;
            }
            if current.enabled != wanted.enabled {
                item.set_enabled(wanted.enabled)?;
                current.enabled = wanted.enabled;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_update::commands::FailedStep;

    fn ready(can_install: bool) -> SelfUpdateState {
        SelfUpdateState::Ready {
            version: "0.2.0".to_owned(),
            can_install,
        }
    }

    #[test]
    fn a_ready_update_has_an_item_that_installs_it() {
        assert_eq!(
            install_item(&ready(true)),
            Some(InstallItem {
                text: "Install update 0.2.0".to_owned(),
                enabled: true,
            })
        );
    }

    #[test]
    fn the_item_is_disabled_while_a_device_update_is_sent() {
        let item = install_item(&ready(false)).unwrap();
        assert_eq!(item.text, "Install update 0.2.0");
        assert!(!item.enabled);
    }

    #[test]
    fn every_other_state_has_no_item() {
        let others = [
            SelfUpdateState::Unavailable,
            SelfUpdateState::Idle,
            SelfUpdateState::Checking,
            SelfUpdateState::UpToDate,
            SelfUpdateState::Downloading {
                version: "0.2.0".to_owned(),
                percent: 40,
            },
            SelfUpdateState::Installing {
                version: "0.2.0".to_owned(),
            },
            SelfUpdateState::Failed {
                step: FailedStep::Install,
                message: "no".to_owned(),
            },
        ];
        for state in others {
            assert_eq!(install_item(&state), None, "{state:?}");
        }
    }
}
