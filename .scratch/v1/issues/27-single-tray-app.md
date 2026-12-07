# 27: Only one Tray app runs at a time

**What to build:** A second start of the Tray app (a second click on its shortcut, autostart while one already runs) does not run a second Tray app. It tells the running one to open its Settings window and exits. Two Tray apps take the Device's connection from each other in turn (newest connection wins, every few seconds), and they race the log files' renames (ticket 10).

**Blocked by:** 16 P4b (touches the same start-up code in `crates/tray-app/src/lib.rs`)

**Status:** open

- [ ] A guard taken before anything else starts (before the session, the logs and the tray icon); look up `tauri-plugin-single-instance` with Context7 for the Tauri 2 version in Cargo.lock and prefer it to a hand-made mutex
- [ ] The second start opens (or brings to the front) the running app's Settings window, then exits without connecting to the Device
- [ ] The hand-check options (`--device-app-package`, `--os-package`) on a second start: the running app ignores them; the second start says on stderr that a Tray app already runs and is to be quit first
- [ ] The self-update path still works: the installer quits the running app and starts the new one (ticket 16); a start right after a quit is not refused for a guard that was not yet let go
- [ ] `RollingLog`'s note about two Tray processes is updated
- [ ] Verified by hand: start twice, one tray icon, Settings opens, the Device connection stays put

## Comments

- 2026-12-07, user during the ticket 13 hand checks: two Tray apps started by mistake took the connection from each other in turn.
