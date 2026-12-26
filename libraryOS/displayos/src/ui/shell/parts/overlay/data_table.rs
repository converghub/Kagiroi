//! data-table（表）: the packages in the store, a hundred and twenty of
//! them, in columns. Only the rows in view are drawn. A column's head
//! sorts by it, and again the other way: the rows in view move to their
//! new places and the others come in where they stand. The keys move the
//! row they are on, and the view follows it on; a row is chosen with its
//! mark drawn stroke by stroke, and the foot counts what is chosen. The
//! edge of the name's column gives it more room or less.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::motion::{progress, spring::Spring};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::filter_menu::tick_box;
use super::popover::{self, draw_keys, key_rects};

// ---- the rows ---------------------------------------------------------------------

const BASES: [&str; 40] = [
    "coreutils",
    "grep",
    "sed",
    "findutils",
    "diffutils",
    "patch",
    "libattr1",
    "libacl1",
    "libc6",
    "libgcc-s1",
    "libstdc++6",
    "zlib1g",
    "libssl3",
    "ca-certificates",
    "curl",
    "git",
    "ripgrep",
    "fd-find",
    "bat",
    "jq",
    "python3",
    "nodejs",
    "chromium",
    "fonts-noto-cjk",
    "libgtk-3-0",
    "libnss3",
    "libx11-6",
    "libxkbcommon0",
    "mesa",
    "libdrm2",
    "claude-code",
    "codex",
    "tar",
    "gzip",
    "xz-utils",
    "bzip2",
    "less",
    "procps",
    "iproute2",
    "dbus",
];
const SUFFIXES: [&str; 3] = ["", "-doc", "-dbgsym"];

/// How many rows the table has.
const ROWS: usize = BASES.len() * SUFFIXES.len();
/// How many rows show at once.
const VIEW: usize = 8;

/// Row `id`'s name, version, size in KiB and generation.
fn name(id: usize) -> super::super::super::format::ShellText {
    super::super::super::format::text(format_args!(
        "{}{}",
        BASES[id % BASES.len()],
        SUFFIXES[id / BASES.len()]
    ))
}

fn version(id: usize) -> super::super::super::format::ShellText {
    let h = (id * 2_654_435_761) >> 7;
    super::super::super::format::text(format_args!(
        "{}.{}.{}",
        1 + h % 13,
        (h >> 4) % 20,
        (h >> 9) % 10
    ))
}

fn size_kib(id: usize) -> u32 {
    let base = [320u32, 1_200, 96, 4_800, 18][id / BASES.len() * 2 % 5];
    base + ((id as u32 * 7_919) % 2_400)
}

fn generation(id: usize) -> u32 {
    30 + (id as u32 * 13) % 14
}

/// Which column the rows are sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sort {
    Name,
    Size,
    Gen,
}

/// The rows in order by `sort`, the other way when `desc`.
fn order(sort: Sort, desc: bool) -> [u8; ROWS] {
    let mut out: [u8; ROWS] = core::array::from_fn(|i| i as u8);
    out.sort_unstable_by(|a, b| {
        let (a, b) = (usize::from(*a), usize::from(*b));
        let o = match sort {
            Sort::Name => name(a).as_str().cmp(name(b).as_str()),
            Sort::Size => size_kib(a).cmp(&size_kib(b)),
            Sort::Gen => generation(a).cmp(&generation(b)),
        }
        .then(a.cmp(&b));
        if desc { o.reverse() } else { o }
    });
    out
}

// ---- the sample ---------------------------------------------------------------------

/// The sample's value: the sort, the name column's width, the row the
/// keys are on and the first row in view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    sort: Sort,
    desc: bool,
    wide: bool,
    /// The place of the row the keys are on, in the order.
    active: usize,
}

impl Value {
    const START: Self = Self {
        sort: Sort::Name,
        desc: false,
        wide: false,
        active: 0,
    };

    fn of(v: u16) -> Self {
        if v & 0x8000 == 0 {
            return Self::START;
        }
        Self {
            sort: match v & 3 {
                1 => Sort::Size,
                2 => Sort::Gen,
                _ => Sort::Name,
            },
            desc: v & 4 != 0,
            wide: v & 8 != 0,
            active: usize::from((v >> 4) & 0x7F).min(ROWS - 1),
        }
    }

    fn packed(self) -> u16 {
        0x8000
            | match self.sort {
                Sort::Name => 0,
                Sort::Size => 1,
                Sort::Gen => 2,
            }
            | if self.desc { 4 } else { 0 }
            | if self.wide { 8 } else { 0 }
            | ((self.active as u16 & 0x7F) << 4)
    }
}

/// `was`: the sort before the last change, the first row in view then,
/// and where the wash was in view (in halves of a row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Was {
    sort: Sort,
    desc: bool,
    first: usize,
    /// Where the wash was in view, in sixteenths of a row.
    wash: u16,
}

impl Was {
    fn of(v: u16) -> Option<Self> {
        if v & 0x8000 == 0 {
            return None;
        }
        Some(Self {
            sort: match v & 3 {
                1 => Sort::Size,
                2 => Sort::Gen,
                _ => Sort::Name,
            },
            desc: v & 4 != 0,
            first: usize::from((v >> 3) & 0x7F),
            wash: (v >> 10) & 0x1F,
        })
    }

    fn packed(self) -> u16 {
        0x8000
            | match self.sort {
                Sort::Name => 0,
                Sort::Size => 1,
                Sort::Gen => 2,
            }
            | if self.desc { 4 } else { 0 }
            | ((self.first as u16 & 0x7F) << 3)
            | ((self.wash & 0x1F) << 10)
    }
}

/// The first row in view for the row the keys are on, from the first in
/// view before: as little moved as keeps it in view.
fn first_for(active: usize, before: usize) -> usize {
    before
        .clamp(active.saturating_sub(VIEW - 1), active)
        .min(ROWS - VIEW)
}

/// The chosen rows: one bit a row, kept in the sample's spring (24 bits in
/// each of its three numbers, the rest in its time).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chosen([u32; 4]);

impl Chosen {
    fn has(&self, id: usize) -> bool {
        self.0[id / 32] & (1 << (id % 32)) != 0
    }

    fn toggled(mut self, id: usize) -> Self {
        self.0[id / 32] ^= 1 << (id % 32);
        self
    }

    fn count(&self) -> u32 {
        self.0.iter().map(|w| w.count_ones()).sum()
    }

    /// As 120 bits: 24, 24, 24 and 48.
    fn bits(&self, at: usize) -> bool {
        self.has(at)
    }

    fn from_parts(a: u32, b: u32, c: u32, d: u64) -> Self {
        let mut out = Self([0; 4]);
        for id in 0..ROWS {
            let on = match id {
                0..=23 => a >> id & 1,
                24..=47 => b >> (id - 24) & 1,
                48..=71 => c >> (id - 48) & 1,
                _ => (d >> (id - 72) & 1) as u32,
            };
            if on != 0 {
                out.0[id / 32] |= 1 << (id % 32);
            }
        }
        out
    }

    fn parts(&self) -> (u32, u32, u32, u64) {
        let (mut a, mut b, mut c, mut d) = (0u32, 0u32, 0u32, 0u64);
        for id in 0..ROWS {
            if self.bits(id) {
                match id {
                    0..=23 => a |= 1 << id,
                    24..=47 => b |= 1 << (id - 24),
                    48..=71 => c |= 1 << (id - 48),
                    _ => d |= 1 << (id - 72),
                }
            }
        }
        (a, b, c, d)
    }

    fn of_look(spring: Spring) -> Self {
        Self::from_parts(
            spring.from as u32,
            spring.speed as u32,
            spring.to as u32,
            spring.at_ms,
        )
    }
}

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 392), scaled(th, 266))
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

/// The columns' left ends: the mark, the name, the version, the size and
/// the generation, with the name `wide` (0.0 to 1.0) of the way to wide.
fn columns(th: &ShellThemeV1, r: ShellRect, wide: f32) -> [i32; 6] {
    let name_w = scaled(th, 120) + libm::roundf(scaled(th, 40) as f32 * wide) as i32;
    let x0 = r.x + scaled(th, 6);
    let x1 = x0 + scaled(th, 24);
    let x2 = x1 + name_w;
    let x3 = x2 + scaled(th, 70);
    let x4 = x3 + scaled(th, 74);
    [x0, x1, x2, x3, x4, r.right() - scaled(th, 6)]
}

fn head(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: scaled(th, 26),
        ..r
    }
}

fn body(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        y: head(th, r).bottom(),
        h: row_h(th) * VIEW as i32,
        ..r
    }
}

/// The heads that sort, and the edge of the name's column.
fn head_rects(th: &ShellThemeV1, r: ShellRect, wide: f32) -> [ShellRect; 4] {
    let c = columns(th, r, wide);
    let h = head(th, r);
    let cell = |x0: i32, x1: i32| ShellRect {
        x: x0,
        y: h.y + 2,
        w: x1 - x0 - scaled(th, 6),
        h: h.h - 4,
    };
    [
        cell(c[1], c[2]),
        cell(c[3], c[4]),
        cell(c[4], c[5] + scaled(th, 6)),
        ShellRect {
            x: c[2] - scaled(th, 6),
            y: h.y + 2,
            w: scaled(th, 8),
            h: h.h - 4,
        },
    ]
}

const KEYS: [&str; 4] = ["↑", "↓", "Space", "PgDn"];

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 4] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

struct Shown {
    value: Value,
    was: Option<Was>,
    chosen: Chosen,
    /// How long ago the sort, the row or the view changed.
    changed_ms: u64,
    /// The row last chosen, and since when, for its mark.
    ticked: Option<(usize, u64)>,
    wide: f32,
}

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    let since = if clock == 0 { REST } else { look.since_ms };
    if look.trying {
        let value = Value::of(look.value);
        // The width turns since the state began (the sample's state is its
        // width: Running wide, Idle narrow).
        let to = if value.wide { 1.0 } else { 0.0 };
        let t = if since == REST {
            1.0
        } else {
            ease_out(progress(since, MOVE_MS))
        };
        let from = if look.from.is_some() { 1.0 - to } else { to };
        let wide = from + (to - from) * t;
        // A row was just chosen or let go: its mark is drawn or goes.
        let ticked = (look.from == Some(ShellPartStateV1::Done)).then(|| {
            (
                usize::from(order(value.sort, value.desc)[value.active]),
                if clock == 0 {
                    REST
                } else {
                    look.value_since_ms
                },
            )
        });
        return Shown {
            value,
            was: Was::of(look.was),
            chosen: Chosen::of_look(look.spring),
            changed_ms: if clock == 0 {
                REST
            } else {
                look.value_since_ms
            },
            ticked,
            wide: wide.clamp(0.0, 1.0),
        };
    }
    let base = Shown {
        value: Value::START,
        was: None,
        chosen: Chosen([0; 4]),
        changed_ms: REST,
        ticked: None,
        wide: 0.0,
    };
    let by_size = order(Sort::Size, true);
    match look.state {
        // Sorted by size, the largest first: the rows find their places.
        ShellPartStateV1::Running => Shown {
            value: Value {
                sort: Sort::Size,
                desc: true,
                ..Value::START
            },
            was: Some(Was {
                sort: Sort::Name,
                desc: false,
                first: 0,
                wash: 0,
            }),
            changed_ms: since,
            ..base
        },
        // Two rows chosen: the second's mark is drawn.
        ShellPartStateV1::Done => {
            let a = usize::from(by_size[1]);
            let b = usize::from(by_size[2]);
            Shown {
                value: Value {
                    sort: Sort::Size,
                    desc: true,
                    active: 2,
                    ..Value::START
                },
                chosen: Chosen([0; 4]).toggled(a).toggled(b),
                ticked: Some((b, since)),
                ..base
            }
        }
        ShellPartStateV1::Hover => Shown {
            wide: look.out(0, MOVE_MS),
            value: Value {
                wide: true,
                ..Value::START
            },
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
    let v = s.value;
    let now_order = order(v.sort, v.desc);
    let first = first_for(v.active, s.was.map_or(0, |w| w.first));
    let t = if s.changed_ms == REST {
        1.0
    } else {
        ease_out(progress(s.changed_ms, MOVE_MS))
    };
    let was_first = s.was.map_or(first, |w| w.first);
    let sorted_anew = s.was.is_some_and(|w| w.sort != v.sort || w.desc != v.desc);
    let view_at = if sorted_anew {
        first as f32
    } else {
        was_first as f32 + (first as f32 - was_first as f32) * t
    };
    let b = body(&th, r);
    let h = head(&th, r);
    paint::fill_round_rect(
        surface,
        ShellRect { h: h.h + b.h, ..r },
        th.radius(),
        th.card,
        th.card_alpha,
    );
    let c = columns(&th, r, s.wide);
    // The heads: the one sorted by says which way.
    let heads = head_rects(&th, r, s.wide);
    let titles = ["名前", "大きさ", "世代"];
    let sorts = [Sort::Name, Sort::Size, Sort::Gen];
    for k in 0..3 {
        let hr = heads[k];
        let touch = if look.trying {
            look.touch_of(k as u8)
        } else {
            Touch::Rest
        };
        if touch != Touch::Rest {
            paint::fill_round_rect(surface, hr, 5, th.line, touch.wash());
        }
        let on = v.sort == sorts[k];
        let style = th.text(11, if on { th.ink } else { th.ink_faint });
        let right_aligned = k > 0;
        let w = paint::measure(titles[k], style);
        let x = if right_aligned {
            hr.right() - w - scaled(&th, 12)
        } else {
            hr.x + scaled(&th, 2)
        };
        let cy = hr.y + hr.h / 2;
        let _ = paint::text(surface, x, th.text_top(cy, 11), style, titles[k], w + 1);
        if on {
            // The way it is sorted: a small chevron, up for the smallest
            // first.
            let flip = if v.desc { 0.0 } else { 1.0 };
            let turn = if sorted_anew && s.was.is_some_and(|w| w.sort == v.sort) {
                if v.desc { 1.0 - t } else { t }
            } else {
                flip
            };
            super::dropdown_menu::chevron(
                surface,
                (x + w + scaled(&th, 7)) as f32,
                cy as f32,
                turn,
                th.ink_soft,
            );
        }
    }
    let _ = paint::text(
        surface,
        c[2],
        th.text_top(h.y + h.h / 2, 11),
        th.text(11, th.ink_faint),
        "版",
        scaled(&th, 40),
    );
    // The edge of the name's column.
    let edge = heads[3];
    let edge_touch = if look.trying {
        look.touch_of(3)
    } else if look.state == ShellPartStateV1::Hover {
        Touch::Hover
    } else {
        Touch::Rest
    };
    paint::fill_rect(
        surface,
        ShellRect {
            x: edge.x + edge.w / 2,
            y: edge.y + scaled(&th, 4),
            w: 1,
            h: edge.h - scaled(&th, 8),
        },
        if edge_touch == Touch::Rest {
            kit::faded(th.card, th.ink_faint, 0.5)
        } else {
            look.live
        },
    );
    paint::blend_rect(
        surface,
        ShellRect {
            y: h.bottom() - 1,
            h: 1,
            ..h
        },
        th.line,
        th.line_alpha.max(30),
    );
    // The rows in view, and only they.
    let rh = row_h(&th);
    let was_order = s
        .was
        .filter(|_| sorted_anew && t < 1.0)
        .map(|w| order(w.sort, w.desc));
    // The wash of the row the keys are on.
    let wash_to = (v.active as f32 - view_at).clamp(-1.0, VIEW as f32);
    let wash_from = s
        .was
        .map(|w| f32::from(w.wash) / 2.0)
        .filter(|_| !sorted_anew);
    let wash_t = if s.changed_ms == REST {
        1.0
    } else {
        ease_out(progress(s.changed_ms, TOUCH_MS))
    };
    let wash = wash_from.map_or(wash_to, |f| f + (wash_to - f) * wash_t);
    popover::clipped(surface, b, |surface| {
        widgets::chosen_row(
            surface,
            ShellRect {
                x: b.x + 2,
                y: b.y + libm::roundf(wash * rh as f32) as i32,
                w: b.w - 4,
                h: rh,
            },
            look.live,
            Touch::Rest,
        );
        let top = libm::floorf(view_at).max(0.0) as usize;
        for place in top..(top + VIEW + 1).min(ROWS) {
            let id = usize::from(now_order[place]);
            let mut y = place as f32 - view_at;
            let mut strength = 1.0;
            if let Some(old) = &was_order {
                let old_place = old.iter().position(|o| usize::from(*o) == id).unwrap_or(0);
                let old_y = old_place as f32 - was_first as f32;
                if (0.0..VIEW as f32).contains(&old_y) {
                    y = old_y + (y - old_y) * t;
                } else {
                    strength = t;
                }
            }
            draw_row(surface, &th, b, &c, id, y, strength, &s, look);
        }
    });
    // The foot: where the view is and what is chosen.
    let foot_cy = b.bottom() + scaled(&th, 14);
    let count = s.chosen.count();
    let foot = super::super::super::format::text(format_args!(
        "{ROWS} 件のうち {}–{} 行目{}",
        first + 1,
        first + VIEW,
        if count > 0 {
            super::super::super::format::text(format_args!(" ・ {count} 件を選んでいます"))
        } else {
            super::super::super::format::ShellText::EMPTY
        }
        .as_str()
    ));
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 6),
        th.text_top(foot_cy, 11),
        th.text(11, th.ink_faint),
        foot.as_str(),
        r.w,
    );
    let live = look.trying;
    let k = |i: u8| live.then_some(i);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[k(4), k(5), k(6), k(7)],
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_row(
    surface: &mut Surface<'_>,
    th: &ShellThemeV1,
    b: ShellRect,
    c: &[i32; 6],
    id: usize,
    y: f32,
    strength: f32,
    s: &Shown,
    look: &PartLook,
) {
    let rh = row_h(th);
    let ry = b.y + libm::roundf(y * rh as f32) as i32;
    let cy = ry + rh / 2;
    let ground = th.card;
    let ink = |c| kit::faded(ground, c, strength);
    let chosen = s.chosen.has(id);
    let d = scaled(th, 12);
    let drawn = match s.ticked {
        Some((at, since)) if at == id && since != REST => {
            let mut moment = *look;
            moment.since_ms = since;
            kit::mark_drawn(&moment)
        }
        _ if chosen => 1.0,
        _ => 0.0,
    };
    tick_box(
        surface,
        ShellRect {
            x: c[0] + 2,
            y: cy - d / 2,
            w: d,
            h: d,
        },
        drawn * strength,
        look.live,
        Touch::Rest,
    );
    let mono = |px: u16, color| kit::digits(th.text(px, ink(color)));
    let _ = paint::text(
        surface,
        c[1],
        th.text_top(cy, 12),
        mono(12, th.ink),
        name(id).as_str(),
        c[2] - c[1] - scaled(th, 8),
    );
    let _ = paint::text(
        surface,
        c[2],
        th.text_top(cy, 11),
        mono(11, th.ink_soft),
        version(id).as_str(),
        c[3] - c[2] - scaled(th, 6),
    );
    let kib = size_kib(id);
    let size_words = if kib >= 1_024 {
        super::super::super::format::text(format_args!(
            "{}.{} MiB",
            kib / 1_024,
            (kib % 1_024) * 10 / 1_024
        ))
    } else {
        super::super::super::format::text(format_args!("{kib} KiB"))
    };
    let _ = paint::text_right(
        surface,
        c[4] - scaled(th, 12),
        th.text_top(cy, 11),
        mono(11, th.ink_soft),
        size_words.as_str(),
        c[4] - c[3],
    );
    let generation_words = super::super::super::format::text(format_args!("{}", generation(id)));
    let _ = paint::text_right(
        surface,
        c[5] - scaled(th, 6),
        th.text_top(cy, 11),
        mono(11, th.ink_faint),
        generation_words.as_str(),
        c[5] - c[4],
    );
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let changing = s.changed_ms != REST && s.changed_ms < MOVE_MS;
    let ticking = s
        .ticked
        .is_some_and(|(_, since)| since != REST && since < kit::MARK_MS);
    if look.trying {
        return changing || look.within(MOVE_MS) || ticking;
    }
    match look.state {
        ShellPartStateV1::Running => changing,
        ShellPartStateV1::Done => ticking,
        ShellPartStateV1::Hover => look.within(MOVE_MS),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // The chosen rows, whole: the spring's numbers are not a spring here.
    look.spring = Spring {
        from: tried.spring_from as f32,
        speed: tried.spring_speed as f32,
        to: tried.spring_to as f32,
        at_ms: tried.spring_at_ms,
    };
    look.state = if Value::of(tried.value).wide {
        ShellPartStateV1::Running
    } else {
        ShellPartStateV1::Idle
    };
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    let s = shown(look);
    for h in head_rects(th, r, if s.value.wide { 1.0 } else { 0.0 }) {
        out.push(h);
    }
    for k in keys_at(th, r) {
        out.push(k);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = Value::of(tried.value);
    let was = Was::of(tried.was);
    let first_before = was.map_or(0, |w| w.first);
    let first_now = first_for(value.active, first_before);
    let chosen = Chosen::from_parts(
        tried.spring_from as u32,
        tried.spring_speed as u32,
        tried.spring_to as u32,
        tried.spring_at_ms,
    );
    let wash = ((value.active as i32 - first_now as i32).clamp(0, 15) * 2) as u16;
    let changed = |next: Value, first_then: usize| ShellPartsTryV1 {
        value: next.packed(),
        was: Was {
            sort: value.sort,
            desc: value.desc,
            first: first_then,
            wash,
        }
        .packed(),
        changed_ms: now_ms,
        ..*tried
    };
    let moved = |active: usize| {
        changed(
            Value {
                active: active.min(ROWS - 1),
                ..value
            },
            first_now,
        )
    };
    Some(match control {
        0..=2 => {
            let sort = [Sort::Name, Sort::Size, Sort::Gen][usize::from(control)];
            let desc = if sort == value.sort {
                !value.desc
            } else {
                sort != Sort::Name
            };
            // After a sort the view starts at the top.
            changed(
                Value {
                    sort,
                    desc,
                    active: 0,
                    ..value
                },
                first_now,
            )
        }
        3 => ShellPartsTryV1 {
            value: Value {
                wide: !value.wide,
                ..value
            }
            .packed(),
            state: if value.wide {
                ShellPartStateV1::Idle
            } else {
                ShellPartStateV1::Running
            },
            from: Some(tried.state),
            at_ms: now_ms,
            ..*tried
        },
        4 => moved(value.active.saturating_sub(1)),
        5 => moved(value.active + 1),
        6 => {
            let id = usize::from(order(value.sort, value.desc)[value.active]);
            let next = chosen.toggled(id);
            let (a, b, c, d) = next.parts();
            ShellPartsTryV1 {
                spring_from: a as i32,
                spring_speed: b as i32,
                spring_to: c as i32,
                spring_at_ms: d,
                // The mark of the row is drawn from now; `from` says the
                // last change was a choice (`shown`).
                changed_ms: now_ms,
                from: Some(ShellPartStateV1::Done),
                was: Was {
                    sort: value.sort,
                    desc: value.desc,
                    first: first_now,
                    wash,
                }
                .packed(),
                ..*tried
            }
        }
        7 => moved(value.active + VIEW),
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "data-table",
    group: ShellPartGroupV1::Overlay,
    name: "表",
    role: "置き場のパッケージ 120 件の表。見える行だけを描く。列の見出しで並べ替え（もう一度で逆）、見えている行は新しい位置へ動く。キーの行に表示が付いていき、選んだ行には印が線で描かれ、件数が出る。名前の列の境で幅を変える",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: 1_000,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
