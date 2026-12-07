SUMMARY = "TinyThing OS dev image"
DESCRIPTION = "Mainline kernel, systemd, USB network (CDC-NCM) at 10.42.1.2, \
SSH by key, and the Device daemon and Device app started by systemd. \
App updates and OS updates are accepted when signed with the dev key. \
No browser, no compositor, no Bluetooth, no audio."
LICENSE = "MIT"

inherit core-image
inherit superbird-headroom-check
inherit superbird-image
inherit mainline-flashthing

# No empty-root-password: core-image then locks root's password, so the only
# way in is the key from tinything-root-ssh.
IMAGE_FEATURES += " \
    ssh-server-openssh \
    allow-root-login \
    post-install-logging \
"

IMAGE_INSTALL = " \
    packagegroup-core-boot \
    packagegroup-tinything-runtime \
    tinything-root-ssh \
    tinything-system-config \
    tinything-device-daemon \
    tinything-device-app \
    tinything-trial-guard \
    tinything-update-keys-dev \
"

BAD_RECOMMENDATIONS += "kernel-modules udev-hwdb wpa-supplicant wireless-regdb wireless-regdb-static weston-init"

# Key only, even if a later image feature or default would allow more.
tinything_sshd_key_only() {
    for cfg in ${IMAGE_ROOTFS}${sysconfdir}/ssh/sshd_config ${IMAGE_ROOTFS}${sysconfdir}/ssh/sshd_config_readonly; do
        [ -f "$cfg" ] || continue
        sed -i -E '/^#?[[:space:]]*(PermitRootLogin|PasswordAuthentication|KbdInteractiveAuthentication|PermitEmptyPasswords)[[:space:]]/d' "$cfg"
        cat >> "$cfg" <<EOF

PermitRootLogin prohibit-password
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitEmptyPasswords no
EOF
    done
}

ROOTFS_POSTPROCESS_COMMAND:append = " tinything_sshd_key_only; "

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
