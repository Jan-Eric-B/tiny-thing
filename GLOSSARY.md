# TinyThing

TinyThing turns a Spotify Car Thing into a small desk display and controller for whatever is playing on one computer. It consists of a tray app on the computer and its own system image and software on the Car Thing.

## Language

### Parts

**Device**:
The one Car Thing paired with a computer. There is exactly one Device per computer.
_Avoid_: Client, CarThing (in prose), Superbird, thing

**Tray app**:
The TinyThing program on the computer. It lives in the notification area and has no window of its own except settings.
_Avoid_: Server, host app, desktop app, DeskThing

**Device daemon**:
The always-running TinyThing background program on the Device. It owns the connection to the Tray app, Device updates, Confirm and the hardware Backlight (it applies what the Device app decides and turns the screen on again when the Device app's link ends, ADR-0006), and keeps the Device reachable when the Device app fails.
_Avoid_: Agent, service, server

**Device app**:
The native TinyThing program that draws the Device's screen. It gets its data from the Device daemon.
_Avoid_: Client, webapp, UI

**Simulator**:
The Device app running as an ordinary window on the computer, standing in for a real Device.
_Avoid_: Emulator, preview

### Connection

**No link**:
The computer sees no USB network connection to the Device.
_Avoid_: Disconnected, offline

**Link**:
The USB network connection to the Device is up, but no TinyThing session is running over it, or the connection carries only the update channel (the Device speaks another protocol version).
_Avoid_: Connecting, half-connected

**Connected**:
The Tray app and the Device daemon have completed the handshake and are exchanging heartbeats.
_Avoid_: Online, paired

**Handshake**:
The first exchange of a connection, in which both sides state their protocol version, update channel version and software version. Matching protocol versions start a session; after a mismatch both sides go on with the update channel only. The Device app's version and hash follow right after it in the Device status, and a Device app that differs from the one bundled in the Tray app triggers an App update.

**Update channel**:
The small part of the protocol that carries Device updates and the Device's update status, frozen from the first release on. It still works between a Tray app and a Device daemon of different protocol versions, so a Device can always be updated.
_Avoid_: Update mode, fallback protocol

### Getting software onto the Device

**Flash**:
Writing a complete system image to the Device while it is in Recovery mode. Needed only for the first setup or to recover a broken Device.
_Avoid_: Install, burn

**Recovery mode**:
The state in which a Car Thing takes a Flash over USB. It enters it when buttons 1 and 4 are held while the cable is plugged in; the screen stays dark, and the Car Thing reconnects several times during a Flash.
_Avoid_: USB mode, burn mode, maskrom

**Tray app update**:
The Tray app replacing itself with a newer release from GitHub Releases (Tauri updater, signed with the Tray updater key). It is not a Device update: it changes nothing on the Device by itself, though a new Tray app may carry a newer Device app.
_Avoid_: Self update, TinyThing update (in code), auto update

**Device update**:
Replacing software on a running Device over its USB network connection, without recovery mode. Either an App update or an OS update.
_Avoid_: Push, deploy, flash

**App update**:
A Device update that replaces only the Device app.

**App update package**:
One file holding a Device app build and an Ed25519 signature over its manifest (version, target, local protocol version, payload length and SHA-256). A Device takes it only when the signing key is one it trusts.
_Avoid_: Bundle, image (for this file), update file

**Device update key**:
The Ed25519 key pair that signs App update packages and OS update packages alike (one key for both kinds, ADR-0011). The dev key is in the repo (`keys/dev/device-update.*`) and only dev images trust it; release images must not trust it. The release key is kept outside the repo.
_Avoid_: App update key, Release key (for the dev key), certificate

**OS update package**:
One file (`.ttos`) holding a TinyThing OS build (the boot and root images of one Slot) and an Ed25519 signature over its manifest (version, hardware, each image's length and SHA-256), laid out like the App update package and signed with the same Device update key (ADR-0011). The OS it carries is known by the hash of its two image hashes. A release carries the one for the OS version its Tray app ships with, which the Tray app downloads when the Device needs it (ADR-0012).
_Avoid_: SWUpdate package, image (for this file)

**Trial**:
The first minute after an App update, in which the new Device app must connect to the Device daemon, report the version its package states, report that its event loop has run its first round (`Drawn`, sent with `READY=1`; it does not prove that a frame reached the display) and then stay connected for 30 seconds; otherwise it is rolled back.

**Built-in Device app**:
The copy of the Device app inside TinyThing OS (`/usr/lib/tinything/device-app`); it runs while no App update is installed and is the last step of a rollback.

**OS update**:
A Device update that writes a new TinyThing OS into the inactive Slot and switches to it on the next boot. The Tray app sends one only while nothing has played for a second, and only a newer TinyThing OS than the Device runs (or the same version with another hash when named with `--os-package`), never one that fell back there before; when an App update is due too, the OS update goes first. From a release, it goes only to a Device on a Release image (ADR-0012).

**TinyThing OS**:
The system image TinyThing ships for the Device, built on the community hardware support for the Car Thing.
_Avoid_: Firmware (for the whole image), ROM

**OS version**:
The version of TinyThing OS, its own number apart from the release version of the Tray app and the Device app; it goes up only when the OS changed (ADR-0012).
_Avoid_: Distro version, image version

**Release**:
A published GitHub Release `vX.Y.Z`: the Tray app installer with its Device app, its updater signature and manifest, and the TinyThing OS of its OS version as a Flash zip and an OS update package (new in this release or the same as an earlier one's). Each release is one tested set.
_Avoid_: Version (for the release itself)

**Dev image**:
A TinyThing OS build with ways in for the developer: SSH by key, and adbd switched on per Device by a file on the data partition (off by default). It trusts the dev and the release Device update key.
_Avoid_: Debug image

**Release image**:
A TinyThing OS build without any way in (no SSH, no adbd) that trusts only the release Device update key. Its build stops while the release key is missing and checks the finished root file system.
_Avoid_: Production image

**Slot**:
One of the two places on the Device that each hold a complete TinyThing OS. The Device boots one and keeps the other as fallback.
_Avoid_: Partition (for the whole slot), A/B side

**Boot environment**:
U-Boot's variables in `uboot.env` on the Device's env partition. They decide which Slot boots and how many boots it has left, and hold the Device daemon's trial marker for an OS update. A Flash resets them. A power loss while they are written can reset them to U-Boot's defaults (Slot A, no trial); the Device daemon saves its own record of the update first, so the step under way is finished or taken back at the next start.
_Avoid_: U-Boot env (in prose), bootloader settings

**Confirm**:
Marking a freshly booted Slot as good once the Device app has run healthily for a while. An unconfirmed Slot is abandoned after three failed boots and the other Slot is used again.
_Avoid_: Mark good, commit

**Diagnostics**:
One zip archive holding the recent logs of the Tray app and the Device, saved on request ("Save diagnostics" in the Settings window) at a place the user chooses, for troubleshooting. It always holds the Tray app's logs; when the Device cannot be asked (No link, or it does not answer within 5 seconds) the Device part is missing, and a README in the archive says so and why.
_Avoid_: Logs (for the archive), bug report, log bundle

**Device log**:
The log lines of the Device daemon and the Device app, kept in RAM only (at most 8 MiB; when full the oldest lines go) and gone after a reboot. The Device app sends its lines to the Device daemon, which tags them `app`. The Tray app's own logs are files instead: at most 5 files of 2 MB.
_Avoid_: Syslog, console output

**Crash report**:
A small file a Device program writes when it panics, kept on the Device across reboots (at most five). It is the only part of the Device's logging that survives a reboot, and Diagnostics carries it.
_Avoid_: Core dump, stack trace file

**Watchdog**:
systemd's check that the Device keeps running. The Device daemon and the Device app each tell systemd every 5 seconds, from the loop that does their work, that they are alive (`WATCHDOG=1`); one that stays silent for 10 seconds is stopped and started again. For the Device app this covers its UI thread only (the Slint event loop), not its local socket and input threads. systemd in turn feeds the hardware watchdog, which resets the Device when the whole system hangs. Not the heartbeats between the Tray app and the Device daemon, which tell whether the connection is alive.
_Avoid_: Heartbeat (for this check), keep-alive

### Screens

**Clock**:
The Device screen that shows the computer's time and date, large. It shows at once when nothing plays (no Media session, or one without a title), when a song has been paused or stopped for two minutes, or when the back button chooses it, and only once the Device has been Connected since it started.
_Avoid_: Idle screen, screensaver, standby

### Screen and settings

**Settings window**:
The one window of the Tray app, opened from the tray icon's menu and destroyed when closed. It shows the connection state and what the Device reports about itself, and holds the autostart switch and the Device's settings.
_Avoid_: Preferences, options, config

**Brightness**:
The setting for how bright the Device's screen is when it is on: 10 to 100 % in steps of 5, 100 % by default. The Backlight is the value in force right now; Brightness is what the user chose.
_Avoid_: Screen brightness, luminosity

**Device info**:
What the Device reports about itself in the Settings window: the Device daemon's and Device app's versions and the active Slot, and, after a rolled-back App update, one line "App update to X failed (reason), kept Y", the reason being why the trial was rolled back or why the Device refused the package. Shown as "Not reported" until the Device can say.
_Avoid_: Device status page, about

**Backlight**:
How bright the Device's screen is right now: on at some brightness, or fully off. The Device app decides it from the settings and what happens on the Device; the Device daemon applies it to the hardware.
_Avoid_: Screen brightness (for the decided value), display power

**Dim when idle**:
The setting that lowers the Backlight after nothing has played and nothing has been touched on the Device for a delay. Input, a song playing or a new Connected restores it. Off by default.
_Avoid_: Night dimming, sleep, screensaver

**Screen off**:
The setting that turns the Backlight fully off once the Device has not been Connected for a delay (No link counts as not Connected). Input or a new Connected turns it on again; the first input while it is off only wakes the screen. Off by default.
_Avoid_: Sleep, standby, display off

**Off by hand**:
The screen turned off with button 4, as opposed to by the Screen off setting. It stays off until input wakes it (the first input only wakes the screen); a song change, a new Connected, new settings or any delay do not turn it on.
_Avoid_: Manual screen off, screen lock

### Media

**Media session**:
What the operating system reports as currently playing in some app (title, artist, Artwork, playback state), together with its transport controls.
_Avoid_: Song, track (for the whole session), player

**Now Playing**:
The Media session the operating system marks as current. TinyThing shows and controls only this one and plays no audio itself.
_Avoid_: Local audio, current song

**Artwork**:
The image the Media session supplies for what is playing. It can have any aspect ratio (square covers, 16:9 video thumbnails).
_Avoid_: Album cover, thumbnail

**Backdrop**:
A blurred, darkened version of the Artwork that fills the screen area the Artwork itself does not cover. Its brightness is capped so white text on it is always readable.
_Avoid_: Background, glow

**Accent**:
A color taken from the Artwork and adjusted until it stands out clearly on the Backdrop, used for the progress bar and icons.
_Avoid_: Theme color, glow color

**Bar**:
A band of one color along two opposite edges of the Artwork, baked into the image by the player: the black sides of a portrait video in a 16:9 video thumbnail, or the black bands of a letterboxed film. Not a thin frame, and never part of a square cover.
_Avoid_: Border, letterbox (for the band itself), padding

**Trim**:
Cutting the Bars off the Artwork before it is scaled, so the Device shows the picture itself and the Backdrop and Accent come from it. Only clear Bars are trimmed; otherwise the Artwork is used as it is.
_Avoid_: Crop, strip

**Volume**:
The computer's master output volume. It is not the volume of an individual app.
_Avoid_: App volume, session volume
