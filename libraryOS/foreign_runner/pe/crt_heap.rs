//! Bounded guest-only malloc pool. Both free-list indices and the allocation
//! map are private to the loader; guest bytes cannot forge block metadata.
use super::*;

pub(super) const CAPACITY: u64 = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Heap {
    live: BTreeMap<u64, u64>,
    by_start: BTreeMap<u64, u64>,
    by_size: BTreeSet<(u64, u64)>,
}

impl Heap {
    pub(super) fn seed(&mut self, start: u64) {
        self.insert(start, CAPACITY);
    }

    fn insert(&mut self, addr: u64, size: u64) {
        if size != 0 {
            self.by_start.insert(addr, size);
            self.by_size.insert((size, addr));
        }
    }

    #[cfg(feature = "kapp")]
    pub(super) fn capacity_at(&self, addr: u64) -> u64 {
        self.live.get(&addr).copied().unwrap_or_default()
    }

    fn take(&mut self, addr: u64, size: u64) {
        self.by_start.remove(&addr);
        self.by_size.remove(&(size, addr));
    }

    pub(super) fn alloc(&mut self, bytes: u64, align: u64) -> Option<u64> {
        if self.live.len() >= 16384 || !align.is_power_of_two() || align > 65536 || bytes > CAPACITY
        {
            return None;
        }
        let align = align.max(16);
        let needed = (bytes.max(1) + 15) & !15;
        // Ordinary malloc is always aligned. Reserve a little more for the
        // explicitly aligned form without scanning every live allocation.
        let first = self.by_size.range((needed, 0)..).next().copied()?;
        let (len, begin) = if first.1 % align == 0 || first.0 >= needed + align - 16 {
            first
        } else {
            self.by_size
                .range((needed + align - 16, 0)..)
                .next()
                .copied()?
        };
        self.take(begin, len);
        let addr = (begin + align - 1) & !(align - 1);
        self.insert(begin, addr - begin);
        self.insert(addr + needed, begin + len - addr - needed);
        self.live.insert(addr, needed);
        Some(addr)
    }

    pub(super) fn free(&mut self, mut addr: u64) -> Result<()> {
        if addr == 0 {
            return Ok(());
        }
        let mut size = self
            .live
            .remove(&addr)
            .ok_or("invalid or repeated UCRT free")?;
        if let Some((&prev, &len)) = self.by_start.range(..addr).next_back()
            && prev + len == addr
        {
            self.take(prev, len);
            addr = prev;
            size += len;
        }
        if let Some(&len) = self.by_start.get(&(addr + size)) {
            self.take(addr + size, len);
            size += len;
        }
        self.insert(addr, size);
        Ok(())
    }
}

pub(super) enum Source {
    Copy(u64),
    Fill(u8),
}

impl crt::Runtime {
    // Work in bounded chunks for both allocations and explicit byte calls.
    // Copy backwards when the destination starts inside the source, including
    // overlaps spanning more than one scratch page.
    pub(super) fn transfer(&mut self, dest: u64, src: Source, len: u64) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        self.charge(len)?;
        region(dest, len)?;
        let mut buf = [0; PAGE as usize];
        let mut backwards = false;
        match src {
            Source::Fill(value) => buf.fill(value),
            Source::Copy(addr) => {
                region(addr, len)?;
                backwards = addr < dest && dest - addr < len;
            }
        }
        let mut remaining = len;
        while remaining != 0 {
            let n = PAGE.min(remaining);
            let offset = if backwards {
                remaining - n
            } else {
                len - remaining
            };
            let part = &mut buf[..n as usize];
            if let Source::Copy(addr) = src {
                read(addr + offset, part)?;
            }
            write(dest + offset, part)?;
            remaining -= n;
        }
        Ok(())
    }

    pub(super) fn memory(&mut self, name: &str) -> Result<u64> {
        let a = cpu::reg(1);
        let b = cpu::reg(2);
        if matches!(name, "memset" | "memcpy" | "memmove") {
            let src = if name == "memset" {
                Source::Fill(b as u8)
            } else {
                Source::Copy(b)
            };
            self.transfer(a, src, cpu::reg(8))?;
            return Ok(a);
        }
        if matches!(name, "free" | "_aligned_free") || (name == "realloc" && a != 0 && b == 0) {
            self.heap.free(a)?;
            return Ok(0);
        }
        let resize = name == "realloc" && a != 0;
        let old = if resize {
            *self.heap.live.get(&a).ok_or("invalid UCRT realloc")?
        } else {
            0
        };
        let (len, alignment) = match name {
            "malloc" => (a, 16),
            "_aligned_malloc" => (a, b),
            "calloc" => (a.saturating_mul(b), 16),
            "realloc" => (b, 16),
            _ => return Err("unknown UCRT memory call".into()),
        };
        if resize && len <= old {
            return Ok(a);
        }
        let Some(ptr) = self.heap.alloc(len, alignment) else {
            write(self.base + crt::ERRNO, &12u32.to_le_bytes())?;
            return Ok(0);
        };
        if resize {
            self.transfer(ptr, Source::Copy(a), old)?;
            self.heap.free(a)?;
        } else if name == "calloc" {
            self.transfer(ptr, Source::Fill(0), len)?;
        }
        Ok(ptr)
    }
}
