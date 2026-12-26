use core::arch::asm;

/// MSRを読み取る関数
pub unsafe fn rdmsr(msr: u32) -> u64 {
    unsafe {
        let high: u32;
        let low: u32;
        asm!(
            "rdmsr",
            in("ecx") msr,
            out("edx") high,
            out("eax") low,
        );
        ((high as u64) << 32) | (low as u64)
    }
}

/// MSRに書き込む関数
pub unsafe fn wrmsr(msr: u32, val: u64) {
    unsafe {
        let high = (val >> 32) as u32;
        let low = val as u32;
        asm!(
            "wrmsr",
            in("ecx") msr,
            in("edx") high,
            in("eax") low,
        );
    }
}

// MSR定数
pub const IA32_EFER: u32 = 0xC000_0080;
pub const IA32_STAR: u32 = 0xC000_0081;
pub const IA32_LSTAR: u32 = 0xC000_0082;
pub const IA32_FMASK: u32 = 0xC000_0084;
pub const EFER_SCE: u64 = 1 << 0;
pub const EFER_NXE: u64 = 1 << 11; // Enable NX bit in PTEs
pub const IA32_GS_BASE: u32 = 0xC0000101;
pub const IA32_KERNEL_GS_BASE: u32 = 0xC0000102;
