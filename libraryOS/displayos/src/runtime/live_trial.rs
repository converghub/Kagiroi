//! What a sentence goes through while the desktop changes its own version
//! under it. Only in a build with the feature `live-sentence-trial`, which
//! `scripts/kagiroi_live_sentence.py` makes; a product build has none of it.
//!
//! The script writes [`NUMBER`] and [`FAULT`] anew for each version it makes.
//! What happens is noted in memory, with the counter the host reads too, and
//! goes out on the serial line in a pause: writing takes longer than what is
//! measured.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::compositor;
use crate::util::sync::Mutex;
use alloc::string::String;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

/// The version this code is. The one the desktop starts with is 1; every
/// other one says so at the top of the screen.
pub(crate) const NUMBER: u32 = 1;
/// How far this version comes with its first Enter or its first save, and
/// what happens to it there, when it is one with a fault.
const FAULT: Option<(Place, Fault)> = None;

/// How far a key has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // a version uses one of them
pub(crate) enum Place {
    /// Out of the queue; nothing was done with it.
    Taken,
    /// The conversion went on; the page does not know yet.
    Converted,
    /// All is done but the drawing.
    Done,
    /// A save waits in the store; the page does not know yet that it was
    /// taken.
    Asked,
    /// The disk has the save; the store does not know yet.
    Answered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // as above
pub(crate) enum Fault {
    Panics,
    /// Reads where nothing is.
    Reads,
    /// Takes memory until there is none.
    Eats,
    /// Calls itself without end.
    Digs,
    /// A loop of one instruction, one that sleeps between two looks, and a
    /// lock that is never let go.
    Spins,
    Waits,
    Locks,
    /// Only takes long, once: nothing to go back for.
    Lags,
}

/// So long a version takes that only takes long.
const LAG_MS: u64 = 3_000;

/// The notes, and how much of them went out.
static NOTES: Mutex<(String, usize)> = Mutex::new((String::new(), 0));
/// Keys that came in, that were begun, that were done, and that were seen.
static RECEIVED: AtomicU32 = AtomicU32::new(0);
static BEGUN: AtomicU32 = AtomicU32::new(0);
static DONE: AtomicU32 = AtomicU32::new(0);
static SEEN: AtomicU32 = AtomicU32::new(0);
/// The key under way is Enter.
static ENTER: AtomicBool = AtomicBool::new(false);
/// The version that ran the last step, when that step ended, and when the
/// one under way began.
static LAST: AtomicU32 = AtomicU32::new(0);
static ENDED: AtomicU64 = AtomicU64::new(0);
static BEGAN: AtomicU64 = AtomicU64::new(0);
/// Frames after a change of version that are still to be noted.
static FRAMES: AtomicU32 = AtomicU32::new(0);
/// When something last happened that the notes wait for.
static STIR: AtomicU64 = AtomicU64::new(0);
/// Steps, their time together and the longest, without and with new code
/// being read: `[count, sum, longest, when it began]`.
static STEPS: [[AtomicU64; 4]; 2] = [const { [const { AtomicU64::new(0) }; 4] }; 2];
static READING: AtomicBool = AtomicBool::new(false);
/// All of the new code was read; so many keys go by before it comes in.
static UNTIL: AtomicU32 = AtomicU32::new(0);

/// So long nothing happens before notes go out.
const QUIET_MS: u64 = 2_500;
/// Of the notes in one line, and lines in one step.
const PART: usize = 200;
const LINES: usize = 24;

/// The virtual counter, and how fast it goes. The host reads the same one
/// with another start.
fn clock() -> (u64, u64) {
    if kagiroi_rt::aarch64_el0_features() & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK
        == 0
    {
        return (0, 1);
    }
    libos_common::control_retirement_probe::sample_virtual_counter()
        .map_or((0, 1), |clock| (clock.counter, clock.frequency))
}

fn us(ticks: u64, hz: u64) -> u64 {
    ticks.saturating_mul(1_000_000) / hz.max(1)
}

/// Adds one record. `~` ends it, so nothing in it may be one.
fn note(kind: &str, at: u64, more: impl FnOnce(&mut String)) {
    let mut notes = NOTES.lock();
    let _ = write!(notes.0, "{{\"k\":\"{kind}\",\"v\":{NUMBER},\"t\":{at}");
    more(&mut notes.0);
    notes.0.push_str("}~");
}

/// `text` as a JSON string in ASCII.
fn quote(out: &mut String, text: &mut dyn Iterator<Item = char>) {
    out.push('"');
    for ch in text {
        match ch {
            ' '..='}' if ch != '"' && ch != '\\' => out.push(ch),
            _ => {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// The page with the conversion under way, and where the windows are.
fn scene(out: &mut String) {
    out.push_str(",\"page\":");
    crate::ui::memo::trial_state(out, quote);
    const NONE: compositor::WindowSummary = compositor::WindowSummary {
        id: 0,
        title: "",
        rect: crate::ui::window::Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        },
        visible: false,
        focused: false,
        external: false,
    };
    let mut windows = [NONE; 16];
    let count = compositor::window_summaries(&mut windows);
    out.push_str(",\"windows\":[");
    for (index, one) in windows.iter().take(count).enumerate() {
        let _ = write!(
            out,
            "{}[{},{},{},{},{},{},{}]",
            if index == 0 { "" } else { "," },
            one.id,
            one.rect.x,
            one.rect.y,
            one.rect.w,
            one.rect.h,
            u8::from(one.visible),
            u8::from(one.focused)
        );
    }
    out.push(']');
}

/// A step of this version begins.
pub(crate) fn step_begins() {
    let (now, _) = clock();
    BEGAN.store(now, Relaxed);
    let last = LAST.swap(NUMBER, Relaxed);
    if last != NUMBER && last != 0 {
        STIR.store(now, Relaxed);
        FRAMES.store(3, Relaxed);
        note("turn", now, |out| {
            let _ = write!(out, ",\"from\":{last},\"ended\":{}", ENDED.load(Relaxed));
            scene(out);
        });
    }
}

/// A step is over. `asked`: the next one is another version's.
pub(crate) fn step_ends(asked: bool) {
    let (now, hz) = clock();
    let began = BEGAN.load(Relaxed);
    let took = now.saturating_sub(began);
    let reading = READING.load(Relaxed);
    let [count, sum, longest, when] = &STEPS[usize::from(reading)];
    count.fetch_add(1, Relaxed);
    sum.fetch_add(took, Relaxed);
    if longest.fetch_max(took, Relaxed) < took {
        when.store(began, Relaxed);
    }
    if reading || asked {
        STIR.store(now, Relaxed);
    }
    if asked {
        note("asked", now, scene);
    }
    ENDED.store(clock().0, Relaxed);
    if us(now.saturating_sub(STIR.load(Relaxed)), hz) > QUIET_MS * 1000 {
        tell();
    }
}

/// Lets some of the notes out.
fn tell() {
    let mut notes = NOTES.lock();
    let (text, told) = &mut *notes;
    for _ in 0..LINES {
        let Some(part) = text.get(*told..text.len().min(*told + PART)) else {
            return;
        };
        if part.is_empty() {
            return;
        }
        crate::serial_println!("[TRIAL] {told} {part}");
        *told += part.len();
    }
    drop(notes);
    // There is more: do not sleep.
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("live-trial"));
}

/// Of new code so many thousandths were read. When it is all of them the
/// change waits for the next key: the script types straight through it.
pub(crate) fn reads(read: Option<u16>) {
    let reading = read.is_some_and(|read| read < 1000);
    if READING.swap(reading, Relaxed) != reading {
        note(if reading { "reads" } else { "read" }, clock().0, |out| {
            for (name, kind) in [("usual", &STEPS[0]), ("reading", &STEPS[1])] {
                let [count, sum, longest, at] = kind.each_ref().map(|one| one.swap(0, Relaxed));
                let hz = clock().1;
                let _ = write!(
                    out,
                    ",\"{name}\":{{\"steps\":{count},\"us\":{},\"longest_us\":{},\"at\":{at}}}",
                    us(sum, hz),
                    us(longest, hz)
                );
            }
        });
    }
    if read != Some(1000) {
        UNTIL.store(0, Relaxed);
    } else if UNTIL.load(Relaxed) == 0 {
        UNTIL.store(RECEIVED.load(Relaxed) + 1, Relaxed);
        crate::serial_println!("[TRIAL] ready");
    }
}

pub(crate) fn holds() -> bool {
    UNTIL.load(Relaxed) > RECEIVED.load(Relaxed)
}

/// The window has a key.
pub(crate) fn received(key: &KeyEvent) {
    let (now, _) = clock();
    STIR.store(now, Relaxed);
    let number = RECEIVED.fetch_add(1, Relaxed) + 1;
    note("key", now, |out| {
        let _ = write!(out, ",\"n\":{number},\"key\":");
        quote(out, &mut alloc::format!("{key:?}").chars());
    });
}

/// The window begins with a key, for the `first` time or because a version
/// fell with it.
pub(crate) fn begins(key: &KeyEvent, first: bool) {
    BEGUN.fetch_add(u32::from(first), Relaxed);
    ENTER.store(matches!(key, KeyEvent::Enter), Relaxed);
    comes_to(Place::Taken);
}

/// The fault of this version happens here, when it has one.
pub(crate) fn comes_to(place: Place) {
    /// The versions share their statics.
    static CAME: AtomicU32 = AtomicU32::new(0);
    let save = matches!(place, Place::Asked | Place::Answered);
    match FAULT {
        Some((at, fault)) if at == place && (save || ENTER.load(Relaxed)) => {
            if CAME.swap(NUMBER, Relaxed) == NUMBER {
                return;
            }
            let number = BEGUN.load(Relaxed);
            note("fault", clock().0, |out| {
                let _ = write!(
                    out,
                    ",\"n\":{number},\"place\":\"{place:?}\",\"how\":\"{fault:?}\""
                );
            });
            happens(fault);
        }
        _ => {}
    }
}

fn happens(fault: Fault) {
    use core::hint::black_box;
    #[inline(never)]
    #[allow(unconditional_recursion)]
    fn dig(depth: u64) -> u64 {
        let room = black_box([depth; 64]);
        dig(depth + 1) + black_box(room)[depth as usize % 64]
    }
    static LOCK: Mutex<()> = Mutex::new(());
    match fault {
        Fault::Panics => panic!("this version was made to fall"),
        // SAFETY: nothing is there, which is what this is for.
        Fault::Reads => drop(black_box(unsafe { (8 as *const u64).read_volatile() })),
        Fault::Eats => loop {
            core::mem::forget(black_box(alloc::vec::Vec::<u8>::with_capacity(1 << 20)));
        },
        Fault::Digs => drop(black_box(dig(0))),
        Fault::Spins => loop {},
        Fault::Waits => loop {
            kagiroi_rt::wait::wait(kagiroi_rt::WaitSet::TIMER0);
        },
        Fault::Locks => {
            core::mem::forget(LOCK.lock());
            drop(LOCK.lock());
        }
        Fault::Lags => {
            let (from, hz) = clock();
            while us(clock().0.saturating_sub(from), hz) < LAG_MS * 1000 {}
        }
    }
}

/// What became of a save.
pub(crate) fn heard(news: &crate::storage::documents::News) {
    use crate::storage::documents::{Job, News};
    let said = match news {
        News::Saved { version, .. } => alloc::format!("saved {version}"),
        News::Failed {
            job: Job::Write { .. },
            why,
            ..
        } => alloc::format!("failed {why:?}"),
        _ => return,
    };
    note("heard", clock().0, |out| {
        out.push_str(",\"what\":");
        quote(out, &mut said.chars());
    });
}

/// The window is done with the key it began.
pub(crate) fn done() {
    let number = BEGUN.load(Relaxed);
    DONE.store(number, Relaxed);
    note("did", clock().0, |out| {
        let _ = write!(out, ",\"n\":{number}");
        out.push_str(",\"page\":");
        crate::ui::memo::trial_state(out, quote);
    });
    comes_to(Place::Done);
}

/// A frame is on the screen; it took `ticks`.
pub(crate) fn shown(ticks: u64) {
    let (now, hz) = clock();
    let done = DONE.load(Relaxed);
    let new = SEEN.swap(done, Relaxed) != done;
    let after = FRAMES.load(Relaxed);
    if after != 0 {
        FRAMES.store(after - 1, Relaxed);
    }
    if new || after != 0 {
        note("shown", now, |out| {
            let took = us(ticks, hz);
            let _ = write!(out, ",\"n\":{done},\"after\":{after},\"us\":{took}");
        });
    }
}

/// What the state at the top of the screen says instead, of a version that
/// came in while the desktop ran.
pub(crate) fn marked() -> Option<String> {
    (NUMBER != 1).then(|| alloc::format!("第{NUMBER}版で動作中"))
}
