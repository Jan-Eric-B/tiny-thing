SUMMARY = "TinyThing dev Device update key (dev image only)"
DESCRIPTION = "The public half of the dev Device update key (keys/dev/device-update.pub) \
in the folder the Device daemon reads its trusted keys from (`--update-keys`). \
The secret half is committed on purpose (ticket 13), so anyone can sign a Device \
app or a TinyThing OS that a device with this package accepts: only the dev image installs it. \
Ticket 15's release image must not install this package and installs its own \
release key package (the release key's secret half is kept outside the \
repository) in the same folder."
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
    # TODO (ticket 16 D1): the release public key does not exist yet, so the
    # dev image trusts only the dev key. Once there is one release key pair,
    # install its public half here too (for example as
    # release-device-update.pub; the Device daemon trusts every *.pub in the
    # folder) so that a dev image can also take a release-signed OS or App
    # update, and ticket 15's release image installs only that file.
    #
    # The Device daemon trusts every *.pub in the folder; the name says which
    # key this is.
    install -d ${D}${datadir}/tinything/update-keys
    install -m 0644 ${S}/device-update.pub ${D}${datadir}/tinything/update-keys/dev-device-update.pub
}

FILES:${PN} = "${datadir}/tinything/update-keys"
