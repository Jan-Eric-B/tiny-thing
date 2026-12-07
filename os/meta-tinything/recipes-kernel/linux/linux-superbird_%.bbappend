# TinyThing: fixes screen noise after a Device app ends (ticket 29). Patch
# 0004 of meta-superbird (display state across the bootloader handoff) leaves
# the OSD scanning freed memory after a client exits; the patch below, which
# applies on top of it, clears osd1_enabled in that case. See the patch for
# the cause. Drop it when the fork carries the fix.
#
# Appends after meta-superbird's own patches, so the patch order is theirs
# first, then this one. If the fork pin moves and patch 0004 changes the
# lines this patch builds on, do_patch fails instead of shipping the noise.
FILESEXTRAPATHS:prepend := "${THISDIR}/files:"

SRC_URI += "file://0029-drm-meson-clear-osd1_enabled-when-the-plane-is-disab.patch"
