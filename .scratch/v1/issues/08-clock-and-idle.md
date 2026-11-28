# 08: Clock and idle

**What to build:** The Device shows a large clock when nothing has played for two minutes or when the back button selects it. The Tray core sends time and time zone on every connect; the Device keeps the clock running when disconnected, and shows no clock at all before it has been Connected once since boot.

**Blocked by:** 01

**Status:** in-progress

- [x] Time and time zone sent after every Handshake
- [x] Seam 3 tests with a fake clock: clock screen after 2 minutes with nothing playing; back to Now Playing when something plays; back button toggles; no clock before the first Connected since boot; clock keeps running after the connection drops
- [x] Clock formatting follows the computer's 12/24 h setting
- [x] Daylight-saving and time-zone changes on the computer reach the Device on the next update

## Comments

**2026-11-24, implementation.**

- Decided with the user: a paused song counts as nothing played for the 2-minute rule, and the Clock shows the date as well as the time. A Device that is not Connected counts as nothing playing too (answers 07's open question 1: the last song no longer stays "playing" under the hint for good).
- Protocol version 8: `TrayMessage::Clock` and `DaemonMessage::Clock` carry a `Clock`: the wall time (aged on arrival, like `Progress`), the UTC offset in force (at most 18 h either way), the hour cycle (`TwentyFour`, or `Twelve` with the computer's AM/PM markers) and the computer's text for today's date and the next six days (at most 8 dates, 64 bytes each). The Device writes no date itself, so every language, genitive month names included, is the computer's; a Device on its own for more than a week shows the time without a date.
- Tray core: new platform interface `clock::ComputerClock` (`now`, `date_text`) with `FakeClock`; `Session::run` and `Connection::run` take it. The session sends the Clock first after the Handshake and looks at the computer's clock every second, sending it again when the offset, hour cycle or dates differ from what the Device has, or the wall time is more than 1 s from where the Device has moved it on (`CLOCK_TOLERANCE`). `CivilDate::from_day` turns a day into a calendar date for the platform's date functions.
- Device daemon: keeps the last Clock across Tray app connections and hands it, moved on, to every Device app connection.
- Device app: `DeviceInput::Back` (Escape in the Simulator) switches screens on the Device and sends nothing. `clock_face::ClockScreen` holds the computer's Clock and decides which screen shows (`face`, `next_change`); `screen.rs` runs one timer to the next change: the next minute while the Clock shows, otherwise the end of the 2 minutes. Now Playing is hidden with `visible` under the Clock, so the screen reader and the test search skip it.
- Windows: `windows_clock.rs` reads the offset from `GetDynamicTimeZoneInformation`, the hour cycle from the short time format (`LOCALE_SSHORTTIME`, `H` for 24 h) with `LOCALE_SAM`/`LOCALE_SPM`, and writes dates with `GetDateFormatEx` and the user's long date format without the year (and the text that joined it). Checked on this computer: UTC+1, 24 h, `dddd, d MMMM yyyy` gives "Tuesday, 24 November".
- Tests: protocol (`tests/clock.rs`, 9), Seam 1 (`tray-core/tests/clock.rs`, 11), Seam 3 (`device-app/tests/clock.rs`, 13), Windows format helpers (3), `CivilDate` (1). Changed: `tray-core/tests/artwork.rs` `the_tray_core_sends_artwork_only_when_the_device_asks_for_it` skips Clock messages as it skips heartbeats (the Clock is now the first message of a session). Workspace tests and clippy pass.

Checked by hand in the Simulator (screenshots): Escape switches from Now Playing to the Clock (large time, date below, on black); killing `fake-now-playing` keeps the Clock running with the "Not connected" hint over it; `fake-now-playing --utc-offset -300 --twelve-hour` shows "12:59 PM"; the real Tray app (`tray-app`, Simulator on localhost) shows the local time and the Windows date "Tuesday, 24 November".

Not verified by hand yet: the Clock coming by itself after 2 minutes idle in the Simulator (covered by Seam 3 only); a change of the Windows time zone, 12/24 h setting or language reaching the Simulator while the Tray app runs (whether Windows refreshes the user's locale settings in a running process is the open point); and the real Device's back button (12).

**2026-11-29, review follow-up.**

- Protocol: trait `Aged` (`NowPlaying`, `Clock`); the Device daemon's `Arrived<T>` replaces the copied `ArrivedClock`. `UtcOffset::local_day(utc)` lets `read_clock` build the Clock once.
- Tray core: a wall time before 1970 sends no Clock (logged), as one after the year 9999 already did. `DATE_DAYS` is checked against `MAX_DATES` at compile time. Tests spawn sessions through `support::spawn_session` / `spawn_session_with`.
- Device app: `ClockScreen` replaces `Choice` (no `known` parameters, one timer); `State` keeps Connected itself instead of reading it back from the window, and Connected no longer redraws play/pause.
- Windows: each fallback in `windows_clock.rs` (offset, AM/PM markers, short time format) logs why.
- New tests: `a_computer_clock_before_1970_is_not_sent` and `a_text_too_long_for_a_clock_reaches_the_device_app_cut_between_characters` (Seam 1), `the_local_day_is_known_without_a_clock` (protocol). Workspace tests, clippy and fmt pass.
