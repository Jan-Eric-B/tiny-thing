# TinyThing: `panic=10` on the kernel command line (ticket 14). A kernel panic
# reboots the Device after 10 seconds instead of hanging until the hardware
# watchdog or a power cycle; an OS trial that panics on every boot then counts
# its three tries in minutes and U-Boot falls back to the other Slot.
#
# Appended to the one APPEND line of the extlinux.conf of the fork pin, so the
# rest of that line stays the fork's. If the pin changes the file so that it
# no longer has exactly one APPEND line, the build stops.
do_deploy:append() {
    conf=${DEPLOYDIR}/extlinux.conf
    [ "$(grep -c '^ *APPEND ' "$conf")" = 1 ] \
        || bbfatal "superbird-extlinux: expected exactly one APPEND line in extlinux.conf; update the panic=10 append in meta-tinything"
    sed -i 's/^\( *APPEND .*[^ ]\) *$/\1 panic=10/' "$conf"
    grep -q '^ *APPEND .* panic=10$' "$conf" \
        || bbfatal "superbird-extlinux: panic=10 did not land on the APPEND line"
}
