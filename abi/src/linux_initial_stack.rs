//! Linux auxiliary vector fields and bounded reads from an ELF entry stack.
//! Each read uses the caller's existing access authority.
use core::ops::ControlFlow;

pub const AT_UID: u64 = 11;
pub const AT_EUID: u64 = 12;
pub const AT_GID: u64 = 13;
pub const AT_EGID: u64 = 14;
pub const AT_SECURE: u64 = 23;
pub const AT_EXECFN: u64 = 31;
pub const EXECFN_MAX: usize = 4096;

const ARG_MAX: u64 = 256;
const ENV_MAX: usize = 512;
const AUX_MAX: usize = 64;

fn read_word(read: &mut impl FnMut(u64, &mut [u8]) -> Result<(), ()>, va: u64) -> Option<u64> {
    let mut bytes = [0; 8];
    read(va, &mut bytes).ok()?;
    Some(u64::from_le_bytes(bytes))
}

fn visit<A>(
    stack: u64,
    check_argv_end: bool,
    read: &mut impl FnMut(u64, &mut [u8]) -> Result<(), ()>,
    mut visit: impl FnMut(u64, u64) -> ControlFlow<A>,
) -> Option<A> {
    let argc = read_word(read, stack)?;
    if argc > ARG_MAX {
        return None;
    }
    let terminator = stack.checked_add((argc + 1) * 8)?;
    if check_argv_end && read_word(read, terminator)? != 0 {
        return None;
    }
    let mut pos = terminator.checked_add(8)?;
    for _ in 0..=ENV_MAX {
        let ptr = read_word(read, pos)?;
        pos = pos.checked_add(8)?;
        if ptr != 0 {
            continue;
        }
        for _ in 0..AUX_MAX {
            let tag = read_word(read, pos)?;
            let value = read_word(read, pos.checked_add(8)?)?;
            pos = pos.checked_add(16)?;
            if let ControlFlow::Break(answer) = visit(tag, value) {
                return Some(answer);
            }
        }
        return None;
    }
    None
}

/// An initial user launches only with the independently admitted IDs and
/// no secure-loader credential change. Every required tag must occur once.
pub fn initial_user_stack_matches(
    stack: u64,
    uid: u32,
    gid: u32,
    read: &mut impl FnMut(u64, &mut [u8]) -> Result<(), ()>,
) -> bool {
    let mut seen = 0u8;
    visit(stack, true, read, |tag, value| {
        let (bit, expected) = match tag {
            0 => return ControlFlow::Break(seen == 31 && value == 0),
            AT_UID => (1, uid),
            AT_EUID => (2, uid),
            AT_GID => (4, gid),
            AT_EGID => (8, gid),
            AT_SECURE => (16, 0),
            _ => return ControlFlow::Continue(()),
        };
        if seen & bit != 0 || value != u64::from(expected) {
            return ControlFlow::Break(false);
        }
        seen |= bit;
        ControlFlow::Continue(())
    }) == Some(true)
}

/// The pathname address from the last AT_EXECFN in a terminated auxiliary
/// vector. The caller still has to read and validate its pathname.
pub fn execfn(stack: u64, read: &mut impl FnMut(u64, &mut [u8]) -> Result<(), ()>) -> Option<u64> {
    let mut file = None;
    visit(stack, false, read, |tag, value| {
        if tag == 0 {
            return ControlFlow::Break(file);
        }
        if tag == AT_EXECFN {
            file = Some(value);
        }
        ControlFlow::Continue(())
    })
    .flatten()
}
