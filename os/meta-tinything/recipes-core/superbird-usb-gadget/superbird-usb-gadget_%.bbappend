# TinyThing: the Device always has 10.42.1.2/29 on its USB network, and the
# computer gets .3 to .6 by DHCP. The gadget script picks a /29 from the
# Device's serial number instead; this pins the subnet to the first one, the
# same as the fallback 90-usb-ncm-fallback.network. The mDNS alias follows,
# since the script derives it from the same address.
#
# If the fork pin moves and the script no longer has the lines checked here,
# the build stops instead of shipping a Device at a changing address.
# (Python, because bitbake's shell parser cannot read the script's $(( )).)
python tinything_pin_usb_address() {
    import os
    script = os.path.join(d.getVar('D') + d.getVar('libexecdir'), 'superbird-usb-gadget')
    with open(script) as f:
        lines = f.read().split('\n')

    def require(line):
        if lines.count(line) != 1:
            bb.fatal("superbird-usb-gadget: expected the line '%s' exactly once; "
                     "update the address pin in meta-tinything" % line)

    old = 'subnet_offset=$((serial_nibble * 8))'
    require(old)
    require('NCM_DEV_IP="10.42.1.$((subnet_offset + 2))"')
    require('DHCP_POOL_OFFSET=3')
    require('DHCP_POOL_SIZE=4')

    pinned = 'subnet_offset=0  # TinyThing: fixed 10.42.1.2/29'
    lines[lines.index(old)] = pinned
    with open(script, 'w') as f:
        f.write('\n'.join(lines))
    bb.note("superbird-usb-gadget: USB network address pinned to 10.42.1.2/29")
}

do_install[postfuncs] += "tinything_pin_usb_address"

# adbd only in the dev image. meta-superbird's gadget always has an ADB
# function and leaves the bind of the gadget to adbd (its unit's
# ExecStartPost), and the package pulls in adbd: a root shell, without a
# password or key, for whatever is at the other end of the USB cable. Here the
# adbd parts move to ${PN}-adb, which only the dev image installs, and the
# script composes the ADB function only when adbd is installed and switched
# on; without it, the script binds the gadget itself, with the USB network
# alone (ticket 15).
#
# The switch is the file /var/lib/tinything/usb-debugging-enabled on the data
# partition, per Device and kept across OS updates: the root file system is
# read-only, so meta-superbird's /etc/usb-debugging-enabled could not be
# removed on the Device, and adbd would always be on. No image ships the
# file, so adbd is off until it is switched on (os/README.md).
FILESEXTRAPATHS:prepend := "${THISDIR}/files:"
SRC_URI += "file://adbd-tinything.conf"

do_install:append() {
    rm ${D}${sysconfdir}/usb-debugging-enabled
    install -m 0644 ${UNPACKDIR}/adbd-tinything.conf \
        ${D}${systemd_system_unitdir}/android-tools-adbd.service.d/tinything.conf
}

PACKAGES =+ "${PN}-adb"
FILES:${PN}-adb = " \
    ${systemd_system_unitdir}/android-tools-adbd.service.d/superbird.conf \
    ${systemd_system_unitdir}/android-tools-adbd.service.d/tinything.conf \
    ${bindir}/getprop \
    ${bindir}/wm \
    ${bindir}/dumpsys \
"
RDEPENDS:${PN} = "bash"
RDEPENDS:${PN}-adb = "${PN} android-tools-adbd"

python tinything_adb_only_with_adbd() {
    import os
    script = os.path.join(d.getVar('D') + d.getVar('libexecdir'), 'superbird-usb-gadget')
    with open(script) as f:
        lines = f.read().split('\n')

    def replace(line, new):
        if lines.count(line) != 1:
            bb.fatal("superbird-usb-gadget: expected the line '%s' exactly once; "
                     "update the adbd switch in meta-tinything" % line)
        i = lines.index(line)
        lines[i:i + 1] = new

    replace('mkdir -p "$CFG/functions/ffs.adb"', [
        '# TinyThing: the ADB function only with adbd installed and switched on.',
        'if [[ -x /usr/bin/adbd && -e /var/lib/tinything/usb-debugging-enabled ]]; then ADB=yes; else ADB=no; fi',
        'if [[ $ADB == yes ]]; then',
        'mkdir -p "$CFG/functions/ffs.adb"',
    ])
    replace('mount -t functionfs adb "$FFS_MOUNT"', [
        'mount -t functionfs adb "$FFS_MOUNT"',
        'fi',
    ])
    replace('ln -sf "$CFG/functions/ffs.adb"  "$CFG/configs/c.1/"', [
        'if [[ $ADB == yes ]]; then',
        '    ln -sf "$CFG/functions/ffs.adb"  "$CFG/configs/c.1/"',
        'fi',
    ])
    replace('echo "gadget composed for $UDC (UDC bind deferred to adbd)"', [
        'if [[ $ADB == yes ]]; then',
        '    echo "gadget composed for $UDC (UDC bind deferred to adbd)"',
        'else',
        '    printf "%s" "$UDC" > "$CFG/UDC"',
        '    echo "gadget composed and bound to $UDC (no adbd)"',
        'fi',
    ])
    replace('echo "  FFS-ADB  mounted at $FFS_MOUNT"', [
        'if [[ $ADB == yes ]]; then echo "  FFS-ADB  mounted at $FFS_MOUNT"; fi',
    ])
    with open(script, 'w') as f:
        f.write('\n'.join(lines))
    bb.note("superbird-usb-gadget: ADB function only with adbd")
}

do_install[postfuncs] += "tinything_adb_only_with_adbd"
