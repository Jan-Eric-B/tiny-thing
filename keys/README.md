# Device update keys

App and OS update packages are signed with Ed25519, one Device update key for both kinds (see `crates/package-signing`, ADR-0011). A Device takes a package only when its signer is one of the public keys in its key folder (`/usr/share/tinything/update-keys/*.pub` in TinyThing OS); with no key there, it refuses every App and OS update.

- `dev/device-update.key` and `dev/device-update.pub`: the dev key pair. Its secret half is committed on purpose, so anyone can build a dev package; only dev images trust its public half.
- `release/device-update.pub`: the release key's public half, committed once it is made (ticket 16). The release image trusts only this key (installed as `device-update.pub`), the dev image trusts it beside the dev key, and the release image build stops while the file is missing (`os/README.md`, section 9).
- `release/tray-updater.pub`: the public half of the Tray updater release key (a minisign key from `tauri signer generate`, not a Device update key), committed once it is made (ticket 16). `release-tool check-updater-key` checks that `crates/tray-app/tauri.release.conf.json` builds exactly this key into the Tray app.

Only the secret halves of the release keys stay out of this repository: they are kept outside it and as secrets of the GitHub Environment `release` (ticket 16). Their public halves, `release/*.pub`, are committed, like both halves of the dev key.

Both halves are text files with one line: the key's 32 bytes as 64 lowercase hex digits (the secret half is the Ed25519 seed). Make a new pair with `cargo run -p app-package -- keygen <stem>` (or `-p os-package`, the same command), which writes `<stem>.key` and `<stem>.pub` and never replaces existing files.

On Unix, `keygen` makes the `.key` file readable by its owner only (0600). On Windows the file inherits the folder's ACL: a release key made there needs its ACL narrowed by hand, for example `icacls release.key /inheritance:r /grant:r "%USERNAME%:R"`.
