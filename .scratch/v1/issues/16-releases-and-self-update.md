# 16: Releases and self-update

**What to build:** Tagging a version produces a GitHub Release with a per-user Windows installer that bundles the matching Device app. The Tray app checks GitHub Releases on start and every 24 hours (unless turned off in settings), downloads in the background, and installs on my click or at the next start; afterwards the App update from ticket 13 brings the Device to the same version.

**Blocked by:** 09, 13

**Status:** open

- [ ] CI release workflow on a version tag: builds the Tray app, cross-compiles and signs the Device app package, bundles it, publishes the installer and updater metadata as a GitHub Release
- [ ] Installer is per-user, needs no admin rights, unsigned for Windows code signing; README explains the SmartScreen warning
- [ ] Update checks on start and every 24 h; "check updates" toggle and "check now" in the settings window
- [ ] Download in the background; install on click or at next start; never mid-use without consent
- [ ] Release notes taken from the CHANGELOG section of that version; Unreleased moved into the version section
- [ ] Verified end to end: install an older release, publish a newer one, the Tray app and then the Device update themselves

## Comments

- 2026-12-07 (from the ticket 13 review): tauri-plugin-autostart 2.7.0 / auto-launch 0.6.0 write the Run key as `{exe} {args}` with the program path unquoted (only our own arguments are quoted, since ticket 13). An install folder with a space (`C:\Program Files\...`) is then the classic unquoted-path problem: Windows may try `C:\Program` first. Check the Run key the installer leaves, and quote the program path (plugin option, a newer plugin, or write the Run key ourselves) before the first release.
