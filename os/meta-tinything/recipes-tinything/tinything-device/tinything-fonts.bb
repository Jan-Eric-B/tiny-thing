SUMMARY = "TinyThing Device app fonts"
DESCRIPTION = "Inter (Regular, Light, Bold) and Noto Sans CJK (Regular) in the \
read-only image, with their licenses. The Device app memory-maps them at run \
time (ticket 13, `--fonts`, default /usr/share/tinything/fonts), so they stay \
out of the Device app and App updates carry only the program. They change only \
with an OS update. Taken from crates/device-app/fonts in this repository, the \
same files the Simulator loads."
HOMEPAGE = "https://github.com/Jan-Eric-B/tiny-thing"
# Both families are under the SIL Open Font License 1.1; the license files are
# checked, so a changed license fails the build instead of shipping unnoticed.
LICENSE = "OFL-1.1"
LIC_FILES_CHKSUM = " \
    file://${TINYTHING_REPO_DIR}/crates/device-app/fonts/Inter-LICENSE.txt;md5=082d8cc7db39783f598b7eda8c911f9d \
    file://${TINYTHING_REPO_DIR}/crates/device-app/fonts/NotoSansCJK-LICENSE.txt;md5=886d0e6cee9f867ffb164fc80636c5cf \
"

TINYTHING_FONTS_SRC = "${TINYTHING_REPO_DIR}/crates/device-app/fonts"
SRC_URI = " \
    file://${TINYTHING_FONTS_SRC}/Inter-Regular.ttf \
    file://${TINYTHING_FONTS_SRC}/Inter-Light.ttf \
    file://${TINYTHING_FONTS_SRC}/Inter-Bold.ttf \
    file://${TINYTHING_FONTS_SRC}/NotoSansCJK-Regular.ttc \
    file://${TINYTHING_FONTS_SRC}/Inter-LICENSE.txt \
    file://${TINYTHING_FONTS_SRC}/NotoSansCJK-LICENSE.txt \
"

# A file:// URL with an absolute path unpacks to the same path below UNPACKDIR.
S = "${UNPACKDIR}${TINYTHING_FONTS_SRC}"

inherit allarch

do_configure[noexec] = "1"
do_compile[noexec] = "1"

do_install() {
    install -d ${D}${datadir}/tinything/fonts
    for f in Inter-Regular.ttf Inter-Light.ttf Inter-Bold.ttf NotoSansCJK-Regular.ttc \
             Inter-LICENSE.txt NotoSansCJK-LICENSE.txt; do
        install -m 0644 ${S}/$f ${D}${datadir}/tinything/fonts/$f
    done
}

FILES:${PN} = "${datadir}/tinything/fonts"
