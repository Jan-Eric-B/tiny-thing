# The OS update package of a release is downloaded from that release, not bundled

Status: Proposed

CI cannot build TinyThing OS (ADR-0005), so the installer CI makes cannot carry an OS update package, and a released Tray app would never send an OS update. So every release carries its TinyThing OS twice, both built on the build VM from the same release image and uploaded before the release is published: the Flash zip (`tinything-os-X.Y.Z-flashthing.zip`) for a Flash, and the OS update package (`tinything-os-X.Y.Z.ttos`, signed with the Device update release key) for an OS update. A Tray app fetches the package of its own release, by a fixed address (`releases/download/vX.Y.Z/tinything-os-X.Y.Z.ttos`, X.Y.Z its own version), only when a Device reports an older TinyThing OS, keeps it in its local data folder and sends it as before. It checks the downloaded file before it offers it (whole, signed with the release key, the version its own), although the Device checks the signature anyway.

## Considered options

- **The installer bundles the package**, with CI taking a `.ttos` built on the VM as an input: rejected. The installer and every Tray app update would grow from about 5 MB to about 80 MB, though most users' Devices already run the OS (a first Flash installs the release's own), and the release workflow would have to wait for a hand upload before it can build anything.
- **A field in `latest.json`** naming the package: rejected. `latest.json` describes the latest release, not the Tray app's own (a Tray app must send the OS of its own release: its Device app and protocol version belong to it); tauri-action writes it, so the field would need a rewrite after the build; and only the installer is signed in it, not the file as a whole.
- **Asking the GitHub API for the release's assets**: rejected. Unauthenticated calls are limited to 60 an hour per address, and a fixed address needs no listing.
- **Downloading ahead of time** (at start, or right after a Tray app update): rejected. It costs every user about 75 MB per release, also those whose Device already runs the OS; a download when a Device asks for it adds some minutes once, and an OS update waits for quiet anyway.
- **Trusting the Device's check alone**: rejected. The Device's signature check is what protects it, but a wrong file (a cut-short download, a dev-signed package uploaded by mistake, the package of another version) would cost a transfer of about 75 MB, a refusal and an unclear message; the Tray app's own check costs one read of a file it reads anyway.

## Consequences

- The asset name and its place are frozen once a Tray app that fetches it is released: every later release must carry `tinything-os-X.Y.Z.ttos` under its own tag, and no release's asset may be deleted while its Tray app is in use. The Publish workflow refuses a draft without it, or whose package is not signed with the committed release key for the tag's version.
- One version for everything (`release-tool cut` sets the workspace version and `DISTRO_VERSION`) makes every release an OS update: each release's OS carries the new version, so every Device whose OS is older gets an OS update (about 75 MB, one reboot while nothing plays), also when nothing in the OS changed. Contrary to ADR-0005's "most releases do not need a new TinyThing OS"; accepted for v1, since releases are rare and an OS update falls back by itself. Separating the OS version from the release version would undo it, at the cost of the Flash zip and package names no longer telling the OS version.
- The release Device update key signs a file on the build VM (read from standard input, never written to disk there), not only in CI. The VM is in the trust base already: it builds the release image the release key's signature vouches for.
- A Device that is offline from GitHub's point of view (the computer has no internet) does not get the OS of a newer Tray app until it is online; everything else works, and the App update still goes ahead.
- A dev Device (its image trusts the dev and the release key) connected to an installed release Tray app gets the release OS once its own is older, and with it loses SSH, as any release image.
- Releases published before this decision carry no package; their Tray apps never fetch one, so nothing breaks.
