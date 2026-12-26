//! Linux classic BPF wire adapter and syscall form classification. None of
//! these types installs a filter or authorizes a native substitute.

use crate::call_filter::{self, Alu, Compare, Op};
use crate::proc_self as wire;

mod judgment;
pub use judgment::{TicketUseV1, ticketed_linux_call_v1};

pub const NR_PRCTL: u64 = 167;
pub const NR_SECCOMP: u64 = 277;
pub const PR_GET_SECCOMP: u64 = 21;
pub const PR_SET_SECCOMP: u64 = 22;
pub const PR_SET_NO_NEW_PRIVS: u64 = 38;
pub const PR_GET_NO_NEW_PRIVS: u64 = 39;
pub const MODE_STRICT: u64 = 1;
pub const MODE_FILTER: u64 = 2;
pub const SET_MODE_STRICT: u64 = 0;
pub const SET_MODE_FILTER: u64 = 1;
const GET_ACTION_AVAIL: u64 = 2;
const TSYNC: u64 = 1;

pub const KILL_PROCESS: u32 = 0x8000_0000;
pub const KILL_THREAD: u32 = 0;
pub const TRAP: u32 = 0x0003_0000;
pub const ERRNO: u32 = 0x0005_0000;
pub const ALLOW: u32 = 0x7fff_0000;
pub const MAX_INSNS: usize = 4096;
pub const DESCRIPTOR_BYTES: usize = 16;
pub const DATA_WORDS: usize = 16;
const INSN_BYTES: usize = call_filter::INSTRUCTION_BYTES;
pub const MAX_PROGRAM_BYTES: usize = MAX_INSNS * INSN_BYTES;

// The static proof fixes exactly the words that cannot vary between
// invocations of a numbered AArch64 call. PC and arguments are never fixed.
fn header(nr: u32) -> [u32; 2] {
    [nr, crate::signal_upcall::AUDIT_ARCH_AARCH64]
}

pub fn observation(nr: u32) -> [Option<u32>; DATA_WORDS] {
    let mut fixed = [None; DATA_WORDS];
    fixed[..2].copy_from_slice(&header(nr).map(Some));
    fixed
}

/// Register layout for the same predicate that normalize_chunk produces.
pub fn invocation(nr: u32, ip: u64, args: &[u64; 6]) -> [u32; DATA_WORDS] {
    let mut data = [0; DATA_WORDS];
    data[..2].copy_from_slice(&header(nr));
    for (pair, value) in data[2..]
        .chunks_exact_mut(2)
        .zip(core::iter::once(ip).chain(args.iter().copied()))
    {
        pair[0] = value as u32;
        pair[1] = (value >> 32) as u32;
    }
    data
}

/// The trap a native installation stands for. The runtime decodes the
/// Linux descriptor; the kernel authenticates the original invocation.
#[repr(u64)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterOriginV1 {
    Prctl = 0,
    Local = 1,
    Sync = 2,
}

impl FilterOriginV1 {
    pub fn from_word(value: u64) -> Option<Self> {
        match value {
            0 => Some(Self::Prctl),
            1 => Some(Self::Local),
            2 => Some(Self::Sync),
            _ => None,
        }
    }

    pub fn effect(self, descriptor: u64) -> TicketUseV1 {
        TicketUseV1::AppendFilter {
            origin: self,
            descriptor,
        }
    }

    pub fn synchronized(self) -> bool {
        self == Self::Sync
    }

    pub fn matches(self, nr: u64, args: &[u64; 6], descriptor: u64) -> bool {
        args[2] == descriptor
            && matches!(operation(nr, args[0], args[1]), Some(Operation::Install(origin)) if origin == self)
    }
}

/// The libOS sends only normalized instruction batches. Decode the same
/// register layout at admission, before any token lookup or user copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterUploadV2 {
    Begin {
        origin: FilterOriginV1,
        descriptor: u64,
        bytes: usize,
    },
    Write {
        token: u64,
        offset: usize,
        source: u64,
        len: usize,
    },
    Commit(u64),
    Abort(u64),
}

impl FilterUploadV2 {
    pub fn registers(self) -> [u64; 6] {
        use wire::*;
        let op = OP_CALL_FILTER_PROGRAM_V2;
        match self {
            Self::Begin {
                origin,
                descriptor,
                bytes,
            } => [
                op,
                FILTER_PROGRAM_BEGIN_V2,
                origin as u64,
                descriptor,
                bytes as u64,
                0,
            ],
            Self::Write {
                token,
                offset,
                source,
                len,
            } => [
                op,
                FILTER_PROGRAM_WRITE_V2,
                token,
                offset as u64,
                source,
                len as u64,
            ],
            Self::Commit(token) => [op, FILTER_PROGRAM_COMMIT_V2, token, 0, 0, 0],
            Self::Abort(token) => [op, FILTER_PROGRAM_ABORT_V2, token, 0, 0, 0],
        }
    }

    pub fn decode(args: [u64; 6]) -> Option<Self> {
        use wire::*;
        match args {
            [
                OP_CALL_FILTER_PROGRAM_V2,
                FILTER_PROGRAM_BEGIN_V2,
                word,
                descriptor,
                bytes,
                0,
            ] if descriptor != 0 && bytes % INSN_BYTES as u64 == 0 => Some(Self::Begin {
                origin: FilterOriginV1::from_word(word)?,
                descriptor,
                bytes: usize::try_from(bytes).ok()?,
            }),
            [
                OP_CALL_FILTER_PROGRAM_V2,
                FILTER_PROGRAM_WRITE_V2,
                token,
                offset,
                source,
                len,
            ] if (1..=FILTER_PROGRAM_CHUNK_V2 as u64).contains(&len)
                && len % INSN_BYTES as u64 == 0 =>
            {
                Some(Self::Write {
                    token,
                    offset: usize::try_from(offset).ok()?,
                    source,
                    len: len as usize,
                })
            }
            [
                OP_CALL_FILTER_PROGRAM_V2,
                FILTER_PROGRAM_COMMIT_V2,
                token,
                0,
                0,
                0,
            ] => Some(Self::Commit(token)),
            [
                OP_CALL_FILTER_PROGRAM_V2,
                FILTER_PROGRAM_ABORT_V2,
                token,
                0,
                0,
                0,
            ] => Some(Self::Abort(token)),
            _ => None,
        }
    }
}

pub fn locks_authority(nr: u64, args: &[u64; 6]) -> bool {
    nr == NR_PRCTL && args[0] as u32 == PR_SET_NO_NEW_PRIVS as u32 && args[1..5] == [1, 0, 0, 0]
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Install(FilterOriginV1),
    ActionAvailable,
}

/// The libOS selects the upload origin and the filter ticket verifies that
/// origin against the original registers with the same operation table.
pub fn operation(nr: u64, op: u64, flags: u64) -> Option<Operation> {
    match (nr, op, flags) {
        (NR_PRCTL, command, MODE_FILTER) if command as u32 == PR_SET_SECCOMP as u32 => {
            Some(Operation::Install(FilterOriginV1::Prctl))
        }
        (NR_SECCOMP, SET_MODE_FILTER, 0) => Some(Operation::Install(FilterOriginV1::Local)),
        (NR_SECCOMP, SET_MODE_FILTER, TSYNC) => Some(Operation::Install(FilterOriginV1::Sync)),
        (NR_SECCOMP, GET_ACTION_AVAIL, 0) => Some(Operation::ActionAvailable),
        _ => None,
    }
}

/// A conservative scope-narrowing trigger. This is not an admission decision:
/// invalid flags still narrow, but a null program probe installs nothing.
pub const fn may_install(nr: u64, a: u64, b: u64, ptr: u64) -> bool {
    (nr == NR_SECCOMP && (a == SET_MODE_STRICT || (a == SET_MODE_FILTER && ptr != 0)))
        || (nr == NR_PRCTL
            && a == PR_SET_SECCOMP
            && (b == MODE_STRICT || (b == MODE_FILTER && ptr != 0)))
}

pub fn filter_extent(descriptor: &[u8; DESCRIPTOR_BYTES]) -> Option<(usize, u64)> {
    let count = usize::from(u16::from_le_bytes([descriptor[0], descriptor[1]]));
    if !(1..=MAX_INSNS).contains(&count) {
        return None;
    }
    let ptr = u64::from_le_bytes(descriptor[8..].try_into().ok()?);
    Some((count * INSN_BYTES, ptr))
}

fn translate_action(value: u32) -> Option<call_filter::Outcome> {
    use call_filter::Effect;
    let effect = match value & 0xffff_0000 {
        KILL_PROCESS => Effect::StopGroup,
        KILL_THREAD => Effect::StopThread,
        TRAP => Effect::Upcall,
        ERRNO => Effect::ReturnError,
        ALLOW => Effect::Pass,
        _ => return None,
    };
    Some(call_filter::Outcome {
        effect,
        data: value as u16,
    })
}

pub fn available(value: u32) -> bool {
    value & 0xffff == 0 && translate_action(value).is_some()
}

// An installed instruction must not use more retained bytes than the
// eight-byte classic BPF encoding. Keep the original per-chain bound.
const _: () = assert!(core::mem::size_of::<Op<call_filter::Outcome>>() <= INSN_BYTES);

/// Convert one chunk of Linux classic BPF in place. Branch immediates remain
/// relative to their original positions; the verifier checks the assembled
/// program in full before publishing it.
pub fn normalize_chunk(bytes: &mut [u8]) -> Option<()> {
    let (chunks, tail) = bytes.as_chunks_mut::<INSN_BYTES>();
    if !tail.is_empty() || !(1..=MAX_INSNS).contains(&chunks.len()) {
        return None;
    }
    for chunk in chunks {
        *chunk =
            call_filter::encode_instruction(decode_linux(*chunk)?, call_filter::Outcome::to_word);
    }
    Some(())
}

fn decode_linux(
    [lo, hi, yes, no, a, b, c, d]: [u8; INSN_BYTES],
) -> Option<Op<call_filter::Outcome>> {
    let code = u16::from_le_bytes([lo, hi]);
    let k = u32::from_le_bytes([a, b, c, d]);
    Some(match code {
        0x20 if k % 4 == 0 => Op::Read(k / 4),
        0x00 => Op::Constant(k),
        0x04 => Op::Apply(Alu::Add, k),
        0x14 => Op::Apply(Alu::Subtract, k),
        0x44 => Op::Apply(Alu::Or, k),
        0x54 => Op::Apply(Alu::And, k),
        0xa4 => Op::Apply(Alu::Xor, k),
        0x05 => Op::Jump(k),
        0x15 => Op::Test(Compare::Equal, k, yes, no),
        0x25 => Op::Test(Compare::Greater, k, yes, no),
        0x35 => Op::Test(Compare::GreaterEqual, k, yes, no),
        0x45 => Op::Test(Compare::AnyBits, k, yes, no),
        0x06 => Op::Return(translate_action(k)?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proofs_do_not_assume_a_return_site_or_argument() {
        for nr in [0, 63, 221, u32::MAX] {
            let words = invocation(nr, u64::MAX, &[u64::MAX; 6]);
            let fixed = observation(nr);
            assert_eq!(fixed[..2], [Some(words[0]), Some(words[1])]);
            assert!(fixed[2..].iter().all(Option::is_none));
        }
    }

    #[test]
    fn filter_upload_preserves_the_origin_and_rejects_noncanonical_registers() {
        use FilterUploadV2::*;
        for (word, origin) in [
            (0, FilterOriginV1::Prctl),
            (1, FilterOriginV1::Local),
            (2, FilterOriginV1::Sync),
        ] {
            let begin = Begin {
                origin,
                descriptor: 16,
                bytes: 24,
            };
            assert_eq!(begin.registers(), [17, 0, word, 16, 24, 0]);
            assert_eq!(FilterUploadV2::decode(begin.registers()), Some(begin));
            assert_eq!(origin.synchronized(), word == 2);
            assert_eq!(
                origin.effect(16),
                TicketUseV1::AppendFilter {
                    origin,
                    descriptor: 16
                }
            );
        }
        let write = Write {
            token: 9,
            offset: 8,
            source: 4096,
            len: 512,
        };
        for (step, words) in [
            (write, [17, 1, 9, 8, 4096, 512]),
            (Commit(9), [17, 2, 9, 0, 0, 0]),
            (Abort(9), [17, 3, 9, 0, 0, 0]),
        ] {
            assert_eq!(step.registers(), words);
            assert_eq!(FilterUploadV2::decode(words), Some(step));
        }
        for bad in [
            [16, 0, 0, 8, 8, 0],
            [17, 0, 3, 8, 8, 0],
            [17, 0, 1, 0, 8, 0],
            [17, 0, 1, 8, 7, 0],
            [17, 0, 1, 8, 8, 1],
            [17, 1, 9, 0, 8, 0],
            [17, 1, 9, 0, 8, 7],
            [17, 1, 9, 0, 8, 520],
            [17, 2, 9, 1, 0, 0],
            [17, 3, 9, 0, 1, 0],
            [17, 4, 9, 0, 0, 0],
        ] {
            assert_eq!(FilterUploadV2::decode(bad), None);
        }
    }

    #[test]
    fn classic_returns_are_translated_into_native_effects() {
        use call_filter::{Effect, Outcome};
        for (linux, effect) in [
            (KILL_PROCESS, Effect::StopGroup),
            (KILL_THREAD, Effect::StopThread),
            (TRAP, Effect::Upcall),
            (ERRNO, Effect::ReturnError),
            (ALLOW, Effect::Pass),
        ] {
            let [a, b, c, d] = (linux | 0x1234).to_le_bytes();
            let mut raw = [0x06, 0, 0, 0, a, b, c, d];
            assert_eq!(normalize_chunk(&mut raw), Some(()));
            let Some(Op::Return(outcome)) =
                call_filter::decode_instruction(raw, Outcome::from_word)
            else {
                panic!("missing canonical effect");
            };
            assert_eq!(
                outcome,
                Outcome {
                    effect,
                    data: 0x1234
                }
            );
            assert!(Outcome::from_word(linux | 0x1234).is_none());
        }
    }

    #[test]
    fn availability_and_scope_switch_use_the_linux_call_shape() {
        assert!(available(ERRNO));
        assert!(!available(ERRNO | 9));
        assert!(!available(0xffff_0000));
        assert!(may_install(NR_PRCTL, PR_SET_SECCOMP, MODE_FILTER, 1));
        assert!(!may_install(NR_PRCTL, PR_SET_SECCOMP, MODE_FILTER, 0));
        assert!(may_install(NR_SECCOMP, SET_MODE_FILTER, 2, 1));
        assert!(operation(NR_SECCOMP, SET_MODE_FILTER, 2).is_none());
        assert_eq!(
            operation(NR_SECCOMP, GET_ACTION_AVAIL, 0),
            Some(Operation::ActionAvailable)
        );
        assert!(operation(NR_SECCOMP, GET_ACTION_AVAIL, TSYNC).is_none());
    }

    #[test]
    fn upload_and_judgment_agree_on_the_call_kind_and_full_flags() {
        for (nr, first, flags, origin) in [
            (
                NR_PRCTL,
                PR_SET_SECCOMP | (1 << 32),
                MODE_FILTER,
                FilterOriginV1::Prctl,
            ),
            (NR_SECCOMP, SET_MODE_FILTER, 0, FilterOriginV1::Local),
            (NR_SECCOMP, SET_MODE_FILTER, TSYNC, FilterOriginV1::Sync),
        ] {
            assert_eq!(
                operation(nr, first, flags),
                Some(Operation::Install(origin))
            );
            assert!(origin.matches(nr, &[first, flags, 16, 0, 0, 0], 16));
            assert!(!origin.matches(nr, &[first, flags, 16, 0, 0, 0], 32));
            assert!(operation(nr, first, flags | (1 << 32)).is_none());
            assert!(operation(nr | (1 << 32), first, flags).is_none());
        }
        assert!(operation(NR_SECCOMP, SET_MODE_FILTER | (1 << 32), 0).is_none());
    }
}
