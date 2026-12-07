# Device updates travel over a frozen update channel that survives a protocol mismatch

A Handshake between different protocol versions starts no session, and every change to a message bumps the protocol version. Device updates must not depend on both sides agreeing, or a Tray app one protocol version ahead could never bring an older Device up to date, and the only way out would be a Flash in recovery mode. So Device updates have a small protocol of their own, the update channel, carrying App and OS updates. Its encoding freezes with the first release: nothing is in the field before that, so until then version 1 may still change. In a session whose Handshake matched, the same parts travel inside the session's own messages (`TrayMessage::Update`, `DeviceStatus::update`).

## How a connection enters it

The Handshake starts with a frozen prefix: protocol version, update channel version, software version (postcard, so today `[12, 1, major, minor, patch]`). A later release may append fields after it, never change it. On a mismatch each side reads only the peer's prefix; a peer below protocol version 11, or at update channel version 0, has no update channel, and the Handshake fails with `HandshakeError::ProtocolMismatch`. Otherwise both sides enter the channel: `exchange` returns `Exchanged::UpdateChannel` with the peer's versions and the update channel version both speak (the lower of the two), and the same connection carries `TrayUpdateMessage`s and `DeviceUpdateMessage`s from then on. Each side decides from the same two Handshakes, so neither needs a reply to agree. The Device daemon always serves the channel; only the Tray app decides whether to send an update.

Session rules hold in the channel too: framing with a 4-byte big-endian length (frames stay below 70 KiB), a heartbeat every second both ways, a connection silent for 3 seconds is dead. The Device daemon sends its status at once and on every change, and every refusal anew, also when it is the same as the status before: a Tray app that sent a package must see that it was refused. A change of the Device status outside the update fields sends nothing in the channel, except while it shows a refusal (as in a session, where every change of the Device status is sent). A refusal does not replace the state of an App update under way (Trial): the status keeps showing it, and a Tray app waits for its outcome. A Begin starts a transfer (and abandons one under way), chunks of at most 64 KiB follow in order, End closes it; there is no reply per part, the outcome shows in the status, and a connection that ends abandons the transfer. The Device is not Connected while in the channel: no session started.

## Messages

- Tray app: `Heartbeat`, `Update(BeginApp(head) | BeginOs(head) | Chunk | End)`.
- Device daemon: `Heartbeat`, `Status { installed_app, app_update, os, slot, os_update }`. `installed_app` is the version and program hash of the Device app; `os` the booted TinyThing OS version and the payload hash of the package that wrote its Slot (none after a Flash); `slot` the booted Slot. `app_update` is Idle, Receiving, Trial, Refused or RolledBack; `os_update` is Idle, Receiving, Installed (waiting for its reboot), Trial (booted, not yet Confirmed), Confirmed, Refused or FellBack. Every state about a particular package names it by version and payload hash (`PackageIdentity`); a refusal names it once the head's signature is checked and names none before that (an unreadable or untrusted head, a part without a Begin). Refusal, rollback and fallback reasons are one-byte codes that read as `Unknown(code)` when a side does not know them. A Device daemon that cannot apply a kind of update refuses its Begin as `Unsupported` (OS updates until ticket 14).

Two Begins instead of one whose head names the kind: the kind picks the checker before anything in the head is read, so the OS package format stays ticket 14's decision and the Device daemon can refuse an OS update it does not support without parsing it. Each package format still names its kind inside its signed bytes (the App package's magic `TTAPP`), so a head sent under the wrong Begin fails its check.

The head travels as opaque bytes, at most 64 KiB, exactly as it was signed, so the package formats evolve on their own. The Device daemon splits a head into its parts, checks the signature over the exact bytes received, and only then reads the manifest. An OS update's head is ticket 14's: a signed SWUpdate head (its `sw-description` and signature) must fit in 64 KiB, or TinyThing wraps the package in a signed head of its own.

## What is frozen, and how it grows

- Never changed, reordered or removed: the Handshake prefix, the framing, every type in `protocol::update_channel` (variant order and fields included), and the encoding of what they contain (`SoftwareVersion` as three varints, a hash as 32 raw bytes). Golden bytes in `crates/protocol/tests/update_channel.rs` pin all of it.
- Grows only by appending an enum variant, together with a new update channel version and a protocol version bump. A side sends a newer variant only to a peer whose update channel version is at least the one that added it, and speaks every older version too.
- New reasons need only a new code, not a new update channel version.

## Not trying again, and two computers

An update that failed is not offered again: the Device daemon keeps the hashes of Device apps that were rolled back and OS packages that fell back, refuses them as `FailedBefore`, and the status names the failed package (version and payload hash), so a Tray app does not send it. The hash, not the version, decides: every dev build has the same version, and a failure of one build must not block another. This also stops a Tray app at another protocol version from rebooting the Device into a broken OS over and over.

A Device app "differs" when its hash differs, so the Device always runs the Device app of the Tray app it is connected to, downgrades included. Two computers with different Tray app releases that take turns with one Device update it back and forth on every connection; that is accepted, since there is one Device per computer.

## Consequences

The Device daemon lives in TinyThing OS, so an App update cannot end a protocol mismatch; an OS update can, since the Device then boots a Device daemon of the Tray app's protocol version. After a mismatch the channel can still bring a Device app whose local protocol the old Device daemon speaks. Postcard is part of the frozen format: a postcard release that changed its encoding would fail the golden tests.
