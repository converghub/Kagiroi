//! Win64 C nonlocal returns inside the current virtual program. Never
//! inspect exception handlers or use a host jump buffer. Module startup,
//! teardown, CRT callbacks and SEH unwinding are outside this contract.
use super::*;

const REGS: [usize; 10] = [3, 4, 5, 6, 7, 12, 13, 14, 15, 16];
const SIZE: usize = 256;
const INVALID: &str = "invalid Win64 jump buffer";
const STACK: &str = "invalid Win64 jump stack";

pub(super) struct Saved {
    frame: u64,
    regs: [u64; 10],
    mxcsr: u32,
    control: u16,
    xmm: [u128; 10],
}

impl Saved {
    // _JUMP_BUFFER in the Win64 SDK, without any host pointers or padding.
    fn bytes(&self) -> [u8; SIZE] {
        let mut data = [0; SIZE];
        data[..8].copy_from_slice(&self.frame.to_le_bytes());
        for (slot, reg) in data[8..88].chunks_exact_mut(8).zip(self.regs) {
            slot.copy_from_slice(&reg.to_le_bytes());
        }
        data[88..92].copy_from_slice(&self.mxcsr.to_le_bytes());
        data[92..94].copy_from_slice(&self.control.to_le_bytes());
        for (slot, reg) in data[96..].chunks_exact_mut(16).zip(self.xmm) {
            slot.copy_from_slice(&reg.to_le_bytes());
        }
        data
    }
}

impl Windows {
    pub(super) fn jump(&mut self, sp: u64, restore: bool) -> Result<Action> {
        check(
            self.pending.is_none() && self.runtime.frames.is_empty(),
            "nonlocal return during a module or CRT callback is unsupported",
        )?;
        let addr = pointer(1)?;
        check(addr != 0 && addr.is_multiple_of(16), INVALID)?;
        check(
            sp >= self.stack_base && sp <= STACK_TOP - 40 && (sp + 8).is_multiple_of(16),
            STACK,
        )?;
        let arg = cpu::reg(2);
        self.runtime.charge(SIZE as u64)?;
        if restore {
            let mut data = [0; SIZE];
            read(addr, &mut data)?;
            let saved = self.runtime.jumps.get(&addr).ok_or(INVALID)?;
            // Only restore from the private snapshot at this exact address.
            // No guest-provided register bits are trusted for control flow.
            check(data == saved.bytes(), INVALID)?;
            let target = saved.regs[1];
            check(target >= sp + 8, STACK)?;
            check(
                cpu::win64_restore_fp(saved.mxcsr, saved.control, saved.xmm),
                "unsupported Win64 saved floating-point state",
            )?;
            for (i, reg) in REGS.into_iter().zip(saved.regs) {
                cpu::set_reg(i, reg);
            }
            self.runtime.jumps.retain(|_, v| v.regs[1] >= target);
            return Ok(Action::Return(u64::from((arg as u32).max(1))));
        }

        // Save the caller's state after the first return, not the address
        // of the virtual CRT stub or the stack slot containing its return PC.
        check(arg == 0 || (sp + 8..=STACK_TOP).contains(&arg), STACK)?;
        let result = self.complete(sp, 0)?;
        check(cpu::entry_ok(), "invalid Win64 jump continuation")?;
        let (mxcsr, control, xmm) = cpu::win64_saved_fp();
        let saved = Saved {
            frame: arg,
            regs: REGS.map(|i| cpu::reg(i)),
            mxcsr,
            control,
            xmm,
        };
        let contexts = &mut self.runtime.jumps;
        contexts.retain(|_, v| v.regs[1] >= sp + 8);
        check(
            contexts.len() < 256 || contexts.contains_key(&addr),
            "Win64 jump buffer limit",
        )?;
        write(addr, &saved.bytes())?;
        contexts.insert(addr, saved);
        Ok(result)
    }
}
