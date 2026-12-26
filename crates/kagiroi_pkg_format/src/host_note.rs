//! Mac の道具が、動いているデスクトップに「いま新しい版を作っている」「作れなかった」を伝える
//! 1 ブロック。
//!
//! 置き場の像が使っている範囲の直後（届いた更新があれば、その範囲の直後）の、空きのブロックに
//! 置く。置き場の中身でも、今の世代の一部でもない。無ければ、読めなければ、何も伝わらないだけで、
//! 更新が入るかどうかには関わらない。

use crate::digest::Sha256Digest;
use crate::image::{IMAGE_BLOCK_BYTES, Superblock};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const MAGIC: &[u8; 8] = b"KGRMAC1\0";
const HEAD: usize = MAGIC.len() + 4 + 2 + 2;
/// 伝える文の長さの上限。
pub const TEXT_MAX: usize = IMAGE_BLOCK_BYTES as usize - HEAD - 32 - 128;

word_enum! {
    /// Mac の道具がしていること。
    HostWork {
        /// 作っている。続くあいだ [`HostNote::beat`] が進む。
        Making = "making",
        /// 作れなかった。次に作り始めるまで残る。
        Failed = "failed",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostNote {
    pub work: HostWork,
    pub package: String,
    /// 作っているときは変わったファイル、作れなかったときは理由。
    pub text: String,
    /// 書くたびに変わる数。止まったままの「作っている」は、道具がもういないしるし。
    pub beat: u32,
    /// 前に作ったときにかかった秒数。0 は、まだ分からない。
    pub usual_secs: u16,
}

/// 置く場所。像の範囲の始まりから数えたバイト。
pub fn place(current: &Superblock, staged: Option<&Superblock>) -> u64 {
    staged.unwrap_or(current).used_blocks * IMAGE_BLOCK_BYTES
}

impl HostNote {
    /// 1 ブロック。長すぎる文は切る。パッケージの名前は 1 行（128 バイトまで）。
    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.package.len() > 100 || self.package.contains('\n') {
            return None;
        }
        let mut end = self.text.len().min(TEXT_MAX);
        while !self.text.is_char_boundary(end) {
            end -= 1;
        }
        let told = [self.work.as_str(), &self.package, &self.text[..end]].join("\n");
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&self.beat.to_le_bytes());
        out.extend_from_slice(&self.usual_secs.to_le_bytes());
        out.extend_from_slice(&(told.len() as u16).to_le_bytes());
        out.extend_from_slice(told.as_bytes());
        let digest = Sha256Digest::of(&out);
        out.extend_from_slice(&digest.0);
        out.resize(IMAGE_BLOCK_BYTES as usize, 0);
        Some(out)
    }

    pub fn decode(block: &[u8]) -> Option<Self> {
        let head = block.get(..HEAD).filter(|head| head.starts_with(MAGIC))?;
        let length = usize::from(u16::from_le_bytes([head[14], head[15]]));
        let (told, digest) = block.get(..HEAD + length + 32)?.split_at(HEAD + length);
        if Sha256Digest::of(told).0 != digest {
            return None;
        }
        let mut lines = core::str::from_utf8(&told[HEAD..]).ok()?.splitn(3, '\n');
        Some(Self {
            work: HostWork::parse(lines.next()?)?,
            package: lines.next()?.to_string(),
            text: lines.next()?.to_string(),
            beat: u32::from_le_bytes([head[8], head[9], head[10], head[11]]),
            usual_secs: u16::from_le_bytes([head[12], head[13]]),
        })
    }
}
