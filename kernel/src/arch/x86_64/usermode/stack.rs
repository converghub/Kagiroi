//! Minimal initial user stack builder (argc/argv/envp/auxv).
//!
//! This module helps construct a SysV-compatible initial process stack:
//! [argc][argv...][0][envp...][0][auxv (a_type,a_val)..., 0,0] and places
//! the argument and environment strings higher in memory.
//!
//! It writes into a child page table (identified by PML4 physical address)
//! without switching CR3 by translating UVA→PA and then PA→KVA.

use x86_64::{PhysAddr, VirtAddr};

use crate::arch::x86_64::paging::{phys_to_virt, translate_addr_at};

// Auxv constants (subset, Linux-compatible numbers)
const AT_NULL: u64 = 0; // end of vector
const AT_PAGESZ: u64 = 6; // system page size

#[inline]
unsafe fn write_u64_at(pml4_phys: u64, phys_off: VirtAddr, uva: u64, val: u64) -> Result<(), ()> {
    unsafe {
        let va = VirtAddr::new_truncate(uva);
        if let Some(pa) = translate_addr_at(PhysAddr::new(pml4_phys), va, phys_off) {
            let kva = phys_to_virt(phys_off, pa.as_u64()).as_mut_ptr::<u64>();
            core::ptr::write_volatile(kva, val);
            Ok(())
        } else {
            Err(())
        }
    }
}

#[inline]
unsafe fn write_bytes_at(
    pml4_phys: u64,
    phys_off: VirtAddr,
    dst_uva: u64,
    src: *const u8,
    len: usize,
) -> Result<(), ()> {
    unsafe {
        // Write possibly crossing page boundary in a simple loop
        for i in 0..len {
            let va = VirtAddr::new_truncate(dst_uva.wrapping_add(i as u64));
            if let Some(pa) = translate_addr_at(PhysAddr::new(pml4_phys), va, phys_off) {
                let kva = phys_to_virt(phys_off, pa.as_u64()).as_mut_ptr::<u8>();
                core::ptr::write_volatile(kva, *src.add(i));
            } else {
                return Err(());
            }
        }
        Ok(())
    }
}

/// Push arbitrary bytes onto the user stack (grows downward).
/// Returns (new_rsp, uva_begin).
unsafe fn push_bytes(
    pml4_phys: u64,
    phys_off: VirtAddr,
    rsp: u64,
    bytes: &[u8],
) -> Result<(u64, u64), ()> {
    unsafe {
        let new_rsp = (rsp - bytes.len() as u64) & !0u64; // byte-granular; caller aligns if needed
        write_bytes_at(pml4_phys, phys_off, new_rsp, bytes.as_ptr(), bytes.len())?;
        Ok((new_rsp, new_rsp))
    }
}

/// Push a NUL-terminated string and return its UVA pointer.
unsafe fn push_cstr(
    pml4_phys: u64,
    phys_off: VirtAddr,
    rsp: u64,
    s: &str,
) -> Result<(u64, u64), ()> {
    unsafe {
        let mut tmp = [0u8; 256];
        if s.len() + 1 > tmp.len() {
            return Err(());
        }
        tmp[..s.len()].copy_from_slice(s.as_bytes());
        tmp[s.len()] = 0; // NUL
        push_bytes(pml4_phys, phys_off, rsp, &tmp[..s.len() + 1])
    }
}

/// Align the stack to 16 bytes as required by SysV ABI before `iretq`/`sysret` entry.
#[inline]
fn align_rsp_16(rsp: u64) -> u64 {
    rsp & !0xFu64
}

/// Build a minimal initial stack layout.
///
/// - Places strings first (higher addresses), then pointer arrays, then argc.
/// - Emits empty envp if `env.is_empty()`.
/// - Emits auxv: AT_PAGESZ=4096, AT_NULL=0.
///
/// Returns the new RSP value to use for user entry.
pub unsafe fn build_initial_stack(
    child_pml4_phys: u64,
    phys_off: VirtAddr,
    stack_top_uva: u64,
    argv: &[&str],
    env: &[&str],
) -> Result<u64, ()> {
    unsafe {
        // Work RSP starts at the provided top (already mapped by caller)
        let mut rsp = align_rsp_16(stack_top_uva);

        // 1) Push strings; record their UVA pointers
        let mut argv_ptrs: [u64; 32] = [0; 32];
        let mut argcnt = 0usize;
        for &s in argv.iter().rev() {
            // reverse so argv[0] ends up lowest later
            let (nrsp, uva) = push_cstr(child_pml4_phys, phys_off, rsp, s)?;
            rsp = nrsp;
            if argcnt >= argv_ptrs.len() {
                return Err(());
            }
            argv_ptrs[argcnt] = uva;
            argcnt += 1;
        }
        // reverse the collected slice so argv[0].. order
        argv_ptrs[..argcnt].reverse();

        let mut env_ptrs: [u64; 32] = [0; 32];
        let mut envcnt = 0usize;
        for &s in env.iter().rev() {
            let (nrsp, uva) = push_cstr(child_pml4_phys, phys_off, rsp, s)?;
            rsp = nrsp;
            if envcnt >= env_ptrs.len() {
                return Err(());
            }
            env_ptrs[envcnt] = uva;
            envcnt += 1;
        }
        env_ptrs[..envcnt].reverse();

        // Ensure 16-byte alignment before pushing pointers
        rsp = align_rsp_16(rsp);

        // 2) Push auxv (pairs), terminated by AT_NULL
        // Order on stack (low→high): argc, argv..., 0, envp..., 0, auxv..., 0,0, then higher strings
        // But we are pushing downwards, so emit auxv first, then envp null, envp, argv null, argv, argc.
        // auxv pairs (type, value) in u64 each
        // AT_PAGESZ
        rsp = rsp.wrapping_sub(8);
        write_u64_at(child_pml4_phys, phys_off, rsp, 4096)?; // val
        rsp = rsp.wrapping_sub(8);
        write_u64_at(child_pml4_phys, phys_off, rsp, AT_PAGESZ)?; // type
        // AT_NULL terminator
        rsp = rsp.wrapping_sub(8);
        write_u64_at(child_pml4_phys, phys_off, rsp, 0)?;
        rsp = rsp.wrapping_sub(8);
        write_u64_at(child_pml4_phys, phys_off, rsp, AT_NULL)?;

        // 3) envp NULL terminator
        rsp = rsp.wrapping_sub(8);
        write_u64_at(child_pml4_phys, phys_off, rsp, 0)?;
        // envp pointers (in order)
        for &p in env_ptrs[..envcnt].iter().rev() {
            // push in reverse so lowest is envp[0]
            rsp = rsp.wrapping_sub(8);
            write_u64_at(child_pml4_phys, phys_off, rsp, p)?;
        }

        // 4) argv NULL terminator
        rsp = rsp.wrapping_sub(8);
        write_u64_at(child_pml4_phys, phys_off, rsp, 0)?;
        // argv pointers
        for &p in argv_ptrs[..argcnt].iter().rev() {
            rsp = rsp.wrapping_sub(8);
            write_u64_at(child_pml4_phys, phys_off, rsp, p)?;
        }

        // 5) argc
        rsp = rsp.wrapping_sub(8);
        write_u64_at(child_pml4_phys, phys_off, rsp, argcnt as u64)?;

        Ok(rsp)
    }
}
