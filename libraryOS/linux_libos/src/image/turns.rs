//! Cooperative, single-owner execution for unmodified, closed Linux tasks.
//! Only the owner may enter the application. Kernel scheduling, including
//! preemption of the owner, does not grant another thread that right.
use super::{Ordering, current, fail, order, refuse, svc6_raw};
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static OWNER: AtomicU64 = AtomicU64::new(0);
static RESULT: AtomicI64 = AtomicI64::new(0);
static DEST: AtomicU64 = AtomicU64::new(0);
static FENCE: AtomicU32 = AtomicU32::new(0);
static RANDOM: AtomicU64 = AtomicU64::new(0);

// Only one clone can be pending. The parent must settle it while still
// holding the turn. The child cannot consume a grant before that.
static PTID: AtomicU64 = AtomicU64::new(0);
static CTID: AtomicU64 = AtomicU64::new(0);
static CLEAR: AtomicU64 = AtomicU64::new(0);

pub(in crate::image) fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub(super) fn enable(words: impl Fn(usize) -> u64, aux: usize) {
    if let Some(i) = linux_libos::auxv_value_index(
        &words,
        aux,
        super::super::STACK_SCAN_WORDS,
        linux_libos::loader::AT_RANDOM,
    ) {
        RANDOM.store(words(i), Ordering::Relaxed);
    }
    OWNER.store(1, Ordering::Relaxed);
    ACTIVE.store(true, Ordering::Release);
}

fn read<const N: usize>(addr: u64) -> [u8; N] {
    let mut bytes = [0; N];
    if super::super::procself::copy_in(addr, &mut bytes) != 0 {
        refuse(507, 0);
    }
    bytes
}

fn write(addr: u64, bytes: &[u8]) {
    if super::super::procself::copy_out(addr, bytes) != 0 {
        refuse(506, 0);
    }
}

pub(super) fn start() {
    let addr = RANDOM.load(Ordering::Relaxed);
    if addr != 0 {
        let mut seed = read::<16>(addr);
        order([512, 0, 0], 0, &mut seed, |_, b| write(addr, b));
    }
}

pub(in crate::image) fn prepare(nr: u64, flags: u64, x: &[u64; 31]) {
    let (p, c) = if nr == 220 {
        (x[2], x[4])
    } else {
        let args = read::<32>(x[0]);
        (word(&args[24..]), word(&args[16..24]))
    };
    PTID.store(if flags & 0x100000 != 0 { p } else { 0 }, Ordering::Relaxed);
    CTID.store(
        if flags & 0x1000000 != 0 { c } else { 0 },
        Ordering::Relaxed,
    );
    CLEAR.store(if flags & 0x200000 != 0 { c } else { 0 }, Ordering::Relaxed);
}

fn word(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().unwrap())
}

// The parent owns the same address space as the child, which is still
// parked. No application instruction may observe physical clone IDs.
pub(in crate::image) fn spawned(name: u64, result: i64) -> i64 {
    if result < 0 && result != -38 {
        refuse(506, name);
    }
    let value = exchange([506, name, CLEAR.load(Ordering::Relaxed)], result);
    if result > 0 {
        for addr in [&PTID, &CTID] {
            let addr = addr.load(Ordering::Relaxed);
            if addr != 0 {
                write(addr, &(value as u32).to_le_bytes());
            }
        }
    }
    value
}

pub(super) fn resume(name: u64) -> i64 {
    while OWNER.load(Ordering::Acquire) != name {
        super::super::direct::pause();
    }
    // The previous task issued set_tid_address on a private, nonzero
    // word. Only the kernel can confirm its retirement in this protocol.
    let end = super::super::arm::cntvct().saturating_add(2 * super::super::arm::cntfrq());
    while FENCE.load(Ordering::Acquire) != 0 {
        if super::super::arm::cntvct() >= end {
            fail();
        }
        super::super::direct::pause();
    }
    let clear = DEST.swap(0, Ordering::Relaxed);
    if clear != 0 {
        write(clear, &[0; 4]);
    }
    RESULT.load(Ordering::Relaxed)
}

fn exchange(key: [u64; 3], v: i64) -> i64 {
    let worker = current();
    let name = worker.name.load(Ordering::Acquire);
    if OWNER.load(Ordering::Acquire) != name {
        fail();
    }
    let exit = key[0] == 510;
    if exit {
        FENCE.store(1, Ordering::Release);
        if svc6_raw(96, FENCE.as_ptr() as u64, 0, 0, 0, 0, 0) <= 0 {
            fail();
        }
    }
    // Do not hold the pipe lock when passing the turn or waiting.
    let mut buf = [0; 16];
    let (next, answer, clear) = order(key, v, &mut buf, |n, b| {
        (n as u64, word(&b[..8]) as i64, word(&b[8..]))
    });
    if (!exit && (clear != 0 || next == 0)) || (exit && next == name) {
        fail();
    }
    if exit {
        worker.tid.store(0, Ordering::Release);
    }
    RESULT.store(answer, Ordering::Relaxed);
    DEST.store(clear, Ordering::Relaxed);
    OWNER.store(next, Ordering::Release);
    if exit { 0 } else { resume(name) }
}

pub(super) fn intercept(nr: u64, x: &[u64; 31]) -> Option<i64> {
    let [a, b, c, d, f] = [x[0], x[1], x[2], x[3], x[5]];
    match nr {
        93 => {
            exchange([510, 0, 0], 0);
            None
        }
        96 => Some(exchange([511, a, 0], 0)),
        124 => Some(exchange([509, 0, 0], 0)),
        98 => {
            let op = b & !0x180;
            let mask = if matches!(op, 9 | 10) {
                f as u32
            } else {
                u32::MAX
            };
            if a == 0 || a & 3 != 0 || mask == 0 || b & 256 != 0 && op != 9 {
                refuse(nr, b);
            }
            Some(match op {
                0 | 9 => {
                    // Encode the clock separately. The survivor samples it once
                    // and keeps its value across all subsequent attempts.
                    let (clock, timeout) = if d == 0 {
                        (0, 0)
                    } else {
                        let bytes = read::<16>(d);
                        let ts = [word(&bytes[..8]) as i64, word(&bytes[8..]) as i64];
                        if !linux_libos::clock::valid_timespec(ts) {
                            return Some(-22);
                        }
                        let ns = linux_libos::clock::timespec_ns(ts);
                        let kind = if op == 0 {
                            1
                        } else if b & 256 == 0 {
                            2
                        } else {
                            3
                        };
                        (kind, i64::try_from(ns).unwrap_or_else(|_| refuse(nr, b)))
                    };
                    let different = u32::from_le_bytes(read(a)) != c as u32;
                    let value = if different { -1 } else { timeout };
                    exchange([507, a, (clock << 32) | mask as u64], value)
                }
                1 | 10 => exchange([508, a, mask as u64], c as i32 as i64),
                _ => refuse(nr, b),
            })
        }
        _ => None,
    }
}
