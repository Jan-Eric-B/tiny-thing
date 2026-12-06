# Handoff: ticket 11, TinyThing OS dev image on the build VM

> **Closed 2026-12-06: ticket 11 is done** (built, flashed, boots, SSH by key; results in the ticket). The Next steps below are finished. Still useful for later tickets: the VM facts, the rules that bite, and these lessons:
>
> - superbird-tool reads at 15 KB/s through usbip, so only the `env` partition is backed up (`just backup-env`). flashthing writes fast through usbip (44 s for the first Flash).
> - In tmux commands started over SSH, `${PIPESTATUS[0]}` expands too early and always gives 0. Use `~/run-logged.sh <log> <TAG> <cmd...>` on the VM, which runs the command in `~/tiny-thing/os` and ends the log with `<TAG>-EXIT <real code>`.
> - Never `pkill -f <pattern>` over SSH with the pattern in the command line: it matches its own shell and ends the session. Use a bracketed pattern such as `pgrep -af "[w]hile true"`.
> - After a Flash, detach the Car Thing from the VM (`sudo usbip port`, `sudo usbip detach -p <port>`) once `usb-follow` is stopped, or it stays attached there.

For the next agent picking up [ticket 11](issues/11-tinything-os-dev-image-boots.md). Read the ticket, [os/README.md](../../os/README.md) (the full procedure) and ADR-0001, 0005, 0007 and 0008 first.

## Where things stand (2026-12-06)

- **First build is running on the VM** (started 2026-12-06 17:50). It parsed without errors, and the shared sstate mirror covers 89% of it (`Wanted 1548 Local 0 Mirrors 1382 Missed 166`), so expect hours at most, not a full from-scratch build. It runs in the VM's tmux session `build` and logs to `~/build-run.log`. The log ends with a `BUILD-EXIT <code>` line when it finishes (0 means success). To check from Windows: `ssh user@tinything-build.mshome.net 'grep -E "ERROR|BUILD-EXIT" ~/build-run.log; tail -c 1500 ~/build-run.log'`. To watch it live: `ssh -t user@tinything-build.mshome.net tmux attach -t build` (detach with Ctrl-b d, do not Ctrl-c).
- **Layer and build files:** `os/kas/tinything-dev.yml`, `os/meta-tinything/`, `os/Justfile`, `os/scripts/host-setup.sh`, committed in `c1acb2d`. If the build fails, fix in `os/` on Windows, commit, `git push build-vm main`, then restart it in tmux with the command under Next steps.
- **Repository on the VM:** `~/tiny-thing`, a non-bare repo with `receive.denyCurrentBranch updateInstead`. The Windows repo has the remote `build-vm` (`user@tinything-build.mshome.net:tiny-thing`), so `git push build-vm main` updates the VM's working tree. Nothing of ticket 11 is pushed to GitHub (`origin`); the user pushes there themselves.
- **Device key installed in the layer:** `os/meta-tinything/recipes-core/tinything-root-ssh/files/authorized_keys` exists on the VM (gitignored, so it survives pushes but is not on Windows).
- **Fork:** <https://github.com/Jan-Eric-B/yocto-superbird>, pinned at `6c72b0afe0c461f5e14b6256d949737f32d74055`.
- **Why a VM:** this PC's Windows has no Virtual Machine Platform component, so WSL2 cannot run (ADR-0008). Hyper-V is on, and the user is in Hyper-V Administrators, so `New-VM`, `Start-VM` and the rest work without elevation.
- **The VM is `tinything-build`:** Gen 2, 12 vCPU, 32 GB static RAM, 200 GB dynamic disk at `C:\HyperV\tinything-build.vhdx`, on the Default Switch. From Windows it is `tinything-build.mshome.net`.
- **Ubuntu 24.04.5 is installed on the VM and the ISO is ejected.** The login is user `user`, password `user` (the user chose it and shared it). The agent's plain `ssh user@tinything-build.mshome.net` works by key. For sudo over SSH, use `ssh -tt ... 'echo user | sudo -S -p "" -v && ...'`.
- **Root filesystem extended to the whole disk:** 194 GB, about 174 GB free. The installer had used only half of it.
- **`host-setup.sh` has run on the VM.** kas-container 5.5, rootless podman 4.9.3, just, flashthing-cli (v0.6.0 by checksum, though it reports 0.1.0), superbird-tool with pyamlboot, usbip with `vhci_hcd` loaded, and the udev rule in `/etc/udev/rules.d/98-superbird.rules`. `~/.local/bin` is on PATH only in login shells, so run remote commands as `ssh user@tinything-build.mshome.net 'bash -lc "..."'`.
- **SSH key for the Device:** the user created `%USERPROFILE%\.ssh\tinything_ed25519`.
- **usbipd-win 5.3.0** is installed on Windows.
- **The PC and the VM must stay on:** the user asked not to turn off the computer. No shutdown is scheduled.

## Rules that will bite

- **Secrets hook:** a protect-secrets hook blocks any Bash command that names SSH keys (`ssh-keygen`, `.ssh/` paths, the key's file name). Plain `ssh user@host` without `-i` passes. Ask the user to run key steps, and use the Edit tool instead of shell edits for files that mention the key's name.
- **Git:** committing and pushing each need the user's explicit request (global CLAUDE.md). The user has allowed commits and `git push build-vm main` for this ticket's build fixes; pushing to GitHub (`origin`) has not been allowed. No attribution lines in commit messages.
- **sudo on the VM** needs the user's password: the user runs `host-setup.sh` and the `backup` and `flash` recipes. `just build` needs no sudo.
- **Unattended shutdown:** if the user wants the PC off after the build, follow the dead man's switch in the global CLAUDE.md. Schedule it before starting the build, and stop the VM (`Stop-VM tinything-build`) before the PC shutdown fires.

## Next steps

Who does each step is in brackets.

The VM install, the setup script, the commit, the push to the VM, the key install and the build start are done (see above).

1. [agent] Wait for `BUILD-EXIT` in `~/build-run.log`. On a failure, read the first `ERROR` and its task log (the path is in the error), fix in `os/`, commit, `git push build-vm main`, and restart:

   ```bash
   ssh user@tinything-build.mshome.net 'tmux kill-session -t build 2>/dev/null; tmux new-session -d -s build "bash -lc \"cd ~/tiny-thing/os && just build 2>&1 | tee ~/build-run.log; echo BUILD-EXIT \\\${PIPESTATUS[0]} | tee -a ~/build-run.log; exec bash\""'
   ```

2. [agent] After a successful build: check that `~/tinything-build/build/tmp/deploy/images/superbird/tinything-dev-image-superbird-flashthing.zip` exists, run `bash -lc "cd ~/tiny-thing/os && just check-no-chromium"`, read `~/tinything-build/build-disk-use.txt`, and record the disk use and the Chromium result in the ticket (ticking the layer and Chromium boxes, and the setup box, with the VM noted as the replacement for WSL2).
3. [user, with the Car Thing] README steps 5 to 8: USB mode, `just usb-follow <busid>`, `just backup` (about 2 h; copy it to `D:\carthing-backup`), `just flash`, then the checks on Windows.
4. [agent] Tick the remaining boxes as each is proven, and note the boot time.

## Open risks

- **No auto re-attach for a VM:** usbipd-win re-attaches automatically only for WSL. `just usb-follow` is untested. If the Car Thing drops mid-flash and does not come back, stop and unplug; recovery is a re-flash from USB mode.
- **Bluetooth leftover:** `superbird-init` writes a Bluetooth settings file even without bluez. Harmless, but worth a look if boot logs complain.
- **Signature churn:** the override of `kas/base.yml`'s `base` entry changes `EXTRA_IMAGE_FEATURES`, which only affects image task signatures. If the shared sstate mirror misses much more than expected, check what else differs from upstream.
