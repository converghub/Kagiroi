//! run-transit（実行の移り）: a run's way from step to step as one line —
//! look into it, ask the host, build, compare on a cloned VM, ask the
//! person, swap. A token stands at the step the run is in; when a record
//! says the run moved on, the token goes to the next stop on a spring and
//! the line behind it fills. The token's ring turns only while the step
//! works. At the end the last stop takes a mark; a run that stopped keeps
//! its token where it stopped, with a cross.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SPRING_REST_PX, SPRING_REST_PX_PER_S};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::motion::spring::Spring;
use super::super::{
    PartLook, PartV1, SPRING, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{length, swap_words, text_fit};

/// The stops of a run.
const STOPS: [&str; 6] = ["調べる", "頼む", "作る", "比べる", "確認", "入れ替え"];
/// What the run does at each stop, as its record says.
const DOING: [&str; 6] = [
    "システムコールの回数と KLog2 を調べています",
    "ホスト側の Claude に版の作り直しを頼みました",
    "ホスト側で dev-hotload の capsule をビルドしています",
    "複製した VM で基準と候補を交互に比べています",
    "本人の確認を待っています",
    "displayos を動かしたまま替えています",
];

/// How long each stop of the sample to try takes.
const STOP_MS: u64 = 900;
/// The stop of the state cells.
const CELL_STOP: usize = 2;
const FAILED_STOP: usize = 3;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 420), scaled(th, 100))
}

/// How the run stands in `look`: where the token is (in stops), the stop
/// it is in, since when it is there, and how it went.
#[derive(Clone, Copy, Debug)]
struct At {
    token: f32,
    stop: usize,
    since_ms: u64,
    end: Option<kit::Mark>,
    moving: bool,
}

fn spring_to(stop: usize) -> Spring {
    Spring {
        from: stop.saturating_sub(1) as f32,
        speed: 0.0,
        to: stop as f32,
        at_ms: 0,
    }
}

fn near() -> (f32, f32) {
    (SPRING_REST_PX / STOP_PX, SPRING_REST_PX_PER_S / STOP_PX)
}

/// The pixels between two stops at the look's normal size.
const STOP_PX: f32 = 66.0;

fn at(look: &PartLook) -> At {
    let (near, slow) = near();
    let still = look.at_rest_now() || look.clock_ms == 0;
    if look.trying {
        let last = STOPS.len() - 1;
        if still {
            // Left alone with motion off, the sample shows its end.
            return At {
                token: last as f32,
                stop: last,
                since_ms: super::super::REST,
                end: Some(kit::Mark::Check),
                moving: false,
            };
        }
        let t = look.since_ms;
        let stop = ((t / STOP_MS) as usize).min(last);
        let in_stop = t - stop as u64 * STOP_MS;
        let spring = spring_to(stop);
        let token = if stop == 0 {
            0.0
        } else {
            spring.position(SPRING, in_stop)
        };
        let ended = t >= STOP_MS * STOPS.len() as u64;
        let springing = stop > 0 && !spring.resting(SPRING, in_stop, near, slow);
        return At {
            token,
            stop,
            since_ms: if ended {
                t - STOP_MS * STOPS.len() as u64
            } else {
                in_stop
            },
            end: ended.then_some(kit::Mark::Check),
            moving: springing || !ended || t < STOP_MS * STOPS.len() as u64 + kit::MARK_MS,
        };
    }
    let (stop, end) = match look.state {
        ShellPartStateV1::Done => (STOPS.len() - 1, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => (FAILED_STOP, Some(kit::Mark::Cross)),
        ShellPartStateV1::Running => (CELL_STOP, None),
        _ => (0, None),
    };
    let spring = spring_to(stop);
    let token = if still || look.state != ShellPartStateV1::Running {
        stop as f32
    } else {
        spring.position(SPRING, look.since_ms)
    };
    let moving = match look.state {
        ShellPartStateV1::Running => !still,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(kit::MARK_MS.max(MOVE_MS)),
        _ => false,
    };
    At {
        token,
        stop,
        since_ms: if still {
            super::super::REST
        } else {
            look.since_ms
        },
        end,
        moving,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let now = at(look);
    let idle = look.state == ShellPartStateV1::Idle && !look.trying;
    // The head: what the run does at its stop, and how long it has been
    // there.
    let head_cy = r.y + pad + scaled(&th, 6);
    let words = match now.end {
        Some(kit::Mark::Check) => "入れ替えが終わりました。再起動はしていません",
        Some(kit::Mark::Cross) => "複製した VM で不合格。ここで止まりました",
        None if idle => "22:30 に始まります",
        None => DOING[now.stop],
    };
    let before = if look.trying && now.end.is_none() && now.stop > 0 {
        Some(DOING[now.stop - 1])
    } else if look.trying && now.end.is_some() {
        Some(DOING[STOPS.len() - 1])
    } else {
        None
    };
    let t = if now.since_ms == super::super::REST {
        1.0
    } else {
        super::super::super::motion::ease_out(super::super::motion::progress(now.since_ms, MOVE_MS))
    };
    let style = th.text(
        12,
        if now.end == Some(kit::Mark::Cross) {
            th.attention
        } else {
            th.ink
        },
    );
    let taken = match (now.end, look.trying) {
        (None, true) if !idle => Some(length(now.since_ms.min(u64::MAX / 2))),
        (None, false) if look.state == ShellPartStateV1::Running => Some(length(
            11_300 + if look.moves() { look.since_ms } else { 0 },
        )),
        _ => None,
    };
    let taken_w = taken.as_ref().map_or(0, |text| {
        paint::text_right(
            surface,
            r.right() - pad,
            th.text_top(head_cy, 11),
            kit::digits(th.text(11, th.ink_faint)),
            text.as_str(),
            scaled(&th, 70),
        )
    });
    let clip = ShellRect {
        x: r.x + pad,
        y: head_cy - scaled(&th, 10),
        w: r.w - pad * 2 - taken_w - scaled(&th, 8),
        h: scaled(&th, 20),
    };
    if before.is_some() && t < 1.0 {
        swap_words(
            surface,
            clip,
            clip.x,
            th.text_top(head_cy, 12),
            before,
            words,
            style,
            t,
            look.ground,
        );
    } else {
        let _ = text_fit(
            surface,
            clip.x,
            th.text_top(head_cy, 12),
            style,
            words,
            clip.w,
        );
    }
    // The line and its stops.
    let line_y = r.y + pad + scaled(&th, 34);
    let left = r.x + pad + scaled(&th, 16);
    let right = r.right() - pad - scaled(&th, 16);
    let step = (right - left) as f32 / (STOPS.len() - 1) as f32;
    let x_of = |s: f32| left as f32 + step * s;
    let ly = line_y as f32;
    // Ahead: a dotted line; behind the token: a full one.
    let mut x = left as f32;
    while x < right as f32 {
        let x1 = (x + 3.0).min(right as f32);
        paint::line(
            surface,
            (x, ly),
            (x1, ly),
            1.5,
            th.line,
            th.line_alpha.max(60),
        );
        x += 7.0;
    }
    let reached = now.token.clamp(0.0, (STOPS.len() - 1) as f32);
    let passed = match now.end {
        Some(kit::Mark::Check) => kit::faded(look.ground, th.ok, 0.85),
        Some(kit::Mark::Cross) => kit::faded(look.ground, th.ink_faint, 0.8),
        None => kit::faded(look.ground, th.ink_faint, 0.8),
    };
    if !idle && reached > 0.0 {
        paint::line(
            surface,
            (x_of(0.0), ly),
            (x_of(reached), ly),
            2.5,
            passed,
            255,
        );
    }
    for (s, name) in STOPS.iter().enumerate() {
        let cx = x_of(s as f32);
        let behind = !idle && (s as f32) <= reached + 0.01;
        let dot_color = if behind {
            passed
        } else {
            kit::faded(look.ground, th.line, 0.4)
        };
        paint::fill_circle(surface, cx, ly, scaled(&th, 3) as f32, dot_color, 255);
        let here = s == now.stop && !idle;
        let style = th.text(
            11,
            if here {
                th.ink
            } else if behind {
                th.ink_soft
            } else {
                th.ink_faint
            },
        );
        let style = if here { style.semibold() } else { style };
        let w = paint::measure(name, style);
        let _ = paint::text(
            surface,
            cx as i32 - w / 2,
            line_y + scaled(&th, 14),
            style,
            name,
            w + 1,
        );
    }
    // The token: a ring that turns while its stop works, a mark at the end.
    let tx = x_of(now.token);
    let size = scaled(&th, 16) as f32;
    paint::fill_circle(surface, tx, ly, size / 2.0 + 2.0, look.ground, 255);
    match now.end {
        Some(mark) => {
            let color = if mark == kit::Mark::Check {
                th.ok
            } else {
                th.attention
            };
            paint::ring(surface, tx, ly, size / 2.0 - 1.0, 1.5, color, 255);
            let b = size * 0.8;
            let drawn = if now.since_ms == super::super::REST {
                1.0
            } else {
                super::super::super::motion::ease_spring(super::super::motion::progress(
                    now.since_ms
                        .saturating_sub(super::super::super::motion::STROKE_DELAY_MS),
                    super::super::super::motion::STROKE_MS,
                ))
                .clamp(0.0, 1.0)
            };
            kit::mark(surface, tx - b / 2.0, ly - b / 2.0, b, mark, drawn, color);
        }
        None if idle => {
            paint::ring(surface, tx, ly, size / 2.0 - 1.0, 1.5, th.ink_faint, 200);
        }
        None => {
            let clock = (now.moving && look.clock_ms != 0).then_some(look.clock_ms);
            kit::ring(
                surface,
                tx,
                ly,
                size / 2.0 - 1.0,
                (size * 1.5 / 14.0).max(1.0),
                (th.line, th.line_alpha.saturating_mul(2).clamp(40, 90)),
                look.live,
                clock,
                1.0,
            );
            paint::fill_circle(surface, tx, ly, size * 0.16, look.live, 255);
        }
    }
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    at(look).moving
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = ShellPartStateV1::Running;
    look
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "run-transit",
    group: ShellPartGroupV1::Runs,
    name: "実行の移り",
    role: "作業が段から段へ移る様子を一本の線で示す。記録が次の段を告げると印がばねで移り、その段が動いている間だけ輪が回る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: STOP_MS * STOPS.len() as u64 + 1_000,
    try_size: |th| Some(size(th)),
    try_look,
    ..PartV1::BASE
};
