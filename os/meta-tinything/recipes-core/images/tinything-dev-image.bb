SUMMARY = "TinyThing OS dev image"
DESCRIPTION = "Mainline kernel, systemd, USB network (CDC-NCM) at 10.42.1.2, \
SSH by key, adbd on USB, and the Device daemon and Device app started by \
systemd. App updates and OS updates are accepted when signed with the dev key. \
No browser, no compositor, no Bluetooth, no audio."

require tinything-image.inc

# Root's password stays locked (see tinything-image.inc): the ways in are the
# key from tinything-root-ssh and adbd (superbird-usb-gadget-adb), which
# lets in whatever is at the other end of the USB cable.
IMAGE_FEATURES += " \
    ssh-server-openssh \
    allow-root-login \
"

IMAGE_INSTALL += " \
    tinything-root-ssh \
    superbird-usb-gadget-adb \
    tinything-update-keys-dev \
"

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

# The release key too, once it is committed (ticket 16), so a dev Device also
# takes release-signed App and OS updates. Until then the dev image builds
# without it.
IMAGE_INSTALL += "${@'tinything-update-keys-release' if os.path.isfile(d.expand('${TINYTHING_REPO_DIR}/keys/release/device-update.pub')) else ''}"
