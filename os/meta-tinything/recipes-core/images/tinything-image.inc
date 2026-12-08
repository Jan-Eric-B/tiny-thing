# What every TinyThing OS image has: the dev image and the release image
# include this and add only their ways in and their Device update keys.

LICENSE = "MIT"

inherit core-image
inherit superbird-headroom-check
inherit superbird-image
inherit mainline-flashthing

# No empty-root-password: core-image then locks root's password, so no
# console or network login takes a password.
IMAGE_FEATURES += "post-install-logging"

IMAGE_INSTALL = " \
    packagegroup-core-boot \
    packagegroup-tinything-runtime \
    tinything-system-config \
    tinything-device-daemon \
    tinything-device-app \
"

BAD_RECOMMENDATIONS += "kernel-modules udev-hwdb wpa-supplicant wireless-regdb wireless-regdb-static weston-init"

# No login prompt on the display's virtual terminals: the Car Thing's buttons
# also reach the console keyboard and would type into it. getty@ (tty1) and
# autovt@ (any VT logind would spawn) are masked; the serial console
# (serial-getty@ttyAML0) stays for debugging.
tinything_no_vt_getty() {
    rm -f ${IMAGE_ROOTFS}${sysconfdir}/systemd/system/getty.target.wants/getty@tty*.service
    for unit in getty@.service autovt@.service; do
        ln -sf /dev/null ${IMAGE_ROOTFS}${sysconfdir}/systemd/system/$unit
    done
    [ -L ${IMAGE_ROOTFS}${sysconfdir}/systemd/system/getty.target.wants/serial-getty@ttyAML0.service ] \
        || bbwarn "serial-getty@ttyAML0 is not enabled: the image has no serial console login"
}

ROOTFS_POSTPROCESS_COMMAND:append = " tinything_no_vt_getty; "

# Which kind of image this is, in os-release: VARIANT_ID (release or dev),
# which the Device daemon reports, and VARIANT for people. A release Tray app
# updates only the OS of a release image (ADR-0012). The os-release package is
# the same for both images, so each image recipe sets TINYTHING_VARIANT_ID and
# TINYTHING_VARIANT, and the root file system gets them here (before the
# release image's check, which requires VARIANT_ID=release).
TINYTHING_VARIANT_ID ?= ""
TINYTHING_VARIANT ?= ""

tinything_os_release_variant() {
    case "${TINYTHING_VARIANT_ID}" in
        release | dev) ;;
        *) bbfatal "TINYTHING_VARIANT_ID is '${TINYTHING_VARIANT_ID}', not release or dev: the image recipe sets it" ;;
    esac
    written=
    # Yocto puts it in /usr/lib with /etc/os-release linking to it; a file
    # in /etc of its own would be read first, so it gets the kind too.
    for file in ${IMAGE_ROOTFS}${nonarch_libdir}/os-release ${IMAGE_ROOTFS}${sysconfdir}/os-release; do
        [ -f "$file" ] && [ ! -L "$file" ] || continue
        sed -i -e '/^VARIANT=/d' -e '/^VARIANT_ID=/d' "$file"
        printf 'VARIANT="%s"\nVARIANT_ID=%s\n' "${TINYTHING_VARIANT}" "${TINYTHING_VARIANT_ID}" >> "$file"
        written=yes
    done
    [ -n "$written" ] || bbfatal "no os-release in the root file system to state the image kind in"
}

ROOTFS_POSTPROCESS_COMMAND:append = " tinything_os_release_variant; "

# Standalone squashfs so root_a can be flashed alone during bring-up.
IMAGE_FSTYPES = "wic squashfs"
# The fork's partition layout, but boot_a and boot_b are copies of boot.vfat
# (files/wic/tinything.wks.in): a Flash writes the same boot partition an OS
# update writes, so the two cannot drift apart.
WKS_FILE = "tinything.wks.in"

# The env partition's image and boot.vfat, the boot partition's FAT image
# (kernel, device tree, extlinux.conf and logo.bmp), which `just os-package`
# also signs into an OS update package together with the squashfs (ADR-0011).
do_image_wic[depends] += " \
    superbird-uenv:do_deploy \
    superbird-boot-vfat:do_deploy \
"

# U-Boot ships separately for boot0/boot1, not packed into the wic GPT.
EXTRA_IMAGEDEPENDS += "superbird-uboot superbird-boot-vfat"
