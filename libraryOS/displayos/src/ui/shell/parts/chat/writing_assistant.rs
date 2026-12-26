//! writing-assistant（書く手伝い）: Claude Code's changes to a memo the
//! person wrote, shown in the memo's own words: what it would take out is
//! struck through in the horizon color, what it would put in is underlined
//! in the "in order" color. The changes arrive one by one as their records
//! do; until a change has arrived its words are the memo's as they are.
//! Put in, what goes out closes up and fades and what comes in turns to
//! plain ink, and the answer that takes it back is offered. When the memo
//! changed in the meantime the changes are not put in, and it says so.
//!
//! Read for Kagiroi: not a tool that writes for the person, but changes to
//! a Memo proposed by the agent, decided by the person.

extern crate alloc;

use alloc::vec::Vec;

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{eased, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// What a piece of the memo is to the changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Piece {
    /// Words that stay.
    Same,
    /// Words the change would take out.
    Out,
    /// Words the change would put in.
    In,
}

/// How a piece shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct PieceLook {
    /// How wide its words stand, 0.0 (closed up) to 1.0.
    pub width: f32,
    /// How strong its words are.
    pub strength: f32,
    /// How far it is marked as a change (struck or underlined), 0.0 to 1.0.
    pub marked: f32,
}

/// The size of a memo's words.
const PX: u16 = 12;

fn line_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

/// Lays out the pieces in lines `w` wide, each character as wide as its
/// piece's look says, breaking anywhere: (line, x, character, piece).
fn flow<'a>(
    th: &ShellThemeV1,
    pieces: &'a [(Piece, &'a str)],
    looks: &dyn Fn(usize) -> PieceLook,
    w: i32,
) -> Vec<(i32, f32, &'a str, usize)> {
    let style = th.text(PX, th.ink);
    let mut out = Vec::new();
    let (mut line, mut x) = (0, 0.0f32);
    for (k, (_, words)) in pieces.iter().enumerate() {
        let look = looks(k);
        for (at, ch) in words.char_indices() {
            let s = &words[at..at + ch.len_utf8()];
            let cw = paint::measure(s, style) as f32 * look.width.clamp(0.0, 1.0);
            if cw <= 0.0 {
                continue;
            }
            if x + cw > w as f32 && x > 0.0 && !matches!(ch, '。' | '、') {
                line += 1;
                x = 0.0;
                // A line does not start with a space.
                if ch == ' ' {
                    continue;
                }
            }
            out.push((line, x, s, k));
            x += cw;
        }
    }
    out
}

/// The memo's words in `r`, each piece as `looks` says.
pub(in super::super) fn draw_memo(
    surface: &mut Surface<'_>,
    r: ShellRect,
    pieces: &[(Piece, &str)],
    looks: &dyn Fn(usize) -> PieceLook,
    ground: Rgb,
) {
    let th = surface.th;
    let lh = line_h(&th);
    let chars = flow(&th, pieces, looks, r.w);
    for (line, x, s, k) in chars {
        let (kind, _) = pieces[k];
        let look = looks(k);
        let cy = r.y + line * lh + lh / 2;
        let marked = look.marked.clamp(0.0, 1.0);
        let color = match kind {
            Piece::Same => th.ink,
            Piece::Out => paint::mix(th.ink, th.brand_low, marked),
            Piece::In => paint::mix(th.ink, th.ok, marked),
        };
        let strength = look.strength.clamp(0.0, 1.0)
            * if kind == Piece::Out {
                1.0 - 0.35 * marked
            } else {
                1.0
            };
        let style = th.text(PX, kit::faded(ground, color, strength));
        let px = r.x + libm::roundf(x) as i32;
        let cw = kit::text_in(surface, r, px, th.text_top(cy, PX), style, s);
        let cw = (cw as f32 * look.width.clamp(0.0, 1.0)) as i32;
        if marked > 0.0 && cw > 0 {
            let (y, color) = match kind {
                Piece::Out => (cy, th.brand_low),
                Piece::In => (cy + kit::line_h(style) / 2, th.ok),
                Piece::Same => continue,
            };
            let mark = kit::intersect(
                ShellRect {
                    x: px,
                    y,
                    w: cw.max(1),
                    h: 1,
                },
                r,
            );
            paint::blend_rect(
                surface,
                mark,
                color,
                (230.0 * marked * look.strength.clamp(0.0, 1.0)) as u8,
            );
        }
    }
}

/// How many lines the pieces take `w` wide as `looks` says.
fn lines_of(
    th: &ShellThemeV1,
    pieces: &[(Piece, &str)],
    looks: &dyn Fn(usize) -> PieceLook,
    w: i32,
) -> i32 {
    flow(th, pieces, looks, w)
        .last()
        .map_or(0, |(line, _, _, _)| line + 1)
}

// ---- the sample: a memo about accept4 ------------------------------------------------------

const MEMO: &str = "Memo · accept4 の調べ";
const PIECES: [(Piece, &str); 7] = [
    (Piece::Same, "待機中に displayos が CPU を使う。accept4 が"),
    (Piece::Out, "たくさん呼ばれてるっぽい"),
    (Piece::In, "毎秒 約 5,000 回呼ばれる"),
    (Piece::Same, "。原因は"),
    (Piece::Out, "まだ"),
    (Piece::In, "待たずに確かめ続けること"),
    (Piece::Same, "。"),
];
/// The changes, as the pieces they are made of, and when each arrives.
const CHANGES: [(usize, usize, u64); 2] = [(1, 2, 400), (4, 5, 1_100)];
/// When the sample's changes have all come.
const END_MS: u64 = 1_500;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

fn buttons_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

/// How the sample's pieces stand.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stand {
    /// How many changes have arrived, and since when the last did.
    arrived: usize,
    arrived_ms: Option<u64>,
    /// How far they are put in (0.0 to 1.0); and how far left as they were.
    put: f32,
    left: f32,
}

impl Stand {
    fn look(&self, k: usize) -> PieceLook {
        let (kind, _) = PIECES[k];
        let change = CHANGES
            .iter()
            .position(|(out, put, _)| *out == k || *put == k);
        let here = change.is_none_or(|c| c < self.arrived);
        let coming = match (change, self.arrived_ms) {
            (Some(c), Some(since)) if c + 1 == self.arrived => eased(Some(since), 0, SHOW_MS),
            _ => 1.0,
        };
        match kind {
            Piece::Same => PieceLook {
                width: 1.0,
                strength: 1.0,
                marked: 0.0,
            },
            Piece::Out if !here => PieceLook {
                width: 1.0,
                strength: 1.0,
                marked: 0.0,
            },
            Piece::Out => PieceLook {
                width: 1.0 - self.put,
                strength: 1.0 - self.put,
                marked: coming * (1.0 - self.put) * (1.0 - self.left),
            },
            Piece::In if !here => PieceLook {
                width: 0.0,
                strength: 0.0,
                marked: 0.0,
            },
            Piece::In => PieceLook {
                width: coming * (1.0 - self.left),
                strength: coming * (1.0 - self.left),
                marked: 1.0 - self.put,
            },
        }
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    let w = width(th) - scaled(th, 8);
    let all = Stand {
        arrived: CHANGES.len(),
        arrived_ms: None,
        put: 0.0,
        left: 0.0,
    };
    let lines = lines_of(th, &PIECES, &|k| all.look(k), w);
    (
        width(th),
        head_h(th) + lines * line_h(th) + scaled(th, 8) + buttons_h(th),
    )
}

/// The buttons of the sample in `r`, as the state offers them: put in and
/// leave; once put in, only take back.
fn buttons(th: &ShellThemeV1, r: ShellRect, done: bool) -> ([(ShellRect, &'static str); 2], usize) {
    let h = scaled(th, 24);
    let y = r.bottom() - h - scaled(th, 2);
    let first = if done { "戻す" } else { "直しを入れる" };
    let w0 = widgets::button_width(th, "直しを入れる");
    let w1 = widgets::button_width(th, "元のまま");
    let all = [
        (
            ShellRect {
                x: r.x + scaled(th, 4),
                y,
                w: w0,
                h,
            },
            first,
        ),
        (
            ShellRect {
                x: r.x + scaled(th, 4) + w0 + scaled(th, 6),
                y,
                w: w1,
                h,
            },
            "元のまま",
        ),
    ];
    (all, if done { 1 } else { 2 })
}

/// Draws the sample: the head saying `note` (in `note_ink`, the ring
/// turning while changes come), the memo as `stand` says, the buttons.
fn draw_sample(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    stand: Stand,
    note: (&str, Rgb),
    note_was: Option<(&str, f32)>,
    ring: Option<Option<u64>>,
    buttons_now: Option<(bool, [f32; 2], Option<u8>)>,
) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + head_h(&th) / 2;
    let x = r.x + scaled(&th, 4);
    let mw = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        th.text(11, th.ink_faint),
        MEMO,
        r.w / 2,
    );
    let mut nx = x + mw + scaled(&th, 10);
    if let Some(clock) = ring {
        let size = scaled(&th, 11);
        spinner::draw_ring(
            surface,
            (nx + size / 2) as f32,
            cy as f32,
            size as f32,
            Spin::Turning(clock),
        );
        nx += size + scaled(&th, 6);
    }
    let clip = ShellRect {
        x: nx,
        y: r.y,
        w: (r.right() - nx).max(0),
        h: head_h(&th),
    };
    let (words, ink) = note;
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    kit::text_swap(
        surface,
        clip,
        nx,
        th.text_top(cy, 11),
        note_was
            .filter(|(_, t)| *t < 1.0)
            .map(|(w, _)| (w, th.text(11, th.ink_faint))),
        (words, th.text(11, ink)),
        note_was.map_or(1.0, |(_, t)| t),
        travel,
        ground,
    );
    let memo = ShellRect {
        x,
        y: r.y + head_h(&th) + scaled(&th, 2),
        w: r.w - scaled(&th, 8),
        h: r.h - head_h(&th) - buttons_h(&th) - scaled(&th, 2),
    };
    draw_memo(surface, memo, &PIECES, &|k| stand.look(k), ground);
    if let Some((done, lit, held)) = buttons_now {
        let (all, n) = buttons(&th, r, done);
        for (k, (b, words)) in all[..n].iter().enumerate() {
            widgets::button(
                surface,
                *b,
                words,
                if k == 0 && !done {
                    ButtonLevel::Primary
                } else {
                    ButtonLevel::Normal
                },
                lit[k],
                held == Some(k as u8),
            );
        }
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let all = Stand {
        arrived: CHANGES.len(),
        arrived_ms: None,
        put: 0.0,
        left: 0.0,
    };
    match look.state {
        ShellPartStateV1::Running => {
            // The first change has come, the second is awaited.
            draw_sample(
                surface,
                r,
                look,
                Stand {
                    arrived: 1,
                    arrived_ms: t.filter(|t| *t < SHOW_MS),
                    ..all
                },
                ("直しを書いています · 1 か所目", th.ink_faint),
                None,
                Some((look.clock_ms != 0).then_some(look.clock_ms)),
                None,
            );
        }
        ShellPartStateV1::Done => {
            let put = eased(t, 0, MOVE_MS * 2);
            draw_sample(
                surface,
                r,
                look,
                Stand { put, ..all },
                ("Memo に入れました", th.ok),
                Some(("直しの案 2 か所", look.out(0, MOVE_MS))),
                None,
                Some((true, [0.0; 2], None)),
            );
        }
        ShellPartStateV1::Failed => draw_sample(
            surface,
            r,
            look,
            all,
            ("Memo が先に変わったので入れていません", th.attention),
            Some(("直しの案 2 か所", look.out(0, MOVE_MS))),
            None,
            Some((false, [0.0; 2], None)),
        ),
        state => draw_sample(
            surface,
            r,
            look,
            all,
            ("直しの案 2 か所", th.ink_soft),
            None,
            None,
            Some((
                false,
                [
                    if state == ShellPartStateV1::Hover {
                        look.out(0, TOUCH_MS)
                    } else {
                        0.0
                    },
                    0.0,
                ],
                None,
            )),
        ),
    }
}

// ---- the sample to try: the changes come; put in, taken back, or left ------------------------

/// The sample's value: what was decided — nothing yet, put in, left as it was.
const PUT: u16 = 1;
const LEFT: u16 = 2;

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = if moving { look.since_ms } else { u64::MAX };
    if t < END_MS {
        let times: [u64; 2] = core::array::from_fn(|k| CHANGES[k].2);
        let (n, since) = super::ai_answer::arrived(&times, t);
        let count = super::super::super::format::text(format_args!(
            "直しを書いています · {} か所目",
            n.max(1)
        ));
        draw_sample(
            surface,
            r,
            look,
            Stand {
                arrived: n,
                arrived_ms: (n > 0 && since < SHOW_MS).then_some(since),
                put: 0.0,
                left: 0.0,
            },
            (count.as_str(), th.ink_faint),
            None,
            Some((look.clock_ms != 0).then_some(look.clock_ms)),
            None,
        );
        return;
    }
    let since = value_since(look);
    let (v, was) = (look.value, look.was);
    let toward = |bit: u16, length: u64| {
        let k = eased(since, 0, length);
        match (was & bit != 0, v & bit != 0) {
            (false, true) => k,
            (true, false) => 1.0 - k,
            (_, on) => f32::from(u8::from(on)),
        }
    };
    let put = toward(PUT, MOVE_MS * 2);
    let left = toward(LEFT, MOVE_MS);
    let note = |value: u16| match value {
        PUT => "Memo に入れました",
        LEFT => "元のままにしました",
        _ => "直しの案 2 か所",
    };
    let ink = match v {
        PUT => th.ok,
        LEFT => th.ink_faint,
        _ => th.ink_soft,
    };
    let came = (moving && t - END_MS < MOVE_MS).then(|| t - END_MS);
    let note_was = if v != was && since.is_some() {
        Some((note(was), eased(since, 0, MOVE_MS)))
    } else {
        came.map(|c| ("直しを書いています · 2 か所目", eased(Some(c), 0, MOVE_MS)))
    };
    let lit = [look.lit(0), look.lit(1)];
    let held = look
        .touch
        .and_then(|(at, touch)| (touch == Touch::Pressed).then_some(at));
    draw_sample(
        surface,
        r,
        look,
        Stand {
            arrived: CHANGES.len(),
            arrived_ms: None,
            put,
            left,
        },
        (note(v), ink),
        note_was,
        None,
        (v != LEFT).then_some((v == PUT, lit, held)),
    );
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
    if look.trying {
        return look.within(END_MS + MOVE_MS) || look.value_within(MOVE_MS * 2);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(MOVE_MS * 2),
        ShellPartStateV1::Failed => look.within(MOVE_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let ended = look.at_rest_now() || look.since_ms >= END_MS;
    if look.trying && ended && look.value != LEFT {
        let (all, n) = buttons(th, r, look.value == PUT);
        for (b, _) in &all[..n] {
            out.push(*b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if now_ms.saturating_sub(tried.at_ms) < END_MS {
        return None;
    }
    let next = match (tried.value, control) {
        // Put in, or taken back out.
        (PUT, 0) => 0,
        (_, 0) => PUT,
        (PUT, 1) => return None,
        (_, 1) => LEFT,
        _ => return None,
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "writing-assistant",
    group: ShellPartGroupV1::Chat,
    name: "書く手伝い",
    role: "本人の Memo に、エージェントの直しの案を Memo の文の中で示す（消す所に線、足す所に下線）。入れる・元のまま・戻すを選ぶ",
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
    play_ms: END_MS + MOVE_MS * 2,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
