#![allow(dead_code)]

//! The bytes between the shell and its terminals: a pair of rings per
//! terminal session. No concurrency: only the shell loop reads and writes,
//! and `service_tick` is called from it.
//!
//! Output has two ways in. `write_output` is the shell's own: it goes to the
//! terminal that is active now and cannot wait, so what does not fit is
//! counted and the terminal shows how much was lost. `write_output_to` is
//! for whoever answers later than it was asked (a program's output, the
//! result of a launch): it names the terminal that asked, takes what fits
//! and says how much that was, so the writer keeps the rest and slows its
//! source down. A terminal is named with its generation: the number goes up
//! when the terminal closes, so what was meant for a closed terminal never
//! reaches the one opened in its place.
//!
//! A place in a terminal's output can carry a mark (`Mark`): from there on
//! it shows the screen of a program that draws, or its lines again. The
//! mark goes with the bytes, so what was written before it is shown the way
//! it was meant, whenever the terminal drains it. The other way, what the
//! terminal answers a program that asked (where its cursor is, what it is)
//! waits per terminal until the program's runner takes it (`answer`,
//! `take_answers`).

const IN_CAP: usize = 8 * 1024;
/// More than the longest screenful, and as much as a program's output is
/// taken in at once.
const OUT_CAP: usize = 64 * 1024;

struct Ring<const N: usize> {
    buf: [u8; N],
    r: usize,
    w: usize,
}

impl<const N: usize> Ring<N> {
    const fn new() -> Self {
        Self {
            buf: [0; N],
            r: 0,
            w: 0,
        }
    }
    fn len(&self) -> usize {
        if self.w >= self.r {
            self.w - self.r
        } else {
            N - (self.r - self.w)
        }
    }
    fn room(&self) -> usize {
        N - 1 - self.len()
    }
    /// Takes what fits of `bytes`; returns how many that was.
    fn push(&mut self, bytes: &[u8]) -> usize {
        let taken = bytes.len().min(self.room());
        let head = taken.min(N - self.w);
        self.buf[self.w..self.w + head].copy_from_slice(&bytes[..head]);
        self.buf[..taken - head].copy_from_slice(&bytes[head..taken]);
        self.w = (self.w + taken) % N;
        taken
    }
    /// The byte `n` places from the front, without taking it.
    fn peek(&self, n: usize) -> Option<u8> {
        (n < self.len()).then(|| self.buf[(self.r + n) % N])
    }
    fn pop(&mut self) -> Option<u8> {
        if self.len() == 0 {
            return None;
        }
        let b = self.buf[self.r];
        self.r = (self.r + 1) % N;
        Some(b)
    }
    fn empty(&mut self) {
        self.r = 0;
        self.w = 0;
    }
    /// Hands at most `max` bytes to `f`, in order; returns how many.
    fn drain_upto<F: FnMut(&[u8])>(&mut self, max: usize, mut f: F) -> usize {
        let take = self.len().min(max);
        if take == 0 {
            return 0;
        }
        let head = take.min(N - self.r);
        f(&self.buf[self.r..self.r + head]);
        if take > head {
            f(&self.buf[..take - head]);
        }
        self.r = (self.r + take) % N;
        take
    }
    fn drain_to<F: FnMut(&[u8])>(&mut self, mut f: F) -> bool {
        if self.len() == 0 {
            return false;
        }
        if self.w >= self.r {
            f(&self.buf[self.r..self.w]);
        } else {
            f(&self.buf[self.r..N]);
            if self.w > 0 {
                f(&self.buf[..self.w]);
            }
        }
        self.r = self.w;
        true
    }
}

use core::fmt::Write as _;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

const SESSIONS: usize = 4;
static mut IN_RINGS: [Ring<IN_CAP>; SESSIONS] = [const { Ring::new() }; SESSIONS];
static mut OUT_RINGS: [Ring<OUT_CAP>; SESSIONS] = [const { Ring::new() }; SESSIONS];

/// A turn in what a terminal shows, at a place in its output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// A program that draws starts: from here on the terminal shows its
    /// screen, of the size the program was told.
    Screen { cols: u16, rows: u16 },
    /// It ended: from here on the terminal shows its lines again.
    Lines,
}

/// What draining a terminal's output hands on, in order.
pub enum Piece<'a> {
    Bytes(&'a [u8]),
    Mark(Mark),
}

/// Marks waiting in a terminal's output, more than a terminal has
/// programs started and ended between two draws.
const MARKS: usize = 16;
/// The marks of each terminal, each at the count of output bytes written
/// before it.
static mut OUT_MARKS: [heapless::Deque<(u64, Mark), MARKS>; SESSIONS] =
    [const { heapless::Deque::new() }; SESSIONS];
/// Output bytes written to and drained from each terminal since it opened.
static WRITTEN: [AtomicU64; SESSIONS] = [const { AtomicU64::new(0) }; SESSIONS];
static DRAINED: [AtomicU64; SESSIONS] = [const { AtomicU64::new(0) }; SESSIONS];
/// What each terminal answered the program in it, not yet taken.
const ANSWER_CAP: usize = 4 * 1024;
static mut ANSWERS: [Ring<ANSWER_CAP>; SESSIONS] = [const { Ring::new() }; SESSIONS];

fn marks(session: usize) -> *mut heapless::Deque<(u64, Mark), MARKS> {
    unsafe { core::ptr::addr_of_mut!(OUT_MARKS[session]) }
}

/// Pushes output for `session`, counting what was taken.
fn push_out(session: usize, bytes: &[u8]) -> usize {
    let taken = unsafe { (*out_ring(session)).push(bytes) };
    WRITTEN[session].fetch_add(taken as u64, Ordering::Relaxed);
    taken
}
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static GENERATIONS: [AtomicU32; SESSIONS] = [const { AtomicU32::new(1) }; SESSIONS];
/// Bytes that found no room since the terminal last showed how many.
static LOST: [AtomicU64; SESSIONS] = [const { AtomicU64::new(0) }; SESSIONS];

fn active() -> usize {
    ACTIVE.load(Ordering::Relaxed).min(SESSIONS - 1)
}

fn in_ring() -> *mut Ring<IN_CAP> {
    unsafe { core::ptr::addr_of_mut!(IN_RINGS[active()]) }
}

fn out_ring(session: usize) -> *mut Ring<OUT_CAP> {
    unsafe { core::ptr::addr_of_mut!(OUT_RINGS[session]) }
}

/// The terminal session that reads and writes from now on.
pub fn set_active(session: usize) {
    ACTIVE.store(session.min(SESSIONS - 1), Ordering::Relaxed);
}

/// The session that is active now and its generation: what a command keeps
/// to answer in the terminal it was typed in.
pub fn origin() -> (u8, u32) {
    let session = active();
    (session as u8, GENERATIONS[session].load(Ordering::Relaxed))
}

/// The generation of the terminal in `session` now.
pub fn generation(session: u8) -> u32 {
    GENERATIONS
        .get(session as usize)
        .map_or(0, |generation| generation.load(Ordering::Relaxed))
}

/// Whether the terminal named so is still the one in its session.
pub fn is_open(session: u8, generation: u32) -> bool {
    generation != 0 && self::generation(session) == generation
}

/// Empties a session's rings, as its terminal closes. The next terminal in
/// it is another one, with a generation of its own.
pub fn reset(session: usize) {
    if session < SESSIONS {
        let next = GENERATIONS[session].load(Ordering::Relaxed).wrapping_add(1);
        GENERATIONS[session].store(next.max(1), Ordering::Relaxed);
        LOST[session].store(0, Ordering::Relaxed);
        WRITTEN[session].store(0, Ordering::Relaxed);
        DRAINED[session].store(0, Ordering::Relaxed);
        unsafe {
            (*core::ptr::addr_of_mut!(IN_RINGS[session])).empty();
            (*out_ring(session)).empty();
            (*marks(session)).clear();
            (*core::ptr::addr_of_mut!(ANSWERS[session])).empty();
        }
    }
}

pub fn write_input(bytes: &[u8]) {
    unsafe {
        let _ = (*in_ring()).push(bytes);
    }
}

/// Simple echo service: move all bytes from input to output.
pub fn service_tick() {
    let session = active();
    unsafe {
        while (*out_ring(session)).room() > 0 {
            let Some(b) = (*in_ring()).pop() else {
                break;
            };
            let _ = push_out(session, &[b]);
        }
    }
}

/// Room for the line that says how much was lost.
struct Note {
    buf: [u8; 80],
    len: usize,
}

impl core::fmt::Write for Note {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let n = s.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// Drain all available output as chunks. Output that found no room comes
/// out as a line that counts it, where it would have been. Marks are passed
/// over (`drain_pieces` hands them on).
pub fn drain_output<F: FnMut(&[u8])>(mut f: F) -> bool {
    drain_pieces(usize::MAX, |piece| {
        if let Piece::Bytes(bytes) = piece {
            f(bytes);
        }
    })
}

/// Hands on at most `max` bytes of the active terminal's output and the
/// marks among them, in order. A mark comes once the bytes before it are
/// out; one at the end of what is drained comes with them. Output that
/// found no room comes out as a line that counts it, after the rest.
pub fn drain_pieces<F: FnMut(Piece<'_>)>(max: usize, mut f: F) -> bool {
    let session = active();
    let mut any = false;
    let mut left = max;
    loop {
        let drained = DRAINED[session].load(Ordering::Relaxed);
        let next = unsafe { (*marks(session)).front().copied() };
        if let Some((at, mark)) = next
            && at <= drained
        {
            unsafe {
                let _ = (*marks(session)).pop_front();
            }
            f(Piece::Mark(mark));
            any = true;
            continue;
        }
        let upto = next.map_or(usize::MAX, |(at, _)| (at - drained) as usize);
        let want = left.min(upto);
        if want == 0 {
            break;
        }
        let taken =
            unsafe { (*out_ring(session)).drain_upto(want, |bytes| f(Piece::Bytes(bytes))) };
        if taken == 0 {
            break;
        }
        DRAINED[session].fetch_add(taken as u64, Ordering::Relaxed);
        left -= taken;
        any = true;
    }
    let lost = LOST[session].swap(0, Ordering::Relaxed);
    if lost > 0 {
        let mut note = Note {
            buf: [0; 80],
            len: 0,
        };
        let _ = write!(
            note,
            "\n[{lost} bytes of output did not fit and are lost]\n"
        );
        f(Piece::Bytes(&note.buf[..note.len]));
        any = true;
    }
    any
}

/// Marks the place in the output of the terminal named by `session` and
/// `generation` that everything written to it so far has reached. False
/// when that terminal is closed, or too many marks wait in it already.
/// A mark that would undo the one before it at the same place (a program
/// that started and ended without a byte between) takes it away instead.
pub fn mark(session: u8, generation: u32, mark: Mark) -> bool {
    if !is_open(session, generation) {
        return false;
    }
    let session = usize::from(session);
    let at = WRITTEN[session].load(Ordering::Relaxed);
    let pending = unsafe { &mut *marks(session) };
    if let Some(&(last_at, last)) = pending.back()
        && last_at == at
        && matches!((last, mark), (Mark::Screen { .. }, Mark::Lines))
    {
        let _ = pending.pop_back();
        return true;
    }
    pending.push_back((at, mark)).is_ok()
}

/// Whether a mark waits in the output of `session`.
pub fn marks_wait(session: u8) -> bool {
    (session as usize) < SESSIONS && unsafe { !(*marks(session as usize)).is_empty() }
}

/// What the active terminal answers the program in it: sent to the program
/// as if typed. What does not fit is dropped; returns how much was taken.
pub fn answer(bytes: &[u8]) -> usize {
    unsafe { (*core::ptr::addr_of_mut!(ANSWERS[active()])).push(bytes) }
}

/// Hands what the terminal named by `session` and `generation` answered to
/// `f`, as far as `f` takes it (it returns how much it took).
pub fn take_answers(session: u8, generation: u32, mut f: impl FnMut(&[u8]) -> usize) {
    if !is_open(session, generation) {
        return;
    }
    let ring = unsafe { &mut *core::ptr::addr_of_mut!(ANSWERS[usize::from(session)]) };
    let mut chunk = [0u8; 256];
    loop {
        let mut n = 0;
        while n < chunk.len() {
            match ring.peek(n) {
                Some(byte) => {
                    chunk[n] = byte;
                    n += 1;
                }
                None => break,
            }
        }
        if n == 0 {
            return;
        }
        let taken = f(&chunk[..n]).min(n);
        for _ in 0..taken {
            let _ = ring.pop();
        }
        if taken < n {
            return;
        }
    }
}

pub fn output_pending_len() -> usize {
    unsafe { (*out_ring(active())).len() }
}

/// What waits to be drawn in `session`, whether it is active or not.
pub fn output_waits(session: u8) -> bool {
    (session as usize) < SESSIONS && unsafe { (*out_ring(session as usize)).len() > 0 }
}

/// Write bytes directly to the output ring (for shell/console output).
/// What does not fit is counted (`drain_output`).
pub fn write_output(bytes: &[u8]) {
    let session = active();
    let taken = push_out(session, bytes);
    LOST[session].fetch_add((bytes.len() - taken) as u64, Ordering::Relaxed);
}

/// Writes to the terminal named by `session` and `generation` what fits of
/// `bytes`, and returns how many that was; 0 when that terminal is closed.
/// The writer keeps the rest: nothing is lost here.
pub fn write_output_to(session: u8, generation: u32, bytes: &[u8]) -> usize {
    if !is_open(session, generation) {
        return 0;
    }
    push_out(session as usize, bytes)
}

/// How many bytes `write_output_to` would take now.
pub fn output_room(session: u8, generation: u32) -> usize {
    if !is_open(session, generation) {
        return 0;
    }
    unsafe { (*out_ring(session as usize)).room() }
}
