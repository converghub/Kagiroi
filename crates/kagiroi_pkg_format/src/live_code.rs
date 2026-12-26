//! 動いているネイティブのプログラムが、データを残したまま移る先の「新しいコード」のファイル。
//!
//! 中身は、空いている番地に置く区画（コード・定数・新しい静的変数）だけで、動いている版が持つ
//! 静的変数は入れない。新しいコードは、それらを今の番地のまま使うように結ばれている。だから、
//! ある 1 つの起動した版の上でしか動かない。どの版かは、起動した版のコードと定数の番地とその
//! SHA-256 で示し、受け取る側が自分のメモリーと比べる。土台はいつも起動した版なので、間に別の
//! 版が入っていても、再起動の後でも、同じファイルがそのまま使える。
//!
//! 起動した版と新しい版のデータの形も入れる（[`super::live_data`]）。形が違えば、受け取る側が
//! 持っている値を組み替えてから、新しいコードを動かす。
//!
//! ファイルの全体は置き場の木の SHA-256 で照合する。ここで見るのは、番地と大きさの決まりだけ。

use alloc::vec::Vec;

/// 見出しと各区画の始まりの単位。
pub const PAGE: u64 = 4096;
/// 区画を置く単位（AArch64 の低い領域のブロック）。
pub const BLOCK: u64 = 2 << 20;
/// 新しいコードを置いてよい範囲。起動した版の像はこれより前にある。
pub const SLOTS: core::ops::Range<u64> = 0x1000_0000..0x4000_0000;
/// 起動した版のコードがあってよい範囲。
const STARTED: core::ops::Range<u64> = 0x1_0000..SLOTS.start;
pub const MAX_BYTES: u64 = 96 << 20;
const MAX_WORDS: usize = 65_536;
pub(crate) const MAGIC: [u8; 8] = *b"KGRLIVE2";
const FIXED: usize = 8 + 8 * 2 + 32 + 16 * 2 + 40 * 3 + 8 * 3 + 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveCodeError {
    /// このファイルではない。
    Magic,
    /// 途中で切れている。
    Short,
    /// 番地か大きさが決まりに合わない。
    Shape,
}

impl core::fmt::Display for LiveCodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Magic => "動かしたまま替えるコードのファイルではない",
            Self::Short => "ファイルが途中で切れている",
            Self::Shape => "番地か大きさが決まりに合わない",
        })
    }
}

/// 区画の許し方。書けて実行もできる区画は無い。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Code,
    Constants,
    Data,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub access: Access,
    pub address: u64,
    /// ファイルの中の始まりと長さ。残り（`size` まで）は 0。
    pub offset: u64,
    pub file: u64,
    pub size: u64,
}

impl Segment {
    /// 置いたときに使うブロックの範囲。
    pub fn blocks(&self) -> core::ops::Range<u64> {
        self.address..self.address + self.size.next_multiple_of(BLOCK)
    }
}

/// `start` から `length` バイトが、起動した像の書けない区画の 1 つに収まるか。
///
/// `head` は像の始まり（ELF の見出しと区画の表）。区画と区画の間には何も置かれていない番地が
/// あり、読むと落ちる。別の像のための更新は、その番地を名指しすることがある。
pub fn lies_in_image(head: &[u8], start: u64, length: u64) -> bool {
    const TABLE: usize = 32;
    const ROW: usize = 56;
    const LOAD: u32 = 1;
    const WRITE: u32 = 2;
    let word = |at: usize| -> Option<u64> {
        let bytes = head.get(at..at.checked_add(8)?)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    };
    let half = |at: usize| Some(u16::from_le_bytes([*head.get(at)?, *head.get(at + 1)?]));
    let inside = || {
        let end = start.checked_add(length)?;
        // 64 ビットのリトルエンディアン。
        if head.get(..6)? != b"\x7fELF\x02\x01" || half(54)? as usize != ROW {
            return None;
        }
        let table = usize::try_from(word(TABLE)?).ok()?;
        for index in 0..half(56)? as usize {
            let row = table.checked_add(index * ROW)?;
            let kind = word(row)?;
            let (kind, flags) = (kind as u32, (kind >> 32) as u32);
            let (address, size) = (word(row + 16)?, word(row + 40)?);
            if kind == LOAD
                && flags & WRITE == 0
                && address <= start
                && end <= address.checked_add(size)?
            {
                return Some(());
            }
        }
        None
    };
    inside().is_some()
}

/// 見出し。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveCode {
    /// 主ループの 1 回を動かす関数。
    pub entry: u64,
    /// 起動した版のコードと定数（始まりと長さ）と、それを続けて読んだ SHA-256。
    pub base: [(u64, u64); 2],
    pub base_digest: [u8; 32],
    pub segments: [Segment; 3],
    /// 錠や借用の印の番地（下 48 ビット）と幅（上 16 ビット）の表。区画の後にある。
    /// 試している版が途中で止まったとき、持ったままの錠を外すのに使う。
    pub words: usize,
    /// 起動した版とこの版のデータの形の表（[`super::live_data::Shapes`]）の長さ。印の表に続く。
    pub shapes: [u64; 2],
}

/// 印の 1 つ。
pub const fn word(address: u64, width: u16) -> u64 {
    address | (width as u64) << 48
}

pub const fn word_parts(word: u64) -> (u64, u16) {
    (word & 0xffff_ffff_ffff, (word >> 48) as u16)
}

impl LiveCode {
    /// 表の始まり。
    pub fn words_offset(&self) -> u64 {
        let last = &self.segments[2];
        (last.offset + last.file).next_multiple_of(8)
    }

    /// 形の表の始まり。
    pub fn shapes_offset(&self) -> u64 {
        self.words_offset() + self.words as u64 * 8
    }

    /// ファイルの長さ。
    pub fn bytes(&self) -> u64 {
        self.shapes_offset() + self.shapes[0] + self.shapes[1]
    }

    pub fn segment(&self, access: Access) -> &Segment {
        &self.segments[access as usize]
    }

    /// 番地と大きさの決まり。
    pub fn check(&self) -> Result<(), LiveCodeError> {
        let shape = |good: bool| good.then_some(()).ok_or(LiveCodeError::Shape);
        let mut address = SLOTS.start;
        let mut offset = PAGE;
        for (segment, access) in
            self.segments
                .iter()
                .zip([Access::Code, Access::Constants, Access::Data])
        {
            shape(
                segment.access == access
                    && segment.address.is_multiple_of(BLOCK)
                    && segment.address >= address
                    && segment.offset == offset
                    && segment.file <= segment.size
                    && segment.size != 0
                    && segment.size <= MAX_BYTES,
            )?;
            address = segment.blocks().end;
            offset = (segment.offset + segment.file).next_multiple_of(PAGE);
        }
        shape(
            address <= SLOTS.end
                && self.words <= MAX_WORDS
                && self
                    .shapes
                    .iter()
                    .all(|&length| length != 0 && length <= crate::live_data::MAX_BYTES as u64)
                && self.bytes() <= MAX_BYTES,
        )?;
        let code = self.segment(Access::Code);
        shape(
            self.entry.is_multiple_of(4)
                && (code.address..code.address + code.file).contains(&self.entry),
        )?;
        for (start, length) in self.base {
            shape(
                length != 0
                    && length <= MAX_BYTES
                    && start >= STARTED.start
                    && start
                        .checked_add(length)
                        .is_some_and(|end| end <= STARTED.end),
            )?;
        }
        Ok(())
    }

    /// 見出しの 1 ページ。
    pub fn encode(&self) -> Result<Vec<u8>, LiveCodeError> {
        self.check()?;
        let mut out = Vec::with_capacity(PAGE as usize);
        out.extend_from_slice(&MAGIC);
        let number = |out: &mut Vec<u8>, value: u64| out.extend_from_slice(&value.to_le_bytes());
        for value in [self.bytes(), self.entry] {
            number(&mut out, value);
        }
        out.extend_from_slice(&self.base_digest);
        for (start, length) in self.base {
            number(&mut out, start);
            number(&mut out, length);
        }
        for segment in &self.segments {
            for value in [
                segment.access as u64,
                segment.address,
                segment.offset,
                segment.file,
                segment.size,
            ] {
                number(&mut out, value);
            }
        }
        for value in [self.words as u64, self.shapes[0], self.shapes[1]] {
            number(&mut out, value);
        }
        let digest = crate::digest::Sha256Digest::of(&out);
        out.extend_from_slice(&digest.0);
        out.resize(PAGE as usize, 0);
        Ok(out)
    }

    pub fn decode(page: &[u8]) -> Result<Self, LiveCodeError> {
        let fixed = page.get(..FIXED).ok_or(LiveCodeError::Short)?;
        if fixed[..8] != MAGIC {
            return Err(LiveCodeError::Magic);
        }
        let (told, digest) = fixed.split_at(FIXED - 32);
        if crate::digest::Sha256Digest::of(told).0 != digest {
            return Err(LiveCodeError::Shape);
        }
        let number = |at: usize| {
            let mut value = [0; 8];
            value.copy_from_slice(&told[at..at + 8]);
            u64::from_le_bytes(value)
        };
        let mut base_digest = [0; 32];
        base_digest.copy_from_slice(&told[24..56]);
        let segment = |index: usize, access| {
            let at = 88 + index * 40;
            Segment {
                access,
                address: number(at + 8),
                offset: number(at + 16),
                file: number(at + 24),
                size: number(at + 32),
            }
        };
        let found = Self {
            entry: number(16),
            base: [(number(56), number(64)), (number(72), number(80))],
            base_digest,
            segments: [
                segment(0, Access::Code),
                segment(1, Access::Constants),
                segment(2, Access::Data),
            ],
            words: usize::try_from(number(208)).map_err(|_| LiveCodeError::Shape)?,
            shapes: [number(216), number(224)],
        };
        // The sizes first: the length is computed from them.
        found.check()?;
        let kinds = (0..3).all(|index| number(88 + index * 40) == index as u64);
        if !kinds || number(8) != found.bytes() {
            return Err(LiveCodeError::Shape);
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> LiveCode {
        LiveCode {
            entry: SLOTS.start + 0x40,
            base: [(0x20_0000, 0x1000), (0x40_0000, 0x2000)],
            base_digest: [7; 32],
            segments: [
                Segment {
                    access: Access::Code,
                    address: SLOTS.start,
                    offset: PAGE,
                    file: 0x1234,
                    size: 0x1234,
                },
                Segment {
                    access: Access::Constants,
                    address: SLOTS.start + BLOCK,
                    offset: 3 * PAGE,
                    file: 5,
                    size: 5,
                },
                Segment {
                    access: Access::Data,
                    address: SLOTS.start + 2 * BLOCK,
                    offset: 4 * PAGE,
                    file: 0,
                    size: 0x9000,
                },
            ],
            words: 3,
            shapes: [40, 50],
        }
    }

    #[test]
    fn the_head_page_comes_back_as_it_was() {
        let code = sample();
        let page = code.encode().unwrap();
        assert_eq!(page.len() as u64, PAGE);
        assert_eq!(LiveCode::decode(&page), Ok(code.clone()));
        assert_eq!(code.shapes_offset(), 4 * PAGE + 3 * 8);
        assert_eq!(code.bytes(), 4 * PAGE + 3 * 8 + 90);
        for at in [9, 17, 40, 100, 210, 220, 240] {
            let mut bent = page.clone();
            bent[at] ^= 1;
            assert!(LiveCode::decode(&bent).is_err(), "byte {at}");
        }
        assert_eq!(LiveCode::decode(&page[..100]), Err(LiveCodeError::Short));
        assert_eq!(LiveCode::decode(&[0; 4096]), Err(LiveCodeError::Magic));
    }

    #[test]
    fn code_may_only_go_where_nothing_of_the_running_version_lies() {
        let bends: [fn(&mut LiveCode); 11] = [
            |c| c.segments[0].address = 0x20_0000,
            |c| c.segments[0].address += PAGE,
            |c| c.segments[1].address = c.segments[0].address,
            |c| c.segments[2].address = SLOTS.end - BLOCK / 2,
            |c| c.segments[2].size = SLOTS.end,
            |c| c.segments[1].offset += PAGE,
            |c| c.entry = c.segments[1].address,
            |c| c.base[0] = (0, 8),
            |c| c.base[1] = (u64::MAX - 4, 8),
            |c| c.shapes[0] = 0,
            |c| c.shapes[1] = u64::MAX,
        ];
        for (index, bend) in bends.into_iter().enumerate() {
            let mut code = sample();
            bend(&mut code);
            assert_eq!(code.check(), Err(LiveCodeError::Shape), "bend {index}");
            assert!(code.encode().is_err());
        }
    }

    #[test]
    fn only_what_the_image_brought_and_no_one_writes_is_read() {
        let mut head = [0u8; 0x200];
        head[..6].copy_from_slice(b"\x7fELF\x02\x01");
        head[32..40].copy_from_slice(&64u64.to_le_bytes());
        head[54..56].copy_from_slice(&56u16.to_le_bytes());
        head[56..58].copy_from_slice(&4u16.to_le_bytes());
        // 定数、空き、コード、書ける物、読み込まない物。
        for (index, (kind, flags, address, size)) in [
            (1u32, 4u32, 0x20_0000u64, 0xa_a064u64),
            (1, 5, 0x2b_a064, 0x1_0000),
            (1, 6, 0x30_0000, 0x1000),
            (2, 4, 0x40_0000, 0x1000),
        ]
        .into_iter()
        .enumerate()
        {
            let row = 64 + 56 * index;
            head[row..row + 4].copy_from_slice(&kind.to_le_bytes());
            head[row + 4..row + 8].copy_from_slice(&flags.to_le_bytes());
            head[row + 16..row + 24].copy_from_slice(&address.to_le_bytes());
            head[row + 40..row + 48].copy_from_slice(&size.to_le_bytes());
        }
        for (start, length, reads) in [
            (0x20_0000, 0xa_a064, true),
            (0x2b_a064, 0x1_0000, true),
            (0x2b_0000, 64, false),
            (0x2a_a000, 0x65, false),
            (0x2a_a000, 0x1_1000, false),
            (0x30_0000, 8, false),
            (0x40_0000, 8, false),
            (u64::MAX, 2, false),
        ] {
            assert_eq!(lies_in_image(&head, start, length), reads, "{start:#x}");
        }
        for cut in [0, 5, 40, 57, 100] {
            assert!(!lies_in_image(&head[..cut], 0x2b_a064, 8), "{cut}");
        }
        head[1] = b'?';
        assert!(!lies_in_image(&head, 0x20_0000, 8));
    }
}
