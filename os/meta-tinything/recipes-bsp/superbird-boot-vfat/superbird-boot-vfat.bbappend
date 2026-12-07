# TinyThing: the boot_X FAT image for an OS update package (`just os-package`,
# ADR-0011) must hold what the wic's boot partitions hold. The fork's recipe
# copies the kernel, the device tree and extlinux.conf, but not /logo.bmp,
# which IMAGE_BOOT_FILES puts into the wic's boot partitions and U-Boot paints
# over its baked-in logo with. Without it the boot logo would change back after
# an OS update.
do_compile[depends] += "superbird-logo:do_deploy"

do_compile:append() {
    mcopy -i ${B}/boot.vfat ${DEPLOY_DIR_IMAGE}/logo.bmp ::logo.bmp
    # The recipe's chunked copy was made before logo.bmp went in; make it again
    # the way the recipe does (nothing in TinyThing reads it).
    rm -f ${B}/boot.vfat.zck ${B}/boot.vfat.zck.zckheader
    zck --output ${B}/boot.vfat.zck -u --chunk-hash-type sha256 ${B}/boot.vfat
    hdr_size=$(zck_read_header -v ${B}/boot.vfat.zck | grep 'Header size' | cut -d ':' -f 2 | tr -d '[:space:]')
    dd if=${B}/boot.vfat.zck of=${B}/boot.vfat.zck.zckheader count=1 bs=$hdr_size
}
