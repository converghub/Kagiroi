//! Newer code for the Kernel that runs (`SYS_EXO_KERNEL_CODE_V1`).
//!
//! The new code is linked to go on with the running Kernel's statics: they
//! keep their addresses, and only code, constants and added statics are new.
//! It lies in a slot of memory the Kernel set aside when it started. Nothing
//! stops for the change: each core enters the new code with its next
//! exception. The code before it stays where it is.
//!
//! The Kernel takes code only with a signature by the key its start was given
//! (`live_key` of the boot values). Without one it takes none. Whether
//! and when to change, and what to do when it went wrong, is not its concern.
//!
//! A file is a [`Head`] in one page, then the segments, each from a page on.

pub const PAGE: usize = 4096;
/// The grain of access rights.
pub const BLOCK: u64 = 2 << 20;
pub const SLOT_BYTES: u64 = 16 << 20;
pub const SLOTS: usize = 6;
pub const REGION_BYTES: u64 = SLOT_BYTES * SLOTS as u64;
/// Of a file in one call.
pub const PART_MAX: usize = 64 * 1024;

pub const MAGIC: [u8; 8] = *b"KGRKRN1\0";
/// What the signature covers of the head's page, behind [`CONTEXT`].
pub const SIGNED: usize = PAGE - 64;
pub const CONTEXT: &[u8; 24] = b"kagiroi kernel code v1\0\0";

/// x1 = output address, x2 = [`STATUS_BYTES`].
pub const OP_STATUS: u64 = 0;
/// x1 = the head's page, x2 = [`PAGE`]. Forgets a file begun before.
pub const OP_BEGIN: u64 = 1;
/// x1 = the next bytes of the file, x2 = how many, at most [`PART_MAX`].
pub const OP_PART: u64 = 2;
/// x1 = the head's `vectors` when that code runs already or its whole file is
/// there; 0 for the code the Kernel was started with. x2 = 0 or
/// [`RUN_RESTARTS`].
pub const OP_RUN: u64 = 3;
/// Until the next [`OP_RUN`], a Kernel that stops for good starts the machine
/// again, where it otherwise leaves it as it is. No process runs any more
/// that could.
pub const RUN_RESTARTS: u64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub address: u64,
    /// Bytes in the file; the rest up to `size` is zero.
    pub file: u64,
    pub size: u64,
}

impl Segment {
    pub const fn blocks_end(&self) -> u64 {
        (self.address + self.size).next_multiple_of(BLOCK)
    }

    const fn pages(&self) -> u64 {
        self.file.next_multiple_of(PAGE as u64)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    /// The exception vectors: the first bytes of the code.
    pub vectors: u64,
    /// Answers with the address of a static, called before any core changes.
    pub probe: u64,
    /// Code of the started Kernel, and its SHA-256: what this goes on from.
    pub started: [(u64, u64); 2],
    pub started_digest: [u8; 32],
    /// Code, constants, data.
    pub segments: [Segment; 3],
    /// SHA-256 of the file behind the head's page.
    pub contents: [u8; 32],
}

impl Head {
    pub const fn file_bytes(&self) -> u64 {
        let [code, constants, data] = &self.segments;
        PAGE as u64 + code.pages() + constants.pages() + data.pages()
    }

    /// The slot of `region` it is made for, if its shape is right.
    pub fn slot(&self, region: u64) -> Option<usize> {
        let start = self.segments[0].address;
        let away = start.checked_sub(region)?;
        let slot = usize::try_from(away / SLOT_BYTES).ok()?;
        if !region.is_multiple_of(BLOCK) || away % SLOT_BYTES != 0 || slot >= SLOTS {
            return None;
        }
        let mut next = start;
        for segment in &self.segments {
            let good = segment.address == next
                && segment.file <= segment.size
                && segment.size != 0
                && segment.size <= SLOT_BYTES;
            if !good {
                return None;
            }
            next = segment.blocks_end();
        }
        let code = &self.segments[0];
        let inside =
            |address: u64| address % 4 == 0 && (start..start + code.file).contains(&address);
        (next <= start + SLOT_BYTES
            && self.vectors == start
            && inside(self.probe)
            && self.started.iter().all(|&(_, length)| length != 0))
        .then_some(slot)
    }

    pub fn encode(&self, page: &mut [u8; PAGE]) {
        page.fill(0);
        page[..8].copy_from_slice(&MAGIC);
        let mut at = 8;
        let mut put = |bytes: &[u8]| {
            page[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        for value in [self.file_bytes(), self.vectors, self.probe] {
            put(&value.to_le_bytes());
        }
        for (start, length) in self.started {
            put(&start.to_le_bytes());
            put(&length.to_le_bytes());
        }
        put(&self.started_digest);
        for segment in &self.segments {
            for value in [segment.address, segment.file, segment.size] {
                put(&value.to_le_bytes());
            }
        }
        put(&self.contents);
    }

    pub fn decode(page: &[u8; PAGE]) -> Option<Self> {
        if page[..8] != MAGIC {
            return None;
        }
        let number = |at: usize| {
            let mut bytes = [0; 8];
            bytes.copy_from_slice(&page[at..at + 8]);
            u64::from_le_bytes(bytes)
        };
        let digest = |at: usize| {
            let mut bytes = [0; 32];
            bytes.copy_from_slice(&page[at..at + 32]);
            bytes
        };
        let segment = |at: usize| Segment {
            address: number(at),
            file: number(at + 8),
            size: number(at + 16),
        };
        let head = Self {
            vectors: number(16),
            probe: number(24),
            started: [(number(32), number(40)), (number(48), number(56))],
            started_digest: digest(64),
            segments: [segment(96), segment(120), segment(144)],
            contents: digest(168),
        };
        // Sizes first: the length and the ends are computed from them.
        let small = |segment: &Segment| {
            segment.file <= segment.size
                && segment.size <= SLOT_BYTES
                && segment.address <= u64::MAX - 2 * SLOT_BYTES
        };
        (head.segments.iter().all(small)
            && page[200..SIGNED].iter().all(|&byte| byte == 0)
            && number(8) == head.file_bytes())
        .then_some(head)
    }

    /// Where byte `at` of the file behind the head goes, and how many follow
    /// it there; no address for bytes that only fill a page.
    pub fn place(&self, at: u64) -> Option<(Option<u64>, u64)> {
        let mut start = 0;
        for segment in &self.segments {
            let inside = at.checked_sub(start)?;
            if inside < segment.file {
                return Some((Some(segment.address + inside), segment.file - inside));
            }
            if inside < segment.pages() {
                return Some((None, segment.pages() - inside));
            }
            start += segment.pages();
        }
        None
    }
}

pub const STATUS_BYTES: usize = core::mem::size_of::<Status>();

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Status {
    /// Where the slots begin.
    pub region: u64,
    /// One bit for each slot that holds code.
    pub used: u64,
    /// The vectors every core enters by from now on; 0 is the started code.
    pub runs: u64,
    /// Cores that are online, and those that enter by `runs` already.
    pub cores: u32,
    pub changed: u32,
}

impl Status {
    pub fn bytes(&self) -> [u8; STATUS_BYTES] {
        let mut out = [0; STATUS_BYTES];
        for (at, value) in [self.region, self.used, self.runs].into_iter().enumerate() {
            out[at * 8..at * 8 + 8].copy_from_slice(&value.to_le_bytes());
        }
        out[24..28].copy_from_slice(&self.cores.to_le_bytes());
        out[28..32].copy_from_slice(&self.changed.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGION: u64 = 0x5f00_0000;

    fn head(slot: u64) -> Head {
        let start = REGION + slot * SLOT_BYTES;
        Head {
            vectors: start,
            probe: start + 0x4000,
            started: [(0x4008_0000, 0x3d_0000), (0x4045_4800, 3388)],
            started_digest: [7; 32],
            segments: [
                Segment {
                    address: start,
                    file: 0x40_1000,
                    size: 0x40_1000,
                },
                Segment {
                    address: start + 0x60_0000,
                    file: 5000,
                    size: 5000,
                },
                Segment {
                    address: start + 0x80_0000,
                    file: 8,
                    size: 0x3000,
                },
            ],
            contents: [9; 32],
        }
    }

    #[test]
    fn a_head_comes_back_as_it_was_written() {
        let head = head(2);
        let mut page = [0xff; PAGE];
        head.encode(&mut page);
        assert_eq!(Head::decode(&page), Some(head));
        assert_eq!(head.slot(REGION), Some(2));
        assert_eq!(head.file_bytes(), 0x1000 + 0x40_1000 + 0x2000 + 0x1000);
        // What is signed says everything the Kernel goes by.
        page[SIGNED] = 1;
        assert_eq!(Head::decode(&page), Some(head));
        page[SIGNED - 1] = 1;
        assert_eq!(Head::decode(&page), None);
    }

    #[test]
    fn code_outside_its_slot_has_none() {
        let good = head(0);
        assert_eq!(good.slot(REGION), Some(0));
        assert_eq!(good.slot(REGION + BLOCK), None);
        assert_eq!(head(SLOTS as u64).slot(REGION), None);
        assert_eq!(head(1).slot(REGION + 2 * SLOT_BYTES), None);
        let wrong = |change: fn(&mut Head)| {
            let mut head = good;
            change(&mut head);
            assert_eq!(head.slot(REGION), None, "{head:?}");
        };
        wrong(|head| head.vectors += 0x800);
        wrong(|head| head.probe = head.segments[1].address);
        wrong(|head| head.probe += 2);
        wrong(|head| head.segments[1].address += BLOCK);
        wrong(|head| head.segments[1].address -= BLOCK);
        wrong(|head| head.segments[2].size = SLOT_BYTES);
        wrong(|head| head.segments[2].file = 0x4000);
        wrong(|head| head.segments[1].size = 0);
        wrong(|head| head.started[1].1 = 0);
    }

    #[test]
    fn sizes_that_do_not_add_up_are_no_head() {
        for (at, value) in [(8, 1u64), (96, u64::MAX), (104, u64::MAX), (112, u64::MAX)] {
            let mut page = [0; PAGE];
            head(0).encode(&mut page);
            page[at..at + 8].copy_from_slice(&value.to_le_bytes());
            assert_eq!(Head::decode(&page), None, "{at}");
        }
    }

    #[test]
    fn every_byte_of_a_file_has_one_place() {
        let head = head(1);
        let start = head.vectors;
        assert_eq!(head.place(0), Some((Some(start), 0x40_1000)));
        assert_eq!(head.place(0x40_0fff), Some((Some(start + 0x40_0fff), 1)));
        assert_eq!(head.place(0x40_1000), Some((Some(start + 0x60_0000), 5000)));
        assert_eq!(head.place(0x40_1000 + 5000), Some((None, 0x2000 - 5000)));
        assert_eq!(head.place(0x40_3000), Some((Some(start + 0x80_0000), 8)));
        assert_eq!(head.place(0x40_3008), Some((None, 0x1000 - 8)));
        assert_eq!(head.place(0x40_4000), None);
    }
}
