# Handoff: ticket 11, TinyThing OS dev image on the build VM

For the next agent picking up [ticket 11](issues/11-tinything-os-dev-image-boots.md). Read the ticket, [os/README.md](../../os/README.md) (the full procedure) and ADR-0001, 0005, 0007 and 0008 first.

## Where things stand (2026-12-06)

- **Layer and build files are written, never built:** `os/kas/tinything-dev.yml`, `os/meta-tinything/`, `os/Justfile`, `os/scripts/host-setup.sh`. Only syntax was checked (`just --list`, `bash -n`). Expect first-build errors, and fix them in `os/`.
- **Fork:** <https://github.com/Jan-Eric-B/yocto-superbird>, pinned at `6c72b0afe0c461f5e14b6256d949737f32d74055`.
- **Why a VM:** this PC's Windows has no Virtual Machine Platform component, so WSL2 cannot run (ADR-0008). Hyper-V is on, and the user is in Hyper-V Administrators, so `New-VM`, `Start-VM` and the rest work without elevation.
- **The VM is `tinything-build`:** Gen 2, 12 vCPU, 32 GB static RAM, 200 GB dynamic disk at `C:\HyperV\tinything-build.vhdx`, on the Default Switch. From Windows it is `tinything-build.mshome.net`.
- **Ubuntu 24.04.5 is installed on the VM and the ISO is ejected.** The login is user `user`, password `user` (the user chose it and shared it). The agent's plain `ssh user@tinything-build.mshome.net` works by key. For sudo over SSH, use `ssh -tt ... 'echo user | sudo -S -p "" -v && ...'`.
- **Root filesystem extended to the whole disk:** 194 GB, about 174 GB free. The installer had used only half of it.
- **`host-setup.sh` has run on the VM.** kas-container 5.5, rootless podman 4.9.3, just, flashthing-cli (v0.6.0 by checksum, though it reports 0.1.0), superbird-tool with pyamlboot, usbip with `vhci_hcd` loaded, and the udev rule in `/etc/udev/rules.d/98-superbird.rules`. `~/.local/bin` is on PATH only in login shells, so run remote commands as `ssh user@tinything-build.mshome.net 'bash -lc "..."'`.
- **SSH key for the Device:** the user created `%USERPROFILE%\.ssh\tinything_ed25519`.
- **usbipd-win 5.3.0** is installed on Windows.
- **Nothing in `os/`, `docs/adr/0007`, `0008` or the ticket edits is committed yet.**

## Rules that will bite

- **Secrets hook:** a protect-secrets hook blocks any Bash command that names SSH keys (`ssh-keygen`, `.ssh/` paths, the key's file name). Plain `ssh user@host` without `-i` passes. Ask the user to run key steps, and use the Edit tool instead of shell edits for files that mention the key's name.
- **Git:** committing, pushing (including `git push build-vm main`) and adding remotes each need the user's explicit request (global CLAUDE.md). No attribution lines in commit messages.
- **sudo on the VM** needs the user's password: the user runs `host-setup.sh` and the `backup` and `flash` recipes. `just build` needs no sudo.
- **Unattended shutdown:** if the user wants the PC off after the build, follow the dead man's switch in the global CLAUDE.md. Schedule it before starting the build, and stop the VM (`Stop-VM tinything-build`) before the PC shutdown fires.

## Next steps

Who does each step is in brackets.

The VM install, the agent's SSH login and the setup script are done (see above).

1. [user asks, agent does] Commit the `os/` work, then add the `build-vm` remote and push (README step 2). The `git init -b main` with `receive.denyCurrentBranch updateInstead` on the VM side makes the push update the working tree.
2. [user] Copy the Device key's public half to the VM (`scp` line in README step 3). Then the agent runs `just ssh-key` in `~/tiny-thing/os`.
3. [agent] Run `cd ~/tiny-thing/os && just build` on the VM inside `tmux` or with `nohup`, so an SSH drop does not kill it. The first build takes many hours. Then run `just check-no-chromium`, read `~/tinything-build/build-disk-use.txt`, and record the disk use and the Chromium result in the ticket.
4. [user, with the Car Thing] README steps 5 to 8: USB mode, `just usb-follow <busid>`, `just backup` (about 2 h; copy it to `D:\carthing-backup`), `just flash`, then the checks on Windows.
5. [agent] Tick the ticket's boxes as each is proven, and note the boot time.

## Open risks

- **No auto re-attach for a VM:** usbipd-win re-attaches automatically only for WSL. `just usb-follow` is untested. If the Car Thing drops mid-flash and does not come back, stop and unplug; recovery is a re-flash from USB mode.
- **Bluetooth leftover:** `superbird-init` writes a Bluetooth settings file even without bluez. Harmless, but worth a look if boot logs complain.
- **Signature churn:** the override of `kas/base.yml`'s `base` entry changes `EXTRA_IMAGE_FEATURES`, which only affects image task signatures. If the shared sstate mirror misses much more than expected, check what else differs from upstream.
