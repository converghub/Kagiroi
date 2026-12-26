//! tree-view（木）: the files of the source in their folders, opened and
//! closed with the keys. The row the keys are on is washed and slides to
//! the next; → opens a folder (its rows come up one after another and the
//! rows under it move down to make room) or goes into it, ← closes it (its
//! rows fold back into it) or goes up to the folder it is in. Enter opens
//! a file. A folder this guest cannot read says so instead of opening.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, RISE_PX, SHOW_MS, STAGGER_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::motion::{progress, stagger};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::dropdown_menu::Slide;
use super::popover::{self, draw_keys, key_rects};

/// A node: its name, how deep it is, the folder it is in, and which
/// folder it is (its bit among the folders), when it is one.
struct Node {
    name: &'static str,
    depth: u8,
    parent: Option<usize>,
    folder: Option<u8>,
}

const fn file(name: &'static str, depth: u8, parent: usize) -> Node {
    Node {
        name,
        depth,
        parent: Some(parent),
        folder: None,
    }
}

const fn dir(name: &'static str, depth: u8, parent: Option<usize>, bit: u8) -> Node {
    Node {
        name,
        depth,
        parent,
        folder: Some(bit),
    }
}

const NODES: [Node; 13] = [
    dir("kagiroi", 0, None, 0),
    dir("kernel", 1, Some(0), 1),
    dir("libraryOS", 1, Some(0), 2),
    dir("displayos", 2, Some(2), 3),
    dir("src", 3, Some(3), 4),
    file("lib.rs", 4, 4),
    file("main.rs", 4, 4),
    file("Cargo.toml", 3, 3),
    dir("linux_compat", 2, Some(2), 5),
    file("mod.rs", 3, 8),
    dir("xtask", 1, Some(0), 6),
    file("main.rs", 2, 10),
    file("README.md", 1, 0),
];

/// The folder this guest cannot read.
const UNREADABLE: usize = 1;

/// The folders open as the sample starts: the top, libraryOS, displayos.
const START_OPEN: u8 = 0b0000_1101;

/// True when node `n` shows with the folders in `open` open.
fn shows(open: u8, n: usize) -> bool {
    let mut at = NODES[n].parent;
    while let Some(p) = at {
        match NODES[p].folder {
            Some(bit) if open & (1 << bit) == 0 => return false,
            _ => {}
        }
        at = NODES[p].parent;
    }
    true
}

/// The rows that show, in order.
fn rows(open: u8) -> ([usize; NODES.len()], usize) {
    let mut out = [0; NODES.len()];
    let mut n = 0;
    for k in 0..NODES.len() {
        if shows(open, k) {
            out[n] = k;
            n += 1;
        }
    }
    (out, n)
}

fn row_of(open: u8, node: usize) -> Option<usize> {
    let (list, n) = rows(open);
    list[..n].iter().position(|k| *k == node)
}

fn is_open(open: u8, node: usize) -> bool {
    NODES[node].folder.is_some_and(|bit| open & (1 << bit) != 0)
}

/// The path of node `n`, from the top.
fn path(n: usize) -> super::super::super::format::ShellText {
    let mut chain = [0usize; 6];
    let mut len = 0;
    let mut at = Some(n);
    while let Some(k) = at {
        if len < chain.len() {
            chain[len] = k;
            len += 1;
        }
        at = NODES[k].parent;
    }
    let mut out = super::super::super::format::ShellText::EMPTY;
    for (i, k) in chain[..len].iter().rev().skip(1).enumerate() {
        if i > 0 {
            let _ = core::fmt::Write::write_str(&mut out, "/");
        }
        let _ = core::fmt::Write::write_str(&mut out, NODES[*k].name);
    }
    out
}

const KEYS: [&str; 5] = ["↑", "↓", "←", "→", "Enter"];

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 280))
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 21)
}

fn list_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: row_h(th) * 10 + scaled(th, 8),
    }
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, at: f32) -> ShellRect {
    let l = list_rect(th, r);
    ShellRect {
        x: l.x + scaled(th, 4),
        y: l.y + scaled(th, 4) + libm::roundf(row_h(th) as f32 * at) as i32,
        w: l.w - scaled(th, 8),
        h: row_h(th),
    }
}

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 5] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// The sample's value: the open folders and the node the keys are on;
/// `was` keeps the folders open before the last change and where the wash
/// was drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    open: u8,
    active: usize,
}

impl Value {
    const fn of(v: u16) -> Self {
        if v & 0x8000 == 0 {
            return Self {
                open: START_OPEN,
                active: 4,
            };
        }
        Self {
            open: (v & 0x7F) as u8,
            active: ((v >> 7) & 15) as usize,
        }
    }

    const fn packed(self) -> u16 {
        0x8000 | self.open as u16 | ((self.active as u16) << 7)
    }
}

const fn was_of(open: u8, wash: u16) -> u16 {
    0x8000 | (open as u16 & 0x7F) | ((wash & 0xFF) << 7)
}

struct Shown {
    value: Value,
    was_open: u8,
    slide: Slide,
    changed_ms: u64,
    /// A file opened, or a folder that could not be: since when.
    outcome: Option<(usize, bool, u64)>,
    hover: Option<usize>,
}

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    let since = if clock == 0 { REST } else { look.since_ms };
    if look.trying {
        let value = Value::of(look.value);
        let was_open = if look.was & 0x8000 != 0 {
            (look.was & 0x7F) as u8
        } else {
            value.open
        };
        let wash_from = if look.was & 0x8000 != 0 {
            Slide::unpacked((look.was >> 7) & 0xFF)
        } else {
            None
        };
        let changed = if clock == 0 {
            REST
        } else {
            look.value_since_ms
        };
        let outcome = match look.state {
            ShellPartStateV1::Done => Some((value.active, true, since)),
            ShellPartStateV1::Failed => Some((UNREADABLE, false, since)),
            _ => None,
        };
        let row = row_of(value.open, value.active).unwrap_or(0);
        return Shown {
            value,
            was_open,
            slide: Slide {
                from: wash_from,
                to: Some(row),
                since_ms: changed,
            },
            changed_ms: changed,
            outcome,
            hover: None,
        };
    }
    let start = Value::of(0);
    let base = Shown {
        value: start,
        was_open: start.open,
        slide: Slide {
            from: None,
            to: row_of(start.open, start.active),
            since_ms: REST,
        },
        changed_ms: REST,
        outcome: None,
        hover: None,
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            hover: Some(7),
            ..base
        },
        // src opens: its files come up, the rows under it move down.
        ShellPartStateV1::Running => {
            let open = START_OPEN | 1 << 4;
            Shown {
                value: Value { open, active: 4 },
                was_open: START_OPEN,
                changed_ms: since,
                ..base
            }
        }
        // A file is opened.
        ShellPartStateV1::Done => {
            let open = START_OPEN | 1 << 4;
            Shown {
                value: Value { open, active: 5 },
                was_open: open,
                slide: Slide {
                    from: None,
                    to: row_of(open, 5),
                    since_ms: REST,
                },
                outcome: Some((5, true, since)),
                ..base
            }
        }
        // kernel cannot be read here.
        ShellPartStateV1::Failed => Shown {
            value: Value {
                open: START_OPEN,
                active: UNREADABLE,
            },
            slide: Slide {
                from: None,
                to: row_of(START_OPEN, UNREADABLE),
                since_ms: REST,
            },
            outcome: Some((UNREADABLE, false, since)),
            ..base
        },
        _ => base,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        draw_inside(surface, super::popover::with_keys(&th, r, look), look)
    });
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let l = list_rect(&th, r);
    paint::fill_round_rect(surface, l, th.radius(), th.card, th.card_alpha);
    paint::stroke_round_rect(surface, l, th.radius(), th.line, th.line_alpha.max(30));
    let t = if s.changed_ms == REST {
        1.0
    } else {
        ease_out(progress(s.changed_ms, MOVE_MS))
    };
    let opened_now = s.value.open & !s.was_open;
    let closed_now = s.was_open & !s.value.open;
    // The wash, under the rows.
    if let Some(at) = s.slide.at() {
        // While rows move, the wash goes with the row it is on.
        let at = if t < 1.0 {
            row_of(s.value.open, s.value.active).map_or(at, |r| r as f32)
        } else {
            at
        };
        widgets::chosen_row(surface, row_rect(&th, r, at), look.live, Touch::Rest);
    }
    let clip = kit::grown(l, -1);
    popover::clipped(surface, clip, |surface| {
        for k in 0..NODES.len() {
            let now = shows(s.value.open, k);
            let before = shows(s.was_open, k);
            if !now && !before {
                continue;
            }
            let row_now = row_of(s.value.open, k);
            let row_was = row_of(s.was_open, k);
            let (at, strength) = match (row_was, row_now) {
                (Some(w), Some(n)) => (w as f32 + (n as f32 - w as f32) * t, 1.0),
                // It comes up out of the folder that opened, one after
                // another.
                (None, Some(n)) => {
                    let order = (0..k)
                        .filter(|j| !shows(s.was_open, *j) && shows(s.value.open, *j))
                        .count();
                    let p = if s.changed_ms == REST {
                        1.0
                    } else {
                        ease_out(stagger::stagger(s.changed_ms, order, STAGGER_MS, SHOW_MS))
                    };
                    let (dy, a) = stagger::rise(p, RISE_PX * th.font_scale as f32 / 100.0);
                    (n as f32 + dy / row_h(&th) as f32, a)
                }
                // It folds back into its folder and fades.
                (Some(w), None) => {
                    let parent = NODES[k].parent.and_then(|p| row_of(s.value.open, p));
                    let to = parent.map_or(w as f32, |p| p as f32);
                    (w as f32 + (to - w as f32) * t, 1.0 - t)
                }
                (None, None) => continue,
            };
            if strength <= 0.0 {
                continue;
            }
            draw_node(
                surface,
                row_rect(&th, r, at),
                k,
                &s,
                strength,
                opened_now | closed_now,
                t,
            );
        }
    });
    // What came of Enter, or of → on what cannot be read.
    let line_cy = l.bottom() + scaled(&th, 16);
    if let Some((node, ok, since)) = s.outcome {
        let words = if ok {
            super::super::super::format::text(format_args!("{} を開きました", path(node).as_str()))
        } else {
            super::super::super::format::plain(
                "kernel は読めません。このゲストの名前空間にありません",
            )
        };
        let mut moment = *look;
        moment.since_ms = since;
        let drawn = if since == REST {
            1.0
        } else {
            kit::mark_drawn(&moment)
        };
        popover::result_line(
            surface,
            ShellRect {
                x: r.x,
                y: line_cy - scaled(&th, 10),
                w: r.w,
                h: scaled(&th, 20),
            },
            r.x + scaled(&th, 4),
            line_cy,
            (words.as_str(), if ok { th.ink_soft } else { th.attention }),
            None,
            Some((
                if ok {
                    kit::Mark::Check
                } else {
                    kit::Mark::Cross
                },
                drawn,
            )),
            since,
            look.ground,
        );
    }
    let live = look.trying;
    let k = |i: u8| live.then_some(i);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[k(0), k(1), k(2), k(3), k(4)],
    );
}

/// One row: the folder's chevron, turning as it opens or closes, and the
/// name.
#[allow(clippy::too_many_arguments)]
fn draw_node(
    surface: &mut Surface<'_>,
    row: ShellRect,
    k: usize,
    s: &Shown,
    strength: f32,
    toggled: u8,
    t: f32,
) {
    let th = surface.th;
    let node = &NODES[k];
    if s.hover == Some(k) {
        paint::fill_round_rect(surface, row, 6, th.line, Touch::Hover.wash());
    }
    let indent = scaled(&th, 14) * i32::from(node.depth);
    let x = row.x + scaled(&th, 8) + indent;
    let cy = row.y + row.h / 2;
    let ground = th.card;
    let unreadable = k == UNREADABLE;
    if let Some(bit) = node.folder {
        // The chevron points right when shut and down when open.
        let open = s.value.open & (1 << bit) != 0;
        let turning = toggled & (1 << bit) != 0;
        let a = if turning {
            if open { t } else { 1.0 - t }
        } else if open {
            1.0
        } else {
            0.0
        };
        let angle = a * core::f32::consts::FRAC_PI_2;
        let (sin, cos) = (libm::sinf(angle), libm::cosf(angle));
        let d = scaled(&th, 3) as f32;
        let (cx, cyf) = ((x + scaled(&th, 4)) as f32, cy as f32);
        // The two strokes of ">" turned by `angle`.
        let point = |px: f32, py: f32| (cx + px * cos - py * sin, cyf + px * sin + py * cos);
        let color = kit::faded(
            ground,
            if unreadable { th.ink_dim } else { th.ink_soft },
            strength,
        );
        paint::line(
            surface,
            point(-d * 0.6, -d),
            point(d * 0.6, 0.0),
            1.3,
            color,
            255,
        );
        paint::line(
            surface,
            point(d * 0.6, 0.0),
            point(-d * 0.6, d),
            1.3,
            color,
            255,
        );
    }
    let chosen =
        row_of(s.value.open, s.value.active) == row_of(s.value.open, k) && s.value.active == k;
    let ink = if unreadable {
        th.ink_dim
    } else if chosen {
        th.ink
    } else if node.folder.is_some() {
        th.ink
    } else {
        th.ink_soft
    };
    let name = if node.folder.is_some() {
        super::super::super::format::text(format_args!("{}/", node.name))
    } else {
        super::super::super::format::plain(node.name)
    };
    let _ = paint::text(
        surface,
        x + scaled(&th, 14),
        th.text_top(cy, 12),
        kit::digits(th.text(12, kit::faded(ground, ink, strength))),
        name.as_str(),
        row.right() - x - scaled(&th, 20),
    );
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let rows_moving = s.changed_ms != REST
        && s.changed_ms < MOVE_MS.max(stagger::stagger_total(4, STAGGER_MS, SHOW_MS));
    let done = s
        .outcome
        .is_some_and(|(_, _, since)| since != REST && since < kit::MARK_MS.max(MOVE_MS));
    if look.trying {
        return rows_moving || s.slide.moving() || done;
    }
    match look.state {
        ShellPartStateV1::Running => rows_moving,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => done,
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = tried.state;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    for k in keys_at(th, r) {
        out.push(k);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = Value::of(tried.value);
    let (list, n) = rows(value.open);
    let row = row_of(value.open, value.active).unwrap_or(0);
    let wash_now = {
        let look = try_look(tried, now_ms);
        let s = shown(&look);
        s.slide.at()
    };
    let to = |next: Value, open_was: u8, state: ShellPartStateV1| ShellPartsTryV1 {
        value: next.packed(),
        was: was_of(open_was, Slide::packed(wash_now)),
        changed_ms: now_ms,
        state,
        from: Some(tried.state),
        at_ms: now_ms,
        ..*tried
    };
    let moved = |row: usize| {
        to(
            Value {
                active: list[row],
                ..value
            },
            value.open,
            ShellPartStateV1::Idle,
        )
    };
    let node = &NODES[value.active];
    let toggle = |open: bool| {
        let bit = node.folder.unwrap_or(0);
        let next = if open {
            value.open | (1 << bit)
        } else {
            value.open & !(1 << bit)
        };
        to(
            Value {
                open: next,
                ..value
            },
            value.open,
            if open {
                ShellPartStateV1::Running
            } else {
                ShellPartStateV1::Idle
            },
        )
    };
    Some(match control {
        0 => moved(row.saturating_sub(1)),
        1 => moved((row + 1).min(n - 1)),
        2 => {
            if is_open(value.open, value.active) {
                toggle(false)
            } else {
                let parent = node.parent?;
                to(
                    Value {
                        active: parent,
                        ..value
                    },
                    value.open,
                    ShellPartStateV1::Idle,
                )
            }
        }
        3 | 4 if node.folder.is_some() && value.active == UNREADABLE => ShellPartsTryV1 {
            state: ShellPartStateV1::Failed,
            from: Some(tried.state),
            at_ms: now_ms,
            ..*tried
        },
        3 => {
            if node.folder.is_none() {
                return None;
            }
            if is_open(value.open, value.active) {
                moved((row + 1).min(n - 1))
            } else {
                toggle(true)
            }
        }
        4 if node.folder.is_some() => toggle(!is_open(value.open, value.active)),
        4 => ShellPartsTryV1 {
            state: ShellPartStateV1::Done,
            from: Some(tried.state),
            at_ms: now_ms,
            ..*tried
        },
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "tree-view",
    group: ShellPartGroupV1::Overlay,
    name: "木",
    role: "ソースのファイルをフォルダーの木で見せ、キーで開閉して移る。→ で開くと中の行が順に現れて下の行が場所を空け、← で閉じると行がフォルダーへたたまれる。読めないフォルダーは開かずに理由を示す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 1_200,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
