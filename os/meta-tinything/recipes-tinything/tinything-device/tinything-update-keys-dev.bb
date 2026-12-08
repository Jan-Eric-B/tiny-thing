SUMMARY = "TinyThing dev Device update key (dev image only)"
DESCRIPTION = "The public half of the dev Device update key (keys/dev/device-update.pub) \
in the folder the Device daemon reads its trusted keys from (`--update-keys`). \
The secret half is committed on purpose (ticket 13), so anyone can sign a Device \
app or a TinyThing OS that a device with this package accepts: only the dev image \
installs it. The release key comes from tinything-update-keys-release, which \
the release image installs alone and the dev image beside this one."
HOMEPAGE = "https://github.com/Jan-Eric-B/tiny-thing"
LICENSE = "GPL-3.0-only"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/GPL-3.0-only;md5=c79ff39f19dfec6d293b95dea7b07891"

SRC_URI = "file://${TINYTHING_REPO_DIR}/keys/dev/device-update.pub"

# A file:// URL with an absolute path unpacks to the same path below UNPACKDIR.
S = "${UNPACKDIR}${TINYTHING_REPO_DIR}/keys/dev"

inherit allarch

do_configure[noexec] = "1"
do_compile[noexec] = "1"

do_install() {
    # The Device daemon trusts every *.pub in the folder; the name says which
    # key this is, and keeps it apart from the release key's device-update.pub.
    install -d ${D}${datadir}/tinything/update-keys
    install -m 0644 ${S}/device-update.pub ${D}${datadir}/tinything/update-keys/dev-device-update.pub
}

FILES:${PN} = "${datadir}/tinything/update-keys"
