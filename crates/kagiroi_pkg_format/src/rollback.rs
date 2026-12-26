//! 戻した記録 `kagiroi-pkg-rollback-v1`: 入れ替えの監督（`apps/live_swap/swapd.py`）が試用で前の版に
//! 戻したパッケージを、置き場の側にも残す記録。
//!
//! ユーザーの認めた条件 5 は「だめなら自動で戻る。前の世代に戻せる」。監督が版を戻しても、置き場の
//! 今の世代が新しい版のままだと、次の起動や次の `pkg add` が壊れた版を前提に進む。そこで、監督が
//! 戻したら DisplayOS（置き場の書き手の側）が、
//!
//! 1. この記録を像の使っている範囲の後ろに書き足し、
//! 2. 記録を足した索引（版 3 の「戻した記録の表」、[`crate::image::RollbackRef`]）を書き足し、
//! 3. 今使っていない見出しの枠に、その索引と前の世代（`pkg undo` と同じ切り替え）を書く。
//!
//! 3 は StorageOS が書き手の決まり（[`crate::image_read::check_index_update_streaming`]）で確かめて
//! 通す。前の索引の中身・パッケージ・世代・関門・戻した記録は全部同じまま残る。
//!
//! 記録は消さない（書き手の決まり）。次の `pkg add` は、同じパッケージ（ID か、名前と版）の提案を
//! 自動では入れず、確認を求める（[`crate::policy::Change::rolled_back`]、`PKG_POLICY_ROLLED_BACK`）。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::generation::Profile;
use crate::image::{
    CurrentGeneration, IMAGE_BLOCK_BYTES, ImageIndex, ObjectRef, RollbackRef, Superblock,
    blocks_for,
};
use crate::image_read::{check_index_update, check_slot_update};
use crate::names;
use crate::toml_subset::{self, TableReader, Writer};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// `format` に書く版の名前。
pub const ROLLBACK_FORMAT_V1: &str = "kagiroi-pkg-rollback-v1";
/// 理由の長さの上限（文字）。
pub const MAX_REASON: usize = 120;

/// 戻した記録。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackRecord {
    pub profile: Profile,
    /// 戻したパッケージの ID（説明書きの SHA-256）。
    pub package: Sha256Digest,
    pub name: String,
    /// 戻した（試用に通らなかった）版。
    pub version: String,
    /// 監督が戻った先の版。
    pub back_to: String,
    /// 戻したときの今の世代（壊れた版を持つ世代）。
    pub from_generation: u64,
    /// 今にした世代。世代を替えなかったとき（前の世代に戻った先の版が無い、ほかの変更も含む、など）
    /// は `None`。
    pub to_generation: Option<u64>,
    /// 監督の言う理由（`no_health_within_20.0s` など。英数字と `._:=+-` だけ）。
    pub reason: String,
    /// 戻したもの（監督のパッケージの名前）。
    pub by: String,
    /// 監督の session と、その記録（`swap-record.jsonl`）の seq。
    pub session: String,
    pub seq: u64,
    /// 監督が戻した時刻（ゲストの時計、UNIX 時刻のミリ秒）。分からなければ `None`。
    pub at_unix_ms: Option<u64>,
    /// この記録と一緒に書いた見出しの枠の sequence。
    pub sequence: u64,
}

fn invalid(key: &str, reason: &'static str) -> Error {
    Error::InvalidValue {
        table: String::new(),
        key: key.to_string(),
        reason,
    }
}

/// 理由として書ける文字か（記録の中身を短く保ち、端末と JSON にそのまま出せる形）。
pub fn reason_ok(text: &str) -> bool {
    !text.is_empty()
        && text.chars().count() <= MAX_REASON
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:=+-".contains(&b))
}

/// 監督の session として書ける文字か。
pub fn session_ok(text: &str) -> bool {
    !text.is_empty() && text.len() <= 32 && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl RollbackRecord {
    /// 決まりに合うか。
    pub fn validate(&self) -> Result<(), Error> {
        if !names::package_name_ok(&self.name) || !names::package_name_ok(&self.by) {
            return Err(invalid("name", "説明書きと同じ名前の決まり"));
        }
        if !names::version_ok(&self.version) || !names::version_ok(&self.back_to) {
            return Err(invalid("version", "説明書きと同じ版の決まり"));
        }
        if !reason_ok(&self.reason) {
            return Err(invalid("reason", "英数字と ._:=+- の 120 文字まで"));
        }
        if !session_ok(&self.session) {
            return Err(invalid("session", "英数字の 32 文字まで"));
        }
        for (key, value, minimum) in [
            ("from_generation", Some(self.from_generation), 1),
            ("to_generation", self.to_generation, 1),
            ("seq", Some(self.seq), 0),
            ("at_unix_ms", self.at_unix_ms, 0),
            ("sequence", Some(self.sequence), 1),
        ] {
            if let Some(n) = value {
                if n < minimum {
                    return Err(invalid(key, "世代と sequence は 1 から"));
                }
                if n > toml_subset::MAX_INTEGER {
                    return Err(invalid(key, "TOML の整数の上限を超えている"));
                }
            }
        }
        if self
            .to_generation
            .is_some_and(|to| to >= self.from_generation)
        {
            return Err(invalid("to_generation", "前の世代（今より小さい番号）"));
        }
        Ok(())
    }

    /// 正規の書き方。
    pub fn to_canonical(&self) -> String {
        let mut w = Writer::new();
        w.str("format", ROLLBACK_FORMAT_V1);
        w.str("profile", self.profile.as_str());
        w.str("package", &self.package.to_text());
        w.str("name", &self.name);
        w.str("version", &self.version);
        w.str("back_to", &self.back_to);
        w.u64("from_generation", self.from_generation);
        if let Some(to) = self.to_generation {
            w.u64("to_generation", to);
        }
        w.str("reason", &self.reason);
        w.str("by", &self.by);
        w.str("session", &self.session);
        w.u64("seq", self.seq);
        if let Some(at) = self.at_unix_ms {
            w.u64("at_unix_ms", at);
        }
        w.u64("sequence", self.sequence);
        w.finish()
    }

    /// 正規の書き方の SHA-256（索引の行が指すもの）。
    pub fn id(&self) -> Sha256Digest {
        Sha256Digest::of(self.to_canonical().as_bytes())
    }

    pub fn parse_canonical(bytes: &[u8]) -> Result<Self, Error> {
        let text = core::str::from_utf8(bytes).map_err(|_| Error::TomlSyntax {
            line: 0,
            reason: "UTF-8 でない",
        })?;
        let doc = toml_subset::parse(text)?;
        doc.expect_tables(&[], &[])?;
        let mut root = TableReader::new("", &doc.root);
        let format = root.str("format")?;
        if format != ROLLBACK_FORMAT_V1 {
            return Err(Error::UnsupportedFormat {
                expected: ROLLBACK_FORMAT_V1,
                found: format.to_string(),
            });
        }
        let profile_text = root.str("profile")?;
        let profile = Profile::parse(profile_text)
            .ok_or_else(|| root.invalid("profile", "system か user"))?;
        let package_text = root.str("package")?;
        let package = Sha256Digest::parse_text(package_text)
            .ok_or_else(|| root.invalid("package", "`sha256:` と小文字の 16 進 64 文字"))?;
        let record = Self {
            profile,
            package,
            name: root.str("name")?.to_string(),
            version: root.str("version")?.to_string(),
            back_to: root.str("back_to")?.to_string(),
            from_generation: root.u64("from_generation")?,
            to_generation: root.opt_u64("to_generation")?,
            reason: root.str("reason")?.to_string(),
            by: root.str("by")?.to_string(),
            session: root.str("session")?.to_string(),
            seq: root.u64("seq")?,
            at_unix_ms: root.opt_u64("at_unix_ms")?,
            sequence: root.u64("sequence")?,
        };
        root.finish()?;
        record.validate()?;
        if record.to_canonical().as_bytes() != bytes {
            return Err(Error::NonCanonical {
                what: "戻した記録"
            });
        }
        Ok(record)
    }

    /// パッケージ `id`（名前 `name`、版 `version`）が、この記録で戻した版か。ID が同じか、名前と版が
    /// 同じなら当たる（同じ版を作り直したものも、本人に確かめるまで入れない）。
    pub fn covers(&self, id: &Sha256Digest, name: &str, version: &str) -> bool {
        self.package == *id || (self.name == name && self.version == version)
    }
}

/// 戻した記録を像に書くための、書き手の決まりに合った書き込みの手順（[`plan`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackWrite {
    /// 書き足し: 像の先頭からのバイト位置（ブロックの境目）と中身（ブロックの倍数、残りは 0）。
    /// 記録、索引の順。どれも新しい使っている範囲の中で、前の使っている範囲の後ろ。
    pub appends: Vec<(u64, Vec<u8>)>,
    /// 書き足しを全部書いたあとで書く、今使っていない見出しの枠（0 か 1）と、その 4096 バイト。
    pub slot: usize,
    pub slot_bytes: Vec<u8>,
    pub superblock: Superblock,
    /// 記録の SHA-256。
    pub record_id: Sha256Digest,
    pub index: ImageIndex,
}

fn padded(mut bytes: Vec<u8>) -> Vec<u8> {
    let len = blocks_for(bytes.len() as u64) * IMAGE_BLOCK_BYTES;
    bytes.resize(len as usize, 0);
    bytes
}

/// `record` を、今の枠 `current`（枠 `current_slot`、索引 `index`）の像に書く手順を作る。書き足しは
/// ブロック `append_block`（今の使っている範囲の終わりか、その後ろ。ホストが提案を置いていれば、その
/// 後ろ）から。`switch_to` があれば、記録の profile の今の世代をそれにする（`pkg undo` と同じ切り替え。
/// 索引にある世代であること）。`record.sequence` は新しい枠の sequence（今の次）であること。
///
/// 手順は、ホストの道具と同じ書き手の決まり（[`check_slot_update`]・[`check_index_update`]）で
/// 確かめてから返す。StorageOS は同じ決まりを流し読みで確かめる。
pub fn plan(
    current_slot: usize,
    current: &Superblock,
    index: &ImageIndex,
    record: &RollbackRecord,
    switch_to: Option<CurrentGeneration>,
    append_block: u64,
) -> Result<RollbackWrite, Error> {
    record.validate()?;
    let write_error = |reason: &'static str| Error::ImageFormat { reason };
    if record.sequence != current.sequence.wrapping_add(1) {
        return Err(write_error("戻した記録の sequence は新しい枠の sequence"));
    }
    if append_block < current.used_blocks {
        return Err(write_error("書き足しは使っている範囲の後ろから"));
    }
    if index.package(&record.package).is_none() {
        return Err(write_error("戻した記録が索引に無いパッケージを指す"));
    }
    let record_bytes = record.to_canonical().into_bytes();
    let record_id = Sha256Digest::of(&record_bytes);
    if index.object(&record_id).is_some() {
        return Err(write_error("同じ戻した記録がもう索引にある"));
    }
    let record_offset = append_block * IMAGE_BLOCK_BYTES;
    let mut objects = index.objects.clone();
    objects.push(ObjectRef {
        sha256: record_id,
        offset: record_offset,
        length: record_bytes.len() as u64,
    });
    let mut rollbacks = index.rollbacks.clone();
    rollbacks.push(RollbackRef {
        record: record_id,
        package: record.package,
    });
    let next_index = ImageIndex::new(objects, index.packages.clone(), index.generations.clone())?
        .with_gates(index.gates.clone())?
        .with_rollbacks(rollbacks)?;
    let index_bytes = next_index.encode();
    let index_block = append_block + blocks_for(record_bytes.len() as u64);
    let end_block = index_block + blocks_for(index_bytes.len() as u64);
    let mut superblock = *current;
    superblock.sequence = record.sequence;
    superblock.used_blocks = end_block;
    superblock.index_offset = index_block * IMAGE_BLOCK_BYTES;
    superblock.index_length = index_bytes.len() as u64;
    superblock.index_sha256 = Sha256Digest::of(&index_bytes);
    if let Some(to) = switch_to {
        match record.profile {
            Profile::System => superblock.system = to,
            Profile::User => superblock.user = to,
            Profile::Shelf => return Err(write_error("棚に今の世代は無い")),
        }
    }
    let slot_bytes = superblock.encode()?;
    check_slot_update(current, &slot_bytes)?;
    let checked = check_index_update(index, &superblock, &index_bytes)?;
    Ok(RollbackWrite {
        appends: alloc::vec![
            (record_offset, padded(record_bytes)),
            (index_block * IMAGE_BLOCK_BYTES, padded(index_bytes)),
        ],
        slot: 1 - current_slot,
        slot_bytes,
        superblock,
        record_id,
        index: checked,
    })
}
