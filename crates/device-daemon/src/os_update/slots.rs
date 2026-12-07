//! The Slots on the Device's eMMC: which one booted, and the partitions of
//! each (`boot_<x>`, the kernel's vfat, and `root_<x>`, the squashfs root),
//! which an OS update streams its payload into and reads back.
//!
//! Only the Slot not booted is ever written: [`SlotDevices::booted`] gives a
//! [`Booted`], only that gives the [`Inactive`] one, and the writer and the
//! read-back take only an [`Inactive`].

use crate::os_update::boot_vars;
use protocol::{Sha256Hash, Slot};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The kernel command line's word that names the booted Slot; U-Boot's
/// extlinux.conf adds it (`superbird.slot=${slot}`).
const SLOT_WORD: &str = "superbird.slot=";

/// The read-back's alignment: O_DIRECT needs buffer, offset and length
/// aligned to the device's logical block size, at most this.
const ALIGN: usize = 4096;

/// How much the read-back reads at a time.
const READ_SIZE: usize = 1024 * 1024;

/// The Slot that booted, as [`SlotDevices::booted`] found it: the steps
/// that change a booted Slot's standing (Confirm, give up, keep) take it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Booted(Slot);

/// The Slot that did not boot: the only one an OS update writes into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Inactive(Slot);

impl Booted {
    pub(crate) fn slot(self) -> Slot {
        self.0
    }

    /// The other Slot, which did not boot.
    pub(crate) fn inactive(self) -> Inactive {
        Inactive(boot_vars::other(self.0))
    }

    /// `slot` taken as booted, for tests of the pure parts.
    #[cfg(test)]
    pub(crate) fn assume(slot: Slot) -> Self {
        Self(slot)
    }
}

impl Inactive {
    pub(crate) fn slot(self) -> Slot {
        self.0
    }
}

/// Either Slot may be read ([`SlotDevices::read_back`]); only an
/// [`Inactive`] one written.
impl From<Booted> for Slot {
    fn from(slot: Booted) -> Self {
        slot.0
    }
}

impl From<Inactive> for Slot {
    fn from(slot: Inactive) -> Self {
        slot.0
    }
}

/// One of a Slot's two partitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotPart {
    /// `boot_<x>`: the vfat with the kernel, device tree and extlinux.conf.
    Boot,
    /// `root_<x>`: the squashfs root.
    Root,
}

/// How to tell which partition the root file system was mounted from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountedRoot {
    /// The Device: the file system mounted at this path (`/`) is on the
    /// block device of the booted Slot's root partition.
    At(PathBuf),
    /// Fakes: this file holds the path of the root partition the fake booted
    /// from.
    RecordedIn(PathBuf),
}

/// The Slots' partitions and how to tell which Slot booted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotDevices {
    partitions: PathBuf,
    cmdline: PathBuf,
    root: MountedRoot,
}

impl SlotDevices {
    /// The Device's: partitions by their GPT label, the kernel command line,
    /// the root mounted at `/`.
    pub fn device() -> Self {
        Self::new(
            "/dev/disk/by-partlabel",
            "/proc/cmdline",
            MountedRoot::At(PathBuf::from("/")),
        )
    }

    /// Partitions named `boot_<x>` and `root_<x>` in the folder
    /// `partitions`, the kernel command line in the file `cmdline`.
    pub fn new(
        partitions: impl Into<PathBuf>,
        cmdline: impl Into<PathBuf>,
        root: MountedRoot,
    ) -> Self {
        Self {
            partitions: partitions.into(),
            cmdline: cmdline.into(),
            root,
        }
    }

    /// The path of `slot`'s `part`.
    pub fn partition(&self, part: SlotPart, slot: Slot) -> PathBuf {
        let part = match part {
            SlotPart::Boot => "boot",
            SlotPart::Root => "root",
        };
        self.partitions
            .join(format!("{part}_{}", boot_vars::letter(slot)))
    }

    /// The Slot that booted: the one the kernel command line names, if the
    /// root file system is on its root partition. `None` when the command
    /// line names none, or the root is elsewhere, or either cannot be read.
    pub(crate) fn booted(&self) -> Option<Booted> {
        let cmdline = fs::read_to_string(&self.cmdline).ok()?;
        let slot = cmdline_slot(&cmdline)?;
        let partition = self.partition(SlotPart::Root, slot);
        let mounted = match &self.root {
            MountedRoot::At(path) => is_mounted_from(path, &partition),
            MountedRoot::RecordedIn(record) => fs::read_to_string(record)
                .is_ok_and(|recorded| Path::new(recorded.trim()) == partition),
        };
        mounted.then_some(Booted(slot))
    }

    /// How many bytes `slot`'s `part` holds: what an image written into it
    /// may take at most.
    pub(crate) fn capacity(&self, part: SlotPart, slot: Inactive) -> io::Result<u64> {
        File::open(self.partition(part, slot.0))?.seek(SeekFrom::End(0))
    }

    /// Writes `slot`'s `part` from its start, chunk by chunk.
    pub(crate) fn writer(&self, part: SlotPart, slot: Inactive) -> io::Result<PartitionWriter> {
        PartitionWriter::open(&self.partition(part, slot.0))
    }

    /// The SHA-256 of the first `len` bytes of `slot`'s `part`, read from the
    /// storage itself (O_DIRECT on Linux, past the page cache).
    ///
    /// Blocks for as long as the storage takes (about 77 MB for a whole OS
    /// update): the runner calls it off the Device daemon's thread
    /// (`spawn_blocking`), which must keep telling systemd it is alive
    /// (the Watchdog, 10 s). A read cannot be cut short; a storage that hangs
    /// hangs the blocking task, not the Device daemon.
    pub(crate) fn read_back(
        &self,
        part: SlotPart,
        slot: impl Into<Slot>,
        len: u64,
    ) -> io::Result<Sha256Hash> {
        let mut hasher = Sha256::new();
        read_direct(&self.partition(part, slot.into()), 0, len, |bytes| {
            hasher.update(bytes);
        })?;
        Ok(Sha256Hash(hasher.finalize().into()))
    }

    /// Whether every byte of `slot`'s `part` from `from` to its end is zero,
    /// read from the storage itself as [`read_back`](Self::read_back) reads
    /// (and off the Device daemon's thread like it). The boot partition's
    /// image is trimmed after its last non-zero block, so its partition must
    /// hold zeros after it ([`PartitionWriter::zero_tail`]) to be the image
    /// the package names.
    pub(crate) fn tail_is_zero(
        &self,
        part: SlotPart,
        slot: impl Into<Slot>,
        from: u64,
    ) -> io::Result<bool> {
        let path = self.partition(part, slot.into());
        let end = File::open(&path)?.seek(SeekFrom::End(0))?;
        let Some(len) = end.checked_sub(from) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} ends before {from}", path.display()),
            ));
        };
        let mut zero = true;
        read_direct(&path, from, len, |bytes| {
            zero &= bytes.iter().all(|&byte| byte == 0);
        })?;
        Ok(zero)
    }
}

/// The Slot `superbird.slot=` names; `None` without it, for another value,
/// or when two of them disagree.
fn cmdline_slot(cmdline: &str) -> Option<Slot> {
    let mut named = cmdline
        .split_whitespace()
        .filter_map(|word| word.strip_prefix(SLOT_WORD))
        .map(boot_vars::parse_slot);
    let first = named.next()??;
    named.all(|slot| slot == Some(first)).then_some(first)
}

/// The file system at `root` is on the block device `partition`.
#[cfg(unix)]
fn is_mounted_from(root: &Path, partition: &Path) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    match (fs::metadata(root), fs::metadata(partition)) {
        (Ok(root), Ok(partition)) => {
            partition.file_type().is_block_device() && partition.rdev() == root.dev()
        }
        _ => false,
    }
}

#[cfg(not(unix))]
fn is_mounted_from(_root: &Path, _partition: &Path) -> bool {
    false
}

/// Streams an image into a partition from its start; never past its end.
#[derive(Debug)]
pub(crate) struct PartitionWriter {
    file: File,
    capacity: u64,
    written: u64,
}

impl PartitionWriter {
    fn open(path: &Path) -> io::Result<Self> {
        // Never created or truncated: a partition is there, with its size.
        let mut file = OpenOptions::new().write(true).open(path)?;
        let capacity = file.seek(SeekFrom::End(0))?;
        file.seek(SeekFrom::Start(0))?;
        Ok(Self {
            file,
            capacity,
            written: 0,
        })
    }

    /// Writes `bytes` after what was written so far; refused, with nothing
    /// written, when they do not fit.
    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let end = self.written + bytes.len() as u64;
        if end > self.capacity {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                format!(
                    "{end} bytes do not fit into a partition of {}",
                    self.capacity
                ),
            ));
        }
        self.file.write_all(bytes)?;
        self.written = end;
        Ok(())
    }

    /// Writes zeros from the end of what was written to the end of the
    /// partition, so nothing of an older image is left after it. What
    /// [`finish`](Self::finish) reports stays the image's length.
    pub(crate) fn zero_tail(&mut self) -> io::Result<()> {
        let zeros = vec![0_u8; READ_SIZE];
        let mut at = self.written;
        while at < self.capacity {
            let take =
                usize::try_from(self.capacity - at).map_or(READ_SIZE, |left| left.min(READ_SIZE));
            self.file.write_all(&zeros[..take])?;
            at += take as u64;
        }
        Ok(())
    }

    /// Flushes what was written to the storage; how much that is (the
    /// image, without a [`zero_tail`](Self::zero_tail)).
    pub(crate) fn finish(self) -> io::Result<u64> {
        self.file.sync_all()?;
        Ok(self.written)
    }
}

/// Reads `len` bytes of the file at `path` from `from` on, past the page
/// cache where the system can (O_DIRECT), and hands them to `visit` in
/// order. Reads start at a block boundary; the bytes before `from` in the
/// first block are skipped.
fn read_direct(path: &Path, from: u64, len: u64, mut visit: impl FnMut(&[u8])) -> io::Result<()> {
    let mut file = open_direct(path)?;
    let start = from - from % ALIGN as u64;
    file.seek(SeekFrom::Start(start))?;
    let mut storage = vec![0_u8; READ_SIZE + ALIGN];
    let offset = storage.as_ptr().align_offset(ALIGN);
    let buffer = storage
        .get_mut(offset..offset + READ_SIZE)
        .ok_or_else(|| io::Error::other("no aligned buffer"))?;
    let mut skip = from - start;
    let mut left = len;
    while left > 0 {
        let read = match file.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            read => read?,
        };
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{} ends {left} bytes short", path.display()),
            ));
        }
        let skipped = usize::try_from(skip).map_or(read, |skip| skip.min(read));
        skip -= skipped as u64;
        let fresh = &buffer[skipped..read];
        let take = usize::try_from(left).map_or(fresh.len(), |left| left.min(fresh.len()));
        visit(&fresh[..take]);
        left -= take as u64;
        if left > 0 && read % ALIGN != 0 {
            // The next read would start unaligned.
            return Err(io::Error::other(format!(
                "a short read of {read} bytes from {}",
                path.display()
            )));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn open_direct(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT)
        .open(path)
}

#[cfg(not(target_os = "linux"))]
fn open_direct(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_support::TempFolder;

    /// `slot`, as the Slot not booted.
    fn inactive(slot: Slot) -> Inactive {
        Booted::assume(boot_vars::other(slot)).inactive()
    }

    #[test]
    fn the_command_line_names_the_booted_slot() {
        let device = "root=PARTLABEL=root_b ro rootwait init=/sbin/superbird-preinit \
                      superbird.max_cpufreq_khz=1512000 superbird.slot=b\n";
        assert_eq!(cmdline_slot(device), Some(Slot::B));
        assert_eq!(cmdline_slot("superbird.slot=a"), Some(Slot::A));
        assert_eq!(
            cmdline_slot("superbird.slot=a superbird.slot=a"),
            Some(Slot::A)
        );
    }

    #[test]
    fn a_command_line_that_names_no_slot_or_two_names_none() {
        for cmdline in [
            "",
            "root=PARTLABEL=root_a",
            "superbird.slot=",
            "superbird.slot=c",
            "superbird.slot=A",
            "superbird.slot=ab",
            "xsuperbird.slot=a",
            "superbird.slot=a superbird.slot=b",
            "superbird.slot=a superbird.slot=x",
        ] {
            assert_eq!(cmdline_slot(cmdline), None, "{cmdline:?}");
        }
    }

    /// Partitions `boot_a` .. `root_b` of `size` bytes in a fresh folder,
    /// the root recorded as `recorded`'s, the command line `cmdline`.
    fn fake(size: usize, cmdline: &str, recorded: Option<Slot>) -> (TempFolder, SlotDevices) {
        let folder = TempFolder::new("slot-devices");
        let record = folder.path().join("mounted-root");
        let devices = SlotDevices::new(
            folder.path().join("partitions"),
            folder.path().join("cmdline"),
            MountedRoot::RecordedIn(record.clone()),
        );
        fs::create_dir(folder.path().join("partitions")).unwrap();
        for slot in [Slot::A, Slot::B] {
            for part in [SlotPart::Boot, SlotPart::Root] {
                fs::write(devices.partition(part, slot), vec![0xee; size]).unwrap();
            }
        }
        fs::write(folder.path().join("cmdline"), cmdline).unwrap();
        if let Some(slot) = recorded {
            let root = devices.partition(SlotPart::Root, slot);
            fs::write(&record, root.to_string_lossy().as_bytes()).unwrap();
        }
        (folder, devices)
    }

    #[test]
    fn the_partitions_are_named_by_their_gpt_labels() {
        let device = SlotDevices::device();

        assert_eq!(
            device.partition(SlotPart::Boot, Slot::A),
            Path::new("/dev/disk/by-partlabel/boot_a")
        );
        assert_eq!(
            device.partition(SlotPart::Root, Slot::B),
            Path::new("/dev/disk/by-partlabel/root_b")
        );
    }

    #[test]
    fn the_booted_slot_is_known_only_when_the_root_is_on_its_partition() {
        let (_folder, agree) = fake(16, "superbird.slot=b", Some(Slot::B));
        assert_eq!(agree.booted().map(Booted::slot), Some(Slot::B));

        let (_folder, disagree) = fake(16, "superbird.slot=b", Some(Slot::A));
        assert_eq!(disagree.booted().map(Booted::slot), None);

        let (_folder, unrecorded) = fake(16, "superbird.slot=a", None);
        assert_eq!(unrecorded.booted().map(Booted::slot), None);

        let (_folder, unnamed) = fake(16, "quiet", Some(Slot::A));
        assert_eq!(unnamed.booted().map(Booted::slot), None);
    }

    #[test]
    fn without_a_command_line_the_booted_slot_is_unknown() {
        let (folder, devices) = fake(16, "superbird.slot=a", Some(Slot::A));
        fs::remove_file(folder.path().join("cmdline")).unwrap();

        assert_eq!(devices.booted().map(Booted::slot), None);
    }

    #[test]
    fn a_root_mounted_at_a_folder_is_never_on_a_partition_file() {
        // A misconfigured Device daemon pointed at fakes refuses to name a
        // Slot.
        let (folder, fakes) = fake(16, "superbird.slot=a", Some(Slot::A));
        let devices = SlotDevices::new(
            folder.path().join("partitions"),
            folder.path().join("cmdline"),
            MountedRoot::At(folder.path().to_owned()),
        );

        assert_eq!(fakes.booted().map(Booted::slot), Some(Slot::A));
        assert_eq!(devices.booted().map(Booted::slot), None);
    }

    #[test]
    fn a_writer_streams_into_the_partition_from_its_start_and_leaves_the_rest() {
        let (_folder, devices) = fake(10_000, "", None);
        let mut writer = devices.writer(SlotPart::Root, inactive(Slot::B)).unwrap();

        writer.write(b"squash").unwrap();
        writer.write(b"fs").unwrap();
        assert_eq!(writer.finish().unwrap(), 8);

        let content = fs::read(devices.partition(SlotPart::Root, Slot::B)).unwrap();
        assert_eq!(&content[..8], b"squashfs");
        assert_eq!(content.len(), 10_000);
        assert!(content[8..].iter().all(|&byte| byte == 0xee));
        // The other partitions are untouched.
        let other = fs::read(devices.partition(SlotPart::Root, Slot::A)).unwrap();
        assert!(other.iter().all(|&byte| byte == 0xee));
    }

    #[test]
    fn a_writer_refuses_what_does_not_fit_and_writes_none_of_it() {
        let (_folder, devices) = fake(10, "", None);
        let mut writer = devices.writer(SlotPart::Boot, inactive(Slot::A)).unwrap();
        writer.write(b"12345678").unwrap();

        let error = writer.write(b"abc").unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        writer.write(b"90").unwrap();
        assert_eq!(writer.finish().unwrap(), 10);
        let content = fs::read(devices.partition(SlotPart::Boot, Slot::A)).unwrap();
        assert_eq!(content, b"1234567890");
    }

    #[test]
    fn a_writer_needs_the_partition_to_be_there() {
        let (folder, devices) = fake(10, "", None);
        fs::remove_file(devices.partition(SlotPart::Boot, Slot::B)).unwrap();

        assert!(devices.writer(SlotPart::Boot, inactive(Slot::B)).is_err());
        assert!(!devices.partition(SlotPart::Boot, Slot::B).exists());
        drop(folder);
    }

    #[test]
    fn the_read_back_hashes_exactly_the_image_written() {
        // Longer than one read, and not a whole number of blocks.
        let size = READ_SIZE * 2 + ALIGN * 4;
        let (_folder, devices) = fake(size, "", None);
        let image: Vec<u8> = (0..READ_SIZE + 12_345).map(|i| (i % 251) as u8).collect();
        let mut writer = devices.writer(SlotPart::Root, inactive(Slot::A)).unwrap();
        for chunk in image.chunks(64 * 1024) {
            writer.write(chunk).unwrap();
        }
        writer.finish().unwrap();

        let hash = devices
            .read_back(SlotPart::Root, inactive(Slot::A), image.len() as u64)
            .unwrap();

        assert_eq!(hash, Sha256Hash(Sha256::digest(&image).into()));
        assert_eq!(
            devices
                .read_back(SlotPart::Root, inactive(Slot::A), 0)
                .unwrap(),
            Sha256Hash(Sha256::digest(b"").into())
        );
    }

    #[test]
    fn a_read_back_past_the_partitions_end_fails() {
        let (_folder, devices) = fake(ALIGN * 2, "", None);

        let error = devices
            .read_back(SlotPart::Boot, inactive(Slot::B), ALIGN as u64 * 2 + 1)
            .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn a_zeroed_tail_leaves_the_image_and_zeros_after_it() {
        // An older, longer image there first; a size not a whole number of
        // reads.
        let size = READ_SIZE + ALIGN * 3;
        let (_folder, devices) = fake(size, "", None);
        let mut writer = devices.writer(SlotPart::Boot, inactive(Slot::B)).unwrap();
        writer.write(b"vfat image").unwrap();

        writer.zero_tail().unwrap();

        assert_eq!(writer.finish().unwrap(), 10);
        let content = fs::read(devices.partition(SlotPart::Boot, Slot::B)).unwrap();
        assert_eq!(content.len(), size);
        assert_eq!(&content[..10], b"vfat image");
        assert!(content[10..].iter().all(|&byte| byte == 0));
        assert!(
            devices
                .tail_is_zero(SlotPart::Boot, inactive(Slot::B), 10)
                .unwrap()
        );
    }

    #[test]
    fn a_tail_with_one_byte_of_an_older_image_is_not_zero() {
        let size = READ_SIZE * 2 + ALIGN * 2;
        for (from, stale) in [
            (0, size - 1),
            (10, 10),
            (ALIGN as u64 + 1, ALIGN + 1),
            (ALIGN as u64 + 1, READ_SIZE + 7),
            (READ_SIZE as u64, size - 1),
        ] {
            let (_folder, devices) = fake(size, "", None);
            let path = devices.partition(SlotPart::Boot, Slot::A);
            let mut content = vec![0_u8; size];
            // Bytes before `from` do not count.
            if from > 0 {
                content[usize::try_from(from).unwrap() - 1] = 0xee;
            }
            fs::write(&path, &content).unwrap();
            assert!(
                devices
                    .tail_is_zero(SlotPart::Boot, inactive(Slot::A), from)
                    .unwrap(),
                "{from}"
            );

            content[stale] = 0xee;
            fs::write(&path, &content).unwrap();

            assert!(
                !devices
                    .tail_is_zero(SlotPart::Boot, inactive(Slot::A), from)
                    .unwrap(),
                "{from} {stale}"
            );
        }
    }

    #[test]
    fn a_tail_from_the_partitions_end_is_empty_and_past_it_is_refused() {
        let (_folder, devices) = fake(ALIGN * 2, "", None);
        let end = ALIGN as u64 * 2;

        assert!(
            devices
                .tail_is_zero(SlotPart::Root, inactive(Slot::A), end)
                .is_ok()
        );
        assert_eq!(
            devices
                .tail_is_zero(SlotPart::Root, inactive(Slot::A), end + 1)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    /// The Device's check against this Linux machine's own root: a folder
    /// of links named like the Device's partitions, `root_a` to the block
    /// device the root is mounted from.
    #[cfg(target_os = "linux")]
    #[test]
    fn on_linux_the_root_is_matched_to_its_block_device() {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let root_dev = fs::metadata("/").unwrap().dev();
        let blocks: Vec<PathBuf> = fs::read_dir("/dev")
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| fs::metadata(path).is_ok_and(|meta| meta.file_type().is_block_device()))
            .collect();
        let Some(root) = blocks
            .iter()
            .find(|path| fs::metadata(path).unwrap().rdev() == root_dev)
        else {
            eprintln!("skipped: the root is on no block device in /dev");
            return;
        };
        let other = blocks
            .iter()
            .find(|path| fs::metadata(path).unwrap().rdev() != root_dev)
            .expect("another block device");
        let folder = TempFolder::new("slot-devices-linux");
        let partitions = folder.path().join("by-partlabel");
        fs::create_dir(&partitions).unwrap();
        std::os::unix::fs::symlink(root, partitions.join("root_a")).unwrap();
        std::os::unix::fs::symlink(other, partitions.join("root_b")).unwrap();
        let cmdline = folder.path().join("cmdline");
        let devices = SlotDevices::new(&partitions, &cmdline, MountedRoot::At("/".into()));

        fs::write(&cmdline, "ro superbird.slot=a").unwrap();
        assert_eq!(
            devices.booted().map(Booted::slot),
            Some(Slot::A),
            "root {}",
            root.display()
        );
        fs::write(&cmdline, "ro superbird.slot=b").unwrap();
        assert_eq!(
            devices.booted().map(Booted::slot),
            None,
            "other {}",
            other.display()
        );
    }
}
