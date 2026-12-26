//! Pseudo-terminals owned by the libOS (stage 3a).
//!
//! `/dev/ptmx` gives a new terminal's master end: one end of a libOS stream
//! socket pair (AF_UNIX, SOCK_STREAM). The other end, the slave, stays hidden
//! in the opening process until TIOCGPTPEER hands it out (once: afterwards the
//! master reads end of file when every slave number is closed, as the
//! Kernel's terminal pair did). Data, poll and epoll use the pair's channels.
//! There is no line discipline (no echo, no translation), as before.
//!
//! The terminal's state (the lock, termios and window size) is in a shared
//! page `M` (memfd) that every process holding an end maps: master and slave
//! end up in different processes, across fork and exec. The page holds
//! values only, no number, length or address, so whatever a sharer writes
//! there is a state of that terminal and nothing else; a reader may see a
//! state another process is writing at the same moment half changed.
//!
//! The libOS answers the terminal requests on its numbers (TCGETS, TCSETS*,
//! TIOCGWINSZ, TIOCSWINSZ, TIOCSPTLCK, TIOCGPTPEER) and opening `/dev/tty`
//! (a copy of standard input when that is a slave end, else ENXIO), without
//! the Kernel: the Kernel's `/dev/tty` is an empty file of the image and it
//! has no `/dev/ptmx`. The open is served only after the Kernel answered the
//! application's own call (`random::path_call`) and, under a Linux syscall
//! filter, after the filter judged it through the redirect; the libOS's own
//! calls that build the terminal are judged by the filter as well. Every
//! other ioctl goes to the socket. fork copies
//! the table; exec hands numbers over in the eventfd note (`PTY_ENTRY`);
//! SCM_RIGHTS passes the socket alone, so the receiver sees a socket, not a
//! terminal; fstat reports the socket, as the Kernel's pair did (isatty is
//! TCGETS in glibc and TIOCGWINSZ in musl). A vfork child reads the table
//! through its own view (`clone.rs`) and changes nothing in it.
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use linux_libos::pty::{
    self as terminal, O_CLOEXEC, O_NONBLOCK, Path, TCGETS, TCSETS, TCSETSF, TCSETSW, TIOCGPTPEER,
    TIOCGWINSZ, TIOCSPTLCK, TIOCSWINSZ,
};

use super::clone::ChildView;
use super::eventfd::{self, MAX_NUMBER};
use super::{Global, pipe, svc6};

pub(super) const NR_IOCTL: u64 = 29;
const NR_OPENAT: u64 = 56;
const NR_FTRUNCATE: u64 = 46;
const NR_MEMFD_CREATE: u64 = 279;
const MFD_CLOEXEC: u64 = 1;
const F_DUPFD: u64 = 0;
const F_SETFD: u64 = 2;
const F_SETFL: u64 = 4;
const F_DUPFD_CLOEXEC: u64 = 1030;
const FD_CLOEXEC: u64 = 1;
const PAGE: u64 = 4096;
const PROT_RW: u64 = 3;
const MAP_SHARED: u64 = 1;
const EIO: i64 = 5;
const ENXIO: i64 = 6;
const EFAULT: i64 = 14;
const EMFILE: i64 = 24;
const ENOMEM: i64 = 12;
const ENOTTY: i64 = 25;
const TERMINAL_MAGIC: u64 = u64::from_le_bytes(*b"KGPTY001");
/// `Handed::w` of a terminal number in the exec hand-off note.
pub(super) const PTY_ENTRY: i32 = -3;

/// The shared page `M`.
#[repr(C)]
struct Terminal {
    magic: u64,
    locked: AtomicU32,
    pad: u32,
    winsize: [AtomicU32; 2],
    termios: [AtomicU32; 9],
}

const _: () = assert!(core::mem::size_of::<Terminal>() as u64 <= PAGE);
const _: () = assert!(terminal::TERMIOS_BYTES == 9 * 4 && terminal::WINSIZE_BYTES == 2 * 4);

/// A terminal this process holds numbers of.
#[derive(Clone, Copy)]
pub(super) struct Pty {
    refs: u32,
    page: u64,
    /// The shared page's memfd (hidden).
    m: i32,
    /// The hidden slave end until TIOCGPTPEER hands it out, else -1.
    s: i32,
}

const MAX_PTY: usize = 32;
/// Zero until `start_tables` (the image's statics start zeroed, see `mod.rs`).
static PTYS: Global<[Pty; MAX_PTY]> = Global::new(
    [Pty {
        refs: 0,
        page: 0,
        m: 0,
        s: 0,
    }; MAX_PTY],
);

/// Every terminal slot free, at the image's entry.
pub(super) fn start_tables() {
    // SAFETY: the single thread at the image's entry.
    unsafe {
        *PTYS.get() = [Pty {
            refs: 0,
            page: 0,
            m: -1,
            s: -1,
        }; MAX_PTY];
    }
}
/// Per number: 0 when not a terminal end; else `index + 1`, with `MASTER`.
static PTY_OF: [AtomicU8; MAX_NUMBER] = [const { AtomicU8::new(0) }; MAX_NUMBER];
const MASTER: u8 = 0x80;
const _: () = assert!(MAX_PTY < MASTER as usize);
static COUNT: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);

fn lock() {
    while LOCK.swap(1, Ordering::Acquire) != 0 {
        super::yield_hint();
    }
}

fn unlock() {
    LOCK.store(0, Ordering::Release);
}

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

fn page(pty: &Pty) -> &'static Terminal {
    // SAFETY: a mapped terminal page of a live object.
    unsafe { &*(pty.page as *const Terminal) }
}

/// A terminal end this process's table names.
#[derive(Clone, Copy)]
pub(super) struct End {
    index: usize,
    master: bool,
    pty: Pty,
}

/// The end number `fd` is in this memory's tables (a vfork child passes the
/// number its view resolves to).
impl End {
    pub(super) fn is_master(&self) -> bool {
        self.master
    }

    /// The terminal's slot (a slave's `/dev/pts/<slot>` name).
    pub(super) fn slot(&self) -> usize {
        self.index
    }
}

pub(super) fn end_at(fd: u64) -> Option<End> {
    if COUNT.load(Ordering::Acquire) == 0 || fd as usize >= MAX_NUMBER {
        return None;
    }
    let word = PTY_OF[fd as usize].load(Ordering::Acquire);
    let index = (word & !MASTER) as usize;
    if index == 0 || index > MAX_PTY {
        return None;
    }
    // SAFETY: objects are only rewritten under LOCK while no number refers to them.
    let pty = unsafe { (*PTYS.get())[index - 1] };
    (pty.refs != 0).then_some(End {
        index: index - 1,
        master: word & MASTER != 0,
        pty,
    })
}

pub(super) fn any() -> bool {
    COUNT.load(Ordering::Acquire) != 0
}

/// Whether the call is the terminal's: a request on one of its numbers, or a
/// descriptor-table call that names one.
pub(super) fn owns(nr: u64, a: u64, b: u64) -> bool {
    if !any() {
        return false;
    }
    match nr {
        NR_IOCTL => terminal::is_terminal_request(b) && end_at(a).is_some(),
        eventfd::NR_CLOSE | eventfd::NR_DUP => end_at(a).is_some(),
        eventfd::NR_FCNTL => (b == F_DUPFD || b == F_DUPFD_CLOEXEC) && end_at(a).is_some(),
        eventfd::NR_DUP3 => end_at(a).is_some() || end_at(b).is_some(),
        _ => false,
    }
}

/// Record `n` as an end of terminal `index`.
fn publish(n: u64, index: usize, master: bool) {
    // The terminal owns the ioctls. Its data, including that of a peer,
    // duplicate or inherited number, goes through the AF_UNIX stream.
    pipe::set(n, pipe::STREAM);
    let word = (index as u8 + 1) | if master { MASTER } else { 0 };
    if PTY_OF[n as usize].swap(word, Ordering::AcqRel) == 0 {
        COUNT.fetch_add(1, Ordering::AcqRel);
    }
}

/// Forget number `n` (closed or replaced at the Kernel); the terminal's
/// hidden numbers close with its last number.
pub(super) fn forget(n: u64) {
    if !any() || n as usize >= MAX_NUMBER {
        return;
    }
    lock();
    let word = PTY_OF[n as usize].swap(0, Ordering::AcqRel);
    let index = (word & !MASTER) as usize;
    let mut last = None;
    if index != 0 && index <= MAX_PTY {
        COUNT.fetch_sub(1, Ordering::AcqRel);
        // SAFETY: under LOCK.
        let pty = unsafe { &mut (*PTYS.get())[index - 1] };
        pty.refs -= 1;
        if pty.refs == 0 {
            last = Some(*pty);
        }
    }
    unlock();
    if let Some(pty) = last {
        release(pty);
    }
}

pub(super) fn forget_range(first: u64, last: u64) {
    if !any() {
        return;
    }
    let top = last.min(MAX_NUMBER as u64 - 1);
    let mut n = first;
    while n <= top {
        if end_at(n).is_some() {
            forget(n);
        }
        n += 1;
    }
}

fn release(pty: Pty) {
    super::memory::own_unmap(pty.page, PAGE);
    for n in [pty.m, pty.s] {
        if n >= 0 {
            close_hidden(n);
        }
    }
}

fn close_hidden(n: i32) {
    // The inherited-channel scan may have seen the hidden slave after exec.
    pipe::forget(n as u64);
    eventfd::unmark_hidden(n);
    svc6(eventfd::NR_CLOSE, n as u64, 0, 0, 0, 0, 0);
}

/// A new terminal object for `page`; `None` when the table is full.
fn adopt(page: u64, m: i32, s: i32) -> Option<usize> {
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { &mut *PTYS.get() };
    let index = table.iter().position(|p| p.refs == 0);
    if let Some(index) = index {
        table[index] = Pty {
            refs: 1,
            page,
            m,
            s,
        };
    }
    unlock();
    index
}

/// eventfd's relocation moved hidden number `from` to `to`.
pub(super) fn relocated(from: i32, to: i32) {
    if !any() {
        return;
    }
    lock();
    // SAFETY: under LOCK.
    for pty in unsafe { (*PTYS.get()).iter_mut() }.filter(|p| p.refs != 0) {
        if pty.m == from {
            pty.m = to;
        }
        if pty.s == from {
            pty.s = to;
        }
    }
    unlock();
}

/// The NUL-terminated path at `path`, when it names `/dev/ptmx` or `/dev/tty`
/// exactly. The bytes are read up to the first mismatch or the NUL (a bad
/// pointer faults in the caller, as for the other calls the libOS serves).
pub(super) fn device_path(path: u64) -> Option<Path> {
    if path < 0x1000 {
        return None;
    }
    let mut bytes = [0u8; 10];
    let mut len = 0;
    loop {
        // SAFETY: the caller's path; no byte past a mismatch or the NUL is read.
        let byte = unsafe { ((path + len as u64) as *const u8).read_volatile() };
        if byte == 0 {
            return terminal::path(&bytes[..len]);
        }
        if len == bytes.len() {
            return None;
        }
        bytes[len] = byte;
        len += 1;
        if !terminal::path_prefix(&bytes[..len]) {
            return None;
        }
    }
}

/// openat of `/dev/ptmx` or `/dev/tty` (`a`-`d` the call's arguments).
pub(super) fn open(path: Path, a: u64, b: u64, c: u64, d: u64, judged: bool) -> i64 {
    if !judged {
        // From a rewritten call site: issue it again through the redirect
        // so a filter judges the application's call before it is served.
        return super::patch::judged_call(NR_OPENAT, a, b, c, d, 0, 0);
    }
    if super::jail::current_root() != Some(false) {
        // Another root (chroot): the Kernel's answer, as before.
        return svc6(NR_OPENAT, a, b, c, d, 0, 0);
    }
    match path {
        Path::Master => open_master(c),
        Path::Controlling => open_controlling(c),
    }
}

fn open_master(flags: u64) -> i64 {
    if !terminal::master_open_ok(flags) {
        return -terminal::EINVAL;
    }
    let mut pair = [-1i32; 2];
    let ret = super::unix::terminal_pair(&mut pair);
    if is_error(ret) {
        return ret;
    }
    let [master, slave] = pair;
    let fail = |numbers: [i64; 3], errno: i64| {
        for n in numbers.into_iter().filter(|&n| n >= 0) {
            svc6(eventfd::NR_CLOSE, n as u64, 0, 0, 0, 0, 0);
        }
        if is_error(errno) { errno } else { -ENOMEM }
    };
    let (master_n, slave_n) = (i64::from(master), i64::from(slave));
    if master as usize >= MAX_NUMBER {
        return fail([master_n, slave_n, -1], -EMFILE);
    }
    static NAME: [u8; 9] = *b"kgos-pty\0";
    let m = svc6(
        NR_MEMFD_CREATE,
        (&raw const NAME) as u64,
        MFD_CLOEXEC,
        0,
        0,
        0,
        0,
    );
    if is_error(m) {
        return fail([master_n, slave_n, -1], m);
    }
    // The page is written through the mapping only (a process with
    // restricted credentials may not write a memfd).
    let ret = svc6(NR_FTRUNCATE, m as u64, PAGE, 0, 0, 0, 0);
    if is_error(ret) {
        return fail([master_n, slave_n, m], ret);
    }
    let page = super::memory::own_map(PAGE, PROT_RW, MAP_SHARED, m as u64, 0);
    if is_error(page) {
        return fail([master_n, slave_n, m], page);
    }
    // SAFETY: a fresh shared page, ours alone until published.
    let t = unsafe { &*(page as *const Terminal) };
    t.locked.store(1, Ordering::Relaxed);
    store_words(&t.termios, &terminal::default_termios());
    store_words(&t.winsize, &terminal::default_winsize());
    // SAFETY: as above.
    unsafe { (page as *mut u64).write_volatile(TERMINAL_MAGIC) };
    let (m, s) = (eventfd::hide(m as i32), eventfd::hide(slave));
    let Some(index) = adopt(page as u64, m, s) else {
        super::memory::own_unmap(page as u64, PAGE);
        for n in [m, s] {
            eventfd::unmark_hidden(n);
        }
        return fail([master_n, i64::from(s), i64::from(m)], -EMFILE);
    };
    if flags & O_CLOEXEC == 0 {
        svc6(eventfd::NR_FCNTL, master as u64, F_SETFD, 0, 0, 0, 0);
    }
    if flags & O_NONBLOCK != 0 {
        svc6(
            eventfd::NR_FCNTL,
            master as u64,
            F_SETFL,
            O_NONBLOCK,
            0,
            0,
            0,
        );
    }
    publish(master as u64, index, true);
    master as i64
}

fn open_controlling(flags: u64) -> i64 {
    match end_at(0) {
        Some(end) if !end.master => duplicate_end(0, end, flags & O_CLOEXEC != 0, true),
        _ => -ENXIO,
    }
}

/// A new number for end `end` (the lowest free one), recorded when `record`.
fn duplicate_end(fd: u64, end: End, cloexec: bool, record: bool) -> i64 {
    let cmd = if cloexec { F_DUPFD_CLOEXEC } else { F_DUPFD };
    let new = svc6(eventfd::NR_FCNTL, fd, cmd, 0, 0, 0, 0);
    if is_error(new) || !record {
        return new;
    }
    copy_end(new, end)
}

/// Record `new` (the Kernel's copy of an end) as another number of it.
fn copy_end(new: i64, end: End) -> i64 {
    if new as usize >= MAX_NUMBER {
        svc6(eventfd::NR_CLOSE, new as u64, 0, 0, 0, 0, 0);
        return -EMFILE;
    }
    lock();
    // SAFETY: under LOCK.
    unsafe { (*PTYS.get())[end.index].refs += 1 };
    unlock();
    publish(new as u64, end.index, end.master);
    new
}

pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, judged: bool) -> i64 {
    match nr {
        NR_IOCTL => match end_at(a) {
            Some(end) => ioctl(a, end, b, c, judged, true),
            None => svc6(nr, a, b, c, 0, 0, 0),
        },
        eventfd::NR_CLOSE => {
            forget(a);
            svc6(nr, a, 0, 0, 0, 0, 0)
        }
        eventfd::NR_DUP | eventfd::NR_FCNTL => {
            let new = svc6(nr, a, b, c, 0, 0, 0);
            match end_at(a) {
                Some(end) if !is_error(new) => copy_end(new, end),
                _ => new,
            }
        }
        eventfd::NR_DUP3 => dup3(a, b, c, d, judged),
        _ => svc6(nr, a, b, c, d, 0, 0),
    }
}

fn dup3(old: u64, new: u64, flags: u64, d: u64, judged: bool) -> i64 {
    let Some(source) = end_at(old) else {
        // Another number replaces a terminal number.
        let ret = if super::random::owns(eventfd::NR_DUP3, old, new) {
            super::random::call(eventfd::NR_DUP3, old, new, flags, d, judged)
        } else if eventfd::owns(eventfd::NR_DUP3, old, new, flags) {
            eventfd::call(eventfd::NR_DUP3, old, new, flags)
        } else {
            let ret = svc6(eventfd::NR_DUP3, old, new, flags, 0, 0, 0);
            if !is_error(ret) {
                super::epoll::copy_number(old, new);
            }
            ret
        };
        if !is_error(ret) {
            forget(new);
        }
        return ret;
    };
    eventfd::make_room(new);
    let ret = svc6(eventfd::NR_DUP3, old, new, flags, 0, 0, 0);
    if is_error(ret) {
        return ret;
    }
    eventfd::forget_number(new);
    super::random::forget(new);
    super::epoll::forget_number(new);
    forget(new);
    copy_end(new as i64, source)
}

fn store_words<const N: usize, const B: usize>(words: &[AtomicU32; N], bytes: &[u8; B]) {
    for (i, word) in words.iter().enumerate() {
        let mut w = [0u8; 4];
        w.copy_from_slice(&bytes[i * 4..i * 4 + 4]);
        word.store(u32::from_le_bytes(w), Ordering::Release);
    }
}

fn load_words<const N: usize, const B: usize>(words: &[AtomicU32; N]) -> [u8; B] {
    let mut bytes = [0u8; B];
    for (i, word) in words.iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&word.load(Ordering::Acquire).to_le_bytes());
    }
    bytes
}

/// A terminal request on number `fd`, an end of `end`. `record`: a number
/// TIOCGPTPEER makes is recorded (a vfork child records nothing here).
/// From a rewritten call site the call is issued again through the
/// redirect first, so a filter judges it.
pub(super) fn ioctl(fd: u64, end: End, req: u64, arg: u64, judged: bool, record: bool) -> i64 {
    if !judged {
        return super::patch::judged_call(NR_IOCTL, fd, req, arg, 0, 0, 0);
    }
    let t = page(&end.pty);
    if req == TIOCGPTPEER {
        if !end.master || t.locked.load(Ordering::Acquire) != 0 {
            return -EIO;
        }
        if !terminal::peer_flags_ok(arg) {
            return -terminal::EINVAL;
        }
        return if record { peer(end, arg) } else { -EIO };
    }
    if arg < 0x1000 {
        return -EFAULT;
    }
    match req {
        TIOCSPTLCK if end.master => {
            // SAFETY: the caller's int (a fault is the caller's).
            let value = unsafe { (arg as *const i32).read_unaligned() };
            t.locked.store(u32::from(value != 0), Ordering::Release);
        }
        TCGETS => {
            let bytes: [u8; terminal::TERMIOS_BYTES] = load_words(&t.termios);
            // SAFETY: the caller's termios (a fault is the caller's).
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), arg as *mut u8, bytes.len()) };
        }
        TCSETS | TCSETSW | TCSETSF => {
            let mut bytes = [0u8; terminal::TERMIOS_BYTES];
            // SAFETY: the caller's termios.
            unsafe {
                core::ptr::copy_nonoverlapping(arg as *const u8, bytes.as_mut_ptr(), bytes.len())
            };
            store_words(&t.termios, &bytes);
        }
        TIOCGWINSZ => {
            let bytes: [u8; terminal::WINSIZE_BYTES] = load_words(&t.winsize);
            // SAFETY: the caller's winsize.
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), arg as *mut u8, bytes.len()) };
        }
        TIOCSWINSZ => {
            let mut bytes = [0u8; terminal::WINSIZE_BYTES];
            // SAFETY: the caller's winsize.
            unsafe {
                core::ptr::copy_nonoverlapping(arg as *const u8, bytes.as_mut_ptr(), bytes.len())
            };
            store_words(&t.winsize, &bytes);
        }
        _ => return -ENOTTY,
    }
    0
}

/// TIOCGPTPEER: hand out the hidden slave end as a new number; the libOS
/// keeps no slave end afterwards, so a later TIOCGPTPEER fails with EIO.
fn peer(end: End, flags: u64) -> i64 {
    lock();
    // SAFETY: under LOCK.
    let pty = unsafe { &mut (*PTYS.get())[end.index] };
    let s = pty.s;
    pty.s = -1;
    unlock();
    if s < 0 {
        return -EIO;
    }
    let slave = End {
        index: end.index,
        master: false,
        pty: end.pty,
    };
    let new = duplicate_end(s as u64, slave, flags & O_CLOEXEC != 0, true);
    close_hidden(s);
    if !is_error(new) && flags & O_NONBLOCK != 0 {
        svc6(eventfd::NR_FCNTL, new as u64, F_SETFL, O_NONBLOCK, 0, 0, 0);
    }
    new
}

/// Terminal numbers to name in an exec hand-off note: (number, `M`, pad) for
/// each number without close-on-exec (in a vfork child, its own numbers,
/// leaving out a terminal whose hidden numbers it replaced).
pub(super) fn surviving(view: Option<ChildView>, mut each: impl FnMut(i32, i32, i32)) {
    if !any() {
        return;
    }
    let lost = |n: i32| n >= 0 && view.is_some_and(|v| v.lost(n as u64));
    for n in 0..MAX_NUMBER as u64 {
        let shared_number = match view {
            Some(view) => view.resolve(n),
            None => Some(n),
        };
        let Some(end) = shared_number.and_then(end_at) else {
            continue;
        };
        if lost(end.pty.m) || !eventfd::survives_exec(n) {
            continue;
        }
        let s = if end.master && !lost(end.pty.s) && end.pty.s >= 0 {
            Some(end.pty.s)
        } else {
            None
        };
        each(
            n as i32,
            end.pty.m,
            terminal::handoff_pad(end.master, s, MAX_NUMBER as i32),
        );
    }
}

/// Hidden numbers of the terminals, for `f` (close-on-exec around an exec).
pub(super) fn each_hidden(view: Option<ChildView>, mut f: impl FnMut(i32)) {
    if !any() {
        return;
    }
    let lost = |n: i32| view.is_some_and(|v| v.lost(n as u64));
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { *PTYS.get() };
    unlock();
    for pty in table.iter().filter(|p| p.refs != 0) {
        for n in [pty.m, pty.s] {
            if n >= 0 && !lost(n) {
                f(n);
            }
        }
    }
}

/// In an image entered by exec: take over number `r`, an end of the terminal
/// whose page is `m`.
pub(super) fn take_over(r: i32, m: i32, pad: i32) {
    if r < 0 || r as usize >= MAX_NUMBER || m < 0 || m as usize >= MAX_NUMBER {
        return;
    }
    let (master, s) = terminal::handoff_unpad(pad, MAX_NUMBER as i32);
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { &mut *PTYS.get() };
    if let Some(index) = table.iter().position(|p| p.refs != 0 && p.m == m) {
        table[index].refs += 1;
        if let Some(s) = s.filter(|_| table[index].s < 0) {
            table[index].s = s;
            unlock();
            hide_again(s);
        } else {
            unlock();
        }
        publish(r as u64, index, master);
        return;
    }
    unlock();
    let page = super::memory::own_map(PAGE, PROT_RW, MAP_SHARED, m as u64, 0);
    if is_error(page) {
        return;
    }
    // SAFETY: a mapped page of PAGE bytes.
    if unsafe { (page as *const u64).read_volatile() } != TERMINAL_MAGIC {
        super::memory::own_unmap(page as u64, PAGE);
        return;
    }
    let Some(index) = adopt(page as u64, m, s.unwrap_or(-1)) else {
        super::memory::own_unmap(page as u64, PAGE);
        return;
    };
    hide_again(m);
    if let Some(s) = s {
        hide_again(s);
    }
    publish(r as u64, index, master);
}

/// A hidden number carried across exec: close-on-exec again, marked hidden.
fn hide_again(n: i32) {
    svc6(eventfd::NR_FCNTL, n as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0);
    eventfd::mark_hidden(n);
}
