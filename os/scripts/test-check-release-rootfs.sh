#!/bin/sh
# Tests for check-release-rootfs.sh on made-up root file systems.
# Run from anywhere: sh os/scripts/test-check-release-rootfs.sh
set -u

here=$(cd "$(dirname "$0")" && pwd)
check="$here/check-release-rootfs.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

release_key=3b6a27bcceb6a42d62a3a8d02a6f0d73653215771de243a63ac048a18b59da29
dev_key=d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a
printf '%s\n' "$release_key" > "$work/release.pub"
printf '%s\n' "$dev_key" > "$work/dev.pub"

failures=0
case_no=0

# A root file system as the release image must have it.
good_rootfs() {
    case_no=$((case_no + 1))
    root="$work/root$case_no"
    mkdir -p "$root/usr/share/tinything/update-keys" "$root/usr/lib/systemd/resolved.conf.d" \
        "$root/etc/systemd" "$root/usr/bin" "$root/usr/sbin" "$root/usr/lib/systemd/system" \
        "$root/etc/systemd/system"
    cp "$work/release.pub" "$root/usr/share/tinything/update-keys/device-update.pub"
    printf '[Resolve]\n#LLMNR=yes\n#MulticastDNS=yes\n' > "$root/etc/systemd/resolved.conf"
    printf '[Resolve]\nLLMNR=no\n' > "$root/usr/lib/systemd/resolved.conf.d/50-tinything.conf"
    os_release 'ID=tinything\nVERSION_ID="0.1.0"\nVARIANT="Release image"\nVARIANT_ID=release\n'
}

# os_release <printf format>: the root file system's os-release, in /usr/lib
# with /etc/os-release linking to it, as Yocto installs it.
os_release() {
    # shellcheck disable=SC2059
    printf "$1" > "$root/usr/lib/os-release"
    rm -f "$root/etc/os-release"
    ln -s ../usr/lib/os-release "$root/etc/os-release"
}

passes() {
    name=$1
    if out=$(sh "$check" "$root" "$work/release.pub" "$work/dev.pub" 2>&1); then
        echo "ok: $name"
    else
        echo "FAIL: $name: refused: $out"
        failures=$((failures + 1))
    fi
}

# fails <name> <text the message must contain>
fails() {
    name=$1
    want=$2
    if out=$(sh "$check" "$root" "$work/release.pub" "$work/dev.pub" 2>&1); then
        echo "FAIL: $name: passed"
        failures=$((failures + 1))
    elif ! printf '%s' "$out" | grep -qF -- "$want"; then
        echo "FAIL: $name: message lacks '$want': $out"
        failures=$((failures + 1))
    else
        echo "ok: $name"
    fi
}

good_rootfs
passes "a release root file system passes"

good_rootfs
cp "$work/dev.pub" "$root/usr/share/tinything/update-keys/dev-device-update.pub"
fails "the dev key beside the release key" "dev Device update key"

good_rootfs
rm "$root/usr/share/tinything/update-keys/device-update.pub"
fails "no release key" "device-update.pub"

good_rootfs
printf '%s\n' 0000000000000000000000000000000000000000000000000000000000000000 \
    > "$root/usr/share/tinything/update-keys/device-update.pub"
fails "another key under the release key's name" "is not the release Device update key"

good_rootfs
printf '%s\n' 1111111111111111111111111111111111111111111111111111111111111111 \
    > "$root/usr/share/tinything/update-keys/extra.pub"
fails "a second trusted key" "extra.pub"

good_rootfs
cp "$work/dev.pub" "$work/release.pub"
cp "$work/dev.pub" "$root/usr/share/tinything/update-keys/device-update.pub"
fails "the dev key committed as the release key" "dev Device update key"
printf '%s\n' "$release_key" > "$work/release.pub"

good_rootfs
touch "$root/usr/sbin/sshd"
fails "an OpenSSH server" "usr/sbin/sshd"

good_rootfs
touch "$root/usr/sbin/dropbear"
fails "a Dropbear server" "usr/sbin/dropbear"

good_rootfs
touch "$root/usr/lib/systemd/system/sshd.socket"
fails "an SSH socket unit" "sshd.socket"

good_rootfs
mkdir -p "$root/root/.ssh"
touch "$root/root/.ssh/authorized_keys"
fails "root's authorized_keys" "authorized_keys"

good_rootfs
touch "$root/usr/bin/adbd"
fails "adbd" "usr/bin/adbd"

good_rootfs
touch "$root/usr/lib/systemd/system/android-tools-adbd.service"
fails "adbd's unit" "android-tools-adbd.service"

good_rootfs
touch "$root/etc/usb-debugging-enabled"
fails "USB debugging switched on" "usb-debugging-enabled"

good_rootfs
rm "$root/usr/lib/systemd/resolved.conf.d/50-tinything.conf"
fails "LLMNR left at systemd's default" "LLMNR"

good_rootfs
mkdir -p "$root/etc/systemd/resolved.conf.d"
printf '[Resolve]\nLLMNR=resolve\n' > "$root/etc/systemd/resolved.conf.d/zz-local.conf"
fails "LLMNR switched back on by a later drop-in" "LLMNR"

good_rootfs
printf '[Resolve]\nLLMNR=yes\n' > "$root/etc/systemd/resolved.conf"
passes "LLMNR on in resolved.conf, off in a drop-in"

good_rootfs
os_release 'ID=tinything\nVERSION_ID="0.1.0"\nVARIANT_ID="release"\n'
passes "a quoted VARIANT_ID of release"

good_rootfs
os_release 'ID=tinything\nVERSION_ID="0.1.0"\nVARIANT="Dev image"\nVARIANT_ID=dev\n'
fails "a dev image's os-release" "VARIANT_ID"

good_rootfs
os_release 'ID=tinything\nVERSION_ID="0.1.0"\n'
fails "an os-release without VARIANT_ID" "VARIANT_ID"

good_rootfs
rm -f "$root/etc/os-release" "$root/usr/lib/os-release"
fails "no os-release" "os-release"

good_rootfs
rm -f "$root/etc/os-release"
printf 'ID=tinything\nVARIANT_ID=dev\n' > "$root/etc/os-release"
fails "a dev os-release in /etc beside the release one in /usr/lib" "/etc/os-release"

[ "$failures" -eq 0 ] && echo "all passed" || { echo "$failures failed"; exit 1; }
