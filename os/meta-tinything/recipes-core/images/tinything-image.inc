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

# Standalone squashfs so root_a can be flashed alone during bring-up.
IMAGE_FSTYPES = "wic squashfs"
WKS_FILE = "superbird-mainline.wks.in"

do_image_wic[depends] += " \
    virtual/kernel:do_deploy \
    superbird-uenv:do_deploy \
    superbird-extlinux:do_deploy \
    superbird-logo:do_deploy \
"

# U-Boot ships separately for boot0/boot1, not packed into the wic GPT.
# superbird-boot-vfat deploys boot.vfat, the boot partition's FAT image, which
# `just os-package` signs into an OS update package together with the
# squashfs (ADR-0011).
EXTRA_IMAGEDEPENDS += "superbird-uboot superbird-boot-vfat"
