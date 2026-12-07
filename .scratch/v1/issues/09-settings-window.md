# 09: Settings window

**What to build:** A settings window opened from the tray icon (Svelte 5 + TypeScript), created on open and destroyed on close. It shows the connection state and Device info (versions, active Slot) and lets me set autostart at login, Device brightness, dim when idle and screen off when not Connected (both off by default). Settings persist and settings that affect the Device are sent to it.

**Blocked by:** 07, 08

**Status:** in-progress

- [ ] Window opens from the tray menu and frees its WebView when closed (memory checked before and after) (by hand: not checked, the user chose tests only)
- [x] Connection state and Device info update live while the window is open (`commands::stream_status` tests: both the state and the Device info stream; `tray-core/tests/device_status.rs`)
- [ ] Autostart toggle registers or removes per-user login start (by hand: not checked against the real registry)
- [x] Brightness, dimming and screen-off settings are saved and reach the Device (seam 1 tests in `tray-core/tests/device_settings.rs`, `SettingsStore` tests)
- [ ] The Simulator reflects brightness visibly (by hand: not checked)
- [x] Seam 3 test: dimming and screen-off rules applied with a fake clock (`device-app/tests/backlight.rs`)
- [x] Settings survive a restart of the Tray app (`SettingsStore` and `SettingsFile` tests)

## Comments

**2026-11-29, implementation.**

- Decided with the user: no night dimming by hours. Instead "dim when idle" (dims after a delay with nothing playing and no input on the Device; off by default, 5 min, 1 to 60 min, dim brightness 20 % by default) and "screen off when not Connected" (off by default, 30 min, 5 to 240 min). Brightness is 10 to 100 % in steps of 5. Input, a song playing or a new Connected wakes the screen. Tests only, no hand checks.
- Decided by the orchestrator: the rules live on the Device side (the Device app knows input, play state and Connected) and the Device daemon applies the result; "No link" on the Device means "not Connected"; the Device keeps its settings in memory only (the Tray app sends them after every Handshake and on every change); settings file `settings.json` in the Tray app's config folder; autostart off by default, the Windows Run key is the source of truth; OS version and Slot show "Not reported" until tickets 11 to 14. Off wins over dim; music start/stop, Connected, input and new settings count as activity; the first input while Off only wakes the screen (it is swallowed); input while dimmed wakes and acts. Default brightness 100 %.
- Protocol version 9: `DeviceSettings` (`Brightness`, `DimWhenIdle` with `DimDelay`, `ScreenOff` with `ScreenOffDelay`), range-checked also when read from the wire or the file; `Backlight` (`On(Percent)` or `Off`); `DeviceStatus` and `Slot`; `TrayMessage::Settings`, `DeviceMessage::Status`, `DaemonMessage::Settings`, `AppMessage::Version` and `AppMessage::Backlight`.
- Tray core: `settings` module (`SettingsFile`: a missing file gives the defaults, an unreadable one gives the defaults and is moved to `settings.json.bad`, saving writes a temporary file and renames it); `Connection::with_settings`, `device_settings()` (a `watch::Sender`, sent after every Handshake and on every change) and `device_status()` (`DeviceInfo`, `None` without a session).
- Device daemon: keeps the settings and the Device status across Tray app and Device app connections, passes the settings on to the Device app and takes the Device app's version and Backlight; `backlight::apply` only logs for now.
- Device app: `backlight.rs` holds the rule as a pure `decide()` on a clock the tests set; the Simulator shows the result as a dark overlay (an accessible "Brightness" element); the Device app reports its version.
- Tray app: `SettingsStore` (`settings_store.rs`, free of Tauri) loads `settings.json` from `app_config_dir()` at start, builds the `Connection` with it, applies a change to the Device and saves it. `commands::settings` and `set_device_settings` use it (the placeholder is gone); `views::settings_view` and `views::device_settings` convert between the window's `SettingsView` and the protocol's `DeviceSettings` (values brought into range first); `StatusView::from_connection` carries the `DeviceInfo`, and `watch_status` streams changes of the connection state and of the Device info. A failed save still applies the change: the Device keeps it until the Tray app quits, the error is logged, and the window gets a message that the settings are lost on quit. The settings window (`settings_window.rs`) is built on open and destroyed on close, which frees the WebView; the frontend is in `crates/tray-app/ui/` (Svelte 5, TypeScript, Vite); autostart goes through `tauri-plugin-autostart` and the Windows Run key; a test keeps `command_names.rs`, the handler and `capabilities/settings.json` together. Build the frontend before cargo: `cd crates/tray-app/ui && npm ci && npm run build` (`build.rs` fails without `ui/dist`; CI does it with Node 24). For hot reload, run `npx vite` in `ui/` and start the Tray app with `TAURI_CONFIG='{"build":{"devUrl":"http://localhost:5173"}}'` (not tried).
- Tests: protocol (`tests/settings.rs`, 15), Seam 1 (`tray-core/tests/settings.rs` 8, `device_settings.rs` 7, `device_status.rs` 6), Seam 3 (`device-app/tests/backlight.rs`, 25), Tray app: view conversions (round trip, defaults equal on both sides, out-of-range values), `SettingsStore` (defaults, live change, restart, failed save), status streaming of state and Device info, command-list drift. Workspace tests, clippy and fmt pass; `npm run check` and `npm run build` pass.

Not verified by hand: the memory before and after closing the window; autostart in the real registry; the settings window itself (layout, the capability permissions at runtime, hot reload); the Simulator visibly showing the brightness.

Open points:

- Ticket 12 must remove the Simulator overlay and write the hardware backlight (`backlight::apply` in the Device daemon only logs).
- The Device daemon has no default hardware brightness at startup.
- The first input while Off only wakes the screen.
- Autostart from a debug build registers a `target\debug` path.

**2026-11-29, review follow-up.**

- Part B (Tray app window): the autostart checkbox is set after the await; `watch_status` ends when the window is destroyed; a static Mutex stops a double click on "Settings..." opening two windows; a CSP; `command_names.rs` holds the command list shared by the handler and `capabilities/settings.json`, with a drift test; the default Device is passed from `main`; screen-off minutes are stepped and clamped in TypeScript; plain `u8` brightness math with named defaults and boundary tests; `npm run check` runs before the build; `permissions/autogenerated` is ignored by git.
- Device side: the safety floor of ADR-0006: `BacklightOutput` and `DeviceDaemon::bind_with` (an output can be passed in; `LoggingBacklight` for now); the Device daemon turns the screen on at the settings' brightness when it starts and whenever the link to the Device app ends. `Backlight::On(Brightness)` where `Brightness` wraps `Percent`; one `Stepped<MIN, MAX, STEP>` bounded type for the delays and Brightness; the backlight state moved out of `screen.rs` into `backlight.rs` (`ScreenBacklight`, `wake()` returns `Woke` and one `acting()` gate); the Simulator overlay is a `draws-overlay` choice made once in the Device app's `main`; `TrayLinkError::StateClosed`; ADR-0006 records who decides and who applies.
- Tray side: `SettingsFile` moves a file to `.bad` only on parse or range errors (an I/O error does not), and a `Stored` struct with `#[serde(default)]` for future top-level fields; saves are serialized (`SettingsStore` holds a Mutex across apply and save); `DeviceInfo { daemon_version, status }` is published in one hop (`Session::connect_publishing`); `Connection::device_info()` replaces `device_status()`; a single `Connection::new(device, settings)`.
- New tests: 14 `decide()` unit tests, 4 Slint tests, 5 Device daemon safety-floor tests, `.bad` tests for `SettingsFile`, a reconnect test in tray-core, the command-list drift test, view default and boundary tests. Workspace tests, clippy and fmt pass.
- Open points: the local socket has no version Handshake (same gap as v8); a settings change while no Device app is linked does not re-apply the restore; nested settings fields are not defaulted by serde; ticket 12 swaps in a sysfs `BacklightOutput` and turns the overlay off. Hand checks stay open, so the Status stays `in-progress`.
- 2026-12-06, user on the real Device: the Brightness slider changes the backlight only when it is let go, so sliding is not smooth. Not important to the user; a candidate for later (send while dragging, throttled).
- 2026-12-07: the Brightness and Dimmed brightness sliders now apply while dragged (sent, not saved) and save on release. Hand check on the Device: drag slowly and fast (the backlight follows, no lag after stopping); the released value stays and survives reopening the window and restarting the Tray app.
