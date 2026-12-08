SUMMARY = "TinyThing OS release image"
DESCRIPTION = "The dev image without any way in: no SSH and no adbd. App updates \
and OS updates are accepted only when signed with the release Device update key. \
Needs keys/release/device-update.pub."

require tinything-image.inc

IMAGE_INSTALL += "tinything-update-keys-release"

# The build stops unless the root file system holds only the release key and
# no SSH, adbd or LLMNR (os/scripts/check-release-rootfs.sh, tested in CI).
TINYTHING_RELEASE_CHECK = "${TINYTHING_REPO_DIR}/os/scripts/check-release-rootfs.sh"

tinything_check_release_rootfs() {
    if ! problems=$(sh ${TINYTHING_RELEASE_CHECK} ${IMAGE_ROOTFS} \
            ${TINYTHING_REPO_DIR}/keys/release/device-update.pub \
            ${TINYTHING_REPO_DIR}/keys/dev/device-update.pub 2>&1); then
        bbfatal "not a release image's root file system: $problems"
    fi
    bbnote "release image check passed"
}

ROOTFS_POSTPROCESS_COMMAND:append = " tinything_check_release_rootfs; "
do_rootfs[file-checksums] += "${TINYTHING_RELEASE_CHECK}:True"
