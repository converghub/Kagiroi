//! Opt-in demand observations on a disposable execution disk. The result
//! of the original operation is always returned verbatim. Observation may
//! miss rows (filters, exhaustion, unreadable names); a supervisor
//! must validate a proposed addition on fresh runs with tracing off.

use core::sync::atomic::{AtomicU32, Ordering};
use linux_libos::demand::{Deferred, ROW, lookup, row};

const LOG: &core::ffi::CStr = c"/tmp/abi-demand";
static REMAINING: AtomicU32 = AtomicU32::new(0);
static CHILDREN: [Deferred; super::clone::VFORKS] =
    [const { Deferred::EMPTY }; super::clone::VFORKS];

pub(super) fn resumed(index: u32) {
    if let Some(queue) = index.checked_sub(1).and_then(|i| CHILDREN.get(i as usize)) {
        queue.drain(|raw| {
            super::refusal::append_existing(LOG, raw);
        });
    }
}

pub(super) fn after_fork() {
    for queue in &CHILDREN {
        queue.clear();
    }
}

pub(super) fn start() {
    #[cfg(recovery_diagnostic)]
    if super::contract::active() {
        return;
    }
    if super::procself::environment(b"KAGIROI_ABI_DEMAND=v1\0").is_some() {
        let mut header = [0u8; ROW];
        header[..4].copy_from_slice(b"KDM\x01");
        if super::refusal::append_existing(LOG, &header) {
            // The reader rejects more than 256 rows, including this header.
            // Keep one extra to make saturation visible.
            REMAINING.store(256, Ordering::Release);
        }
    }
}

#[inline(always)]
pub(super) fn observe(nr: u64, ret: i64, a: u64, b: u64, c: u64) {
    if matches!(ret, -2 | -38 | -95) && REMAINING.load(Ordering::Acquire) != 0 {
        record(nr, ret, a, b, c);
    }
}

#[cold]
#[inline(never)]
fn record(nr: u64, ret: i64, a: u64, b: u64, c: u64) {
    if super::arm::rejudges() {
        return;
    }
    let mut buf = [0u8; 288];
    let name = if ret == -2 {
        let Some(at) = lookup(nr, a, b, c) else {
            return;
        };
        let Some(n) = copy_name(at, &mut buf) else {
            return;
        };
        &buf[..n]
    } else {
        &[][..]
    };
    if let Some(raw) = row(nr, ret, name)
        && REMAINING
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .is_ok()
    {
        if let Some(child) = super::clone::child() {
            if let Some(queue) = child
                .entry()
                .checked_sub(1)
                .and_then(|i| CHILDREN.get(i as usize))
            {
                queue.push(&raw);
            }
        } else {
            super::refusal::append_existing(LOG, &raw);
        }
    }
}

// Never dereference an application pointer. Ask the caller's own copy
// service for at most one page fragment at a time and stop at the NUL.
fn copy_name(at: u64, buf: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    while n < buf.len() {
        let addr = at.checked_add(n as u64)?;
        let take = (4096 - (addr as usize & 4095)).min(64).min(buf.len() - n);
        let chunk = &mut buf[n..n + take];
        if super::procself::copy_in(addr, chunk) != 0 {
            return None;
        }
        if let Some(len) = chunk.iter().position(|&c| c == 0) {
            return Some(n + len);
        }
        n += take;
    }
    None
}
