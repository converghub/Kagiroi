//! デスクトップのディスク（xtask の `--desktop-disk`）を作り、置き場の像をその中に置く（`kagiroi-pkg disk create`）。
//!
//! 形は xtask の `desktop_home::create`（`xtask/src/storage/desktop_home.rs`）と同じ: 先頭の 8 MiB
//! （`abi::storage::persistent_pages::FIRST_LBA` の前。StorageOS のスナップショットと名前付きの
//! ファイルの場所）は 0、そのあとに `/home` の範囲（16,384 ページ、`kagiroi_vfs` の `Volume::format`、
//! ページ 0 の見出しを最後に書く）。ここまでで 72 MiB。置き場の像は、`/home` の範囲の終わりを 1 MiB に
//! 切り上げた所から後ろ（[`kagiroi_pkg_format::image_read::desktop_disk_region`]）に置き、ディスクは
//! 像の終わりまで伸ばす（大きさの上限は無い）。xtask は 72 MiB より長いディスクをそのまま使う。
//!
//! 作りかけは名前の無い一時のファイルに書き、でき上がってから名前を付ける。
use crate::fsx;
use crate::image::build_image_on_disk;
use crate::store::Store;
use abi::storage::persistent_pages::FIRST_LBA;
use anyhow::{Context, Result};
use kagiroi_pkg_format::Sha256Digest;
use kagiroi_vfs::volume::{PAGE, Page, PageDevice, Volume};
use kagiroi_vfs::{Error as FsError, Timestamp};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// `/home` の範囲の前（xtask の `PREFIX_BYTES`）。
pub const PREFIX_BYTES: u64 = FIRST_LBA * 512;
/// `/home` の範囲のページ数（xtask の `HOME_PAGES`）。
pub const HOME_PAGES: u32 = 16 * 1024;
/// 置き場の無いデスクトップのディスクの大きさ（xtask の `IMAGE_BYTES`、72 MiB）。
pub const DESKTOP_DISK_BYTES: u64 = PREFIX_BYTES + HOME_PAGES as u64 * PAGE as u64;

struct HomePages<'a> {
    file: &'a mut File,
    pending_superblock: Option<Page>,
}

impl HomePages<'_> {
    fn seek_page(&mut self, index: u32) -> kagiroi_vfs::Result<()> {
        if index >= HOME_PAGES {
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

impl PageDevice for HomePages<'_> {
    fn pages(&self) -> u32 {
        HOME_PAGES
    }

    fn read(&mut self, index: u32, out: &mut Page) -> kagiroi_vfs::Result<()> {
        self.seek_page(index)?;
        self.file.read_exact(out).map_err(|_| FsError::Io)
    }

    fn write(&mut self, index: u32, page: &Page) -> kagiroi_vfs::Result<()> {
        // 作るあいだ、ページ 0 の見出しは最後に書く（xtask と同じ）。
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

/// `/home` の範囲の印（16 バイト）。時刻と出力の場所から作る（同じ印のディスクができにくければよい）。
fn volume_id(out: &Path, now: u128) -> [u8; 16] {
    let digest =
        Sha256Digest::of(format!("{}\0{now}\0{}", out.display(), std::process::id()).as_bytes());
    let mut id = [0u8; 16];
    id.copy_from_slice(&digest.0[..16]);
    id
}

/// 置き場の無いデスクトップのディスク（72 MiB）を `file` に書く。
fn format_desktop_disk(file: &mut File, out: &Path) -> Result<()> {
    file.set_len(DESKTOP_DISK_BYTES)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let device = HomePages {
        file,
        pending_superblock: Some([0; PAGE]),
    };
    let volume = Volume::format(device, volume_id(out, now), Timestamp(i64::try_from(now)?))
        .map_err(|err| anyhow::anyhow!("/home の範囲を作れない: {err:?}"))?;
    let mut device = volume.into_device();
    let superblock = device
        .pending_superblock
        .take()
        .context("/home の範囲の見出しが無い")?;
    device.file.sync_all()?;
    device
        .write(0, &superblock)
        .map_err(|err| anyhow::anyhow!("/home の範囲の見出しを書けない: {err:?}"))?;
    device.file.sync_all()?;
    Ok(())
}

/// `/home` の範囲を `kagiroi_vfs` で開けることを確かめ、範囲の印を返す。
pub fn mount_home(path: &Path) -> Result<[u8; 16]> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let device = HomePages {
        file: &mut file,
        pending_superblock: None,
    };
    let volume =
        Volume::mount(device).map_err(|err| anyhow::anyhow!("/home の範囲を開けない: {err:?}"))?;
    Ok(volume.id())
}

/// デスクトップのディスクを `out`（まだ無い場所）に作る。`store` があれば、その全部の世代を
/// 置き場の像としてディスクの中に置く。
pub fn create_disk(out: &Path, store: Option<&Store>, spare_bytes: u64) -> Result<Value> {
    fsx::write_output(out, 0o644, |file, temp| {
        format_desktop_disk(file, out)?;
        mount_home(temp)?;
        let image = if let Some(store) = store {
            let mut image = build_image_on_disk(store, temp)?;
            image["image"] = json!(out.display().to_string());
            Some(image)
        } else {
            None
        };
        // 後ろの余り（穴のまま。ゲストの装置の大きさは起動のときのファイルの大きさ）。
        let used = file.metadata()?.len();
        let bytes = used
            .checked_add(spare_bytes)
            .context("ディスクが大きすぎる")?;
        file.set_len(bytes)?;
        Ok(json!({
            "schema": "kagiroi.pkg.desktop_disk.v1",
            "disk": out.display().to_string(),
            "disk_bytes": bytes,
            "home_offset": PREFIX_BYTES,
            "home_pages": HOME_PAGES,
            "spare_bytes": spare_bytes,
            "store_image": image,
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }))
    })
}
