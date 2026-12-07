SUMMARY = "TinyThing OS runtime"
DESCRIPTION = "meta-superbird's packagegroup-superbird-runtime without Bluetooth \
(superbird-bluetooth, superbird-firmware, bluez5) and without audio \
(superbird-audio, alsa-utils), and without SWUpdate (swupdate, swupdate-config, \
ADR-0011) and superbird-slot-ok (the Device daemon keeps the booted Slot's tries \
fresh and Confirms an OS trial itself, ticket 14). libubootenv-bin stays: the \
Device daemon and the trial guard read and write the boot environment with \
fw_printenv and fw_setenv."
LICENSE = "MIT"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/MIT;md5=0835ade698e0bcf8506ecda2f7b4f302"

inherit packagegroup

PACKAGES = "${PN}"

# Keep in step with packagegroup-superbird-runtime when the fork pin moves.
RDEPENDS:${PN} = " \
    superbird-base-files \
    superbird-init \
    superbird-machine-id \
    superbird-clock \
    superbird-timezone \
    superbird-usb-gadget \
    superbird-usb-role \
    superbird-mdns \
    superbird-als \
    superbird-provision \
    superbird-fsck \
    superbird-factory-reset \
    superbird-cpufreq-cap \
    opt-overlay \
    libubootenv-bin \
    zram \
    tzdata \
    e2fsprogs-mke2fs \
    e2fsprogs-e2fsck \
    e2fsprogs-tune2fs \
    dosfstools \
"
