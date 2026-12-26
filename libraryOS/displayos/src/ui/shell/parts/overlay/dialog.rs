//! dialog（確認の窓）: a question that has to be answered before the
//! desktop goes on — here the power sheet's, whether to restart. The work
//! area steps back under a veil and the question comes up into the middle
//! on the spring; the answer that goes ahead fills with its work, and then
//! the question goes down again and a line says what is being done. When
//! it cannot go ahead (a memo is not saved yet) the question says so and
//! offers the way to it instead. Esc, "やめる" or a press on the veil send
//! it back from wherever it is.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::button::{self, Words};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::popover::{
    self, Side, draw_keys, float, key_rects, open_at, outside, sent, swing, swing_moving, swinging,
};

// ---- what the lists and sheets share ------------------------------------------

/// How strong the veil over the work area is when a question stands over
/// it: as the palette's (`palette::draw`).
pub(in super::super) const VEIL: f32 = 132.0;

/// Lays the veil over `r`, `t` of the way there.
pub(in super::super) fn veil(surface: &mut Surface<'_>, r: ShellRect, t: f32) {
    let th = surface.th;
    let a = (VEIL * super::popover::settled(t)) as u8;
    if a > 0 {
        paint::fill_round_rect(surface, r, th.radius(), th.ground, a);
    }
}

// ---- the sample ----------------------------------------------------------------

/// How long the sample takes to get ready to restart.
const WORK_MS: u64 = 900;

const GO: Words<'static> = Words {
    ready: "再起動する",
    working: "準備しています",
    done: "再起動する",
    failed: "再起動する",
};

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 222))
}

/// The work area behind the question, and the keys under it.
fn page(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: r.h - scaled(th, 30),
        ..r
    }
}

fn trigger(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let p = page(th, r);
    let w = widgets::button_width(th, "再起動…");
    let h = scaled(th, 26);
    ShellRect {
        x: p.right() - scaled(th, 12) - w,
        y: p.bottom() - scaled(th, 12) - h,
        w,
        h,
    }
}

/// The question, in the middle of the work area.
fn sheet(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let p = page(th, r);
    let (w, h) = (scaled(th, 286), scaled(th, 122));
    ShellRect {
        x: p.x + (p.w - w) / 2,
        y: p.y + (p.h - h) / 2,
        w,
        h,
    }
}

/// The answers, right to left: the one that goes ahead, then "やめる".
fn answers(th: &ShellThemeV1, s: ShellRect, blocked: bool) -> [ShellRect; 2] {
    let h = scaled(th, 28);
    let y = s.bottom() - scaled(th, 14) - h;
    let go = if blocked {
        widgets::button_width(th, "メモを開く")
    } else {
        widgets::button_width(th, GO.ready).max(widgets::button_width(th, GO.working))
    };
    let stop = widgets::button_width(th, "やめる");
    let go = ShellRect {
        x: s.right() - scaled(th, 14) - go,
        y,
        w: go,
        h,
    };
    [
        ShellRect {
            x: go.x - scaled(th, 8) - stop,
            y,
            w: stop,
            h,
        },
        go,
    ]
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

/// What the sample shows in `look`.
struct Shown {
    open: f32,
    opened: bool,
    /// The answer that goes ahead is at work, this far along.
    working: Option<f32>,
    /// It cannot go ahead: a memo is not saved.
    blocked: bool,
    /// What came of it, and how long ago.
    result_since: Option<u64>,
    trigger: (f32, bool),
    disabled: bool,
    /// When the work began, for the button's change.
    work_since: u64,
}

fn shown(look: &PartLook) -> Shown {
    let base = Shown {
        open: 0.0,
        opened: false,
        working: None,
        blocked: false,
        result_since: None,
        trigger: (0.0, false),
        disabled: false,
        work_since: REST,
    };
    let clock = look.clock_ms;
    if look.trying {
        // At work the question stays up until the work is over; after it,
        // the answer stays full as the question goes down.
        let at_work = look.value == 1 && look.state == ShellPartStateV1::Running;
        let worked = look.value == 1 && look.state == ShellPartStateV1::Done;
        let opened = look.spring.to > 0.0 || at_work;
        let work = (look.value == 1).then_some(look.value_since_ms);
        return Shown {
            open: open_at(look.spring, clock),
            opened,
            working: if at_work {
                work.map(|since| {
                    if since == REST || clock == 0 {
                        1.0
                    } else {
                        super::super::motion::progress(since, WORK_MS)
                    }
                })
            } else if worked {
                Some(1.0)
            } else {
                None
            },
            result_since: (look.state == ShellPartStateV1::Done).then_some(if clock == 0 {
                REST
            } else {
                look.since_ms
            }),
            trigger: if opened {
                (0.0, false)
            } else {
                popover::touched(look, 0)
            },
            work_since: work.unwrap_or(REST),
            ..base
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            trigger: (look.out(0, TOUCH_MS), false),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            trigger: (1.0, true),
            ..base
        },
        ShellPartStateV1::Running => Shown {
            open: swing(look, true, 0),
            opened: true,
            ..base
        },
        // It went ahead: the answer fills, then the question goes down.
        ShellPartStateV1::Done => {
            let worked = since == REST || since >= WORK_MS;
            Shown {
                open: swing(look, false, WORK_MS),
                working: (!worked).then(|| super::super::motion::progress(since, WORK_MS)),
                result_since: worked.then(|| if since == REST { REST } else { since - WORK_MS }),
                work_since: since,
                ..base
            }
        }
        // It could not: the question changes to what stands in the way.
        ShellPartStateV1::Failed => Shown {
            open: 1.0,
            opened: true,
            blocked: true,
            ..base
        },
        ShellPartStateV1::Disabled => Shown {
            disabled: true,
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

/// The terminal's lines in the work area behind the question.
const LINES: [&str; 3] = [
    "kagi-sh › pkg add ripgrep",
    "世代 43 にしました。再起動はしていません",
    "kagi-sh › ",
];

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let p = page(&th, r);
    widgets::card(surface, p);
    let pad = scaled(&th, 12);
    for (at, line) in LINES.iter().enumerate() {
        let _ = paint::text(
            surface,
            p.x + pad,
            p.y + pad + at as i32 * scaled(&th, 18),
            kit::digits(th.text(12, if at == 1 { th.ink_soft } else { th.ink })),
            line,
            p.w - pad * 2,
        );
    }
    let t = trigger(&th, r);
    popover::small_button(
        surface,
        t,
        "再起動…",
        ButtonLevel::Normal,
        s.trigger.0,
        s.trigger.1,
        !s.disabled,
    );
    let note_cy = t.y + t.h / 2;
    if let Some(since) = s.result_since {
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
                x: p.x,
                y: note_cy - scaled(&th, 10),
                w: t.x - p.x - pad,
                h: scaled(&th, 20),
            },
            p.x + pad,
            note_cy,
            ("窓を閉じて再起動します", th.ink_soft),
            None,
            Some((kit::Mark::Check, drawn)),
            since,
            th.card,
        );
    } else if s.disabled {
        let _ = paint::text(
            surface,
            p.x + pad,
            th.text_top(note_cy, 11),
            th.text(11, th.ink_faint),
            "更新を入れている間は再起動できません",
            t.x - p.x - pad * 2,
        );
    }
    let esc = (look.trying && s.opened && s.working.is_none()).then_some(2u8);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[esc],
    );
    if s.open <= 0.0 {
        return;
    }
    // The work area steps back, and the question comes up over it.
    veil(surface, p, s.open);
    let rect = sheet(&th, r);
    float(surface, rect, Side::Above, s.open, None, |surface, at| {
        draw_question(surface, at, look, &s);
    });
}

fn draw_question(surface: &mut Surface<'_>, at: ShellRect, look: &PartLook, s: &Shown) {
    let th = surface.th;
    let pad = scaled(&th, 16);
    let (title, body) = if s.blocked {
        (
            "保存していないノートがあります",
            "先に保存してください。notes.md の 3 行がまだです",
        )
    } else {
        (
            "再起動しますか？",
            "開いている窓 2 つを閉じます。メモは保存済みです",
        )
    };
    let mut x = at.x + pad;
    let title_cy = at.y + scaled(&th, 24);
    if s.blocked {
        paint::fill_circle(
            surface,
            x as f32 + 3.0,
            title_cy as f32,
            3.0,
            th.attention,
            255,
        );
        x += scaled(&th, 12);
    }
    let _ = paint::text(
        surface,
        x,
        th.text_top(title_cy, 14),
        th.text(14, th.ink).semibold(),
        title,
        at.right() - pad - x,
    );
    let mut lines = [""; 2];
    let style = th.text(12, th.ink_soft);
    let n = kit::wrap(body, style, at.w - pad * 2, &mut lines);
    for (k, line) in lines[..n].iter().enumerate() {
        let _ = paint::text(
            surface,
            at.x + pad,
            th.text_top(at.y + scaled(&th, 48) + k as i32 * scaled(&th, 17), 12),
            style,
            line,
            at.w - pad * 2,
        );
    }
    let [stop, go] = answers(&th, at, s.blocked);
    let live = look.trying && s.opened && s.working.is_none();
    let (lit, pressed) = if live {
        popover::touched(look, 0)
    } else {
        (0.0, false)
    };
    popover::small_button(
        surface,
        stop,
        "やめる",
        ButtonLevel::Normal,
        lit,
        pressed,
        s.working.is_none(),
    );
    if s.blocked {
        let (lit, pressed) = if live {
            popover::touched(look, 1)
        } else {
            (0.0, false)
        };
        popover::small_button(
            surface,
            go,
            "メモを開く",
            ButtonLevel::Primary,
            lit,
            pressed,
            true,
        );
        return;
    }
    let mut one = *look;
    one.ground = th.card;
    match s.working {
        Some(progress) => {
            one.state = ShellPartStateV1::Running;
            one.from = Some(ShellPartStateV1::Idle);
            one.since_ms = s.work_since;
            button::draw_button(surface, go, &one, ButtonLevel::Primary, &GO, progress, 1);
        }
        None => {
            one.state = ShellPartStateV1::Idle;
            if !live {
                one.touch = None;
            }
            button::draw_button(surface, go, &one, ButtonLevel::Primary, &GO, 0.0, 1);
        }
    }
}

fn moving(look: &PartLook) -> bool {
    let done_ms = kit::MARK_MS.max(MOVE_MS);
    if look.trying {
        let s = shown(look);
        return swinging(look.spring, look.clock_ms)
            || (look.value == 1 && look.value_within(WORK_MS.max(MOVE_MS)))
            || s.result_since
                .is_some_and(|since| since != REST && since < done_ms);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => swing_moving(look, true, 0),
        ShellPartStateV1::Done => {
            swing_moving(look, false, WORK_MS) || look.within(WORK_MS + done_ms)
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // Once the work is over the question has gone and the line stands.
    if tried.value == 1 && tried.state == ShellPartStateV1::Running {
        let over = tried.changed_ms + WORK_MS;
        if now_ms == 0 || now_ms >= over {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms = super::super::since(over, now_ms);
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let s = shown(look);
    if !look.trying || !s.opened {
        if !s.disabled {
            out.push(trigger(th, r));
        }
        return out;
    }
    if s.working.is_some() {
        return out;
    }
    let [stop, go] = answers(th, sheet(th, r), false);
    let [esc] = keys_at(th, r);
    for c in [stop, go, esc, outside(r)] {
        out.push(c);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let spring = tried.spring();
    let look = try_look(tried, now_ms);
    if tried.value == 1 && look.state == ShellPartStateV1::Running {
        // At work: nothing to press.
        return None;
    }
    if tried.spring_to <= 0 || look.state == ShellPartStateV1::Done {
        // The question comes up, the answers fresh.
        return Some(
            ShellPartsTryV1 {
                value: 0,
                ..tried.going(ShellPartStateV1::Running, now_ms)
            }
            .with_spring(popover::sent(spring, true, now_ms)),
        );
    }
    match control {
        // Ahead: the work, then the question goes down by itself.
        1 => Some(
            ShellPartsTryV1 {
                state: ShellPartStateV1::Running,
                ..tried.valued(1, now_ms)
            }
            .with_spring(sent(spring, false, now_ms + WORK_MS)),
        ),
        0 | 2 | 3 => Some(
            tried
                .going(ShellPartStateV1::Idle, now_ms)
                .with_spring(sent(spring, false, now_ms)),
        ),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "dialog",
    group: ShellPartGroupV1::Overlay,
    name: "確認の窓",
    role: "再起動や電源を切るときのように、答えるまで先へ進まない問い。作業域が一段下がり、問いが中央に上がってくる。進めないときは理由と、そこへ行く答えを示す",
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
    play_ms: WORK_MS + 1_200,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
