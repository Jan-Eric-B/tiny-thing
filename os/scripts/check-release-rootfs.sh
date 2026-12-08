#!/bin/sh
# Checks a TinyThing OS release image's root file system (ticket 15).
# Usage: check-release-rootfs.sh <rootfs> <release .pub> <dev .pub>
set -u

rootfs=$1
release_pub=$2
dev_pub=$3
keys="$rootfs/usr/share/tinything/update-keys"
problems=0

problem() {
    echo "release image: $*" >&2
    problems=$((problems + 1))
}

# A key file's 64 hex digits, without the line end.
key_of() {
    tr -d ' \t\r\n' < "$1"
}

dev=$(key_of "$dev_pub")
release=$(key_of "$release_pub")

# Exactly one trusted key: the release key, as device-update.pub. The Device
# daemon trusts every *.pub in the folder, whatever its name.
if [ ! -f "$keys/device-update.pub" ]; then
    problem "no $keys/device-update.pub (the release Device update key)"
elif [ "$(key_of "$keys/device-update.pub")" != "$release" ]; then
    problem "$keys/device-update.pub is not the release Device update key $release_pub"
fi
for file in "$keys"/*.pub; do
    [ -e "$file" ] || continue
    [ "$file" = "$keys/device-update.pub" ] || problem "$file is a second trusted key; only device-update.pub may be there"
done

for file in "$keys"/*; do
    [ -f "$file" ] || continue
    [ "$(key_of "$file")" = "$dev" ] && problem "$file is the dev Device update key, whose secret half is in the repository"
done

# Files a release image must not have, as paths below the root and what they are.
absent() {
    what=$1
    shift
    for path in "$@"; do
        for file in "$rootfs"/$path; do
            [ -e "$file" ] || [ -L "$file" ] || continue
            problem "${file#"$rootfs"} is there: $what"
        done
    done
}

units="usr/lib/systemd/system lib/systemd/system etc/systemd/system"

# No SSH at all.
absent "an SSH server" usr/sbin/sshd usr/bin/sshd usr/sbin/dropbear usr/bin/dropbear
for dir in $units; do
    absent "an SSH server unit" "$dir/sshd*" "$dir/dropbear*" "$dir/*.wants/sshd*" "$dir/*.wants/dropbear*"
done
newline='
'
logins=$(find "$rootfs" -name 'authorized_keys*')
IFS=$newline
for file in $logins; do
    problem "${file#"$rootfs"} is there: a key that may log in"
done
unset IFS

# No adbd: it is a root shell for whatever is at the other end of the USB
# cable, without a password or a key.
absent "adbd, a root shell over USB" usr/bin/adbd etc/usb-debugging-enabled
for dir in $units; do
    absent "adbd's unit" "$dir/android-tools-adbd*" "$dir/*.wants/android-tools-adbd*"
done

# systemd-resolved does not answer LLMNR (port 5355 on every address). The
# last LLMNR= wins: resolved.conf (the first one found), then the drop-ins in
# the order of their file names, where /etc hides a drop-in of the same name
# below /run and /usr.
conf_dirs="etc/systemd run/systemd usr/local/lib/systemd usr/lib/systemd"
llmnr_in() {
    sed -n 's/^[[:space:]]*LLMNR[[:space:]]*=[[:space:]]*\([^[:space:]]*\).*/\1/p' "$1" | tail -n 1
}
llmnr=
for dir in $conf_dirs; do
    if [ -f "$rootfs/$dir/resolved.conf" ]; then
        llmnr=$(llmnr_in "$rootfs/$dir/resolved.conf")
        break
    fi
done
dropins=$(for dir in $conf_dirs; do
    for file in "$rootfs/$dir/resolved.conf.d"/*.conf; do
        [ -f "$file" ] && basename "$file"
    done
done | sort -u)
for name in $dropins; do
    for dir in $conf_dirs; do
        file="$rootfs/$dir/resolved.conf.d/$name"
        if [ -f "$file" ]; then
            value=$(llmnr_in "$file")
            [ -n "$value" ] && llmnr=$value
            break
        fi
    done
done
case "$llmnr" in
    no | false | off | 0) ;;
    *) problem "systemd-resolved's LLMNR is '${llmnr:-its default, on}', not no" ;;
esac

# os-release says it is a release image (VARIANT_ID=release, quoted or not):
# the Device daemon reports that kind, and a release Tray app updates only
# the OS of a release image (ADR-0012). /etc/os-release, which is read first,
# and /usr/lib/os-release (where Yocto puts it, /etc linking to it) both, as
# far as they are there.
os_releases=0
for path in etc/os-release usr/lib/os-release; do
    file="$rootfs/$path"
    [ -e "$file" ] || [ -L "$file" ] || continue
    # An absolute link points into the root file system, not the host's.
    if [ -L "$file" ]; then
        target=$(readlink "$file")
        case "$target" in /*) file="$rootfs$target" ;; esac
    fi
    os_releases=$((os_releases + 1))
    variant=$(sed -n 's/^[[:space:]]*VARIANT_ID=//p' "$file" 2> /dev/null | head -n 1 | tr -d "\"' \t\r")
    [ "$variant" = release ] || problem "/$path states VARIANT_ID '${variant:-(none)}', not release"
done
[ "$os_releases" -gt 0 ] || problem "no /etc/os-release or /usr/lib/os-release"

[ "$problems" -eq 0 ]
