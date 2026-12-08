//! The update channel (ADR-0009): the small protocol for Device updates that
//! still works after a protocol version mismatch. Its encoding is frozen, so
//! the bytes are pinned here: a test that fails here means a Device in the
//! field could no longer be updated.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use protocol::{
    AppUpdateState, DeviceMessage, DeviceUpdateMessage, Exchanged, FallbackReason, Handshake,
    HandshakeError, ImageKind, MAX_PACKAGE_HEAD, MAX_UPDATE_CHUNK, MessageReader, MessageWriter,
    MismatchedPeer, OsIdentity, OsUpdateState, PROTOCOL_VERSION, PackageHead, PackageIdentity,
    ProtocolVersion, RefusedReason, RollbackReason, Sha256Hash, Slot, SoftwareVersion, TrayMessage,
    TrayUpdateMessage, UPDATE_CHANNEL_VERSION, UpdateChannelVersion, UpdateChunk, UpdatePart,
    UpdateStatus,
};
use tokio::io::{AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};

/// The postcard bytes of a `Vec<u8>` of `len` bytes: a varint length, then
/// the bytes. Built by hand, so a reader's check is tested without the
/// writer's.
fn byte_string(len: usize) -> Vec<u8> {
    let mut encoded = postcard::to_allocvec(&u32::try_from(len).unwrap()).unwrap();
    encoded.resize(encoded.len() + len, 0x5A);
    encoded
}

fn bytes<T: serde::Serialize>(value: &T) -> Vec<u8> {
    postcard::to_allocvec(value).unwrap()
}

/// The hash 00 01 02 .. 1F: distinct bytes, so a golden pins their order.
fn ascending() -> [u8; 32] {
    std::array::from_fn(|index| u8::try_from(index).unwrap())
}

/// `prefix`, then the 32 raw bytes of a hash of `fill`, then `suffix`.
fn with_hash(prefix: &[u8], fill: u8, suffix: &[u8]) -> Vec<u8> {
    let mut encoded = prefix.to_vec();
    encoded.extend([fill; 32]);
    encoded.extend_from_slice(suffix);
    encoded
}

#[test]
fn the_tray_apps_update_channel_messages_are_frozen() {
    let head = |bytes: Vec<u8>| PackageHead::new(bytes).unwrap();
    let part = |part| bytes(&TrayUpdateMessage::Update(part));
    assert_eq!(bytes(&TrayUpdateMessage::Heartbeat), [0]);
    assert_eq!(
        part(UpdatePart::BeginApp(head(vec![0xAA, 0xBB]))),
        [1, 0, 2, 0xAA, 0xBB]
    );
    assert_eq!(part(UpdatePart::BeginOs(head(vec![0xCC]))), [1, 1, 1, 0xCC]);
    assert_eq!(
        part(UpdatePart::Chunk(UpdateChunk::new(vec![1, 2, 3]).unwrap())),
        [1, 2, 3, 1, 2, 3]
    );
    assert_eq!(part(UpdatePart::End), [1, 3]);
    // A length of 300 is the varint [0xAC, 0x02].
    let mut long = vec![1, 0, 0xAC, 0x02];
    long.extend([0x7E; 300]);
    assert_eq!(part(UpdatePart::BeginApp(head(vec![0x7E; 300]))), long);
}

#[test]
fn a_package_head_of_exactly_64_kib_reads() {
    let mut fits = vec![1, 1];
    fits.extend(byte_string(MAX_PACKAGE_HEAD));

    let read = postcard::from_bytes::<TrayUpdateMessage>(&fits).unwrap();

    assert_eq!(
        read,
        TrayUpdateMessage::Update(UpdatePart::BeginOs(
            PackageHead::new(vec![0x5A; MAX_PACKAGE_HEAD]).unwrap()
        ))
    );
    assert_eq!(MAX_PACKAGE_HEAD, 64 * 1024);
}

#[test]
fn a_chunk_holds_at_most_64_kib() {
    assert!(UpdateChunk::new(vec![0; MAX_UPDATE_CHUNK]).is_ok());
    assert!(UpdateChunk::new(vec![0; MAX_UPDATE_CHUNK + 1]).is_err());
    assert_eq!(MAX_UPDATE_CHUNK, 64 * 1024);
}

#[test]
fn a_chunk_longer_than_64_kib_cannot_be_read() {
    let mut fits = vec![1, 2];
    fits.extend(byte_string(MAX_UPDATE_CHUNK));
    let mut too_long = vec![1, 2];
    too_long.extend(byte_string(MAX_UPDATE_CHUNK + 1));

    assert!(postcard::from_bytes::<TrayUpdateMessage>(&fits).is_ok());
    let read = postcard::from_bytes::<TrayUpdateMessage>(&too_long);
    assert!(read.is_err(), "{read:?}");
}

#[test]
fn a_package_head_longer_than_64_kib_cannot_be_read() {
    assert!(PackageHead::new(vec![0; MAX_PACKAGE_HEAD + 1]).is_err());
    let mut too_long = vec![1, 0];
    too_long.extend(byte_string(MAX_PACKAGE_HEAD + 1));

    let read = postcard::from_bytes::<TrayUpdateMessage>(&too_long);

    assert!(read.is_err(), "{read:?}");
}

#[test]
fn the_biggest_chunk_is_a_small_frame() {
    // Heartbeats go out between chunks because a chunk is small.
    let chunk = TrayUpdateMessage::Update(UpdatePart::Chunk(
        UpdateChunk::new(vec![0xFF; MAX_UPDATE_CHUNK]).unwrap(),
    ));

    assert!(postcard::to_allocvec(&chunk).unwrap().len() < 70 * 1024);
}

#[test]
fn the_device_daemons_update_channel_messages_are_frozen() {
    assert_eq!(bytes(&DeviceUpdateMessage::Heartbeat), [0]);
    assert_eq!(
        bytes(&DeviceUpdateMessage::Status(UpdateStatus::default())),
        [1, 0, 0, 0, 0, 0, 0]
    );
    // installed_app: Some, version 1.200.70000 in multi-byte varints, the
    // hash's 32 bytes in order.
    let mut expected = vec![1, 1, 1, 0xC8, 0x01, 0xF0, 0xA2, 0x04];
    expected.extend(0..32);
    // app_update: Receiving.
    expected.push(1);
    // os: Some, version 2.0.1, hash Some, a dev image (code 2).
    expected.extend([1, 2, 0, 1, 1]);
    expected.extend([0x22; 32]);
    expected.push(2);
    // slot: Some(B); os_update: Trial of 2.0.1 with its hash.
    expected.extend([1, 1, 3, 2, 0, 1]);
    expected.extend([0x22; 32]);
    // begins: 300, a varint.
    expected.extend([0xAC, 0x02]);
    assert_eq!(
        bytes(&DeviceUpdateMessage::Status(UpdateStatus {
            installed_app: Some(PackageIdentity {
                version: SoftwareVersion::new(1, 200, 70_000),
                sha256: Sha256Hash(ascending()),
            }),
            app_update: AppUpdateState::Receiving,
            os: Some(OsIdentity {
                version: SoftwareVersion::new(2, 0, 1),
                sha256: Some(Sha256Hash([0x22; 32])),
                image: ImageKind::Dev,
            }),
            slot: Some(Slot::B),
            os_update: OsUpdateState::Trial {
                os: PackageIdentity {
                    version: SoftwareVersion::new(2, 0, 1),
                    sha256: Sha256Hash([0x22; 32]),
                },
            },
            begins: 300,
        })),
        expected
    );
}

#[test]
fn the_count_of_begins_is_a_u32_at_the_end_of_the_status() {
    let status = |begins| {
        bytes(&UpdateStatus {
            begins,
            ..UpdateStatus::default()
        })
    };

    assert_eq!(status(1), [0, 0, 0, 0, 0, 1]);
    assert_eq!(
        status(u32::MAX),
        [0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F]
    );
    // One more than a u32 holds does not read.
    let too_big = [0, 0, 0, 0, 0, 0x80, 0x80, 0x80, 0x80, 0x10];
    assert!(postcard::from_bytes::<UpdateStatus>(&too_big).is_err());
}

#[test]
fn a_flashed_os_has_no_package_hash() {
    let flashed = OsIdentity {
        version: SoftwareVersion::new(1, 0, 0),
        sha256: None,
        image: ImageKind::Release,
    };

    assert_eq!(bytes(&flashed), [1, 0, 0, 0, 1]);
    assert_eq!(bytes(&Slot::A), [0]);
}

#[test]
fn every_app_update_state_is_frozen() {
    // Version 0.4.0, then the hash as 32 raw bytes.
    let new = PackageIdentity {
        version: SoftwareVersion::new(0, 4, 0),
        sha256: Sha256Hash([0x44; 32]),
    };
    assert_eq!(bytes(&new), with_hash(&[0, 4, 0], 0x44, &[]));
    assert_eq!(bytes(&AppUpdateState::Idle), [0]);
    assert_eq!(bytes(&AppUpdateState::Receiving), [1]);
    assert_eq!(
        bytes(&AppUpdateState::Trial { app: new }),
        with_hash(&[2, 0, 4, 0], 0x44, &[])
    );
    // The reason's code, then the package: None before the signature.
    assert_eq!(
        bytes(&AppUpdateState::Refused {
            reason: RefusedReason::Damaged,
            app: None,
        }),
        [3, 6, 0]
    );
    assert_eq!(
        bytes(&AppUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            app: Some(new),
        }),
        with_hash(&[3, 7, 1, 0, 4, 0], 0x44, &[])
    );
    assert_eq!(
        bytes(&AppUpdateState::RolledBack {
            app: new,
            reason: RollbackReason::NeverHealthy
        }),
        with_hash(&[4, 0, 4, 0], 0x44, &[1])
    );
}

#[test]
fn every_os_update_state_is_frozen() {
    let new = PackageIdentity {
        version: SoftwareVersion::new(1, 1, 0),
        sha256: Sha256Hash([0x55; 32]),
    };
    assert_eq!(bytes(&OsUpdateState::Idle), [0]);
    assert_eq!(bytes(&OsUpdateState::Receiving), [1]);
    assert_eq!(
        bytes(&OsUpdateState::Installed { os: new }),
        with_hash(&[2, 1, 1, 0], 0x55, &[])
    );
    assert_eq!(
        bytes(&OsUpdateState::Trial { os: new }),
        with_hash(&[3, 1, 1, 0], 0x55, &[])
    );
    assert_eq!(
        bytes(&OsUpdateState::Confirmed { os: new }),
        with_hash(&[4, 1, 1, 0], 0x55, &[])
    );
    assert_eq!(
        bytes(&OsUpdateState::Refused {
            reason: RefusedReason::Unsupported,
            os: None,
        }),
        [5, 11, 0]
    );
    assert_eq!(
        bytes(&OsUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            os: Some(new),
        }),
        with_hash(&[5, 7, 1, 1, 1, 0], 0x55, &[])
    );
    assert_eq!(
        bytes(&OsUpdateState::FellBack {
            os: new,
            reason: FallbackReason::AppUnhealthy
        }),
        with_hash(&[6, 1, 1, 0], 0x55, &[1])
    );
}

#[test]
fn every_reason_keeps_its_code() {
    let refused = [
        (RefusedReason::Malformed, 0),
        (RefusedReason::UntrustedKey, 1),
        (RefusedReason::BadSignature, 2),
        (RefusedReason::WrongTarget, 3),
        (RefusedReason::LocalProtocol, 4),
        (RefusedReason::TooLarge, 5),
        (RefusedReason::Damaged, 6),
        (RefusedReason::FailedBefore, 7),
        (RefusedReason::Busy, 8),
        (RefusedReason::OutOfOrder, 9),
        (RefusedReason::Storage, 10),
        (RefusedReason::Unsupported, 11),
    ];
    for (reason, code) in refused {
        assert_eq!(bytes(&reason), [code], "{reason:?}");
    }
    let rolled_back = [
        (RollbackReason::Crashed, 0),
        (RollbackReason::NeverHealthy, 1),
        (RollbackReason::WrongVersion, 2),
        (RollbackReason::Interrupted, 3),
    ];
    for (reason, code) in rolled_back {
        assert_eq!(bytes(&reason), [code], "{reason:?}");
    }
    let fell_back = [
        (FallbackReason::NeverConfirmed, 0),
        (FallbackReason::AppUnhealthy, 1),
        (FallbackReason::Interrupted, 2),
    ];
    for (reason, code) in fell_back {
        assert_eq!(bytes(&reason), [code], "{reason:?}");
    }
}

#[test]
fn every_image_kind_keeps_its_code() {
    let kinds = [
        (ImageKind::NotStated, 0),
        (ImageKind::Release, 1),
        (ImageKind::Dev, 2),
    ];
    for (kind, code) in kinds {
        assert_eq!(bytes(&kind), [code], "{kind:?}");
        assert_eq!(postcard::from_bytes::<ImageKind>(&[code]).unwrap(), kind);
    }
}

#[test]
fn an_image_kind_from_a_newer_device_is_read_as_unknown() {
    // os: Some, version 0.3.0, no hash, image kind 9: a kind added later
    // still reads, and the rest of the status after it too.
    let raw = [0, 0, 1, 0, 3, 0, 0, 9, 1, 0, 0, 7];
    let status: UpdateStatus = postcard::from_bytes(&raw).unwrap();
    assert_eq!(
        status.os,
        Some(OsIdentity {
            version: SoftwareVersion::new(0, 3, 0),
            sha256: None,
            image: ImageKind::Unknown(9),
        })
    );
    assert_eq!(status.slot, Some(Slot::A));
    assert_eq!(status.begins, 7);
    assert_eq!(bytes(&ImageKind::Unknown(9)), [9]);
}

#[test]
fn a_reason_from_a_newer_device_is_read_as_unknown() {
    // A newer Device daemon may refuse, roll back or fall back for a reason
    // this side has no name for; the status still reads.
    // installed_app None; app_update Refused, code 200, no package; os None;
    // slot None; os_update FellBack from 1.0.0 with its hash, code 99;
    // begins 5.
    let raw = with_hash(&[0, 3, 200, 0, 0, 0, 6, 1, 0, 0], 0x66, &[99, 5]);
    let status: UpdateStatus = postcard::from_bytes(&raw).unwrap();
    assert_eq!(
        status.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Unknown(200),
            app: None,
        }
    );
    assert_eq!(
        status.os_update,
        OsUpdateState::FellBack {
            os: PackageIdentity {
                version: SoftwareVersion::new(1, 0, 0),
                sha256: Sha256Hash([0x66; 32]),
            },
            reason: FallbackReason::Unknown(99)
        }
    );
    assert_eq!(
        postcard::from_bytes::<RollbackReason>(&[77]).unwrap(),
        RollbackReason::Unknown(77)
    );
    assert_eq!(bytes(&RefusedReason::Unknown(200)), [200]);
}

#[test]
fn a_hash_shows_as_hex() {
    let mut hash = [0; 32];
    hash[0] = 0xAB;
    hash[31] = 0x01;

    assert_eq!(
        Sha256Hash(hash).to_string(),
        format!("ab{}01", "00".repeat(30))
    );
}

#[test]
fn the_handshake_starts_with_a_frozen_prefix() {
    // Protocol version, update channel version, software version: a peer of
    // any later release reads these three from the front of the Handshake to
    // fall into the update channel after a mismatch.
    let handshake = Handshake {
        protocol_version: ProtocolVersion(11),
        update_channel: UpdateChannelVersion(1),
        software_version: SoftwareVersion::new(1, 2, 3),
    };

    assert_eq!(bytes(&handshake), [11, 1, 1, 2, 3]);
    assert_eq!(UPDATE_CHANNEL_VERSION, UpdateChannelVersion(1));
    // Multi-byte varints: 300 is [0xAC, 0x02], 200 is [0xC8, 0x01], 70000 is
    // [0xF0, 0xA2, 0x04].
    let later = Handshake {
        protocol_version: ProtocolVersion(300),
        update_channel: UpdateChannelVersion(300),
        software_version: SoftwareVersion::new(1, 200, 70_000),
    };
    assert_eq!(
        bytes(&later),
        [0xAC, 0x02, 0xAC, 0x02, 1, 0xC8, 0x01, 0xF0, 0xA2, 0x04]
    );
}

type Reader<M> = MessageReader<ReadHalf<DuplexStream>, M>;
type Writer<M> = MessageWriter<WriteHalf<DuplexStream>, M>;

/// The Tray app's end of a connection, typed for a session.
type TrayEnd = (Reader<DeviceMessage>, Writer<TrayMessage>);
/// The Device daemon's end of a connection, typed for a session.
type DeviceEnd = (Reader<TrayMessage>, Writer<DeviceMessage>);

/// Both ends of one connection, typed for a session as each side starts it.
fn connection() -> (TrayEnd, DeviceEnd) {
    let (tray, device) = tokio::io::duplex(256 * 1024);
    let (tray_read, tray_write) = tokio::io::split(tray);
    let (device_read, device_write) = tokio::io::split(device);
    (
        (
            MessageReader::new(tray_read),
            MessageWriter::new(tray_write),
        ),
        (
            MessageReader::new(device_read),
            MessageWriter::new(device_write),
        ),
    )
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut framed = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    framed.extend_from_slice(payload);
    framed
}

/// The outcome of this side's Handshake against a peer that sent `payload`
/// as its Handshake, then `after` right behind it, plus the reader for what
/// follows.
async fn exchange_with(
    payload: &[u8],
    after: &[u8],
) -> (
    Result<Exchanged, HandshakeError>,
    Reader<TrayMessage>,
    DuplexStream,
) {
    let mut bytes_sent = frame(payload);
    bytes_sent.extend_from_slice(after);
    let (mut peer, ours) = tokio::io::duplex(1024);
    peer.write_all(&bytes_sent).await.unwrap();
    let (read, write) = tokio::io::split(ours);
    let mut reader = MessageReader::<_, TrayMessage>::new(read);
    let mut writer = MessageWriter::<_, DeviceMessage>::new(write);
    let result = Handshake::current(SoftwareVersion::new(0, 2, 0))
        .exchange(&mut reader, &mut writer)
        .await;
    (result, reader, peer)
}

#[tokio::test]
async fn after_a_protocol_mismatch_both_sides_enter_the_update_channel() {
    // A newer Tray app meets this Device daemon: no session starts, but both
    // sides learn that they share the update channel.
    let newer = ProtocolVersion(PROTOCOL_VERSION.0 + 1);
    let tray_handshake = Handshake {
        protocol_version: newer,
        update_channel: UPDATE_CHANNEL_VERSION,
        software_version: SoftwareVersion::new(0, 9, 0),
    };
    let device_handshake = Handshake::current(SoftwareVersion::new(0, 2, 0));
    let ((mut tray_reader, mut tray_writer), (mut device_reader, mut device_writer)) = connection();

    let (seen_by_tray, seen_by_device) = tokio::join!(
        tray_handshake.exchange(&mut tray_reader, &mut tray_writer),
        device_handshake.exchange(&mut device_reader, &mut device_writer),
    );

    assert_eq!(
        seen_by_tray.unwrap(),
        Exchanged::UpdateChannel(MismatchedPeer {
            protocol_version: PROTOCOL_VERSION,
            software_version: SoftwareVersion::new(0, 2, 0),
            update_channel: UPDATE_CHANNEL_VERSION,
        })
    );
    assert_eq!(
        seen_by_device.unwrap(),
        Exchanged::UpdateChannel(MismatchedPeer {
            protocol_version: newer,
            software_version: SoftwareVersion::new(0, 9, 0),
            update_channel: UPDATE_CHANNEL_VERSION,
        })
    );

    // The same connection goes on with the update channel's messages.
    let mut tray_reader = tray_reader.retype::<DeviceUpdateMessage>();
    let mut tray_writer = tray_writer.retype::<TrayUpdateMessage>();
    let mut device_reader = device_reader.retype::<TrayUpdateMessage>();
    let mut device_writer = device_writer.retype::<DeviceUpdateMessage>();
    let status = DeviceUpdateMessage::Status(UpdateStatus::default());
    device_writer.send(&status).await.unwrap();
    assert_eq!(tray_reader.recv().await.unwrap(), Some(status));
    let end = TrayUpdateMessage::Update(UpdatePart::End);
    tray_writer.send(&end).await.unwrap();
    assert_eq!(device_reader.recv().await.unwrap(), Some(end));
}

#[tokio::test]
async fn matching_protocol_versions_start_a_session() {
    let tray = Handshake::current(SoftwareVersion::new(0, 9, 0));
    let (result, _reader, _peer) = exchange_with(&bytes(&tray), &[]).await;

    assert_eq!(result.unwrap(), Exchanged::Session(tray));
}

#[tokio::test]
async fn an_update_channel_message_right_behind_the_peers_handshake_is_kept() {
    // The peer need not wait: what it sends right after its Handshake arrives
    // in the same read and must not be lost when the reader changes type.
    let newer = Handshake {
        protocol_version: ProtocolVersion(PROTOCOL_VERSION.0 + 1),
        ..Handshake::current(SoftwareVersion::new(0, 9, 0))
    };
    let heartbeat = frame(&bytes(&TrayUpdateMessage::Heartbeat));

    let (result, reader, _peer) = exchange_with(&bytes(&newer), &heartbeat).await;

    assert!(
        matches!(result, Ok(Exchanged::UpdateChannel(_))),
        "{result:?}"
    );
    let mut reader = reader.retype::<TrayUpdateMessage>();
    assert_eq!(
        reader.recv().await.unwrap(),
        Some(TrayUpdateMessage::Heartbeat)
    );
}

#[tokio::test]
async fn a_peer_with_a_newer_update_channel_and_a_longer_handshake_is_met_at_ours() {
    // A later release may append fields to its Handshake and speak a later
    // update channel; both sides then speak the lower update channel version.
    let later = ProtocolVersion(PROTOCOL_VERSION.0 + 5);
    let mut payload = bytes(&Handshake {
        protocol_version: later,
        update_channel: UpdateChannelVersion(300),
        software_version: SoftwareVersion::new(2, 0, 0),
    });
    payload.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);

    let (result, _reader, _peer) = exchange_with(&payload, &[]).await;

    assert_eq!(
        result.unwrap(),
        Exchanged::UpdateChannel(MismatchedPeer {
            protocol_version: later,
            software_version: SoftwareVersion::new(2, 0, 0),
            update_channel: UPDATE_CHANNEL_VERSION,
        })
    );
}

#[tokio::test]
async fn a_peer_from_before_the_update_channel_is_a_mismatch() {
    // Protocol version 10 sent only its protocol and software versions: the
    // major version 1 after it must not be taken for an update channel.
    let (result, _reader, _peer) = exchange_with(&[10, 1, 2, 3], &[]).await;

    assert!(
        matches!(
            result,
            Err(HandshakeError::ProtocolMismatch {
                theirs: ProtocolVersion(10),
                ..
            })
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_peer_at_update_channel_version_0_is_a_mismatch() {
    let payload = bytes(&Handshake {
        protocol_version: ProtocolVersion(PROTOCOL_VERSION.0 + 1),
        update_channel: UpdateChannelVersion(0),
        software_version: SoftwareVersion::new(0, 9, 0),
    });

    let (result, _reader, _peer) = exchange_with(&payload, &[]).await;

    assert!(
        matches!(result, Err(HandshakeError::ProtocolMismatch { .. })),
        "{result:?}"
    );
}
