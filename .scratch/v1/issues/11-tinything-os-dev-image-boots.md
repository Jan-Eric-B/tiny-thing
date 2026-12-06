# 11: TinyThing OS dev image boots

**What to build:** A TinyThing OS dev image built locally and flashed onto the real Car Thing. It boots, appears on Windows as a USB network (CDC-NCM) without extra drivers, and is reachable over SSH with a key. This settles whether the yocto-superbird hardware layer can be built without Chromium.

**Blocked by:** None (can start immediately).

**Status:** in progress

- [x] WSL2 with Ubuntu, a container runtime, kas and just set up on the PC; free disk space checked first (2026-12-06: C: 170 GB free. This Windows has no Virtual Machine Platform, so a Hyper-V VM replaces WSL2, ADR-0008: `tinything-build`, Ubuntu 24.04.5, rootless podman 4.9.3, kas-container 5.5, just; setup in os/README.md steps 1-2, tools in `os/scripts/host-setup.sh`)
- [x] yocto-superbird forked to the Jan-Eric-B account and pinned by commit (ADR-0001)
- [x] `meta-tinything` layer with a minimal dev image: no browser, no compositor, no Bluetooth, no audio; build uses `rm_work` and the shared sstate mirror; actual disk use recorded (2026-12-06: first build 23 min, 3706 tasks, sstate mirror covered 1382 of 1548 setscene tasks. Disk: `~/tinything-build` 6.6 GB (build 6.1 GB, sources 448 MB); the VM's disk went from 12 to 21 GB used, kas container image included. Image: 182 packages, none from a compositor, graphics, Bluetooth or audio; flashthing zip 79 MB, `.wic` 1.4 GB)
- [x] Chromium layer question answered and, if needed, patched in the fork (recorded as a note or ADR) (ADR-0007: no patch; `just check-no-chromium` passed 2026-12-06, no Chromium among the 268 recipes of the build list)
- [x] Full backup of the current Car Thing taken with superbird-tool before flashing, stored outside the repo (2026-12-06: reduced to the `env` partition. Through usbip into the VM superbird-tool reads at 15 KB/s, about 67 h for the full 3.6 GB. A full dump buys little: a bad Flash is fixed by flashing again from USB mode, which is in mask ROM; stock firmware has not worked since Spotify's shutdown in Dec 2024 and stock dumps plus `stock_env.txt` exist; per-device keys would sit in `reserved`, which superbird-tool cannot read. So only this Device's `env` is kept: taken 2026-12-06 with `just backup-env` (8 MB in 9 min), in `D:\carthing-backup` with SHA256SUMS.)
- [ ] Flashed with flashthing-cli (pinned version); Windows recovery-mode driver steps written down (v0.6.0 pinned; steps in os/README.md, via usbipd-win into the build VM)
- [ ] Device boots, Windows shows the USB network, SSH by key works, root login without a key does not
- [ ] Boot time to a shell measured and noted
