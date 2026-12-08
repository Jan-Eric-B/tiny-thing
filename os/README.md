# TinyThing OS

The Yocto build of TinyThing OS: the `meta-superbird` hardware layer from [the TinyThing fork of yocto-superbird](https://github.com/Jan-Eric-B/yocto-superbird), pinned by commit in [kas/tinything-dev.yml](kas/tinything-dev.yml) (ADR-0001), plus this repository's [meta-tinything](meta-tinything/) layer. It is built locally (ADR-0005), in an Ubuntu VM under Hyper-V (ADR-0008). Why the Chromium layer is checked out but never built: ADR-0007.

| What | Where |
| --- | --- |
| Image recipes | [meta-tinything/recipes-core/images/](meta-tinything/recipes-core/images/): what every image has in `tinything-image.inc`, the dev image in `tinything-dev-image.bb` |
| Distro (hostname, USB gadget names) | [meta-tinything/conf/distro/tinything.conf](meta-tinything/conf/distro/tinything.conf) |
| What is on the image | [packagegroup-tinything-runtime.bb](meta-tinything/recipes-core/packagegroups/packagegroup-tinything-runtime.bb) |
| Device daemon and Device app, their systemd units | [meta-tinything/recipes-tinything/tinything-device/](meta-tinything/recipes-tinything/tinything-device/) |
| Partition layout of the Flash image; the boot partition's FAT image | [files/wic/tinything.wks.in](meta-tinything/files/wic/tinything.wks.in) (the fork's layout, `boot_a` and `boot_b` copied from `boot.vfat`); [superbird-boot-vfat.bbappend](meta-tinything/recipes-bsp/superbird-boot-vfat/superbird-boot-vfat.bbappend) |
| Fixed USB network address (10.42.1.2) | [superbird-usb-gadget_%.bbappend](meta-tinything/recipes-core/superbird-usb-gadget/superbird-usb-gadget_%25.bbappend) |
| Build, backup and flash commands | [Justfile](Justfile) |
| Pinned tool versions | [scripts/host-setup.sh](scripts/host-setup.sh) |

## 1. One-time Windows setup (administrator)

In a PowerShell **run as administrator**:

```powershell
Enable-WindowsOptionalFeature -Online -FeatureName Microsoft-Hyper-V-All -All
Add-LocalGroupMember -Group "Hyper-V Administrators" -Member $env:USERNAME
winget install --interactive --exact dorssel.usbipd-win
```

Restart Windows. Membership in Hyper-V Administrators lets you (and an agent working for you) manage the VM without an administrator prompt.

`usbipd-win` passes the Car Thing's USB connection to the VM. The backup tool and flashthing run on Linux there, because superbird-tool's libusb access is unreliable on Windows; no other Windows USB driver is needed.

## 2. The build VM

Download the Ubuntu 24.04 LTS **server** ISO (`ubuntu-24.04.5-live-server-amd64.iso` or newer from <https://releases.ubuntu.com/24.04/>, not the desktop one) and check it against that page's `SHA256SUMS`. Then, in a normal PowerShell:

```powershell
$iso = "$env:USERPROFILE\Downloads\ubuntu-24.04.5-live-server-amd64.iso"   # the file you downloaded
New-Item -ItemType Directory -Force C:\HyperV | Out-Null
New-VM -Name tinything-build -Generation 2 -MemoryStartupBytes 32GB -SwitchName "Default Switch" `
  -NewVHDPath C:\HyperV\tinything-build.vhdx -NewVHDSizeBytes 200GB
Set-VM -Name tinything-build -ProcessorCount 12 -StaticMemory -AutomaticCheckpointsEnabled $false
Set-VMFirmware -VMName tinything-build -SecureBootTemplate MicrosoftUEFICertificateAuthority
Add-VMDvdDrive -VMName tinything-build -Path $iso
Set-VMFirmware -VMName tinything-build -FirstBootDevice (Get-VMDvdDrive -VMName tinything-build)
Start-VM tinything-build; vmconnect localhost tinything-build
```

The disk grows as it fills (to roughly 100 GB after a build), up to 200 GB. In the installer, take the defaults, name the server `tinything-build`, and tick **Install OpenSSH server**. After it reboots, remove the ISO (`Remove-VMDvdDrive -VMName tinything-build -ControllerNumber 0 -ControllerLocation 1`, or eject it in the VM window).

From Windows, the VM is then `tinything-build.mshome.net`. Send it the repository and run the setup script (`<user>` is the user you created in the installer):

```powershell
ssh <user>@tinything-build.mshome.net "git init -q -b main tiny-thing && git -C tiny-thing config receive.denyCurrentBranch updateInstead"
git remote add build-vm <user>@tinything-build.mshome.net:tiny-thing
git push build-vm main
ssh -t <user>@tinything-build.mshome.net "bash tiny-thing/os/scripts/host-setup.sh"
```

The setup installs podman, just, kas (with kas-container), the usbip client, flashthing-cli and superbird-tool at the versions it pins. The VM builds what is committed: after changing the layer on Windows, commit and `git push build-vm main` again.

## 3. The Device's SSH key

The dev image lets root in only with one key. On Windows (PowerShell):

```powershell
ssh-keygen -t ed25519 -C tinything-device -f $env:USERPROFILE\.ssh\tinything_ed25519
scp $env:USERPROFILE\.ssh\tinything_ed25519.pub <user>@tinything-build.mshome.net:
```

Then on the VM, from `~/tiny-thing/os`: `just ssh-key`. That copies the public half into the layer (git ignores it).

## 4. Build

On the VM, from `~/tiny-thing/os`:

```bash
just device-binaries    # Device daemon and Device app, see "Device binaries" below
just build              # first build: many hours; later builds reuse sstate
just check-no-chromium  # ADR-0007
```

The build tree lives in `~/tinything-build`. Disk use before and after each build is appended to `~/tinything-build/build-disk-use.txt`. The image is `~/tinything-build/build/tmp/deploy/images/superbird/tinything-dev-image-superbird-flashthing.zip`. `just build release` builds the release image instead (see "Dev and release images" below).

## 5. USB mode and attaching the Car Thing to the VM

1. Unplug the Car Thing. Hold preset buttons 1 and 4 (the two outer buttons on top) and plug in the USB cable; let go after a few seconds. The screen stays dark: that is USB mode (USB ID `1b8e:c003`).
2. In an administrator PowerShell, once: share it, then note its bus ID (for example `4-2`):

   ```powershell
   usbipd bind --hardware-id 1b8e:c003
   usbipd list
   ```

3. On the VM, in its own terminal, leave this running:

   ```bash
   just usb-follow <busid>
   ```

   It attaches the Car Thing and attaches it again each time it reconnects (USB mode to burn mode, and during a Flash). If `usbipd list` on Windows shows it under a new ID that is not shared, `bind` that one too.
4. On the VM, `lsusb -d 1b8e:` lists the Car Thing.

## 6. Backup before the first Flash

flashthing cannot back up the eMMC, so keep this Device's `env` partition (its boot settings) with superbird-tool first. With the Car Thing in USB mode and `just usb-follow` running:

```bash
just backup-env         # about 10 minutes; writes ~/carthing-backup (env.dump, env.txt, SHA256SUMS)
```

Copy it off the VM to a drive outside the repository, from Windows: `scp -r <user>@tinything-build.mshome.net:carthing-backup D:\carthing-backup`. `superbird_tool.py --restore_partition env <folder>/env.dump` puts it back.

A full dump (`just backup`) is not worth it through the VM: superbird-tool reads 64 bytes per USB request, which usbip slows to 15 KB/s, about 67 hours for the 3.6 GB eMMC (about two hours on native USB). It is not needed either: a bad Flash is fixed by flashing again from USB mode, which is in mask ROM; the stock firmware stopped working with Spotify's shutdown in December 2024, and stock dumps and `stock_env.txt` exist.

## 7. Flash

Unplug, enter USB mode again (step 5.1), check `lsusb -d 1b8e:` on the VM, then:

```bash
just flash
```

## 8. Check the Device

After the Flash, stop `just usb-follow` (Ctrl+C), detach the Car Thing on the VM (`sudo usbip port`, then `sudo usbip detach -p <port>`), unplug, and plug it in normally (no buttons). It now appears on Windows, not in the VM. After the boot logo the Device app draws its first screen.

- **USB network:** Windows shows a new network adapter, "UsbNcm Host Device", with Microsoft's own driver and no install. The Device is always `10.42.1.2`; the PC gets one of `10.42.1.3` to `.6` by DHCP. `Resolve-DnsName tinything.local` shows `10.42.1.2`.
- **Both programs run under systemd:** `ssh tinything 'systemctl status tinything-daemon tinything-app --no-pager'` shows both `active (running)`; `journalctl -u tinything-daemon -u tinything-app -b --no-pager` has their output. `systemctl kill tinything-app` must bring it back within a second or two (`Restart=always`), the same for the daemon. `systemctl kill -s STOP tinything-app` (a hang) must bring it back within about 11 seconds, with "Watchdog timeout" in its journal; the same for the daemon. `systemctl show -p RuntimeWatchdogUSec` says `30s`.
- **Fonts, keys, App update layout:** `ls /usr/share/tinything/fonts` lists four fonts and two licenses, `ls /usr/share/tinything/update-keys` the dev key (`dev-device-update.pub`, and `device-update.pub` once the release key is committed). `ls -a /opt/tinything` is empty at first and, once the Device daemon is up, holds `versions`, `staging` and `state` (no `device-app`: the running one is `/usr/lib/tinything/device-app`, `cat /proc/$(systemctl show -p MainPID --value tinything-app)/cmdline` shows it); `journalctl -u tinything-daemon -b --no-pager | grep -i "app update"` shows no "refusing" line.
- **Listening only on the USB network:** `journalctl -u tinything-daemon -b --no-pager | grep listening` names `uncm0` and port 47800 (the image has no `ss` or `netstat`); from Windows, `Test-NetConnection 10.42.1.2 -Port 47800` succeeds.
- **No login prompt on the screen:** `systemctl is-enabled getty@tty1 autovt@tty2` says `masked` twice; `serial-getty@ttyAML0` stays.
- **SSH by key**, from PowerShell: `ssh -i $env:USERPROFILE\.ssh\tinything_ed25519 root@tinything.local`.
- **No root login without the key:** `ssh -o PubkeyAuthentication=no root@tinything.local` must be refused (`Permission denied (publickey)`).
- **Boot time to a shell:** the image has no `systemd-analyze`; systemd logs the same figures: `journalctl -b -o short-monotonic --no-pager | grep -E "Startup finished|sshd|Reached target"`.
- **No LLMNR:** `resolvectl status` shows `-LLMNR` (Global and `uncm0`), and nothing listens on port 5355: `grep -i ":14EB " /proc/net/tcp /proc/net/udp` prints nothing.

## 9. Dev and release images

| | Dev image (`just build`) | Release image (`just build release`) |
| --- | --- | --- |
| Recipe | `tinything-dev-image.bb` | `tinything-release-image.bb`; both take everything else from `tinything-image.inc` |
| Ways in | SSH by key (step 3). adbd (`superbird-usb-gadget-adb`) is installed but off: the USB gadget has only the USB network until USB debugging is switched on for the Device (below) | None: no SSH server, no `authorized_keys`, no adbd, and the USB gadget has only the USB network. Root's password is locked in both images, so the serial console takes no login either |
| Trusts (`/usr/share/tinything/update-keys`) | `dev-device-update.pub` (`keys/dev/`), and `device-update.pub` (the release key) once `keys/release/device-update.pub` is committed | Only `device-update.pub`, the release key from `keys/release/device-update.pub`. The build stops while that file is missing |
| Build check | | `os/scripts/check-release-rootfs.sh` runs on the root file system and stops the build unless the key folder holds only the release key (never the dev key), no SSH or adbd file is there and LLMNR is off; `sh os/scripts/test-check-release-rootfs.sh` tests it (CI runs it) |
| Files | `tinything-dev-image-superbird-flashthing.zip`, `tinything-dev-image-superbird.squashfs` | `tinything-release-image-superbird-flashthing.zip`, `tinything-release-image-superbird.squashfs` |

Both builds share the build tree and sstate; only the image tasks differ. Everything else (kernel, systemd units, the Device daemon and Device app, LLMNR off) is the same.

### USB debugging (adbd) on a dev Device

adbd is a root shell, without a password or a key, for whatever is at the other end of the USB cable, so the dev image ships it off; SSH by key is the normal way in. Switched on, the USB gadget gets an ADB function beside the USB network and adbd starts; the DeskThing desktop app, if it runs on the PC, then finds the Device and sets up an `adb reverse` forward (the Device's `127.0.0.1:8891` to the PC's port 8891).

The switch is the file `/var/lib/tinything/usb-debugging-enabled` on the data partition (the root, with `/etc`, is read-only). It belongs to the Device: it stays across reboots and OS updates, and a Flash removes it. The USB gadget is composed at boot, so the change takes a reboot (ssh drops, and the Device is back after about 30 seconds):

```sh
ssh tinything 'mkdir -p /var/lib/tinything && touch /var/lib/tinything/usb-debugging-enabled && reboot'   # on
ssh tinything 'rm -f /var/lib/tinything/usb-debugging-enabled && reboot'                                  # off
```

Check: `ssh tinything 'ls /sys/kernel/config/usb_gadget/*/configs/*/; systemctl is-active android-tools-adbd'` lists `ffs.adb` beside `ncm.usb0` and says `active` when on, only `ncm.usb0` and `inactive` when off; `adb devices` on the PC lists the Device only when on. The release image has no adbd, so the file does nothing there.

### Switching a Device

A Device on the release image has no shell: what it does shows only in the Tray app (Settings, Diagnostics), and only an update package signed with the release key or a Flash changes it.

- **Dev to release by Flash:** `just build release`, then `just flash release` (step 7). A Flash writes an empty app partition: the built-in Device app runs until the Tray app sends its App update, which must then be signed with the release key.
- **Dev to release by OS update:** sign the release image with a key the running dev image trusts: `just os-package <boot.vfat> <deploy>/tinything-release-image-superbird.squashfs`, the dev key by default, and send it with the Tray app (`--os-package`, ticket 14). The Device keeps its installed App update (it is checked when it arrives, not at every start). The other Slot keeps the dev image, but U-Boot only goes back to it when the release image fails its trial.
- **Release to dev:** a release Device takes only packages signed with the release key: Flash the dev image from USB mode (`just flash`), or sign the dev image's OS update package with the release key (`just os-package <boot.vfat> <deploy>/tinything-dev-image-superbird.squashfs <version> <out.ttos> <release .key, outside the repository>`; `just` takes the parameters by position) and send it with the Tray app.

`just os-package` signs with the dev key unless given another key; a release Device refuses such a package with "signing key not trusted" in Settings (`UntrustedKey` in the Device daemon's log).

### The image of a release

The Flash guidance of Tray app X.Y.Z downloads `releases/download/vX.Y.Z/tinything-os-X.Y.Z-flashthing.zip` from GitHub, so every release needs that asset, also one that changes nothing in the OS; CI cannot build it (ADR-0005). After the `vX.Y.Z` tag has made the draft release (`.github/workflows/release.yml`):

1. On the build VM, at the tag: `just build release`, then `just release-asset`. It copies `tinything-release-image-superbird-flashthing.zip` to `target/release-asset/tinything-os-X.Y.Z-flashthing.zip` (X.Y.Z is the workspace version; it stops when `DISTRO_VERSION` in `tinything.conf` differs) and prints the upload command.
2. Upload it: `gh release upload vX.Y.Z target/release-asset/tinything-os-X.Y.Z-flashthing.zip` (from the repository root, wherever `gh` is signed in).
3. Publish: run the Publish workflow (`gh workflow run publish.yml -f tag=vX.Y.Z`). It publishes the draft as the latest release only when `release-tool check-release-assets` finds exactly the installer `TinyThing_X.Y.Z_x64-setup.exe`, its `.sig`, `latest.json` and the image, each fully uploaded. The same check by hand: `gh release view vX.Y.Z --json assets | cargo run -p release-tool -- check-release-assets vX.Y.Z`.

## Device binaries

The Device daemon and the Device app are built on Windows, outside Yocto (Yocto's Rust is older than Slint needs), as static `aarch64-unknown-linux-musl` binaries linked by zig. One-time setup:

```powershell
rustup target add aarch64-unknown-linux-musl
cargo install cargo-zigbuild --locked   # 0.24.1
python -m pip install ziglang           # 0.17.1
```

cargo-zigbuild looks for `python3 -m ziglang`; on Windows the interpreter is `python`, so tell it with `CARGO_ZIGBUILD_PYTHON_PATH`. From the repository root (Git Bash):

```bash
export CARGO_ZIGBUILD_PYTHON_PATH=python
cargo zigbuild --release --target aarch64-unknown-linux-musl -p device-daemon
cargo zigbuild --release --target aarch64-unknown-linux-musl -p device-app --no-default-features --features device
```

The binaries land in `target/aarch64-unknown-linux-musl/release/`: `device-daemon` (about 2.3 MB) and `device-app` (about 12.4 MB; the fonts are not in it, they come from the image, see below). The `device` feature draws straight to the display (Slint's LinuxKMS backend with its software renderer, on `/dev/dri/card1`, connector `DSI-1`) and reads the dial, buttons and touchscreen from `/dev/input`.

### Into the image

`just device-binaries` (on the VM, from `os/`) builds both and copies them to `meta-tinything/recipes-tinything/tinything-device/files/bin/` (not in git), where the `tinything-device` recipe takes them; `just build` refuses to start without them, and the recipe stops the build if one is not an aarch64 binary. On the VM this needs the Rust toolchain from `scripts/host-setup.sh` (rustup, cargo-zigbuild and zig at the versions above, and a C compiler). To use binaries built elsewhere, copy them to the VM and give the folder: `just device-binaries ~/incoming`.

In the image:

| What | Where on the Device |
| --- | --- |
| Device daemon | `/usr/bin/device-daemon`, in the read-only root, unit `tinything-daemon.service` |
| Device app, built-in copy | `/usr/lib/tinything/device-app`, in the read-only root: what runs while no App update is installed, and the last step of a rollback |
| Device app, the one that runs | `tinything-app.service` runs `/usr/libexec/tinything-app-launcher`, which `exec`s `/opt/tinything/current/device-app` (an installed App update) if that is an executable file, else the built-in copy. `exec` keeps the main PID that `Type=notify` and the watchdog need. The launcher decides at every start, so the Device daemon's switch of the `current` link and a rollback need only a restart of the unit |
| App updates | `/opt/tinything`, the app partition (192 MB ext4, mounted `rw,noatime,sync` at `/var/lib/bandaid`, bound by `opt-overlay@tinything`). The Device daemon (`--app-dir /opt/tinything`) creates and owns everything in it: `versions/<hash>/`, the `current` and `previous` links, `staging/`, `state`. The image puts nothing there: a drop-in for `opt-overlay@tinything` creates the empty folder first, which stops opt-overlay from seeding it with a copy of the built-in Device app. A Flash writes an empty app partition, so a new image starts without installed App updates. Without the app partition the folder is the read-only `/usr/lib/tinything`: no App updates, the built-in copy runs |
| Fonts | `/usr/share/tinything/fonts`: `Inter-Regular.ttf`, `Inter-Light.ttf`, `Inter-Bold.ttf`, `NotoSansCJK-Regular.ttc` and both license files, from `crates/device-app/fonts` (recipe `tinything-fonts`). The Device app memory-maps them and does not start without them; they change only with an OS update |
| Device update keys | `/usr/share/tinything/update-keys/`: `dev-device-update.pub`, the dev key from `keys/dev/` (recipe `tinything-update-keys-dev`, dev image only), and `device-update.pub`, the release key from `keys/release/` (recipe `tinything-update-keys-release`, the release image's only key). The Device daemon (`--update-keys`) trusts every `*.pub` there, whatever its name, and refuses App and OS updates signed by another key. The dev key's secret half is in the repository, so the release build checks that it is not there (section 9) |
| Crash reports | `/var/lib/tinything/crashes`, on the data partition (kept across reboots) |

The Device daemon runs with `--app-dir /opt/tinything --builtin-app /usr/lib/tinything/device-app --update-keys /usr/share/tinything/update-keys --app-supervisor systemd --os-updates /var/lib/tinything/os --rebooter systemd`; it restarts the Device app after an App update with `systemctl` (it runs as root, so no polkit rule is needed). Both programs write their Crash reports to `/var/lib/tinything/crashes`.

Both units restart their program whenever it ends (`Restart=always`, no start limit) and whenever it hangs: they are `Type=notify` with `WatchdogSec=10s`, and each program sends `WATCHDOG=1` every 5 seconds from its own loop. systemd feeds the hardware watchdog (`RuntimeWatchdogSec=30s`), so a whole-system hang resets the Device. The Device daemon starts after the USB gadget and `systemd-backlight`, so its Backlight wins over the restored one, and conflicts with `superbird-als`, which would also drive the backlight. The Device app waits for nothing but the app partition, so its first screen does not wait for the network or the Device daemon. The system journal is kept in RAM only (at most 4 MiB); these settings are in the `tinything-system-config` recipe. The rotation is `Environment=SLINT_KMS_ROTATION=90` in `tinything-app.service`; to try another on a running Device without a new image: `mkdir -p /var/lib/tinything && echo SLINT_KMS_ROTATION=270 > /var/lib/tinything/device-app.env && systemctl restart tinything-app` (delete the file to go back).

### App update packages

`just app-package` (from `os/`) signs a built Device app into an App update package with the dev key: it takes `target/aarch64-unknown-linux-musl/release/device-app` and writes `target/app-update/device-app-<version>.ttapp` (the version is the workspace version, which the Device app reports). It runs the packer of `crates/app-package` on the machine it runs on; `just app-package 0.1.1 /path/to/device-app /path/to/out.ttapp ../keys/dev/device-update.key` takes every part explicitly. The Tray app sends the package to a Device whose installed Device app differs from it; a dev image trusts the dev key, a release image only the release key.

### OS updates

`just os-package <boot.vfat> <squashfs>` (from `os/`) signs the boot and root images of a built TinyThing OS into an OS update package (`target/os-update/tinything-os-<version>.ttos`, ADR-0011) with the dev key. The build leaves both in `~/tinything-build/build/tmp/deploy/images/superbird/`: `boot.vfat` (the boot partition's FAT image, labelled `BOOT`: `extlinux/Image`, `extlinux/meson-g12a-superbird.dtb`, `extlinux/extlinux.conf` and `logo.bmp`, from the `superbird-boot-vfat` recipe, which a bbappend adds `logo.bmp` to; the wic's `boot_a` and `boot_b` are byte-for-byte copies of it, [meta-tinything/files/wic/tinything.wks.in](meta-tinything/files/wic/tinything.wks.in), so a Flash and an OS update write the same boot partition) and `tinything-dev-image-superbird.squashfs` (the root; the wic's `root_a` holds the same files, only the squashfs header's time stamp differs). The version defaults to the workspace version, which must equal `DISTRO_VERSION` in `tinything.conf` (the OS's `VERSION_ID`, plain `major.minor.patch`): `release-tool cut` sets both. A dev image trusts the dev key, a release image only the release key.

What the Device daemon needs from the image for OS updates, and where it comes from:

| What | Where |
| --- | --- |
| Kernel command line with `superbird.slot=<a or b>` and `root=PARTLABEL=root_<slot> ro` | `extlinux.conf` from `superbird-extlinux`; U-Boot fills in `${slot}`. The root is the Slot's squashfs mounted by the kernel at `/`, with no overlay on it (`/etc`, `/var` and the rest are separate mounts and bind mounts, `/` itself is read-only) |
| `panic=10` | Appended to the APPEND line by `recipes-bsp/superbird-extlinux/superbird-extlinux.bbappend`: a kernel panic reboots after 10 seconds |
| `/etc/os-release` `VERSION_ID` | `DISTRO_VERSION` from `tinything.conf`, plain `0.1.0` |
| `/usr/bin/fw_printenv`, `/usr/bin/fw_setenv` (a link), `/etc/fw_env.config` | `libubootenv-bin` and `superbird-base-files`; the configuration points at `/mnt/uboot-env/uboot.env`, the env partition mounted by `fstab`. `tinything-daemon.service` waits for that mount (`WantsMountsFor=`) |
| Writing the Slot's partitions, the boot environment, `systemctl reboot` | The Device daemon runs as root without sandboxing, so `/dev/disk/by-partlabel/{boot,root}_{a,b}`, `/mnt/uboot-env` and `systemctl` are open to it. Keep it so: a `User=`, `ProtectSystem=` or `PrivateDevices=` in the unit breaks OS updates |
| `superbird-slot-ok`, SWUpdate | Not in the image: the Device daemon keeps the booted Slot's tries fresh at every start and Confirms an OS trial itself |
| Trial guard | `tinything-trial-guard.timer` fires 10 minutes after boot and runs `/usr/libexec/tinything-trial-guard`, which reboots when `tt_trial` (from `fw_printenv`) names the booted Slot: the trial was not Confirmed, for instance because the Device daemon never ran (`systemctl reboot --force`). A boot environment it cannot read fails the run (`systemctl status tinything-trial-guard`) and never reboots. Both units start early (`DefaultDependencies=no`, the timer in `sysinit.target`), so a boot that stalls before `basic.target` is covered too. After three unconfirmed boots U-Boot goes back to the other Slot |

An image with these changes must be Flashed: the Device on the old image has the old kernel command line and still runs `superbird-slot-ok`, which would count a Slot on trial as healthy, and an OS update can only replace the Slot that is not running, so neither the Device daemon nor these units can arrive by update for the first time.

### By hand

To run other builds by hand, stop the services first (`systemctl stop tinything-app tinything-daemon`; a reboot starts them again). Running them by hand, without a Flash (only under `/var/lib/tinything-dev/` and `/run/`; `tinything` is a `Host` entry in your SSH config for `root@tinything.local` with the key from step 3):

```bash
scp target/aarch64-unknown-linux-musl/release/device-daemon target/aarch64-unknown-linux-musl/release/device-app tinything:/var/lib/tinything-dev/
ssh tinything 'chmod +x /var/lib/tinything-dev/device-*'
ssh tinything 'cd /var/lib/tinything-dev && nohup ./device-daemon --backlight /sys/class/backlight/backlight --tray-interface uncm0 > /run/daemon.log 2>&1 < /dev/null &'
ssh tinything 'cd /var/lib/tinything-dev && SLINT_KMS_ROTATION=90 nohup ./device-app > /run/app.log 2>&1 < /dev/null &'
ssh tinything 'killall device-app device-daemon'   # stop them
```

`SLINT_KMS_ROTATION` turns the picture (degrees clockwise, as Slint takes them) and the Device app turns touch the same way from the same variable. The panel is 480x800 portrait; 90 or 270 shows it landscape. The Device app logs `first frame drawn` once the first screen has gone to the display.
