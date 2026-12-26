//! setup-guide（準備の手引き）: the steps that make Claude Code usable on
//! this machine — its package, the network it may reach, the login, one
//! request tried — each with where it stands as the state of the machine
//! says: done, the one to do now with the button that checks it, or still
//! ahead. Checked, a ring turns on the step; done, its check lands and the
//! next step becomes the one to do. A step that cannot be done says why.
//! What is not in place yet is said plainly (the network's hosts are not
//! narrowed down yet).

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{eased, landed};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// A step of getting ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Step<'a> {
    pub name: &'a str,
    /// What it is when it is ahead or to do, and when it is done.
    pub todo: &'a str,
    pub done: &'a str,
    /// Something not in place yet, said under it once it is done.
    pub caveat: Option<&'a str>,
}

/// Where a step stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Stand {
    Ahead,
    /// The one to do now.
    Now,
    /// Being checked, the ring on the motion clock.
    Checking(Option<u64>),
    /// Done, its check landing.
    Done(Option<u64>),
    /// It could not be done, its cross landing.
    Failed(Option<u64>),
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 34)
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

const CHECK: &str = "確かめる";

fn check_rect(th: &ShellThemeV1, row: ShellRect) -> ShellRect {
    let w = widgets::button_width(th, CHECK);
    let h = scaled(th, 22);
    ShellRect {
        x: row.right() - w - scaled(th, 2),
        y: row.y + (row.h - h) / 2,
        w,
        h,
    }
}

/// A step's row in `r`.
fn draw_row(
    surface: &mut Surface<'_>,
    r: ShellRect,
    n: usize,
    step: &Step<'_>,
    stand: Stand,
    why: Option<&str>,
    lit: f32,
    held: bool,
) {
    let th = surface.th;
    let cx = r.x + scaled(&th, 10);
    let name_cy = r.y + scaled(&th, 11);
    let size = scaled(&th, 14);
    match stand {
        Stand::Ahead | Stand::Now => {
            let color = if stand == Stand::Now {
                th.ink_soft
            } else {
                th.ink_dim
            };
            paint::ring(
                surface,
                cx as f32,
                name_cy as f32,
                size as f32 / 2.0 - 1.0,
                1.2,
                color,
                if stand == Stand::Now { 220 } else { 120 },
            );
            let no = format::text(format_args!("{n}"));
            let style = kit::digits(th.text(10, color));
            let w = paint::measure(no.as_str(), style);
            let _ = paint::text(
                surface,
                cx - w / 2,
                th.text_top(name_cy, 10),
                style,
                no.as_str(),
                w + 1,
            );
        }
        Stand::Checking(clock) => spinner::draw_ring(
            surface,
            cx as f32,
            name_cy as f32,
            size as f32,
            Spin::Turning(clock),
        ),
        Stand::Done(since) | Stand::Failed(since) => {
            let which = if matches!(stand, Stand::Done(_)) {
                kit::Mark::Check
            } else {
                kit::Mark::Cross
            };
            kit::mark(
                surface,
                (cx - size / 2) as f32,
                (name_cy - size / 2) as f32,
                size as f32,
                which,
                landed(since),
                spinner::mark_color(&th, which),
            );
        }
    }
    let x = r.x + scaled(&th, 24);
    let has_button = stand == Stand::Now;
    let right = if has_button {
        check_rect(&th, r).x - scaled(&th, 6)
    } else {
        r.right()
    };
    let ahead = stand == Stand::Ahead;
    let _ = paint::text(
        surface,
        x,
        th.text_top(name_cy, 12),
        th.text(12, if ahead { th.ink_dim } else { th.ink })
            .semibold(),
        step.name,
        right - x,
    );
    let detail_cy = name_cy + scaled(&th, 15);
    let (words, color) = match (stand, why) {
        (Stand::Failed(_), Some(why)) => (why, th.attention),
        (Stand::Done(_), _) => (
            step.caveat.unwrap_or(step.done),
            if step.caveat.is_some() {
                th.attention
            } else {
                th.ink_faint
            },
        ),
        (Stand::Checking(_), _) => ("確かめています", th.ink_faint),
        _ => (step.todo, if ahead { th.ink_dim } else { th.ink_soft }),
    };
    let _ = paint::text(
        surface,
        x,
        th.text_top(detail_cy, 11),
        th.text(11, color),
        words,
        right - x,
    );
    if has_button {
        widgets::button(
            surface,
            check_rect(&th, r),
            CHECK,
            ButtonLevel::Normal,
            lit,
            held,
        );
    }
}

// ---- the sample: Claude Code on this machine ------------------------------------------------

const STEPS: [Step<'static>; 4] = [
    Step {
        name: "パッケージ claude-code",
        todo: "pkg add claude-code で入れる",
        done: "入っています（世代 43）",
        caveat: None,
    },
    Step {
        name: "ネットワーク",
        todo: "api.anthropic.com への接続を許す",
        done: "許可しました",
        caveat: Some("許可済み。接続先の絞り込みはまだ効きません"),
    },
    Step {
        name: "ログイン",
        todo: "claude /login。URL を Mac で開く",
        done: "ログインしています",
        caveat: None,
    },
    Step {
        name: "試しに頼む",
        todo: "1 回の質問に答えが返るか",
        done: "答えが返りました（3.2 秒）",
        caveat: None,
    },
];
const WHY: &str = "認証を保存できません（/home が読み取り専用）";
/// How long the sample's check of a step takes.
const CHECK_MS: u64 = 900;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (width(th), head_h(th) + row_h(th) * STEPS.len() as i32)
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, k: usize) -> ShellRect {
    ShellRect {
        y: r.y + head_h(th) + k as i32 * row_h(th),
        h: row_h(th),
        ..r
    }
}

/// What the sample shows: how many steps are done, how the next one
/// stands, and the head's words with what they were before.
fn draw_guide(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    done: usize,
    next: Stand,
    landing: Option<u64>,
    lit: f32,
    held: bool,
    head_was: Option<(&str, f32)>,
) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + head_h(&th) / 2;
    let all = done >= STEPS.len();
    let head = if all {
        format::plain("claude と打てば使えます")
    } else {
        format::text(format_args!(
            "Claude Code を使えるようにする · {} / {}",
            done,
            STEPS.len()
        ))
    };
    let style = th.text(12, if all { th.ok } else { th.ink }).semibold();
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.8;
    kit::text_swap(
        surface,
        ShellRect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: head_h(&th),
        },
        r.x + scaled(&th, 4),
        th.text_top(cy, 12),
        head_was
            .filter(|(w, t)| *t < 1.0 && *w != head.as_str())
            .map(|(w, _)| (w, th.text(12, th.ink).semibold())),
        (head.as_str(), style),
        head_was.map_or(1.0, |(_, t)| t),
        travel,
        ground,
    );
    for (k, step) in STEPS.iter().enumerate() {
        let stand = if k < done {
            Stand::Done(if k + 1 == done { landing } else { None })
        } else if k == done {
            next
        } else {
            Stand::Ahead
        };
        draw_row(
            surface,
            row_rect(&th, r, k),
            k + 1,
            step,
            stand,
            Some(WHY),
            lit,
            held,
        );
    }
}

fn head_words(done: usize) -> format::ShellText {
    format::text(format_args!(
        "Claude Code を使えるようにする · {} / {}",
        done,
        STEPS.len()
    ))
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let clock = (look.clock_ms != 0).then_some(look.clock_ms);
    match look.state {
        ShellPartStateV1::Running => draw_guide(
            surface,
            r,
            look,
            2,
            Stand::Checking(clock),
            None,
            0.0,
            false,
            None,
        ),
        ShellPartStateV1::Done => {
            let was = head_words(3);
            draw_guide(
                surface,
                r,
                look,
                STEPS.len(),
                Stand::Ahead,
                t.filter(|t| *t < kit::MARK_MS),
                0.0,
                false,
                Some((was.as_str(), look.out(0, MOVE_MS))),
            );
        }
        ShellPartStateV1::Failed => draw_guide(
            surface,
            r,
            look,
            2,
            Stand::Failed(t.filter(|t| *t < kit::MARK_MS)),
            None,
            0.0,
            false,
            None,
        ),
        state => draw_guide(
            surface,
            r,
            look,
            2,
            Stand::Now,
            None,
            if state == ShellPartStateV1::Hover {
                look.out(0, TOUCH_MS)
            } else {
                0.0
            },
            false,
            None,
        ),
    }
}

// ---- the sample to try: check the step to do, then the next ------------------------------

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let done = done_of(look.value);
    let touch = look.touch_of(0);
    let lit = widgets::touch_amount(touch, None, false);
    let held = touch == Touch::Pressed;
    if look.state == ShellPartStateV1::Running {
        let t = if moving { look.since_ms } else { u64::MAX };
        if t < CHECK_MS {
            draw_guide(
                surface,
                r,
                look,
                done,
                Stand::Checking(moving.then_some(look.clock_ms)),
                None,
                0.0,
                false,
                None,
            );
        } else {
            let was = head_words(done);
            let s = t - CHECK_MS;
            draw_guide(
                surface,
                r,
                look,
                done + 1,
                Stand::Now,
                (moving && s < kit::MARK_MS).then_some(s),
                lit,
                held,
                Some((was.as_str(), eased((moving).then_some(s), 0, MOVE_MS))),
            );
        }
        return;
    }
    draw_guide(surface, r, look, done, Stand::Now, None, lit, held, None);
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
        return look.state == ShellPartStateV1::Running
            && look.within(CHECK_MS + MOVE_MS.max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

/// The steps done in the sample to try at `now_ms`, and whether a check
/// goes on.
fn done_at(tried: &ShellPartsTryV1, now_ms: u64) -> (usize, bool) {
    let done = done_of(tried.value);
    if tried.state == ShellPartStateV1::Running {
        let checked = now_ms.saturating_sub(tried.at_ms) >= CHECK_MS;
        (done + usize::from(checked), !checked)
    } else {
        (done, false)
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let done = done_of(look.value);
        let (done, checking) = if look.state == ShellPartStateV1::Running {
            let checked = look.at_rest_now() || look.since_ms >= CHECK_MS;
            (done + usize::from(checked), !checked)
        } else {
            (done, false)
        };
        if !checking && done < STEPS.len() {
            out.push(check_rect(th, row_rect(th, r, done)));
        } else if done >= STEPS.len() {
            // All done: the head starts the sample over.
            out.push(ShellRect { h: head_h(th), ..r });
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let (done, checking) = done_at(tried, now_ms);
    if checking {
        return None;
    }
    if done >= STEPS.len() {
        return Some(ShellPartsTryV1::start(tried.part, now_ms));
    }
    Some(ShellPartsTryV1 {
        state: ShellPartStateV1::Running,
        from: Some(ShellPartStateV1::Idle),
        at_ms: now_ms,
        value: (done - FIRST_DONE) as u16,
        was: (done - FIRST_DONE) as u16,
        ..*tried
    })
}

/// The steps the sample starts with done, as the state of the machine
/// would have them; its value counts the steps done after them.
const FIRST_DONE: usize = 2;

fn done_of(value: u16) -> usize {
    (FIRST_DONE + usize::from(value)).min(STEPS.len())
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "setup-guide",
    group: ShellPartGroupV1::Chat,
    name: "準備の手引き",
    role: "Claude Code を使えるようにするまでの段階（パッケージ、ネットワークの許可、ログイン、試しに頼む）を、機械の今の状態から示し、今の段階を確かめる",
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
    play_ms: CHECK_MS + MOVE_MS + kit::MARK_MS + SHOW_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
