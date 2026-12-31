//! Portable CPU profile shared by the native console and the Web Worker.
//! Decoding a particular instruction does not imply support for the entire
//! optional ISA extension. In particular we have no XSAVE area or XCR0.
use crate::engine::ExecutionContext;
use crate::error::Result;
use crate::memory::MemoryTrait;
use crate::{HookManager, Register};
use iced_x86::{Instruction, Mnemonic, OpKind};

fn xmm(inst: &Instruction, op: u32) -> Result<usize> {
    let r = inst.op_register(op);
    if !(iced_x86::Register::XMM0..=iced_x86::Register::XMM15).contains(&r) {
        return Err(crate::EmulatorError::UnsupportedInstruction(
            "expected XMM register".into(),
        ));
    }
    Ok(r as usize - iced_x86::Register::XMM0 as usize)
}

impl<H: HookManager<M, PS>, M: MemoryTrait<PS>, const PS: u64> ExecutionContext<'_, H, M, PS> {
    // These legacy SSE/SSE2 forms preserve the high part of YMM. The
    // engine's generic write_xmm clears it for VEX writes, so update only
    // the selected lane. Only the decoder's fixed forms reach this method.
    pub(crate) fn dawn_sse_half(&mut self, inst: &Instruction) -> Result<()> {
        let shift = if matches!(inst.mnemonic(), Mnemonic::Movhps | Mnemonic::Movhpd) {
            64
        } else {
            0
        };
        if inst.op0_kind() == OpKind::Memory {
            let addr = self.calculate_memory_address(inst, 0)?;
            let value = self.engine.cpu.ymm_regs[xmm(inst, 1)?][0] >> shift;
            self.dawn_writable(addr, 8)?;
            return self.write_memory_sized(addr, value as u64, 8);
        }
        let dst = xmm(inst, 0)?;
        let old = self.engine.cpu.ymm_regs[dst][0];
        let result = match inst.mnemonic() {
            Mnemonic::Pslldq => old
                .checked_shl(u32::from(inst.immediate8()) * 8)
                .unwrap_or(0),
            Mnemonic::Movhlps => {
                let other = self.engine.cpu.ymm_regs[xmm(inst, 1)?][0];
                (old & !u128::from(u64::MAX)) | (other >> 64)
            }
            _ => {
                let addr = self.calculate_memory_address(inst, 1)?;
                let lane = u128::from(self.read_memory_64(addr)?);
                (old & !(u128::from(u64::MAX) << shift)) | (lane << shift)
            }
        };
        self.engine.cpu.ymm_regs[dst][0] = result;
        Ok(())
    }

    pub(crate) fn dawn_movpd(&mut self, inst: &Instruction) -> Result<()> {
        let addr = |address: u64| {
            if inst.mnemonic() == Mnemonic::Movapd && address & 15 != 0 {
                Err(crate::EmulatorError::UnsupportedInstruction(
                    "unaligned MOVAPD".into(),
                ))
            } else {
                Ok(address)
            }
        };
        let bits = if inst.op1_kind() == OpKind::Register {
            let rhs = self.convert_register(inst.op1_register())?;
            self.engine.cpu.read_xmm(rhs)
        } else {
            let p = addr(self.calculate_memory_address(inst, 1)?)?;
            if inst.mnemonic() == Mnemonic::Movddup {
                u128::from(self.read_memory_64(p)?)
            } else {
                self.read_memory_128(p)?
            }
        };
        if inst.op0_kind() == OpKind::Memory {
            let p = addr(self.calculate_memory_address(inst, 0)?)?;
            self.dawn_writable(p, 16)?;
            return self.write_memory_128(p, bits);
        }
        let index = xmm(inst, 0)?;
        self.engine.cpu.ymm_regs[index][0] = if inst.mnemonic() == Mnemonic::Movddup {
            let v = u128::from(bits as u64);
            v | v << 64
        } else {
            bits
        };
        Ok(())
    }

    // Sign bits are data, including signed zeros and NaN payloads.
    pub(crate) fn dawn_movmask(&mut self, inst: &Instruction) -> Result<()> {
        let src = self.engine.cpu.ymm_regs[xmm(inst, 1)?][0];
        let width = if inst.mnemonic() == Mnemonic::Movmskps {
            32
        } else {
            64
        };
        let mut mask = 0u64;
        for lane in 0..128 / width {
            mask |= (((src >> ((lane + 1) * width - 1)) & 1) as u64) << lane;
        }
        let dst = self.convert_register(inst.op0_register())?;
        self.engine.cpu.write_reg(dst, mask);
        Ok(())
    }

    // With the virtual CPU's fixed (exception masked) MXCSR, both scalar
    // comparisons have the same integer flag results, including unordered.
    pub(crate) fn dawn_scalar_double(&mut self, inst: &Instruction) -> Result<()> {
        use crate::Flags;
        use core::cmp::Ordering;
        let lhs = self.convert_register(inst.op0_register())?;
        let a = f64::from_bits(self.engine.cpu.read_xmm(lhs) as u64);
        let raw = if inst.op1_kind() == OpKind::Register {
            let rhs = self.convert_register(inst.op1_register())?;
            self.engine.cpu.read_xmm(rhs) as u64
        } else {
            let address = self.calculate_memory_address(inst, 1)?;
            self.read_memory_64(address)?
        };
        let b = f64::from_bits(raw);
        let bits = match inst.mnemonic() {
            // Quiet a NaN without losing its payload. Masked invalid roots
            // produce the x86 indefinite value regardless of the host CPU.
            Mnemonic::Sqrtsd if b.is_nan() => raw | (1_u64 << 51),
            Mnemonic::Sqrtsd if b < 0.0 => 0xfff8_0000_0000_0000,
            Mnemonic::Sqrtsd => b.sqrt().to_bits(),
            // The source wins ties (including opposite signed zeroes) and
            // unordered cases. A float min/max operation would lose bits.
            Mnemonic::Minsd if a < b => return Ok(()),
            Mnemonic::Maxsd if a > b => return Ok(()),
            Mnemonic::Minsd | Mnemonic::Maxsd => raw,
            _ => {
                let flags = &mut self.engine.cpu.rflags;
                flags.remove(Flags::ZF | Flags::PF | Flags::CF | Flags::OF | Flags::SF | Flags::AF);
                flags.insert(match a.partial_cmp(&b) {
                    None => Flags::ZF | Flags::PF | Flags::CF,
                    Some(Ordering::Equal) => Flags::ZF,
                    Some(Ordering::Greater) => Flags::empty(),
                    Some(Ordering::Less) => Flags::CF,
                });
                return Ok(());
            }
        };
        let dst = &mut self.engine.cpu.ymm_regs[xmm(inst, 0)?][0];
        *dst = (*dst & !u128::from(u64::MAX)) | u128::from(bits);
        Ok(())
    }

    pub(crate) fn execute_cpuid(&mut self, _: &Instruction) -> Result<()> {
        let cpu = &mut self.engine.cpu;
        let leaf = cpu.read_reg(Register::RAX) as u32;
        // Baseline x86-64 profile. Advertise no AVX, XSAVE, RDRAND, AES or
        // leaf 7 extensions. Never infer capabilities from the host CPU.
        let values: [u32; 4] = match leaf {
            // Model a baseline Intel-family virtual CPU. glibc 2.36 skips
            // leaf 1 on an unknown vendor, even for its x86-64-v1 check.
            // The hypervisor leaf identifies the emulator separately.
            0 => [
                7,
                u32::from_le_bytes(*b"Genu"),
                u32::from_le_bytes(*b"ntel"),
                u32::from_le_bytes(*b"ineI"),
            ],
            0x4000_0000 => [
                0x4000_0000,
                u32::from_le_bytes(*b"Kagi"),
                u32::from_le_bytes(*b"roiD"),
                u32::from_le_bytes(*b"awn "),
            ],
            // Family 6, one logical CPU. x87, TSC, CX8, CMOV, MMX, FXSR, SSE, SSE2.
            1 => [0x600, 1 << 16, 1 << 31, 0x0780_8111],
            0x8000_0000 => [0x8000_0001, 0, 0, 0],
            // SYSCALL, RDTSCP and long mode.
            0x8000_0001 => [0, 0, 0, (1 << 11) | (1 << 27) | (1 << 29)],
            _ => [0; 4],
        };
        for (reg, value) in [Register::RAX, Register::RBX, Register::RCX, Register::RDX]
            .into_iter()
            .zip(values)
        {
            cpu.write_reg(reg, u64::from(value));
        }
        Ok(())
    }

    pub(crate) fn execute_rdtsc(&mut self, _: &Instruction) -> Result<()> {
        // One tick per instruction, not wall time. The existing instruction
        // budget ends the session before this u32 can wrap.
        let tick = u64::from(self.engine.dawn_tick);
        self.engine.cpu.write_reg(Register::RAX, tick);
        self.engine.cpu.write_reg(Register::RDX, 0);
        Ok(())
    }

    pub(crate) fn execute_rdtscp(&mut self, inst: &Instruction) -> Result<()> {
        self.execute_rdtsc(inst)?;
        self.engine.cpu.write_reg(Register::RCX, 0);
        Ok(())
    }
}
