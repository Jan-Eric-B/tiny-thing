SUMMARY = "TinyThing Device daemon and Device app"
DESCRIPTION = "The two TinyThing programs on the Device (ADR-0004), with their \
systemd units. The Device daemon goes into the OS (/usr/bin); the Device app's \
built-in copy goes to /usr/lib/tinything; /opt/tinything is the app partition \
(bandaid) bound by opt-overlay@tinything, where App updates are installed and \
which tinything-app-launcher prefers to the built-in copy. \
The binaries are prebuilt static aarch64-unknown-linux-musl programs (Yocto's \
Rust is too old for Slint): `just device-binaries` in os/ puts them in \
files/bin/ (not in git), see os/README.md."
HOMEPAGE = "https://github.com/Jan-Eric-B/tiny-thing"
LICENSE = "GPL-3.0-only"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/GPL-3.0-only;md5=c79ff39f19dfec6d293b95dea7b07891"

SRC_URI = " \
    file://bin/device-daemon \
    file://bin/device-app \
    file://tinything-daemon.service \
    file://tinything-app.service \
    file://tinything-app-launcher \
    file://opt-overlay-tinything.conf \
"

S = "${UNPACKDIR}"

inherit systemd

# Without the binaries the recipe is skipped, and the image then fails with
# this reason instead of a bare fetch error.
python __anonymous() {
    import os
    here = os.path.dirname(d.getVar('FILE'))
    missing = [n for n in ('device-daemon', 'device-app')
               if not os.path.isfile(os.path.join(here, 'files', 'bin', n))]
    if missing:
        raise bb.parse.SkipRecipe(
            "no %s in %s/files/bin: run 'just device-binaries' in os/ first"
            % (" and ".join(missing), here))
}

PACKAGES = "${PN}-daemon ${PN}-app"

# Where the Device app's built-in copy lives in the read-only root, and the
# bind target opt-overlay@tinything mounts the app partition's copy on.
TINYTHING_APP_FLOOR = "${nonarch_libdir}/tinything"
TINYTHING_APP_DIR = "/opt/tinything"

do_configure[noexec] = "1"
do_compile[noexec] = "1"

do_install() {
    # Both must be 64-bit little-endian aarch64 ELF (e_machine 183 = 0xb7).
    for bin in device-daemon device-app; do
        head=$(od -An -tx1 -N20 ${S}/bin/$bin | tr -d ' \n')
        case "$head" in
            7f454c4602010*b700) ;;
            *) bbfatal "files/bin/$bin is not an aarch64 ELF binary (header $head); run 'just device-binaries' in os/" ;;
        esac
    done

    install -d ${D}${bindir}
    install -m 0755 ${S}/bin/device-daemon ${D}${bindir}/device-daemon

    # An empty mount point: opt-overlay binds the app partition here, and the
    # Device daemon creates everything inside it (versions/, current, ...).
    install -d ${D}${TINYTHING_APP_DIR}
    install -d ${D}${TINYTHING_APP_FLOOR}
    install -m 0755 ${S}/bin/device-app ${D}${TINYTHING_APP_FLOOR}/device-app

    install -d ${D}${systemd_system_unitdir}
    install -m 0644 ${S}/tinything-daemon.service ${D}${systemd_system_unitdir}/
    install -m 0644 ${S}/tinything-app.service ${D}${systemd_system_unitdir}/

    install -d ${D}${libexecdir}
    install -m 0755 ${S}/tinything-app-launcher ${D}${libexecdir}/tinything-app-launcher

    install -d ${D}${systemd_system_unitdir}/opt-overlay@tinything.service.d
    install -m 0644 ${S}/opt-overlay-tinything.conf \
        ${D}${systemd_system_unitdir}/opt-overlay@tinything.service.d/10-tinything.conf
}

SYSTEMD_PACKAGES = "${PN}-daemon ${PN}-app"
SYSTEMD_SERVICE:${PN}-daemon = "tinything-daemon.service"
SYSTEMD_SERVICE:${PN}-app = "tinything-app.service"
SYSTEMD_AUTO_ENABLE = "enable"

FILES:${PN}-daemon = " \
    ${bindir}/device-daemon \
    ${systemd_system_unitdir}/tinything-daemon.service \
"
FILES:${PN}-app = " \
    ${TINYTHING_APP_DIR} \
    ${TINYTHING_APP_FLOOR}/device-app \
    ${systemd_system_unitdir}/tinything-app.service \
    ${libexecdir}/tinything-app-launcher \
    ${systemd_system_unitdir}/opt-overlay@tinything.service.d/10-tinything.conf \
"

# The Device daemon applies App updates under /opt/tinything (opt-overlay).
# For OS updates it reads and writes the boot environment with fw_printenv and
# fw_setenv (libubootenv-bin, with /etc/fw_env.config from
# superbird-base-files), and the trial guard reboots a Device whose OS trial it
# did not Confirm in time. The Device app needs the fonts to start at all.
RDEPENDS:${PN}-daemon = "opt-overlay libubootenv-bin superbird-base-files tinything-trial-guard"
RDEPENDS:${PN}-app = "opt-overlay ${PN}-daemon tinything-fonts"

# Static, already stripped release builds from outside Yocto: leave them as built.
INHIBIT_PACKAGE_STRIP = "1"
INHIBIT_PACKAGE_DEBUG_SPLIT = "1"
INHIBIT_SYSROOT_STRIP = "1"
INSANE_SKIP:${PN}-daemon = "already-stripped ldflags"
INSANE_SKIP:${PN}-app = "already-stripped ldflags"
