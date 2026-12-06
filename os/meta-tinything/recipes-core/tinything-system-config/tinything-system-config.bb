SUMMARY = "TinyThing OS system settings"
DESCRIPTION = "systemd feeds the hardware watchdog (ticket 20); the system \
journal is kept in RAM only, and an old persistent one is removed at boot \
(ticket 21)."
LICENSE = "MIT"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/MIT;md5=0835ade698e0bcf8506ecda2f7b4f302"

SRC_URI = " \
    file://journald-tinything.conf \
    file://system-tinything-watchdog.conf \
    file://tinything-journal.tmpfiles \
"

S = "${UNPACKDIR}"

inherit allarch

do_configure[noexec] = "1"
do_compile[noexec] = "1"

do_install() {
    install -D -m 0644 ${S}/journald-tinything.conf \
        ${D}${systemd_unitdir}/journald.conf.d/50-tinything.conf
    install -D -m 0644 ${S}/system-tinything-watchdog.conf \
        ${D}${systemd_unitdir}/system.conf.d/50-tinything-watchdog.conf
    install -D -m 0644 ${S}/tinything-journal.tmpfiles \
        ${D}${nonarch_libdir}/tmpfiles.d/00-tinything-journal.conf
}

FILES:${PN} = " \
    ${systemd_unitdir}/journald.conf.d/50-tinything.conf \
    ${systemd_unitdir}/system.conf.d/50-tinything-watchdog.conf \
    ${nonarch_libdir}/tmpfiles.d/00-tinything-journal.conf \
"

RDEPENDS:${PN} = "systemd"
