//! Passing libOS numbers with SCM_RIGHTS.
//!
//! Each public eventfd reader and its associated writer and storage
//! travel as one tagged object group. The channel publishes either a
//! complete group or none of it. Native companions remain private even
//! with a single public number free. A device has an ordinary marker
//! group whose extra members are consumed here.
//! An AF_UNIX socket's or a pipe's end is a Kernel channel end and travels
//! as itself; the receiver queries it for its kind (`unix.rs`). Any other
//! received number is a candidate for the direct path's adoption
//! (`direct.rs`) or a socket's bell (`inet.rs`). The channel carries
//! arrays of numbers, with ancillary data encoded only by the libOS.
use abi::channel::OBJECT_TRIPLE_V1;

use super::numbers::ChildSource;
use super::{eventfd, random, svc6};

pub(super) const NR_SENDMSG: u64 = 211;
pub(super) const NR_RECVMSG: u64 = 212;
const NR_CLOSE: u64 = 57;
const NR_FCNTL: u64 = 25;
const F_GETFL: u64 = 3;
const O_ACCMODE: u64 = 3;
const O_WRONLY: u64 = 1;
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct MsgHdr {
    pub(super) name: u64,
    pub(super) namelen: u32,
    pub(super) pad: u32,
    pub(super) iov: u64,
    pub(super) iovlen: u64,
    pub(super) control: u64,
    pub(super) controllen: u64,
    pub(super) flags: i32,
    pub(super) pad2: i32,
}

/// Whether received `w` may be the second member of a triple: the second
/// end of a bell pair, which the Kernel opens write-only (`fcntl`).
fn is_write_end(w: i32) -> bool {
    let fl = svc6(NR_FCNTL, w as u64, F_GETFL, 0, 0, 0, 0);
    fl >= 0 && fl as u64 & O_ACCMODE == O_WRONLY
}

/// Members following a received libOS number.
enum Member {
    Eventfd,
    Device(u32),
}

/// An ordinary received right, known by its Kernel class (674, no filter
/// ticket): a channel end (a pipe's or a socket's, stage U-2) of the kind its
/// flags word names; a bell end, which may be a socket's bell its first call
/// adopts (stage B4); else a workspace description its first fd operation
/// adopts (stage 5b-2). Only a bell end is a socket candidate.
fn received_right(r: i32) {
    use abi::proc_self::{CLASS_BELL, CLASS_CHANNEL};
    if r < 0 {
        return;
    }
    match super::pipe::record_of(r as u64) {
        Some((CLASS_CHANNEL, word)) => super::pipe::set(r as u64, super::pipe::kind_of_word(word)),
        Some((CLASS_BELL, _)) => super::inet::received(r),
        _ => super::direct::received(r),
    }
}

/// The numbers a send through a channel carries for the application's
/// rights `app`: each owned number with its hidden members, written to
/// `out`. Refuse partial groups. Device marker ends made here are
/// listed in `markers` for the caller to close after the send.
pub(super) fn expand(
    app: &[i32],
    out: &mut [i32],
    markers: &mut [i32],
    marked: &mut usize,
) -> Result<usize, i64> {
    if app.iter().any(|&n| n < 0 || eventfd::is_hidden(n as u64)) {
        return Err(-(abi::errno::EBADF as i64));
    }
    // No issuer count or table can decide whether a child owns a
    // number. It may have copied, replaced or received it after clone.
    let view = super::clone::child();
    let mut n = 0;
    for &r in app {
        let extra = if let Some(ends) = eventfd::hidden_ends(view, r as u64) {
            Some(ends)
        } else if let Some(word) = random::visible(view, r as u64) {
            let pair = markers
                .get_mut(*marked..*marked + 2)
                .ok_or(-(abi::errno::EINVAL as i64))?;
            let (w, m) = random::marker(word).ok_or(-(abi::errno::EMFILE as i64))?;
            pair.copy_from_slice(&[w, m]);
            *marked += 2;
            Some((w, m))
        } else {
            None
        };
        let triple = extra.map_or([r, -1, -1], |(w, m)| [r | OBJECT_TRIPLE_V1, w, m]);
        for x in triple.into_iter().take(if extra.is_some() { 3 } else { 1 }) {
            *out.get_mut(n).ok_or(-(abi::errno::EINVAL as i64))? = x;
            n += 1;
        }
    }
    Ok(n)
}

/// The rights the application sees for `numbers` a channel delivered: each
/// recognized triple leaves its first member (the others are kept hidden or
/// closed), written to `out`; what does not fit is closed. The count and
/// whether any was closed for lack of room.
pub(super) fn adopt(numbers: &[i32], out: &mut [i32]) -> (usize, bool) {
    let view = super::clone::child();
    let count = numbers.len();
    let at = |i: usize| numbers[i];
    let (mut n, mut i, mut cut) = (0, 0, false);
    while i < count {
        let group = at(i) & OBJECT_TRIPLE_V1 != 0;
        let r = at(i) & !OBJECT_TRIPLE_V1;
        let members = if group { 3 } else { 1 };
        if i + members > count {
            // A malformed group can never expose a raw reader.
            for &n in &numbers[i..] {
                svc6(NR_CLOSE, (n & !OBJECT_TRIPLE_V1) as u64, 0, 0, 0, 0, 0);
            }
            return (n, true);
        }
        let kind = if !group || cut || n >= out.len() {
            None
        } else if abi::poll_arm::companion_v1(at(i + 1) as u64)
            && abi::poll_arm::companion_v1(at(i + 2) as u64)
        {
            // The native group was checked against the source under
            // one table lock. Adoption also validates the mapped page.
            Some(Member::Eventfd)
        } else if is_write_end(at(i + 1)) {
            if eventfd::is_shared_page(at(i + 2)) {
                Some(Member::Eventfd)
            } else {
                random::marker_word(at(i + 2)).map(Member::Device)
            }
        } else {
            None
        };
        if cut || n >= out.len() || (group && kind.is_none()) {
            for k in 0..members {
                svc6(
                    NR_CLOSE,
                    (at(i + k) & !OBJECT_TRIPLE_V1) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
            cut = true;
            i += members;
            continue;
        }
        // A recognized triple is consumed as a unit. If adoption fails
        // its owner closed all three entries, possibly after relocation.
        let taken = match kind {
            Some(Member::Device(word)) => {
                svc6(NR_CLOSE, at(i + 1) as u64, 0, 0, 0, 0, 0);
                svc6(NR_CLOSE, at(i + 2) as u64, 0, 0, 0, 0, 0);
                let taken = match view {
                    Some(child) => child.received(r as u64, ChildSource::Device(word)),
                    None => random::adopt(i64::from(r), word),
                };
                if !taken {
                    svc6(NR_CLOSE, r as u64, 0, 0, 0, 0, 0);
                }
                taken
            }
            Some(Member::Eventfd) => eventfd::adopt_received(view, r, at(i + 1), at(i + 2)),
            None => {
                if let Some(child) = view {
                    // A child probes channel ends in its own table. Do
                    // not install candidates in any issuer-side cache.
                    child.forget(r as u64);
                    child.lose(r as u64);
                } else {
                    received_right(r);
                }
                true
            }
        };
        i += members;
        if !taken {
            cut = true;
            continue;
        }
        out[n] = r;
        n += 1;
    }
    (n, cut)
}
