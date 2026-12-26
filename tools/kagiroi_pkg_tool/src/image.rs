//! 置き場のディスクの像（`kagiroi-pkg image`）。形の決まりは [`kagiroi_pkg_format::image`]。
//!
//! - `build`: 置き場の全部の世代と、それが指すパッケージ（説明書き、署名、木の索引、ファイルの
//!   中身）を、中身に合わせた大きさの像にする。同じ置き場からはいつも同じバイト列になる。
//! - `update`: 置き場に増えた世代とパッケージを、像の使っている範囲の後ろに書き足し、新しい
//!   索引を書き、使っていない方の見出しの枠を書き換える（前の中身と索引は残る）。
//! - `switch`: 今の世代だけを変える（見出しの枠の書き換えだけ）。ゲストの中で行う切り替えと同じ。
//! - `tidy`: 古い世代と、それだけが使っていた中身を除いて、ディスクの像を作り直す。
//! - `verify`: 見出し、索引、全部の中身の SHA-256、説明書き・木・署名・世代のつながりを確かめる。
//! - `list`・`read`: 世代とパッケージを並べる。`/opt/kagiroi/pkg/<名前>/<パス>` を今の世代で引いて
//!   ファイルを取り出す（ゲストで像を読む側がすることの、ホストでの手本）。
use crate::error::ToolError;
use crate::fsx;
use crate::store::Store;
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::host_note::{self, HostNote};
use kagiroi_pkg_format::image::{
    CurrentGeneration, DATA_START_BLOCK, GateRef, GenerationRef, IMAGE_BLOCK_BYTES, ImageIndex,
    ObjectRef, PackageRef, RollbackRef, Superblock, blocks_for, choose_superblock,
};
use kagiroi_pkg_format::image_read::{
    ImageReadError, ImageReader as FormatReader, ReadAt, ReadLimits, check_index_update,
    check_slot_update, desktop_disk_region, desktop_home_header_offset,
};
use kagiroi_pkg_format::trial_note::{self, TrialNote};
use kagiroi_pkg_format::{
    Generation, GenerationPointer, Manifest, Profile, Sha256Digest, Signature, SignedKind, Tree,
    TreeEntryKind,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// ゲストで prefix のパッケージが見える場所（rootfs を組むときの置き場所と同じ）。
pub const PREFIX_MOUNT: &str = "/opt/kagiroi/pkg/";
const BLOCK: u64 = IMAGE_BLOCK_BYTES;

#[cfg(test)]
mod tests;

fn image_error(reason: &'static str) -> anyhow::Error {
    kagiroi_pkg_format::Error::ImageFormat { reason }.into()
}

fn next_sequence(header: &Superblock) -> Result<u64> {
    header
        .sequence
        .checked_add(1)
        .ok_or_else(|| image_error("見出しの連番が上限に達した"))
}

/// 空ファイルは像に中身を置かない。索引の値も空列のハッシュに限る。
fn check_empty_file(expected: &Sha256Digest) -> Result<()> {
    let actual = Sha256Digest::of(&[]);
    if *expected != actual {
        bail!(kagiroi_pkg_format::Error::DigestMismatch {
            what: "像の空ファイル",
            expected: *expected,
            actual,
        });
    }
    Ok(())
}

/// 像に置く中身の出どころ。
enum Source<'a> {
    Bytes(Vec<u8>),
    StoreObject(&'a Store, u64),
}

/// 置き場から集めた、像に置くもの。
struct Collected {
    /// 置く順（決まった順）。
    order: Vec<Sha256Digest>,
    bytes: BTreeMap<Sha256Digest, Vec<u8>>,
    files: BTreeMap<Sha256Digest, u64>,
    packages: Vec<PackageRef>,
    generations: Vec<GenerationRef>,
    gates: Vec<GateRef>,
    /// 置き場には無い。像を作り直すときに、前の像から移す。
    rollbacks: Vec<RollbackRef>,
}

/// 世代の ID は親の番号と ID を含む。親だけを畳んだときも、その関係を像に残す。
fn compacted_parent(id: Sha256Digest) -> Vec<u8> {
    format!("kagiroi-pkg-compacted-parent-v1 {id}\n").into_bytes()
}

/// 置き場の全部の世代と、それが指すものを集める。順は、世代の記録（profile、番号の順）、
/// パッケージ（名前、id の順）ごとに説明書き・署名・木の索引・ファイルの中身（木の順）。
fn collect(store: &Store) -> Result<Collected> {
    let mut out = Collected {
        order: Vec::new(),
        bytes: BTreeMap::new(),
        files: BTreeMap::new(),
        packages: Vec::new(),
        generations: Vec::new(),
        gates: Vec::new(),
        rollbacks: Vec::new(),
    };
    let mut seen: BTreeSet<Sha256Digest> = BTreeSet::new();
    fn push_bytes(
        out: &mut Collected,
        seen: &mut BTreeSet<Sha256Digest>,
        bytes: Vec<u8>,
    ) -> Sha256Digest {
        let sha = Sha256Digest::of(&bytes);
        if seen.insert(sha) {
            out.order.push(sha);
            out.bytes.insert(sha, bytes);
        }
        sha
    }
    let mut package_ids = BTreeSet::new();
    let mut manifests = BTreeMap::new();
    for profile in Profile::STORED {
        store.visit_history(profile, |generation, id, compacted| {
            store.check_cached_packages(generation, &mut manifests)?;
            if compacted {
                push_bytes(&mut out, &mut seen, compacted_parent(id));
            }
            let sha = push_bytes(&mut out, &mut seen, generation.to_canonical().into_bytes());
            if sha != id {
                bail!(kagiroi_pkg_format::Error::DigestMismatch {
                    what: "世代の記録",
                    expected: id,
                    actual: sha,
                });
            }
            out.generations.push(GenerationRef {
                profile,
                number: generation.number,
                id,
            });
            for package in &generation.packages {
                package_ids.insert((package.name.clone(), package.id));
            }
            Ok(())
        })?;
    }
    let mut file_sizes = BTreeMap::new();
    let gates = store.gate_ids()?;
    let mut file_order: Vec<(Sha256Digest, u64)> = Vec::new();
    let objects = store.objects();
    for (_, id) in &package_ids {
        // package_ids は名前と ID の順で重複を除き、世代の読み取り時に両方を照合済み。
        let record = manifests
            .remove(id)
            .ok_or(kagiroi_pkg_format::Error::GenerationUnknownPackage { id: *id })?;
        let manifest = &record.manifest;
        let manifest_sha = push_bytes(&mut out, &mut seen, record.bytes);
        if manifest_sha != *id {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "説明書き",
                expected: *id,
                actual: manifest_sha,
            });
        }
        let signature = record
            .signature
            .map(|bytes| push_bytes(&mut out, &mut seen, bytes));
        let tree_digest = manifest.tree.expect("canonical manifest has a tree");
        let tree = store.load_tree(&tree_digest)?;
        crate::pack::check_manifest_against_tree(manifest, &tree, &objects)?;
        let tree_sha = push_bytes(&mut out, &mut seen, tree.encode());
        debug_assert_eq!(tree_sha, tree_digest);
        out.packages.push(PackageRef {
            id: *id,
            tree: tree_digest,
            signature,
        });
        // 関門の記録の要約と署名（置き場にあれば）。
        if gates.contains(id) {
            let gate_dir = crate::gate::store_gate_dir(store, id);
            let (record, gate, gate_signature) = crate::gate::read_gate(&gate_dir)?;
            crate::gate::check_subject(&record, id, &manifest.name)?;
            let gate = push_bytes(&mut out, &mut seen, gate);
            let gate_signature = push_bytes(&mut out, &mut seen, gate_signature);
            out.gates.push(GateRef {
                package: *id,
                gate,
                signature: gate_signature,
            });
        }
        for entry in tree.entries() {
            if let TreeEntryKind::File { size, sha256, .. } = &entry.kind {
                if let Some(previous) = file_sizes.insert(*sha256, *size) {
                    crate::objects::check_size(sha256, *size, previous)?;
                } else if *size > 0 {
                    file_order.push((*sha256, *size));
                } else {
                    check_empty_file(sha256)?;
                }
            }
        }
    }
    for (sha, size) in file_order {
        if seen.insert(sha) {
            out.order.push(sha);
            out.files.insert(sha, size);
        }
    }
    Ok(out)
}

/// 中身を 1 つ書く（ブロックの境目から。残りは 0 で埋める）。書いたものの SHA-256 を確かめる。
fn write_object(
    out: &mut BufWriter<File>,
    sha: &Sha256Digest,
    source: Source<'_>,
    offset: u64,
) -> Result<ObjectRef> {
    let length = match source {
        Source::Bytes(bytes) => {
            out.write_all(&bytes)?;
            bytes.len() as u64
        }
        Source::StoreObject(store, size) => store.objects().copy_verified(sha, size, out)?,
    };
    let pad = blocks_for(length) * BLOCK - length;
    out.write_all(&vec![0u8; pad as usize])?;
    Ok(ObjectRef {
        sha256: *sha,
        offset,
        length,
    })
}

fn current_of(store: &Store, profile: Profile) -> Result<CurrentGeneration> {
    let (generation, id) = store.current(profile)?;
    Ok(CurrentGeneration {
        number: generation.number,
        id,
    })
}

/// 像の置き場所: 像のファイルそのもの（先頭から）か、デスクトップのディスクの中の置き場の範囲。
#[derive(Debug, Clone)]
pub struct ImageAt {
    pub path: PathBuf,
    /// 像の先頭のバイト位置。
    pub base: u64,
    /// デスクトップのディスクの中の範囲か。
    pub disk: bool,
}

impl ImageAt {
    /// 像のファイル。
    pub fn file(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            base: 0,
            disk: false,
        }
    }

    /// デスクトップのディスクの中の置き場の範囲（`/home` の範囲の後ろ。
    /// [`kagiroi_pkg_format::image_read::desktop_disk_region`]）。
    pub fn disk(path: &Path) -> Result<Self> {
        let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
        let len = file.metadata()?.len();
        let mut sector = [0u8; 512];
        let base = (|| {
            file.seek(SeekFrom::Start(desktop_home_header_offset()))
                .ok()?;
            file.read_exact(&mut sector).ok()?;
            desktop_disk_region(&sector, len)
        })()
        .ok_or_else(|| ToolError::DiskRegion {
            path: path.display().to_string(),
            reason: "/home の範囲の見出し（KGPV0001）が無いか合わない",
        })?;
        Ok(Self {
            path: path.to_path_buf(),
            base,
            disk: true,
        })
    }

    /// 範囲に像（確かめの合う見出しの枠）があるか。
    fn has_image(&self) -> Result<bool> {
        let mut file = File::open(&self.path)?;
        if file.metadata()?.len() < self.base + 2 * BLOCK {
            return Ok(false);
        }
        let mut slots = vec![0u8; (2 * BLOCK) as usize];
        file.seek(SeekFrom::Start(self.base))?;
        file.read_exact(&mut slots)?;
        Ok(choose_superblock(&slots[..BLOCK as usize], &slots[BLOCK as usize..]).is_ok())
    }
}

/// ファイルの中の像（`base` から）を読む口。
pub struct FileRegion {
    file: File,
    base: u64,
    len: u64,
}

impl FileRegion {
    fn open(at: &ImageAt) -> Result<Self> {
        let file = File::open(&at.path).with_context(|| format!("open {}", at.path.display()))?;
        let len = file.metadata()?.len().saturating_sub(at.base);
        Ok(Self {
            file,
            base: at.base,
            len,
        })
    }
}

impl ReadAt for FileRegion {
    fn read_exact_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), ImageReadError> {
        let at = self.base.checked_add(offset).ok_or(ImageReadError::Read)?;
        self.file
            .seek(SeekFrom::Start(at))
            .map_err(|_| ImageReadError::Read)?;
        self.file.read_exact(out).map_err(|_| ImageReadError::Read)
    }

    fn len(&self) -> u64 {
        self.len
    }
}

/// ホストで読むときの量（像そのものに上限は無い。丸ごと持つのは説明書き・木・索引など）。
pub(crate) const HOST_LIMITS: ReadLimits = ReadLimits {
    whole_bytes: 1 << 30,
    window_bytes: 1 << 20,
};

/// 置き場から像を作る。`out` はまだ無い場所。
pub fn build_image(store: &Store, out: &Path) -> Result<Value> {
    fsx::ensure_absent(out)?;
    let _lock = store.snapshot_lock()?;
    fsx::write_output(out, 0o644, |file, _| {
        let collected = collect(store)?;
        let (superblock, index) = write_new_image(store, &collected, file.try_clone()?, 0)?;
        Ok(summary(&ImageAt::file(out), 0, &superblock, &index))
    })
}

/// 置き場から、デスクトップのディスクの置き場の範囲に像を作る（範囲にまだ像が無いこと）。
/// ディスクは像の終わりまで伸ばす（大きさの上限は無い）。見出しの枠は最後に書くので、途中で
/// 止まっても範囲に像は無いまま。
pub fn build_image_on_disk(store: &Store, disk: &Path) -> Result<Value> {
    let at = ImageAt::disk(disk)?;
    if at.has_image()? {
        bail!(ToolError::DiskRegion {
            path: disk.display().to_string(),
            reason: "もう像がある（書き足すのは image update --disk）",
        });
    }
    let _lock = store.snapshot_lock()?;
    let collected = collect(store)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(disk)
        .with_context(|| format!("open {}", disk.display()))?;
    if file.metadata()?.len() < at.base + 2 * BLOCK {
        file.set_len(at.base + 2 * BLOCK)?;
    }
    let (superblock, index) = write_new_image(store, &collected, file, at.base)?;
    Ok(summary(&at, 0, &superblock, &index))
}

/// 像を `file` の `base` から書く（見出しの枠 0 を最後に）。
fn write_new_image(
    store: &Store,
    collected: &Collected,
    file: File,
    base: u64,
) -> Result<(Superblock, ImageIndex)> {
    let mut writer = BufWriter::new(file);
    writer.seek(SeekFrom::Start(base))?;
    writer.write_all(&vec![0u8; (DATA_START_BLOCK * BLOCK) as usize])?;
    let mut block = DATA_START_BLOCK;
    let mut objects = Vec::with_capacity(collected.order.len());
    for sha in &collected.order {
        let source = match collected.bytes.get(sha) {
            Some(bytes) => Source::Bytes(bytes.clone()),
            None => Source::StoreObject(store, collected.files[sha]),
        };
        let object = write_object(&mut writer, sha, source, block * BLOCK)?;
        block += blocks_for(object.length);
        objects.push(object);
    }
    let index = ImageIndex::new(
        objects,
        collected.packages.clone(),
        collected.generations.clone(),
    )?
    .with_gates(collected.gates.clone())?
    .with_rollbacks(collected.rollbacks.clone())?;
    let index_bytes = index.encode();
    let index_offset = block * BLOCK;
    writer.write_all(&index_bytes)?;
    let pad = blocks_for(index_bytes.len() as u64) * BLOCK - index_bytes.len() as u64;
    writer.write_all(&vec![0u8; pad as usize])?;
    block += blocks_for(index_bytes.len() as u64);
    let superblock = Superblock {
        sequence: 1,
        used_blocks: block,
        index_offset,
        index_length: index_bytes.len() as u64,
        index_sha256: Sha256Digest::of(&index_bytes),
        arch: store.arch(),
        system: current_of(store, Profile::System)?,
        user: current_of(store, Profile::User)?,
    };
    let mut file = writer.into_inner().map_err(|e| e.into_error())?;
    file.sync_all()?;
    file.seek(SeekFrom::Start(base))?;
    file.write_all(&superblock.encode()?)?;
    file.sync_all()?;
    Ok((superblock, index))
}

fn summary(at: &ImageAt, slot: usize, superblock: &Superblock, index: &ImageIndex) -> Value {
    json!({
        "schema": "kagiroi.pkg.store_image.v1",
        "image": at.path.display().to_string(),
        "disk": at.disk,
        "base": at.base,
        "slot": slot,
        "sequence": superblock.sequence,
        "image_bytes": superblock.used_blocks * BLOCK,
        "used_blocks": superblock.used_blocks,
        "index_offset": superblock.index_offset,
        "index_length": superblock.index_length,
        "index_sha256": superblock.index_sha256.to_text(),
        "objects": index.objects.len(),
        "object_bytes": index.objects.iter().map(|o| o.length).sum::<u64>(),
        "packages": index.packages.len(),
        "generations": index.generations.len(),
        "rollback_records": index.rollbacks.len(),
        "gate_records": index.gates.len(),
        "current": {
            "system": {"number": superblock.system.number, "id": superblock.system.id.to_text()},
            "user": {"number": superblock.user.number, "id": superblock.user.id.to_text()},
        },
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    })
}

/// 像を読むもの。引く順番と確かめは [`kagiroi_pkg_format::image_read`]（ゲストと同じ）。
pub struct ImageReader {
    inner: FormatReader<FileRegion>,
    pub slot: usize,
    pub superblock: Superblock,
    pub index: ImageIndex,
}

impl ImageReader {
    pub fn open(at: &ImageAt) -> Result<Self> {
        let inner = FormatReader::open(FileRegion::open(at)?, HOST_LIMITS)?;
        Ok(Self {
            slot: inner.slot(),
            superblock: *inner.superblock(),
            index: inner.index().clone(),
            inner,
        })
    }

    fn open_for_store(at: &ImageAt, store: &Store) -> Result<Self> {
        let reader = Self::open(at)?;
        if reader.superblock.arch != store.arch() {
            bail!(ToolError::ArchMismatch {
                store: store.arch().as_str().into(),
                package: reader.superblock.arch.as_str().into(),
            });
        }
        Ok(reader)
    }

    /// 中身を読む（SHA-256 を確かめる）。
    pub fn read_object(&mut self, sha: &Sha256Digest) -> Result<Vec<u8>> {
        Ok(self.inner.object(sha, "像の中身")?)
    }

    /// 中身を `out` に書き写す（窓で流しながら SHA-256 を確かめる）。
    pub fn copy_object(&mut self, sha: &Sha256Digest, out: &mut impl Write) -> Result<u64> {
        let object = *self
            .index
            .object(sha)
            .ok_or_else(|| ToolError::ObjectMissing {
                sha256: sha.to_text(),
            })?;
        let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
        let mut buffer = vec![0u8; HOST_LIMITS.window_bytes];
        let mut done = 0u64;
        while done < object.length {
            let n = (object.length - done).min(buffer.len() as u64) as usize;
            self.inner
                .source_mut()
                .read_exact_at(object.offset + done, &mut buffer[..n])?;
            sha2::Digest::update(&mut hasher, &buffer[..n]);
            out.write_all(&buffer[..n])?;
            done += n as u64;
        }
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&sha2::Digest::finalize(hasher));
        if Sha256Digest(digest) != *sha {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "像の中身",
                expected: *sha,
                actual: Sha256Digest(digest),
            });
        }
        Ok(done)
    }

    /// 像の `offset` から `out` を読む（確かめない。詰め物を見るときなど）。
    pub(crate) fn read_raw(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
        Ok(self.inner.source_mut().read_exact_at(offset, out)?)
    }

    pub fn generation(&mut self, profile: Profile, number: u64) -> Result<Generation> {
        if self.index.generation(profile, number).is_none() {
            bail!(ToolError::UnknownGeneration { number });
        }
        Ok(self.inner.generation(profile, number)?)
    }

    fn checked_generation(&mut self, entry: GenerationRef) -> Result<Generation> {
        let generation = self.generation(entry.profile, entry.number)?;
        if let Some(link) = generation.previous
            && self.compacted(&generation, link.number)?
        {
            return Ok(generation);
        }
        generation.check_previous(|profile, number| {
            self.index.generation(profile, number).map(|entry| entry.id)
        })?;
        Ok(generation)
    }

    fn compacted(&mut self, generation: &Generation, parent: u64) -> Result<bool> {
        if self.index.generation(generation.profile, parent).is_some() {
            return Ok(false);
        }
        let marker = compacted_parent(generation.id());
        let digest = Sha256Digest::of(&marker);
        Ok(self.index.object(&digest).is_some() && self.read_object(&digest)? == marker)
    }

    fn read_entry_head(&mut self, sha: &Sha256Digest) -> Result<Vec<u8>> {
        if *sha == Sha256Digest::of(&[]) {
            return Ok(Vec::new());
        }
        let object = self
            .index
            .object(sha)
            .ok_or_else(|| ToolError::ObjectMissing {
                sha256: sha.to_text(),
            })?;
        let length = object
            .length
            .min(kagiroi_pkg_format::abi_map::ENTRY_HEAD_BYTES as u64);
        let mut head = vec![0; length as usize];
        self.read_raw(object.offset, &mut head)?;
        Ok(head)
    }

    pub fn current(&mut self, profile: Profile) -> Result<Generation> {
        Ok(self.inner.current(profile)?)
    }

    pub fn manifest(&mut self, id: &Sha256Digest) -> Result<Manifest> {
        if self.index.package(id).is_none() {
            bail!(kagiroi_pkg_format::Error::GenerationUnknownPackage { id: *id });
        }
        Ok(self.inner.manifest(id)?)
    }

    pub fn tree(&mut self, digest: &Sha256Digest) -> Result<Tree> {
        Ok(self.inner.tree(digest)?)
    }

    /// 戻した記録（ゲストの DisplayOS が、監督が試用で戻したときに書いたもの）。
    pub fn rollbacks(&mut self) -> Result<Vec<kagiroi_pkg_format::rollback::RollbackRecord>> {
        Ok(self.inner.rollbacks()?)
    }
}

/// 戻した記録の JSON（ゲストの `pkg gens --json` と同じ項目の名前）。
pub fn rollback_json(record: &kagiroi_pkg_format::rollback::RollbackRecord) -> Value {
    json!({
        "profile": record.profile.as_str(),
        "package": record.package.to_text(),
        "name": record.name,
        "version": record.version,
        "back_to": record.back_to,
        "from_generation": record.from_generation,
        "to_generation": record.to_generation,
        "reason": record.reason,
        "by": record.by,
        "session": record.session,
        "seq": record.seq,
        "at_unix_ms": record.at_unix_ms,
        "sequence": record.sequence,
    })
}

/// 見出しの枠を書く（`slot` は 0 か 1）。
fn write_slot(at: &ImageAt, slot: usize, superblock: &Superblock) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .open(&at.path)
        .with_context(|| format!("open {}", at.path.display()))?;
    file.seek(SeekFrom::Start(at.base + slot as u64 * BLOCK))?;
    file.write_all(&superblock.encode()?)?;
    file.sync_all()?;
    Ok(())
}

/// 置き場に増えたものを像に書き足し、今の世代を置き場に合わせる。
pub fn update_image(store: &Store, at: &ImageAt) -> Result<Value> {
    append_from_store(store, at, false)
}

/// 置き場に増えたものを像の後ろに置くが、見出しの枠は書き換えない。次の枠（提案）を、前の使って
/// いる範囲の直後のブロックに置き、中身と索引をその後ろに置く。ゲストの `pkg add` が提案を見つけ、
/// 判定と確認のあとで、今使っていない枠に書く（StorageOS が書き手の決まりで確かめる）。ゲストが
/// 動いているあいだに流してよいのは、ゲストが同じ範囲に書いていないときだけ（ディスクの大きさは
/// 起動のときに決まるので、`disk create --spare-bytes` で余りを作っておく）。
pub fn stage_image(store: &Store, at: &ImageAt) -> Result<Value> {
    append_from_store(store, at, true)
}

/// [`stage_image`] の提案がまだ像の後ろにあれば、その枠（ゲストの `pkg add`・`update` が見つけるもの）。
fn staged(at: &ImageAt, current: &Superblock) -> Result<Option<Superblock>> {
    let mut region = FileRegion::open(at)?;
    let offset = current.used_blocks * BLOCK;
    if region.len() < offset + BLOCK {
        return Ok(None);
    }
    let mut block = vec![0u8; BLOCK as usize];
    region.read_exact_at(offset, &mut block)?;
    Ok(check_slot_update(current, &block).ok())
}

/// 動いているデスクトップへの知らせ（[`host_note`]）を置く。`None` なら消す。
pub fn note_image(at: &ImageAt, note: Option<&HostNote>) -> Result<Value> {
    let current = ImageReader::open(at)?.superblock;
    let place = host_note::place(&current, staged(at, &current)?.as_ref());
    let block = match note {
        Some(note) => note
            .encode()
            .ok_or_else(|| image_error("知らせの名前が長い"))?,
        None => vec![0; BLOCK as usize],
    };
    let mut file = OpenOptions::new().write(true).open(&at.path)?;
    // Past the end there is no disk for the guest: nothing is told.
    let told = file.metadata()?.len() >= at.base + place + BLOCK;
    if told {
        file.seek(SeekFrom::Start(at.base + place))?;
        file.write_all(&block)?;
    }
    Ok(json!({
        "schema": "kagiroi.pkg.store_image_note.v1",
        "told": told,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

/// まだ入っていない提案を取り下げる（提案の枠を 0 にする）。次の提案を同じ場所に書く前に流す。
pub fn withdraw_image(at: &ImageAt) -> Result<Value> {
    let current = ImageReader::open(at)?.superblock;
    let withdrawn = staged(at, &current)?.is_some();
    if withdrawn {
        let mut file = OpenOptions::new().write(true).open(&at.path)?;
        file.seek(SeekFrom::Start(at.base + current.used_blocks * BLOCK))?;
        file.write_all(&vec![0u8; BLOCK as usize])?;
        file.sync_all()?;
    }
    Ok(json!({
        "schema": "kagiroi.pkg.store_image_withdraw.v1",
        "image": at.path.display().to_string(),
        "sequence": current.sequence,
        "withdrawn": withdrawn,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

/// 置き場を像に合わせる。次の更新を置き場で作る前に流す。
pub fn follow_image(store: &Store, at: &ImageAt) -> Result<Value> {
    let _lock = store.snapshot_lock()?;
    let mut reader = ImageReader::open_for_store(at, store)?;
    let held = reader.index.generations.iter();
    let held = held.map(|held| (held.profile, held.number)).collect();
    let there = generations(&mut reader, held)?;
    store.follow_locked(&there, &currents(&reader.superblock))
}

/// 像にある世代 `held` の記録。
fn generations(
    reader: &mut ImageReader,
    held: BTreeSet<(Profile, u64)>,
) -> Result<BTreeMap<(Profile, u64), Generation>> {
    held.into_iter()
        .map(|(profile, number)| {
            let entry = reader
                .index
                .generation(profile, number)
                .copied()
                .ok_or(ToolError::UnknownGeneration { number })?;
            Ok(((profile, number), reader.checked_generation(entry)?))
        })
        .collect()
}

/// 像の今の世代。
fn currents(superblock: &Superblock) -> [GenerationPointer; 2] {
    Profile::ALL.map(|profile| {
        let now = superblock.current(profile);
        GenerationPointer {
            profile,
            number: now.number,
            id: now.id,
        }
    })
}

/// 古い世代を畳む: どちらかの種類の世代が `keep` の 2 倍を超えていたら、新しい方から `keep` 個と、
/// 今の世代と、その一つ前だけを残して、ディスクの像を作り直す（像は書き足すだけなので、放っておくと
/// 増え続ける）。世代の番号と ID、`/home`、残るパッケージの戻した記録、試用の記録は変わらない。
/// まだ入っていない提案は除かれる。デスクトップがディスクを使っていないときに流す。
///
/// 新しいディスクは隣に作り、できてから名前を替える。先に置き場から消すので、途中で止まっても、
/// 置き場の世代はディスクの世代の一部のまま。
pub fn tidy_image(store: &Store, disk: &Path, keep: usize) -> Result<Value> {
    let _lock = store.snapshot_lock()?;
    let at = ImageAt::disk(disk)?;
    let mut reader = ImageReader::open_for_store(&at, store)?;
    let old = reader.superblock;
    let mut held = BTreeSet::new();
    let mut many = false;
    for profile in Profile::ALL {
        let mut numbers: Vec<u64> = reader
            .index
            .generations
            .iter()
            .filter(|held| held.profile == profile)
            .map(|held| held.number)
            .collect();
        numbers.sort_unstable();
        many |= numbers.len() > keep.saturating_mul(2);
        let now = reader.current(profile)?;
        let before = now.previous.map(|before| before.number);
        let newest = numbers.len().saturating_sub(keep);
        held.extend(numbers.iter().enumerate().filter_map(|(place, number)| {
            let wanted = place >= newest || *number == now.number || Some(*number) == before;
            wanted.then_some((profile, *number))
        }));
    }
    let mut dropped = 0;
    if many {
        held.extend(
            reader
                .index
                .shelf()
                .map(|shelf| (Profile::Shelf, shelf.number)),
        );
        dropped = reader.index.generations.len() - held.len();
        let there = generations(&mut reader, held)?;
        store.follow_locked(&there, &currents(&old))?;
        let parent = disk.parent().unwrap_or(Path::new("."));
        let temp = ImageAt {
            path: parent.join(fsx::temp_name("tidy-disk")),
            ..at.clone()
        };
        let done = rewrite(store, &at, &mut reader, &temp).and_then(|()| {
            fs::rename(&temp.path, disk)?;
            fsx::sync_dir(parent)
        });
        if done.is_err() {
            let _ = fs::remove_file(&temp.path);
        }
        done?;
    }
    let used = ImageReader::open(&at)?.superblock.used_blocks;
    Ok(json!({
        "schema": "kagiroi.pkg.store_image_tidy.v1",
        "disk": disk.display().to_string(),
        "dropped_generations": dropped,
        "freed_bytes": old.used_blocks.saturating_sub(used) * BLOCK,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

/// `at` のディスクと同じで、置き場の範囲だけが今の `store` の像になったものを `to` に作る。
fn rewrite(store: &Store, at: &ImageAt, reader: &mut ImageReader, to: &ImageAt) -> Result<()> {
    let mut collected = collect(store)?;
    for rollback in &reader.index.rollbacks.clone() {
        if collected.packages.iter().any(|p| p.id == rollback.package) {
            let record = reader.read_object(&rollback.record)?;
            collected.order.push(rollback.record);
            collected.bytes.insert(rollback.record, record);
            collected.rollbacks.push(*rollback);
        }
    }
    let source = File::open(&at.path)?;
    let (length, mode) = (source.metadata()?.len(), source.metadata()?.permissions());
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&to.path)
        .with_context(|| format!("create {}", to.path.display()))?;
    file.set_permissions(mode)?;
    std::io::copy(&mut source.take(at.base), &mut file)?;
    write_new_image(store, &collected, file, at.base)?;
    let new = ImageReader::open(to)?;
    if currents(&new.superblock) != currents(&reader.superblock) {
        bail!(image_error("作り直した像の今の世代が違う"));
    }
    let used = [reader.superblock, new.superblock].map(|found| found.used_blocks * BLOCK);
    let mut file = OpenOptions::new().write(true).open(&to.path)?;
    let mut end = length.max(at.base + used[1] + BLOCK);
    for part in 0..trial_note::PARTS {
        let old = trial_note::places(used[0], part);
        for (from, place) in old.zip(trial_note::places(used[1], part)) {
            let mut block = vec![0u8; BLOCK as usize];
            if at.base + from + BLOCK <= length
                && reader.read_raw(from, &mut block).is_ok()
                && block.starts_with(trial_note::MAGIC)
            {
                file.seek(SeekFrom::Start(at.base + place))?;
                file.write_all(&block)?;
                end = end.max(at.base + place + BLOCK);
            }
        }
    }
    file.set_len(end)?;
    file.sync_all()?;
    Ok(())
}

fn append_from_store(store: &Store, at: &ImageAt, stage: bool) -> Result<Value> {
    let _lock = store.snapshot_lock()?;
    let mut reader = ImageReader::open_for_store(at, store)?;
    let sequence = next_sequence(&reader.superblock)?;
    let collected = collect(store)?;
    let old = reader.index.clone();
    // 追記後も残る世代は、手元の置き場にないものも書き込み前に検査する。
    for entry in &old.generations {
        reader.checked_generation(*entry)?;
    }
    for generation in &collected.generations {
        if let Some(existing) = old.generation(generation.profile, generation.number)
            && existing.id != generation.id
        {
            bail!(image_error("同じ番号の世代が像と置き場で違う"));
        }
    }
    let mut objects: BTreeMap<Sha256Digest, ObjectRef> =
        old.objects.iter().map(|o| (o.sha256, *o)).collect();
    let mut block = reader.superblock.used_blocks;
    let start_block = block;
    drop(reader);
    let file = OpenOptions::new().write(true).open(&at.path)?;
    // A running guest sees the disk as long as it was at its start.
    let room = if at.disk && stage {
        file.metadata()?.len()
    } else {
        u64::MAX
    };
    if !at.disk {
        file.set_len(at.base + block * BLOCK)?;
    }
    let mut writer = BufWriter::new(file);
    if stage {
        // 提案の枠の場所。中身はそのあと。
        writer.seek(SeekFrom::Start(at.base + block * BLOCK))?;
        writer.write_all(&vec![0u8; BLOCK as usize])?;
        block += 1;
    }
    writer.seek(SeekFrom::Start(at.base + block * BLOCK))?;
    let mut added = 0usize;
    for sha in &collected.order {
        if objects.contains_key(sha) {
            continue;
        }
        let source = match collected.bytes.get(sha) {
            Some(bytes) => Source::Bytes(bytes.clone()),
            None => Source::StoreObject(store, collected.files[sha]),
        };
        let object = write_object(&mut writer, sha, source, block * BLOCK)?;
        block += blocks_for(object.length);
        objects.insert(*sha, object);
        added += 1;
    }
    let mut packages: BTreeMap<Sha256Digest, PackageRef> =
        old.packages.iter().map(|p| (p.id, *p)).collect();
    for package in &collected.packages {
        packages.insert(package.id, *package);
    }
    let mut generations: BTreeMap<(u8, u64), GenerationRef> = old
        .generations
        .iter()
        .map(|g| ((g.profile as u8, g.number), *g))
        .collect();
    for generation in &collected.generations {
        generations.insert((generation.profile as u8, generation.number), *generation);
    }
    let mut gates: BTreeMap<Sha256Digest, GateRef> =
        old.gates.iter().map(|g| (g.package, *g)).collect();
    for gate in &collected.gates {
        // 前の像の行は同じまま残す（書き手の決まり）。新しいパッケージの行だけ足す。
        gates.entry(gate.package).or_insert(*gate);
    }
    // ゲストが書いた戻した記録の行も、前の像のまま残す（書き手の決まり）。
    let index = ImageIndex::new(
        objects.into_values().collect(),
        packages.into_values().collect(),
        generations.into_values().collect(),
    )?
    .with_gates(gates.into_values().collect())?
    .with_rollbacks(old.rollbacks.clone())?;
    let index_bytes = index.encode();
    let index_offset = block * BLOCK;
    writer.write_all(&index_bytes)?;
    let pad = blocks_for(index_bytes.len() as u64) * BLOCK - index_bytes.len() as u64;
    writer.write_all(&vec![0u8; pad as usize])?;
    block += blocks_for(index_bytes.len() as u64);
    if at.disk {
        // The place of a note to the desktop: what lay there is of another time.
        writer.write_all(&vec![0u8; BLOCK as usize])?;
    }
    let file = writer.into_inner().map_err(|e| e.into_error())?;
    let end = at.base + (block + 1) * BLOCK;
    if end > room {
        file.set_len(room)?;
        bail!(ToolError::DiskFull {
            missing: end - room,
        });
    }
    file.sync_all()?;
    drop(file);
    // 中身と索引を書き終えてから、使っていない方の枠を書き換える。書き手の決まり
    // （kagiroi_pkg_format::image_read の check_slot_update・check_index_update）で確かめてから書く。
    let reader = ImageReader::open(at)?;
    let superblock = Superblock {
        sequence,
        used_blocks: block,
        index_offset,
        index_length: index_bytes.len() as u64,
        index_sha256: Sha256Digest::of(&index_bytes),
        arch: reader.superblock.arch,
        system: current_of(store, Profile::System)?,
        user: current_of(store, Profile::User)?,
    };
    check_slot_update(&reader.superblock, &superblock.encode()?)?;
    check_index_update(&reader.index, &superblock, &index_bytes)?;
    let slot = 1 - reader.slot;
    drop(reader);
    if stage {
        let mut file = OpenOptions::new().write(true).open(&at.path)?;
        file.seek(SeekFrom::Start(at.base + start_block * BLOCK))?;
        file.write_all(&superblock.encode()?)?;
        file.sync_all()?;
    } else {
        write_slot(at, slot, &superblock)?;
    }
    let mut value = summary(at, slot, &superblock, &index);
    value["added_objects"] = json!(added);
    value["appended_bytes"] = json!((block - start_block) * BLOCK);
    if stage {
        value["schema"] = json!("kagiroi.pkg.store_image_stage.v1");
        value["staged_at"] = json!(start_block * BLOCK);
        value["state"] = json!("staged");
        value["next"] = json!("ゲストで pkg add --json を流し、確認の合図で入れる");
    }
    Ok(value)
}

/// 今の世代を変える（使っていない方の見出しの枠を書き換えるだけ）。
pub fn switch_image(at: &ImageAt, profile: Profile, number: u64) -> Result<Value> {
    let mut reader = ImageReader::open(at)?;
    let generation = reader.generation(profile, number)?;
    let mut manifests = BTreeMap::new();
    for package in &generation.packages {
        let manifest = reader.manifest(&package.id)?;
        crate::store::check_arch(reader.superblock.arch, &manifest)?;
        manifests.insert(package.id, manifest);
    }
    generation.check_manifests(|id| manifests.get(id))?;
    crate::store::check_ancestry(generation, |generation, number| {
        if reader.compacted(generation, number)? {
            return Ok(None);
        }
        reader.generation(generation.profile, number).map(Some)
    })?;
    let id = reader
        .index
        .generation(profile, number)
        .expect("read above")
        .id;
    let mut superblock = reader.superblock;
    superblock.sequence = next_sequence(&superblock)?;
    match profile {
        Profile::System => superblock.system = CurrentGeneration { number, id },
        Profile::User => superblock.user = CurrentGeneration { number, id },
        Profile::Shelf => bail!(image_error("棚に今の世代は無い")),
    }
    check_slot_update(&reader.superblock, &superblock.encode()?)?;
    check_index_update(&reader.index, &superblock, &reader.index.encode())?;
    let slot = 1 - reader.slot;
    let index = reader.index.clone();
    drop(reader);
    write_slot(at, slot, &superblock)?;
    Ok(summary(at, slot, &superblock, &index))
}

/// 像を全部確かめる。
pub fn verify_image(
    at: &ImageAt,
    trusted: &[kagiroi_pkg_format::PackagePublicKey],
) -> Result<Value> {
    let mut reader = ImageReader::open(at)?;
    let mut slots = vec![0u8; (2 * BLOCK) as usize];
    reader.read_raw(0, &mut slots)?;
    let slot_status: Vec<Value> = [0usize, 1]
        .iter()
        .map(
            |i| match Superblock::decode(&slots[*i * BLOCK as usize..(*i + 1) * BLOCK as usize]) {
                Ok(s) => json!({"slot": i, "valid": true, "sequence": s.sequence}),
                Err(err) => json!({"slot": i, "valid": false, "reason": err.to_string()}),
            },
        )
        .collect();
    // 中身の SHA-256 と、詰め物が 0 であること。
    let objects = reader.index.objects.clone();
    let mut bytes_checked = 0u64;
    for object in &objects {
        let mut sink = std::io::sink();
        bytes_checked += reader.copy_object(&object.sha256, &mut sink)?;
        let pad = blocks_for(object.length) * BLOCK - object.length;
        let mut padding = vec![0u8; pad as usize];
        reader.read_raw(object.offset + object.length, &mut padding)?;
        if padding.iter().any(|b| *b != 0) {
            bail!(image_error("中身の後ろの詰め物が 0 でない"));
        }
    }
    // パッケージ: 説明書き、署名、木、ファイルの中身。
    let mut manifests: BTreeMap<Sha256Digest, Manifest> = BTreeMap::new();
    for package in reader.index.packages.clone() {
        let manifest = reader.manifest(&package.id)?;
        if manifest.package_id()? != package.id {
            bail!(image_error("説明書きの id が索引と違う"));
        }
        if manifest.tree != Some(package.tree) {
            bail!(image_error("説明書きの木が索引と違う"));
        }
        crate::store::check_arch(reader.superblock.arch, &manifest)?;
        match package.signature {
            Some(sha) => {
                let bytes = reader.read_object(&sha)?;
                Signature::parse_canonical(SignedKind::Package, &bytes)?.verify(
                    SignedKind::Package,
                    &package.id,
                    trusted,
                )?;
            }
            None if manifest.requires_signature() => {
                bail!(kagiroi_pkg_format::Error::SignatureMissing {
                    package: manifest.name.clone(),
                })
            }
            None => {}
        }
        let tree = reader.tree(&package.tree)?;
        for entry in tree.entries() {
            if let TreeEntryKind::File { size, sha256, .. } = &entry.kind {
                if *size == 0 {
                    check_empty_file(sha256)?;
                    continue;
                }
                match reader.index.object(sha256) {
                    Some(object) => crate::objects::check_size(sha256, *size, object.length)?,
                    None => bail!(ToolError::ObjectMissing {
                        sha256: sha256.to_text(),
                    }),
                }
            }
        }
        crate::pack::check_entries(&manifest, &tree, |sha| reader.read_entry_head(sha))?;
        manifests.insert(package.id, manifest);
    }
    // 記録が欠落や不合格を示してもよい。検査するのは署名と対象の対応。
    for gate in reader.index.gates.clone() {
        let record = crate::gate::verify_bytes(
            &reader.read_object(&gate.gate)?,
            &reader.read_object(&gate.signature)?,
            trusted,
        )?;
        let manifest = manifests
            .get(&gate.package)
            .ok_or_else(|| image_error("関門の記録のパッケージが無い"))?;
        crate::gate::check_subject(&record, &gate.package, &manifest.name)?;
    }
    // 世代。
    for entry in reader.index.generations.clone() {
        let generation = reader.checked_generation(entry)?;
        generation.check_manifests(|id| manifests.get(id))?;
        for package in &generation.packages {
            if !entry.profile.admits(manifests[&package.id].kind) {
                bail!(image_error(
                    "世代の種類に入れられない kind のパッケージがある"
                ));
            }
        }
    }
    // 戻した記録: 形と、指すパッケージ（索引の行と同じもの）。
    let rollbacks = reader.rollbacks()?;
    let system = reader.current(Profile::System)?;
    let user = reader.current(Profile::User)?;
    let index = reader.index.clone();
    let mut value = summary(at, reader.slot, &reader.superblock, &index);
    value["schema"] = json!("kagiroi.pkg.store_image_verify.v1");
    value["rollbacks"] = json!(rollbacks.iter().map(rollback_json).collect::<Vec<_>>());
    value["slots"] = json!(slot_status);
    value["object_bytes_checked"] = json!(bytes_checked);
    value["current_packages"] = json!({
        "system": system.packages.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
        "user": user.packages.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
    });
    value["status"] = json!("ok");
    Ok(value)
}

/// 送った版がどうなったか、動いているデスクトップが残した記録。
fn trials(reader: &mut ImageReader) -> Vec<Value> {
    let used = reader.superblock.used_blocks * BLOCK;
    let mut found = Vec::new();
    for part in 0..trial_note::PARTS {
        let note = trial_note::places(used, part).find_map(|place| {
            let mut block = vec![0u8; BLOCK as usize];
            reader.read_raw(place, &mut block).ok()?;
            TrialNote::decode(&block)
        });
        if let Some(note) = note {
            found.push(json!({
                "id": note.id.to_text(),
                "generation": note.generation,
                "state": note.state.as_str(),
                "why": note.why,
            }));
        }
    }
    found
}

/// 世代とパッケージを並べる。
pub fn list_image(at: &ImageAt) -> Result<Value> {
    let mut reader = ImageReader::open(at)?;
    let mut generations = Vec::new();
    for entry in reader.index.generations.clone() {
        let generation = reader.generation(entry.profile, entry.number)?;
        let current = match entry.profile {
            Profile::Shelf => reader.index.shelf() == Some(&entry),
            profile => reader.superblock.current(profile).number == entry.number,
        };
        let mut packages = Vec::new();
        for package in &generation.packages {
            let manifest = reader.manifest(&package.id)?;
            let tree = reader.tree(&manifest.tree.expect("canonical"))?;
            packages.push(json!({
                "name": package.name,
                "version": package.version,
                "kind": package.kind.as_str(),
                "layout": manifest.layout.as_str(),
                "id": package.id.to_text(),
                "file_bytes": tree.stats().file_bytes,
            }));
        }
        generations.push(json!({
            "profile": entry.profile.as_str(),
            "number": entry.number,
            "id": entry.id.to_text(),
            "current": current,
            "packages": packages,
        }));
    }
    let index = reader.index.clone();
    let rollbacks: Vec<Value> = reader.rollbacks()?.iter().map(rollback_json).collect();
    let mut value = summary(at, reader.slot, &reader.superblock, &index);
    value["schema"] = json!("kagiroi.pkg.store_image_list.v1");
    value["generation_list"] = json!(generations);
    value["rollbacks"] = json!(rollbacks);
    value["staged"] = json!(staged(at, &reader.superblock)?.is_some());
    value["trials"] = json!(trials(&mut reader));
    // What the next update may take, one block for a note left out.
    let used = at.base + (reader.superblock.used_blocks + 1) * BLOCK;
    value["free_bytes"] = json!(fs::metadata(&at.path)?.len().saturating_sub(used));
    Ok(value)
}

/// `/opt/kagiroi/pkg/<名前>/<パス>` を今の世代（user、次に system）の prefix のパッケージで引き、
/// ファイルを `out`（まだ無い場所）に書き出す。パッケージの中のリンクはたどる。引く順番は
/// ゲストと同じ（[`kagiroi_pkg_format::image_read::ImageReader::resolve`]）。
pub fn read_image_path(at: &ImageAt, path: &str, out: &Path) -> Result<Value> {
    let mut reader = FormatReader::open(FileRegion::open(at)?, HOST_LIMITS)?;
    let file = match reader.resolve(path) {
        Ok(file) => file,
        Err(ImageReadError::NotUnderPrefix) => bail!(ToolError::NotInGeneration {
            name: format!("{path}（{PREFIX_MOUNT} の下でない）"),
        }),
        Err(ImageReadError::NotInGeneration) => bail!(ToolError::NotInGeneration {
            name: path.to_string(),
        }),
        Err(ImageReadError::NotPrefixLayout) => bail!(ToolError::NotInGeneration {
            name: format!("{path}（fhs のパッケージは {PREFIX_MOUNT} の下に見えない）"),
        }),
        Err(err) => return Err(err.into()),
    };
    // 置くときの許可（読み取り専用・setuid・setgid の宣言を含む）。手元に書き出すファイルには
    // setuid・setgid の印は付けず、記録にだけ残す。
    let written = fsx::write_output(out, 0o600, |out_file, _| {
        let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
        let mut window = vec![0u8; HOST_LIMITS.window_bytes];
        let mut written = 0u64;
        loop {
            let n = reader.read_window(&file, written, &mut window)?;
            if n == 0 {
                break;
            }
            sha2::Digest::update(&mut hasher, &window[..n]);
            out_file.write_all(&window[..n])?;
            written += n as u64;
        }
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&sha2::Digest::finalize(hasher));
        if written != file.length || Sha256Digest(digest) != file.sha256 {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "像のファイル",
                expected: file.sha256,
                actual: Sha256Digest(digest),
            });
        }
        // umask に左右されないように、許可を書き直す。
        out_file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(
            file.mode & 0o777,
        ))?;
        Ok(written)
    })?;
    Ok(json!({
        "schema": "kagiroi.pkg.store_image_read.v1",
        "path": path,
        "package": file.package,
        "profile": file.profile.as_str(),
        "generation": file.generation,
        "resolved": file.resolved,
        "size": written,
        "sha256": file.sha256.to_text(),
        "executable": file.executable,
        "mode": format!("{:04o}", file.mode),
        "out": out.display().to_string(),
        "disk": at.disk,
        "base": at.base,
    }))
}
