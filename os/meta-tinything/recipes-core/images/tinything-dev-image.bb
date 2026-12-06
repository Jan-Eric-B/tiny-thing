SUMMARY = "TinyThing OS dev image"
DESCRIPTION = "Mainline kernel, systemd, USB network (CDC-NCM) and SSH by key. \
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
EXTRA_IMAGEDEPENDS += "superbird-uboot"
