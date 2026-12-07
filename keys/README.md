# Device update keys

App and OS update packages are signed with Ed25519, one Device update key for both kinds (see `crates/package-signing`, ADR-0011). A Device takes a package only when its signer is one of the public keys in its key folder (`/usr/share/tinything/update-keys/*.pub` in TinyThing OS); with no key there, it refuses every App and OS update.

- `dev/device-update.key` and `dev/device-update.pub`: the dev key pair. Its secret half is committed on purpose, so anyone can build a dev package; only dev images trust its public half.
- Release keys never live in this repository. The release image trusts only the release public key; the release secret key is kept outside the repo (as a CI secret, ticket 16).

Both halves are text files with one line: the key's 32 bytes as 64 lowercase hex digits (the secret half is the Ed25519 seed). Make a new pair with `cargo run -p app-package -- keygen <stem>` (or `-p os-package`, the same command), which writes `<stem>.key` and `<stem>.pub` and never replaces existing files.

On Unix, `keygen` makes the `.key` file readable by its owner only (0600). On Windows the file inherits the folder's ACL: a release key made there needs its ACL narrowed by hand, for example `icacls release.key /inheritance:r /grant:r "%USERNAME%:R"`.
