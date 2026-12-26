//! Passing libOS numbers with SCM_RIGHTS.
//!
//! The sender passes each owned eventfd number `R` as the triple `R, W, M`
//! (its bell pair's two ends and its shared page, `eventfd.rs`), in place.
//! The receiver recognizes a triple by its second member being the second
//! end of a bell pair (opened write-only, as a pipe's write end) and its
//! third an eventfd page (mapped and checked), publishes `R` as a libOS
//! eventfd, keeps `W` and `M` hidden and
//! returns the rights without them, so the application sees one number per
//! eventfd as with Linux. Messages without rights, and rights without an
//! owned number, pass unchanged. A `/dev/random` or `/dev/urandom` number
//! travels the same way with a bell end and a marker page naming the device
//! (`random.rs`).
//! An AF_UNIX socket's or a pipe's end is a Kernel channel end and travels
//! as itself; the receiver queries it for its kind (`unix.rs`). Any other
//! received number is a candidate for the direct path's adoption
//! (`direct.rs`) or a socket's bell (`inet.rs`). The channel carries
//! arrays of numbers, with ancillary data encoded only by the libOS.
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

/// Whether this process has any number to rewrite.
fn owns_any() -> bool {
    eventfd::any_owned() || random::any()
}

/// The hidden members sent after an owned number `r`, if any (a device's
/// marker ends are made here and listed in `markers` to close after the send).
fn members(r: i32, markers: &mut [i32], marked: &mut usize) -> Option<(i32, i32)> {
    if r < 0 {
        return None;
    }
    if let Some(ends) = eventfd::hidden_ends(r as u64) {
        return Some(ends);
    }
    let (w, m) = random::marker(r as u64)?;
    if *marked + 2 <= markers.len() {
        markers[*marked] = w;
        markers[*marked + 1] = m;
        *marked += 2;
    }
    Some((w, m))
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
/// `out`. `None` when they do not fit. Device marker ends made here are
/// listed in `markers` for the caller to close after the send.
pub(super) fn expand(
    app: &[i32],
    out: &mut [i32],
    markers: &mut [i32],
    marked: &mut usize,
) -> Option<usize> {
    let mut n = 0;
    for &r in app {
        let extra = if owns_any() {
            members(r, markers, marked)
        } else {
            None
        };
        let triple = extra.map_or([r, -1, -1], |(w, m)| [r, w, m]);
        for x in triple.into_iter().take(if extra.is_some() { 3 } else { 1 }) {
            *out.get_mut(n)? = x;
            n += 1;
        }
    }
    Some(n)
}

/// The rights the application sees for `numbers` a channel delivered: each
/// recognized triple leaves its first member (the others are kept hidden or
/// closed), written to `out`; what does not fit is closed. The count and
/// whether any was closed for lack of room.
pub(super) fn adopt(numbers: &[i32], out: &mut [i32]) -> (usize, bool) {
    let count = numbers.len();
    let at = |i: usize| numbers[i];
    let (mut n, mut i, mut cut) = (0, 0, false);
    while i < count {
        let r = at(i);
        let kind = if i + 2 < count && is_write_end(at(i + 1)) {
            if eventfd::is_shared_page(at(i + 2)) {
                Some(Member::Eventfd)
            } else {
                random::marker_word(at(i + 2)).map(Member::Device)
            }
        } else {
            None
        };
        let members = if kind.is_some() { 3 } else { 1 };
        if n >= out.len() {
            for k in 0..members {
                svc6(NR_CLOSE, at(i + k) as u64, 0, 0, 0, 0, 0);
            }
            cut = true;
            i += members;
            continue;
        }
        let taken = match kind {
            Some(Member::Device(word)) => {
                svc6(NR_CLOSE, at(i + 1) as u64, 0, 0, 0, 0, 0);
                svc6(NR_CLOSE, at(i + 2) as u64, 0, 0, 0, 0, 0);
                random::adopt(i64::from(r), word);
                true
            }
            Some(Member::Eventfd) => eventfd::adopt_received(r, at(i + 1), at(i + 2)),
            None => {
                received_right(r);
                true
            }
        };
        i += if taken { members } else { 1 };
        out[n] = r;
        n += 1;
    }
    (n, cut)
}
