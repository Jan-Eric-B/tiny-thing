# 27: Only one Tray app runs at a time

**What to build:** A second start of the Tray app (a second click on its shortcut, autostart while one already runs) does not run a second Tray app. It tells the running one to open its Settings window and exits. Two Tray apps take the Device's connection from each other in turn (newest connection wins, every few seconds), and they race the log files' renames (ticket 10).

**Blocked by:** 16 P4b (touches the same start-up code in `crates/tray-app/src/lib.rs`)

**Status:** in-progress

- [x] A guard taken before anything else starts (before the session, the logs and the tray icon); look up `tauri-plugin-single-instance` with Context7 for the Tauri 2 version in Cargo.lock and prefer it to a hand-made mutex
- [x] The second start opens (or brings to the front) the running app's Settings window, then exits without connecting to the Device
- [x] The hand-check options (`--device-app-package`, `--os-package`) on a second start: the running app ignores them; the second start says on stderr that a Tray app already runs and is to be quit first
- [ ] The self-update path still works: the installer quits the running app and starts the new one (ticket 16); a start right after a quit is not refused for a guard that was not yet let go
- [x] `RollingLog`'s note about two Tray processes is updated
- [x] Verified by hand: start twice, one tray icon, Settings opens, the Device connection stays put

## Comments

- 2026-12-07, user during the ticket 13 hand checks: two Tray apps started by mistake took the connection from each other in turn.

- 2026-12-07, built: `tauri-plugin-single-instance` 2.5.5 (newest 2.x older than two weeks, 2026-10-28; needs tauri ^2.12, Cargo.lock has 2.12.7; pinned with `=` because `single_instance.rs` looks for the plugin's mutex by its name, `<identifier>-sim`), registered first in `shell::run` (`crates/tray-app/src/single_instance.rs`). The plugin runs while Tauri builds the app, so a second start ends inside it (exit code 0) before the session, the logs and the tray icon start; it hands its arguments to the running app, whose callback calls `settings_window::open` (what the tray menu's Settings... item calls). A second start with `--device-app-package` or `--os-package` first prints on stderr that a Tray app already runs and ignores them (the plugin leaves no chance to print afterwards, so `warn_when_options_are_ignored` probes the plugin's mutex with `OpenMutexW` before it; the wording is `ignored_options_notice`, unit tested). `--device` and `--simulator` are ignored too but not named in the notice (ticket scope). `RollingLog`'s note is updated.

  Self-update path: the plugin's mutex is released by the operating system when the process ends, however it ends (the updater's `std::process::exit`, or the installer killing the process). Tauri's NSIS template (2.7.0) kills a running app in the Install section (`CheckIfAppIsRunning`, then a 500 ms sleep) before it copies the new exe, and starts the new one only in `.onInstSuccess`, so the old process, and with it the mutex, is gone before the new Tray app starts. Not run end to end here (no signed update available); it follows from that order.

  By hand (release build, `cargo build --release -p tray-app`, the Car Thing connected or not):
  1. Start `target\release\tray-app.exe`, then start it again. `tasklist /fi "imagename eq tray-app.exe"` lists one process; the running app's Settings window opens (or comes to the front if open); there is still one tray icon and the Device connection (icon and tooltip) does not blink.
  2. From PowerShell: `Start-Process target\release\tray-app.exe -ArgumentList '--device-app-package','nonexistent.ttapp' -RedirectStandardError err.txt -Wait`, then read err.txt: it says a Tray app already runs and ignores `--device-app-package`; the exit code is 0 and no second process remains.
  3. Quit from the tray icon's menu, start again: it starts normally (the guard was let go).
- 2026-12-08, user: verified by hand with the release build from main a681342 (second start with --device-app-package: one tray icon, Settings came to the front, the notice printed). The self-update item stays open until a real self-update runs (ticket 16 P5).

- 2026-12-08, review finding R6 (user decision: the running Tray app tells the user): the second start no longer prints on stderr, which a release build (`windows_subsystem = "windows"`) shows nowhere unless redirected. The running Tray app parses the arguments the plugin's callback hands it (`Args::try_parse_from`) and, when they name `--device-app-package` or `--os-package`, logs it and shows a notification, titled "TinyThing is already running", e.g. "--os-package ignored. Quit TinyThing from its tray icon first, then start it with the option to use it." (`ignored_options_notice` in `single_instance.rs`, unit tested on argument lists). It still opens the Settings window. Deleted: the `OpenMutexW` probe of the plugin's private mutex name (`warn_when_options_are_ignored`, `another_tray_app_runs`, the unsafe block and its self-made-mutex test), the `windows` features `Win32_System_Threading` and (dev) `Win32_Security`, and the `=2.5.5` pin, now `2.5.5` like the other Tauri plugins (Cargo.lock unchanged). Hand check step 2 above becomes: start the second Tray app with `--device-app-package nonexistent.ttapp`; the notification appears and the log has the line.
