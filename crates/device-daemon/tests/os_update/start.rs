//! What every start of the Device daemon makes of the boot: a boot
//! environment reset on the way to the new OS (each direction), a Flash that
//! leaves a stale history behind, a reboot still pending, a Begin sent while
//! the start runs, the boot decided while App updates still start, and the
//! status it publishes.

use super::busy::{NEW_APP, NEW_APP_VERSION, send_app};
use super::*;
use protocol::{
    AppUpdateState, ArtworkId, DeviceStatus, FallbackReason, ImageKind, NowPlaying, OsIdentity,
    PlaybackState, RefusedReason,
};
use test_support::{FLASHED_VERSION, StandIn, keep_clock_still};

/// A Device Flashed and booted from Slot B (U-Boot told so), with its
/// Device daemon started: an update goes into Slot A, the one U-Boot boots
/// from a reset boot environment.
async fn daemon_on_slot_b() -> AppUpdateDaemon {
    let boot = FakeBoot::flashed();
    boot.set(&[("slot_active", "b")]);
    assert_eq!(boot.reboot(), Slot::B);
    start_device_daemon_with_os_updates(boot).await
}

fn flashed_os() -> Option<OsIdentity> {
    Some(OsIdentity {
        version: FLASHED_VERSION.parse().unwrap(),
        sha256: None,
        image: ImageKind::NotStated,
    })
}

/// A power loss tore the switch to Slot B's write of `uboot.env`: U-Boot
/// boots its defaults (Slot A, the old OS), which is kept; the package is not
/// counted as failed, and may be sent again.
#[tokio::test(start_paused = true)]
async fn a_reset_back_to_the_old_slot_falls_back_as_a_reset_and_the_package_may_come_again() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (package, os, _) = update(&daemon).await;
    daemon.boot().damage_env();

    assert_eq!(daemon.reboot().await, Slot::A);

    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    assert_eq!(
        before.os_update,
        OsUpdateState::FellBack {
            os,
            reason: FallbackReason::Interrupted
        }
    );
    assert_eq!(before.os, flashed_os());
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "a");
    assert_eq!(env["slot_a_tries"], "3");
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(before.begins).await.os_update,
        OsUpdateState::Receiving
    );
}

/// Updated from Slot B into Slot A, the boot environment reset before the
/// reboot: U-Boot's defaults boot Slot A, the new OS, without a trial. The
/// Device daemon reads Slot A back, finds the package, and puts its trial
/// back: nothing unconfirmed is kept.
#[tokio::test(start_paused = true)]
async fn a_reset_into_the_new_slot_puts_its_trial_back_once_it_reads_back_as_the_package() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_b().await;
    let (_, os, target) = update(&daemon).await;
    assert_eq!(target, Slot::A);
    daemon.boot().damage_env();

    assert_eq!(daemon.reboot().await, Slot::A);

    let status = status_now(daemon.tray_address()).await;
    assert_eq!(status.os_update, OsUpdateState::Trial { os });
    assert_eq!(
        status.os,
        Some(OsIdentity {
            version: NEW_OS,
            sha256: Some(os.sha256),
            image: ImageKind::NotStated,
        })
    );
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "a");
    assert_eq!(env["tt_trial"], "a");
    seconds_pass(31).await;
    let kept = status_soon(daemon.tray_address(), confirmed).await;
    assert_eq!(kept.os_update, OsUpdateState::Confirmed { os });
    assert!(!daemon.boot().env().unwrap().contains_key("tt_trial"));
}

/// A Flash resets the boot environment and writes both Slots, but leaves the
/// history on the data partition: the Slot the history says holds an
/// unconfirmed package now holds the Flashed OS, which is kept, not put on
/// trial under the package's name.
#[tokio::test(start_paused = true)]
async fn a_stale_history_after_a_flash_is_no_trial_and_no_outcome() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_b().await;
    let (_, _, target) = update(&daemon).await;
    assert_eq!(target, Slot::A);

    assert_eq!(daemon.boot().flash(), Slot::A);
    daemon.restart().await;

    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let status = client.status().await;
    assert_eq!(status.os_update, OsUpdateState::Idle);
    assert_eq!(status.slot, Some(Slot::A));
    assert_eq!(status.os, flashed_os());
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "a");
    assert_eq!(env["slot_a_tries"], "3");
    assert!(!env.contains_key("tt_trial"));
    // Kept, so a package may begin.
    let package = daemon.os_package(SoftwareVersion::new(0, 3, 0), &boot_image(), &root_image());
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(status.begins).await.os_update,
        OsUpdateState::Receiving
    );
}

#[tokio::test(start_paused = true)]
async fn a_begin_during_a_trial_is_refused_as_busy_behind_the_trial() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (_, os, _) = update(&daemon).await;
    daemon.reboot().await;
    let other = daemon.os_package(SoftwareVersion::new(0, 3, 0), &boot_image(), &root_image());
    let slot_a = partitions(daemon.boot());
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;

    client.send(begin_os(&other)).await;

    let answer = client.answer(before.begins).await;
    assert_eq!(answer.os_update, OsUpdateState::Trial { os });
    assert_eq!(partitions(daemon.boot()), slot_a);
}

/// Stopped between the switch and the reboot (the reboot did not happen): the
/// next start reboots, and a Begin meanwhile is refused as busy behind the
/// package waiting for it.
#[tokio::test(start_paused = true)]
async fn a_reboot_still_pending_at_start_reboots_and_refuses_a_begin() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (package, os, _) = update(&daemon).await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(before.begins).await.os_update,
        OsUpdateState::Installed { os }
    );
    drop(client);

    daemon.restart().await;

    wait_until(|| daemon.rebooter().reboots() == 2).await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    assert_eq!(before.os_update, OsUpdateState::Installed { os });
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(before.begins).await.os_update,
        OsUpdateState::Installed { os }
    );
    assert_eq!(daemon.boot().reboot(), Slot::B);
}

/// A Begin sent while the start runs (here held at its read of the boot
/// environment) is answered Busy at once, which a Tray app takes as "try
/// again later", and the session goes on serving meanwhile: a Now Playing
/// whose Artwork the Device lacks is asked for at once.
#[tokio::test(start_paused = true)]
async fn a_begin_during_the_start_is_busy_at_once_and_the_session_goes_on() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let held = daemon.boot().hold_env_reads();
    daemon.reboot_unready().await;
    let mut session = Session::connect(daemon.tray_address()).await;
    let before = session.status().await;
    assert_eq!(before.os, None);

    session.send(TrayMessage::Update(begin_os(&package))).await;
    let answer = session
        .status_where(|status| status.begins > before.begins)
        .await;
    assert_eq!(
        answer.os_update,
        OsUpdateState::Refused {
            reason: RefusedReason::Busy,
            os: None,
        }
    );
    assert_eq!(answer.os, None);
    session
        .send(TrayMessage::NowPlaying(Some(NowPlaying {
            title: "Teardrop".to_owned(),
            artist: "Massive Attack".to_owned(),
            playback: PlaybackState::Playing,
            artwork: Some(ArtworkId(7)),
            progress: None,
        })))
        .await;
    assert_eq!(session.asked_for_artwork().await, ArtworkId(7));

    // Sent again once the start ran, it begins.
    drop(held);
    daemon.ready().await;
    let decided = session.status_where(|status| status.os.is_some()).await;
    assert_eq!(decided.os_update, OsUpdateState::Idle);
    session.send(TrayMessage::Update(begin_os(&package))).await;
    assert_eq!(
        session
            .status_where(|status| status.begins > decided.begins)
            .await
            .os_update,
        OsUpdateState::Receiving
    );
}

/// The boot is decided whatever App updates do at start: here their start
/// waits on a Device app restart that does not go through (a `systemctl`
/// held), and the kept Slot gets its fresh tries all the same.
#[tokio::test(start_paused = true)]
async fn a_kept_slot_gets_fresh_tries_while_app_updates_still_start() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    // A Device app on trial: the next start resumes it, with a restart.
    let app = daemon.package(NEW_APP, NEW_APP_VERSION);
    daemon
        .supervisor()
        .script(NEW_APP, StandIn::Good(NEW_APP_VERSION));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    send_app(&mut client, &app).await;
    client
        .status_where(|status| matches!(status.app_update, AppUpdateState::Trial { .. }))
        .await;
    drop(client);
    let _restarts = daemon.supervisor().hold_restarts();

    daemon.reboot_unready().await;

    wait_until(|| {
        daemon
            .boot()
            .env()
            .is_some_and(|env| env.get("slot_a_tries").map(String::as_str) == Some("3"))
    })
    .await;
    let status = status_now(daemon.tray_address()).await;
    assert_eq!(status.os_update, OsUpdateState::Idle);
    assert_eq!(status.slot, Some(Slot::A));
}

/// A Tray app sends nothing while the status names no OS, and takes Idle for
/// a Device with no update under way: after a reboot into a trial, the first
/// status that names the OS shows the trial already.
#[tokio::test(start_paused = true)]
async fn the_first_status_naming_the_os_after_a_reboot_shows_its_trial() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (_, os, _) = update(&daemon).await;
    let held = daemon.boot().hold_env_reads();
    daemon.reboot_unready().await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let first = client.status().await;
    assert_eq!(first.os, None);

    drop(held);

    let named = client.status_where(|status| status.os.is_some()).await;
    assert_eq!(named.os_update, OsUpdateState::Trial { os });
    assert_eq!(named.slot, Some(Slot::B));
    assert_eq!(
        named.os,
        Some(OsIdentity {
            version: NEW_OS,
            sha256: Some(os.sha256),
            image: ImageKind::NotStated,
        })
    );
}

/// The status names the image kind the booted Slot's os-release states in
/// `VARIANT_ID`; an os-release without one, or with a kind this Device daemon
/// does not know, states none.
#[tokio::test(start_paused = true)]
async fn the_status_names_the_image_kind_the_booted_os_release_states() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let image = |status: UpdateStatus| status.os.map(|os| os.image);
    assert_eq!(
        image(status_now(daemon.tray_address()).await),
        Some(ImageKind::NotStated)
    );

    for (variant, kind) in [
        (Some("dev"), ImageKind::Dev),
        (Some("release"), ImageKind::Release),
        (Some("beta"), ImageKind::NotStated),
        (None, ImageKind::NotStated),
    ] {
        daemon.boot().set_os_variant(Slot::A, variant);
        assert_eq!(daemon.reboot().await, Slot::A);

        assert_eq!(
            image(status_now(daemon.tray_address()).await),
            Some(kind),
            "{variant:?}"
        );
    }
}

/// A Tray app at the Device daemon's protocol version: a session.
struct Session {
    reader: MessageReader<OwnedReadHalf, DeviceMessage>,
    writer: MessageWriter<OwnedWriteHalf, TrayMessage>,
}

impl Session {
    async fn connect(address: SocketAddr) -> Self {
        let (read, write) = TcpStream::connect(address).await.unwrap().into_split();
        let mut reader = MessageReader::new(read);
        let mut writer = MessageWriter::new(write);
        Handshake::current(SoftwareVersion::new(0, 1, 0))
            .exchange(&mut reader, &mut writer)
            .await
            .unwrap();
        Self { reader, writer }
    }

    async fn send(&mut self, message: TrayMessage) {
        self.writer.send(&message).await.unwrap();
    }

    /// The next message the Device daemon sends, other than a heartbeat.
    async fn next(&mut self) -> DeviceMessage {
        loop {
            let message = tokio::time::timeout(PATIENCE, self.reader.recv())
                .await
                .expect("nothing from the Device daemon")
                .unwrap()
                .expect("the Device daemon closed the session");
            if message != DeviceMessage::Heartbeat {
                return message;
            }
        }
    }

    /// The next Device status's update fields.
    async fn status(&mut self) -> UpdateStatus {
        loop {
            if let DeviceMessage::Status(DeviceStatus { update, .. }) = self.next().await {
                return update;
            }
        }
    }

    async fn status_where(&mut self, wanted: impl Fn(&UpdateStatus) -> bool) -> UpdateStatus {
        loop {
            let status = self.status().await;
            if wanted(&status) {
                return status;
            }
        }
    }

    /// The next Artwork the Device daemon asks for.
    async fn asked_for_artwork(&mut self) -> ArtworkId {
        loop {
            if let DeviceMessage::MissingArtwork(id) = self.next().await {
                return id;
            }
        }
    }
}
