//! The Linux AArch64 signal frame the libOS writes for a delivery the Kernel
//! started (signal migration stage B2-1, `abi::signal_upcall`).
//!
//! `struct rt_sigframe`: siginfo (128 bytes), then the ucontext (flags,
//! link, `uc_stack`, `uc_sigmask` padded to 128 bytes, the sigcontext with
//! the fault address, x0-x30, sp, pc and pstate, then its reserved area with
//! the FPSIMD context and the terminating empty record). A frame record
//! (x29, x30 of the interrupted code) follows the frame. The libOS's
//! `rt_sigreturn` reads this layout back (`decode`).
use abi::signal_upcall::{
    self as wire, InvalidSignalInfoV1, LINUX_FRAME_BYTES_V1, LINUX_FRAME_UCONTEXT_V1, RecordV1,
    SyncCauseV1,
};

pub const BYTES: usize = LINUX_FRAME_BYTES_V1 as usize;
/// The frame and the frame record after it.
pub const TOTAL: usize = BYTES + 16;
pub const UCONTEXT: usize = LINUX_FRAME_UCONTEXT_V1 as usize;
const STACK: usize = UCONTEXT + 16;
const MASK: usize = UCONTEXT + 40;
const MCONTEXT: usize = UCONTEXT + 176;
const EXT: usize = MCONTEXT + 288;
pub const FPSIMD_MAGIC: u32 = 0x4650_8001;
pub const FPSIMD_BYTES: usize = 528;
const ESR_MAGIC: u32 = 0x4553_5201;
const ESR_BYTES: usize = 16;
/// The vector registers as the entry keeps them: q0..q31 (16 bytes each),
/// then FPSR and FPCR as 8-byte words.
pub const SIMD_BYTES: usize = 528;

fn put32(buf: &mut [u8], at: usize, n: u32) {
    buf[at..at + 4].copy_from_slice(&n.to_le_bytes());
}

fn put64(buf: &mut [u8], at: usize, n: u64) {
    buf[at..at + 8].copy_from_slice(&n.to_le_bytes());
}

fn get32(buf: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(buf[at..at + 4].try_into().unwrap())
}

fn get64(buf: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(buf[at..at + 8].try_into().unwrap())
}

/// Write the frame for `record` into `out` (`TOTAL` bytes at the frame's
/// address): `simd` holds the interrupted vector registers, `uc_flags` the
/// frame's `uc_stack.ss_flags` (`abi::signal_upcall::FramePlanV1`).
pub fn encode(
    out: &mut [u8],
    record: &RecordV1,
    simd: &[u8; SIMD_BYTES],
    uc_flags: u32,
) -> Result<(), InvalidSignalInfoV1> {
    let cause = record.synchronous()?;
    let out = &mut out[..TOTAL];
    out.fill(0);
    put32(out, 0, record.signo);
    match cause {
        None if record.code == crate::signal_wait::SI_TIMER => {
            let info = abi::signal_upcall::TakenV1 {
                signo: record.signo,
                code: record.code,
                pid: record.pid,
                uid: record.uid,
                status: record.status,
                reserved: record.info_extra,
            };
            out[..crate::signal_wait::SIGINFO_BYTES]
                .copy_from_slice(&crate::signal_wait::siginfo(&info));
        }
        None => {
            let (code, status) =
                crate::signal_wait::fields(record.signo, record.code, record.status);
            put32(out, 8, code);
            put32(out, 16, record.pid);
            put32(out, 20, record.uid);
            put32(out, 24, status);
        }
        Some(SyncCauseV1::Instruction { address, esr, .. }) => {
            // ILL_ILLOPC and TRAP_BRKPT both carry si_code 1 on AArch64.
            put32(out, 8, 1);
            put64(out, 16, address);
            put64(out, MCONTEXT, address);
            if esr != 0 {
                let at = EXT + FPSIMD_BYTES;
                put32(out, at, ESR_MAGIC);
                put32(out, at + 4, ESR_BYTES as u32);
                put64(out, at + 8, esr);
            }
        }
        Some(SyncCauseV1::Seccomp { nr, data }) => {
            put32(out, 4, u32::from(data));
            put32(out, 8, wire::SYS_SECCOMP as u32);
            put64(out, 16, record.pc);
            put32(out, 24, nr);
            put32(out, 28, wire::AUDIT_ARCH_AARCH64);
        }
    }
    put64(out, STACK, record.ss_sp);
    put32(out, STACK + 8, uc_flags);
    put64(out, STACK + 16, record.ss_size);
    put64(out, MASK, record.mask);
    for (i, value) in record.x.iter().enumerate() {
        put64(out, MCONTEXT + 8 + i * 8, *value);
    }
    put64(out, MCONTEXT + 256, record.sp);
    put64(out, MCONTEXT + 264, record.pc);
    put64(out, MCONTEXT + 272, record.pstate);
    put32(out, EXT, FPSIMD_MAGIC);
    put32(out, EXT + 4, FPSIMD_BYTES as u32);
    let word = |at: usize| u64::from_le_bytes(simd[at..at + 8].try_into().unwrap());
    put32(out, EXT + 8, word(512) as u32);
    put32(out, EXT + 12, word(520) as u32);
    out[EXT + 16..EXT + 16 + 512].copy_from_slice(&simd[..512]);
    // The empty record after the last context ends the list (zeros).
    put64(out, BYTES, record.x[29]);
    put64(out, BYTES + 8, record.x[30]);
    Ok(())
}

/// What a frame restores (`rt_sigreturn`): the general registers, the
/// stack pointer, pc and PSTATE, the mask, `uc_stack` (`ss_sp`, `ss_flags`,
/// `ss_size`) and the vector registers as the entry keeps them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Restored {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub pstate: u64,
    pub mask: u64,
    pub stack: [u64; 3],
    pub simd: [u8; SIMD_BYTES],
}

/// Read a frame back (`BYTES` at `rt_sigreturn`'s stack pointer), as
/// Linux's `restore_sigframe` does: an aligned stack pointer and pc, an
/// EL0t PSTATE, exactly one FPSIMD context, at most one ESR context and the
/// terminating empty record. `None`: a bad frame (SIGSEGV).
pub fn decode(frame: &[u8]) -> Option<Restored> {
    let frame = frame.get(..BYTES)?;
    let sp = get64(frame, MCONTEXT + 256);
    let pc = get64(frame, MCONTEXT + 264);
    let pstate = get64(frame, MCONTEXT + 272);
    if sp & 15 != 0 || pc & 3 != 0 || pstate & 0x1f != 0 {
        return None;
    }
    let x = core::array::from_fn(|i| get64(frame, MCONTEXT + 8 + i * 8));
    let (mut at, mut fpsimd, mut esr) = (EXT, None, false);
    loop {
        let (magic, size) = (get32(frame, at), get32(frame, at + 4) as usize);
        if magic == 0 && size == 0 {
            break;
        }
        let end = at.checked_add(size)?;
        if size < 16 || size % 16 != 0 || end + 8 > BYTES {
            return None;
        }
        match magic {
            FPSIMD_MAGIC if size == FPSIMD_BYTES && fpsimd.is_none() => fpsimd = Some(at),
            ESR_MAGIC if size == ESR_BYTES && !esr => esr = true,
            _ => return None,
        }
        at = end;
    }
    let fpsimd = fpsimd?;
    let mut simd = [0u8; SIMD_BYTES];
    simd[..512].copy_from_slice(&frame[fpsimd + 16..fpsimd + 16 + 512]);
    simd[512..520].copy_from_slice(&u64::from(get32(frame, fpsimd + 8)).to_le_bytes());
    simd[520..528].copy_from_slice(&u64::from(get32(frame, fpsimd + 12)).to_le_bytes());
    Some(Restored {
        x,
        sp,
        pc,
        pstate,
        mask: get64(frame, MASK) & wire::SIGNAL_MASK_V1,
        stack: [
            get64(frame, STACK),
            u64::from(get32(frame, STACK + 8)),
            get64(frame, STACK + 16),
        ],
        simd,
    })
}

/// AArch64 `MINSIGSTKSZ`.
pub const MINSIGSTKSZ: u64 = 0x1400;

/// Linux `on_sig_stack` for a thread's alternate-stack words (`ss_sp`,
/// `ss_size`, `ss_flags`, as the Kernel keeps them): never while
/// SS_AUTODISARM is set.
pub fn on_altstack([ss_sp, size, flags]: [u64; 3], sp: u64) -> bool {
    flags & u64::from(wire::SS_AUTODISARM) == 0 && sp > ss_sp && sp - ss_sp <= size
}

/// The `stack_t` (`ss_sp`, `ss_flags`, `ss_size`) `sigaltstack` reports for
/// the words at stack pointer `sp`.
pub fn altstack_report(words: [u64; 3], sp: u64) -> [u64; 3] {
    let state = if words[1] == 0 {
        wire::SS_DISABLE
    } else if on_altstack(words, sp) {
        wire::SS_ONSTACK
    } else {
        0
    };
    [
        words[0],
        u64::from(state | (words[2] as u32 & wire::SS_AUTODISARM)),
        words[1],
    ]
}

/// Linux `do_sigaltstack` for a new `stack_t` (`ss_sp`, `ss_flags` and its
/// padding, `ss_size`) at stack pointer `sp`: the thread's new words, or the
/// errno (nothing changes then).
pub fn altstack_change(words: [u64; 3], new: [u64; 3], sp: u64) -> Result<[u64; 3], i64> {
    let [ss_sp, flags, size] = new;
    let flags = flags as u32;
    if on_altstack(words, sp) {
        return Err(-(abi::errno::EPERM as i64));
    }
    let mode = flags & !wire::SS_AUTODISARM;
    if mode == wire::SS_DISABLE {
        return Ok([0, 0, u64::from(wire::SS_DISABLE)]);
    }
    if mode != 0 && mode != wire::SS_ONSTACK {
        return Err(-(abi::errno::EINVAL as i64));
    }
    if size < MINSIGSTKSZ {
        return Err(-(abi::errno::ENOMEM as i64));
    }
    Ok([ss_sp, size, u64::from(flags & wire::SS_AUTODISARM)])
}

/// Instruction words of the vDSO's `__kernel_rt_sigreturn`
/// (`mov x8, #139; svc #0`).
pub const SIGRETURN_WORDS: [u32; 2] = [0xd280_1168, 0xd400_0001];

/// The vDSO's sigreturn trampoline for `AT_SYSINFO_EHDR` `base`, when the
/// words at its fixed offset are that trampoline.
pub fn vdso_sigreturn(base: u64, read_words: impl Fn(u64) -> [u32; 2]) -> Option<u64> {
    if base == 0 || base & 4095 != 0 || base >> 48 != 0 {
        return None;
    }
    let at = base.checked_add(abi::linux_forward::AARCH64_VDSO_SIGRETURN_OFFSET as u64)?;
    (read_words(at) == SIGRETURN_WORDS).then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> RecordV1 {
        let mut r = RecordV1 {
            sp: 0x7fff_f000,
            pc: 0x40_1234,
            pstate: 0x6000_0000,
            signo: 10,
            code: -6,
            pid: 77,
            uid: 1000,
            mask: 0x5,
            ss_sp: 0x10_0000,
            ss_size: 0x4000,
            ..Default::default()
        };
        for (i, x) in r.x.iter_mut().enumerate() {
            *x = 0x1000 + i as u64;
        }
        r
    }

    #[test]
    fn synchronous_siginfo_uses_the_typed_cause_and_async_code_is_preserved() {
        let mut out = [0; TOTAL];
        let mut r = record();
        for cause in [
            SyncCauseV1::Instruction {
                signal: wire::InstructionSignalV1::Illegal,
                address: r.pc,
                esr: 0,
            },
            SyncCauseV1::Instruction {
                signal: wire::InstructionSignalV1::Breakpoint,
                address: r.pc,
                esr: 0xf0000000,
            },
            SyncCauseV1::Seccomp { nr: 64, data: 7 },
        ] {
            r.set_synchronous(cause);
            r.code = -6;
            encode(&mut out, &r, &[0; SIMD_BYTES], 0).unwrap();
            assert_eq!(i32::from_le_bytes(out[8..12].try_into().unwrap()), 1);
        }
        let r = record();
        encode(&mut out, &r, &[0; SIMD_BYTES], 0).unwrap();
        assert_eq!(i32::from_le_bytes(out[8..12].try_into().unwrap()), -6);
    }

    #[test]
    fn the_frame_holds_siginfo_ucontext_fpsimd_and_the_frame_record() {
        let r = record();
        let mut simd = [0u8; SIMD_BYTES];
        for (i, b) in simd.iter_mut().enumerate().take(512) {
            *b = i as u8;
        }
        simd[512..520].copy_from_slice(&0x1234u64.to_le_bytes());
        simd[520..528].copy_from_slice(&0x5678u64.to_le_bytes());
        let mut out = [0xaau8; TOTAL + 8];
        encode(&mut out, &r, &simd, 1).unwrap();
        let w32 = |at: usize| u32::from_le_bytes(out[at..at + 4].try_into().unwrap());
        let w64 = |at: usize| u64::from_le_bytes(out[at..at + 8].try_into().unwrap());
        assert_eq!(
            (w32(0), w32(4), w32(8) as i32, w32(16), w32(20)),
            (10, 0, -6, 77, 1000)
        );
        assert_eq!(
            (w64(STACK), w32(STACK + 8), w64(STACK + 16)),
            (0x10_0000, 1, 0x4000)
        );
        assert_eq!(w64(MASK), 5);
        assert_eq!(w64(MCONTEXT), 0, "no fault address");
        assert_eq!(w64(MCONTEXT + 8), 0x1000);
        assert_eq!(w64(MCONTEXT + 8 + 30 * 8), 0x1000 + 30);
        assert_eq!(
            (
                w64(MCONTEXT + 256),
                w64(MCONTEXT + 264),
                w64(MCONTEXT + 272)
            ),
            (r.sp, r.pc, r.pstate)
        );
        assert_eq!((w32(EXT), w32(EXT + 4)), (FPSIMD_MAGIC, 528));
        assert_eq!((w32(EXT + 8), w32(EXT + 12)), (0x1234, 0x5678));
        assert_eq!(&out[EXT + 16..EXT + 528], &simd[..512]);
        assert_eq!((w32(EXT + 528), w32(EXT + 532)), (0, 0), "terminator");
        assert_eq!((w64(BYTES), w64(BYTES + 8)), (0x1000 + 29, 0x1000 + 30));
        assert_eq!(&out[TOTAL..], &[0xaa; 8], "nothing beyond the frame record");
    }

    #[test]
    fn a_frame_reads_back_what_it_holds_and_a_bad_frame_is_refused() {
        let r = record();
        let mut simd = [0u8; SIMD_BYTES];
        for (i, b) in simd.iter_mut().enumerate().take(512) {
            *b = (i * 3) as u8;
        }
        simd[512..520].copy_from_slice(&0x0800_0010u64.to_le_bytes());
        simd[520..528].copy_from_slice(&0x0300_0000u64.to_le_bytes());
        let mut out = [0u8; TOTAL];
        encode(&mut out, &r, &simd, wire::SS_ONSTACK).unwrap();
        let back = decode(&out).unwrap();
        assert_eq!(back.x, r.x);
        assert_eq!((back.sp, back.pc, back.pstate), (r.sp, r.pc, r.pstate));
        assert_eq!(back.mask, r.mask & wire::SIGNAL_MASK_V1);
        assert_eq!(
            back.stack,
            [r.ss_sp, u64::from(wire::SS_ONSTACK), r.ss_size]
        );
        assert_eq!(back.simd, simd);
        // A handler's changes come back: x0 and the vector registers.
        let mut changed = out;
        put64(&mut changed, MCONTEXT + 8, 713);
        changed[EXT + 16] = 0xee;
        let back = decode(&changed).unwrap();
        assert_eq!((back.x[0], back.simd[0]), (713, 0xee));
        // A synchronous record's ESR context is accepted once.
        let mut sync = r;
        sync.set_synchronous(SyncCauseV1::Instruction {
            signal: wire::InstructionSignalV1::Illegal,
            address: r.pc,
            esr: 0x0200_0000,
        });
        encode(&mut out, &sync, &simd, 0).unwrap();
        assert!(decode(&out).is_some());
        // Misaligned, a mode other than EL0t, a bad or missing context, no
        // terminator: a bad frame.
        for (at, value) in [
            (MCONTEXT + 256, r.sp + 8),
            (MCONTEXT + 264, r.pc + 2),
            (MCONTEXT + 272, r.pstate | 5),
        ] {
            let mut bad = out;
            put64(&mut bad, at, value);
            assert!(decode(&bad).is_none(), "{at}");
        }
        let mut bad = out;
        put32(&mut bad, EXT + 4, 64);
        assert!(decode(&bad).is_none());
        let mut bad = out;
        put32(&mut bad, EXT, 0x1234_5678);
        assert!(decode(&bad).is_none());
        let mut bad = out;
        let at = EXT + FPSIMD_BYTES;
        put32(&mut bad, at, FPSIMD_MAGIC);
        put32(&mut bad, at + 4, FPSIMD_BYTES as u32);
        assert!(decode(&bad).is_none(), "a second FPSIMD context");
        assert!(decode(&out[..BYTES - 1]).is_none());
    }

    #[test]
    fn the_alternate_stack_follows_linux_do_sigaltstack() {
        let disabled = [0, 0, u64::from(wire::SS_DISABLE)];
        assert_eq!(
            altstack_report(disabled, 0x5000)[1],
            u64::from(wire::SS_DISABLE)
        );
        assert_eq!(
            altstack_report([0; 3], 0x5000)[1],
            u64::from(wire::SS_DISABLE)
        );
        let set = altstack_change(disabled, [0x10_0000, 0, 0x4000], 0x5000).unwrap();
        assert_eq!(set, [0x10_0000, 0x4000, 0]);
        // SS_ONSTACK as a mode means "enable" (Linux's compatibility).
        assert_eq!(
            altstack_change(disabled, [0x10_0000, 1, 0x4000], 0x5000),
            Ok(set)
        );
        let auto = altstack_change(
            disabled,
            [0x10_0000, u64::from(wire::SS_AUTODISARM), 0x4000],
            0x5000,
        )
        .unwrap();
        assert_eq!(auto[2], u64::from(wire::SS_AUTODISARM));
        // On the stack: reported, and no change while on it (EPERM), unless
        // it disarms itself.
        assert!(on_altstack(set, 0x10_2000));
        assert!(
            !on_altstack(set, 0x10_0000),
            "the lowest byte is below the stack"
        );
        assert!(on_altstack(set, 0x10_4000));
        assert_eq!(
            altstack_report(set, 0x10_2000),
            [0x10_0000, u64::from(wire::SS_ONSTACK), 0x4000]
        );
        assert_eq!(
            altstack_change(set, disabled, 0x10_2000),
            Err(-(abi::errno::EPERM as i64))
        );
        assert!(!on_altstack(auto, 0x10_2000));
        assert_eq!(
            altstack_report(auto, 0x10_2000)[1],
            u64::from(wire::SS_AUTODISARM)
        );
        assert_eq!(
            altstack_change(set, [0, u64::from(wire::SS_DISABLE), 0], 0x5000),
            Ok(disabled)
        );
        assert_eq!(
            altstack_change(disabled, [0x10_0000, 4, 0x4000], 0x5000),
            Err(-(abi::errno::EINVAL as i64))
        );
        assert_eq!(
            altstack_change(disabled, [0x10_0000, 0, MINSIGSTKSZ - 1], 0x5000),
            Err(-(abi::errno::ENOMEM as i64))
        );
        // The padding after ss_flags is not part of it.
        assert_eq!(
            altstack_change(disabled, [0x10_0000, 0xdead_0000_0000, 0x4000], 0x5000),
            Ok(set)
        );
    }

    #[test]
    fn the_vdso_trampoline_is_used_only_where_its_words_are() {
        let base = 0x7f00_0000u64;
        let at = base + abi::linux_forward::AARCH64_VDSO_SIGRETURN_OFFSET as u64;
        assert_eq!(vdso_sigreturn(base, |_| SIGRETURN_WORDS), Some(at));
        assert_eq!(vdso_sigreturn(base, |_| [0, 0]), None);
        assert_eq!(vdso_sigreturn(base + 8, |_| SIGRETURN_WORDS), None);
        assert_eq!(vdso_sigreturn(0, |_| SIGRETURN_WORDS), None);
        assert_eq!(vdso_sigreturn(1 << 48, |_| SIGRETURN_WORDS), None);
    }
}
