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

/// What to do to the menu so it shows the item that is wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    None,
    Insert(InstallItem),
    Remove,
    /// Set what is `Some` on the shown item.
    Update {
        text: Option<String>,
        enabled: Option<bool>,
    },
}

/// The change from the item `shown` in the menu to the one `wanted`.
fn menu_change(shown: Option<&InstallItem>, wanted: Option<InstallItem>) -> Change {
    match (shown, wanted) {
        (None, None) => Change::None,
        (Some(_), None) => Change::Remove,
        (None, Some(wanted)) => Change::Insert(wanted),
        (Some(shown), Some(wanted)) if *shown == wanted => Change::None,
        (Some(shown), Some(wanted)) => Change::Update {
            text: (shown.text != wanted.text).then_some(wanted.text),
            enabled: (shown.enabled != wanted.enabled).then_some(wanted.enabled),
        },
    }
}

/// Brings the item in `menu` to `wanted`; `shown` is what is there.
fn show(
    app: &AppHandle,
    menu: &Menu<Wry>,
    shown: &mut Option<(MenuItem<Wry>, InstallItem)>,
    wanted: Option<InstallItem>,
) -> tauri::Result<()> {
    match menu_change(shown.as_ref().map(|(_, current)| current), wanted) {
        Change::None => {}
        Change::Remove => {
            if let Some((item, _)) = shown.as_ref() {
                menu.remove(item)?;
            }
            *shown = None;
        }
        Change::Insert(wanted) => {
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
        Change::Update { text, enabled } => {
            let Some((item, current)) = shown.as_mut() else {
                return Ok(());
            };
            if let Some(text) = text {
                item.set_text(&text)?;
                current.text = text;
            }
            if let Some(enabled) = enabled {
                item.set_enabled(enabled)?;
                current.enabled = enabled;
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

    fn item(text: &str, enabled: bool) -> InstallItem {
        InstallItem {
            text: text.to_owned(),
            enabled,
        }
    }

    #[test]
    fn an_item_wanted_and_not_shown_is_inserted() {
        assert_eq!(
            menu_change(None, Some(item("Install update 0.2.0", true))),
            Change::Insert(item("Install update 0.2.0", true))
        );
    }

    #[test]
    fn an_item_shown_and_no_longer_wanted_is_removed() {
        assert_eq!(
            menu_change(Some(&item("Install update 0.2.0", true)), None),
            Change::Remove
        );
    }

    #[test]
    fn nothing_changes_when_the_menu_shows_what_is_wanted() {
        assert_eq!(menu_change(None, None), Change::None);
        let shown = item("Install update 0.2.0", true);
        assert_eq!(menu_change(Some(&shown), Some(shown.clone())), Change::None);
    }

    #[test]
    fn a_shown_item_changes_only_what_differs() {
        let shown = item("Install update 0.2.0", true);
        assert_eq!(
            menu_change(Some(&shown), Some(item("Install update 0.2.0", false))),
            Change::Update {
                text: None,
                enabled: Some(false),
            }
        );
        assert_eq!(
            menu_change(Some(&shown), Some(item("Install update 0.3.0", true))),
            Change::Update {
                text: Some("Install update 0.3.0".to_owned()),
                enabled: None,
            }
        );
        assert_eq!(
            menu_change(Some(&shown), Some(item("Install update 0.3.0", false))),
            Change::Update {
                text: Some("Install update 0.3.0".to_owned()),
                enabled: Some(false),
            }
        );
    }
}
