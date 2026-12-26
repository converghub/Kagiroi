//! StorageOS local diagnostic. Only the two digests compiled into the
//! signed service are loadable. Never accept an address or permissions,
//! call a function with a pointer, or give it a storage capability.
use super::Fault;
use abi::storage::reader::page::{PageTurn, Width};
use core::cell::Cell;
use core::sync::atomic::{AtomicBool, Ordering};
use sha2::{Digest, Sha256};

static BLOCKED: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
pub(super) struct Page {
    mapping: Option<usize>,
    width: Width,
    calls: Cell<u32>,
}

impl Page {
    pub(super) fn prepare(bytes: &[u8]) -> Result<Self, Fault> {
        let width = Width::identify(bytes).ok_or(Fault::ReaderInvalidProgram)?;
        if BLOCKED.load(Ordering::Acquire) {
            return Err(Fault::ReaderInvalidProgram);
        }
        let base = memory::reserve()?;
        // The guard owns the mapping before the next fallible step.
        let page = Self {
            mapping: Some(base),
            width,
            calls: Cell::new(0),
        };
        // SAFETY: this newly reserved page is private, writable but not
        // executable. bytes is the service's immutable command snapshot.
        unsafe {
            memory::seal(base, bytes)?;
        }
        if page.digest() != Some(width.digest()) {
            return Err(Fault::ReaderInvalidProgram);
        }
        Ok(page)
    }

    fn digest(&self) -> Option<[u8; 32]> {
        let base = self.mapping?;
        // SAFETY: the page remains readable under the exclusive owner.
        let code = unsafe { core::slice::from_raw_parts(base as *const u8, self.width.bytes()) };
        Some(Sha256::digest(code).into())
    }

    pub(super) fn observed_digest(&self) -> Result<[u8; 32], Fault> {
        self.digest()
            .filter(|d| *d == self.width.digest())
            .ok_or(Fault::ReaderInvalidProgram)
    }

    pub(super) fn confirm_distinct(&self, old: &Self) -> Result<(), Fault> {
        if self.width == old.width || self.mapping == old.mapping {
            return Err(Fault::ReaderInvalidProgram);
        }
        old.observed_digest()?;
        self.observed_digest()?;
        Ok(())
    }

    pub(super) fn call(&self, offset: u32, remaining: u32) -> Option<u32> {
        let base = self.mapping?;
        if !(1..=super::CHANNEL_BLOCKS).contains(&remaining)
            || offset > super::CHANNEL_BLOCKS - remaining
        {
            return None;
        }
        // SAFETY: the only constructor checked the exact RX bytes against
        // a signed-in digest for a relocation-free extern "C" leaf. The
        // service is single-threaded, the borrow keeps the page alive, and
        // both integer arguments are in the checked domain.
        let measured = unsafe { memory::invoke(base, offset, remaining) };
        let pc = usize::try_from(measured >> 8).ok()?;
        let value = (measured & 255) as u32;
        if pc & 3 != 0
            || pc.checked_sub(base)? >= self.width.bytes()
            || value != self.width.expected(offset, remaining)
        {
            return None;
        }
        self.calls.set(self.calls.get().checked_add(1)?);
        Some(value)
    }

    pub(super) fn receipt(&self, retired: bool) -> PageTurn {
        PageTurn {
            width: self.width,
            retired,
            calls: self.calls.get(),
        }
    }

    pub(super) fn retire(&mut self) -> Result<(), Fault> {
        let Some(base) = self.mapping.take() else {
            return Ok(());
        };
        // SAFETY: the last invocation has returned, no pointer escaped,
        // and the entry is removed before the single unmap attempt.
        if !unsafe { memory::retire(base) } {
            BLOCKED.store(true, Ordering::Release);
            return Err(Fault::Device(libos_common::Error::IOError));
        }
        Ok(())
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        // Also covers a rejected probe and an allocation failure before
        // publication. retire consumes the slot even on an unknown result.
        let _ = self.retire();
    }
}

#[cfg(all(debug_assertions, target_os = "none", target_arch = "aarch64"))]
mod memory {
    use super::*;
    use abi::linux_memory::{
        MAP_ANONYMOUS, MAP_FIXED_NOREPLACE, MAP_POPULATE, MAP_PRIVATE, PAGE_BYTES_V1, PROT_EXEC,
        PROT_READ, PROT_WRITE,
    };
    use abi::syscall::{SYS_MMAP, SYS_MPROTECT, SYS_MUNMAP};
    use kagiroi_rt::sys::{Syscall6Args, raw_syscall3, raw_syscall6};

    const BYTES: usize = PAGE_BYTES_V1 as usize;

    pub(super) fn reserve() -> Result<usize, Fault> {
        // SAFETY: no caller address, one private non-executable page.
        let result = unsafe {
            raw_syscall6(Syscall6Args::new(
                SYS_MMAP,
                0,
                BYTES,
                (PROT_READ | PROT_WRITE) as usize,
                (MAP_ANONYMOUS | MAP_PRIVATE | MAP_POPULATE) as usize,
                usize::MAX,
                0,
            ))
        };
        usize::try_from(result)
            .ok()
            .filter(|p| *p != 0 && *p % BYTES == 0)
            .ok_or(Fault::OutOfMemory)
    }

    pub(super) unsafe fn seal(base: usize, bytes: &[u8]) -> Result<(), Fault> {
        if bytes.len() > BYTES {
            return Err(Fault::ReaderInvalidProgram);
        }
        let dst = base as *mut u8;
        // SAFETY: the caller exclusively owns one newly mapped RW page.
        // Fill the tail before granting execute; the Kernel synchronizes
        // the instruction cache as part of its protection change.
        let rc = unsafe {
            core::ptr::write_bytes(dst, 0, BYTES);
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            raw_syscall3(SYS_MPROTECT, base, BYTES, (PROT_READ | PROT_EXEC) as usize)
        };
        if rc != 0 {
            return Err(Fault::Device(libos_common::Error::IOError));
        }
        Ok(())
    }

    pub(super) unsafe fn invoke(base: usize, offset: u32, remaining: u32) -> u64 {
        // SAFETY: only called for a digest-pinned, immutable RX mapping at
        // the start of the checked leaf. The result cannot select a new PC.
        let run: extern "C" fn(u32, u32) -> u64 = unsafe { core::mem::transmute(base) };
        run(offset, remaining)
    }

    pub(super) unsafe fn retire(base: usize) -> bool {
        // SAFETY: exclusive owner, single unmap and a new non-replacing,
        // read-only reservation to verify the old mapping really is gone.
        if unsafe { raw_syscall3(SYS_MUNMAP, base, BYTES, 0) } != 0 {
            return false;
        }
        let check = unsafe {
            raw_syscall6(Syscall6Args::new(
                SYS_MMAP,
                base,
                BYTES,
                PROT_READ as usize,
                (MAP_ANONYMOUS | MAP_PRIVATE | MAP_FIXED_NOREPLACE) as usize,
                usize::MAX,
                0,
            ))
        };
        let Ok(start) = usize::try_from(check) else {
            return false;
        };
        // SAFETY: the fresh proof reservation has no users or data.
        start != 0 && unsafe { raw_syscall3(SYS_MUNMAP, start, BYTES, 0) } == 0 && start == base
    }
}

// There is deliberately no host, release, or other-architecture backend.
#[cfg(not(all(debug_assertions, target_os = "none", target_arch = "aarch64")))]
mod memory {
    use super::Fault;
    pub(super) fn reserve() -> Result<usize, Fault> {
        Err(Fault::ReaderInvalidProgram)
    }
    pub(super) unsafe fn seal(_: usize, _: &[u8]) -> Result<(), Fault> {
        Err(Fault::ReaderInvalidProgram)
    }
    pub(super) unsafe fn invoke(_: usize, _: u32, _: u32) -> u64 {
        0
    }
    pub(super) unsafe fn retire(_: usize) -> bool {
        false
    }
}
