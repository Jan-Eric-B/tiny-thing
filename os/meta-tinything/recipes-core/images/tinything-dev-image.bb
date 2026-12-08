SUMMARY = "TinyThing OS dev image"
DESCRIPTION = "Mainline kernel, systemd, USB network (CDC-NCM) at 10.42.1.2, \
SSH by key, and the Device daemon and Device app started by systemd. \
App updates and OS updates are accepted when signed with the dev key. \
No browser, no compositor, no Bluetooth, no audio."

require tinything-image.inc

# Root's password stays locked (see tinything-image.inc): the only way in is
# the key from tinything-root-ssh.
IMAGE_FEATURES += " \
    ssh-server-openssh \
    allow-root-login \
"

IMAGE_INSTALL += " \
    tinything-root-ssh \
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
