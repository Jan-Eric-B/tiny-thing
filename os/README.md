# TinyThing OS

The Yocto build of TinyThing OS: the `meta-superbird` hardware layer from [the TinyThing fork of yocto-superbird](https://github.com/Jan-Eric-B/yocto-superbird), pinned by commit in [kas/tinything-dev.yml](kas/tinything-dev.yml) (ADR-0001), plus this repository's [meta-tinything](meta-tinything/) layer. It is built locally (ADR-0005), in an Ubuntu VM under Hyper-V (ADR-0008). Why the Chromium layer is checked out but never built: ADR-0007.

| What | Where |
| --- | --- |
| Image recipe | [meta-tinything/recipes-core/images/tinything-dev-image.bb](meta-tinything/recipes-core/images/tinything-dev-image.bb) |
| Distro (hostname, USB gadget names) | [meta-tinything/conf/distro/tinything.conf](meta-tinything/conf/distro/tinything.conf) |
| What is on the image | [packagegroup-tinything-runtime.bb](meta-tinything/recipes-core/packagegroups/packagegroup-tinything-runtime.bb) |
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
just build              # first build: many hours; later builds reuse sstate
just check-no-chromium  # ADR-0007
```

The build tree lives in `~/tinything-build`. Disk use before and after each build is appended to `~/tinything-build/build-disk-use.txt`. The image is `~/tinything-build/build/tmp/deploy/images/superbird/tinything-dev-image-superbird-flashthing.zip`.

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

After the Flash, stop `just usb-follow` (Ctrl+C), detach the Car Thing on the VM (`sudo usbip port`, then `sudo usbip detach -p <port>`), unplug, and plug it in normally (no buttons). It now appears on Windows, not in the VM. The screen keeps the boot logo: the dev image draws nothing.

- **USB network:** Windows shows a new network adapter, "UsbNcm Host Device", with Microsoft's own driver and no install. It gets a `10.42.1.x` address by DHCP; `Resolve-DnsName tinything.local` shows the Device's (on the first boot the PC had `.59` and the Device `.58`).
- **SSH by key**, from PowerShell: `ssh -i $env:USERPROFILE\.ssh\tinything_ed25519 root@tinything.local`.
- **No root login without the key:** `ssh -o PubkeyAuthentication=no root@tinything.local` must be refused (`Permission denied (publickey)`).
- **Boot time to a shell:** the image has no `systemd-analyze`; systemd logs the same figures: `journalctl -b -o short-monotonic --no-pager | grep -E "Startup finished|sshd|Reached target"`.
