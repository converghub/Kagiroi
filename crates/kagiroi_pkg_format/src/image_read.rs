//! 置き場のディスクの像を引く順番（読む側）と、書き手が書き込みを通すかの決まり。
//!
//! 引く順番は 1 か所にする（ホストの道具 `kagiroi-pkg image ...`、ゲストの IOOS の `pkg_store`、
//! DisplayOS の `pkg` が同じものを使う）: 確かめが合い `sequence` の大きい見出しの枠 → 索引
//! （SHA-256 は枠から）→ 今の世代（user、次に system）→ その名前のパッケージの説明書き（`prefix`
//! だけ）→ 木（パッケージの中のリンクをたどる）→ 索引のファイルの中身。どの中身も使う前に
//! SHA-256 を確かめる。説明書き・木・世代の記録・索引は丸ごと持つ（[`ReadLimits::whole_bytes`]
//! まで）。ファイルの中身は窓（[`ReadLimits::window_bytes`] まで）で渡し、ファイル全体の確かめは
//! 窓で流しながら行う（[`ImageReader::verify`]）。像そのものの大きさに上限は無い。
//!
//! 何がディスクを読むかは呼ぶ側が決める（[`ReadAt`]）。ここは装置の名前を持たない。
//! パッケージの署名は、ここでは確かめない（像を信じる前提。確かめは `kagiroi-pkg image verify` と
//! DisplayOS の `pkg verify`）。
//!
//! 書き手の決まり（[`classify_write`]、[`check_slot_update`]、[`check_index_update`]）: 像の
//! 使っている範囲（`used_blocks` まで）は書き換えない。後ろに書き足すのは自由。見出しの枠は、
//! 今使っていない方だけに、`sequence` が 1 つ進み、索引の SHA-256 と形が合い、前の索引の中身・
//! パッケージ・世代を全部残し、今の世代が索引にあるものだけを書く。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::generation::{Generation, Profile};
use crate::image::{IMAGE_BLOCK_BYTES, ImageIndex, Superblock, choose_superblock};
use crate::manifest::{Layout, Manifest};
use crate::tree::{Tree, TreeEntryKind};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use sha2::{Digest as _, Sha256};

/// 今の世代の `prefix` のパッケージが見える場所（rootfs を組むときの `prefix` の置き場所と同じ）。
pub const PREFIX_ROOT: &str = "/opt/kagiroi/pkg/";

/// デスクトップのディスクの中で、置き場の範囲を始める境目（1 MiB）。
pub const DISK_REGION_ALIGN: u64 = 1 << 20;

/// デスクトップのディスクの中の置き場の範囲の先頭（ディスクの先頭からのバイト）。
///
/// `/home` の範囲（`abi::storage::persistent_pages` の見出し `KGPV0001`、LBA `FIRST_LBA` から
/// `total_pages` ページ）の終わりを [`DISK_REGION_ALIGN`] に切り上げた所から、ディスクの終わりまで。
/// `first_sector` は `/home` の範囲の最初の 512 バイト、`disk_bytes` はディスクの大きさ。
/// `/home` の見出しが無い・合わないディスクには範囲が無い（`None`）。
pub fn desktop_disk_region(first_sector: &[u8], disk_bytes: u64) -> Option<u64> {
    use abi::storage::persistent_pages::{FIRST_LBA, PAGE_BYTES, PageExtent};
    let extent = PageExtent::from_header(first_sector, disk_bytes / 512)?;
    let end = FIRST_LBA
        .checked_mul(512)?
        .checked_add(u64::from(extent.pages()).checked_mul(PAGE_BYTES as u64)?)?;
    end.checked_next_multiple_of(DISK_REGION_ALIGN)
}

/// `/home` の範囲の見出しの位置（ディスクの先頭からのバイト）。[`desktop_disk_region`] に渡す 512 バイトを読む場所。
pub const fn desktop_home_header_offset() -> u64 {
    abi::storage::persistent_pages::FIRST_LBA * 512
}

/// 像の中身を読む口。位置は像の先頭からのバイト。
pub trait ReadAt {
    /// `offset` から `out` を埋める。
    fn read_exact_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), ImageReadError>;
    /// 像の大きさ（バイト）。
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 一度に持つ量の上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadLimits {
    /// 丸ごと持つもの（索引、世代の記録、説明書き、木、[`ImageReader::read_file`] のファイル）の上限。
    pub whole_bytes: u64,
    /// ファイルの中身を渡す窓の上限。
    pub window_bytes: usize,
}

/// 引くときの誤り。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageReadError {
    /// 読み口が読めなかった。
    Read,
    /// 形式が断った（見出しの枠、索引、世代、説明書き、木）。
    Format(Error),
    /// 中身が SHA-256 と合わない。
    Digest { what: &'static str },
    /// 索引に無いものを指している、像の外を指している。
    Inconsistent { what: &'static str },
    /// [`ReadLimits::whole_bytes`] を超えるものを丸ごと持とうとした。
    TooLarge { what: &'static str, length: u64 },
    /// `/opt/kagiroi/pkg/<名前>/<パス>` の形でない。
    NotUnderPrefix,
    /// 今の世代にその名前のパッケージが無い。
    NotInGeneration,
    /// `prefix` のパッケージでない（`fhs` のパッケージはそこに見えない）。
    NotPrefixLayout,
}

impl ImageReadError {
    /// 誤りの種類（道具と端末に出す）。
    pub fn code(&self) -> &'static str {
        match self {
            Self::Read => "PKG_IMAGE_READ",
            Self::Format(err) => err.code(),
            Self::Digest { .. } => "PKG_DIGEST_MISMATCH",
            Self::Inconsistent { .. } => "PKG_IMAGE_FORMAT",
            Self::TooLarge { .. } => "PKG_IMAGE_TOO_LARGE",
            Self::NotUnderPrefix | Self::NotInGeneration | Self::NotPrefixLayout => {
                "PKG_NOT_IN_GENERATION"
            }
        }
    }
}

impl core::error::Error for ImageReadError {}

impl From<Error> for ImageReadError {
    fn from(err: Error) -> Self {
        Self::Format(err)
    }
}

impl fmt::Display for ImageReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read => write!(f, "像を読めない"),
            Self::Format(err) => write!(f, "{err}"),
            Self::Digest { what } => write!(f, "{what} の SHA-256 が合わない"),
            Self::Inconsistent { what } => write!(f, "像の索引と合わない: {what}"),
            Self::TooLarge { what, length } => write!(f, "{what} が大きすぎる（{length} バイト）"),
            Self::NotUnderPrefix => write!(f, "{PREFIX_ROOT}<名前>/<パス> の形でない"),
            Self::NotInGeneration => write!(f, "今の世代に無い"),
            Self::NotPrefixLayout => write!(f, "prefix のパッケージでない"),
        }
    }
}

/// `prefix` のパッケージのファイル: 中身の場所と、あるべき中身。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixFile {
    pub package: String,
    pub profile: Profile,
    pub generation: u64,
    /// パッケージの中のリンクをたどったあとのパス。
    pub resolved: String,
    /// 像の中のファイルの中身の位置（空のファイルは 0）。
    pub offset: u64,
    pub length: u64,
    pub sha256: Sha256Digest,
    pub executable: bool,
    /// 置くときの許可（読み取り専用・setuid・setgid の宣言を含む。[`Manifest::file_mode`]）。
    pub mode: u32,
}

/// 開いた像: 選んだ見出しの枠と、確かめた索引。
pub struct ImageReader<S> {
    source: S,
    slot: usize,
    superblock: Superblock,
    index: ImageIndex,
    limits: ReadLimits,
}

impl<S: ReadAt> ImageReader<S> {
    /// 見出しの枠を選び、索引を読んで確かめる。確かめの合う枠のうち `sequence` の大きい方を使い、
    /// その索引が読めない・合わないときは、もう一方の枠（前の状態）を使う。どちらも使えなければ、
    /// 新しい方の誤りを返す。
    pub fn open(mut source: S, limits: ReadLimits) -> Result<Self, ImageReadError> {
        let block = IMAGE_BLOCK_BYTES as usize;
        let mut slots = vec![0u8; 2 * block];
        source.read_exact_at(0, &mut slots)?;
        let mut candidates: Vec<(usize, Superblock)> = Vec::with_capacity(2);
        for slot in 0..2 {
            if let Ok(superblock) = Superblock::decode(&slots[slot * block..(slot + 1) * block]) {
                candidates.push((slot, superblock));
            }
        }
        if candidates.is_empty() {
            // どちらも読めない。誤りの中身は choose_superblock に合わせる。
            return Err(choose_superblock(&slots[..block], &slots[block..])
                .err()
                .map(ImageReadError::from)
                .unwrap_or(ImageReadError::Read));
        }
        if candidates.len() == 2 {
            // 同じ sequence で違う中身は決められない（choose_superblock と同じ）。
            choose_superblock(&slots[..block], &slots[block..])?;
            candidates.sort_by_key(|candidate| core::cmp::Reverse(candidate.1.sequence));
        }
        let mut first_error = None;
        for (slot, superblock) in candidates {
            match load_index(&mut source, &limits, &superblock) {
                Ok(index) => {
                    return Ok(Self {
                        source,
                        slot,
                        superblock,
                        index,
                        limits,
                    });
                }
                Err(err) => {
                    first_error.get_or_insert(err);
                }
            }
        }
        Err(first_error.unwrap_or(ImageReadError::Read))
    }

    /// 見出しの枠 `superblock`（まだ書いていない、提案された次の枠など）で開く。`slot` は、
    /// その枠を書く場所（0 か 1）として覚えるだけ。
    pub fn open_with(
        mut source: S,
        limits: ReadLimits,
        slot: usize,
        superblock: Superblock,
    ) -> Result<Self, ImageReadError> {
        let index = load_index(&mut source, &limits, &superblock)?;
        Ok(Self {
            source,
            slot,
            superblock,
            index,
            limits,
        })
    }

    /// 見出しの枠を読み直し、今より `sequence` の大きい枠があれば、その索引に移る。移ったら `true`。
    ///
    /// 開き直さずに更新を追うためのもの。書き手は前の索引の中身を全部残す（[`check_index_update`]）
    /// ので、移る前に見つけたファイルは、移った後も同じ場所から同じ中身で読める。新しい枠が書きかけ、
    /// または索引が合わないときは、今の状態のまま誤りを返す。
    pub fn follow(&mut self) -> Result<bool, ImageReadError> {
        let block = IMAGE_BLOCK_BYTES as usize;
        let mut slots = vec![0u8; 2 * block];
        self.source.read_exact_at(0, &mut slots)?;
        let newer = (0..2)
            .filter_map(|slot| {
                Superblock::decode(&slots[slot * block..(slot + 1) * block])
                    .ok()
                    .map(|superblock| (slot, superblock))
            })
            .filter(|(_, superblock)| superblock.sequence > self.superblock.sequence)
            .max_by_key(|(_, superblock)| superblock.sequence);
        let Some((slot, superblock)) = newer else {
            return Ok(false);
        };
        self.index = load_index(&mut self.source, &self.limits, &superblock)?;
        self.slot = slot;
        self.superblock = superblock;
        Ok(true)
    }

    /// 使っている見出しの枠（0 か 1）。
    pub fn slot(&self) -> usize {
        self.slot
    }

    pub fn superblock(&self) -> &Superblock {
        &self.superblock
    }

    pub fn index(&self) -> &ImageIndex {
        &self.index
    }

    pub fn limits(&self) -> ReadLimits {
        self.limits
    }

    /// 使っている範囲（バイト）。
    pub fn used_bytes(&self) -> u64 {
        self.superblock.used_blocks * IMAGE_BLOCK_BYTES
    }

    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    pub fn into_source(self) -> S {
        self.source
    }

    /// 中身を丸ごと読む（SHA-256 を確かめる）。
    pub fn object(
        &mut self,
        sha256: &Sha256Digest,
        what: &'static str,
    ) -> Result<Vec<u8>, ImageReadError> {
        let object = *self
            .index
            .object(sha256)
            .ok_or(ImageReadError::Inconsistent { what })?;
        let used = self.used_bytes();
        let bytes = read_whole(
            &mut self.source,
            &self.limits,
            used,
            object.offset,
            object.length,
            what,
        )?;
        if Sha256Digest::of(&bytes) != *sha256 {
            return Err(ImageReadError::Digest { what });
        }
        Ok(bytes)
    }

    /// `profile` の世代 `number`（索引にあるもの）。
    pub fn generation(
        &mut self,
        profile: Profile,
        number: u64,
    ) -> Result<Generation, ImageReadError> {
        let entry = *self
            .index
            .generation(profile, number)
            .ok_or(ImageReadError::Inconsistent { what: "世代" })?;
        let generation = Generation::parse_canonical(&self.object(&entry.id, "世代の記録")?)?;
        if generation.profile != profile || generation.number != number {
            return Err(ImageReadError::Inconsistent {
                what: "世代の記録の種類か番号",
            });
        }
        Ok(generation)
    }

    /// `profile` の今の世代（見出しの枠が指すもの）。
    pub fn current(&mut self, profile: Profile) -> Result<Generation, ImageReadError> {
        let current = self.superblock.current(profile);
        let entry = self
            .index
            .generation(profile, current.number)
            .copied()
            .ok_or(ImageReadError::Inconsistent {
                what: "今の世代"
            })?;
        if entry.id != current.id {
            return Err(ImageReadError::Inconsistent {
                what: "今の世代の id",
            });
        }
        self.generation(profile, current.number)
    }

    /// パッケージ `id` の説明書き（索引の木と同じ木を指すこと）。
    pub fn manifest(&mut self, id: &Sha256Digest) -> Result<Manifest, ImageReadError> {
        let package = *self.index.package(id).ok_or(ImageReadError::Inconsistent {
            what: "パッケージ",
        })?;
        let manifest = Manifest::parse_canonical(&self.object(id, "説明書き")?)?;
        if manifest.tree != Some(package.tree) {
            return Err(ImageReadError::Inconsistent {
                what: "説明書きの木",
            });
        }
        Ok(manifest)
    }

    /// パッケージ `id` の署名の記録（無ければ `None`）。確かめは呼ぶ側。
    pub fn signature(&mut self, id: &Sha256Digest) -> Result<Option<Vec<u8>>, ImageReadError> {
        let package = *self.index.package(id).ok_or(ImageReadError::Inconsistent {
            what: "パッケージ",
        })?;
        match package.signature {
            Some(sha) => Ok(Some(self.object(&sha, "署名")?)),
            None => Ok(None),
        }
    }

    /// パッケージ `id` の関門の記録の要約（[`crate::gate`]）を、署名を `trusted` の鍵で確かめて、判定の
    /// 入力にして返す。索引に無ければ `None`。署名が通らない・別のパッケージを指すものは、
    /// `signature_ok = false` にして返す（判定が確認待ちにする）。
    pub fn gate_record(
        &mut self,
        id: &Sha256Digest,
        trusted: &[crate::PackagePublicKey],
    ) -> Result<Option<crate::policy::GateRecord>, ImageReadError> {
        let Some(gate) = self.index.gate(id).copied() else {
            return Ok(None);
        };
        let bytes = self.object(&gate.gate, "関門の記録の要約")?;
        let attestation = crate::gate::GateAttestation::parse_canonical(&bytes)?;
        let signature = self.object(&gate.signature, "関門の記録の署名")?;
        let signature_ok = crate::signature::Signature::parse_canonical(
            crate::signature::SignedKind::Gate,
            &signature,
        )
        .and_then(|s| s.verify(crate::signature::SignedKind::Gate, &gate.gate, trusted))
        .is_ok()
            && attestation.id() == gate.gate
            && attestation.package == *id;
        Ok(Some(attestation.to_policy(signature_ok)))
    }

    /// 索引の戻した記録（[`crate::rollback`]）を、記録の SHA-256 の順に全部読む。記録の中身が索引の
    /// 行と違う（別のパッケージを指す）ものは誤り。
    pub fn rollbacks(&mut self) -> Result<Vec<crate::rollback::RollbackRecord>, ImageReadError> {
        let rows = self.index.rollbacks.clone();
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let record = crate::rollback::RollbackRecord::parse_canonical(
                &self.object(&row.record, "戻した記録")?,
            )?;
            if record.package != row.package {
                return Err(ImageReadError::Inconsistent {
                    what: "戻した記録のパッケージ",
                });
            }
            out.push(record);
        }
        Ok(out)
    }

    /// 木の索引 `digest`。
    pub fn tree(&mut self, digest: &Sha256Digest) -> Result<Tree, ImageReadError> {
        let tree = Tree::decode(&self.object(digest, "木の索引")?)?;
        if tree.digest() != *digest {
            return Err(ImageReadError::Digest {
                what: "木の索引"
            });
        }
        Ok(tree)
    }

    /// 今の世代（user、次に system）のパッケージ `name` と、その説明書きと木。
    pub fn current_package(
        &mut self,
        name: &str,
    ) -> Result<(Profile, u64, Sha256Digest, Manifest, Tree), ImageReadError> {
        for profile in [Profile::User, Profile::System] {
            let generation = self.current(profile)?;
            if let Some(package) = generation.packages.iter().find(|p| p.name == name) {
                let id = package.id;
                let manifest = self.manifest(&id)?;
                let tree = self.tree(&manifest.tree.ok_or(ImageReadError::Inconsistent {
                    what: "説明書きの木",
                })?)?;
                return Ok((profile, generation.number, id, manifest, tree));
            }
        }
        Err(ImageReadError::NotInGeneration)
    }

    /// `/opt/kagiroi/pkg/<名前>/<パス>` を今の世代で引く。
    pub fn resolve(&mut self, path: &str) -> Result<PrefixFile, ImageReadError> {
        let (name, rel) = path
            .strip_prefix(PREFIX_ROOT)
            .and_then(|rest| rest.split_once('/'))
            .filter(|(name, rel)| !name.is_empty() && !rel.is_empty())
            .ok_or(ImageReadError::NotUnderPrefix)?;
        self.resolve_in(name, rel)
    }

    /// 今の世代の `prefix` のパッケージ `name` の、木の中のパス `rel` を引く。
    pub fn resolve_in(&mut self, name: &str, rel: &str) -> Result<PrefixFile, ImageReadError> {
        let (profile, number, _, manifest, tree) = self.current_package(name)?;
        if manifest.layout != Layout::Prefix {
            return Err(ImageReadError::NotPrefixLayout);
        }
        let entry = tree.resolve_file(rel)?;
        let TreeEntryKind::File {
            size,
            sha256,
            executable,
        } = entry.kind.clone()
        else {
            return Err(ImageReadError::Inconsistent {
                what: "木のファイル",
            });
        };
        let offset = if size == 0 {
            0
        } else {
            let object = self
                .index
                .object(&sha256)
                .ok_or(ImageReadError::Inconsistent {
                    what: "ファイルの中身",
                })?;
            if object.length != size {
                return Err(ImageReadError::Inconsistent {
                    what: "ファイルの長さ",
                });
            }
            object.offset
        };
        Ok(PrefixFile {
            package: String::from(name),
            profile,
            generation: number,
            mode: manifest.file_mode(&entry.path, executable),
            resolved: entry.path.clone(),
            offset,
            length: size,
            sha256,
            executable,
        })
    }

    /// `file` の `offset` から、`out` の長さ（窓の上限まで）だけ読む。読んだ数を返す（終わりで 0）。
    /// これだけでは確かめない（ファイル全体は [`Self::verify`]）。
    pub fn read_window(
        &mut self,
        file: &PrefixFile,
        offset: u64,
        out: &mut [u8],
    ) -> Result<usize, ImageReadError> {
        if offset >= file.length {
            return Ok(0);
        }
        let take = (file.length - offset)
            .min(out.len() as u64)
            .min(self.limits.window_bytes as u64) as usize;
        let used = self.used_bytes();
        let at = file
            .offset
            .checked_add(offset)
            .filter(|at| at.checked_add(take as u64).is_some_and(|end| end <= used))
            .ok_or(ImageReadError::Inconsistent {
                what: "ファイルの範囲",
            })?;
        self.source.read_exact_at(at, &mut out[..take])?;
        Ok(take)
    }

    /// `file` を窓で 1 度読み、SHA-256 を確かめる。
    pub fn verify(&mut self, file: &PrefixFile) -> Result<(), ImageReadError> {
        let mut hasher = Sha256::new();
        let mut window = vec![0u8; self.limits.window_bytes.min(file.length as usize).max(1)];
        let mut offset = 0u64;
        while offset < file.length {
            let n = self.read_window(file, offset, &mut window)?;
            if n == 0 {
                return Err(ImageReadError::Read);
            }
            hasher.update(&window[..n]);
            offset += n as u64;
        }
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&hasher.finalize());
        if Sha256Digest(digest) != file.sha256 {
            return Err(ImageReadError::Digest {
                what: "ファイル"
            });
        }
        Ok(())
    }

    /// `file` を丸ごと読む（[`ReadLimits::whole_bytes`] まで。SHA-256 を確かめる）。
    pub fn read_file(&mut self, file: &PrefixFile) -> Result<Vec<u8>, ImageReadError> {
        if file.length > self.limits.whole_bytes {
            return Err(ImageReadError::TooLarge {
                what: "ファイル",
                length: file.length,
            });
        }
        let mut bytes = vec![0u8; file.length as usize];
        let mut offset = 0usize;
        while offset < bytes.len() {
            let n = self.read_window(file, offset as u64, &mut bytes[offset..])?;
            if n == 0 {
                return Err(ImageReadError::Read);
            }
            offset += n;
        }
        if Sha256Digest::of(&bytes) != file.sha256 {
            return Err(ImageReadError::Digest {
                what: "ファイル"
            });
        }
        Ok(bytes)
    }
}

/// 枠 `superblock` の索引を読み、確かめる。
fn load_index<S: ReadAt>(
    source: &mut S,
    limits: &ReadLimits,
    superblock: &Superblock,
) -> Result<ImageIndex, ImageReadError> {
    let used = superblock
        .used_blocks
        .checked_mul(IMAGE_BLOCK_BYTES)
        .ok_or(ImageReadError::Inconsistent {
            what: "used_blocks",
        })?;
    if source.len() < used {
        return Err(ImageReadError::Inconsistent {
            what: "像が used_blocks より短い",
        });
    }
    let bytes = read_whole(
        source,
        limits,
        used,
        superblock.index_offset,
        superblock.index_length,
        "索引",
    )?;
    if Sha256Digest::of(&bytes) != superblock.index_sha256 {
        return Err(ImageReadError::Digest { what: "索引" });
    }
    let index = ImageIndex::decode(&bytes, superblock.used_blocks)?;
    for current in [superblock.system, superblock.user] {
        if index.object(&current.id).is_none() {
            return Err(ImageReadError::Inconsistent {
                what: "今の世代の記録が索引に無い",
            });
        }
    }
    Ok(index)
}

fn read_whole<S: ReadAt>(
    source: &mut S,
    limits: &ReadLimits,
    used: u64,
    offset: u64,
    length: u64,
    what: &'static str,
) -> Result<Vec<u8>, ImageReadError> {
    if length > limits.whole_bytes {
        return Err(ImageReadError::TooLarge { what, length });
    }
    if offset.checked_add(length).is_none_or(|end| end > used) {
        return Err(ImageReadError::Inconsistent { what });
    }
    let mut bytes = vec![0u8; length as usize];
    source.read_exact_at(offset, &mut bytes)?;
    Ok(bytes)
}

/// 置き場の範囲への書き込みの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageWrite {
    /// 使っている範囲の後ろへの書き足し（中身と索引）。
    Append,
    /// 今使っていない見出しの枠（0 か 1）を丸ごと書く。[`check_slot_update`] と [`check_index_update`] が要る。
    Slot(usize),
}

fn write_error(reason: &'static str) -> Error {
    Error::ImageFormat { reason }
}

/// 像の `offset` から `length` バイトへの書き込みを、書き手の決まりで分ける。使っている範囲の
/// 書き換え、今の枠への書き込み、枠の一部だけの書き込みは断る。
pub fn classify_write(
    current_slot: usize,
    current: &Superblock,
    offset: u64,
    length: u64,
) -> Result<ImageWrite, Error> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| write_error("書き込みの範囲が大きすぎる"))?;
    if length == 0 {
        return Err(write_error("長さ 0 の書き込み"));
    }
    let slots_end = 2 * IMAGE_BLOCK_BYTES;
    if offset < slots_end {
        let slot = (offset / IMAGE_BLOCK_BYTES) as usize;
        if offset != slot as u64 * IMAGE_BLOCK_BYTES || length != IMAGE_BLOCK_BYTES {
            return Err(write_error("見出しの枠は 1 つを丸ごと書く"));
        }
        if slot == current_slot {
            return Err(write_error("今使っている見出しの枠は書き換えない"));
        }
        return Ok(ImageWrite::Slot(slot));
    }
    let used = current
        .used_blocks
        .checked_mul(IMAGE_BLOCK_BYTES)
        .ok_or_else(|| write_error("used_blocks が大きすぎる"))?;
    if offset < used || end <= used {
        return Err(write_error(
            "使っている範囲は書き換えない（後ろに書き足すだけ）",
        ));
    }
    Ok(ImageWrite::Append)
}

/// 今使っていない枠に書く 4096 バイトが、今の枠の次として正しいかを確かめ、新しい枠を返す。
/// 索引の確かめは [`check_index_update`]。
pub fn check_slot_update(current: &Superblock, bytes: &[u8]) -> Result<Superblock, Error> {
    let next = Superblock::decode(bytes)?;
    if next.sequence != current.sequence.wrapping_add(1) || next.sequence == 0 {
        return Err(write_error("新しい枠の sequence は今の枠の次"));
    }
    if next.arch != current.arch {
        return Err(write_error("新しい枠の arch が今の枠と違う"));
    }
    if next.used_blocks < current.used_blocks {
        return Err(write_error("新しい枠の used_blocks が今より小さい"));
    }
    Ok(next)
}

/// 新しい枠の索引（`index_bytes`、枠の `index_offset` から `index_length` バイトを読んだもの）が、
/// SHA-256 と形が合い、前の索引のものを全部同じまま残し、新しい今の世代を持つことを確かめる。
pub fn check_index_update(
    previous: &ImageIndex,
    next: &Superblock,
    index_bytes: &[u8],
) -> Result<ImageIndex, Error> {
    if index_bytes.len() as u64 != next.index_length
        || Sha256Digest::of(index_bytes) != next.index_sha256
    {
        return Err(write_error("新しい枠の索引の SHA-256 か長さが合わない"));
    }
    let index = ImageIndex::decode(index_bytes, next.used_blocks)?;
    for object in &previous.objects {
        if index.object(&object.sha256) != Some(object) {
            return Err(write_error("前の索引の中身が新しい索引に同じまま無い"));
        }
    }
    for package in &previous.packages {
        if index.package(&package.id) != Some(package) {
            return Err(write_error(
                "前の索引のパッケージが新しい索引に同じまま無い",
            ));
        }
    }
    for generation in &previous.generations {
        if index.generation(generation.profile, generation.number) != Some(generation) {
            return Err(write_error("前の索引の世代が新しい索引に同じまま無い"));
        }
    }
    for gate in &previous.gates {
        if index.gate(&gate.package) != Some(gate) {
            return Err(write_error("前の索引の関門の行が新しい索引に同じまま無い"));
        }
    }
    for rollback in &previous.rollbacks {
        if !index.rollbacks.contains(rollback) {
            return Err(write_error(
                "前の索引の戻した記録の行が新しい索引に同じまま無い",
            ));
        }
    }
    for profile in Profile::ALL {
        let current = next.current(profile);
        match index.generation(profile, current.number) {
            Some(entry) if entry.id == current.id => {}
            _ => return Err(write_error("新しい枠の今の世代が索引に無い")),
        }
    }
    Ok(index)
}

/// 索引を少しずつ読む口（書き手が、索引を丸ごと持たずに確かめるため）。
struct IndexCursor {
    next: u64,
    end: u64,
    buf: Vec<u8>,
    pos: usize,
    hasher: Option<Sha256>,
}

/// 一度に読む量。
const CURSOR_CHUNK: u64 = 4096;

impl IndexCursor {
    fn new(offset: u64, length: u64, hash: bool) -> Self {
        Self {
            next: offset,
            end: offset.saturating_add(length),
            buf: Vec::new(),
            pos: 0,
            hasher: hash.then(Sha256::new),
        }
    }

    fn take<S: ReadAt>(&mut self, source: &mut S, out: &mut [u8]) -> Result<(), ImageReadError> {
        let mut done = 0;
        while done < out.len() {
            if self.pos == self.buf.len() {
                let n = (self.end - self.next).min(CURSOR_CHUNK) as usize;
                if n == 0 {
                    return Err(ImageReadError::Inconsistent {
                        what: "索引が短い"
                    });
                }
                self.buf.resize(n, 0);
                source.read_exact_at(self.next, &mut self.buf)?;
                if let Some(hasher) = self.hasher.as_mut() {
                    hasher.update(&self.buf);
                }
                self.next += n as u64;
                self.pos = 0;
            }
            let k = (out.len() - done).min(self.buf.len() - self.pos);
            out[done..done + k].copy_from_slice(&self.buf[self.pos..self.pos + k]);
            self.pos += k;
            done += k;
        }
        Ok(())
    }

    /// 全部読み終えていること（と、数えていれば SHA-256）。
    fn finish(self) -> Result<Option<Sha256Digest>, ImageReadError> {
        if self.next != self.end || self.pos != self.buf.len() {
            return Err(ImageReadError::Inconsistent {
                what: "索引の長さが数と合わない",
            });
        }
        Ok(self.hasher.map(|hasher| {
            let mut digest = [0u8; 32];
            digest.copy_from_slice(&hasher.finalize());
            Sha256Digest(digest)
        }))
    }

    /// 索引の見出しを読み、5 つの数（版 1 では関門と戻した記録、版 2 では戻した記録の表は 0）を返す
    /// （長さが数と合うことも確かめる）。
    fn header<S: ReadAt>(
        &mut self,
        source: &mut S,
        length: u64,
    ) -> Result<[u64; 5], ImageReadError> {
        use crate::image::{
            INDEX_RECORD_BYTES, INDEX_VERSION_WITH_GATES, INDEX_VERSION_WITH_ROLLBACKS,
            index_header_bytes,
        };
        let mut header = [0u8; 56];
        self.take(source, &mut header[..40])?;
        let version = u32::from_le_bytes(header[8..12].try_into().expect("4"));
        let size = match index_header_bytes(version) {
            Some(size) if &header[..8] == crate::image::INDEX_MAGIC && header[12..16] == [0; 4] => {
                size
            }
            _ => return Err(write_error("索引の先頭か版が違う").into()),
        };
        self.take(source, &mut header[40..size])?;
        let count = |at: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&header[at..at + 8]);
            u64::from_le_bytes(b)
        };
        let counts = [
            count(16),
            count(24),
            count(32),
            if version >= INDEX_VERSION_WITH_GATES {
                count(40)
            } else {
                0
            },
            if version >= INDEX_VERSION_WITH_ROLLBACKS {
                count(48)
            } else {
                0
            },
        ];
        if version == INDEX_VERSION_WITH_GATES && counts[3] == 0 {
            return Err(write_error("版 2 の索引に関門の表が無い").into());
        }
        if version == INDEX_VERSION_WITH_ROLLBACKS && counts[4] == 0 {
            return Err(write_error("版 3 の索引に戻した記録の表が無い").into());
        }
        let mut expected = Some(size as u64);
        for (count, record) in counts.iter().zip(INDEX_RECORD_BYTES) {
            expected = expected.and_then(|n| n.checked_add(count.checked_mul(record as u64)?));
        }
        if expected != Some(length) {
            return Err(write_error("索引の長さが数と合わない").into());
        }
        Ok(counts)
    }
}

/// 書き手の決まり（[`check_index_update`] と同じ）を、索引を丸ごと持たずに確かめる（StorageOS
/// のように持てる量の小さい書き手のため）。`source` は像（先頭から）。前の枠の索引と新しい枠の
/// 索引を並べて少しずつ読み、新しい索引の SHA-256、並び、前の索引の中身・パッケージ・世代が全部
/// 同じまま残ること、新しく足した中身が前の使っている範囲の後ろ（と新しい使っている範囲の中）に
/// あること、新しい今の世代が索引にあることを確かめる。中身どうしの重なりとパッケージの指す先は、
/// 読む側が索引を開くときに確かめる（合わなければ前の枠を使う。[`ImageReader::open`]）。
pub fn check_index_update_streaming<S: ReadAt>(
    source: &mut S,
    previous: &Superblock,
    next: &Superblock,
) -> Result<(), ImageReadError> {
    let previous_used = previous.used_blocks * IMAGE_BLOCK_BYTES;
    let next_used = next.used_blocks * IMAGE_BLOCK_BYTES;
    let mut old = IndexCursor::new(previous.index_offset, previous.index_length, false);
    let mut new = IndexCursor::new(next.index_offset, next.index_length, true);
    let old_counts = old.header(source, previous.index_length)?;
    let new_counts = new.header(source, next.index_length)?;
    // 表ごとの記録の長さ（中身、パッケージ、世代、関門、戻した記録）。並びの鍵は sort_key。
    let tables = crate::image::INDEX_RECORD_BYTES;
    let mut current_found = [false; 2];
    for (table, record_len) in tables.iter().copied().enumerate() {
        let mut old_left = old_counts[table];
        let mut old_record = [0u8; 96];
        let mut have_old = false;
        let mut previous_key = None;
        for _ in 0..new_counts[table] {
            let mut record = [0u8; 96];
            new.take(source, &mut record[..record_len])?;
            let key = sort_key(table, &record);
            if previous_key.is_some_and(|previous| key <= previous) {
                return Err(write_error("新しい索引の並びが違うか重複がある").into());
            }
            previous_key = Some(key);
            if !have_old && old_left > 0 {
                old.take(source, &mut old_record[..record_len])?;
                old_left -= 1;
                have_old = true;
            }
            // 前の索引の記録で、この鍵より前のものは、新しい索引に無い。
            if have_old && sort_key(table, &old_record) < key {
                return Err(write_error("前の索引のものが新しい索引に無い").into());
            }
            let carried = have_old && sort_key(table, &old_record) == key;
            if carried {
                if old_record[..record_len] != record[..record_len] {
                    return Err(write_error("前の索引のものが新しい索引で変わっている").into());
                }
                have_old = false;
            }
            match table {
                0 => {
                    let offset = u64::from_le_bytes(record[32..40].try_into().expect("8"));
                    let length = u64::from_le_bytes(record[40..48].try_into().expect("8"));
                    let end = offset
                        .checked_add(crate::image::blocks_for(length) * IMAGE_BLOCK_BYTES)
                        .ok_or_else(|| write_error("中身の範囲が大きすぎる"))?;
                    if length == 0
                        || !offset.is_multiple_of(IMAGE_BLOCK_BYTES)
                        || offset < crate::image::DATA_START_BLOCK * IMAGE_BLOCK_BYTES
                        || end > next_used
                    {
                        return Err(write_error("新しい索引の中身の範囲が決まりに合わない").into());
                    }
                    if !carried && offset < previous_used {
                        return Err(
                            write_error("新しく足した中身が前の使っている範囲の中にある").into(),
                        );
                    }
                }
                2 => {
                    if record[1..8] != [0; 7] || !matches!(record[0], 1..=3) {
                        return Err(write_error("新しい索引の世代の記録が決まりに合わない").into());
                    }
                    let number = u64::from_le_bytes(record[8..16].try_into().expect("8"));
                    for (i, current) in [next.system, next.user].iter().enumerate() {
                        if record[0] == i as u8 + 1
                            && number == current.number
                            && record[16..48] == current.id.0
                        {
                            current_found[i] = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if have_old || old_left > 0 {
            return Err(write_error("前の索引のものが新しい索引に無い").into());
        }
    }
    old.finish()?;
    if new.finish()? != Some(next.index_sha256) {
        return Err(ImageReadError::Digest {
            what: "新しい索引"
        });
    }
    if current_found != [true, true] {
        return Err(write_error("新しい枠の今の世代が索引に無い").into());
    }
    Ok(())
}

/// 索引の表 `table` の記録の並びの鍵（世代は profile と番号、ほかの表は先頭の 32 バイト）。
fn sort_key(table: usize, record: &[u8; 96]) -> [u8; 33] {
    let mut key = [0u8; 33];
    if table == 2 {
        key[0] = record[0];
        let number = u64::from_le_bytes(record[8..16].try_into().expect("8"));
        key[1..9].copy_from_slice(&number.to_be_bytes());
    } else {
        key[..32].copy_from_slice(&record[..32]);
    }
    key
}
