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
