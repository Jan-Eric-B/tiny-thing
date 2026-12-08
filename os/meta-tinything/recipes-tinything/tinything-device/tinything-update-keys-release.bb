SUMMARY = "TinyThing release Device update key"
DESCRIPTION = "The public half of the release Device update key \
(keys/release/device-update.pub) as device-update.pub in the folder the Device \
daemon reads its trusted keys from (`--update-keys`). The release image trusts \
only this key; the dev image trusts it beside the dev key, so it also takes \
release-signed App and OS updates. The secret half never enters the repository \
(keys/README.md)."
HOMEPAGE = "https://github.com/Jan-Eric-B/tiny-thing"
LICENSE = "GPL-3.0-only"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/GPL-3.0-only;md5=c79ff39f19dfec6d293b95dea7b07891"

TINYTHING_RELEASE_KEY = "${TINYTHING_REPO_DIR}/keys/release/device-update.pub"

SRC_URI = "file://${TINYTHING_RELEASE_KEY}"

# A file:// URL with an absolute path unpacks to the same path below UNPACKDIR.
S = "${UNPACKDIR}${TINYTHING_REPO_DIR}/keys/release"

# Until the release key is committed (ticket 16), the recipe is skipped: the
# release image then fails with this reason, and the dev image leaves it out.
python __anonymous() {
    import os
    if not os.path.isfile(d.getVar('TINYTHING_RELEASE_KEY')):
        raise bb.parse.SkipRecipe(
            "no release Device update key %s: commit its public half first "
            "(keys/README.md, `cargo run -p app-package -- keygen <stem outside the repo>`)"
            % d.getVar('TINYTHING_RELEASE_KEY'))
}

inherit allarch

do_configure[noexec] = "1"
do_compile[noexec] = "1"

do_install() {
    install -d ${D}${datadir}/tinything/update-keys
    install -m 0644 ${S}/device-update.pub ${D}${datadir}/tinything/update-keys/device-update.pub
}

FILES:${PN} = "${datadir}/tinything/update-keys"
