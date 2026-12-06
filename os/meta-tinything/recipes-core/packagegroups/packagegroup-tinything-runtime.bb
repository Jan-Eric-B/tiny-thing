SUMMARY = "TinyThing OS runtime"
DESCRIPTION = "meta-superbird's packagegroup-superbird-runtime without Bluetooth \
(superbird-bluetooth, superbird-firmware, bluez5) and without audio \
(superbird-audio, alsa-utils)."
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
    superbird-slot-ok \
    superbird-cpufreq-cap \
    opt-overlay \
    swupdate \
    swupdate-config \
    libubootenv-bin \
    zram \
    tzdata \
    e2fsprogs-mke2fs \
    e2fsprogs-e2fsck \
    e2fsprogs-tune2fs \
    dosfstools \
"
