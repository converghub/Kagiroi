//! smart-recommendation（直せる点の提案）: something that could be mended,
//! found in the records — what it is, what the records say of it and which
//! records — with the answer that asks Claude Code to look into it and the
//! one that puts it off. Nothing sparkles: it shows what was measured and
//! where. Asked, the button becomes a ring while the request goes; taken,
//! a check says Claude Code is on it. When Claude Code cannot take it (not
//! logged in) it says how to log in. Put off, it folds into a line that
//! brings it back.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{eased, landed};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::cited_answer::Kind;

/// A point that could be mended, as the records show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Finding<'a> {
    pub what: &'a str,
    /// What the records say, and of which kind they are.
    pub seen: &'a str,
    pub kind: Kind,
    /// Why it matters now.
    pub why: &'a str,
}

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

// ---- the sample: the busy accept4, as the records show it -------------------------------

const FINDING: Finding<'static> = Finding {
    what: "displayos の accept4 の空回り",
    seen: "待機中に毎秒 約 5,000 回、戻り値はすべて EAGAIN",
    kind: Kind::Calls,
    why: "待機中の CPU が 0.9 コア（直近 10 秒）",
};
const ASK: &str = "Claude に頼む";
const LATER: &str = "今はしない";
/// How long the sample's request takes to be taken.
const ASK_MS: u64 = 800;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (width(th), scaled(th, 124))
}

fn buttons(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 2] {
    let h = scaled(th, 24);
    let y = r.bottom() - h - scaled(th, 2);
    let w0 = widgets::button_width(th, ASK);
    let w1 = widgets::button_width(th, LATER);
    let x = r.x + scaled(th, 4);
    [
        ShellRect { x, y, w: w0, h },
        ShellRect {
            x: x + w0 + scaled(th, 6),
            y,
            w: w1,
            h,
        },
    ]
}

/// How the request of the sample stands.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Asked {
    Not,
    Going(Option<u64>),
    Taken(Option<u64>),
    Refused(Option<u64>),
}

/// What the sample shows.
struct Card {
    asked: Asked,
    asked_t: f32,
    /// Put off, how far.
    off: f32,
    lit: [f32; 2],
    held: Option<usize>,
}

fn draw_card(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, c: &Card) {
    let th = surface.th;
    let ground = look.ground;
    let x = r.x + scaled(&th, 4);
    let w = r.w - scaled(&th, 8);
    let head_cy = r.y + scaled(&th, 10);
    let open = 1.0 - c.off;
    // Put off: one line that brings it back.
    if c.off > 0.0 {
        let _ = paint::text(
            surface,
            x,
            th.text_top(head_cy, 11),
            th.text(11, kit::faded(ground, th.ink_faint, c.off)),
            "しばらく出しません · accept4 の空回り",
            w,
        );
        if open <= 0.0 {
            return;
        }
    }
    let ink = |color: Rgb| kit::faded(ground, color, open);
    // The head: where it was found, and the kind of record.
    let kind_style = th.text(10, ink(th.ink_faint));
    let kw = paint::measure(FINDING.kind.words(), kind_style) + scaled(&th, 10);
    let tag = ShellRect {
        x: r.right() - scaled(&th, 4) - kw,
        y: head_cy - scaled(&th, 7),
        w: kw,
        h: scaled(&th, 14),
    };
    if c.off <= 0.0 {
        let _ = paint::text(
            surface,
            x,
            th.text_top(head_cy, 11),
            th.text(11, ink(th.ink_faint)),
            "記録から見つけた直せる点",
            tag.x - x,
        );
    }
    paint::stroke_round_rect(
        surface,
        tag,
        scaled(&th, 3),
        th.line,
        (f32::from(th.line_alpha.max(40)) * open) as u8,
    );
    let _ = paint::text(
        surface,
        tag.x + scaled(&th, 5),
        th.text_top(head_cy, 10),
        kind_style,
        FINDING.kind.words(),
        kw,
    );
    let title_cy = head_cy + scaled(&th, 20);
    let _ = paint::text(
        surface,
        x,
        th.text_top(title_cy, 13),
        th.text(13, ink(th.ink)).semibold(),
        FINDING.what,
        w,
    );
    let seen_cy = title_cy + scaled(&th, 19);
    let _ = paint::text(
        surface,
        x,
        th.text_top(seen_cy, 12),
        th.text(12, ink(th.ink_soft)),
        FINDING.seen,
        w,
    );
    let why_cy = seen_cy + scaled(&th, 17);
    let _ = paint::text(
        surface,
        x,
        th.text_top(why_cy, 11),
        th.text(11, ink(th.ink_faint)),
        FINDING.why,
        w,
    );
    // The answers, or what came of asking.
    let b = buttons(&th, r);
    let bcy = b[0].y + b[0].h / 2;
    match c.asked {
        Asked::Not => {
            if open >= 1.0 {
                widgets::button(
                    surface,
                    b[0],
                    ASK,
                    ButtonLevel::Primary,
                    c.lit[0],
                    c.held == Some(0),
                );
                widgets::button(
                    surface,
                    b[1],
                    LATER,
                    ButtonLevel::Quiet,
                    c.lit[1],
                    c.held == Some(1),
                );
            }
        }
        Asked::Going(clock) => {
            let size = scaled(&th, 12);
            spinner::draw_ring(
                surface,
                (x + size / 2) as f32,
                bcy as f32,
                size as f32,
                Spin::Turning(clock),
            );
            let _ = paint::text(
                surface,
                x + size + scaled(&th, 7),
                th.text_top(bcy, 12),
                th.text(12, kit::faded(ground, th.ink_soft, c.asked_t)),
                "Claude に頼んでいます",
                w,
            );
        }
        Asked::Taken(since) | Asked::Refused(since) => {
            let taken = matches!(c.asked, Asked::Taken(_));
            let which = if taken {
                kit::Mark::Check
            } else {
                kit::Mark::Cross
            };
            let size = scaled(&th, 12);
            kit::mark(
                surface,
                x as f32,
                (bcy - size / 2) as f32,
                size as f32,
                which,
                landed(since),
                spinner::mark_color(&th, which),
            );
            let words = if taken {
                "Claude が調べています"
            } else {
                "Claude Code にログインしていません · claude /login"
            };
            let color = if taken { th.ink_soft } else { th.attention };
            let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
            kit::text_swap(
                surface,
                ShellRect {
                    x: x + size + scaled(&th, 7),
                    y: bcy - scaled(&th, 10),
                    w: w - size - scaled(&th, 7),
                    h: scaled(&th, 20),
                },
                x + size + scaled(&th, 7),
                th.text_top(bcy, 12),
                (c.asked_t < 1.0).then(|| ("Claude に頼んでいます", th.text(12, th.ink_soft))),
                (words, th.text(12, color)),
                c.asked_t,
                travel,
                ground,
            );
        }
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let mut c = Card {
        asked: Asked::Not,
        asked_t: 1.0,
        off: 0.0,
        lit: [0.0; 2],
        held: None,
    };
    match look.state {
        ShellPartStateV1::Hover => c.lit[0] = look.out(0, TOUCH_MS),
        ShellPartStateV1::Running => {
            c.asked = Asked::Going((look.clock_ms != 0).then_some(look.clock_ms));
            c.asked_t = look.out(0, SHOW_MS);
        }
        ShellPartStateV1::Done => {
            c.asked = Asked::Taken(t.filter(|t| *t < kit::MARK_MS));
            c.asked_t = look.out(0, MOVE_MS);
        }
        ShellPartStateV1::Failed => {
            c.asked = Asked::Refused(t.filter(|t| *t < kit::MARK_MS));
            c.asked_t = look.out(0, MOVE_MS);
        }
        ShellPartStateV1::Disabled => c.off = look.out(0, MOVE_MS),
        _ => {}
    }
    draw_card(surface, r, look, &c);
}

// ---- the sample to try: ask, or put it off ------------------------------------------------

/// The sample's value: put off.
const OFF: u16 = 1;

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let held = look
        .touch
        .and_then(|(at, touch)| (touch == Touch::Pressed).then_some(usize::from(at)));
    let vs = (look.value_since_ms != super::super::REST && look.clock_ms != 0)
        .then_some(look.value_since_ms);
    let k = eased(vs, 0, MOVE_MS);
    let off = match (look.was & OFF != 0, look.value & OFF != 0) {
        (false, true) => k,
        (true, false) => 1.0 - k,
        (_, on) => f32::from(u8::from(on)),
    };
    let mut c = Card {
        asked: Asked::Not,
        asked_t: 1.0,
        off,
        lit: [look.lit(0), look.lit(1)],
        held,
    };
    if look.state == ShellPartStateV1::Running {
        c.asked = Asked::Going(moving.then_some(look.clock_ms));
        c.asked_t = look.out(0, SHOW_MS);
    } else if look.state == ShellPartStateV1::Done {
        let t = moving.then_some(look.since_ms);
        c.asked = Asked::Taken(t.filter(|t| *t < kit::MARK_MS));
        c.asked_t = look.out(0, MOVE_MS);
    }
    draw_card(surface, r, look, &c);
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

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running && !look.at_rest_now() && look.since_ms >= ASK_MS {
        look.state = ShellPartStateV1::Done;
        look.from = Some(ShellPartStateV1::Running);
        look.since_ms -= ASK_MS;
    } else if tried.state == ShellPartStateV1::Running && look.at_rest_now() {
        look.state = ShellPartStateV1::Done;
        look.from = None;
    }
    look
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return match look.state {
            ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
            ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
            _ => false,
        } || look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        ShellPartStateV1::Disabled => look.within(MOVE_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        if look.value & OFF != 0 {
            out.push(ShellRect {
                h: scaled(th, 20),
                ..r
            });
        } else if look.state == ShellPartStateV1::Idle {
            for b in buttons(th, r) {
                out.push(b);
            }
        } else if look.state == ShellPartStateV1::Done {
            // Taken: pressed, the sample starts over.
            out.push(buttons(th, r)[0]);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    if tried.value & OFF != 0 {
        return Some(tried.valued(0, now_ms));
    }
    match (look.state, control) {
        (ShellPartStateV1::Idle, 0) => Some(tried.going(ShellPartStateV1::Running, now_ms)),
        (ShellPartStateV1::Idle, 1) => Some(tried.valued(OFF, now_ms)),
        (ShellPartStateV1::Done, _) => Some(ShellPartsTryV1::start(tried.part, now_ms)),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "smart-recommendation",
    group: ShellPartGroupV1::Chat,
    name: "直せる点の提案",
    role: "記録から見つけた直せる点（例: accept4 の空回り）を、記録の値と種類とともに示し、Claude に頼むか後にするかを選ぶ。動いているように見せる演出はしない",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: ASK_MS + MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
