# 14: OS update and Confirm

**What to build:** OS updates over the USB network. The Tray app delivers a signed SWUpdate package, but only while nothing is playing; the Device daemon writes it into the inactive Slot and reboots into it. The Device daemon Confirms the booted Slot once the Device app has run and drawn for about 30 seconds, regardless of whether the Tray app is reachable; an unconfirmed Slot is abandoned after three failed boots.

**Blocked by:** 13

**Status:** open

- [ ] yocto-superbird's boot-time "slot good" marking replaced by the Device daemon's Confirm
- [ ] Seam 2 tests (fake boot environment holding Slot counters): Confirm after a healthy run and not before; no Confirm when the Device app keeps crashing; unsigned package refused
- [ ] Seam 1 test: an OS update waits while something is playing and proceeds when playback stops
- [ ] Active Slot reported in the Device status and shown in the settings window
- [ ] Verified on the real Device: a good OS update switches Slot; a deliberately broken one falls back to the previous Slot

## Comments

- 2026-12-06 (ticket 20): "a watchdog restart within the 30 seconds counts as unhealthy" needs a signal the Device daemon can read: a watchdog kill leaves no Crash report (SIGABRT bypasses the panic hook); today it shows only as the Device app link ending early (a warn line with `lived_ms`) and in systemd's state (`NRestarts`, result `watchdog`).

## Plan (2026-12-07, planner Opus high, read-only; VM and Device read)

**Facts.** Mainline U-Boot 2026.07-rc2 (ThingLabsOSS/superbird-uboot) in eMMC boot0/boot1: no OS update touches it; USB mode (buttons 1+4) and fastboot stay reachable. GPT: env 8M (vfat, one non-redundant `uboot.env`, written by U-Boot every boot and by Linux via libubootenv `fw_setenv`), boot_a 64M, root_a 516M (squashfs), boot_b, root_b, bandaid 192M, data. `bootcmd=ab_boot` (C, board/amlogic/spotify-carthing): reads `slot_active` and `slot_<x>_tries` (default 3), decrements before booting, at 0 switches to the other Slot with fresh tries; no bootcount/altbootcmd; two bad Slots ping-pong forever (only a Flash helps). Damaged env: compiled-in default boots Slot A. Cmdline `superbird.slot=a`, no `panic=` (a kernel panic hangs). Today `superbird-slot-ok.timer` sets `slot_<x>_tries 3` 60 s after boot with no health check: must go. SWUpdate 2025.12 is in the image (root daemon, no key, RSA/CMS/GPG only). Full OS payload about 77 MB (kernel 22 MB, squashfs 54.5 MB). Protocol already has BeginOs (opaque head), OsUpdateState, FallbackReason (NeverConfirmed, AppUnhealthy; appendable), OsIdentity, Slot. Settings window has "TinyThing OS version" and "Active Slot" rows (Not reported).

**User decisions (2026-12-07):**
- Confirm = the Device app ran and drew 30 s (the App trial rule) AND the daemon bound its Tray port on the USB address. No Tray Handshake needed.
- "Nothing playing" = nothing plays at the moment the Tray decides; the reboot follows the install at once even if music started meanwhile.
- Own signed `.ttos` format instead of SWUpdate (ADR to record it; spec, glossary and ADR-0009 wording follow). SWUpdate leaves the image.
- The Tray sends automatically only a higher version, or the same version with a different hash only when named explicitly with `--os-package` (dev builds are all 0.1.0). Downgrades only by Flash.

**Planner decisions:** one Device update key for App and OS packages (same update-keys folder); U-Boot untouched; trial state in the U-Boot env (`tt_trial`, `tt_os_a`, `tt_os_b`: plain strings old and new daemons read; a Flash resets them), history (last outcome, failed hashes) in `/var/lib/tinything/os/state`; no staging copy: chunks stream straight into the inactive Slot's partitions, read back with O_DIRECT and hashed before the switch; NRestarts not needed (the trial rule counts any link end before the pass); Confirmed shown until the next Begin, persisted; an unhealthy trial gives up at once (switch back, tries 0, reboot: FellBack AppUnhealthy) instead of burning three boots; a kept Slot (Confirmed or Flashed) resets its tries at daemon start (replaces slot-ok); a separate `tinything-trial-guard.timer` (about 10 min) reboots a trial whose daemon never Confirms, plus `panic=10` on the cmdline; App and OS updates refuse each other as Busy; a LocalProtocol App refusal is retried after the OS changed; nothing new on the Device screen in v1.

**Package `.ttos`** (crate `os-package`, sharing key and verifier code with `app-package`): magic `TTOS\0\0\x01` (kind marker), u32 length, postcard `OsManifest { version, hardware: "superbird", boot {len, sha256}, root {len, sha256}, payload_len, payload_sha256 }`, signer key, signature over magic + manifest; payload = boot vfat trimmed after its last non-zero 4 KiB block + squashfs. `PackageIdentity.sha256` = payload_sha256. Signed by a packer CLI outside Yocto (`just os-package`).

**Write path:** BeginOs: head checks (signature, trusted key, hardware, fits the partitions, FailedBefore, Busy); clear the inactive Slot's identity in the env; stream to `/dev/disk/by-partlabel/{boot,root}_<inactive>` (inactive from the cmdline, cross-checked with the mounted root; unknown or disagreeing = refused); End: fsync, length/hash, O_DIRECT read-back hash; then one `fw_setenv -s` (`slot_active=X slot_X_tries=3 tt_trial=X tt_os_X=<version>:<sha256>`), status Installed, reboot (`Rebooter`, `systemctl reboot`). After boot a pure `after_boot` table: booted = tt_trial -> Trial; tt_trial names the other Slot with tries 0 -> FellBack NeverConfirmed (hash failed); env reset -> its own reason, not failed; else kept -> reset tries. Identity: os-release VERSION_ID + `tt_os_<slot>` hash (none after a Flash); slot from the cmdline.

**Tray:** `--os-package <path>`, else `tinything-os.ttos` next to the exe (how it ships is ticket 16's call); pure `decide_os(bundled, status, playback, explicit)`; progress Waiting/Sending %/Installing/Restarting/Checking/Done/Failed; tooltip "Updating TinyThing OS to X (N %)", "Restarting Device for TinyThing OS X", "Checking TinyThing OS X"; Settings fills OS version and Active Slot, plus "OS update to X failed (reason), kept Y" (reasons: "did not start three times", "the Device app did not run on it").

**Yocto:** packagegroup drops superbird-slot-ok, swupdate, swupdate-config, keeps libubootenv-bin; trial guard unit; extlinux bbappend `panic=10`; deploy boot.vfat (check it holds logo.bmp) and a version sidecar; daemon options (`--os-updates`, `--slot-devices`, `--cmdline`, `--os-state`, `--rebooter systemd`). The first image with ticket 14 must be Flashed.

**Parts:** P1 os-package crate (tests: valid, flipped byte, length, foreign key, App head under OS magic, oversize, golden head). P2 adapters (`FwEnv`, Slot writer with O_DIRECT read-back; test-support `FakeBoot` with env, partition files, cmdline and a line-by-line port of `do_ab_boot` for reboot(); VM Linux tests with libubootenv-tool). P3 pure core (state, after_boot table, trial rule made generic; exhaustive unit tests). P4 daemon runner after P1-P3 (BeginOs path, Busy across kinds, write/verify/switch/reboot, keep, Confirm incl. port bound, give-up, status, history, options; at start drop a `current` Device app whose local_protocol differs; Seam 2 against FakeBoot incl. a power-loss sweep and "active Slot never written"). P5 Tray core (decide_os, one UpdateRun for both kinds, playback gate, LocalProtocol retry; Seam 1). P6 Tray shell. P7 OS layer + image + Flash. P8 hand checks (baseline; good update; broken OS rolls back; OS that never boots; unplug mid-transfer; recovery by Flash if dark > 10 min).
