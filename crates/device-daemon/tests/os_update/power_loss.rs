//! Power losses and failures at every write of a whole OS update, through
//! the real Device daemon: its runner, the transfer, its steps and its
//! start. Each case cuts one write short (or fails it) and drives the update
//! on to its end as the Device and a Tray app would: the Device restarted
//! after a power loss ([`FakeBoot::reboot`] picks the Slot as U-Boot does),
//! the package sent again when the Device stayed as it was, the trial Confirmed
//! as the clock moves on, or given up when the Device app crashes.
//!
//! The faults, each at every position over one update from the Begin to the
//! first start after its Confirm or give-up (a clean run counts them):
//!
//! - the n-th write of the boot environment, cut by a power loss before it,
//!   torn during it (U-Boot boots its default environment), or after it
//!   ([`EnvCut`]); from then on no write reaches the boot environment or the
//!   history until the next boot, as nothing does once the power is gone;
//! - the n-th write of the boot environment failing, the Device daemon
//!   running on;
//! - the n-th save of the history failing, the Device daemon running on
//!   (the history file's temporary file is a folder for that save);
//! - the power lost while the package streams into the inactive Slot.
//!
//! What every case checks: a booted Slot holds the old TinyThing OS or the
//! whole new one; one holding the new package the history did not Confirm
//! is never kept (no trial, fresh tries); the booted Slot's partitions are
//! never written; a good package ends Confirmed in its Slot (or, after a
//! power loss tore the switch before it was written, fell back as a reset,
//! not a failure) and is never refused as failed before; a bad one is given
//! up and the old Slot boots; and the end stays as it is over reboots.
//!
//! A bad TinyThing OS's Device app starts once the Device daemon's start
//! has run, and crashes then: the start's save (Trial) and the give-up's
//! follow each other with no write of the boot environment between them, and
//! this way each one is a position of its own.
//!
//! Each case runs on its own Device daemon, with the clock kept still only
//! for that case; the sweeps are split per lifecycle, Slot and fault so that
//! the test harness runs them side by side. A Device daemon stopped at a
//! write without a power loss (systemd restarting it, the Device running on)
//! is left to the crash-point sweep of the pure core (`os_update::sequences`).

use super::*;
use device_daemon::DEVICE_DAEMON_VERSION;
use device_daemon::os_update::SlotPart;
use os_package::OsPackage;
use protocol::{FallbackReason, RefusedReason};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use test_support::{
    BUILTIN_APP, EnvCut, LogCapture, StandIn, advance_and_settle, capture_logs, keep_clock_still,
    start_device_daemon_with_os_updates,
};

/// What the TinyThing OS of the package does once it boots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    /// Its Device app runs and draws: Confirmed.
    Good,
    /// Its Device app crashes at start: given up.
    Bad,
}

/// What goes wrong at position n.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// The n-th write of the boot environment ends as [`EnvCut`] says.
    Env(EnvCut),
    /// The n-th save of the history fails once.
    SaveFails,
    /// The power goes while the package streams in (one position).
    PowerLostStreaming,
}

/// Sweeps `fault` over every position of an update of `lifecycle` from the
/// Device booted on `from`.
async fn sweep(lifecycle: Lifecycle, from: Slot, fault: Fault) {
    let positions = match fault {
        Fault::Env(_) => clean_run(lifecycle, from).await.env_writes,
        Fault::SaveFails => clean_run(lifecycle, from).await.saves,
        Fault::PowerLostStreaming => 1,
    };
    if fault != Fault::PowerLostStreaming {
        assert!(
            positions >= 3,
            "{lifecycle:?} from {from}: {positions} positions"
        );
    }
    let mut reset = 0;
    for at in 0..positions {
        if run_case(lifecycle, from, (fault, at)).await == End::Reset {
            reset += 1;
        }
    }
    // Only a power loss can tear the switch before it is written.
    if !matches!(fault, Fault::Env(EnvCut::Torn | EnvCut::PowerLostBefore)) {
        assert_eq!(reset, 0, "{lifecycle:?} from {from} {fault:?}");
    }
}

/// How many writes and saves an update takes with nothing going wrong.
struct Counted {
    env_writes: usize,
    saves: usize,
}

async fn clean_run(lifecycle: Lifecycle, from: Slot) -> Counted {
    let _still = keep_clock_still();
    let mut case = Case::new(lifecycle, from, None).await;
    let first_write = case.daemon.boot().env_write_attempts();
    let end = case.run().await;
    let counted = Counted {
        env_writes: case.daemon.boot().env_write_attempts() - first_write,
        saves: case.history.saves(),
    };
    case.check_end(end).await;
    assert_eq!(
        end,
        match lifecycle {
            Lifecycle::Good => End::Confirmed,
            Lifecycle::Bad => End::GivenUp,
        }
    );
    counted
}

/// Runs one update with `fault` at its position, and checks its end.
async fn run_case(lifecycle: Lifecycle, from: Slot, fault: (Fault, usize)) -> End {
    let _still = keep_clock_still();
    let logs = capture_logs("error");
    let mut case = Case::new(lifecycle, from, Some(fault)).await;
    let end = match fault.0 {
        Fault::Env(EnvCut::Fails) | Fault::SaveFails => {
            let history = Arc::clone(&case.history);
            tokio::select! {
                end = case.run() => end,
                never = serve_retries(&logs, &history) => match never {},
            }
        }
        _ => case.run().await,
    };
    match fault.0 {
        Fault::Env(_) => assert!(
            case.daemon.boot().env_write_cut().is_some(),
            "the write was never cut: {}",
            case.context()
        ),
        Fault::SaveFails => assert!(
            case.history.failed(),
            "the save never failed: {}",
            case.context()
        ),
        Fault::PowerLostStreaming => assert!(
            case.streaming_cut,
            "the power never went while streaming: {}",
            case.context()
        ),
    }
    case.check_end(end).await;
    end
}

/// Moves the clock on by the wait of every retry the Device daemon logs, so
/// the step that failed is taken again; lets the history's save through
/// before.
async fn serve_retries(logs: &LogCapture, history: &HistoryFaults) -> std::convert::Infallible {
    let mut served = 0;
    loop {
        real_sleep(5).await;
        let text = logs.text();
        let waits: Vec<u64> = text
            .lines()
            .filter(|line| line.contains("trying again"))
            .map(retry_wait)
            .collect();
        for &wait in &waits[served..] {
            history.retried();
            advance_and_settle(Duration::from_secs(wait)).await;
        }
        served = waits.len();
    }
}

/// The seconds `wait=1s` names in a retry's log line.
fn retry_wait(line: &str) -> u64 {
    line.split_once("wait=")
        .and_then(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|seconds| seconds.parse().ok())
        .unwrap_or(1)
}

/// Waits in real time, the clock kept still.
async fn real_sleep(millis: u64) {
    tokio::task::spawn_blocking(move || std::thread::sleep(Duration::from_millis(millis)))
        .await
        .unwrap();
}

/// Where an update ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// Its Slot Confirmed and kept.
    Confirmed,
    /// Given up (or fallen back after three boots): the old Slot kept.
    GivenUp,
    /// The switch torn before it was written: the old Slot kept, the
    /// package not counted failed.
    Reset,
}

/// The history's `state` file seen from outside: its saves counted, and one
/// of them failed, or all of them while the Device has no power, by a folder
/// where `write_replacing` creates its temporary file (`state.new`).
#[derive(Debug)]
struct HistoryFaults {
    folder: PathBuf,
    state: Mutex<Saves>,
}

#[derive(Debug, Default)]
struct Saves {
    /// The `state` file when last looked at.
    last: Option<Vec<u8>>,
    /// How many saves were seen.
    saves: usize,
    /// The save to fail, counted from 0.
    fail: Option<usize>,
    /// Saves fail now.
    blocked: bool,
    /// The save to fail did.
    failed: bool,
}

impl HistoryFaults {
    fn new(folder: PathBuf, fail: Option<usize>) -> Self {
        let last = std::fs::read(folder.join("state")).ok();
        Self {
            folder,
            state: Mutex::new(Saves {
                last,
                fail,
                ..Saves::default()
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, Saves> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts a save if the `state` file changed since the last look (a save
    /// always changes it), and has the next one fail if it is the one to.
    /// Called at every write of the boot environment and at the test's own
    /// steps, so no two saves pass between two looks.
    fn look(&self) {
        let mut state = self.state();
        let now = std::fs::read(self.folder.join("state")).ok();
        if now != state.last {
            state.saves += 1;
            state.last = now;
        }
        if state.fail == Some(state.saves) && !state.blocked && !state.failed {
            self.block();
            state.blocked = true;
        }
    }

    fn saves(&self) -> usize {
        self.look();
        self.state().saves
    }

    fn failed(&self) -> bool {
        self.state().failed
    }

    /// A step failed and is taken again: the save blocked goes through then.
    fn retried(&self) {
        let mut state = self.state();
        if state.blocked && state.fail.is_some() {
            self.unblock();
            state.blocked = false;
            state.failed = true;
        }
    }

    /// The power went: no save reaches the storage until it is back.
    fn power_lost(&self) {
        let mut state = self.state();
        if !state.blocked {
            self.block();
            state.blocked = true;
        }
    }

    /// The power is back (the Device daemon stopped).
    fn power_back(&self) {
        let mut state = self.state();
        if state.blocked && state.fail.is_none() {
            self.unblock();
            state.blocked = false;
        }
    }

    fn block(&self) {
        std::fs::create_dir_all(&self.folder).unwrap();
        let temporary = self.folder.join("state.new");
        let _ = std::fs::remove_file(&temporary);
        std::fs::create_dir(&temporary).unwrap();
    }

    fn unblock(&self) {
        std::fs::remove_dir(self.folder.join("state.new")).unwrap();
    }
}

/// What the driver does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// The Device daemon started: wait until its start has run.
    Settle,
    /// Look at the status: `started` right after a start.
    Decide {
        started: bool,
    },
    Install,
    Trial,
    /// A reboot is due: wait until the Device daemon asks for it.
    AwaitReboot,
    Reboot,
}

/// One update of the package, on a Device daemon of its own.
struct Case {
    daemon: AppUpdateDaemon,
    lifecycle: Lifecycle,
    from: Slot,
    fault: Option<(Fault, usize)>,
    package: OsPackage,
    os: PackageIdentity,
    history: Arc<HistoryFaults>,
    /// The reboots asked for that were taken.
    reboots: usize,
    /// The Device app's links before the last reboot.
    links: usize,
    /// The booted Slot's partitions at its boot.
    booted: (Slot, Vec<u8>, Vec<u8>),
    /// The power went while the package streamed in.
    streaming_cut: bool,
    /// The bad TinyThing OS booted: its Device app starts, and crashes,
    /// once the start has run.
    crash_pending: bool,
    /// What happened, for the failure messages.
    trace: String,
}

impl Case {
    /// A Device Flashed and booted on `from`, whose boot environment names
    /// it and whose Device daemon has kept it, and `fault` armed.
    async fn new(lifecycle: Lifecycle, from: Slot, fault: Option<(Fault, usize)>) -> Self {
        let boot = FakeBoot::flashed();
        boot.set(&[("slot_active", letter(from))]);
        assert_eq!(boot.reboot(), from);
        let daemon = start_device_daemon_with_os_updates(boot).await;
        let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
        let fail_save = match fault {
            Some((Fault::SaveFails, at)) => Some(at),
            _ => None,
        };
        let history = Arc::new(HistoryFaults::new(
            daemon.os_history_folder().to_owned(),
            fail_save,
        ));
        let boot = daemon.boot().clone();
        let cut = match fault {
            Some((Fault::Env(cut), at)) => {
                let attempt = boot.env_write_attempts() + at;
                boot.cut_env_write(attempt, cut);
                Some((attempt, cut))
            }
            _ => None,
        };
        let hook = Arc::clone(&history);
        boot.on_env_write(move |attempt| match cut {
            Some((at, cut)) if at == attempt && cut != EnvCut::Fails => hook.power_lost(),
            _ => hook.look(),
        });
        let booted = snapshot(&boot, from);
        Self {
            os: os_identity(&package),
            reboots: daemon.rebooter().reboots(),
            links: daemon.supervisor().links(),
            daemon,
            lifecycle,
            from,
            fault,
            package,
            history,
            booted,
            streaming_cut: false,
            crash_pending: false,
            trace: String::new(),
        }
    }

    fn boot(&self) -> &FakeBoot {
        self.daemon.boot()
    }

    fn context(&self) -> String {
        format!(
            "{:?} from {} {:?}: {}; env {:?}",
            self.lifecycle,
            self.from,
            self.fault,
            self.trace,
            self.boot().env()
        )
    }

    fn note(&mut self, what: impl std::fmt::Display) {
        let _ = write!(self.trace, "{what}, ");
    }

    fn reboot_asked(&self) -> bool {
        self.daemon.rebooter().reboots() > self.reboots
    }

    /// Drives the update from a Device daemon that has started and kept its
    /// Slot to the first start that keeps a Slot after it.
    async fn run(&mut self) -> End {
        let mut next = Next::Decide { started: false };
        let mut installs = 0;
        for _ in 0..40 {
            next = match next {
                Next::Reboot => {
                    self.reboot().await;
                    Next::Settle
                }
                Next::Settle => {
                    if self.settle().await {
                        self.check_start().await;
                        Next::Decide { started: true }
                    } else {
                        self.note("power lost at start");
                        Next::Reboot
                    }
                }
                Next::Decide { started } => {
                    if self.boot().power_lost() || self.reboot_asked() {
                        Next::Reboot
                    } else {
                        let status = status_now(self.daemon.tray_address()).await;
                        self.note(format_args!("{:?}", status.os_update));
                        match status.os_update {
                            OsUpdateState::Trial { .. } => Next::Trial,
                            OsUpdateState::Installed { .. } => Next::AwaitReboot,
                            OsUpdateState::Confirmed { os }
                            | OsUpdateState::FellBack { os, .. }
                                if os == self.os =>
                            {
                                let env = self.boot().env().unwrap();
                                if env["slot_active"] != letter(self.boot().booted()) {
                                    Next::AwaitReboot
                                } else if started {
                                    return self.ended(status.os_update);
                                } else {
                                    Next::Reboot
                                }
                            }
                            _ => {
                                installs += 1;
                                assert!(installs <= 4, "sent 4 times: {}", self.context());
                                Next::Install
                            }
                        }
                    }
                }
                Next::Install => self.install().await,
                Next::Trial => self.trial().await,
                Next::AwaitReboot => {
                    let boot = self.boot().clone();
                    let rebooter = self.daemon.rebooter();
                    let reboots = self.reboots;
                    wait_until(|| boot.power_lost() || rebooter.reboots() > reboots).await;
                    Next::Reboot
                }
            };
        }
        panic!("no end after 40 steps: {}", self.context());
    }

    fn ended(&self, outcome: OsUpdateState) -> End {
        match outcome {
            OsUpdateState::Confirmed { .. } => End::Confirmed,
            OsUpdateState::FellBack {
                reason: FallbackReason::BootEnvReset,
                ..
            } => End::Reset,
            _ => End::GivenUp,
        }
    }

    /// Sends the package, and waits until the Device daemon has switched
    /// and asked for its reboot, refused it, or lost its power.
    async fn install(&mut self) -> Next {
        self.history.look();
        let address = self.daemon.tray_address();
        let mut client = ChannelClient::connect(address).await;
        let before = client.status().await.begins;
        if matches!(self.fault, Some((Fault::PowerLostStreaming, _))) && !self.streaming_cut {
            self.note("streaming");
            return self.lose_power_streaming(client).await;
        }
        self.note("install");
        client.send_os(&self.package).await;
        // Read on this connection: a Tray app connecting replaces it.
        let boot = self.boot().clone();
        let rebooter = self.daemon.rebooter();
        let reboots = self.reboots;
        let answered = tokio::select! {
            status = client.status_where(|status| {
                status.begins > before
                    && matches!(
                        status.os_update,
                        OsUpdateState::Installed { .. } | OsUpdateState::Refused { .. }
                    )
            }) => Some(status.os_update),
            () = wait_until(|| boot.power_lost() || rebooter.reboots() > reboots) => None,
        };
        match answered {
            Some(refused @ OsUpdateState::Refused { .. }) => {
                self.note(format_args!("{refused:?}"));
                Next::Decide { started: false }
            }
            _ => {
                wait_until(|| boot.power_lost() || rebooter.reboots() > reboots).await;
                Next::Reboot
            }
        }
    }

    /// Sends the head and the first chunk, and the power goes once some of
    /// it is in the inactive Slot.
    async fn lose_power_streaming(&mut self, mut client: ChannelClient) -> Next {
        let root = self
            .boot()
            .partition(SlotPart::Root, other(self.boot().booted()));
        let before = std::fs::read(&root).unwrap();
        client.send(begin_os(&self.package)).await;
        let first = chunks(self.package.payload()).next().unwrap();
        client.send(first).await;
        wait_until(|| std::fs::read(&root).unwrap() != before).await;
        self.history.power_lost();
        self.boot().lose_power();
        self.streaming_cut = true;
        drop(client);
        Next::Reboot
    }

    /// Moves the clock on a second at a time until the trial ends:
    /// Confirmed, given up, or the power lost.
    async fn trial(&mut self) -> Next {
        self.note("trial");
        for second in 0..120 {
            if self.boot().power_lost() || self.reboot_asked() {
                return Next::Reboot;
            }
            if second >= 29 && confirmed(&status_now(self.daemon.tray_address()).await) {
                // Ends at the start after it.
                return Next::Reboot;
            }
            seconds_pass(1).await;
        }
        panic!("the trial never ended: {}", self.context());
    }

    /// Powers the Device off and on: the Device app that starts is the one
    /// of the TinyThing OS in the Slot U-Boot picks. The bad one's starts
    /// late ([`settle`](Self::settle)).
    async fn reboot(&mut self) {
        self.check_booted_unwritten();
        self.links = self.daemon.supervisor().links();
        self.daemon.power_off().await;
        // A step of the Device daemon stopped may still end on its thread.
        real_sleep(10).await;
        self.history.power_back();
        self.history.look();
        let next = self.boot().next_boot();
        self.crash_pending = self.lifecycle == Lifecycle::Bad && self.holds_new(next);
        let stand_in = if self.crash_pending {
            StandIn::Hangs
        } else {
            StandIn::Good(DEVICE_DAEMON_VERSION)
        };
        self.daemon.supervisor().script(BUILTIN_APP, stand_in);
        if self.holds_new(next) {
            self.boot().set_os_version(next, &NEW_OS.to_string());
        }
        let booted = self.daemon.power_on().await;
        assert_eq!(booted, next);
        self.note(format_args!("boot {booted}"));
        self.booted = snapshot(self.boot(), booted);
        self.reboots = self.daemon.rebooter().reboots();
    }

    /// Waits until the start has run and the Device app has linked; `false`
    /// when the power went first. A bad TinyThing OS's Device app starts
    /// only then, and crashes: the start's save and the give-up's have no
    /// write of the boot environment between them, so this is where the
    /// sweep of the saves can fail the give-up's.
    async fn settle(&mut self) -> bool {
        let boot = self.boot().clone();
        let ready = tokio::select! {
            () = self.daemon.ready() => true,
            () = wait_until(|| boot.power_lost()) => false,
        };
        if !ready || boot.power_lost() {
            return false;
        }
        if self.daemon.app_reconnects() {
            self.daemon.supervisor().linked_after(self.links).await;
        }
        self.history.look();
        if std::mem::take(&mut self.crash_pending) {
            let supervisor = self.daemon.supervisor();
            supervisor.script(BUILTIN_APP, StandIn::CrashesOnStart(DEVICE_DAEMON_VERSION));
            supervisor.start();
        }
        true
    }

    /// What every start must leave: the booted Slot holds a whole TinyThing
    /// OS, and one holding the new package that is not Confirmed is not
    /// kept.
    async fn check_start(&self) {
        let booted = self.boot().booted();
        assert!(
            self.holds_old(booted) || self.holds_new(booted),
            "booted a Slot that holds neither OS: {}",
            self.context()
        );
        if !self.holds_new(booted) {
            return;
        }
        let status = status_now(self.daemon.tray_address()).await;
        if status.os_update == (OsUpdateState::Confirmed { os: self.os }) {
            return;
        }
        let Some(env) = self.boot().env() else {
            return;
        };
        let kept = env.get("slot_active").map(String::as_str) == Some(letter(booted))
            && !env.contains_key("tt_trial");
        assert!(
            !kept,
            "an OS not Confirmed kept ({:?}): {}",
            status.os_update,
            self.context()
        );
    }

    /// The booted Slot's partitions are as they were at its boot.
    fn check_booted_unwritten(&self) {
        let (slot, boot, root) = &self.booted;
        assert!(
            partition(self.boot(), SlotPart::Boot, *slot) == *boot
                && partition(self.boot(), SlotPart::Root, *slot) == *root,
            "the booted Slot {slot} was written: {}",
            self.context()
        );
    }

    /// Checks the end, that it stays over reboots, and how a Begin of the
    /// package is answered then.
    async fn check_end(&mut self, end: End) {
        let booted = self.boot().booted();
        let status = status_now(self.daemon.tray_address()).await;
        let context = self.context();
        match (self.lifecycle, end) {
            (Lifecycle::Good, End::Confirmed) => {
                assert!(self.holds_new(booted), "{context}");
                assert_eq!(
                    status.os_update,
                    OsUpdateState::Confirmed { os: self.os },
                    "{context}"
                );
            }
            (Lifecycle::Good, End::Reset) | (Lifecycle::Bad, End::Reset | End::GivenUp) => {
                assert!(self.holds_old(booted), "{context}");
                assert!(
                    matches!(status.os_update, OsUpdateState::FellBack { os, .. } if os == self.os),
                    "{context}"
                );
            }
            (Lifecycle::Good, End::GivenUp) => panic!("a good OS given up: {context}"),
            (Lifecycle::Bad, End::Confirmed) => panic!("a bad OS Confirmed: {context}"),
        }
        for _ in 0..2 {
            let env = self.boot().env().unwrap();
            let me = letter(booted);
            assert_eq!(env["slot_active"], me, "{context}");
            assert!(!env.contains_key("tt_trial"), "{context}");
            assert_eq!(env[&format!("slot_{me}_tries")], "3", "{context}");
            self.reboot().await;
            assert!(self.settle().await, "{context}");
            self.check_start().await;
            assert_eq!(self.boot().booted(), booted, "{context}");
            let again = status_now(self.daemon.tray_address()).await;
            assert_eq!(again.os_update, status.os_update, "{context}");
        }
        assert!(!self.reboot_asked(), "{context}");

        let mut client = ChannelClient::connect(self.daemon.tray_address()).await;
        let before = client.status().await;
        client.send(begin_os(&self.package)).await;
        let answer = client.answer(before.begins).await.os_update;
        let failed_before = OsUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            os: Some(self.os),
        };
        if end == End::GivenUp {
            assert_eq!(answer, failed_before, "{context}");
        } else {
            assert_ne!(answer, failed_before, "a good OS counted failed: {context}");
        }
        drop(client);
        self.check_booted_unwritten();
    }

    /// Whether `slot` holds the whole package.
    fn holds_new(&self, slot: Slot) -> bool {
        partition(self.boot(), SlotPart::Boot, slot) == boot_partition_holding(&boot_image())
            && partition(self.boot(), SlotPart::Root, slot).starts_with(&root_image())
    }

    /// Whether `slot` holds the TinyThing OS a Flash wrote (zeros here).
    fn holds_old(&self, slot: Slot) -> bool {
        [SlotPart::Boot, SlotPart::Root]
            .into_iter()
            .all(|part| partition(self.boot(), part, slot).iter().all(|&b| b == 0))
    }
}

fn snapshot(boot: &FakeBoot, slot: Slot) -> (Slot, Vec<u8>, Vec<u8>) {
    (
        slot,
        partition(boot, SlotPart::Boot, slot),
        partition(boot, SlotPart::Root, slot),
    )
}

fn letter(slot: Slot) -> &'static str {
    match slot {
        Slot::A => "a",
        Slot::B => "b",
    }
}

fn other(slot: Slot) -> Slot {
    match slot {
        Slot::A => Slot::B,
        Slot::B => Slot::A,
    }
}

/// The sweeps of one lifecycle from one Slot, one test per fault.
macro_rules! sweeps {
    ($name:ident, $lifecycle:expr, $from:expr) => {
        mod $name {
            use super::*;

            #[tokio::test(start_paused = true)]
            async fn power_lost_before_each_boot_env_write() {
                sweep($lifecycle, $from, Fault::Env(EnvCut::PowerLostBefore)).await;
            }

            #[tokio::test(start_paused = true)]
            async fn power_lost_during_each_boot_env_write() {
                sweep($lifecycle, $from, Fault::Env(EnvCut::Torn)).await;
            }

            #[tokio::test(start_paused = true)]
            async fn power_lost_after_each_boot_env_write() {
                sweep($lifecycle, $from, Fault::Env(EnvCut::PowerLostAfter)).await;
            }

            #[tokio::test(start_paused = true)]
            async fn each_boot_env_write_failing() {
                sweep($lifecycle, $from, Fault::Env(EnvCut::Fails)).await;
            }

            #[tokio::test(start_paused = true)]
            async fn each_history_save_failing() {
                sweep($lifecycle, $from, Fault::SaveFails).await;
            }

            #[tokio::test(start_paused = true)]
            async fn power_lost_while_the_package_streams_in() {
                sweep($lifecycle, $from, Fault::PowerLostStreaming).await;
            }
        }
    };
}

// Into Slot B: a boot environment torn by the switch boots the old Slot A.
sweeps!(good_into_b, Lifecycle::Good, Slot::A);
sweeps!(bad_into_b, Lifecycle::Bad, Slot::A);
// Into Slot A: a boot environment torn by the switch boots the new Slot A,
// whose trial the start puts back.
sweeps!(good_into_a, Lifecycle::Good, Slot::B);
sweeps!(bad_into_a, Lifecycle::Bad, Slot::B);
