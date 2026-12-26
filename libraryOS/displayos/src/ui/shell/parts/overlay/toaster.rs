//! toaster（知らせ）: notices as cards just above the bottom bar, at its
//! right end, as the shell shows them (`toasts.rs`). A card rises out of
//! the bar on the spring and holds a line of the accent along its lower
//! edge that runs out to the left; when it has run out, or "あとで" or Esc
//! puts it away, the card folds down into the bar, which keeps the notice.
//! A newer card stands in front; the older ones step back, a little
//! narrower and fainter, and come forward again when a card in front of
//! them has gone. At most three show.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{SHOW_MS, TOUCH_MS, ease_out, ease_spring};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::motion::{progress, spring::Spring};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::popover::{self, draw_keys, key_rects, layer};

// ---- a notice's card ---------------------------------------------------------------

/// What kind of notice a card carries: the color of its dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Kind {
    Info,
    Ok,
    Attention,
}

impl Kind {
    pub(in super::super) fn color(self, th: &ShellThemeV1) -> Rgb {
        match self {
            Self::Info => th.ink_faint,
            Self::Ok => th.ok,
            Self::Attention => th.attention,
        }
    }
}

/// A notice: its words and kind, and the place "開く" leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Notice {
    pub words: &'static str,
    pub kind: Kind,
    pub opens: &'static str,
}

/// How long a card's line takes to run out (`toasts::SHELL_TOAST_LIFE_MS`).
pub(in super::super) const LIFE_MS: u64 = 5_000;
/// How far an older card stands above the one in front, how much narrower
/// it is on each side, how much fainter (out of 255), and how far below its
/// place a card rises from and folds to: as `toasts.rs`.
const STEP_Y: i32 = 10;
const STEP_INSET: i32 = 6;
const STEP_FADE: f32 = 77.0;
const RISE: i32 = 60;
/// Inside a card, as `toasts.rs`.
const PAD: i32 = 10;
const LINE_H: i32 = 18;
const BUTTON_H: i32 = 22;
const BUTTON_GAP: i32 = 6;

/// The lines a card of width `w` shows of `words`: one or two.
pub(in super::super) fn card_lines<'a>(
    th: &ShellThemeV1,
    words: &'a str,
    w: i32,
) -> ([&'a str; 2], usize) {
    let mut lines = [""; 2];
    let n = kit::wrap(
        words,
        th.text(13, [0; 3]),
        w - scaled(th, PAD) * 2 - scaled(th, 12),
        &mut lines,
    );
    (lines, n)
}

/// How tall a card of width `w` that says `notice` is.
pub(in super::super) fn card_h(th: &ShellThemeV1, notice: &Notice, w: i32, buttons: bool) -> i32 {
    let (_, n) = card_lines(th, notice.words, w);
    scaled(th, PAD) * 2
        + scaled(th, LINE_H) * n as i32
        + if buttons {
            scaled(th, BUTTON_GAP + BUTTON_H)
        } else {
            0
        }
        + 1
}

/// The buttons of a card in `r`: "開く", then "あとで".
pub(in super::super) fn card_buttons(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 2] {
    let h = scaled(th, BUTTON_H);
    let y = r.bottom() - 1 - scaled(th, PAD) - h;
    let open = ShellRect {
        x: r.x + scaled(th, PAD),
        y,
        w: widgets::button_width(th, "開く"),
        h,
    };
    [
        open,
        ShellRect {
            x: open.right() + scaled(th, BUTTON_GAP),
            y,
            w: widgets::button_width(th, "あとで"),
            h,
        },
    ]
}

/// A card in `r` that says `notice`: its dot, its words, its buttons (lit
/// as `touch` says) and what is left of its line, `life` (1.0 to 0.0).
pub(in super::super) fn draw_card(
    surface: &mut Surface<'_>,
    r: ShellRect,
    notice: &Notice,
    accent: Rgb,
    life: Option<f32>,
    buttons: Option<[(f32, bool); 2]>,
) {
    let th = surface.th;
    widgets::sheet(surface, r);
    let pad = scaled(&th, PAD);
    let (lines, n) = card_lines(&th, notice.words, r.w);
    let dot_x = r.x + pad + scaled(&th, 3);
    let first_cy = r.y + pad + scaled(&th, LINE_H) / 2;
    paint::fill_circle(
        surface,
        dot_x as f32,
        first_cy as f32,
        3.0 * th.font_scale as f32 / 100.0,
        notice.kind.color(&th),
        255,
    );
    for (k, line) in lines[..n].iter().enumerate() {
        let cy = first_cy + k as i32 * scaled(&th, LINE_H);
        let x = r.x + pad + scaled(&th, 12);
        let _ = paint::text(
            surface,
            x,
            th.text_top(cy, 13),
            th.text(13, th.ink),
            line,
            r.right() - pad - x,
        );
    }
    if let Some([open, later]) = buttons {
        let [o, l] = card_buttons(&th, r);
        widgets::button(surface, o, "開く", ButtonLevel::Primary, open.0, open.1);
        widgets::button(surface, l, "あとで", ButtonLevel::Normal, later.0, later.1);
    }
    if let Some(life) = life {
        let inner = r.w - th.radius() * 2;
        let left = libm::roundf(inner as f32 * life.clamp(0.0, 1.0)) as i32;
        if left > 0 {
            paint::fill_rect(
                surface,
                ShellRect {
                    x: r.x + th.radius(),
                    y: r.bottom() - 2,
                    w: left,
                    h: 1,
                },
                accent,
            );
        }
    }
}

// ---- the sample ----------------------------------------------------------------------

const NOTICES: [Notice; 4] = [
    Notice {
        words: "ripgrep 14.1.1 を入れました。世代 43 です",
        kind: Kind::Ok,
        opens: "世代の履歴を開きました",
    },
    Notice {
        words: "displayos を 9c41e0 に替えました。再起動はしていません",
        kind: Kind::Info,
        opens: "変更の記録を開きました",
    },
    Notice {
        words: "複製した VM の試験で 2 件が落ちました",
        kind: Kind::Attention,
        opens: "試験の記録を開きました",
    },
    Notice {
        words: "claude-code 2.1.332 の更新があります",
        kind: Kind::Info,
        opens: "パッケージの一覧を開きました",
    },
];

/// Cards the sample keeps, newest first.
const KEPT: usize = 3;

/// One card of the sample: which notice, when it came, and when it began
/// to fold down, when it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Card {
    notice: usize,
    shown_ms: u64,
    folded_ms: Option<u64>,
}

impl Card {
    /// When it begins to fold: put away, or its line run out.
    fn folds_at(&self) -> u64 {
        let ran_out = self.shown_ms + LIFE_MS;
        self.folded_ms.map_or(ran_out, |at| at.min(ran_out))
    }

    fn gone_at(&self) -> u64 {
        self.folds_at() + SHOW_MS
    }
}

/// The sample's cards and what it keeps besides: how many notices came,
/// and the one last opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cards {
    cards: [Option<Card>; KEPT],
    pushes: u16,
    opened: Option<usize>,
}

impl Cards {
    const NONE: Self = Self {
        cards: [None; KEPT],
        pushes: 0,
        opened: None,
    };

    /// The cards as a sample keeps them in its own fields: which notice and
    /// how many in `value`, the last opened in `was`, when each came in the
    /// three times it keeps, and how long after it each was put away in the
    /// three numbers of its spring.
    fn of_tried(tried: &ShellPartsTryV1) -> Self {
        if tried.value & 0x8000 == 0 {
            return Self::NONE;
        }
        let v = tried.value;
        let n = usize::from((v >> 6) & 3).min(KEPT);
        let shown = [tried.at_ms, tried.changed_ms, tried.spring_at_ms];
        let folds = [tried.spring_from, tried.spring_speed, tried.spring_to];
        let mut cards = [None; KEPT];
        for k in 0..n {
            cards[k] = Some(Card {
                notice: usize::from((v >> (2 * k)) & 3),
                shown_ms: shown[k],
                folded_ms: (folds[k] > 0).then(|| shown[k] + folds[k] as u64),
            });
        }
        Self {
            cards,
            pushes: (v >> 8) & 0x3F,
            opened: (tried.was != 0).then(|| usize::from(tried.was - 1) % NOTICES.len()),
        }
    }

    fn into_tried(self, tried: &ShellPartsTryV1) -> ShellPartsTryV1 {
        let mut v = 0x8000u16 | ((self.pushes & 0x3F) << 8);
        let mut shown = [0u64; KEPT];
        let mut folds = [0i32; KEPT];
        let mut n = 0u16;
        for (k, card) in self.cards.iter().enumerate() {
            if let Some(card) = card {
                v |= (card.notice as u16 & 3) << (2 * k);
                shown[k] = card.shown_ms;
                folds[k] = card
                    .folded_ms
                    .map_or(0, |at| at.saturating_sub(card.shown_ms).max(1) as i32);
                n += 1;
            }
        }
        v |= n << 6;
        ShellPartsTryV1 {
            value: v,
            was: self.opened.map_or(0, |at| at as u16 + 1),
            at_ms: shown[0],
            changed_ms: shown[1],
            spring_at_ms: shown[2],
            spring_from: folds[0],
            spring_speed: folds[1],
            spring_to: folds[2],
            ..*tried
        }
    }

    /// The cards still there at `now_ms`, in their order.
    fn kept(self, now_ms: u64) -> Self {
        let mut out = Self {
            cards: [None; KEPT],
            ..self
        };
        let mut n = 0;
        for card in self.cards.into_iter().flatten() {
            if card.gone_at() > now_ms {
                out.cards[n] = Some(card);
                n += 1;
            }
        }
        out
    }

    /// The card in front that still stands at `now_ms`.
    fn front(&self, now_ms: u64) -> Option<usize> {
        self.cards
            .iter()
            .position(|card| card.is_some_and(|c| c.folds_at() > now_ms))
    }

    /// Where card `at` stands among them at `now_ms`, in steps back: each
    /// newer card pushed it back once on its coming and lets it forward
    /// once it has gone, along the spring curve.
    fn rank(&self, at: usize, now_ms: u64) -> f32 {
        let s =
            |since: Option<u64>| since.map_or(0.0, |since| ease_spring(progress(since, SHOW_MS)));
        self.cards[..at]
            .iter()
            .flatten()
            .map(|newer| {
                s(now_ms.checked_sub(newer.shown_ms)) - s(now_ms.checked_sub(newer.gone_at()))
            })
            .sum()
    }
}

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 380), scaled(th, 236))
}

/// The screen of the sample: its bottom bar, and the keys under it.
fn screen(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: r.h - scaled(th, 30),
        ..r
    }
}

fn bar(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let s = screen(th, r);
    let h = scaled(th, 26);
    ShellRect {
        y: s.bottom() - h,
        h,
        ..s
    }
}

fn card_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 296)
}

/// Where a card that says `notice` stands at rest in front.
fn front_rect(th: &ShellThemeV1, r: ShellRect, notice: &Notice) -> ShellRect {
    let b = bar(th, r);
    let w = card_w(th);
    let h = card_h(th, notice, w, true);
    ShellRect {
        x: b.right() - scaled(th, 12) - w,
        y: b.y - scaled(th, 12) - h,
        w,
        h,
    }
}

fn push_button(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let s = screen(th, r);
    ShellRect {
        x: s.x + scaled(th, 10),
        y: s.y + scaled(th, 10),
        w: widgets::button_width(th, "知らせを出す"),
        h: scaled(th, 26),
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

/// What the sample shows in `look`: its cards and the moment, or `None`
/// for the moment with motion off (everything at rest).
struct Shown {
    cards: Cards,
    now: Option<u64>,
    /// In a state's cell: a card the pointer is on, its line standing.
    held: Option<f32>,
}

/// The cards of a state's cell, on a clock of their own that starts at
/// `BASE_MS` and stops `SHOWN_MS` in.
const BASE_MS: u64 = 10_000;
const SHOWN_MS: u64 = 1_600;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let tried = ShellPartsTryV1 {
            value: look.value,
            was: look.was,
            at_ms: clock.saturating_sub(look.since_ms),
            changed_ms: if look.value_since_ms == REST {
                0
            } else {
                clock.saturating_sub(look.value_since_ms)
            },
            spring_at_ms: look.spring.at_ms,
            spring_from: look.spring.from as i32,
            spring_speed: look.spring.speed as i32,
            spring_to: look.spring.to as i32,
            ..ShellPartsTryV1::default()
        };
        return Shown {
            cards: Cards::of_tried(&tried),
            now: (clock != 0).then_some(clock),
            held: None,
        };
    }
    // A state's cell stops its clock at `SHOWN_MS`, and shows that moment
    // at rest too: its cards as they stand then.
    let since = if clock == 0 { REST } else { look.since_ms };
    let now = Some(BASE_MS + since.min(SHOWN_MS));
    let card = |notice: usize, shown_ms: u64, folded_ms: Option<u64>| {
        Some(Card {
            notice,
            shown_ms,
            folded_ms,
        })
    };
    let with = |cards: [Option<Card>; KEPT]| Cards {
        cards,
        ..Cards::NONE
    };
    let cards = match look.state {
        ShellPartStateV1::Hover => with([card(1, BASE_MS - 2_000, None), None, None]),
        // A card comes in front of one that was there.
        ShellPartStateV1::Running => {
            with([card(0, BASE_MS, None), card(3, BASE_MS - 1_400, None), None])
        }
        // It is put away and folds down into the bar.
        ShellPartStateV1::Done => with([card(0, BASE_MS - 2_000, Some(BASE_MS)), None, None]),
        ShellPartStateV1::Failed => with([card(2, BASE_MS, None), None, None]),
        _ => Cards::NONE,
    };
    let held = look.state == ShellPartStateV1::Hover;
    Shown {
        cards,
        // The pointer on the cards holds them: nothing of theirs moves.
        now: if held { None } else { now },
        held: held.then_some(0.62),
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
    let scr = screen(&th, r);
    paint::fill_round_rect(surface, scr, th.radius(), th.ground, 255);
    paint::stroke_round_rect(surface, scr, th.radius(), th.line, th.line_alpha.max(26));
    // The bar, which keeps the notice of the card that folded last.
    let b = bar(&th, r);
    paint::fill_round_rect(surface, b, th.radius(), th.card, 255);
    paint::fill_rect(
        surface,
        ShellRect {
            h: th.radius(),
            ..b
        },
        th.card,
    );
    paint::blend_rect(
        surface,
        ShellRect { h: 1, ..b },
        th.line,
        th.line_alpha.max(26),
    );
    let cy = b.y + b.h / 2;
    let now = s.now;
    let in_bar = s
        .cards
        .cards
        .iter()
        .flatten()
        .filter(|c| now.is_none_or(|now| c.folds_at() + SHOW_MS / 2 <= now))
        .filter(|c| now.is_some() || c.folded_ms.is_some())
        .map(|c| c.notice)
        .next();
    let (dot, words) = match in_bar {
        Some(n) => (NOTICES[n].kind.color(&th), NOTICES[n].words),
        None => (th.ok, "すべて動いています"),
    };
    paint::fill_circle(
        surface,
        (b.x + scaled(&th, 14)) as f32,
        cy as f32,
        3.0,
        dot,
        255,
    );
    let _ = paint::text(
        surface,
        b.x + scaled(&th, 24),
        th.text_top(cy, 11),
        th.text(11, th.ink_soft),
        words,
        b.w - scaled(&th, 36),
    );
    // The button that sends a notice, and what was opened.
    let push = push_button(&th, r);
    let (lit, pressed) = if look.trying {
        popover::touched(look, 0)
    } else {
        (0.0, false)
    };
    popover::small_button(
        surface,
        push,
        "知らせを出す",
        ButtonLevel::Normal,
        lit,
        pressed,
        look.trying,
    );
    if let Some(opened) = s.cards.opened {
        let _ = paint::text(
            surface,
            push.right() + scaled(&th, 12),
            th.text_top(push.y + push.h / 2, 12),
            th.text(12, th.ink_soft),
            NOTICES[opened].opens,
            scr.right() - push.right() - scaled(&th, 22),
        );
    }
    let front = s.cards.front(now.unwrap_or(0).max(1));
    let esc = (look.trying && front.is_some()).then_some(1u8);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[esc],
    );
    // The cards, the oldest first so the newer lie over it. Their room is
    // the screen above the bar: a card rises out of the bar.
    let room = ShellRect {
        h: b.y - scr.y,
        ..scr
    };
    let accent = look.live;
    popover::clipped(surface, room, |surface| {
        for at in (0..KEPT).rev() {
            let Some(card) = s.cards.cards[at] else {
                continue;
            };
            let notice = &NOTICES[card.notice];
            let rest = front_rect(&th, r, notice);
            let (rank, came, went, life) = match now {
                Some(now) => {
                    if card.gone_at() <= now || card.shown_ms > now {
                        continue;
                    }
                    let came = progress(now - card.shown_ms, SHOW_MS);
                    let went = now
                        .checked_sub(card.folds_at())
                        .map_or(0.0, |since| ease_out(progress(since, SHOW_MS)));
                    let life = s
                        .held
                        .unwrap_or_else(|| 1.0 - progress(now - card.shown_ms, LIFE_MS));
                    (s.cards.rank(at, now), came, went, life)
                }
                None => {
                    if card.folded_ms.is_some() {
                        continue;
                    }
                    let newer = s.cards.cards[..at]
                        .iter()
                        .flatten()
                        .filter(|c| c.folded_ms.is_none())
                        .count();
                    (newer as f32, 1.0, 0.0, s.held.unwrap_or(1.0))
                }
            };
            if rank > KEPT as f32 - 0.5 {
                continue;
            }
            let inset =
                libm::roundf(STEP_INSET as f32 * th.font_scale as f32 / 100.0 * rank) as i32;
            let mut y = rest.y - libm::roundf(scaled(&th, STEP_Y) as f32 * rank) as i32;
            let mut alpha = (255.0 - STEP_FADE * rank).clamp(0.0, 255.0) / 255.0;
            let rise = scaled(&th, RISE) as f32;
            if came < 1.0 {
                y += libm::roundf(rise * (1.0 - ease_spring(came))) as i32;
                alpha *= ease_out(came);
            }
            y += libm::roundf(rise * went) as i32;
            alpha *= 1.0 - went;
            let at_r = ShellRect {
                x: rest.x + inset,
                y,
                w: rest.w - inset * 2,
                h: rest.h,
            };
            let is_front = front == Some(at) && now.is_none_or(|now| card.folds_at() > now);
            let buttons = is_front.then(|| {
                if look.trying {
                    [popover::touched(look, 2), popover::touched(look, 3)]
                } else if s.held.is_some() {
                    [(look.out(0, TOUCH_MS), false), (0.0, false)]
                } else {
                    [(0.0, false), (0.0, false)]
                }
            });
            layer(surface, kit::grown(at_r, 18), alpha, |surface| {
                draw_card(surface, at_r, notice, accent, Some(life), buttons);
            });
        }
    });
}

fn moving(look: &PartLook) -> bool {
    if look.state == ShellPartStateV1::Hover && !look.trying {
        return look.within(TOUCH_MS);
    }
    let s = shown(look);
    let Some(now) = s.now else {
        return false;
    };
    if !look.trying && !look.within(SHOWN_MS) {
        return false;
    }
    // A card that has come and not gone moves: it rises, its line runs,
    // it steps back or forward, it folds.
    s.cards
        .cards
        .iter()
        .flatten()
        .any(|card| card.shown_ms <= now && card.gone_at() > now)
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = ShellPartStateV1::Running;
    // The cards' times, as the sample keeps them (`Cards::of_tried`).
    look.spring = Spring {
        from: tried.spring_from as f32,
        speed: tried.spring_speed as f32,
        to: tried.spring_to as f32,
        at_ms: tried.spring_at_ms,
    };
    look.value_since_ms = if tried.changed_ms == 0 || now_ms == 0 {
        REST
    } else {
        now_ms.saturating_sub(tried.changed_ms)
    };
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    out.push(push_button(th, r));
    let s = shown(look);
    let now = s.now.unwrap_or(0).max(1);
    if let Some(front) = s.cards.front(now)
        && let Some(card) = s.cards.cards[front]
    {
        let [esc] = keys_at(th, r);
        out.push(esc);
        let [open, later] = card_buttons(th, front_rect(th, r, &NOTICES[card.notice]));
        out.push(open);
        out.push(later);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let cards = Cards::of_tried(tried).kept(now_ms);
    let mut next = cards;
    match control {
        0 => {
            // A notice comes: it stands in front, the oldest gives way.
            let notice = usize::from(cards.pushes) % NOTICES.len();
            next.cards = [
                Some(Card {
                    notice,
                    shown_ms: now_ms,
                    folded_ms: None,
                }),
                cards.cards[0],
                cards.cards[1],
            ];
            next.pushes = (cards.pushes + 1) % 64;
        }
        1..=3 => {
            let front = cards.front(now_ms)?;
            let card = next.cards[front].as_mut()?;
            card.folded_ms = Some(now_ms.max(card.shown_ms + 1));
            if control == 2 {
                next.opened = Some(card.notice);
            }
        }
        _ => return None,
    }
    Some(ShellPartsTryV1 {
        state: ShellPartStateV1::Running,
        ..next.into_tried(tried)
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "toaster",
    group: ShellPartGroupV1::Overlay,
    name: "知らせ",
    role: "下のバーの右端の上に出る知らせ。バーからばねで上がり、下の縁の線が尽きるか「あとで」で、バーへたたまれる。新しいものが前に立ち、古いものは一段下がって薄くなり、前が消えると前へ出る",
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
    play_ms: 1_600,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
