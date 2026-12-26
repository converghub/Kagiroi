//! The watched VMA is born inaccessible and never gets a readable leaf.
//! Only the supervisor owns its bytes. Generation numbers are never reused.
use super::{Ordering, current, fail, order, refuse};
use abi::signal_upcall::{InstructionSignalV1, RecordV1, SyncCauseV1};
use core::sync::atomic::AtomicU64;
use linux_libos::watched_memory::{decode, overlaps};

const OPEN: u64 = 503;
const ACCESS: u64 = 504;
const CLOSE: u64 = 505;
const PAGE: u64 = 4096;
const STRIDE: u64 = 65536;
struct Window {
    base: AtomicU64,
    len: AtomicU64,
}
static NEXT: AtomicU64 = AtomicU64::new(0);
static WINDOWS: [Window; 16] = [const {
    Window {
        base: AtomicU64::new(0),
        len: AtomicU64::new(0),
    }
}; 16];

pub(super) fn mapping(nr: u64, x: &[u64; 31]) -> Option<i64> {
    let [a, b, c, d, e, f] = [x[0], x[1], x[2], x[3], x[4], x[5]];
    // Private, sub-page scratch mappings are shared by the thread group.
    // Ordinary private heap and stack reservations are outside this mode.
    if nr == 222
        && a == 0
        && c == 3
        && (d == 0x21 || (d == 0x22 && b < PAGE))
        && b != 0
        && b <= STRIDE
        && f == 0
        && e as u32 == u32::MAX
    {
        // Finish publication before creating any worker. A second thread
        // must never change the VMA between allocation and registration.
        let owner = current();
        if owner.name.load(Ordering::Acquire) != 1 || owner.count.load(Ordering::Acquire) != 0 {
            refuse(nr, b);
        }
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let Some(window) = WINDOWS.get(index as usize) else {
            refuse(nr, b)
        };
        let base = super::super::memory::own_map(b, 0, 0x22, u64::MAX, 0);
        if base <= 0 {
            refuse(nr, base as u64);
        }
        order([OPEN, index, b], d as i64, &mut [], |_, _| ());
        window.len.store(b, Ordering::Relaxed);
        window.base.store(base as u64, Ordering::Release);
        return Some(base);
    }
    if !matches!(nr, 63..=65 | 67 | 98 | 215 | 216 | 222 | 226 | 233) {
        return None;
    }
    for (i, window) in WINDOWS.iter().enumerate() {
        let base = window.base.load(Ordering::Acquire);
        if base == 0 {
            continue;
        }
        let len = window.len.load(Ordering::Relaxed).next_multiple_of(PAGE);
        // The kernel and libOS cannot directly dereference shadow
        // bytes. Refuse overlapping file buffers and futex words.
        if matches!(nr, 63..=65 | 67 | 98) {
            let hit = match nr {
                98 => overlaps(a, 4, base, len) || overlaps(e, 4, base, len),
                65 => {
                    // No indirect vectors in a watched process.
                    c != 0
                }
                _ => overlaps(b, c, base, len),
            };
            if hit {
                refuse(nr, 0);
            }
            continue;
        }
        if nr == 216 && d & 2 != 0 && overlaps(e, c, base, len) {
            refuse(nr, e);
        }
        if overlaps(a, b, base, len) {
            if nr != 215
                || a != base
                || b > len
                || b <= len - PAGE
                || current().name.load(Ordering::Acquire) != 1
                || super::WORKERS
                    .iter()
                    .skip(1)
                    .any(|w| w.tid.load(Ordering::Acquire) != 0)
            {
                refuse(nr, a);
            }
            window.base.store(0, Ordering::Release);
            if super::super::memory::own_unmap(a, b) != 0 {
                fail();
            }
            order([CLOSE, i as u64, b], 0, &mut [], |_, _| ());
            return Some(0);
        }
    }
    None
}

pub(crate) fn fault(record: &mut RecordV1) {
    let Ok(Some(SyncCauseV1::Instruction {
        signal: InstructionSignalV1::DataAbort,
        address,
        esr,
    })) = record.synchronous()
    else {
        fail()
    };
    let mut bytes = [0; 4];
    if record.pc & 3 != 0 || super::super::procself::copy_in(record.pc, &mut bytes) != 0 {
        refuse(ACCESS, 0);
    }
    let op = u32::from_le_bytes(bytes);
    let Some(access) = decode(op, &record.x, record.sp, address, esr & 64 != 0) else {
        refuse(ACCESS, u64::from(op));
    };
    for (i, window) in WINDOWS.iter().enumerate() {
        let base = window.base.load(Ordering::Acquire);
        let offset = address.wrapping_sub(base);
        if base == 0
            || offset >= STRIDE
            || offset + access.width > window.len.load(Ordering::Relaxed)
        {
            continue;
        }
        let key = [
            ACCESS,
            i as u64 * STRIDE + offset,
            access.width | (u64::from(access.store) << 4),
        ];
        let mask = u64::MAX >> (64 - access.width * 8);
        let data = if access.store {
            record.x.get(access.rt).copied().unwrap_or(0) & mask
        } else {
            0
        };
        let value = order(key, data as i64, &mut [], |r, _| r as u64);
        if !access.store && access.rt < 31 {
            record.x[access.rt] = value & mask;
        }
        record.pc = record.pc.checked_add(4).unwrap_or_else(|| fail());
        return;
    }
    refuse(ACCESS, u64::from(op));
}
