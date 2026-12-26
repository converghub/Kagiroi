//! Append the VFS home extent without changing any byte of the legacy desktop.
//! An interrupted initialization keeps its marker until the formatted checkpoint
//! and the second superblock are durable. Other disk layouts are left in place.
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use abi::storage::persistent_pages::{FIRST_LBA, SECTORS_PER_PAGE};
use anyhow::{Context, Result, bail, ensure};
use kagiroi_vfs::volume::{PAGE, Page, PageDevice, Volume};
use kagiroi_vfs::{Error as FsError, Timestamp};

pub(crate) const PREFIX_BYTES: u64 = FIRST_LBA * 512;
const HOME_PAGES: u32 = 16 * 1024;
pub(crate) const IMAGE_BYTES: u64 = PREFIX_BYTES + HOME_PAGES as u64 * PAGE as u64;
const MARKER: &[u8; 16] = b"KGPV-prepare-v1!";
const _: () = assert!(PAGE as u64 == SECTORS_PER_PAGE * 512);
const _: () = assert!(PREFIX_BYTES == super::persist_reboot::STORAGE_PERSIST_DISK_BYTES);

/// A fixed Linux workload keeps this record under `/home`; see
/// `apps/hello_world/src/home_persist.rs`.
const PROBE_DIRECTORY: &[u8] = b"k-home-probe";
const PROBE_RECORD: &[u8] = b"record";
pub(crate) const PROBE_RECORD_BYTES: usize = 9000;
const PROBE_MAGIC: &[u8; 8] = b"KGHOME01";
/// The image the fixed home observation boots. The caller owns and keeps it.
pub(crate) const PROBE_IMAGE_ENV: &str = "KAGIROI_HOME_PERSIST_IMAGE";
/// `data` or `journal`: pause the VM at that first write to the home extent.
pub(crate) const PROBE_STOP_ENV: &str = "KAGIROI_HOME_PERSIST_STOP";

fn geometry() -> kagiroi_vfs::volume::Geometry {
    kagiroi_vfs::volume::Geometry::for_pages(HOME_PAGES).expect("fixed home geometry")
}

pub(crate) fn first_data_sector() -> u64 {
    FIRST_LBA + u64::from(geometry().data_start()) * SECTORS_PER_PAGE
}

pub(crate) fn journal_sector() -> u64 {
    FIRST_LBA + u64::from(geometry().journal_start()) * SECTORS_PER_PAGE
}

/// The bytes of record `counter`, as the guest workload writes them.
pub(crate) fn probe_record(counter: u32) -> Vec<u8> {
    let mut out = vec![0u8; PROBE_RECORD_BYTES];
    out[..8].copy_from_slice(PROBE_MAGIC);
    out[8..12].copy_from_slice(&counter.to_le_bytes());
    for (index, byte) in out.iter_mut().enumerate().skip(12) {
        *byte = (index as u32)
            .wrapping_mul(31)
            .wrapping_add(counter.wrapping_mul(7)) as u8;
    }
    out
}

pub(crate) fn probe_digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The disk and stop point the environment selects for the home observation.
pub(crate) fn probe_selection() -> Result<(
    std::path::PathBuf,
    Option<super::persist_stop::StorageWriteStop>,
)> {
    use super::persist_stop::StorageWriteStop;
    let path = std::path::PathBuf::from(
        std::env::var_os(PROBE_IMAGE_ENV).context("HOME_PERSIST_IMAGE_MISSING")?,
    );
    ensure!(path.is_absolute(), "HOME_PERSIST_IMAGE_NOT_ABSOLUTE");
    let meta = std::fs::symlink_metadata(&path)
        .with_context(|| format!("HOME_PERSIST_IMAGE_UNREADABLE: {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() == IMAGE_BYTES,
        "HOME_PERSIST_IMAGE_LAYOUT_INVALID"
    );
    let mut header = [0u8; 512];
    let mut file = File::open(&path)?;
    file.seek(SeekFrom::Start(PREFIX_BYTES))?;
    file.read_exact(&mut header)?;
    ensure!(
        abi::storage::persistent_pages::PageExtent::from_header(&header, IMAGE_BYTES / 512)
            .is_some_and(|extent| extent.pages() == HOME_PAGES),
        "HOME_PERSIST_IMAGE_HEADER_INVALID"
    );
    let stop = match std::env::var(PROBE_STOP_ENV).ok().as_deref() {
        None | Some("") => None,
        Some("data") => Some(StorageWriteStop::HomeData),
        Some("journal") => Some(StorageWriteStop::HomeJournal),
        Some(_) => bail!("HOME_PERSIST_STOP_INVALID"),
    };
    Ok((path, stop))
}

pub(crate) fn image_sha256(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut hasher)?;
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

/// Mount a private copy of the stopped image and report the probe's record.
/// Mounting replays the journal, so a pass also shows the volume recovers.
pub(crate) fn inspect(path: &Path) -> Result<serde_json::Value> {
    use kagiroi_vfs::{Backend, Match, Name, Stream};
    use sha2::{Digest, Sha256};
    let source = std::fs::read(path)?;
    ensure!(
        source.len() as u64 == IMAGE_BYTES,
        "DESKTOP_HOME_IMAGE_LAYOUT_INVALID"
    );
    let image_sha256 = format!("sha256:{:x}", Sha256::digest(&source));
    let mut copy = tempfile::tempfile()?;
    copy.write_all(&source)?;
    let mut header = [0u8; 512];
    header.copy_from_slice(&source[PREFIX_BYTES as usize..PREFIX_BYTES as usize + 512]);
    let extent =
        abi::storage::persistent_pages::PageExtent::from_header(&header, IMAGE_BYTES / 512)
            .context("DESKTOP_HOME_HEADER_INVALID")?;
    let mut volume = Volume::mount(ImagePages {
        file: &mut copy,
        pages: extent.pages(),
        pending_superblock: None,
    })
    .map_err(|err| anyhow::anyhow!("DESKTOP_HOME_MOUNT: {err:?}"))?;
    let root = volume.root();
    let mut names = Vec::new();
    let record = match volume.lookup(root, Name::new(PROBE_DIRECTORY).unwrap(), Match::Exact) {
        Err(FsError::NotFound) => None,
        Err(err) => bail!("DESKTOP_HOME_LOOKUP: {err:?}"),
        Ok(directory) => {
            for name in [PROBE_RECORD, b"record.new".as_slice()] {
                match volume.lookup(directory, Name::new(name).unwrap(), Match::Exact) {
                    Ok(_) => names.push(String::from_utf8_lossy(name).into_owned()),
                    Err(FsError::NotFound) => {}
                    Err(err) => bail!("DESKTOP_HOME_LOOKUP: {err:?}"),
                }
            }
            match volume.lookup(directory, Name::new(PROBE_RECORD).unwrap(), Match::Exact) {
                Err(_) => None,
                Ok(node) => {
                    let size = volume
                        .attributes(node)
                        .map_err(|err| anyhow::anyhow!("DESKTOP_HOME_ATTRIBUTES: {err:?}"))?
                        .size;
                    ensure!(size <= 1 << 20, "DESKTOP_HOME_RECORD_TOO_LARGE");
                    let mut bytes = vec![0u8; size as usize];
                    let read = volume
                        .read(node, Stream::Data, 0, &mut bytes)
                        .map_err(|err| anyhow::anyhow!("DESKTOP_HOME_READ: {err:?}"))?;
                    ensure!(read == bytes.len(), "DESKTOP_HOME_SHORT_READ");
                    let counter = bytes
                        .get(8..12)
                        .map(|field| u32::from_le_bytes(field.try_into().unwrap()));
                    Some(serde_json::json!({
                        "bytes": bytes.len(),
                        "sha256": format!("sha256:{:x}", Sha256::digest(&bytes)),
                        "counter": counter,
                        "intact": counter.is_some_and(|counter| bytes == probe_record(counter)),
                        "digest": format!("{:016x}", probe_digest(&bytes)),
                    }))
                }
            }
        }
    };
    Ok(serde_json::json!({
        "schema": "kagiroi.desktop_home.image_inspection.v1",
        "role": "diagnostic_fallback", "acceptance_eligible": false, "release_proof": false,
        "image": path, "image_sha256": image_sha256, "mounted": true,
        "home_pages": extent.pages(), "probe_directory_names": names, "record": record,
    }))
}

#[derive(Clone, Debug, clap::Subcommand)]
pub enum Action {
    /// 新しいデスクトップ用ディスク（既存 8 MiB の後ろに永続ホーム）を作る。既存のファイルは置き換えない
    Create {
        #[arg(long, value_name = "FILE")]
        image: std::path::PathBuf,
    },
    /// 止めたディスクの写しをマウントし、試験用の記録を JSON で出力する
    Inspect {
        #[arg(long, value_name = "FILE")]
        image: std::path::PathBuf,
    },
    /// 同じディスクで順に起動した固定 hello 観測（home-persist-probe）の記録を判定する
    Evaluate {
        #[arg(long, value_enum)]
        scenario: Scenario,
        /// 起動順に、各回の --initial-export-capture-dir
        #[arg(long = "boot", value_name = "DIR", required = true)]
        boots: Vec<std::path::PathBuf>,
        /// 判定の出力先（既存のファイルは置き換えない）
        #[arg(long, value_name = "FILE")]
        report: std::path::PathBuf,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Scenario {
    /// 作成・fsync → 再起動 → 読み出し
    Readback,
    /// 最初のファイルページの書き込みで VM を止める → 再起動 2 回
    StopData,
    /// 最初の日誌ページの書き込みで VM を止める → 再起動 2 回
    StopJournal,
}

impl Scenario {
    fn stop(self) -> Option<super::persist_stop::StorageWriteStop> {
        use super::persist_stop::StorageWriteStop;
        match self {
            Self::Readback => None,
            Self::StopData => Some(StorageWriteStop::HomeData),
            Self::StopJournal => Some(StorageWriteStop::HomeJournal),
        }
    }
}

pub fn run(action: &Action) -> Result<()> {
    match action {
        Action::Create { image } => {
            ensure!(
                create(image)?,
                "DESKTOP_HOME_IMAGE_EXISTS: {}",
                image.display()
            );
            println!("{}", serde_json::to_string_pretty(&inspect(image)?)?);
            Ok(())
        }
        Action::Inspect { image } => {
            println!("{}", serde_json::to_string_pretty(&inspect(image)?)?);
            Ok(())
        }
        Action::Evaluate {
            scenario,
            boots,
            report,
        } => {
            let records = boots
                .iter()
                .map(|dir| {
                    let path = dir.join("initial-export-capture.json");
                    serde_json::from_slice::<serde_json::Value>(
                        &std::fs::read(&path).with_context(|| path.display().to_string())?,
                    )
                    .with_context(|| path.display().to_string())
                })
                .collect::<Result<Vec<_>>>()?;
            let reason = evaluate(*scenario, &records).err();
            let value = serde_json::json!({
                "schema": "kagiroi.desktop_home.persist_reboot.v1",
                "role": "diagnostic_fallback", "acceptance_eligible": false,
                "release_proof": false, "direct_merge": false,
                "scenario": format!("{scenario:?}"),
                "verdict": if reason.is_none() { "pass" } else { "blocked" },
                "blocking_reason": reason,
                "boots": boots.iter().zip(&records).map(|(dir, record)| serde_json::json!({
                    "capture_dir": dir,
                    "boot_identity": record["capture"]["binding"]["qemu_process_start_identity_digest"],
                    "source_generation": record["expected_context"]["source_generation"],
                    "image": record["expected_context"]["home_persist_image"],
                    "write_stop": record["storage_write_stop"],
                    "guest_frame": record["capture"]["milestones"]["home_persist_result"],
                    "image_after": record["home_image_readback"],
                })).collect::<Vec<_>>(),
            });
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(report)?;
            file.write_all(&serde_json::to_vec_pretty(&value)?)?;
            file.sync_all()?;
            println!(
                "desktop-home: scenario={scenario:?} verdict={} report={}",
                value["verdict"].as_str().unwrap_or_default(),
                report.display()
            );
            match reason {
                None => Ok(()),
                Some(reason) => bail!("DESKTOP_HOME_PERSIST_BLOCKED: {reason}"),
            }
        }
    }
}

/// Judge one disk's boots from each run's own structured record: the acked
/// KLog2 observation of the exact guest process, the QMP stop witness, and the
/// mount of the image the stopped VM left. Text logs and screens are not read.
pub(crate) fn evaluate(
    scenario: Scenario,
    records: &[serde_json::Value],
) -> std::result::Result<(), String> {
    use crate::cmd::initial_export::HomePersistObservation as Frame;
    let fail = |boot: usize, what: &str| Err(format!("boot{}: {what}", boot + 1));
    let stop = scenario.stop();
    let expected_boots = if stop.is_some() { 3 } else { 2 };
    if records.len() != expected_boots {
        return Err(format!("{expected_boots} boots are required"));
    }
    let mut identities = Vec::new();
    let mut counter = 0u32;
    for (index, record) in records.iter().enumerate() {
        let context = &record["expected_context"];
        let binding = &record["capture"]["binding"];
        let after = &record["home_image_readback"];
        for key in [
            "capture_error",
            "qemu_error",
            "cleanup_error",
            "home_image_error",
        ] {
            if !record[key].is_null() {
                return fail(index, key);
            }
        }
        if record["capture_mode"] != "fixed_hello_probe" || record["acceptance_eligible"] != false {
            return fail(index, "not a fixed hello observation");
        }
        let identity = binding["qemu_process_start_identity_digest"].as_str();
        if identity.is_none_or(|id| id.is_empty() || identities.contains(&id)) {
            return fail(index, "the boot is not a distinct QEMU process");
        }
        identities.extend(identity);
        if context["source_generation"].as_str().is_none()
            || context["source_generation"] != records[0]["expected_context"]["source_generation"]
            || context["git_commit"] != records[0]["expected_context"]["git_commit"]
            || binding["kernel_sha256"].as_str().is_none()
            || binding["kernel_sha256"] != records[0]["capture"]["binding"]["kernel_sha256"]
        {
            return fail(index, "source or image differs between boots");
        }
        let image = &context["home_persist_image"];
        if image["path"].as_str().is_none()
            || image["path"] != records[0]["expected_context"]["home_persist_image"]["path"]
            || after["mounted"] != true
            || after["image_sha256"].as_str().is_none()
            || (index > 0
                && image["sha256_before_boot"]
                    != records[index - 1]["home_image_readback"]["image_sha256"])
        {
            return fail(
                index,
                "the disk is not the one the preceding boot left, or does not mount",
            );
        }
        let interrupted = index == 0 && stop.is_some();
        let sector = stop.map(|point| point.input()["sector"].clone());
        if image["vm_pause_at_write_sector"]
            != if interrupted {
                serde_json::json!(sector)
            } else {
                serde_json::Value::Null
            }
        {
            return fail(index, "stop point differs from the scenario");
        }
        let milestones = &record["capture"]["milestones"];
        if interrupted {
            let witness = &record["storage_write_stop"];
            if milestones["command_sent"] != true
                || !record["capture"]["observation"].is_null()
                || witness["input"]["sector"] != serde_json::json!(sector)
                || witness["query_status"]["status"] != "io-error"
                || witness["block_io_error"]["data"]["operation"] != "write"
            {
                return fail(index, "the VM was not paused at the selected write");
            }
            if !after["record"].is_null() {
                return fail(index, "a record survived a sync that never returned");
            }
            continue;
        }
        if !record["storage_write_stop"].is_null() {
            return fail(index, "unexpected stop");
        }
        let result = &milestones["home_persist_result"];
        let Ok(frame) = serde_json::from_value::<Frame>(result["decoded"].clone()) else {
            return fail(index, "no decoded guest frame");
        };
        if result["exit_status"] != 0
            || u64::from(frame.pid) != result["spawned_pid"].as_u64().unwrap_or(u64::MAX)
            || frame.attach != 0
            || frame.route_registration != -(abi::errno::EPERM as i32)
            || frame.rename_to_other_mount != -18
        {
            return fail(index, "guest frame invariants");
        }
        let holds = |seen: &crate::cmd::initial_export::HomeRecordSeen, counter: u32| {
            seen.status == 0
                && seen.counter == counter
                && seen.length == PROBE_RECORD_BYTES as i32
                && seen.intact
                && seen.digest == format!("{:016x}", probe_digest(&probe_record(counter)))
        };
        if counter == 0 {
            if frame.found.status != -(abi::errno::ENOENT as i32) {
                return fail(index, "a record exists before the first completed sync");
            }
        } else if !holds(&frame.found, counter) {
            return fail(
                index,
                "the synced record was not read back after the restart",
            );
        }
        // After an interrupted first boot the directory may or may not exist.
        let made = frame.steps[0];
        let fresh = counter == 0 && (index == 0 || made == 0);
        if !(fresh && made == 0 || !fresh && made == -(abi::errno::EEXIST as i32))
            || frame.steps[1] < 0
            || frame.steps[2] != PROBE_RECORD_BYTES as i32
            || frame.steps[3..6] != [0, 0, 0]
            || frame.steps[6] < 0
            || frame.steps[7..] != [0, 0]
            || frame.written_counter != counter + 1
            || !holds(&frame.stored, counter + 1)
        {
            return fail(index, "create, write, fsync or rename did not complete");
        }
        counter += 1;
        let on_image = &after["record"];
        if on_image["counter"] != counter
            || on_image["intact"] != true
            || on_image["bytes"] != PROBE_RECORD_BYTES
            || after["probe_directory_names"] != serde_json::json!(["record"])
        {
            return fail(index, "the stopped image does not hold the synced record");
        }
    }
    Ok(())
}

pub(crate) struct ImagePages<'a> {
    file: &'a mut File,
    pages: u32,
    // While provisioning, the descriptor at page zero is the commit record.
    pending_superblock: Option<Page>,
}

impl<'a> ImagePages<'a> {
    fn seek_page(&mut self, index: u32) -> kagiroi_vfs::Result<()> {
        if index >= self.pages {
            return Err(FsError::InvalidArgument);
        }
        self.file
            .seek(SeekFrom::Start(
                PREFIX_BYTES + u64::from(index) * PAGE as u64,
            ))
            .map(|_| ())
            .map_err(|_| FsError::Io)
    }
}

impl PageDevice for ImagePages<'_> {
    fn pages(&self) -> u32 {
        self.pages
    }

    fn read(&mut self, index: u32, out: &mut Page) -> kagiroi_vfs::Result<()> {
        self.seek_page(index)?;
        self.file.read_exact(out).map_err(|_| FsError::Io)
    }

    fn write(&mut self, index: u32, page: &Page) -> kagiroi_vfs::Result<()> {
        if index == 0 && self.pending_superblock.is_some() {
            self.pending_superblock = Some(*page);
            return Ok(());
        }
        self.seek_page(index)?;
        self.file.write_all(page).map_err(|_| FsError::Io)
    }

    fn flush(&mut self) -> kagiroi_vfs::Result<()> {
        self.file.sync_data().map_err(|_| FsError::Io)
    }
}

fn initializing(file: &mut File, len: u64) -> Result<bool> {
    if len == PREFIX_BYTES {
        return Ok(true);
    }
    if !(PREFIX_BYTES + 1..=IMAGE_BYTES).contains(&len) {
        return Ok(false);
    }
    let mut bytes = [0u8; MARKER.len()];
    let n = (len - PREFIX_BYTES).min(MARKER.len() as u64) as usize;
    file.seek(SeekFrom::Start(PREFIX_BYTES))?;
    file.read_exact(&mut bytes[..n])?;
    // A short prefix could also belong to another format. Preserve it and
    // report the incomplete upgrade instead of formatting ambiguous media.
    ensure!(
        n == MARKER.len() || bytes[..n] != MARKER[..n],
        "DESKTOP_HOME_INCOMPLETE_MARKER"
    );
    Ok(n == MARKER.len() && &bytes == MARKER)
}

/// The caller holds the image exclusively or has not published its name yet.
fn initialize(file: &mut File) -> Result<()> {
    let len = file.metadata()?.len();
    ensure!(initializing(file, len)?, "DESKTOP_HOME_UNRECOGNIZED_EXTENT");
    if len == PREFIX_BYTES {
        file.seek(SeekFrom::Start(PREFIX_BYTES))?;
        file.write_all(MARKER)?;
        file.sync_all()?;
    }
    file.set_len(IMAGE_BYTES)?;
    let device = ImagePages {
        file,
        pages: HOME_PAGES,
        pending_superblock: Some([0; PAGE]),
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let volume = Volume::format(device, rand::random(), Timestamp(i64::try_from(now)?))
        .map_err(|err| anyhow::anyhow!("DESKTOP_HOME_FORMAT: {err:?}"))?;
    let mut device = volume.into_device();
    let superblock = device
        .pending_superblock
        .take()
        .context("missing home superblock")?;
    device.file.sync_all()?;
    device
        .write(0, &superblock)
        .map_err(|err| anyhow::anyhow!("DESKTOP_HOME_PUBLISH: {err:?}"))?;
    device.file.sync_all()?;
    Ok(())
}

pub(crate) fn extend_legacy(path: &Path) -> Result<bool> {
    let mut reader = File::open(path)?;
    let length = reader.metadata()?.len();
    if !initializing(&mut reader, length)? {
        return Ok(false);
    }
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    file.try_lock().context("DESKTOP_DISK_BUSY")?;
    let len = file.metadata()?.len();
    if !initializing(&mut file, len)? {
        return Ok(false);
    }
    initialize(&mut file)?;
    Ok(true)
}

pub(crate) fn create(path: &Path) -> Result<bool> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.as_file_mut().set_len(PREFIX_BYTES)?;
    initialize(temp.as_file_mut())?;
    match temp.persist_noclobber(path) {
        Ok(_) => {
            #[cfg(unix)]
            File::open(parent)?.sync_all()?;
            Ok(true)
        }
        Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) => bail!("DESKTOP_DISK_CREATE: {}", err.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::storage::persistent_pages::PageExtent;
    use kagiroi_vfs::Backend;

    #[test]
    fn new_extent_mounts_and_leaves_the_desktop_prefix_intact_on_upgrade_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.img");
        let expected = vec![0x6d; PREFIX_BYTES as usize];
        std::fs::write(&path, &expected).unwrap();
        assert!(extend_legacy(&path).unwrap());
        assert!(!extend_legacy(&path).unwrap());
        let mut file = File::open(&path).unwrap();
        assert_eq!(file.metadata().unwrap().len(), IMAGE_BYTES);
        let mut prefix = vec![0; expected.len()];
        file.read_exact(&mut prefix).unwrap();
        assert_eq!(prefix, expected);
        let mut header = [0; 512];
        file.read_exact(&mut header).unwrap();
        let extent = PageExtent::from_header(&header, IMAGE_BYTES / 512).unwrap();
        assert_eq!(extent.pages(), HOME_PAGES);
        let volume = Volume::mount(ImagePages {
            file: &mut file,
            pages: extent.pages(),
            pending_superblock: None,
        })
        .unwrap();
        assert!(
            volume
                .info()
                .caps
                .contains(kagiroi_vfs::BackendCaps::PERSISTENT)
        );
    }

    fn store_record(path: &Path, counter: u32) {
        use kagiroi_vfs::{Create, Match, Name, Security, Stream};
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        let mut volume = Volume::mount(ImagePages {
            file: &mut file,
            pages: HOME_PAGES,
            pending_superblock: None,
        })
        .unwrap();
        let (root, now) = (volume.root(), Timestamp(1));
        let name = |bytes| Name::new(bytes).unwrap();
        let directory = volume
            .lookup(root, name(PROBE_DIRECTORY), Match::Exact)
            .or_else(|_| {
                volume.create(
                    root,
                    name(PROBE_DIRECTORY),
                    Create::Directory,
                    &Security::default(),
                    now,
                )
            })
            .unwrap();
        let _ = volume.remove(directory, name(PROBE_RECORD), now);
        let node = volume
            .create(
                directory,
                name(PROBE_RECORD),
                Create::File,
                &Security::default(),
                now,
            )
            .unwrap();
        volume
            .write(node, Stream::Data, 0, &probe_record(counter), now)
            .unwrap();
        volume.sync().unwrap();
    }

    /// One boot's record as the fixed hello observation writes it.
    fn boot(index: usize, before: &str, path: &Path, found: Option<u32>) -> serde_json::Value {
        use crate::cmd::initial_export::{HomePersistObservation as Frame, HomeRecordSeen};
        let seen = |counter: Option<u32>| match counter {
            Some(counter) => HomeRecordSeen {
                status: 0,
                counter,
                length: PROBE_RECORD_BYTES as i32,
                intact: true,
                digest: format!("{:016x}", probe_digest(&probe_record(counter))),
            },
            None => HomeRecordSeen {
                status: -2,
                counter: 0,
                length: Frame::NOT_RUN,
                intact: false,
                digest: format!("{:016x}", 0),
            },
        };
        let written = found.map_or(1, |counter| counter + 1);
        store_record(path, written);
        let frame = Frame {
            pid: 4103,
            attach: 0,
            route_registration: -1,
            rename_to_other_mount: -18,
            found: seen(found),
            stored: seen(Some(written)),
            written_counter: written,
            steps: [
                if found.is_some() { -17 } else { 0 },
                3,
                PROBE_RECORD_BYTES as i32,
                0,
                0,
                0,
                3,
                0,
                0,
            ],
        };
        serde_json::json!({
            "capture_mode": "fixed_hello_probe", "acceptance_eligible": false,
            "expected_context": {"source_generation": "sha256:source", "git_commit": "head",
                "home_persist_image": {"path": path, "sha256_before_boot": before,
                    "vm_pause_at_write_sector": null}},
            "capture": {"binding": {"qemu_process_start_identity_digest": format!("boot-{index}"),
                    "kernel_sha256": "kernel"},
                "observation": {"pid": 4103},
                "milestones": {"command_sent": true, "home_persist_result":
                    {"spawned_pid": 4103, "exit_status": 0, "decoded": frame}}},
            "home_image_readback": inspect(path).unwrap(),
        })
    }

    #[test]
    fn readback_passes_only_when_the_second_boot_reads_what_the_first_synced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("disk.img");
        assert!(create(&path).unwrap());
        let fresh = inspect(&path).unwrap();
        assert_eq!(fresh["mounted"], true);
        assert!(fresh["record"].is_null());
        assert_eq!(fresh["probe_directory_names"], serde_json::json!([]));
        let first = boot(1, fresh["image_sha256"].as_str().unwrap(), &path, None);
        let between = first["home_image_readback"]["image_sha256"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(first["home_image_readback"]["record"]["counter"], 1);
        let second = boot(2, &between, &path, Some(1));
        let boots = [first, second];
        assert_eq!(evaluate(Scenario::Readback, &boots), Ok(()));
        assert!(evaluate(Scenario::Readback, &boots[..1]).is_err());
        assert!(evaluate(Scenario::StopData, &boots).is_err());

        let change = |index: usize, pointer: &str, value: serde_json::Value| {
            let mut altered = boots.clone();
            *altered[index].pointer_mut(pointer).unwrap() = value;
            evaluate(Scenario::Readback, &altered)
        };
        let frame = "/capture/milestones/home_persist_result/decoded";
        for (index, pointer, value) in [
            // The second boot found nothing, a stale record, or damaged bytes.
            (1, format!("{frame}/found/status"), serde_json::json!(-2)),
            (1, format!("{frame}/found/counter"), serde_json::json!(0)),
            (1, format!("{frame}/found/intact"), serde_json::json!(false)),
            (
                1,
                format!("{frame}/found/digest"),
                serde_json::json!("0000000000000000"),
            ),
            // fsync or the directory sync reported a failure.
            (0, format!("{frame}/steps/3"), serde_json::json!(-5)),
            (0, format!("{frame}/steps/7"), serde_json::json!(-5)),
            // A subject published a route, or crossed mounts with rename.
            (
                0,
                format!("{frame}/route_registration"),
                serde_json::json!(0),
            ),
            (
                1,
                format!("{frame}/rename_to_other_mount"),
                serde_json::json!(0),
            ),
            // Both records came from one VM, or the disk changed between boots.
            (
                1,
                "/capture/binding/qemu_process_start_identity_digest".into(),
                serde_json::json!("boot-1"),
            ),
            (
                1,
                "/expected_context/home_persist_image/sha256_before_boot".into(),
                serde_json::json!("sha256:other"),
            ),
            (
                1,
                "/expected_context/source_generation".into(),
                serde_json::json!("sha256:edited"),
            ),
            // The stopped image disagrees with what the guest reported.
            (
                1,
                "/home_image_readback/record/counter".into(),
                serde_json::json!(1),
            ),
            (
                0,
                "/home_image_readback/mounted".into(),
                serde_json::json!(false),
            ),
            (
                1,
                "/capture/milestones/home_persist_result/exit_status".into(),
                serde_json::json!(1),
            ),
        ] {
            assert!(change(index, &pointer, value).is_err(), "{index} {pointer}");
        }
        let mut failed = boots.clone();
        failed[1]["capture_error"] = serde_json::json!("timeout");
        assert!(evaluate(Scenario::Readback, &failed).is_err());
    }

    #[test]
    fn an_interrupted_first_boot_must_leave_a_mountable_disk_without_the_record() {
        use super::super::persist_stop::StorageWriteStop;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("disk.img");
        assert!(create(&path).unwrap());
        let fresh = inspect(&path).unwrap();
        let before = fresh["image_sha256"].as_str().unwrap();
        let point = StorageWriteStop::HomeJournal;
        assert_eq!(point.input()["sector"], journal_sector());
        assert_eq!(
            StorageWriteStop::HomeData.input()["sector"],
            first_data_sector()
        );
        assert!(journal_sector() >= FIRST_LBA + 2 * SECTORS_PER_PAGE);
        assert!(first_data_sector() > journal_sector());
        let stopped = serde_json::json!({
            "capture_mode": "fixed_hello_probe", "acceptance_eligible": false,
            "expected_context": {"source_generation": "sha256:source", "git_commit": "head",
                "home_persist_image": {"path": path, "sha256_before_boot": before,
                    "vm_pause_at_write_sector": journal_sector()}},
            "capture": {"binding": {"qemu_process_start_identity_digest": "boot-1",
                    "kernel_sha256": "kernel"},
                "observation": null, "milestones": {"command_sent": true}},
            "storage_write_stop": {"input": point.input(),
                "query_status": {"status": "io-error", "running": false},
                "block_io_error": {"event": "BLOCK_IO_ERROR", "data": {"operation": "write"}}},
            "home_image_readback": fresh,
        });
        let second = boot(2, before, &path, None);
        let between = second["home_image_readback"]["image_sha256"]
            .as_str()
            .unwrap()
            .to_owned();
        let third = boot(3, &between, &path, Some(1));
        let boots = [stopped, second, third];
        assert_eq!(evaluate(Scenario::StopJournal, &boots), Ok(()));
        // The other stop point, a run that was never paused, or a record that
        // outlived the interrupted sync all fail.
        assert!(evaluate(Scenario::StopData, &boots).is_err());
        assert!(evaluate(Scenario::Readback, &boots[1..]).is_ok());
        let mut running = boots.clone();
        running[0]["storage_write_stop"]["query_status"]["status"] = serde_json::json!("running");
        assert!(evaluate(Scenario::StopJournal, &running).is_err());
        let mut survived = boots.clone();
        survived[0]["home_image_readback"] = boots[1]["home_image_readback"].clone();
        assert!(evaluate(Scenario::StopJournal, &survived).is_err());
        let mut unsent = boots.clone();
        unsent[0]["capture"]["milestones"]["command_sent"] = serde_json::json!(false);
        assert!(evaluate(Scenario::StopJournal, &unsent).is_err());
    }

    #[test]
    fn restart_finishes_only_an_explicitly_marked_provisioning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interrupted.img");
        let mut file = File::create(&path).unwrap();
        file.set_len(IMAGE_BYTES).unwrap();
        file.seek(SeekFrom::Start(PREFIX_BYTES)).unwrap();
        file.write_all(MARKER).unwrap();
        drop(file);
        assert!(extend_legacy(&path).unwrap());
        assert!(!extend_legacy(&path).unwrap());
        let partial = dir.path().join("short.img");
        let mut file = File::create(&partial).unwrap();
        file.seek(SeekFrom::Start(PREFIX_BYTES)).unwrap();
        file.write_all(&MARKER[..4]).unwrap();
        drop(file);
        assert!(
            extend_legacy(&partial)
                .unwrap_err()
                .to_string()
                .contains("INCOMPLETE_MARKER")
        );
        assert_eq!(std::fs::metadata(&partial).unwrap().len(), PREFIX_BYTES + 4);
        let other = dir.path().join("other.img");
        let mut file = File::create(&other).unwrap();
        file.set_len(PREFIX_BYTES + 512).unwrap();
        file.seek(SeekFrom::Start(PREFIX_BYTES)).unwrap();
        file.write_all(b"KGWSD001").unwrap();
        drop(file);
        assert!(!extend_legacy(&other).unwrap());
        let mut file = File::open(&other).unwrap();
        file.seek(SeekFrom::Start(PREFIX_BYTES)).unwrap();
        let mut bytes = [0; 8];
        file.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"KGWSD001");
        assert_eq!(file.metadata().unwrap().len(), PREFIX_BYTES + 512);
    }
}
