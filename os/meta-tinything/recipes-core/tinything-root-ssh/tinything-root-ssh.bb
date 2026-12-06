SUMMARY = "SSH key that may log in as root on the TinyThing OS dev image"
DESCRIPTION = "Installs files/authorized_keys as root's authorized_keys. The file \
is not in git: `just ssh-key` in os/ copies the Device key's public half there."
LICENSE = "MIT"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/MIT;md5=0835ade698e0bcf8506ecda2f7b4f302"

SRC_URI = "file://authorized_keys"

S = "${UNPACKDIR}"

do_install() {
    install -d -m 0700 ${D}${ROOT_HOME}/.ssh
    install -m 0600 ${S}/authorized_keys ${D}${ROOT_HOME}/.ssh/authorized_keys
}

FILES:${PN} = "${ROOT_HOME}/.ssh"
