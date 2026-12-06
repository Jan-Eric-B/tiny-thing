# TinyThing OS is built in a Hyper-V VM, not in WSL2

ADR-0005 put the TinyThing OS build in WSL2. The development PC's Windows 11 Enterprise N LTSC 2024 installation lacks the Virtual Machine Platform component that WSL2 needs (`wsl --install` fails with DISM error 0x800f080c, "feature name VirtualMachinePlatform is unknown"), but still has Hyper-V. So the build runs in an Ubuntu 24.04 VM under Hyper-V, with the same tools (podman, kas-container, just) and the same `os/` layer and Justfile. The rest of ADR-0005 stands: the build is local, not in CI.

A repair install of Windows to restore the component was rejected: it would bring back everything else that was removed from that installation, and a VM gives the same result.

## Consequences

- The Car Thing reaches the VM through usbipd-win with the guest's own `usbip attach`, not `usbipd attach --wsl`. usbipd-win re-attaches automatically only for WSL, and the Car Thing reconnects on every mode change (USB mode to burn mode, and during a Flash), so `just usb-follow` in the VM re-attaches it in a loop.
- The VM has no view of the Windows file system: the repository reaches it by `git push` over SSH, and the Device key's public half by `scp`.
- The Device's USB network still appears on Windows once the Car Thing is flashed and plugged in normally, so SSH to the Device runs from Windows.
- The VM's memory and processors are fixed while it runs, unlike WSL2's.
