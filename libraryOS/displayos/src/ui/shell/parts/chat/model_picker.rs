//! model-picker（モデルを選ぶ）: which agent the person's requests go
//! to — Claude Code or Codex in the guest, or Claude on the host through
//! MCP — each with what it is and whether it can take work now. The one
//! chosen is marked by a band that moves on a spring: chosen again on its
//! way, it carries on from where it is. Choosing one checks it first: a
//! ring turns on its row while the check goes on; it is taken with a check,
//! or, when it cannot work (not logged in), the band goes back to the one
//! before and the row says what is missing.
//!
//! Read for Kagiroi: not a list of models, but the agents in and around
//! the guest.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{
    MOVE_MS, SPRING_REST_PX, SPRING_REST_PX_PER_S, SWAP_PX, TOUCH_MS,
};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::base::badge::{self, Tag};
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{eased, landed};
use super::super::motion::spring::Spring;
use super::super::{
    Controls, PartLook, PartV1, SPRING, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{self, Who};

/// Whether an agent can take work now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Can {
    Yes,
    /// It needs a login first.
    NeedsLogin,
    /// It is reached from outside the guest.
    Reached,
}

/// An agent the person can choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Agent<'a> {
    pub who: Who,
    pub what: &'a str,
    pub can: Can,
}

/// How high a row is.
pub(in super::super) fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 36)
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

/// The band under the rows, `at` rows from the top of `rows` (a part of a
/// row: its edge rows of pixels as strong as it covers them, so it glides
/// without stepping).
pub(in super::super) fn draw_band(
    surface: &mut Surface<'_>,
    rows: ShellRect,
    rh: i32,
    at: f32,
    accent: Rgb,
) {
    let top = rows.y as f32 + at * rh as f32;
    let bottom = top + rh as f32;
    let (first, last) = (libm::floorf(top) as i32, libm::ceilf(bottom) as i32);
    for y in first.max(rows.y)..last.min(rows.bottom()) {
        let cover = ((y + 1) as f32).min(bottom) - (y as f32).max(top);
        if cover <= 0.0 {
            continue;
        }
        let row = ShellRect {
            x: rows.x,
            y,
            w: rows.w,
            h: 1,
        };
        paint::blend_rect(surface, row, accent, (30.0 * cover) as u8);
        paint::blend_rect(
            surface,
            ShellRect {
                w: (rows.w.min(2)).max(1),
                ..row
            },
            accent,
            (230.0 * cover) as u8,
        );
    }
}

/// Where a band on `spring` stands at `now_ms`, in rows of `row_px`
/// pixels: where it goes once it rests (by the same bounds as `moving`),
/// so that the last frame drawn while it moves is its look at rest.
pub(in super::super) fn band_at(spring: &Spring, now_ms: u64, row_px: f32) -> f32 {
    // From the moment the spring comes to rest for good it stands exactly
    // where it went: a test of rest at each moment alone turns true and
    // false again as the spring swings through its target, and the band
    // then moves by parts of a pixel after its cell stopped being drawn
    // again (a blink in the recording).
    kit::spring_settled(spring, now_ms, row_px).0
}

/// What a row says at its right end in a state.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Right {
    Tag,
    /// Being checked: the ring on the motion clock.
    Checking(Option<u64>),
    /// Taken, its check landing.
    Taken(Option<u64>),
    /// Refused, its cross landing.
    Refused(Option<u64>),
}

fn tag_of(th: &ShellThemeV1, can: Can) -> Tag<'static> {
    match can {
        Can::Yes => Tag {
            words: "使える",
            color: th.ok,
            mark: None,
        },
        Can::NeedsLogin => Tag {
            words: "ログインが要る",
            color: th.attention,
            mark: None,
        },
        Can::Reached => Tag {
            words: "MCP でつながる",
            color: th.ink_soft,
            mark: None,
        },
    }
}

/// An agent's row in `r`.
fn draw_row(
    surface: &mut Surface<'_>,
    r: ShellRect,
    agent: &Agent<'_>,
    right: Right,
    lit: f32,
    pressed: bool,
    dim: bool,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    if (lit > 0.0 || pressed) && !dim {
        let wash = if pressed {
            Touch::Pressed.wash()
        } else {
            (f32::from(Touch::Hover.wash()) * lit) as u8
        };
        paint::fill_round_rect(surface, r, scaled(&th, 5), th.line, wash);
    }
    let cy = r.y + r.h / 2;
    let x = r.x + scaled(&th, 10);
    let right_x = r.right() - scaled(&th, 8);
    let tag = match right {
        Right::Tag => Some(tag_of(&th, agent.can)),
        Right::Taken(_) => Some(Tag {
            words: "これに頼む",
            color: th.ok,
            mark: Some(kit::Mark::Check),
        }),
        Right::Refused(_) => Some(Tag {
            words: "ログインが要る",
            color: th.attention,
            mark: Some(kit::Mark::Cross),
        }),
        Right::Checking(_) => None,
    };
    let tag_w = tag.map_or(scaled(&th, 70), |t| badge::width(&th, &t));
    let words_right = right_x - tag_w - scaled(&th, 8);
    let _ = ai_answer::draw_who(
        surface,
        x,
        cy - scaled(&th, 7),
        words_right,
        agent.who,
        "",
        accent,
        ground,
        if dim { 0.5 } else { 1.0 },
    );
    let _ = paint::text(
        surface,
        x + ai_answer::who_d(&th) + scaled(&th, 7),
        th.text_top(cy + scaled(&th, 9), 11),
        th.text(11, if dim { th.ink_dim } else { th.ink_faint }),
        agent.what,
        (words_right - x - ai_answer::who_d(&th) - scaled(&th, 7)).max(0),
    );
    match right {
        Right::Checking(clock) => {
            let size = scaled(&th, 12);
            spinner::draw_ring(
                surface,
                (right_x - size / 2) as f32,
                cy as f32,
                size as f32,
                Spin::Turning(clock),
            );
            let style = th.text(11, th.ink_faint);
            let words = "確かめています";
            let _ = paint::text_right(
                surface,
                right_x - size - scaled(&th, 6),
                th.text_top(cy, 11),
                style,
                words,
                scaled(&th, 100),
            );
        }
        _ => {
            if let Some(tag) = tag {
                let tag = if dim {
                    Tag {
                        color: th.ink_dim,
                        ..tag
                    }
                } else {
                    tag
                };
                let drawn = match right {
                    Right::Taken(since) | Right::Refused(since) => landed(since),
                    _ => 1.0,
                };
                badge::draw_tag(surface, right_x, cy, &tag, None, 1.0, drawn, ground);
            }
        }
    }
}

// ---- the sample: the agents of this machine ---------------------------------------------

const AGENTS: [Agent<'static>; 3] = [
    Agent {
        who: Who::Guest,
        what: "ゲスト · 画面を使わない実行",
        can: Can::Yes,
    },
    Agent {
        who: Who::Codex,
        what: "ゲスト · codex login がまだ",
        can: Can::NeedsLogin,
    },
    Agent {
        who: Who::Host,
        what: "Mac · ビルドと複製した VM",
        can: Can::Reached,
    },
];
/// How long choosing one checks it.
const CHECK_MS: u64 = 700;
/// The pixels a row is drawn as at the look's normal text size: the
/// spring moves in rows, and rests by the pixels they are drawn as.
const ROW_PX: f32 = 36.0;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th) + row_h(th) * AGENTS.len() as i32 + scaled(th, 2),
    )
}

fn rows_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        y: r.y + head_h(th),
        h: row_h(th) * AGENTS.len() as i32,
        ..r
    }
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, k: usize) -> ShellRect {
    let rows = rows_rect(th, r);
    ShellRect {
        y: rows.y + k as i32 * row_h(th),
        h: row_h(th),
        ..rows
    }
}

/// What the sample shows.
struct Pick<'a> {
    band: f32,
    rights: [Right; 3],
    lit: [f32; 3],
    held: Option<usize>,
    note: (&'a str, Rgb),
    note_was: Option<(&'a str, f32)>,
    dim: bool,
}

fn draw_pick(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, pick: &Pick<'_>) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + head_h(&th) / 2;
    let x = r.x + scaled(&th, 4);
    let lw = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        th.text(11, th.ink_faint),
        "頼む相手",
        scaled(&th, 80),
    );
    let nx = x + lw + scaled(&th, 10);
    let clip = ShellRect {
        x: nx,
        y: r.y,
        w: (r.right() - nx).max(0),
        h: head_h(&th),
    };
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    let (words, ink) = pick.note;
    kit::text_swap(
        surface,
        clip,
        nx,
        th.text_top(cy, 11),
        pick.note_was
            .filter(|(_, t)| *t < 1.0)
            .map(|(w, _)| (w, th.text(11, th.ink_faint))),
        (words, th.text(11, ink)),
        pick.note_was.map_or(1.0, |(_, t)| t),
        travel,
        ground,
    );
    let rows = rows_rect(&th, r);
    if !pick.dim {
        kit::inside(surface, rows, |surface, at| {
            let shifted = ShellRect {
                x: at.x,
                y: at.y,
                ..rows
            };
            draw_band(surface, shifted, row_h(&th), pick.band, look.live);
        });
    }
    for (k, agent) in AGENTS.iter().enumerate() {
        draw_row(
            surface,
            row_rect(&th, r, k),
            agent,
            pick.rights[k],
            pick.lit[k],
            pick.held == Some(k),
            pick.dim,
            look.live,
            ground,
        );
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let clock = (look.clock_ms != 0).then_some(look.clock_ms);
    let to = |from: f32, to: f32| -> f32 {
        match t {
            Some(t) => band_at(
                &Spring {
                    from,
                    speed: 0.0,
                    to,
                    at_ms: 0,
                },
                t,
                ROW_PX,
            ),
            None => to,
        }
    };
    let mut pick = Pick {
        band: 0.0,
        rights: [Right::Tag; 3],
        lit: [0.0; 3],
        held: None,
        note: ("今は Claude", th.ink_soft),
        note_was: None,
        dim: false,
    };
    match look.state {
        ShellPartStateV1::Hover => pick.lit[2] = look.out(0, TOUCH_MS),
        ShellPartStateV1::Pressed => {
            pick.held = Some(2);
            pick.band = to(0.0, 2.0);
        }
        ShellPartStateV1::Running => {
            pick.band = 2.0;
            pick.rights[2] = Right::Checking(clock);
            pick.note = ("ホスト側の Claude を確かめています", th.ink_faint);
        }
        ShellPartStateV1::Done => {
            pick.band = 2.0;
            pick.rights[2] = Right::Taken(t.filter(|t| *t < kit::MARK_MS));
            pick.note = ("ホスト側の Claude に替えました", th.ok);
            pick.note_was = Some(("ホスト側の Claude を確かめています", look.out(0, MOVE_MS)));
        }
        ShellPartStateV1::Failed => {
            // Codex was chosen and cannot work: the band goes back.
            pick.band = to(1.0, 0.0);
            pick.rights[1] = Right::Refused(t.filter(|t| *t < kit::MARK_MS));
            pick.note = ("Codex は codex login が要ります", th.attention);
            pick.note_was = Some(("Codex を確かめています", look.out(0, MOVE_MS)));
        }
        ShellPartStateV1::Disabled => {
            pick.dim = true;
            pick.note = ("作業中は替えられません", th.ink_dim);
        }
        ShellPartStateV1::Idle => {}
    }
    draw_pick(surface, r, look, &pick);
}

// ---- the sample to try: choose an agent, checked first ----------------------------------

/// The sample's value: the row chosen (two bits) and the one before it
/// (two bits more).
fn chosen(v: u16) -> usize {
    usize::from(v & 3).min(AGENTS.len() - 1)
}

fn before(v: u16) -> usize {
    usize::from((v >> 2) & 3).min(AGENTS.len() - 1)
}

/// Whether the agent of row `k` is taken when it is checked.
fn takes(k: usize) -> bool {
    AGENTS[k].can != Can::NeedsLogin
}

/// The sample's spring as it stands at `now_ms`: the one pressed, and, once
/// a refused check ended, the way back to the one before.
fn spring_of(look: &PartLook) -> Spring {
    let spring = look.spring;
    let v = look.value;
    let refused = look.value_since_ms != super::super::REST
        && !takes(chosen(v))
        && look.value_since_ms >= CHECK_MS
        && chosen(v) != before(v);
    if refused {
        let back_at = spring.at_ms + CHECK_MS;
        spring.retarget(SPRING, before(v) as f32, back_at)
    } else {
        spring
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let v = look.value;
    let since = (look.value_since_ms != super::super::REST && look.clock_ms != 0)
        .then_some(look.value_since_ms);
    let k = chosen(v);
    let prev = before(v);
    let changed = k != prev && since.is_some();
    let spring = spring_of(look);
    let band = if look.clock_ms == 0 {
        if takes(k) { k as f32 } else { prev as f32 }
    } else {
        band_at(&spring, look.clock_ms, ROW_PX)
    };
    let mut rights = [Right::Tag; 3];
    let name = |k: usize| AGENTS[k].who.name();
    let checking = super::super::super::format::text(format_args!("{} を確かめています", name(k)));
    let taken = super::super::super::format::text(format_args!("{} に替えました", name(k)));
    let now_note = super::super::super::format::text(format_args!(
        "今は {}",
        name(if takes(k) { k } else { prev })
    ));
    let (note, note_was) = match since {
        Some(s) if changed && s < CHECK_MS => {
            rights[k] = Right::Checking(Some(look.clock_ms));
            ((checking.as_str(), th.ink_faint), None)
        }
        Some(s) if changed => {
            let landing = (s - CHECK_MS < kit::MARK_MS).then_some(s - CHECK_MS);
            let t = eased(Some(s - CHECK_MS), 0, MOVE_MS);
            if takes(k) {
                rights[k] = Right::Taken(landing);
                ((taken.as_str(), th.ok), Some((checking.as_str(), t)))
            } else {
                rights[k] = Right::Refused(landing);
                (
                    ("Codex は codex login が要ります", th.attention),
                    Some((checking.as_str(), t)),
                )
            }
        }
        _ => ((now_note.as_str(), th.ink_soft), None),
    };
    let lit = core::array::from_fn(|row| look.lit(row as u8));
    let held = look
        .touch
        .and_then(|(at, touch)| (touch == Touch::Pressed).then_some(usize::from(at)));
    draw_pick(
        surface,
        r,
        look,
        &Pick {
            band,
            rights,
            lit,
            held,
            note,
            note_was,
            dim: false,
        },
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

/// When a band sent from row `from` to row `to` at rest comes to rest.
fn settle_ms(from: f32, to: f32) -> u64 {
    Spring {
        from,
        speed: 0.0,
        to,
        at_ms: 0,
    }
    .rest_ms(
        SPRING,
        SPRING_REST_PX / ROW_PX,
        SPRING_REST_PX_PER_S / ROW_PX,
        4_000,
    )
}

/// How long a choice of the sample shows: its check, its mark, its words.
const CHOICE_MS: u64 = CHECK_MS + kit::MARK_MS + MOVE_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        let spring = spring_of(look);
        let springing = look.clock_ms != 0 && look.clock_ms < kit::spring_rest_ms(&spring, ROW_PX);
        return springing || look.value_within(CHOICE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(settle_ms(0.0, 2.0)),
        ShellPartStateV1::Failed => look.within(settle_ms(1.0, 0.0).max(kit::MARK_MS + MOVE_MS)),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(kit::MARK_MS.max(MOVE_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        for k in 0..AGENTS.len() {
            out.push(row_rect(th, r, k));
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let k = usize::from(control);
    if k >= AGENTS.len() {
        return None;
    }
    let v = tried.value;
    // What is in effect now: the one chosen if it was taken, else the one
    // before it.
    let settled = now_ms.saturating_sub(tried.changed_ms) >= CHECK_MS || tried.changed_ms == 0;
    let current = if takes(chosen(v)) || !settled {
        chosen(v)
    } else {
        before(v)
    };
    if k == current {
        return None;
    }
    let spring = tried.spring();
    let spring = if !takes(chosen(v)) && settled && chosen(v) != before(v) {
        spring.retarget(SPRING, before(v) as f32, spring.at_ms + CHECK_MS)
    } else {
        spring
    };
    let spring = spring.retarget(SPRING, k as f32, now_ms);
    Some(
        tried
            .valued((k as u16) | ((current as u16) << 2), now_ms)
            .with_spring(spring),
    )
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "model-picker",
    group: ShellPartGroupV1::Chat,
    name: "頼む相手を選ぶ",
    role: "頼みを受けるエージェント（ゲストの Claude・Codex、ホスト側の Claude）を、今使えるかとともに並べて選ぶ。選ぶと確かめてから替わる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: CHOICE_MS + 1_000,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
