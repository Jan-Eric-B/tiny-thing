# systemd runs the Device app; the Device daemon switches the `current` link and restarts the unit

The spec says the Device daemon "supervises" the Device app. It does not start it as a child process: systemd runs the Device app as its own unit (`tinything-app.service`, `Type=notify`, `Restart=always`, with the watchdog of ticket 20), and the unit starts `/opt/tinything/current/device-app`, else the built-in copy `/usr/lib/tinything/device-app`. For an App update the Device daemon installs the new Device app beside the current one on the app partition, writes its trial into a state file, renames a new `current` link over the old one, and asks systemd to start the unit again (`systemctl reset-failed tinything-app`, then `systemctl --no-block restart tinything-app`). It then watches the new Device app's health over the local socket and, if it fails its trial, switches `current` back and restarts the unit the same way.

Supervising the Device app as a child of the Device daemon would mean writing what systemd already does: restarting it after a crash, killing it when its watchdog heartbeat stops, keeping it running across a Device daemon restart, and logging to the journal. It would also tie the Device app's life to the Device daemon's: a Device daemon killed by its own watchdog would take a healthy Device app with it. With systemd, either program can be restarted without the other, which ADR-0004 relies on.

`--no-block` because the Device daemon runs on one thread (ticket 20): it must not wait for the old Device app to stop and the new one to report ready (up to `TimeoutStartSec=15s`). It does not need to, since the trial watches the outcome. `reset-failed` first, because a Device app that crashed often enough to hit a start limit would otherwise stay down.

## Considered options

- **The Device daemon starts the Device app as a child process**: rejected, see above.
- **Switch by copying the new Device app over the current one**: rejected. A copy cut short by a power loss leaves no working Device app, and there is nothing to roll back to. A rename of a link is atomic: the unit starts either the old or the new Device app.
- **Tell the unit which Device app to start through an environment file**: rejected. A link needs nothing beyond the file system, and `ls -l /opt/tinything` shows what runs.

## Consequences

- The supervision is behind a small `AppSupervisor` trait (restart, nothing else): systemd on the Device (`--app-supervisor systemd`), nothing in the Simulator, a fake in tests.
- The Device daemon sees the Device app only through the local socket. A new Device app counts as healthy once it has connected, reported the version its package states and that it has drawn its first frame, then kept the link for 30 seconds, all within 60 seconds of the switch; ticket 20's watchdog values fit inside those windows, so a hang rolls back like a crash.
- The trial and the hashes of failed Device apps live in a state file on the app partition, written before each switch of the links, so a restart or reboot during a trial resumes it, and a rollback cut short is finished at the next start.
- Between the switch and the restart, the old Device app may still be connected; its link was opened before the trial and is not counted. A Device app that connects in that moment and reports another version is not counted either.
