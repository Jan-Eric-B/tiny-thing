//! The words of first-setup guidance: the "First setup" section of the
//! settings window, the hint for a Car Thing that is not seen, the
//! notification and the tooltip line. The Tray core only says which guidance
//! the plugged-in Car Thing calls for ([`Guidance`]). Pure, so it is tested
//! without a window.

use crate::links::{Page, RELEASES_URL};
use serde::Serialize;
use tray_core::guidance::{FLASHTHING_VERSION, FLASHTHING_WINDOWS_SHA256, Guidance, GuidanceKind};
use tray_core::usb::OldFirmware;

/// The name of the flashthing-cli download for Windows.
const FLASHTHING_WINDOWS_EXE: &str = "flashthing-cli-windows-x86_64.exe";

/// The TinyThing OS image of this version: an asset of its GitHub Release,
/// named `tinything-os-<version>-flashthing.zip`. The OS is built on the build
/// VM (ADR-0005): `just release-asset` in `os/` names the release image's
/// Flash zip so and the maintainer uploads it; the Publish workflow
/// (`release-tool check-release-assets`) holds the release back until it is
/// there. Downloaded from `releases/download/v<version>/` of [`RELEASES_URL`].
const IMAGE_ZIP: &str = concat!(
    "tinything-os-",
    env!("CARGO_PKG_VERSION"),
    "-flashthing.zip"
);

/// Which step [`GuidanceView`] is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GuidanceKindView {
    EnterRecoveryMode,
    Flash,
}

/// One step of a guidance: what to do, and what goes with it, if anything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepView {
    pub text: String,
    pub extra: Option<StepExtra>,
}

/// What goes with a step: a command or address to copy, shown as text to
/// select (there is no clipboard), or a web page to open in the browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum StepExtra {
    Code(String),
    Link(Page),
}

/// The words of a guidance: a title, paragraphs before the numbered steps,
/// the steps, and paragraphs after them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidanceView {
    pub kind: GuidanceKindView,
    pub title: String,
    pub text: Vec<String>,
    pub steps: Vec<StepView>,
    pub notes: Vec<String>,
}

fn step(text: &str) -> StepView {
    StepView {
        text: text.to_owned(),
        extra: None,
    }
}

fn step_with_code(text: &str, code: &str) -> StepView {
    StepView {
        text: text.to_owned(),
        extra: Some(StepExtra::Code(code.to_owned())),
    }
}

fn step_with_link(text: &str, page: Page) -> StepView {
    StepView {
        text: text.to_owned(),
        extra: Some(StepExtra::Link(page)),
    }
}

/// How to put a Car Thing into recovery mode, the state in which it takes a
/// Flash.
fn recovery_mode_steps() -> Vec<StepView> {
    vec![
        step("Unplug the Car Thing from the computer."),
        step("Hold buttons 1 and 4 on the Car Thing and plug the cable in while you hold them."),
        step("Let go after a few seconds. The screen stays dark in recovery mode; that is right."),
        step("This window then shows how to flash it."),
    ]
}

/// The hint for a Car Thing the computer does not see: a Car Thing with
/// Spotify's stock firmware does not show up on USB at all.
pub fn not_seen_hint() -> GuidanceView {
    GuidanceView {
        kind: GuidanceKindView::EnterRecoveryMode,
        title: "Car Thing not seen?".to_owned(),
        text: vec![
            "A Car Thing with Spotify's stock firmware is invisible on USB, so TinyThing cannot tell it from no Car Thing at all. To set it up, put it into recovery mode:".to_owned(),
        ],
        steps: recovery_mode_steps(),
        notes: Vec::new(),
    }
}

impl From<Guidance> for GuidanceView {
    fn from(guidance: Guidance) -> Self {
        match guidance {
            Guidance::EnterRecoveryMode { firmware } => Self {
                kind: GuidanceKindView::EnterRecoveryMode,
                title: "Put the Car Thing into recovery mode".to_owned(),
                text: vec![
                    format!("{}, not TinyThing OS.", firmware_words(firmware)),
                    "A Flash writes TinyThing OS to it, and only works while the Car Thing is in recovery mode.".to_owned(),
                ],
                steps: recovery_mode_steps(),
                notes: Vec::new(),
            },
            Guidance::Flash => flash_view(),
        }
    }
}

/// How to Flash from Windows with the pinned flashthing-cli.
fn flash_view() -> GuidanceView {
    GuidanceView {
        kind: GuidanceKindView::Flash,
        title: "Flash TinyThing OS".to_owned(),
        text: vec![
            "The Car Thing is in recovery mode and ready for a Flash.".to_owned(),
            "A Flash replaces the firmware; Spotify's stock firmware cannot be brought back once replaced. A Flash can always be repeated from recovery mode.".to_owned(),
            "A backup of the Car Thing's env partition (its boot settings) before the first Flash is optional. It cannot be made from Windows alone: it needs the Linux route in section 6 of the TinyThing OS README (os/README.md).".to_owned(),
        ],
        steps: vec![
            step_with_code(
                &format!("Download flashthing-cli {FLASHTHING_VERSION} for Windows:"),
                &format!("https://github.com/JoeyEamigh/flashthing/releases/download/v{FLASHTHING_VERSION}/{FLASHTHING_WINDOWS_EXE}"),
            ),
            step_with_code(
                "Check the download in PowerShell, in its folder. The command prints True when the file is the right one; do not go on if it prints False:",
                &format!("(Get-FileHash .\\{FLASHTHING_WINDOWS_EXE}).Hash -eq '{FLASHTHING_WINDOWS_SHA256}'"),
            ),
            step_with_code(
                "Download the TinyThing OS image of this version into the same folder:",
                &format!("{RELEASES_URL}/download/v{}/{IMAGE_ZIP}", env!("CARGO_PKG_VERSION")),
            ),
            step_with_link(
                "Once per computer, the Car Thing needs the WinUSB driver, which the free tool Zadig binds to it. Download Zadig from its page:",
                Page::Zadig,
            ),
            step("Run Zadig as administrator and choose Options > List All Devices. Choose GX-CHIP in the list: that is the Car Thing in recovery mode. Check that the USB ID fields below the list show 1B8E and C003. Set the driver to WinUSB and click Replace Driver (or Install Driver when no driver is installed yet)."),
            step_with_code(
                "Flash it in PowerShell, in the folder of the tool and the image, while the Car Thing is still in recovery mode. Do not touch the cable until it ends:",
                &format!(".\\{FLASHTHING_WINDOWS_EXE} '.\\{IMAGE_ZIP}'"),
            ),
            step("It worked when the last line of its output is done! The tool exits with code 0 even when the Flash failed, so read that line (failed to flash device: ... means it failed)."),
            step("Unplug the Car Thing and plug it in again normally, without holding any button. It then connects by itself."),
        ],
        notes: vec![
            "If the tool stops with a device-not-found or access error after the Car Thing restarted during the Flash, Windows lists the Car Thing again without the WinUSB driver. Run Zadig as administrator again and choose Options > List All Devices. Choose GX-CHIP in the list, check that the USB ID fields show 1B8E and C003 and that the driver is not WinUSB yet, and bind WinUSB to it as before. Then put the Car Thing into recovery mode again (unplug it, hold buttons 1 and 4 while you plug the cable in, let go after a few seconds) and run the Flash command again.".to_owned(),
        ],
    }
}

/// What the Car Thing runs, in the words of the guidance.
fn firmware_words(firmware: OldFirmware) -> &'static str {
    match firmware {
        OldFirmware::ThingLabs => "This Car Thing runs Thing Labs (DeskThing) firmware",
        OldFirmware::AdbGadget => {
            "This Car Thing runs firmware with the ADB gadget of superbird-tool"
        }
        OldFirmware::OtherLinux => "This Car Thing runs other Linux firmware",
    }
}

/// The notification of a kind of guidance, as title and body. Short: the
/// settings window and the tooltip carry the details.
pub fn notification(kind: GuidanceKind) -> (&'static str, &'static str) {
    match kind {
        GuidanceKind::EnterRecoveryMode => (
            "Car Thing found",
            "It runs other firmware. Open Settings from the TinyThing tray icon to see how to put it into recovery mode.",
        ),
        GuidanceKind::Flash => (
            "Car Thing in recovery mode",
            "Open Settings from the TinyThing tray icon to see how to flash it.",
        ),
    }
}

/// The tooltip line of a kind of guidance. Toasts from a program that is
/// not installed can be suppressed, so the tooltip is the channel that
/// always shows it.
pub fn tooltip_line(kind: GuidanceKind) -> &'static str {
    match kind {
        GuidanceKind::EnterRecoveryMode => {
            "Car Thing found: open Settings to put it into recovery mode"
        }
        GuidanceKind::Flash => "Car Thing in recovery mode: open Settings to flash it",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use tray_core::usb::CarThing;

    const KINDS: [GuidanceKind; 2] = [GuidanceKind::EnterRecoveryMode, GuidanceKind::Flash];

    fn flash() -> GuidanceView {
        GuidanceView::from(Guidance::for_car_thing(CarThing::RecoveryMode).unwrap())
    }

    fn old_firmware(firmware: OldFirmware) -> GuidanceView {
        GuidanceView::from(Guidance::for_car_thing(CarThing::OldFirmware(firmware)).unwrap())
    }

    /// The command or address of `step` to copy, if any.
    fn code(step: &StepView) -> Option<&str> {
        match &step.extra {
            Some(StepExtra::Code(code)) => Some(code),
            _ => None,
        }
    }

    /// The page `step` links to, if any.
    fn link(step: &StepView) -> Option<Page> {
        match step.extra {
            Some(StepExtra::Link(page)) => Some(page),
            _ => None,
        }
    }

    /// Everything a view says, as one text.
    fn all_words(view: &GuidanceView) -> String {
        let mut words = vec![view.title.clone()];
        words.extend(view.text.iter().cloned());
        for step in &view.steps {
            words.push(step.text.clone());
            words.extend(code(step).map(str::to_owned));
        }
        words.extend(view.notes.iter().cloned());
        words.join("\n")
    }

    /// The index of the first step that mentions `text`.
    fn step_with(view: &GuidanceView, text: &str) -> usize {
        view.steps
            .iter()
            .position(|step| {
                step.text.contains(text) || code(step).is_some_and(|code| code.contains(text))
            })
            .unwrap_or_else(|| panic!("no step mentions {text}"))
    }

    #[test]
    fn old_firmware_guidance_tells_how_to_enter_recovery_mode() {
        let view = old_firmware(OldFirmware::ThingLabs);
        assert_eq!(view.kind, GuidanceKindView::EnterRecoveryMode);
        let words = all_words(&view);
        assert!(words.contains("recovery mode"), "{words}");
        assert!(words.contains("buttons 1 and 4"), "{words}");
        assert!(words.contains("dark"), "{words}");
        assert!(view.steps.iter().all(|step| step.extra.is_none()));
    }

    #[test]
    fn each_old_firmware_is_named_in_its_own_words() {
        let thing_labs = old_firmware(OldFirmware::ThingLabs).text;
        let adb_gadget = old_firmware(OldFirmware::AdbGadget).text;
        let other = old_firmware(OldFirmware::OtherLinux).text;
        assert_ne!(thing_labs, adb_gadget);
        assert_ne!(thing_labs, other);
        assert_ne!(adb_gadget, other);
        assert!(thing_labs[0].contains("Thing Labs"), "{thing_labs:?}");
        assert!(adb_gadget[0].contains("ADB"), "{adb_gadget:?}");
        assert!(other[0].contains("other Linux"), "{other:?}");
    }

    #[test]
    fn recovery_mode_guidance_is_honest_about_what_a_flash_replaces() {
        let words = all_words(&flash());
        assert!(
            words.contains("Spotify's stock firmware cannot be brought back"),
            "{words}"
        );
        assert!(words.contains("can always be repeated"), "{words}");
        // The backup is optional and not a Windows route.
        assert!(words.contains("optional"), "{words}");
        assert!(words.contains("section 6"), "{words}");
        assert!(words.contains("Linux"), "{words}");
    }

    #[test]
    fn recovery_mode_guidance_gives_the_windows_flash_steps_in_order() {
        let view = flash();
        assert_eq!(view.kind, GuidanceKindView::Flash);
        let words = all_words(&view);
        assert!(
            words.contains(&format!("flashthing-cli {FLASHTHING_VERSION}")),
            "{words}"
        );
        let download = step_with(
            &view,
            &format!("/releases/download/v{FLASHTHING_VERSION}/flashthing-cli-windows-x86_64.exe"),
        );
        let check = step_with(&view, FLASHTHING_WINDOWS_SHA256);
        let image = step_with(&view, "-flashthing.zip");
        let zadig = step_with(&view, "Zadig");
        let driver = step_with(&view, "GX-CHIP");
        let flash = step_with(&view, "-flashthing.zip'");
        let result = step_with(&view, "done!");
        let replug = step_with(&view, "plug it in again");
        assert!(download < check, "{words}");
        assert!(check < image, "{words}");
        assert!(image < zadig, "{words}");
        assert!(zadig < driver, "{words}");
        assert!(driver < flash, "{words}");
        assert!(flash < result, "{words}");
        assert!(result < replug, "{words}");
        let driver_text = &view.steps[driver].text;
        assert!(driver_text.contains("as administrator"), "{words}");
        assert!(
            driver_text.contains("Options > List All Devices"),
            "{words}"
        );
        assert!(driver_text.contains("USB ID fields"), "{words}");
        assert!(
            driver_text.contains("1B8E") && driver_text.contains("C003"),
            "{words}"
        );
        assert!(driver_text.contains("WinUSB"), "{words}");
        assert!(driver_text.contains("Replace Driver"), "{words}");
        assert!(driver_text.contains("Install Driver"), "{words}");
        assert!(
            view.steps[result].text.contains("exits with code 0"),
            "{words}"
        );
    }

    #[test]
    fn the_zadig_step_links_the_zadig_page_and_the_list_names_the_car_thing_gx_chip() {
        let view = flash();
        let zadig = &view.steps[step_with(&view, "Zadig")];
        assert_eq!(link(zadig), Some(Page::Zadig));
        // Zadig's list has no USB ID: the entry is found by its name.
        let driver = &view.steps[step_with(&view, "GX-CHIP")];
        assert!(!driver.text.contains("entry with the USB ID"));
        assert!(
            view.steps
                .iter()
                .filter(|step| link(step).is_some())
                .count()
                == 1
        );
    }

    #[test]
    fn the_hash_check_is_a_command_that_prints_true_for_the_pinned_file() {
        let view = flash();
        let check = &view.steps[step_with(&view, FLASHTHING_WINDOWS_SHA256)];
        assert_eq!(
            code(check),
            Some(
                r"(Get-FileHash .\flashthing-cli-windows-x86_64.exe).Hash -eq '9791ab9d1493dbc1e9376dc286a17cee929a6cd99dea0ed1515b16bc6c8f8e32'"
            )
        );
        assert!(check.text.contains("True"), "{}", check.text);
    }

    #[test]
    fn the_image_is_the_release_asset_of_this_version_flashed_from_the_folder_of_the_tool() {
        let view = flash();
        let version = env!("CARGO_PKG_VERSION");
        let zip = format!("tinything-os-{version}-flashthing.zip");
        let download = step_with(&view, &zip);
        assert_eq!(
            code(&view.steps[download]),
            Some(
                format!(
                    "https://github.com/Jan-Eric-B/tiny-thing/releases/download/v{version}/{zip}"
                )
                .as_str()
            )
        );
        assert!(view.steps[download].text.contains("same folder"));
        let flash = step_with(&view, &format!(r"'.\{zip}'"));
        assert!(download < flash);
        assert_eq!(
            code(&view.steps[flash]),
            Some(format!(r".\flashthing-cli-windows-x86_64.exe '.\{zip}'").as_str())
        );
    }

    /// The publish check (`release-tool check-release-assets`) holds a
    /// release back until it has an asset of exactly this name.
    #[test]
    fn the_image_is_an_asset_the_publish_check_requires() {
        let version: release_tool::Version = env!("CARGO_PKG_VERSION").parse().unwrap();
        assert!(release_tool::release_assets(version).contains(&IMAGE_ZIP.to_owned()));
    }

    #[test]
    fn a_driver_lost_after_a_restart_is_bound_again_before_the_command_runs_again() {
        let notes = flash().notes.join("\n");
        let zadig = notes.find("Zadig").unwrap();
        let gx_chip = notes.find("GX-CHIP").unwrap();
        assert!(zadig < gx_chip, "{notes}");
        assert!(notes.contains("1B8E and C003"), "{notes}");
        assert!(
            gx_chip < notes.find("recovery mode again").unwrap(),
            "{notes}"
        );
        let recovery_mode = notes.find("recovery mode again").unwrap();
        let again = notes.find("run the Flash command again").unwrap();
        assert!(zadig < recovery_mode && recovery_mode < again, "{notes}");
        assert!(notes.contains("buttons 1 and 4"), "{notes}");
    }

    #[test]
    fn guidance_uses_the_glossary_term_recovery_mode_only() {
        let views = [
            old_firmware(OldFirmware::ThingLabs),
            old_firmware(OldFirmware::AdbGadget),
            old_firmware(OldFirmware::OtherLinux),
            flash(),
            not_seen_hint(),
        ];
        let mut words: Vec<String> = views.iter().map(all_words).collect();
        for kind in KINDS {
            let (title, body) = notification(kind);
            words.extend([
                title.to_owned(),
                body.to_owned(),
                tooltip_line(kind).to_owned(),
            ]);
        }
        for text in words {
            let text = text.to_lowercase();
            for avoided in ["usb mode", "burn mode", "maskrom"] {
                assert!(!text.contains(avoided), "{avoided}: {text}");
            }
        }
    }

    #[test]
    fn the_hint_for_a_car_thing_not_seen_explains_stock_firmware_and_recovery_mode() {
        let hint = not_seen_hint();
        assert_eq!(hint.title, "Car Thing not seen?");
        let words = all_words(&hint);
        assert!(words.contains("stock firmware"), "{words}");
        assert!(words.contains("buttons 1 and 4"), "{words}");
    }

    #[test]
    fn guidance_serializes_in_camel_case() {
        let json = serde_json::to_value(old_firmware(OldFirmware::OtherLinux)).unwrap();
        assert_eq!(json["kind"], "enterRecoveryMode");
        assert!(json["title"].is_string());
        assert!(json["text"].is_array());
        assert!(json["steps"][0]["text"].is_string());
        assert!(json["steps"][0]["extra"].is_null());
        let flash_json = serde_json::to_value(flash()).unwrap();
        let step_json = |text: &str| {
            flash_json["steps"]
                .as_array()
                .unwrap()
                .iter()
                .find(|step| step["text"].as_str().unwrap().contains(text))
                .unwrap_or_else(|| panic!("no step mentions {text}"))
                .clone()
        };
        assert_eq!(
            step_json("Download Zadig")["extra"],
            serde_json::json!({ "kind": "link", "value": "https://zadig.akeo.ie/" })
        );
        assert_eq!(step_json("PowerShell")["extra"]["kind"], "code");
        assert!(step_json("PowerShell")["extra"]["value"].is_string());
        assert!(json["notes"].is_array());
        assert_eq!(serde_json::to_value(flash()).unwrap()["kind"], "flash");
    }

    #[test]
    fn each_kind_has_words_of_its_own() {
        let (recovery_title, recovery_body) = notification(GuidanceKind::EnterRecoveryMode);
        let (flash_title, flash_body) = notification(GuidanceKind::Flash);
        assert_eq!(recovery_title, "Car Thing found");
        assert_eq!(flash_title, "Car Thing in recovery mode");
        assert!(
            recovery_body.contains("put it into recovery mode"),
            "{recovery_body}"
        );
        assert!(flash_body.contains("flash it"), "{flash_body}");
        let recovery_line = tooltip_line(GuidanceKind::EnterRecoveryMode);
        let flash_line = tooltip_line(GuidanceKind::Flash);
        assert!(
            recovery_line.contains("put it into recovery mode"),
            "{recovery_line}"
        );
        assert!(flash_line.contains("flash it"), "{flash_line}");
    }

    #[test]
    fn the_notification_and_the_tooltip_point_to_settings_alike() {
        for kind in KINDS {
            let (_, body) = notification(kind);
            for text in [body, tooltip_line(kind)] {
                assert!(text.to_lowercase().contains("open settings"), "{text}");
            }
        }
    }
}
