//! comments-panel（やりとりの一覧）: every thread of talk on this machine
//! — on a change, a KLog2 record, a generation, a package — one row each
//! with what it is about, the last thing said and by whom, how many things
//! were said, and a dot while there is something unread. The open ones are
//! shown, or all of them; a thread marked done leaves the open ones with a
//! check and the rows under it move up into its place. When something new
//! is said in a thread its last words make way for the new ones and its
//! count steps on.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::base::segmented_control::{self, Segments};
use super::super::base::text_field::{eased, landed, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{self, Who};

/// A thread as the panel lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Topic<'a> {
    /// What it is about: a change, a record, a generation, a package.
    pub about: &'a str,
    pub last_who: Who,
    pub last: &'a str,
    pub count: u32,
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 36)
}

/// How a row shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RowLook {
    strength: f32,
    unread: f32,
    /// Marked done, its check drawn this far.
    done: Option<f32>,
    lit: f32,
    held: bool,
    /// The last words before, and how far they changed; the count before.
    was: Option<(&'static str, u32, Option<u64>)>,
}

fn draw_topic(
    surface: &mut Surface<'_>,
    r: ShellRect,
    topic: &Topic<'_>,
    row: RowLook,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let s = row.strength.clamp(0.0, 1.0);
    if s <= 0.0 {
        return;
    }
    if row.lit > 0.0 || row.held {
        let wash = if row.held {
            Touch::Pressed.wash()
        } else {
            (f32::from(Touch::Hover.wash()) * row.lit) as u8
        };
        paint::fill_round_rect(surface, r, scaled(&th, 5), th.line, wash);
    }
    let dim = row.done.is_some();
    let fade = if dim { 0.6 * s } else { s };
    let x = r.x + scaled(&th, 16);
    let top_cy = r.y + scaled(&th, 9);
    // The dot of what is unread, or the check of a thread marked done.
    let dot_cx = r.x + scaled(&th, 7);
    if let Some(drawn) = row.done {
        let size = scaled(&th, 9);
        kit::mark(
            surface,
            (dot_cx - size / 2) as f32,
            (top_cy - size / 2) as f32,
            size as f32,
            kit::Mark::Check,
            drawn,
            kit::faded(ground, th.ok, s),
        );
    } else if row.unread > 0.0 {
        paint::fill_circle(
            surface,
            dot_cx as f32,
            top_cy as f32,
            scaled(&th, 3) as f32,
            kit::faded(ground, accent, row.unread * s),
            255,
        );
    }
    // The count at the right end, stepping on when it changed.
    let count_style = kit::digits(th.text(11, kit::faded(ground, th.ink_faint, fade)));
    let right = r.right() - scaled(&th, 6);
    let unit = th.text(11, kit::faded(ground, th.ink_faint, fade));
    let uw = paint::text_right(surface, right, th.text_top(top_cy, 11), unit, "件", 40);
    let now = format::text(format_args!("{}", topic.count));
    let (before, since) = match row.was {
        Some((_, n, since)) => (format::text(format_args!("{n}")), since),
        None => (now, None),
    };
    let cols = now.as_str().len().max(before.as_str().len());
    kit::ticker(
        surface,
        right - uw - scaled(&th, 3),
        th.text_top(top_cy, 11),
        count_style,
        before.as_str(),
        now.as_str(),
        cols,
        since.filter(|_| before != now),
        TOUCH_MS * 2,
    );
    let about_style = kit::digits(th.text(11, kit::faded(ground, th.ink_soft, fade)));
    let _ = paint::text(
        surface,
        x,
        th.text_top(top_cy, 11),
        about_style,
        topic.about,
        right - x - scaled(&th, 40),
    );
    // The last words, with who said them.
    let cy = top_cy + scaled(&th, 14);
    let who_style = th.text(11, kit::faded(ground, th.ink_faint, fade));
    let ww = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        who_style,
        topic.last_who.short(),
        scaled(&th, 50),
    );
    let lx = x + ww + scaled(&th, 6);
    let clip = ShellRect {
        x: lx,
        y: cy - scaled(&th, 9),
        w: (right - lx).max(0),
        h: scaled(&th, 18),
    };
    let style = th.text(12, kit::faded(ground, th.ink, fade));
    let shown = ai_answer::fit(topic.last, style, clip.w);
    match row.was.and_then(|(w, _, since)| since.map(|s| (w, s))) {
        Some((old, since)) if old != topic.last => {
            let old_shown = ai_answer::fit(old, style, clip.w);
            let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.8;
            kit::text_swap(
                surface,
                clip,
                lx,
                th.text_top(cy, 12),
                Some((&old_shown, th.text(12, th.ink_soft))),
                (&shown, style),
                eased(Some(since), 0, MOVE_MS),
                travel,
                ground,
            );
        }
        _ => {
            let _ = kit::text_in(surface, clip, lx, th.text_top(cy, 12), style, &shown);
        }
    }
}

// ---- the sample: the talk of this week -------------------------------------------------------

const TOPICS: [Topic<'static>; 5] = [
    Topic {
        about: "変更 9c41e0",
        last_who: Who::Guest,
        last: "pkg undo で戻せます。前の版も残ります",
        count: 4,
    },
    Topic {
        about: "KLog2 #4812",
        last_who: Who::Host,
        last: "netos の再送は正常です",
        count: 2,
    },
    Topic {
        about: "世代 43",
        last_who: Who::Person,
        last: "次の再起動で入れる",
        count: 1,
    },
    Topic {
        about: "pkg ripgrep",
        last_who: Who::Guest,
        last: "rg は動きました",
        count: 3,
    },
    Topic {
        about: "候補 TLB の全消去",
        last_who: Who::Host,
        last: "10 回のうち 1 回届かない",
        count: 2,
    },
];
/// The threads already done in the sample.
const DONE_AT_START: u8 = 0b11000;
/// The threads with something unread.
const UNREAD: u8 = 0b00101;
/// What is said anew in the second thread while the running state plays.
const NEW: Topic<'static> = Topic {
    about: "KLog2 #4812",
    last_who: Who::Guest,
    last: "では netos の側は直しません",
    count: 3,
};
/// Most rows in view.
const ROWS: usize = 4;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (width(th), head_h(th) + row_h(th) * ROWS as i32)
}

/// The rows in view with `done` marked and only the open ones (`all`
/// false): each thread's place in the view, if it has one.
fn places(done: u8, all: bool) -> [Option<usize>; 5] {
    let mut out = [None; 5];
    let mut n = 0;
    for (k, slot) in out.iter_mut().enumerate() {
        if all || done & (1 << k) == 0 {
            *slot = Some(n);
            n += 1;
        }
    }
    out
}

fn labels(done: u8) -> [format::ShellText; 2] {
    let open = (0..5).filter(|k| done & (1 << k) == 0).count();
    [
        format::text(format_args!("未解決 {open}")),
        format::text(format_args!("すべて {}", TOPICS.len())),
    ]
}

/// What the sample shows.
struct Panel {
    done: u8,
    done_was: u8,
    all: bool,
    all_was: bool,
    /// How far the change from `was` to now is.
    t: f32,
    since: Option<u64>,
    tab_lit: Option<(usize, f32, bool)>,
    lit: [f32; 5],
    held: Option<usize>,
    /// The second thread said something new `since` ago.
    news: Option<Option<u64>>,
}

fn draw_panel(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, p: &Panel) {
    let th = surface.th;
    let ground = look.ground;
    let names = labels(p.done);
    let refs = [names[0].as_str(), names[1].as_str()];
    let seg_w = segmented_control::width(&th, &refs);
    let seg_h = segmented_control::height(&th);
    let at = if p.all == p.all_was {
        f32::from(u8::from(p.all))
    } else if p.all {
        p.t
    } else {
        1.0 - p.t
    };
    segmented_control::draw_segments(
        surface,
        ShellRect {
            x: r.x,
            y: r.y + (head_h(&th) - seg_h) / 2 - scaled(&th, 2),
            w: seg_w,
            h: seg_h,
        },
        &Segments {
            labels: &refs,
            at,
            chosen: usize::from(p.all),
            lit: p.tab_lit,
            dim: false,
        },
    );
    let now = places(p.done, p.all);
    let was = places(p.done_was, p.all_was);
    let list = ShellRect {
        y: r.y + head_h(&th),
        h: row_h(&th) * ROWS as i32,
        ..r
    };
    kit::inside(surface, list, |surface, at_r| {
        let (dx, dy) = (at_r.x - list.x, at_r.y - list.y);
        for (k, topic) in TOPICS.iter().enumerate() {
            // Where the row stands between its place before and now; one
            // that leaves the view fades where it was, one that comes
            // fades in where it goes.
            let (place, strength) = match (was[k], now[k]) {
                (Some(a), Some(b)) => (a as f32 + (b as f32 - a as f32) * p.t, 1.0),
                (Some(a), None) => (a as f32, 1.0 - p.t),
                (None, Some(b)) => (b as f32, p.t),
                (None, None) => continue,
            };
            if place >= ROWS as f32 {
                continue;
            }
            let y = list.y + dy + libm::roundf(place * row_h(&th) as f32) as i32;
            let done_now = p.done & (1 << k) != 0;
            let done_was = p.done_was & (1 << k) != 0;
            let done = done_now.then(|| if done_was { 1.0 } else { landed(p.since) });
            let topic = if k == 1 && p.news.is_some() {
                &NEW
            } else {
                topic
            };
            draw_topic(
                surface,
                ShellRect {
                    x: list.x + dx,
                    y,
                    w: list.w,
                    h: row_h(&th),
                },
                topic,
                RowLook {
                    strength,
                    unread: if UNREAD & (1 << k) != 0 || (k == 1 && p.news.is_some()) {
                        if done_now { 1.0 - p.t } else { 1.0 }
                    } else {
                        0.0
                    },
                    done,
                    lit: p.lit[k],
                    held: p.held == Some(k),
                    was: match p.news {
                        Some(since) if k == 1 => Some((TOPICS[1].last, TOPICS[1].count, since)),
                        _ => None,
                    },
                },
                look.live,
                ground,
            );
        }
    });
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let mut p = Panel {
        done: DONE_AT_START,
        done_was: DONE_AT_START,
        all: false,
        all_was: false,
        t: 1.0,
        since: None,
        tab_lit: None,
        lit: [0.0; 5],
        held: None,
        news: None,
    };
    match look.state {
        ShellPartStateV1::Hover => p.lit[1] = look.out(0, TOUCH_MS),
        ShellPartStateV1::Running => {
            p.news = Some(t.filter(|t| *t < SHOW_MS.max(TOUCH_MS * 2 + STAGGER_MS)))
        }
        ShellPartStateV1::Done => {
            // The first thread is marked done and leaves the open ones.
            p.done = DONE_AT_START | 1;
            p.t = look.out(kit::MARK_MS / 2, MOVE_MS);
            p.since = t;
        }
        _ => {}
    }
    draw_panel(surface, r, look, &p);
}

// ---- the sample to try: the open ones or all, and threads marked done -----------------------

/// The sample's value: all are shown (bit 0), and which of the open
/// threads were marked done (bits 1 to 3).
const ALL: u16 = 1;

fn done_of(v: u16) -> u8 {
    DONE_AT_START | ((v >> 1) & 0b111) as u8
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let since = value_since(look);
    let (v, was) = (look.value, look.was);
    let tab_lit = (0..2).find_map(|k| {
        let touch = look.touch_of(k as u8);
        (touch != Touch::Rest).then(|| (k, 1.0, touch == Touch::Pressed))
    });
    let rows = rows_in_view(v);
    let lit = core::array::from_fn(|k| {
        rows.iter()
            .position(|row| *row == Some(k))
            .map_or(0.0, |at| look.lit(at as u8 + 2))
    });
    let held = look.touch.and_then(|(at, touch)| {
        (touch == Touch::Pressed && at >= 2)
            .then(|| rows.get(usize::from(at) - 2).copied().flatten())
            .flatten()
    });
    draw_panel(
        surface,
        r,
        look,
        &Panel {
            done: done_of(v),
            done_was: done_of(was),
            all: v & ALL != 0,
            all_was: was & ALL != 0,
            t: if since.is_some() {
                eased(since, kit::MARK_MS / 2, MOVE_MS)
            } else {
                1.0
            },
            since,
            tab_lit,
            lit,
            held,
            news: None,
        },
    );
}

/// The threads in view in their order, for the controls of the rows.
fn rows_in_view(v: u16) -> [Option<usize>; ROWS] {
    let places = places(done_of(v), v & ALL != 0);
    let mut out = [None; ROWS];
    for (k, place) in places.iter().enumerate() {
        if let Some(at) = place
            && *at < ROWS
        {
            out[*at] = Some(k);
        }
    }
    out
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        if look.trying {
            draw_try(surface, r, look);
        } else {
            draw_state(surface, r, look);
        }
    });
}

fn moving(look: &PartLook) -> bool {
    let change = kit::MARK_MS / 2 + MOVE_MS;
    if look.trying {
        return look.value_within(change.max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.within(SHOW_MS.max(TOUCH_MS * 2 + STAGGER_MS)),
        ShellPartStateV1::Done => look.within(change.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let names = labels(done_of(look.value));
        let refs = [names[0].as_str(), names[1].as_str()];
        let seg_h = segmented_control::height(th);
        let y = r.y + (head_h(th) - seg_h) / 2 - scaled(th, 2);
        for (x, w) in segmented_control::spans(th, &refs, r.x).iter().take(2) {
            out.push(ShellRect {
                x: *x,
                y,
                w: *w,
                h: seg_h,
            });
        }
        for (at, row) in rows_in_view(look.value).iter().enumerate() {
            if row.is_some() {
                out.push(ShellRect {
                    y: r.y + head_h(th) + at as i32 * row_h(th),
                    h: row_h(th),
                    ..r
                });
            }
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let next = match control {
        0 if v & ALL != 0 => v & !ALL,
        1 if v & ALL == 0 => v | ALL,
        0 | 1 => return None,
        k => {
            let row = rows_in_view(v)[usize::from(k - 2).min(ROWS - 1)]?;
            // Only the threads open at the start can be marked done and
            // opened again here.
            if row > 2 {
                return None;
            }
            v ^ (1 << (row + 1))
        }
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "comments-panel",
    group: ShellPartGroupV1::Chat,
    name: "やりとりの一覧",
    role: "変更・KLog2 の記録・世代・パッケージについてのやりとりを、最後の発言と件数、読んでいない印とともに並べる。未解決とすべてを切り替え、済んだものに印を付ける",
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
    play_ms: kit::MARK_MS + MOVE_MS + SHOW_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
