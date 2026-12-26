//! agent-steering（作業の舵取り）: a word added to a run that is going —
//! keep off the kernel, compare ten times, ask before swapping — without
//! stopping it. The run it goes to is at the top, with its ring turning
//! while it works. The words are written in the field, or picked from what
//! is often said; sent, they show as a line under it whose ring turns until
//! the agent's record says they arrived, and then a mark says from which
//! step on they hold.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{button, button_off, coming, swap_words, text_fit, touch};

/// What is often said to a run.
const SAYINGS: [&str; 3] = [
    "カーネルには触れない",
    "複製した VM で 10 回比べる",
    "入れる前に聞く",
];

/// How long the words take to arrive in the sample to try.
const SEND_MS: u64 = 1_200;

/// In the sample's value: the words in the field, and the words sent (each
/// 0 for none, else 1 + which saying).
const FIELD: u16 = 0b11;
const SENT_SHIFT: u16 = 2;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 420), scaled(th, 184))
}

struct Places {
    field: ShellRect,
    send: ShellRect,
    chips: [ShellRect; 3],
    sent_cy: i32,
}

fn places(th: &ShellThemeV1, r: ShellRect) -> Places {
    let pad = scaled(th, 12);
    let h = scaled(th, 28);
    let field_y = r.y + pad + scaled(th, 30);
    let send_w = widgets::button_width(th, "伝える");
    let send = ShellRect {
        x: r.right() - pad - send_w,
        y: field_y,
        w: send_w,
        h,
    };
    let field = ShellRect {
        x: r.x + pad,
        y: field_y,
        w: send.x - scaled(th, 8) - r.x - pad,
        h,
    };
    let chips_y = field_y + h + scaled(th, 8);
    let style = th.text(11, [0; 3]);
    let mut x = r.x + pad;
    let chips = core::array::from_fn(|at| {
        let w = paint::measure(SAYINGS[at], style) + scaled(th, 18);
        let out = ShellRect {
            x,
            y: chips_y,
            w,
            h: scaled(th, 22),
        };
        x += w + scaled(th, 6);
        out
    });
    Places {
        field,
        send,
        chips,
        sent_cy: chips_y + scaled(th, 22) + scaled(th, 38),
    }
}

/// What the field holds and what was sent, in `look`.
fn words(look: &PartLook) -> (Option<usize>, Option<usize>) {
    let of = |v: u16| (v > 0).then(|| usize::from(v) - 1);
    if look.trying {
        return (of(look.value & FIELD), of(look.value >> SENT_SHIFT & FIELD));
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => (Some(0), None),
        ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            (None, Some(0))
        }
        _ => (None, None),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let p = places(&th, r);
    let disabled = look.state == ShellPartStateV1::Disabled;
    let (field, sent) = words(look);
    // The run the words go to.
    let head_cy = r.y + pad + scaled(&th, 7);
    let icon = scaled(&th, 13) as f32;
    // A run that ended before the words came is shown ended.
    let ended = look.state == ShellPartStateV1::Failed && !look.trying;
    let working = !disabled && !ended;
    if ended {
        spinner::draw_ring(
            surface,
            (r.x + pad) as f32 + icon / 2.0,
            head_cy as f32,
            icon,
            Spin::Ended {
                mark: kit::Mark::Check,
                t: 1.0,
                drawn: 1.0,
            },
        );
    } else if working {
        let turning = look.clock_ms != 0
            && !look.at_rest_now()
            && (look.trying || look.state == ShellPartStateV1::Running);
        spinner::draw_ring(
            surface,
            (r.x + pad) as f32 + icon / 2.0,
            head_cy as f32,
            icon,
            Spin::Turning(turning.then_some(look.clock_ms)),
        );
    } else {
        spinner::draw_ring(
            surface,
            (r.x + pad) as f32 + icon / 2.0,
            head_cy as f32,
            icon,
            Spin::Waiting,
        );
    }
    let step_w = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(11, th.ink_faint),
        if disabled || ended {
            "終わった · 04:03"
        } else {
            "段 3 / 5 · 作る"
        },
        scaled(&th, 120),
    );
    let _ = text_fit(
        surface,
        r.x + pad + scaled(&th, 20),
        th.text_top(head_cy, 12),
        th.text(12, if disabled { th.ink_soft } else { th.ink })
            .semibold(),
        "displayos の接続待ちを直している",
        r.w - pad * 2 - step_w - scaled(&th, 28),
    );
    // The field.
    let f = p.field;
    paint::fill_round_rect(
        surface,
        f,
        scaled(&th, 6),
        th.line,
        if disabled { 6 } else { 12 },
    );
    paint::stroke_round_rect(
        surface,
        f,
        scaled(&th, 6),
        if field.is_some() && !disabled {
            look.live
        } else {
            th.line
        },
        if field.is_some() && !disabled {
            170
        } else {
            th.line_alpha.max(40)
        },
    );
    let fy = th.text_top(f.y + f.h / 2, 12);
    let clip = kit::grown(f, -2);
    match field {
        Some(at) => {
            // The words picked come into the field.
            let t = if look.trying {
                look.value_out(MOVE_MS)
            } else {
                look.out(0, MOVE_MS)
            };
            swap_words(
                surface,
                clip,
                f.x + scaled(&th, 10),
                fy,
                None,
                SAYINGS[at],
                th.text(12, th.ink),
                t,
                look.ground,
            );
            let w = paint::measure(SAYINGS[at], th.text(12, th.ink));
            // Where the next letter would go.
            paint::fill_rect(
                surface,
                ShellRect {
                    x: f.x + scaled(&th, 11) + w,
                    y: f.y + scaled(&th, 7),
                    w: 1,
                    h: f.h - scaled(&th, 14),
                },
                look.live,
            );
        }
        None => {
            let _ = text_fit(
                surface,
                f.x + scaled(&th, 10),
                fy,
                th.text(12, if disabled { th.ink_dim } else { th.ink_faint }),
                if disabled {
                    "作業が動いていないので伝えられません"
                } else {
                    "向きの指示を足す（例: カーネルには触れない）"
                },
                f.w - scaled(&th, 20),
            );
        }
    }
    // Send, and what is often said.
    let can_send = field.is_some() && !disabled;
    if can_send {
        button(surface, p.send, look, 3, "伝える", ButtonLevel::Primary);
    } else {
        button_off(surface, p.send, "伝える");
    }
    for (at, chip) in p.chips.iter().enumerate() {
        let (lit, held) = if disabled {
            (0.0, false)
        } else {
            touch(look, at as u8)
        };
        paint::fill_round_rect(
            surface,
            *chip,
            chip.h / 2,
            th.line,
            (8.0 + 14.0 * lit + if held { 12.0 } else { 0.0 }) as u8,
        );
        paint::stroke_round_rect(
            surface,
            *chip,
            chip.h / 2,
            th.line,
            th.line_alpha.max(40) / 2,
        );
        let _ = paint::text(
            surface,
            chip.x + scaled(&th, 9),
            th.text_top(chip.y + chip.h / 2, 11),
            th.text(
                11,
                if disabled {
                    th.ink_dim
                } else if lit > 0.0 {
                    th.ink
                } else {
                    th.ink_soft
                },
            ),
            SAYINGS[at],
            chip.w,
        );
    }
    // What was sent, and whether it arrived.
    let cy = p.sent_cy;
    let label_style = th.text(11, th.ink_faint);
    let _ = paint::text(
        surface,
        r.x + pad,
        cy - scaled(&th, 24),
        label_style,
        "伝えたこと",
        r.w / 2,
    );
    let Some(at) = sent else {
        let _ = paint::text(
            surface,
            r.x + pad,
            th.text_top(cy, 11),
            th.text(11, th.ink_dim),
            "まだありません",
            r.w / 2,
        );
        return;
    };
    let (state, since) = if look.trying {
        let since = look.since_ms;
        let arrived = look.at_rest_now() || since >= SEND_MS;
        (
            if arrived {
                ShellPartStateV1::Done
            } else {
                ShellPartStateV1::Running
            },
            if look.at_rest_now() {
                REST
            } else if arrived {
                since - SEND_MS
            } else {
                since
            },
        )
    } else {
        (
            look.state,
            if look.at_rest_now() || look.clock_ms == 0 {
                REST
            } else {
                look.since_ms
            },
        )
    };
    let fresh = look.trying && look.value_since_ms != REST && state == ShellPartStateV1::Running;
    let (dy, strength) = if fresh {
        coming(&th, look, look.value_since_ms, 0)
    } else if !look.trying && state == ShellPartStateV1::Running && since != REST {
        coming(&th, look, since, 0)
    } else {
        (0, 1.0)
    };
    let cy = cy + dy;
    let x = r.x + pad + scaled(&th, 22);
    let mut ended = *look;
    ended.state = state;
    ended.since_ms = since;
    let spin = match state {
        ShellPartStateV1::Running => {
            Spin::Turning((look.clock_ms != 0 && since != REST).then_some(look.clock_ms))
        }
        _ => Spin::of(&ended),
    };
    if strength >= 1.0 {
        spinner::draw_ring(
            surface,
            (r.x + pad) as f32 + icon / 2.0,
            cy as f32,
            icon,
            spin,
        );
    }
    let time_w = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        kit::digits(th.text(11, kit::faded(look.ground, th.ink_faint, strength))),
        "04:05",
        scaled(&th, 40),
    );
    let said_x = x + time_w + scaled(&th, 8);
    let said_w = paint::text(
        surface,
        said_x,
        th.text_top(cy, 12),
        th.text(12, kit::faded(look.ground, th.ink, strength)),
        SAYINGS[at],
        r.w / 2,
    );
    let status = |s: ShellPartStateV1| match s {
        ShellPartStateV1::Running => "届くのを待っています",
        ShellPartStateV1::Failed => "届かなかった: 作業はもう終わっていた",
        _ => "反映した · 段 4 から",
    };
    let before = (state == ShellPartStateV1::Done || state == ShellPartStateV1::Failed)
        .then_some(ShellPartStateV1::Running)
        .filter(|_| since != REST)
        .map(status);
    let sx = said_x + said_w + scaled(&th, 10);
    let style = th.text(
        11,
        kit::faded(
            look.ground,
            match state {
                ShellPartStateV1::Failed => th.attention,
                ShellPartStateV1::Done => th.ok,
                _ => th.ink_faint,
            },
            strength,
        ),
    );
    let t = if since == REST {
        1.0
    } else {
        super::super::super::motion::ease_out(super::super::motion::progress(since, MOVE_MS))
    };
    swap_words(
        surface,
        ShellRect {
            x: sx,
            y: cy - scaled(&th, 9),
            w: r.right() - pad - sx,
            h: scaled(&th, 18),
        },
        sx,
        th.text_top(cy, 11),
        before,
        status(state),
        style,
        t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        // The run at the top keeps going while the sample is tried.
        return true;
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(MOVE_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(kit::MARK_MS.max(MOVE_MS).max(SHOW_MS))
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = ShellPartStateV1::Running;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let p = places(th, r);
    for chip in p.chips {
        out.push(chip);
    }
    if words(look).0.is_some() {
        out.push(p.send);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let field = tried.value & FIELD;
    match control {
        0..=2 => {
            let picked = u16::from(control) + 1;
            Some(tried.valued(tried.value & !FIELD | picked, now_ms))
        }
        3 if field > 0 => {
            // Sent: the field empties and the words go to the run.
            let mut next = tried.valued(field << SENT_SHIFT, now_ms);
            next.at_ms = now_ms;
            Some(next)
        }
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-steering",
    group: ShellPartGroupV1::Runs,
    name: "作業の舵取り",
    role: "動いている作業に、止めずに向きの指示を足す。よく使う指示を選ぶか書いて伝える。伝えた行は届くまで輪が回り、反映すると印と効く段が出る",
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
    play_ms: 2_000,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
