# TinyThing: boot.vfat is the boot partition of both a Flash (the wic copies it
# into boot_a and boot_b, files/wic/tinything.wks.in) and an OS update
# (`just os-package`, ADR-0011). The fork's recipe copies the kernel, the device
# tree and extlinux.conf into it; this adds /logo.bmp, which U-Boot paints over
# its baked-in logo with.
do_compile[depends] += "superbird-logo:do_deploy"

do_compile:append() {
    mcopy -i ${B}/boot.vfat ${DEPLOY_DIR_IMAGE}/logo.bmp ::logo.bmp
    # The recipe's chunked copy (for SWUpdate) was made before logo.bmp went in,
    # and nothing in TinyThing reads it (ADR-0011): not deployed.
    rm -f ${B}/boot.vfat.zck ${B}/boot.vfat.zck.zckheader
}

do_deploy() {
    install -d ${DEPLOYDIR}
    install -m 0644 ${B}/boot.vfat ${DEPLOYDIR}/boot.vfat
}
