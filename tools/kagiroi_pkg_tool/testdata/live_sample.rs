//! A small program in two versions; `after` is the newer one.
//!
//! `live_core/carry_tests.rs` compiles each version twice: as the ELF whose
//! debug information tells the shapes of its data, and for the machine the
//! tests run on, where the program makes, changes and drops that data.
#![cfg_attr(target_os = "none", no_std, no_main)]
#![allow(dead_code)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell, UnsafeCell};
use core::sync::atomic::{AtomicU32, Ordering};

#[cfg(target_os = "none")]
mod bare {
    struct None;
    unsafe impl core::alloc::GlobalAlloc for None {
        unsafe fn alloc(&self, _: core::alloc::Layout) -> *mut u8 {
            core::ptr::null_mut()
        }
        unsafe fn dealloc(&self, _: *mut u8, _: core::alloc::Layout) {}
    }
    #[global_allocator]
    static NONE: None = None;
    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
        loop {}
    }
}

#[cfg(not(after))]
type Size = u32;
#[cfg(after)]
type Size = u64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    #[cfg(after)]
    New,
    Plain,
    Bright,
}

#[derive(Clone, Debug)]
pub enum Mode {
    Quiet,
    #[cfg(after)]
    Loud {
        times: u8,
    },
    Named(String),
    Pair {
        left: Size,
        right: u32,
    },
}

/// Changed: fields that came, went, moved and grew.
#[derive(Clone, Debug)]
pub struct Window {
    #[cfg(after)]
    pub pace: f32,
    #[cfg(after)]
    pub look: Kind,
    pub title: String,
    pub width: Size,
    #[cfg(not(after))]
    pub old: u64,
    pub mode: Mode,
    #[cfg(after)]
    pub notes: Vec<u8>,
    pub next: Option<Box<Window>>,
}

#[cfg(after)]
kagiroi_pkg_format::live_start!(Window.pace: f32 = 1.5);
#[cfg(after)]
kagiroi_pkg_format::live_start!(Kind = Kind::New);

impl Window {
    fn new(title: &str, width: u32) -> Self {
        Self {
            #[cfg(after)]
            pace: 2.5,
            #[cfg(after)]
            look: Kind::Bright,
            title: title.to_string(),
            width: width.into(),
            #[cfg(not(after))]
            old: 77,
            mode: match width % 3 {
                0 => Mode::Quiet,
                1 => Mode::Named(format!("n{width}")),
                _ => Mode::Pair {
                    left: width.into(),
                    right: 9,
                },
            },
            #[cfg(after)]
            notes: alloc::vec![1, 2, 3],
            next: None,
        }
    }

    fn tell(&self) -> String {
        let mode = match &self.mode {
            Mode::Quiet => "quiet".to_string(),
            #[cfg(after)]
            Mode::Loud { times } => format!("loud{times}"),
            Mode::Named(name) => name.clone(),
            Mode::Pair { left, right } => format!("{left}+{right}"),
        };
        #[cfg(after)]
        let new = format!("({:?} {:?} {:?})", self.pace, self.look, self.notes);
        #[cfg(not(after))]
        let new = format!("({})", self.old);
        let next = self.next.as_ref().map_or(String::new(), |next| {
            format!(">{}", next.tell())
        });
        format!("{}:{}:{mode}{new}{next}", self.title, self.width)
    }
}

pub trait Step {
    fn step(&mut self) -> u32;
    fn said(&self) -> String;
}

/// Behind a table: the newer version counts from another start.
pub struct Walker {
    #[cfg(after)]
    far: u64,
    at: u32,
    trail: Vec<Window>,
}

impl Step for Walker {
    fn step(&mut self) -> u32 {
        self.at += if cfg!(after) { 10 } else { 1 };
        self.at
    }
    fn said(&self) -> String {
        let trail: Vec<String> = self.trail.iter().map(Window::tell).collect();
        format!("walker {} {}", self.at, trail.join(","))
    }
}

pub struct Counter(u32);

impl Step for Counter {
    fn step(&mut self) -> u32 {
        self.0 += if cfg!(after) { 20 } else { 2 };
        self.0
    }
    fn said(&self) -> String {
        format!("counter {}", self.0)
    }
}

pub fn twice(value: u32) -> u32 {
    value * if cfg!(after) { 200 } else { 2 }
}

/// In the constants of its version, where no one can write.
pub struct Rule {
    name: &'static str,
    call: fn(u32) -> u32,
}

static RULES: [Rule; 2] = [
    Rule { name: "none", call: twice },
    Rule { name: "twice", call: twice },
];

pub struct Node {
    window: Window,
    peers: Vec<Rc<RefCell<Node>>>,
}

/// A key made of other keys, so that the nodes of the tree change too.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    row: Size,
    name: String,
}

/// What the main loop holds. All of it lies behind pointers: it stays.
pub struct Held {
    windows: Vec<Window>,
    ring: VecDeque<Window>,
    named: BTreeMap<String, Window>,
    keyed: BTreeMap<Key, u32>,
    shared: Arc<Window>,
    again: Arc<Window>,
    node: Rc<RefCell<Node>>,
    /// Into `windows`, into `node`, and to one no one owns.
    first: &'static Window,
    title: &'static str,
    lost: &'static Window,
    several: &'static [Window],
    steps: Vec<Box<dyn Step>>,
    call: fn(u32) -> u32,
    empty: Vec<Window>,
    text: &'static str,
    rule: &'static Rule,
    plain: Vec<u32>,
}

/// In a static, and larger in the newer version.
pub struct Desk {
    #[cfg(after)]
    colour: u32,
    count: Cell<u32>,
    top: Option<Box<Window>>,
    kind: Kind,
}

pub struct Place<T>(UnsafeCell<T>);
unsafe impl<T> Sync for Place<T> {}

static DESK: Place<Desk> = Place(UnsafeCell::new(Desk {
    #[cfg(after)]
    colour: 0xabcdef,
    count: Cell::new(3),
    top: None,
    kind: Kind::Plain,
}));
static SAME: Place<Option<Window>> = Place(UnsafeCell::new(None));
static COUNT: AtomicU32 = AtomicU32::new(5);
#[cfg(after)]
static FRESH: Place<[u32; 3]> = Place(UnsafeCell::new([0, 8, 0]));

/// Where one build has what the other has elsewhere: statics, functions and
/// tables of methods.
#[repr(C)]
pub struct Map {
    places: [*const (); 4],
    call: fn(u32) -> u32,
    tables: [*const dyn Step; 2],
}
unsafe impl Sync for Map {}

#[unsafe(no_mangle)]
pub static MAP: Map = Map {
    places: [
        &raw const DESK as *const (),
        &raw const SAME as *const (),
        &raw const COUNT as *const (),
        #[cfg(after)]
        {
            &raw const FRESH as *const ()
        },
        #[cfg(not(after))]
        core::ptr::null(),
    ],
    call: twice,
    tables: [
        core::ptr::null::<Walker>() as *const dyn Step,
        core::ptr::null::<Counter>() as *const dyn Step,
    ],
};

fn made() -> Held {
    let mut windows: Vec<Window> = (0..5).map(|n| Window::new(&format!("w{n}"), n)).collect();
    windows.reserve(7);
    windows[1].next = Some(Box::new(Window::new("behind", 40)));
    let mut ring = VecDeque::with_capacity(4);
    for n in 0..4 {
        ring.push_back(Window::new("gone", n));
    }
    ring.pop_front();
    ring.pop_front();
    ring.pop_front();
    // Goes around the end.
    ring.push_back(Window::new("r1", 11));
    ring.push_back(Window::new("r2", 12));
    let shared = Arc::new(Window::new("shared", 50));
    let node = Rc::new(RefCell::new(Node {
        window: Window::new("node", 60),
        peers: Vec::new(),
    }));
    let peer = Rc::new(RefCell::new(Node {
        window: Window::new("peer", 61),
        peers: alloc::vec![node.clone()],
    }));
    node.borrow_mut().peers = alloc::vec![peer.clone(), peer];
    // SAFETY: neither is moved or dropped while `Held` lives.
    let (first, title) = unsafe {
        let held = &raw const node.borrow().window.title;
        (&*(&raw const windows[2]), (*held).as_str())
    };
    // SAFETY: nothing else runs.
    let desk = unsafe { &mut *DESK.0.get() };
    desk.count.set(30);
    desk.top = Some(Box::new(Window::new("top", 70)));
    desk.kind = Kind::Bright;
    unsafe { *SAME.0.get() = Some(Window::new("same", 71)) };
    COUNT.store(55, Ordering::Relaxed);
    Held {
        windows,
        ring,
        named: (0..300)
            .map(|n| (format!("k{n:03}"), Window::new("m", n)))
            .collect(),
        keyed: (0..90)
            .map(|n| {
                let name = format!("{n}");
                (Key { row: (n % 7).into(), name }, n)
            })
            .collect(),
        again: shared.clone(),
        shared,
        node,
        first,
        title,
        lost: Box::leak(Box::new(Window::new("lost", 80))),
        several: Box::leak(
            alloc::vec![Window::new("s0", 81), Window::new("s1", 82)].into_boxed_slice(),
        ),
        steps: alloc::vec![
            Box::new(Counter(100)) as Box<dyn Step>,
            Box::new(Walker {
                #[cfg(after)]
                far: 0,
                at: 200,
                trail: alloc::vec![Window::new("t", 90)],
            }),
        ],
        call: twice,
        empty: Vec::new(),
        text: "plain text",
        rule: &RULES[1],
        plain: alloc::vec![1, 2, 3],
    }
}

fn told(held: &Held) -> String {
    let mut out = String::new();
    let mut line = |name: &str, text: String| {
        out.push_str(name);
        out.push(' ');
        out.push_str(&text);
        out.push('\n');
    };
    let all = |of: &mut dyn Iterator<Item = &Window>| {
        of.map(Window::tell).collect::<Vec<_>>().join(" ")
    };
    line("windows", all(&mut held.windows.iter()));
    line("room", held.windows.capacity().to_string());
    line("ring", all(&mut held.ring.iter()));
    let named = held.named.iter().map(|(key, one)| format!("{key}={}", one.tell()));
    line("named", named.collect::<Vec<_>>().join(" "));
    let keyed = held.keyed.iter().map(|(key, one)| format!("{}/{}={one}", key.row, key.name));
    line("keyed", keyed.collect::<Vec<_>>().join(" "));
    line("shared", held.shared.tell());
    line("one", Arc::ptr_eq(&held.shared, &held.again).to_string());
    line("owners", Arc::strong_count(&held.shared).to_string());
    let node = held.node.borrow();
    line("node", node.window.tell());
    line("peers", all(&mut node.peers.iter().map(|one| unsafe { &(*one.as_ptr()).window })));
    line("circle", Rc::ptr_eq(&node.peers[0].borrow().peers[0], &held.node).to_string());
    line("first", core::ptr::eq(held.first, &held.windows[2]).to_string());
    line("title", held.title.to_string());
    line("lost", held.lost.tell());
    line("several", all(&mut held.several.iter()));
    line("steps", held.steps.iter().map(|one| one.said()).collect::<Vec<_>>().join(" "));
    line("call", (held.call)(3).to_string());
    line("empty", held.empty.len().to_string());
    line("text", held.text.to_string());
    line("rule", format!("{} {}", held.rule.name, (held.rule.call)(4)));
    line("plain", format!("{:?}", held.plain));
    // SAFETY: nothing else runs.
    let desk = unsafe { &*DESK.0.get() };
    let top = desk.top.as_ref().map_or(String::new(), |top| top.tell());
    line("desk", format!("{} {top} {:?}", desk.count.get(), desk.kind));
    #[cfg(after)]
    line("colour", format!("{:x} {:?}", desk.colour, unsafe { *FRESH.0.get() }));
    let same = unsafe { &*SAME.0.get() }.as_ref();
    line("same", same.map_or(String::new(), Window::tell));
    line("count", COUNT.load(Ordering::Relaxed).to_string());
    out
}

/// Changes everything the way a running program would.
fn work(held: &mut Held) {
    for n in 0..20 {
        held.windows.push(Window::new("more", n));
        held.ring.push_back(Window::new("more", n));
        held.named.insert(format!("k{:03}x", n * 13), Window::new("in", n));
        held.named.remove(&format!("k{:03}", n * 11));
        held.keyed.remove(&Key { row: (n % 7).into(), name: format!("{n}") });
        held.empty.push(Window::new("e", n));
    }
    held.first = Box::leak(Box::new(held.windows[2].clone()));
    held.ring.pop_front();
    held.windows[0].mode = Mode::Named("changed".to_string());
    #[cfg(after)]
    {
        held.windows[1].mode = Mode::Loud { times: 3 };
        held.windows[3].width = 1 << 40;
        held.windows[4].look = Kind::New;
        unsafe { (*FRESH.0.get())[0] = 99 };
    }
    for one in &mut held.steps {
        one.step();
    }
    COUNT.fetch_add(1, Ordering::Relaxed);
}

/// 0 makes the data, 1 tells it into `out`, 2 works with it, 3 drops it.
///
/// # Safety
///
/// `held` is what 0 gave, in the shape of this version, and `out` has `room`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_turn_v1(
    task: u32,
    held: *mut Held,
    out: *mut u8,
    room: usize,
) -> usize {
    match task {
        0 => return Box::into_raw(Box::new(made())) as usize,
        1 => {
            let text = told(unsafe { &*held });
            assert!(text.len() <= room);
            unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len()) };
            return text.len();
        }
        2 => work(unsafe { &mut *held }),
        3 => {
            let held = unsafe { Box::from_raw(held) };
            // The circle would keep itself.
            let peers = core::mem::take(&mut held.node.borrow_mut().peers);
            drop(peers);
            drop(held);
            let desk = unsafe { &mut *DESK.0.get() };
            desk.top = None;
            unsafe { *SAME.0.get() = None };
        }
        _ => return &raw const MAP as usize,
    }
    0
}
