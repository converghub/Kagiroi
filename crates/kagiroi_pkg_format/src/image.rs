//! 置き場のディスクの像 `kagiroi-pkg-store-image-v1`（読む側も書く側も使う決まり）。
//!
//! 置き場（説明書き、署名、木の索引、世代の記録、ファイルの中身）を 1 つのディスクの像にする。
//! どれも中身の SHA-256 で名前の付いた「中身」として置き、索引で引く。ゲストでは、この像を読む
//! 側が、今の世代のパッケージを `/opt/kagiroi/pkg/<名前>/` に見せる（rootfs を組むときの
//! `prefix` のパッケージの置き場所と同じパス）。
//!
//! 大きさの上限は決めない。像は中身に合わせた大きさで作り、あとから足すときは、使っている
//! 範囲の後ろに中身と新しい索引を書き足し、見出しを書き換える（前の中身と索引は残る）。
//!
//! ブロックは 4096 バイト。数はすべて小さい方から並べる。
//!
//! ```text
//! ブロック 0 と 1: 見出しの枠 A と B（どちらも 4096 バイト）
//!     0  magic "KGPKIMG1"
//!     8  version u32 = 1
//!    12  block_size u32 = 4096
//!    16  sequence u64          書き換えるたびに 1 増やす
//!    24  used_blocks u64       使っているブロックの数（像のファイルはこれ以上の大きさ）
//!    32  index_offset u64      索引の位置（バイト、ブロックの境目）
//!    40  index_length u64
//!    48  index_sha256 [32]
//!    80  arch u8（1 = aarch64、2 = x86_64）、0 を 7 バイト
//!    88  system の今の世代: number u64、id [32]
//!   128  user の今の世代:   number u64、id [32]
//!   168  0 で埋める
//!  4064  枠の確かめ: 0..4064 の SHA-256 [32]
//!
//! ブロック 2 から: 中身。1 つの中身はブロックの境目から始まり、残りを 0 で埋める。同じ
//! SHA-256 の中身は 1 つだけ置く。大きさ 0 の中身（空のファイル）は置かない。
//!
//! 索引（index_offset から index_length バイト。ブロックの境目から）:
//!     0  magic "KGPKIDX1"
//!     8  version u32 = 1、0 を 4 バイト
//!    16  中身の数 u64、パッケージの数 u64、世代の数 u64
//!    40  中身の表:     数 × 48 バイト（sha256 [32]、offset u64、length u64）。SHA-256 の順
//!        パッケージの表: 数 × 96 バイト（id [32]、tree [32]、signature [32]（無ければ 0））。id の順
//!        世代の表:     数 × 48 バイト（profile u8（1 = system、2 = user、3 = shelf）、
//!                      0 を 7 バイト、number u64、id [32]）。profile、number の順
//! ```
//!
//! 索引の版 2 は、見出しの 40 バイト目に関門の数 u64 を足し（見出しは 48 バイト）、世代の表の後ろに
//! 関門の表（数 × 96 バイト: パッケージの ID、要約の SHA-256、署名の SHA-256）を置く。版 3 は、さらに
//! 48 バイト目に「戻した」記録の数 u64 を足し（見出しは 56 バイト）、関門の表の後ろに戻した記録の表
//! （数 × 64 バイト: 記録 `kagiroi-pkg-rollback-v1` の SHA-256、パッケージの ID。記録の SHA-256 の順）を
//! 置く。版 2 は関門の表が 1 行以上、版 3 は戻した記録の表が 1 行以上のときだけ使う（関門の表は 0 行でも
//! よい）。書く側は要るいちばん小さい版で書き、読む側はどれも読む。
//!
//! パッケージの id は説明書き（正規の書き方）の SHA-256、木は木の符号化の SHA-256、世代の id は
//! 世代の記録の SHA-256 なので、どれも中身の表で引ける。
//!
//! 見出しを書き換えるときは、今使っていない方の枠に書く。読む側は、確かめが合う枠のうち
//! `sequence` の大きい方を使う。書きかけで電源が落ちても、もう一方の枠が前の状態を指したまま
//! 残る（ゲストの中で今の世代を切り替えるときも、この枠の書き換えだけで済む）。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::generation::Profile;
use crate::manifest::Arch;
use alloc::vec::Vec;
use sha2::{Digest as _, Sha256};

/// ブロックの大きさ。
pub const IMAGE_BLOCK_BYTES: u64 = 4096;
/// 見出しの枠の先頭。
pub const IMAGE_MAGIC: &[u8; 8] = b"KGPKIMG1";
/// 索引の先頭。
pub const INDEX_MAGIC: &[u8; 8] = b"KGPKIDX1";
pub const IMAGE_VERSION: u32 = 1;
/// 中身が始まるブロック（0 と 1 は見出しの枠）。
pub const DATA_START_BLOCK: u64 = 2;
const SLOT_CHECKED: usize = 4064;
const OBJECT_RECORD: usize = 48;
const PACKAGE_RECORD: usize = 96;
const GENERATION_RECORD: usize = 48;
const INDEX_HEADER: usize = 40;

fn image_error(reason: &'static str) -> Error {
    Error::ImageFormat { reason }
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let mut out = [0u8; 4];
    out.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(out)
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut out = [0u8; 8];
    out.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(out)
}

fn digest_at(bytes: &[u8], at: usize) -> Sha256Digest {
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes[at..at + 32]);
    Sha256Digest(out)
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&Sha256::digest(bytes));
    out
}

/// `length` バイトが占めるブロックの数。
pub fn blocks_for(length: u64) -> u64 {
    length.div_ceil(IMAGE_BLOCK_BYTES)
}

fn arch_byte(arch: Arch) -> Result<u8, Error> {
    match arch {
        Arch::Aarch64 => Ok(1),
        Arch::X86_64 => Ok(2),
        _ => Err(image_error("置き場の arch は aarch64 か x86_64")),
    }
}

fn profile_byte(profile: Profile) -> u8 {
    match profile {
        Profile::System => 1,
        Profile::User => 2,
        Profile::Shelf => 3,
    }
}

/// 今の世代（番号と、世代の記録の SHA-256）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurrentGeneration {
    pub number: u64,
    pub id: Sha256Digest,
}

/// 見出しの枠。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Superblock {
    pub sequence: u64,
    pub used_blocks: u64,
    pub index_offset: u64,
    pub index_length: u64,
    pub index_sha256: Sha256Digest,
    pub arch: Arch,
    pub system: CurrentGeneration,
    pub user: CurrentGeneration,
}

impl Superblock {
    /// 4096 バイトにする（最後の 32 バイトは確かめ）。
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let mut out = Vec::with_capacity(IMAGE_BLOCK_BYTES as usize);
        out.extend_from_slice(IMAGE_MAGIC);
        out.extend_from_slice(&IMAGE_VERSION.to_le_bytes());
        out.extend_from_slice(&(IMAGE_BLOCK_BYTES as u32).to_le_bytes());
        out.extend_from_slice(&self.sequence.to_le_bytes());
        out.extend_from_slice(&self.used_blocks.to_le_bytes());
        out.extend_from_slice(&self.index_offset.to_le_bytes());
        out.extend_from_slice(&self.index_length.to_le_bytes());
        out.extend_from_slice(&self.index_sha256.0);
        out.push(arch_byte(self.arch)?);
        out.extend_from_slice(&[0u8; 7]);
        for current in [self.system, self.user] {
            out.extend_from_slice(&current.number.to_le_bytes());
            out.extend_from_slice(&current.id.0);
        }
        out.resize(SLOT_CHECKED, 0);
        let check = sha256(&out);
        out.extend_from_slice(&check);
        Ok(out)
    }

    /// 枠を読む。確かめが合わない、決まりに合わないものは誤り。
    pub fn decode(slot: &[u8]) -> Result<Self, Error> {
        if slot.len() != IMAGE_BLOCK_BYTES as usize {
            return Err(image_error("見出しの枠は 4096 バイト"));
        }
        if &slot[..8] != IMAGE_MAGIC {
            return Err(image_error("見出しの枠の先頭が KGPKIMG1 でない"));
        }
        if sha256(&slot[..SLOT_CHECKED]) != slot[SLOT_CHECKED..] {
            return Err(image_error(
                "見出しの枠の確かめが合わない（書きかけか壊れている）",
            ));
        }
        if u32_at(slot, 8) != IMAGE_VERSION {
            return Err(image_error("知らない版"));
        }
        if u64::from(u32_at(slot, 12)) != IMAGE_BLOCK_BYTES {
            return Err(image_error("ブロックの大きさが 4096 でない"));
        }
        let arch = match slot[80] {
            1 => Arch::Aarch64,
            2 => Arch::X86_64,
            _ => return Err(image_error("知らない arch")),
        };
        if slot[81..88].iter().any(|b| *b != 0) || slot[168..SLOT_CHECKED].iter().any(|b| *b != 0) {
            return Err(image_error("0 で埋める場所が 0 でない"));
        }
        let current = |at: usize| CurrentGeneration {
            number: u64_at(slot, at),
            id: digest_at(slot, at + 8),
        };
        let superblock = Self {
            sequence: u64_at(slot, 16),
            used_blocks: u64_at(slot, 24),
            index_offset: u64_at(slot, 32),
            index_length: u64_at(slot, 40),
            index_sha256: digest_at(slot, 48),
            arch,
            system: current(88),
            user: current(128),
        };
        superblock.validate()?;
        Ok(superblock)
    }

    fn validate(&self) -> Result<(), Error> {
        if self.sequence == 0 {
            return Err(image_error("sequence は 1 から"));
        }
        if self.system.number == 0 || self.user.number == 0 {
            return Err(image_error("世代の番号は 1 から"));
        }
        if !self.index_offset.is_multiple_of(IMAGE_BLOCK_BYTES)
            || self.index_offset < DATA_START_BLOCK * IMAGE_BLOCK_BYTES
            || (self.index_length as usize) < INDEX_HEADER
        {
            return Err(image_error("索引の位置か長さが決まりに合わない"));
        }
        let end = self
            .index_offset
            .checked_add(self.index_length)
            .ok_or_else(|| image_error("索引の範囲が大きすぎる"))?;
        let used = self
            .used_blocks
            .checked_mul(IMAGE_BLOCK_BYTES)
            .ok_or_else(|| image_error("used_blocks が大きすぎる"))?;
        if end > used {
            return Err(image_error("索引が使っている範囲の外にある"));
        }
        Ok(())
    }

    /// `profile` の今の世代。棚には無い（番号 0。[`ImageIndex::shelf`]）。
    pub fn current(&self, profile: Profile) -> CurrentGeneration {
        match profile {
            Profile::System => self.system,
            Profile::User => self.user,
            Profile::Shelf => CurrentGeneration {
                number: 0,
                id: Sha256Digest([0; 32]),
            },
        }
    }
}

/// 2 つの枠から使う方を選ぶ（読めて、`sequence` の大きい方）。返すのは枠の番号（0 か 1）。
pub fn choose_superblock(a: &[u8], b: &[u8]) -> Result<(usize, Superblock), Error> {
    match (Superblock::decode(a), Superblock::decode(b)) {
        (Ok(x), Ok(y)) => {
            if x.sequence == y.sequence {
                if x == y {
                    Ok((0, x))
                } else {
                    Err(image_error("2 つの枠が同じ sequence で違う中身"))
                }
            } else if x.sequence > y.sequence {
                Ok((0, x))
            } else {
                Ok((1, y))
            }
        }
        (Ok(x), Err(_)) => Ok((0, x)),
        (Err(_), Ok(y)) => Ok((1, y)),
        (Err(err), Err(_)) => Err(err),
    }
}

/// 中身の表の 1 行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectRef {
    pub sha256: Sha256Digest,
    /// 像の先頭からのバイト位置（ブロックの境目）。
    pub offset: u64,
    pub length: u64,
}

/// パッケージの表の 1 行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackageRef {
    /// 説明書き（正規の書き方）の SHA-256 = 中身の表のその中身。
    pub id: Sha256Digest,
    /// 木の符号化の SHA-256。
    pub tree: Sha256Digest,
    /// 署名の記録（正規の書き方）の SHA-256。
    pub signature: Option<Sha256Digest>,
}

/// 世代の表の 1 行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenerationRef {
    pub profile: Profile,
    pub number: u64,
    /// 世代の記録（正規の書き方）の SHA-256。
    pub id: Sha256Digest,
}

/// 関門の表の 1 行（索引の版 2 から）: パッケージの関門の記録の要約と、その署名。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateRef {
    /// パッケージの ID（パッケージの表にあるもの）。
    pub package: Sha256Digest,
    /// 関門の記録の要約（`kagiroi-pkg-gate-v1` の正規の書き方）の SHA-256。
    pub gate: Sha256Digest,
    /// その署名の記録（正規の書き方）の SHA-256。
    pub signature: Sha256Digest,
}

/// 戻した記録の表の 1 行（索引の版 3 から）: 監督が試用で前の版に戻したパッケージと、その記録。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RollbackRef {
    /// 戻した記録（`kagiroi-pkg-rollback-v1` の正規の書き方）の SHA-256。
    pub record: Sha256Digest,
    /// 戻したパッケージの ID（パッケージの表にあるもの）。
    pub package: Sha256Digest,
}

/// 索引。戻した記録があれば版 3、関門の表だけがあれば版 2、どちらも無ければ版 1 で書く（読む側は
/// どれも読む）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageIndex {
    pub objects: Vec<ObjectRef>,
    pub packages: Vec<PackageRef>,
    pub generations: Vec<GenerationRef>,
    /// パッケージの ID の順。
    pub gates: Vec<GateRef>,
    /// 記録の SHA-256 の順。
    pub rollbacks: Vec<RollbackRef>,
}

/// 関門の表を持つ索引の版。
pub const INDEX_VERSION_WITH_GATES: u32 = 2;
/// 戻した記録の表を持つ索引の版。
pub const INDEX_VERSION_WITH_ROLLBACKS: u32 = 3;
const GATE_RECORD: usize = 96;
const ROLLBACK_RECORD: usize = 64;

/// 索引の版の見出しの長さ（4 つの数の後ろに、版 2 は関門の数、版 3 はさらに戻した記録の数）。
pub fn index_header_bytes(version: u32) -> Option<usize> {
    match version {
        IMAGE_VERSION => Some(INDEX_HEADER),
        INDEX_VERSION_WITH_GATES => Some(INDEX_HEADER + 8),
        INDEX_VERSION_WITH_ROLLBACKS => Some(INDEX_HEADER + 16),
        _ => None,
    }
}

/// 索引の表ごとの 1 行の長さ（中身、パッケージ、世代、関門、戻した記録）。
pub const INDEX_RECORD_BYTES: [usize; 5] = [
    OBJECT_RECORD,
    PACKAGE_RECORD,
    GENERATION_RECORD,
    GATE_RECORD,
    ROLLBACK_RECORD,
];

impl ImageIndex {
    /// 表を並べて検証する。
    pub fn new(
        mut objects: Vec<ObjectRef>,
        mut packages: Vec<PackageRef>,
        mut generations: Vec<GenerationRef>,
    ) -> Result<Self, Error> {
        objects.sort_by_key(|o| o.sha256.0);
        packages.sort_by_key(|p| p.id.0);
        generations.sort_by_key(|g| (profile_byte(g.profile), g.number));
        let index = Self {
            objects,
            packages,
            generations,
            gates: Vec::new(),
            rollbacks: Vec::new(),
        };
        index.validate(None)?;
        Ok(index)
    }

    /// 戻した記録の表を付ける（記録の SHA-256 の順に並べて確かめる）。
    pub fn with_rollbacks(mut self, mut rollbacks: Vec<RollbackRef>) -> Result<Self, Error> {
        rollbacks.sort_by_key(|r| r.record.0);
        self.rollbacks = rollbacks;
        self.validate(None)?;
        Ok(self)
    }

    /// 関門の表を付ける（パッケージの ID の順に並べて確かめる）。
    pub fn with_gates(mut self, mut gates: Vec<GateRef>) -> Result<Self, Error> {
        gates.sort_by_key(|g| g.package.0);
        self.gates = gates;
        self.validate(None)?;
        Ok(self)
    }

    /// パッケージ `id` の関門の行。
    pub fn gate(&self, id: &Sha256Digest) -> Option<&GateRef> {
        self.gates
            .binary_search_by(|g| g.package.0.cmp(&id.0))
            .ok()
            .map(|i| &self.gates[i])
    }

    /// 並び、重なり、表のあいだのつながりを確かめる。`used_bytes` があれば範囲も。
    fn validate(&self, used_bytes: Option<u64>) -> Result<(), Error> {
        for pair in self.objects.windows(2) {
            if pair[0].sha256.0 >= pair[1].sha256.0 {
                return Err(image_error("中身の表が SHA-256 の順でないか重複がある"));
            }
        }
        for pair in self.packages.windows(2) {
            if pair[0].id.0 >= pair[1].id.0 {
                return Err(image_error("パッケージの表が id の順でないか重複がある"));
            }
        }
        for pair in self.generations.windows(2) {
            let a = (profile_byte(pair[0].profile), pair[0].number);
            let b = (profile_byte(pair[1].profile), pair[1].number);
            if a >= b {
                return Err(image_error(
                    "世代の表が profile と number の順でないか重複がある",
                ));
            }
        }
        let mut spans: Vec<(u64, u64)> = Vec::with_capacity(self.objects.len());
        for object in &self.objects {
            if object.length == 0 {
                return Err(image_error("大きさ 0 の中身は置かない"));
            }
            if !object.offset.is_multiple_of(IMAGE_BLOCK_BYTES)
                || object.offset < DATA_START_BLOCK * IMAGE_BLOCK_BYTES
            {
                return Err(image_error(
                    "中身の位置がブロックの境目でないか見出しに重なる",
                ));
            }
            let end = object
                .offset
                .checked_add(blocks_for(object.length) * IMAGE_BLOCK_BYTES)
                .ok_or_else(|| image_error("中身の範囲が大きすぎる"))?;
            if used_bytes.is_some_and(|used| end > used) {
                return Err(image_error("中身が使っている範囲の外にある"));
            }
            spans.push((object.offset, end));
        }
        spans.sort_unstable();
        for pair in spans.windows(2) {
            if pair[0].1 > pair[1].0 {
                return Err(image_error("中身どうしが重なる"));
            }
        }
        for package in &self.packages {
            let mut needed = alloc::vec![package.id, package.tree];
            needed.extend(package.signature);
            if needed.iter().any(|sha| self.object(sha).is_none()) {
                return Err(image_error("パッケージの表が中身の表に無いものを指す"));
            }
        }
        if self.generations.iter().any(|g| g.number == 0) {
            return Err(image_error("世代の番号は 1 から"));
        }
        if self
            .generations
            .iter()
            .any(|g| self.object(&g.id).is_none())
        {
            return Err(image_error("世代の表が中身の表に無いものを指す"));
        }
        for pair in self.gates.windows(2) {
            if pair[0].package.0 >= pair[1].package.0 {
                return Err(image_error(
                    "関門の表がパッケージの ID の順でないか重複がある",
                ));
            }
        }
        for gate in &self.gates {
            if self.package(&gate.package).is_none()
                || self.object(&gate.gate).is_none()
                || self.object(&gate.signature).is_none()
            {
                return Err(image_error("関門の表が無いパッケージか中身を指す"));
            }
        }
        for pair in self.rollbacks.windows(2) {
            if pair[0].record.0 >= pair[1].record.0 {
                return Err(image_error(
                    "戻した記録の表が記録の SHA-256 の順でないか重複がある",
                ));
            }
        }
        for rollback in &self.rollbacks {
            if self.package(&rollback.package).is_none() || self.object(&rollback.record).is_none()
            {
                return Err(image_error("戻した記録の表が無いパッケージか中身を指す"));
            }
        }
        Ok(())
    }

    /// 書くときの版（要るいちばん小さい版）。
    pub fn version(&self) -> u32 {
        if !self.rollbacks.is_empty() {
            INDEX_VERSION_WITH_ROLLBACKS
        } else if !self.gates.is_empty() {
            INDEX_VERSION_WITH_GATES
        } else {
            IMAGE_VERSION
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            INDEX_HEADER
                + self.objects.len() * OBJECT_RECORD
                + self.packages.len() * PACKAGE_RECORD
                + self.generations.len() * GENERATION_RECORD,
        );
        out.extend_from_slice(INDEX_MAGIC);
        let version = self.version();
        out.extend_from_slice(&version.to_le_bytes());
        out.extend_from_slice(&[0u8; 4]);
        for count in [
            self.objects.len(),
            self.packages.len(),
            self.generations.len(),
        ] {
            out.extend_from_slice(&(count as u64).to_le_bytes());
        }
        if version >= INDEX_VERSION_WITH_GATES {
            out.extend_from_slice(&(self.gates.len() as u64).to_le_bytes());
        }
        if version >= INDEX_VERSION_WITH_ROLLBACKS {
            out.extend_from_slice(&(self.rollbacks.len() as u64).to_le_bytes());
        }
        for object in &self.objects {
            out.extend_from_slice(&object.sha256.0);
            out.extend_from_slice(&object.offset.to_le_bytes());
            out.extend_from_slice(&object.length.to_le_bytes());
        }
        for package in &self.packages {
            out.extend_from_slice(&package.id.0);
            out.extend_from_slice(&package.tree.0);
            out.extend_from_slice(&package.signature.map(|s| s.0).unwrap_or([0; 32]));
        }
        for generation in &self.generations {
            out.push(profile_byte(generation.profile));
            out.extend_from_slice(&[0u8; 7]);
            out.extend_from_slice(&generation.number.to_le_bytes());
            out.extend_from_slice(&generation.id.0);
        }
        for gate in &self.gates {
            out.extend_from_slice(&gate.package.0);
            out.extend_from_slice(&gate.gate.0);
            out.extend_from_slice(&gate.signature.0);
        }
        for rollback in &self.rollbacks {
            out.extend_from_slice(&rollback.record.0);
            out.extend_from_slice(&rollback.package.0);
        }
        out
    }

    /// 索引を読む（見出しの `index_sha256` は呼ぶ側が確かめる）。
    pub fn decode(bytes: &[u8], used_blocks: u64) -> Result<Self, Error> {
        if bytes.len() < INDEX_HEADER || &bytes[..8] != INDEX_MAGIC {
            return Err(image_error("索引の先頭が KGPKIDX1 でない"));
        }
        let version = u32_at(bytes, 8);
        let header = index_header_bytes(version)
            .filter(|_| u32_at(bytes, 12) == 0)
            .ok_or_else(|| image_error("索引の版が違う"))?;
        if bytes.len() < header {
            return Err(image_error("索引の先頭が短い"));
        }
        let counts = [
            u64_at(bytes, 16),
            u64_at(bytes, 24),
            u64_at(bytes, 32),
            if version >= INDEX_VERSION_WITH_GATES {
                u64_at(bytes, 40)
            } else {
                0
            },
            if version >= INDEX_VERSION_WITH_ROLLBACKS {
                u64_at(bytes, 48)
            } else {
                0
            },
        ];
        if version == INDEX_VERSION_WITH_GATES && counts[3] == 0 {
            return Err(image_error("版 2 の索引に関門の表が無い"));
        }
        if version == INDEX_VERSION_WITH_ROLLBACKS && counts[4] == 0 {
            return Err(image_error("版 3 の索引に戻した記録の表が無い"));
        }
        let mut expected = header as u64;
        for (count, size) in counts.iter().zip(INDEX_RECORD_BYTES) {
            expected = count
                .checked_mul(size as u64)
                .and_then(|n| n.checked_add(expected))
                .ok_or_else(|| image_error("索引の数が大きすぎる"))?;
        }
        if expected != bytes.len() as u64 {
            return Err(image_error("索引の長さが数と合わない"));
        }
        let mut at = header;
        let mut objects = Vec::with_capacity(counts[0] as usize);
        for _ in 0..counts[0] {
            objects.push(ObjectRef {
                sha256: digest_at(bytes, at),
                offset: u64_at(bytes, at + 32),
                length: u64_at(bytes, at + 40),
            });
            at += OBJECT_RECORD;
        }
        let mut packages = Vec::with_capacity(counts[1] as usize);
        for _ in 0..counts[1] {
            let signature = digest_at(bytes, at + 64);
            packages.push(PackageRef {
                id: digest_at(bytes, at),
                tree: digest_at(bytes, at + 32),
                signature: (signature.0 != [0; 32]).then_some(signature),
            });
            at += PACKAGE_RECORD;
        }
        let mut generations = Vec::with_capacity(counts[2] as usize);
        for _ in 0..counts[2] {
            let profile = match bytes[at] {
                1 => Profile::System,
                2 => Profile::User,
                3 => Profile::Shelf,
                _ => return Err(image_error("知らない profile")),
            };
            if bytes[at + 1..at + 8].iter().any(|b| *b != 0) {
                return Err(image_error("0 で埋める場所が 0 でない"));
            }
            generations.push(GenerationRef {
                profile,
                number: u64_at(bytes, at + 8),
                id: digest_at(bytes, at + 16),
            });
            at += GENERATION_RECORD;
        }
        let mut gates = Vec::with_capacity(counts[3] as usize);
        for _ in 0..counts[3] {
            gates.push(GateRef {
                package: digest_at(bytes, at),
                gate: digest_at(bytes, at + 32),
                signature: digest_at(bytes, at + 64),
            });
            at += GATE_RECORD;
        }
        let mut rollbacks = Vec::with_capacity(counts[4] as usize);
        for _ in 0..counts[4] {
            rollbacks.push(RollbackRef {
                record: digest_at(bytes, at),
                package: digest_at(bytes, at + 32),
            });
            at += ROLLBACK_RECORD;
        }
        let index = Self {
            objects,
            packages,
            generations,
            gates,
            rollbacks,
        };
        let used = used_blocks
            .checked_mul(IMAGE_BLOCK_BYTES)
            .ok_or_else(|| image_error("used_blocks が大きすぎる"))?;
        index.validate(Some(used))?;
        Ok(index)
    }

    pub fn object(&self, sha256: &Sha256Digest) -> Option<&ObjectRef> {
        self.objects
            .binary_search_by(|o| o.sha256.0.cmp(&sha256.0))
            .ok()
            .map(|i| &self.objects[i])
    }

    pub fn package(&self, id: &Sha256Digest) -> Option<&PackageRef> {
        self.packages
            .binary_search_by(|p| p.id.0.cmp(&id.0))
            .ok()
            .map(|i| &self.packages[i])
    }

    /// 棚（いちばん新しいもの）。
    pub fn shelf(&self) -> Option<&GenerationRef> {
        self.generations
            .iter()
            .rfind(|held| held.profile == Profile::Shelf)
    }

    pub fn generation(&self, profile: Profile, number: u64) -> Option<&GenerationRef> {
        self.generations
            .binary_search_by_key(&(profile_byte(profile), number), |g| {
                (profile_byte(g.profile), g.number)
            })
            .ok()
            .map(|i| &self.generations[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(n: u8) -> Sha256Digest {
        Sha256Digest([n; 32])
    }

    fn superblock(sequence: u64) -> Superblock {
        Superblock {
            sequence,
            used_blocks: 8,
            index_offset: 28672,
            index_length: 40 + 4 * 48 + 96 + 48,
            index_sha256: d(9),
            arch: Arch::Aarch64,
            system: CurrentGeneration {
                number: 1,
                id: d(4),
            },
            user: CurrentGeneration {
                number: 1,
                id: d(4),
            },
        }
    }

    #[test]
    fn index_rejects_overlaps_dangling_references_and_empty_objects() {
        let overlap = ImageIndex::new(
            alloc::vec![
                ObjectRef {
                    sha256: d(1),
                    offset: 8192,
                    length: 5000
                },
                ObjectRef {
                    sha256: d(2),
                    offset: 12288,
                    length: 1
                },
            ],
            alloc::vec![],
            alloc::vec![],
        );
        assert!(overlap.is_err());
        let dangling = ImageIndex::new(
            alloc::vec![ObjectRef {
                sha256: d(1),
                offset: 8192,
                length: 1
            }],
            alloc::vec![PackageRef {
                id: d(1),
                tree: d(2),
                signature: None
            }],
            alloc::vec![],
        );
        assert!(dangling.is_err());
        let empty = ImageIndex::new(
            alloc::vec![ObjectRef {
                sha256: d(1),
                offset: 8192,
                length: 0
            }],
            alloc::vec![],
            alloc::vec![],
        );
        assert!(empty.is_err());
    }

    #[test]
    fn the_valid_slot_with_the_larger_sequence_wins() {
        let a = superblock(1).encode().unwrap();
        let b = superblock(2).encode().unwrap();
        assert_eq!(a.len(), 4096);
        assert_eq!(choose_superblock(&a, &b).unwrap().0, 1);
        assert_eq!(choose_superblock(&b, &a).unwrap().0, 0);
        // 書きかけ（確かめが合わない）の枠は使わない。
        let mut torn = b.clone();
        torn[20] ^= 1;
        assert_eq!(choose_superblock(&a, &torn).unwrap(), (0, superblock(1)));
        assert!(choose_superblock(&torn, &torn).is_err());
        // 空の枠。
        assert_eq!(choose_superblock(&[0u8; 4096], &a).unwrap().0, 1);
        // 同じ sequence で違う中身は決められない。
        let mut other = superblock(1);
        other.user.number = 2;
        assert!(choose_superblock(&a, &other.encode().unwrap()).is_err());
        // 索引が使っている範囲の外。
        let mut bad = superblock(1);
        bad.used_blocks = 7;
        assert!(bad.encode().is_err());
    }

    #[test]
    fn rollback_rows_make_the_index_version_3_and_must_point_inside() {
        let mut objects = sample_index().objects;
        objects.push(ObjectRef {
            sha256: d(5),
            offset: 28672,
            length: 100,
        });
        let base =
            ImageIndex::new(objects, sample_index().packages, sample_index().generations).unwrap();
        assert_eq!(base.version(), IMAGE_VERSION);
        let marked = base
            .clone()
            .with_rollbacks(alloc::vec![RollbackRef {
                record: d(5),
                package: d(1),
            }])
            .unwrap();
        assert_eq!(marked.version(), INDEX_VERSION_WITH_ROLLBACKS);
        let bytes = marked.encode();
        assert_eq!(u32_at(&bytes, 8), INDEX_VERSION_WITH_ROLLBACKS);
        assert_eq!(bytes.len(), 56 + 5 * 48 + 96 + 48 + 64);
        assert_eq!(ImageIndex::decode(&bytes, 9).unwrap(), marked);
        // 版 3 で戻した記録の表が空なのは正規でない。
        let mut empty = bytes[..56].to_vec();
        empty[48..56].copy_from_slice(&0u64.to_le_bytes());
        empty.extend_from_slice(&bytes[56..bytes.len() - 64]);
        assert!(ImageIndex::decode(&empty, 9).is_err());
        // 無いパッケージ・無い中身を指す行は断る。
        for (record, package) in [(d(5), d(7)), (d(7), d(1))] {
            assert!(
                base.clone()
                    .with_rollbacks(alloc::vec![RollbackRef { record, package }])
                    .is_err()
            );
        }
    }

    #[test]
    fn index_round_trips_and_looks_up_by_digest() {
        let index = sample_index();
        let bytes = index.encode();
        let back = ImageIndex::decode(&bytes, 8).unwrap();
        assert_eq!(back, index);
        assert_eq!(back.object(&d(1)).unwrap().length, 5000);
        assert!(back.object(&d(7)).is_none());
        assert_eq!(back.package(&d(1)).unwrap().signature, Some(d(3)));
        assert_eq!(back.generation(Profile::User, 1).unwrap().id, d(4));
        assert!(back.generation(Profile::System, 1).is_none());
        // 使っている範囲の外。
        assert!(ImageIndex::decode(&bytes, 6).is_err());
        // 長さが数と合わない。
        assert!(ImageIndex::decode(&bytes[..bytes.len() - 1], 8).is_err());
    }

    fn sample_index() -> ImageIndex {
        ImageIndex::new(
            alloc::vec![
                ObjectRef {
                    sha256: d(3),
                    offset: 8192,
                    length: 10
                },
                ObjectRef {
                    sha256: d(1),
                    offset: 12288,
                    length: 5000
                },
                ObjectRef {
                    sha256: d(2),
                    offset: 20480,
                    length: 1
                },
                ObjectRef {
                    sha256: d(4),
                    offset: 24576,
                    length: 4096
                },
            ],
            alloc::vec![PackageRef {
                id: d(1),
                tree: d(2),
                signature: Some(d(3))
            }],
            alloc::vec![GenerationRef {
                profile: Profile::User,
                number: 1,
                id: d(4)
            }],
        )
        .unwrap()
    }
}
