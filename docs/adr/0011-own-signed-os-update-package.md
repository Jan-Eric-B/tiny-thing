# OS updates use TinyThing's own signed package, not SWUpdate

An OS update travels as an OS update package (`.ttos`, crate `os-package`), laid out like the App update package: a magic that names the kind and the layout version (`TTOS\0\0\x01`), a postcard manifest (version, hardware, the boot and root images with their lengths and SHA-256), the Ed25519 key that signed it and the signature over the magic and the manifest, then the payload: the boot partition's FAT image (trimmed after its last non-zero 4 KiB block) and the root partition's squashfs. The boot partition of an updated Slot holds the boot image and then zeros to its end: the Device daemon writes the image, zero-fills the rest of the partition, and its read-back checks that rest is zero as well as each image's hash, because trimmed zeros can be the end of a file (a black `logo.bmp`, say) and the old OS's bytes must not take their place. Both kinds share their signed head, package file and key handling through `package-signing`, and one Device update key signs both (the same `update-keys` folder on the Device). The Device daemon checks the head before any payload byte arrives, streams the payload straight into the inactive Slot's partitions, reads them back and hashes them, and only then switches Slots by writing the U-Boot environment with `fw_setenv`. SWUpdate leaves the image.

SWUpdate came with meta-superbird and would have done the writing, but it fits TinyThing badly:

- Its signatures are RSA, CMS or GPG. The Device already trusts Ed25519 keys for App updates; a second kind of key, a second verifier and a second key folder would be more to keep secret and more to get wrong, for no gain.
- Its head (`sw-description` and its signature) is not bounded by anything TinyThing controls, and the update channel takes a head of at most 64 KiB (ADR-0009). A wrapper of our own around it would be the same work as the package itself.
- It runs as its own root daemon with its own state and its own idea of a trial, beside the Device daemon's. The Trial, the Confirm and the fallback are the Device daemon's (ticket 14); two programs deciding about the same Slots would have to be kept in step.
- The writing it does for us is small: two partitions, a read-back and one environment write.

## Considered options

- **SWUpdate with its own signature**: rejected, see above.
- **SWUpdate inside a head of TinyThing's**: rejected. The head would need its own signature anyway, SWUpdate's daemon would still run as root beside the Device daemon, and its trial would still have to be switched off.
- **A separate key for OS updates**: rejected for v1. Both kinds of package give the same power over the Device (an App update could already run anything the Device app's user can), so a second key would add a secret without narrowing anything.

## Consequences

- The OS is known by one hash, the SHA-256 of the boot image's SHA-256 followed by the root image's (`OsManifest::identity_sha256`): the Device reports it (`PackageIdentity.sha256`), compares it for FailedBefore and records it in `tt_os_<slot>`. The manifest carries no length or hash of the whole payload: its length is the sum of the two, and a third hash over some 77 MB would only catch a manifest that contradicts itself under a valid signature.
- The trimmed boot image is a format rule, not only a packer's choice: a Device that wrote the image without zero-filling the rest of the boot partition could boot files that end in another OS's bytes.
- The magic names the kind: an App update package's head under an OS Begin, or the reverse, fails on its first bytes, before its signature is read.
- The layout has one version number, the last byte of the magic, signed with the manifest. A change to the layout is a new magic; the update channel carries the head as opaque bytes, so it does not change with it (ADR-0009).
- The package is made by a packer outside the OS build (`just os-package`), from the boot and root images the OS build produces, so the OS build needs no key.
- The Device daemon writes the inactive Slot itself; the active Slot's partitions are never opened for writing, and a Slot that cannot be told for certain (the kernel command line and the mounted root disagree) refuses OS updates.
- U-Boot stays as it is; the trial state lives in the U-Boot environment (`tt_trial`, `tt_os_a`, `tt_os_b`) so old and new Device daemons read it alike, and a Flash resets it.
