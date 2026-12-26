//! Per-session Linux process state. Streams, signal dispositions and CPU
//! affinity have no connection to any host descriptor, signal or thread.
use super::*;

pub(super) const MISSING: u64 = (-2_i64) as u64;
pub(super) const BAD_FD: u64 = (-9_i64) as u64;
const FAULT: u64 = (-14_i64) as u64;
const NO_SEEK: u64 = (-29_i64) as u64;

pub(super) fn empty_path() -> Result<bool> {
    if cpu::reg(10) != 4096 {
        return Ok(false);
    }
    let mut empty = [1];
    read(pointer(6)?, &mut empty)?;
    Ok(empty == [0])
}

// Linux x86-64 struct stat. Keep synthetic pipes and the transient GNU
// loader file distinct. The guest can observe no host identifiers.
pub(super) fn stat(out: u64, inode: u64, mode: u64, size: u64) -> Result<u64> {
    let mut bytes = [0; 144];
    for (at, v) in [
        (0, 1u64),
        (8, inode),
        (16, 1),
        (24, mode),
        (48, size),
        (56, PAGE),
        (64, size.div_ceil(512)),
    ] {
        bytes[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    write(out, &bytes)?;
    Ok(0)
}

#[derive(Default)]
pub(super) struct Process {
    actions: BTreeMap<u32, [u8; 32]>,
    closed: [bool; 3],
    altstack: Option<(u64, u64)>,
    queried_pages: u64,
}

impl Process {
    // Single-threaded guest. Store and query the kernel's x86-64 rt_sigaction
    // record. There is no signal source or asynchronous dispatch. In
    // particular, never invoke handler or restorer addresses on the host.
    fn sigaction(&mut self, sig: u32) -> Result<u64> {
        let setting = cpu::reg(6) != 0;
        if !(1..=64).contains(&sig) || cpu::reg(10) != 8 || (setting && matches!(sig, 9 | 19)) {
            return Ok(INVALID);
        }
        let mut action = [0; 32];
        if setting {
            read(pointer(6)?, &mut action)?;
            // SIGKILL and SIGSTOP cannot be masked.
            action[25] &= !1;
            action[26] &= !4;
        }
        if cpu::reg(2) != 0 {
            write(pointer(2)?, self.actions.get(&sig).unwrap_or(&[0; 32]))?;
        }
        if setting {
            self.actions.insert(sig, action);
        }
        Ok(0)
    }

    // The single virtual thread records an optional x86-64 stack_t.
    // As with sigaction, it never installs or invokes a host handler.
    fn sigaltstack(&mut self) -> u64 {
        let mut next = self.altstack;
        if cpu::reg(7) != 0 {
            let mut record = [0; 24];
            if read(cpu::reg(7), &mut record).is_err() {
                return FAULT;
            }
            let addr = u64::from_le_bytes(record[..8].try_into().unwrap());
            let flags = u32::from_le_bytes(record[8..12].try_into().unwrap());
            let size = u64::from_le_bytes(record[16..].try_into().unwrap());
            next = match flags {
                2 => None, // SS_DISABLE
                0 if size < 2048 => return NO_MEMORY,
                0 if addr == 0 || region(addr, size).is_err() => return FAULT,
                0 => Some((addr, size)),
                _ => return INVALID,
            };
        }
        if cpu::reg(6) != 0 {
            let mut record = [0; 24];
            if let Some((addr, size)) = self.altstack {
                record[..8].copy_from_slice(&addr.to_le_bytes());
                record[16..].copy_from_slice(&size.to_le_bytes());
            } else {
                record[8] = 2;
            }
            if write(cpu::reg(6), &record).is_err() {
                return FAULT;
            }
        }
        self.altstack = next;
        0
    }

    // Synthetic residency for the guest's own stack probes. The adapter
    // supplies only a region boundary and a permission bit, never bytes or
    // host residency. Fill spans rather than walking page by page.
    fn mincore(&mut self) -> Result<u64> {
        let mut at = cpu::reg(7);
        let length = cpu::reg(6);
        if at % PAGE != 0 {
            return Ok(INVALID);
        }
        if length > cpu::memory_budget().0 as u64 || region(at, length).is_err() {
            return Ok(NO_MEMORY);
        }
        if length == 0 {
            return Ok(0);
        }
        let pages = length.div_ceil(PAGE);
        self.queried_pages += pages;
        check(self.queried_pages <= 1_048_576, "guest mincore page limit")?;
        let mut result = vec![0; pages as usize];
        let mut remaining = &mut result[..];
        while !remaining.is_empty() {
            let Some((end, readable)) = cpu::guest_span(at) else {
                return Ok(NO_MEMORY);
            };
            check(end > at && end % PAGE == 0 && end <= CALLS, LAYOUT)?;
            let count = ((end - at) / PAGE).min(remaining.len() as u64) as usize;
            let (span, tail) = remaining.split_at_mut(count);
            span.fill(u8::from(readable));
            remaining = tail;
            at = end;
        }
        Ok(if write(cpu::reg(2), &result).is_err() {
            FAULT
        } else {
            0
        })
    }

    fn affinity(pid: u32) -> Result<u64> {
        if !matches!(pid, 0 | 1) {
            return Ok((-3_i64) as u64); // ESRCH
        }
        let size = cpu::reg(6);
        if size < 8 || size % 8 != 0 {
            return Ok(INVALID);
        }
        store(pointer(2)?, 1)?;
        Ok(8)
    }

    // x86-64 struct sysinfo, expressed in bytes. The virtual process has
    // one task and no swap. Use the same live budget as guest_map.
    fn sysinfo() -> Result<u64> {
        let (total, free) = cpu::memory_budget();
        let mut info = [0; 112];
        info[32..40].copy_from_slice(&(total as u64).to_le_bytes());
        info[40..48].copy_from_slice(&(free as u64).to_le_bytes());
        info[80..82].copy_from_slice(&1u16.to_le_bytes());
        info[104..108].copy_from_slice(&1u32.to_le_bytes());
        write(pointer(7)?, &info)?;
        Ok(0)
    }

    pub fn invoke(&mut self, nr: u32, fd: u32) -> Result<Option<u64>> {
        if nr == 13 {
            return self.sigaction(fd).map(Some);
        }
        if nr == 27 {
            return self.mincore().map(Some);
        }
        if nr == 131 {
            return Ok(Some(self.sigaltstack()));
        }
        if nr == 99 {
            return Self::sysinfo().map(Some);
        }
        if nr == 202 && cpu::reg(6) == 0x81 {
            // glibc's pthread_once wakes all private waiters when done.
            // There is only one guest thread, so none can be asleep.
            // Waits and shared futex operations remain unsupported.
            let addr = cpu::reg(7);
            if addr % 4 != 0 {
                return Ok(Some(INVALID));
            }
            if read(addr, &mut [0; 4]).is_err() {
                return Ok(Some(FAULT));
            }
            return Ok(Some(0));
        }
        if nr == 204 {
            return Self::affinity(fd).map(Some);
        }
        if nr == 262 && !empty_path()? {
            return Ok(Some(MISSING));
        }
        let Some(closed) = self.closed.get_mut(fd as usize) else {
            return Ok(matches!(nr, 3 | 5 | 8 | 16 | 72 | 221 | 262).then_some(BAD_FD));
        };
        if *closed && matches!(nr, 0 | 1 | 3 | 5 | 8 | 16 | 19 | 20 | 72 | 221 | 262) {
            return Ok(Some(BAD_FD));
        }
        let value = match nr {
            3 => {
                *closed = true;
                0
            }
            5 | 262 => {
                let addr = if nr == 5 { pointer(6)? } else { pointer(2)? };
                stat(addr, u64::from(fd) + 4, 0o010600, 0)?
            }
            8 | 221 => NO_SEEK,   // lseek, fadvise64 on a pipe
            16 => -25_i64 as u64, // ENOTTY
            72 => match cpu::reg(6) {
                1 => 0,                  // F_GETFD
                3 => u64::from(fd != 0), // F_GETFL: stdin read, outputs write
                _ => INVALID,
            },
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}
