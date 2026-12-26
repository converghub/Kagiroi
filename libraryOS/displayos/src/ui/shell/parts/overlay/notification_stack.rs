//! notification-stack（知らせの重なり）: notices that came one after
//! another, kept as a stack: the newest in front, the older ones' edges
//! showing under it, and how many there are. Pressed, the stack spreads
//! into a list on the spring, each card a little after the one above it;
//! pressed again, it gathers back from wherever it is. A card put away
//! slides out to the right and those under it move up into its place;
//! "すべて消す" sends them all out, one after another.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, STAGGER_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::motion::{progress, spring::Spring};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::popover::{self, draw_keys, key_rects, layer, open_at, sent, swinging, ticker_ms};
use super::toaster::Kind;

/// One notice of the stack: its words, its kind and how long ago it came.
struct Item {
    words: &'static str,
    kind: Kind,
    ago: &'static str,
}

const ITEMS: [Item; 4] = [
    Item {
        words: "ripgrep 14.1.1 を入れました",
        kind: Kind::Ok,
        ago: "たった今",
    },
    Item {
        words: "claude-code が道具の許可を求めています",
        kind: Kind::Attention,
        ago: "1 分前",
    },
    Item {
        words: "displayos を 9c41e0 に替えました",
        kind: Kind::Info,
        ago: "3 分前",
    },
    Item {
        words: "複製した VM の試験が通りました",
        kind: Kind::Ok,
        ago: "6 分前",
    },
];

const N: usize = ITEMS.len();

/// How far the edge of a card behind shows under the one in front, and
/// how much narrower it is on each side, at the look's normal text size.
const PEEK: i32 = 8;
const PEEK_INSET: i32 = 9;

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 242))
}

fn card_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 38)
}

fn gap(th: &ShellThemeV1) -> i32 {
    scaled(th, 6)
}

fn head(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: scaled(th, 30),
        ..r
    }
}

fn clear_button(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let h = head(th, r);
    let w = widgets::button_width(th, "すべて消す");
    let bh = scaled(th, 24);
    ShellRect {
        x: h.right() - w,
        y: h.y + (h.h - bh) / 2,
        w,
        h: bh,
    }
}

fn fold_button(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let c = clear_button(th, r);
    let w = widgets::button_width(th, "たたむ");
    ShellRect {
        x: c.x - scaled(th, 6) - w,
        w,
        ..c
    }
}

/// The card at `rank` (0 the front) when the stack is gathered (`spread`
/// 0) and when it is spread out (1).
fn card_rect(th: &ShellThemeV1, r: ShellRect, rank: f32, spread: f32) -> ShellRect {
    let top = head(th, r).bottom() + scaled(th, 8);
    let gathered_y = top as f32 + PEEK as f32 * th.font_scale as f32 / 100.0 * rank;
    let spread_y = top as f32 + (card_h(th) + gap(th)) as f32 * rank;
    let inset =
        PEEK_INSET as f32 * th.font_scale as f32 / 100.0 * rank * (1.0 - spread.clamp(0.0, 1.0));
    let y = gathered_y + (spread_y - gathered_y) * spread;
    ShellRect {
        x: r.x + libm::roundf(inset) as i32,
        y: libm::roundf(y) as i32,
        w: r.w - libm::roundf(inset * 2.0) as i32,
        h: card_h(th),
    }
}

/// The button that puts a card in `c` away.
fn close_rect(th: &ShellThemeV1, c: ShellRect) -> ShellRect {
    let d = scaled(th, 22);
    ShellRect {
        x: c.right() - scaled(th, 8) - d,
        y: c.y + (c.h - d) / 2,
        w: d,
        h: d,
    }
}

const KEYS: [&str; 1] = ["Esc"];

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 1] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// The sample's value: the cards put away (bits 0..4), those put away
/// before the last one went (in `was`), and whether all were sent away at
/// once (bit 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    gone: u8,
    all: bool,
}

impl Value {
    const fn of(v: u16) -> Self {
        Self {
            gone: (v & 0xF) as u8,
            all: v & 0x10 != 0,
        }
    }

    const fn packed(self) -> u16 {
        0x8000 | self.gone as u16 | if self.all { 0x10 } else { 0 }
    }

    fn left(self) -> usize {
        (0..N).filter(|k| self.gone & (1 << k) == 0).count()
    }

    /// Where card `k` stands among those left.
    fn rank(self, k: usize) -> usize {
        (0..k).filter(|j| self.gone & (1 << j) == 0).count()
    }
}

/// What the sample shows in `look`.
struct Shown {
    value: Value,
    was: Value,
    /// How long ago the last card went (`REST`: long ago).
    went_ms: u64,
    /// The spring the stack spreads on, and the moment.
    spring: Spring,
    now: u64,
    spread_to: bool,
    /// The pointer on the gathered stack, in a state's cell.
    lift: f32,
    pressed: bool,
}

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let value = if look.value == 0 {
            Value::of(0)
        } else {
            Value::of(look.value)
        };
        let was = if look.was == 0 {
            value
        } else {
            Value::of(look.was)
        };
        return Shown {
            value,
            was,
            went_ms: if clock == 0 {
                REST
            } else {
                look.value_since_ms
            },
            spring: look.spring,
            now: clock,
            spread_to: look.spring.to > 0.0,
            lift: 0.0,
            pressed: false,
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let still = Spring::at_rest(0.0);
    let base = Shown {
        value: Value::of(0),
        was: Value::of(0),
        went_ms: REST,
        spring: still,
        now: 0,
        spread_to: false,
        lift: 0.0,
        pressed: false,
    };
    // The state's own clock: its change starts at 1.
    let now = if since == REST { 0 } else { since + 1 };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            lift: look.out(0, TOUCH_MS),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            lift: 1.0,
            pressed: true,
            ..base
        },
        ShellPartStateV1::Running => Shown {
            spring: Spring {
                from: 0.0,
                speed: 0.0,
                to: 1.0,
                at_ms: 1,
            },
            now,
            spread_to: true,
            ..base
        },
        // All sent away, one after another.
        ShellPartStateV1::Done => Shown {
            value: Value {
                gone: 0xF,
                all: true,
            },
            was: Value::of(0),
            went_ms: since,
            spring: Spring::at_rest(1.0),
            now,
            spread_to: true,
            ..base
        },
        _ => base,
    }
}

/// How far card `k` is spread at `now` on `spring`: each a little after the
/// one above it.
fn spread_of(s: &Shown, k: usize) -> f32 {
    if s.now == 0 {
        return s.spring.to;
    }
    let at = s.now.saturating_sub(k as u64 * STAGGER_MS).max(1);
    open_at(s.spring, at)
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
    let h = head(&th, r);
    let cy = h.y + h.h / 2;
    let title_w = paint::text(
        surface,
        h.x + scaled(&th, 2),
        th.text_top(cy, 13),
        th.text(13, th.ink).semibold(),
        "知らせ",
        scaled(&th, 80),
    );
    // How many are left: the digits roll when one goes.
    let left = s.value.left();
    let before = s.was.left();
    let count = th.text(12, th.ink_soft);
    let rolling = (s.went_ms != REST).then_some(s.went_ms);
    let digits_right = h.x + title_w + scaled(&th, 10) + kit::ticker_width(count, 1);
    kit::ticker(
        surface,
        digits_right,
        th.text_top(cy, 12),
        count,
        super::super::super::format::text(format_args!("{before}")).as_str(),
        super::super::super::format::text(format_args!("{left}")).as_str(),
        1,
        rolling,
        TICKER_MS,
    );
    let _ = paint::text(
        surface,
        digits_right + scaled(&th, 4),
        th.text_top(cy, 12),
        count,
        "件",
        scaled(&th, 30),
    );
    let live = look.trying;
    let n_left = left as u8;
    let spread_now = s.spread_to;
    // Controls: spread, the cards' buttons, "たたむ", "すべて消す", Esc.
    let (fold_c, clear_c, esc_c) = if spread_now {
        (n_left, n_left + 1, n_left + 2)
    } else {
        (u8::MAX, 1, u8::MAX)
    };
    if left > 0 {
        let (lit, pressed) = if live {
            popover::touched(look, clear_c)
        } else {
            (0.0, false)
        };
        popover::small_button(
            surface,
            clear_button(&th, r),
            "すべて消す",
            ButtonLevel::Quiet,
            lit.max(0.0),
            pressed,
            true,
        );
        if spread_now {
            let (lit, pressed) = if live {
                popover::touched(look, fold_c)
            } else {
                (0.0, false)
            };
            popover::small_button(
                surface,
                fold_button(&th, r),
                "たたむ",
                ButtonLevel::Quiet,
                lit,
                pressed,
                true,
            );
        }
    }
    let esc = (live && spread_now && left > 0).then_some(esc_c);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[esc],
    );
    // Nothing left: says so, with the button that brings them back.
    if left == 0 {
        let gone_all = s.went_ms == REST || s.went_ms >= (N as u64 - 1) * STAGGER_MS + MOVE_MS;
        if gone_all {
            let y = head(&th, r).bottom() + scaled(&th, 26);
            let mut moment = *look;
            moment.since_ms = if s.went_ms == REST {
                REST
            } else {
                s.went_ms - ((N as u64 - 1) * STAGGER_MS + MOVE_MS)
            };
            let drawn = if moment.since_ms == REST {
                1.0
            } else {
                kit::mark_drawn(&moment)
            };
            popover::result_line(
                surface,
                ShellRect {
                    x: r.x,
                    y: y - scaled(&th, 10),
                    w: r.w,
                    h: scaled(&th, 20),
                },
                r.x + scaled(&th, 4),
                y,
                ("知らせはありません", th.ink_soft),
                None,
                Some((kit::Mark::Check, drawn)),
                moment.since_ms,
                look.ground,
            );
            if live {
                let b = again_button(&th, r);
                let (lit, pressed) = popover::touched(look, 0);
                popover::small_button(
                    surface,
                    b,
                    "もう一度",
                    ButtonLevel::Normal,
                    lit,
                    pressed,
                    true,
                );
            }
        }
    }
    // The cards, the last first so that the front one lies over them.
    for k in (0..N).rev() {
        let gone_now = s.value.gone & (1 << k) != 0;
        let gone_before = s.was.gone & (1 << k) != 0;
        if gone_now && gone_before {
            continue;
        }
        // A card that went slides out to the right and fades: alone, or
        // after the ones above it when all went.
        let leaving = if gone_now {
            let delay = if s.value.all {
                s.was.rank(k) as u64 * STAGGER_MS
            } else {
                0
            };
            let t = if s.went_ms == REST {
                1.0
            } else {
                ease_out(progress(s.went_ms.saturating_sub(delay), MOVE_MS))
            };
            if t >= 1.0 {
                continue;
            }
            t
        } else {
            0.0
        };
        // Its place: those under one that went move up into its place.
        let rank_was = s.was.rank(k) as f32;
        let rank_now = if gone_now {
            rank_was
        } else {
            s.value.rank(k) as f32
        };
        let moved = if s.went_ms == REST {
            1.0
        } else {
            ease_out(progress(s.went_ms, MOVE_MS))
        };
        let rank = rank_was + (rank_now - rank_was) * moved;
        let spread = spread_of(&s, k);
        let mut c = card_rect(&th, r, rank, spread);
        if spread < 0.5 && rank > 2.5 {
            continue;
        }
        // The gathered stack lifts a little under the pointer: its cards
        // part, saying it opens.
        if k > 0 && s.lift > 0.0 {
            c.y += libm::roundf(4.0 * rank * s.lift) as i32;
        }
        c.x += libm::roundf(scaled(&th, 28) as f32 * leaving) as i32;
        let behind = rank * (1.0 - spread.clamp(0.0, 1.0));
        let strength = (1.0 - 0.22 * behind).clamp(0.0, 1.0) * (1.0 - leaving);
        let item = &ITEMS[k];
        let close = live && spread_now && !gone_now;
        let close_c = s.value.rank(k) as u8;
        let pressed_front = s.pressed && rank < 0.5;
        layer(surface, kit::grown(c, 18), strength, |surface| {
            widgets::sheet(surface, c);
            if pressed_front {
                paint::fill_round_rect(surface, c, th.radius(), th.line, Touch::Pressed.wash());
            }
            let ccy = c.y + c.h / 2;
            paint::fill_circle(
                surface,
                (c.x + scaled(&th, 14)) as f32,
                ccy as f32,
                3.0 * th.font_scale as f32 / 100.0,
                item.kind.color(&th),
                255,
            );
            let right = if close {
                close_rect(&th, c).x - scaled(&th, 8)
            } else {
                c.right() - scaled(&th, 12)
            };
            let ago_w = paint::text_right(
                surface,
                right,
                th.text_top(ccy, 11),
                th.text(11, th.ink_faint),
                item.ago,
                scaled(&th, 70),
            );
            let x = c.x + scaled(&th, 26);
            let _ = paint::text(
                surface,
                x,
                th.text_top(ccy, 12),
                th.text(12, th.ink),
                item.words,
                right - ago_w - scaled(&th, 10) - x,
            );
            if close {
                let b = close_rect(&th, c);
                let touch = look.touch_of(close_c);
                let ink = widgets::round_button(surface, b, touch);
                let d = scaled(&th, 4) as f32;
                let (cx, cy) = ((b.x + b.w / 2) as f32, (b.y + b.h / 2) as f32);
                for sign in [-1.0, 1.0] {
                    paint::line(
                        surface,
                        (cx - d, cy - d * sign),
                        (cx + d, cy + d * sign),
                        1.4,
                        ink,
                        255,
                    );
                }
            }
        });
    }
}

fn again_button(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let y = head(th, r).bottom() + scaled(th, 44);
    ShellRect {
        x: r.x + scaled(th, 4),
        y,
        w: widgets::button_width(th, "もう一度"),
        h: scaled(th, 26),
    }
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    if !look.trying {
        match look.state {
            ShellPartStateV1::Hover => return look.within(TOUCH_MS),
            ShellPartStateV1::Idle | ShellPartStateV1::Pressed => return false,
            _ => {}
        }
    }
    if s.now == 0 {
        return false;
    }
    let spreading =
        (0..N).any(|k| swinging(s.spring, s.now.saturating_sub(k as u64 * STAGGER_MS).max(1)));
    let going = s.went_ms != REST
        && s.went_ms < ((N as u64 - 1) * STAGGER_MS + MOVE_MS + kit::MARK_MS).max(ticker_ms(1));
    spreading || going
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = if tried.spring_to > 0 {
        ShellPartStateV1::Running
    } else {
        ShellPartStateV1::Idle
    };
    look
}

/// What a control does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Do {
    Spread,
    Gather,
    Close(usize),
    Clear,
    Again,
}

fn list(value: Value, spread: bool) -> ([Option<Do>; 8], usize) {
    let mut out = [None; 8];
    let mut n = 0;
    let mut add = |d| {
        out[n] = Some(d);
        n += 1;
    };
    if value.left() == 0 {
        add(Do::Again);
    } else if spread {
        for k in (0..N).filter(|k| value.gone & (1 << k) == 0) {
            add(Do::Close(k));
        }
        add(Do::Gather);
        add(Do::Clear);
        add(Do::Gather);
    } else {
        add(Do::Spread);
        add(Do::Clear);
    }
    (out, n)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    let s = shown(look);
    let (items, n) = list(s.value, s.spread_to);
    let mut esc_seen = false;
    for d in items[..n].iter().flatten() {
        out.push(match d {
            Do::Again => again_button(th, r),
            Do::Spread => card_rect(th, r, 0.0, 0.0),
            Do::Clear => clear_button(th, r),
            Do::Close(k) => close_rect(th, card_rect(th, r, s.value.rank(*k) as f32, 1.0)),
            Do::Gather => {
                if esc_seen {
                    keys_at(th, r)[0]
                } else {
                    esc_seen = true;
                    fold_button(th, r)
                }
            }
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = Value::of(tried.value);
    let spread = tried.spring_to > 0;
    let spring = tried.spring();
    let (items, n) = list(value, spread);
    let d = (*items[..n].get(usize::from(control))?)?;
    let went = |next: Value| ShellPartsTryV1 {
        value: next.packed(),
        was: value.packed(),
        changed_ms: now_ms,
        ..*tried
    };
    Some(match d {
        Do::Spread => tried
            .going(ShellPartStateV1::Running, now_ms)
            .with_spring(sent(spring, true, now_ms)),
        Do::Gather => tried
            .going(ShellPartStateV1::Idle, now_ms)
            .with_spring(sent(spring, false, now_ms)),
        Do::Close(k) => went(Value {
            gone: value.gone | (1 << k),
            all: false,
        }),
        Do::Clear => went(Value {
            gone: 0xF,
            all: true,
        }),
        Do::Again => ShellPartsTryV1::start(tried.part, now_ms),
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "notification-stack",
    group: ShellPartGroupV1::Overlay,
    name: "知らせの重なり",
    role: "続けて来た知らせを重ねて置き、数を出す。押すと一枚ずつ少し遅れて一覧に広がり、もう一度押すとその位置から重なりに戻る。消した知らせは右へ抜け、下のものが詰める",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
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
