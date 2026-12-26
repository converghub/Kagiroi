//! 試している版の記録と、それを置く場所。
//!
//! DisplayOS（`shell/pkg_core.rs`）は、試し始めた版、試用を通った版、入れられなかった版を、
//! 置き場の像が使っている範囲の後ろの空きに、部品ごとの 1 ブロックで残す。Mac の道具は、
//! 送った版がどうなったかをここから読む（`kagiroi-pkg image list`）。古い世代を畳んで像を
//! 作り直す道具（`kagiroi-pkg image tidy`）は、記録を新しい像の後ろへ移す。
use crate::Sha256Digest;
use crate::image::IMAGE_BLOCK_BYTES;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const MAGIC: &[u8; 8] = b"KGRTRY2\0";
/// 記録を持つ部品（デスクトップ本体とカーネル）の数。
pub const PARTS: u64 = 2;
/// 使っている範囲から離す MiB。ディスクが届くうちでいちばん遠い所に置く。あいだに届いた更新で
/// 上書きされないため。
const BEHIND_MIB: [u64; 10] = [512, 256, 128, 64, 32, 16, 8, 4, 2, 1];
/// 理由の長さの上限。
const WHY_BYTES: usize = 1024;

/// `part` 番目の部品の記録がありうる場所（像の範囲の始まりから数えたバイト）。遠い順。
pub fn places(used_bytes: u64, part: u64) -> impl Iterator<Item = u64> {
    BEHIND_MIB
        .into_iter()
        .map(move |far| used_bytes + part * IMAGE_BLOCK_BYTES + (far << 20))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrialState {
    /// 試し始めた。このあとの記録が無ければ、終わらないうちに止まった。
    Trying,
    /// 試用を通った。
    Kept,
    /// 入れられなかった。一度も動いていないので、次の起動では試してよい。
    Refused,
}

impl TrialState {
    const ALL: [Self; 3] = [Self::Trying, Self::Kept, Self::Refused];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trying => "trying",
            Self::Kept => "kept",
            Self::Refused => "refused",
        }
    }
}

/// ある世代が指す版が、どうなったか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialNote {
    pub id: Sha256Digest,
    pub generation: u64,
    pub state: TrialState,
    /// 入れられなかった理由。
    pub why: String,
}

impl TrialNote {
    pub fn encode(&self) -> Vec<u8> {
        let mut end = self.why.len().min(WHY_BYTES);
        while !self.why.is_char_boundary(end) {
            end -= 1;
        }
        let mut block = MAGIC.to_vec();
        block.extend_from_slice(&self.id.0);
        block.extend_from_slice(&self.generation.to_le_bytes());
        block.push(self.state as u8);
        block.extend_from_slice(&(end as u16).to_le_bytes());
        block.extend_from_slice(&self.why.as_bytes()[..end]);
        let digest = Sha256Digest::of(&block);
        block.extend_from_slice(&digest.0);
        block.resize(IMAGE_BLOCK_BYTES as usize, 0);
        block
    }

    /// 書きかけや別の物なら `None`。
    pub fn decode(block: &[u8]) -> Option<Self> {
        let (magic, rest) = block.split_first_chunk::<8>()?;
        let (id, rest) = rest.split_first_chunk::<32>()?;
        let (generation, rest) = rest.split_first_chunk::<8>()?;
        let (&[state, a, b], rest) = rest.split_first_chunk::<3>()?;
        let length = usize::from(u16::from_le_bytes([a, b]));
        let why = rest.get(..length)?;
        let digest = rest.get(length..length + 32)?;
        let told = &block[..8 + 32 + 8 + 3 + length];
        if magic != MAGIC || Sha256Digest::of(told).0 != digest {
            return None;
        }
        Some(Self {
            id: Sha256Digest(*id),
            generation: u64::from_le_bytes(*generation),
            state: *TrialState::ALL.get(usize::from(state))?,
            why: core::str::from_utf8(why).ok()?.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_reads_back_and_a_torn_one_does_not() {
        for (state, why) in [
            (TrialState::Trying, String::new()),
            (TrialState::Kept, String::new()),
            (TrialState::Refused, "形が違う".repeat(400)),
        ] {
            let note = TrialNote {
                id: Sha256Digest::of(b"one"),
                generation: 7,
                state,
                why,
            };
            let block = note.encode();
            assert_eq!(block.len() as u64, IMAGE_BLOCK_BYTES);
            let read = TrialNote::decode(&block).unwrap();
            assert_eq!((read.id, read.generation, read.state), (note.id, 7, state));
            assert!(note.why.starts_with(&read.why) && read.why.len() <= WHY_BYTES);
            assert_eq!(read.why.is_empty(), note.why.is_empty());
            for at in [0, 20, 44, 48, 50] {
                let mut torn = block.clone();
                torn[at] ^= 0x41;
                assert_eq!(TrialNote::decode(&torn), None);
            }
            assert_eq!(TrialNote::decode(&block[..60]), None);
        }
        assert_eq!(TrialNote::decode(&[0; 4096]), None);
    }
}
