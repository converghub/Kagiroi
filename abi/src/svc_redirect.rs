//! Experimental SVC redirect V1: a personality call returns to a handler in
//! the same execution instead of entering the Kernel's implementation.
//!
//! The Kernel saves the interrupted user registers in a frame on the
//! execution's stack (or its registered work area) and enters `handler` with `x0` = frame address and
//! `x1` = call number. The handler writes the result into `frame.x[0]` and
//! resumes through `SVC_REDIRECT_OP_RETURN_V1`. Only NZCV is taken from a
//! returned frame's PSTATE; the other bits come from the current EL0 entry.
//!
//! A call whose `svc` instruction lies in `[passthrough_lo, passthrough_hi)`
//! is never redirected, so the handler can still reach the Kernel's
//! implementation while operations move one at a time. Native numbers
//! (500 and above) are never redirected. The registration conveys no
//! authority: it only changes where the caller's own calls return.

/// x0 operation for `SYS_EXO_SVC_REDIRECT_V1`. x1 = config address, x2 = length.
pub const SVC_REDIRECT_OP_REGISTER_V1: u64 = 1;
/// x1 = frame address written by the Kernel at redirect.
pub const SVC_REDIRECT_OP_RETURN_V1: u64 = 2;
/// Remove the caller's registration.
pub const SVC_REDIRECT_OP_CLEAR_V1: u64 = 3;
/// Set this execution's handler stack. x1 = base, x2 = length in bytes,
/// x3..x5 zero. A zero pair removes it. The caller supplies the mapping.
/// Registration, replacement and clone always start without a work area.
pub const SVC_REDIRECT_OP_STACK_V1: u64 = 4;

pub const SVC_REDIRECT_CONFIG_VERSION_V1: u32 = 1;
/// Personality numbers a registration can select.
pub const SVC_REDIRECT_NUMBERS_V1: usize = 512;
/// Bytes left untouched below the interrupted stack pointer.
pub const SVC_REDIRECT_STACK_GUARD_V1: u64 = 256;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SvcRedirectConfigV1 {
    pub version: u32,
    pub flags: u32,
    pub handler: u64,
    pub passthrough_lo: u64,
    pub passthrough_hi: u64,
    /// Bit `n` selects personality call `n`.
    pub mask: [u64; SVC_REDIRECT_NUMBERS_V1 / 64],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SvcRedirectFrameV1 {
    pub x: [u64; 31],
    pub sp: u64,
    /// Address of the instruction after the redirected `svc`.
    pub pc: u64,
    pub pstate: u64,
    pub nr: u64,
    pub reserved: [u64; 3],
}

pub const SVC_REDIRECT_FRAME_BYTES_V1: usize = core::mem::size_of::<SvcRedirectFrameV1>();

impl SvcRedirectConfigV1 {
    /// A registration is well formed when it names a handler, a passthrough
    /// range that is either empty or ordered, and no unknown flags.
    pub const fn is_valid(&self) -> bool {
        self.version == SVC_REDIRECT_CONFIG_VERSION_V1
            && self.flags == 0
            && self.handler != 0
            && self.passthrough_lo <= self.passthrough_hi
    }

    /// Whether the `svc` at `svc_address` for personality call `nr` returns to the handler.
    pub const fn selects(&self, nr: usize, svc_address: u64) -> bool {
        nr < SVC_REDIRECT_NUMBERS_V1
            && self.mask[nr / 64] & (1 << (nr % 64)) != 0
            && !(svc_address >= self.passthrough_lo && svc_address < self.passthrough_hi)
    }
}

/// Optional space for a redirect. Registration grants no mapping or access.
/// Each actual frame still needs a successful copy to this caller's memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SvcRedirectStackV1 {
    base: u64,
    top: u64,
}

impl SvcRedirectStackV1 {
    pub const NONE: Self = Self { base: 0, top: 0 };

    pub const fn new(base: u64, len: u64) -> Option<Self> {
        if base == 0 && len == 0 {
            return Some(Self::NONE);
        }
        let Some(top) = base.checked_add(len) else {
            return None;
        };
        if base == 0
            || (base | len) & 15 != 0
            || top >> 56 != 0
            || len < SVC_REDIRECT_STACK_GUARD_V1 + SVC_REDIRECT_FRAME_BYTES_V1 as u64
        {
            return None;
        }
        Some(Self { base, top })
    }

    /// A nested call must grow below the interrupted frame. Never reset
    /// an active stack, even if the call would exhaust it.
    pub const fn select(self, sp: u64) -> Option<u64> {
        if self.top == 0 {
            return Some(sp);
        }
        if sp < self.base || sp > self.top {
            return Some(self.top);
        }
        match svc_redirect_frame_address_v1(sp) {
            Some(at) if at >= self.base => Some(sp),
            _ => None,
        }
    }
}

/// The frame address for an interrupted stack pointer, or `None` when the
/// stack cannot hold the guard and the frame.
pub const fn svc_redirect_frame_address_v1(sp: u64) -> Option<u64> {
    let Some(below) =
        sp.checked_sub(SVC_REDIRECT_STACK_GUARD_V1 + SVC_REDIRECT_FRAME_BYTES_V1 as u64)
    else {
        return None;
    };
    Some(below & !0xf)
}

/// PSTATE to resume with: NZCV from the frame, every other bit from the entry.
/// A frame or entry that is not EL0t is refused.
pub const fn svc_redirect_resume_pstate_v1(frame: u64, entry: u64) -> Option<u64> {
    const MODE: u64 = 0x1f;
    const NZCV: u64 = 0xf000_0000;
    if frame & MODE != 0 || entry & MODE != 0 {
        return None;
    }
    Some((entry & !NZCV) | (frame & NZCV))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(numbers: &[usize]) -> SvcRedirectConfigV1 {
        let mut c = SvcRedirectConfigV1 {
            version: SVC_REDIRECT_CONFIG_VERSION_V1,
            handler: 0x4000,
            passthrough_lo: 0x8000,
            passthrough_hi: 0x9000,
            ..Default::default()
        };
        for &n in numbers {
            c.mask[n / 64] |= 1 << (n % 64);
        }
        c
    }

    #[test]
    fn only_selected_personality_calls_outside_the_passthrough_range_redirect() {
        let c = config(&[172, 278]);
        assert!(c.is_valid());
        assert!(c.selects(172, 0x1000));
        assert!(c.selects(278, 0x1000));
        assert!(!c.selects(63, 0x1000));
        assert!(!c.selects(172, 0x8000));
        assert!(!c.selects(172, 0x8ffc));
        assert!(c.selects(172, 0x9000));
        assert!(!c.selects(583, 0x1000));
        assert!(!c.selects(usize::MAX, 0x1000));
    }

    #[test]
    fn malformed_registrations_are_refused() {
        let mut c = config(&[]);
        c.handler = 0;
        assert!(!c.is_valid());
        let mut c = config(&[]);
        c.flags = 1;
        assert!(!c.is_valid());
        let mut c = config(&[]);
        c.version = 2;
        assert!(!c.is_valid());
        let mut c = config(&[]);
        c.passthrough_lo = 2;
        c.passthrough_hi = 1;
        assert!(!c.is_valid());
    }

    #[test]
    fn the_frame_sits_below_the_guard_and_resume_keeps_entry_control_bits() {
        assert_eq!(SVC_REDIRECT_FRAME_BYTES_V1 % 16, 0);
        let sp = 0x7fff_0000u64;
        let at = svc_redirect_frame_address_v1(sp).unwrap();
        assert_eq!(at % 16, 0);
        assert!(at + SVC_REDIRECT_FRAME_BYTES_V1 as u64 + SVC_REDIRECT_STACK_GUARD_V1 <= sp);
        assert_eq!(svc_redirect_frame_address_v1(100), None);
        let entry = 0x0000_0340; // EL0t with D/A/I/F style bits set
        assert_eq!(
            svc_redirect_resume_pstate_v1(0xf000_0000, entry),
            Some(0xf000_0340)
        );
        assert_eq!(svc_redirect_resume_pstate_v1(0x5, entry), None);
        assert_eq!(svc_redirect_resume_pstate_v1(0, 0x5), None);
        assert_eq!(svc_redirect_resume_pstate_v1(0x3c0, entry), Some(0x340));
    }
}
