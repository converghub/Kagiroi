//! One row for a Linux call this libOS answered with a rare failure.
//!
//! A program that reports "Bad address" or "Device or resource busy" shows
//! only the end of it. For the workspace's requests and for exec the libOS
//! decides the refusal itself, so it writes where that was and what the call
//! returned as one row under one request number, to the file the program's
//! environment names (`image/refusal.rs`). Without that entry nothing is
//! written. The host reader (`xtask observe --failures`) compiles this file.
//!
//! A row carries numbers only: no name, argument, descriptor number, address
//! or byte of the program. It ends with its own check word, so a cut file, a
//! damaged row and a later version are told apart.

/// The environment entry that names the file.
pub const ENVIRONMENT: &[u8] = b"KAGIROI_REFUSALS=";
pub const ROW_BYTES: usize = 64;
pub const VERSION: u16 = 1;
const MARK: u32 = u32::from_le_bytes(*b"KLRF");
/// The last request one program image writes: a program that fails in a loop
/// does not fill the disk, and the reader sees that the rest is missing.
pub const LAST_REQUEST: u32 = 256;

/// Whether the answer `ret` of a call is written down: EIO, E2BIG, ENOEXEC,
/// ENOMEM, EFAULT, EBUSY and ENOSPC. A program meets the others in ordinary
/// work (a name that is not there, a descriptor that would block).
#[inline(always)]
pub const fn recorded(ret: i64) -> bool {
    const ERRNOS: u64 = 1 << 5 | 1 << 7 | 1 << 8 | 1 << 12 | 1 << 14 | 1 << 16 | 1 << 28;
    let errno = ret.wrapping_neg() as u64;
    errno < 64 && ERRNOS >> errno & 1 != 0
}

/// Where the libOS decided a refusal.
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    /// The Kernel did not admit the request on the connection.
    WorkspaceAdmission = 1,
    /// No answer in time: no slot was free (no peer), or the request was
    /// handed over and nothing came back.
    WorkspaceTimeout,
    /// The answer is not this request's or has no valid form.
    WorkspaceMismatch,
    /// The server answered with this errno.
    WorkspaceAnswer,
    /// The caller's buffer: over the connection's own pages, or not writable
    /// when the answer came.
    WorkspaceBuffer,
    /// The descriptor could not be bound to the connection.
    WorkspaceBinding,
    /// The name, arguments or environment the caller gave.
    ExecInput,
    /// Opening the executable, a script's interpreter or the dynamic linker,
    /// and the check that it may be run.
    ExecOpen,
    /// Reading its first line or its ELF headers.
    ExecRead,
    /// Placing and filling the new image.
    ExecLoad,
    /// The Kernel refused an operation on the new image.
    ExecImage,
}

impl Site {
    pub fn from_code(code: u16) -> Option<Self> {
        [
            Self::WorkspaceAdmission,
            Self::WorkspaceTimeout,
            Self::WorkspaceMismatch,
            Self::WorkspaceAnswer,
            Self::WorkspaceBuffer,
            Self::WorkspaceBinding,
            Self::ExecInput,
            Self::ExecOpen,
            Self::ExecRead,
            Self::ExecLoad,
            Self::ExecImage,
        ]
        .into_iter()
        .find(|site| *site as u16 == code)
    }
}

/// One refusal as the place that decided it states it. All zero: none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Refusal {
    /// `Site`, 0 without a refusal.
    pub site: u16,
    pub errno: u16,
    /// The workspace operation or the image operation being asked for, 0
    /// when the refusal came before one.
    pub operation: u32,
    /// The connection's request (`peer`), 0 when none was handed over.
    pub peer: u64,
}

pub const PEER_SLOT_SHIFT: u32 = 56;

/// The connection's request `seq` on `slot`.
pub const fn peer(slot: usize, seq: u64) -> u64 {
    (slot as u64 + 1) << PEER_SLOT_SHIFT | seq & ((1 << PEER_SLOT_SHIFT) - 1)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Row {
    /// Tells apart the program images of one process number: the counter's
    /// value when this image kept its first row.
    pub image: u64,
    /// The process and the thread as they see themselves. Outside a PID
    /// namespace the numbers carry their generation.
    pub process: u32,
    pub thread: u32,
    /// Counts the failed calls of this image, from 1.
    pub request: u32,
    /// The Linux call and the errno it returned to the program.
    pub call: u32,
    pub errno: u16,
    /// The first refusal with the errno of the latest one.
    pub refusal: Refusal,
    /// How many refusals the call met. A lookup that asks one layer after
    /// another passes some of them.
    pub refusals: u32,
    /// Failed calls of this process that could not be written, so far.
    pub lost: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowError {
    Damaged,
    Version(u16),
}

const fn pair(low: u32, high: u32) -> u64 {
    low as u64 | (high as u64) << 32
}

/// Every step can be undone, so a change of one word changes the result.
fn check(words: &[u64]) -> u64 {
    words.iter().fold(0xcbf2_9ce4_8422_2325, |hash, word| {
        (hash ^ word)
            .wrapping_mul(0x0000_0100_0000_01b3)
            .rotate_left(29)
    })
}

impl Row {
    pub fn encode(&self) -> [u8; ROW_BYTES] {
        let Refusal {
            site,
            errno,
            operation,
            peer,
        } = self.refusal;
        let mut words = [
            pair(MARK, pair16(VERSION, site)),
            self.image,
            pair(self.process, self.thread),
            pair(self.request, self.call),
            pair(pair16(self.errno, errno), operation),
            peer,
            pair(self.refusals, self.lost),
            0,
        ];
        words[7] = check(&words[..7]);
        let mut out = [0; ROW_BYTES];
        for (bytes, word) in out.chunks_exact_mut(8).zip(words) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    pub fn decode(bytes: &[u8; ROW_BYTES]) -> Result<Self, RowError> {
        let half = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        let word = |at: usize| pair16(half(at), half(at + 2));
        let long = |at: usize| pair(word(at), word(at + 4));
        let words: [u64; 8] = core::array::from_fn(|i| long(i * 8));
        if word(0) != MARK || words[7] != check(&words[..7]) {
            return Err(RowError::Damaged);
        }
        if half(4) != VERSION {
            return Err(RowError::Version(half(4)));
        }
        Ok(Self {
            image: words[1],
            process: word(16),
            thread: word(20),
            request: word(24),
            call: word(28),
            errno: half(32),
            refusal: Refusal {
                site: half(6),
                errno: half(34),
                operation: word(36),
                peer: words[5],
            },
            refusals: word(48),
            lost: word(52),
        })
    }
}

const fn pair16(low: u16, high: u16) -> u32 {
    low as u32 | (high as u32) << 16
}
