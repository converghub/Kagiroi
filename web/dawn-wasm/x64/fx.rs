//! Saving and restoring the interpreter's legacy FP/SIMD state in long mode.
//! There is no host CPU state here. This engine implements x87 with f64,
//! a fixed MXCSR and no instruction/data pointer tracking. Refuse requests
//! for different control modes or values we could not round-trip exactly.
use crate::engine::ExecutionContext;
use crate::error::{EmulatorError, Result};
use crate::memory::MemoryTrait;
use crate::{HookManager, Permission};
use iced_x86::{Instruction, Mnemonic};

const MXCSR: u32 = 0x1f80;
const SIGNIFICAND: u64 = (1 << 52) - 1;
const EXPLICIT: u64 = 1 << 63;
const BIAS: u16 = 16383 - 1023;

fn unsupported() -> EmulatorError {
    EmulatorError::UnsupportedInstruction("FX state outside the virtual CPU profile".into())
}

// An 80-bit stored value includes an explicit integer bit. Normalize the
// smallest doubles, and preserve the sign of zero and NaN payloads.
fn extended(value: f64) -> (u64, u16) {
    let bits = value.to_bits();
    let sign = (bits >> 48) as u16 & 0x8000;
    let fraction = bits & SIGNIFICAND;
    let exponent = (bits >> 52) as u16 & 0x7ff;
    let (sig, exp) = match exponent {
        0 if fraction == 0 => (0, 0),
        0 => {
            let shift = fraction.leading_zeros();
            (fraction << shift, BIAS + 12 - shift as u16)
        }
        0x7ff => (EXPLICIT | fraction << 11, 0x7fff),
        _ => (EXPLICIT | fraction << 11, exponent + BIAS),
    };
    (sig, exp | sign)
}

fn double(sig: u64, se: u16) -> Result<f64> {
    let e = se & 0x7fff;
    let sign = u64::from(se & 0x8000) << 48;
    let fraction = (sig & !EXPLICIT) >> 11;
    let value = match e {
        0 => 0,
        0x7fff => 0x7ff0_0000_0000_0000 | fraction,
        _ if e > BIAS && e < BIAS + 0x7ff => (u64::from(e - BIAS) << 52) | fraction,
        _ if (BIAS - 51..=BIAS).contains(&e) => sig >> (BIAS + 12 - e),
        _ => return Err(unsupported()),
    };
    let v = f64::from_bits(sign | value);
    if extended(v) != (sig, se) {
        return Err(unsupported());
    }
    Ok(v)
}

impl<H: HookManager<M, PS>, M: MemoryTrait<PS>, const PS: u64> ExecutionContext<'_, H, M, PS> {
    // A store split over two pages must not modify the first if the
    // second is absent or read-only. All Dawn mappings are page-granular.
    pub(crate) fn dawn_writable(&self, addr: u64, size: u64) -> Result<()> {
        let end = addr.checked_add(size - 1).ok_or_else(unsupported)?;
        for address in [addr, end] {
            if !self
                .engine
                .memory
                .permissions(address)?
                .contains(Permission::WRITE)
            {
                return Err(EmulatorError::PermissionDenied(address));
            }
        }
        Ok(())
    }

    pub(crate) fn dawn_fx(&mut self, inst: &Instruction) -> Result<()> {
        let addr = self.calculate_memory_address(inst, 0)?;
        if addr & 15 != 0 || addr.checked_add(511).is_none() {
            return Err(unsupported());
        }
        // Leave reserved tail bytes and the software scratch space alone.
        let mut buf = [0u8; 416];
        if matches!(inst.mnemonic(), Mnemonic::Fxsave | Mnemonic::Fxsave64) {
            self.dawn_writable(addr, buf.len() as u64)?;
            let cpu = &self.engine.cpu;
            let fpu = &cpu.fpu;
            let status = (fpu.status_word & !0x3800) | (u16::from(fpu.top) << 11);
            buf[0..2].copy_from_slice(&fpu.control_word.to_le_bytes());
            buf[2..4].copy_from_slice(&status.to_le_bytes());
            buf[24..28].copy_from_slice(&MXCSR.to_le_bytes());
            buf[28..32].copy_from_slice(&0xffbfu32.to_le_bytes());
            // FTW bits are physical. The stored ST(i) values are logical.
            for i in 0..8 {
                if (fpu.tag_word >> (i * 2)) & 3 != 3 {
                    buf[4] |= 1 << i;
                }
                let p = 32 + i * 16;
                let (sig, se) = extended(fpu.st_regs[(usize::from(fpu.top) + i) & 7]);
                buf[p..p + 8].copy_from_slice(&sig.to_le_bytes());
                buf[p + 8..p + 10].copy_from_slice(&se.to_le_bytes());
            }
            for (slot, reg) in buf[160..].chunks_exact_mut(16).zip(&cpu.ymm_regs) {
                slot.copy_from_slice(&reg[0].to_le_bytes());
            }
            return self.mem_write_with_hooks(addr, &buf);
        }
        self.mem_read_with_hooks(addr, &mut buf)?;
        if buf[24..28] != MXCSR.to_le_bytes() {
            return Err(unsupported());
        }
        // Validate every populated register before updating the CPU.
        let mut fpu = self.engine.cpu.fpu.clone();
        fpu.control_word = u16::from_le_bytes([buf[0], buf[1]]);
        fpu.status_word = u16::from_le_bytes([buf[2], buf[3]]);
        fpu.top = ((fpu.status_word >> 11) & 7) as u8;
        fpu.tag_word = 0;
        for i in 0..8 {
            let physical = (usize::from(fpu.top) + i) & 7;
            let p = 32 + i * 16;
            let sig = u64::from_le_bytes(buf[p..p + 8].try_into().unwrap());
            let se = u16::from_le_bytes([buf[p + 8], buf[p + 9]]);
            let empty = buf[4] & (1 << physical) == 0;
            let value = if empty {
                double(sig, se).unwrap_or(0.)
            } else {
                double(sig, se)?
            };
            fpu.st_regs[physical] = value;
            let tag = if empty {
                3
            } else if !value.is_finite() {
                2
            } else if value == 0. {
                1
            } else {
                0
            };
            fpu.tag_word |= tag << (2 * physical);
        }
        self.engine.cpu.fpu = fpu;
        for (slot, reg) in buf[160..]
            .chunks_exact(16)
            .zip(&mut self.engine.cpu.ymm_regs)
        {
            reg[0] = u128::from_le_bytes(slot.try_into().unwrap());
        }
        Ok(())
    }
}
