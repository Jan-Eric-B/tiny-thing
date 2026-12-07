SUMMARY = "TinyThing OS trial guard"
DESCRIPTION = "A timer about 10 minutes after boot and a oneshot service that \
reboots a Device whose OS trial (tt_trial in the boot environment) names the \
booted Slot, meaning the Device daemon did not Confirm it in time (ticket 14). \
U-Boot then falls back to the other Slot after three unconfirmed boots."
HOMEPAGE = "https://github.com/Jan-Eric-B/tiny-thing"
LICENSE = "GPL-3.0-only"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/GPL-3.0-only;md5=c79ff39f19dfec6d293b95dea7b07891"

SRC_URI = " \
    file://tinything-trial-guard \
    file://tinything-trial-guard.service \
    file://tinything-trial-guard.timer \
"

S = "${UNPACKDIR}"

inherit allarch systemd

do_configure[noexec] = "1"
do_compile[noexec] = "1"

do_install() {
    install -d ${D}${libexecdir}
    install -m 0755 ${S}/tinything-trial-guard ${D}${libexecdir}/tinything-trial-guard
    install -d ${D}${systemd_system_unitdir}
    install -m 0644 ${S}/tinything-trial-guard.service ${D}${systemd_system_unitdir}/
    install -m 0644 ${S}/tinything-trial-guard.timer ${D}${systemd_system_unitdir}/
}

# Only the timer is enabled; it starts the service.
SYSTEMD_SERVICE:${PN} = "tinything-trial-guard.timer"
SYSTEMD_AUTO_ENABLE = "enable"

FILES:${PN} = " \
    ${libexecdir}/tinything-trial-guard \
    ${systemd_system_unitdir}/tinything-trial-guard.service \
    ${systemd_system_unitdir}/tinything-trial-guard.timer \
"

# fw_printenv reads the boot environment (/etc/fw_env.config comes from
# superbird-base-files).
RDEPENDS:${PN} = "libubootenv-bin superbird-base-files"
