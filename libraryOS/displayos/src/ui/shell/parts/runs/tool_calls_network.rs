//! tool-calls-network（呼び出しのつながり）: how a run's calls joined
//! Claude Code in the guest to the tools of Kagiroi's MCP server and those
//! to the services behind them, with how many calls each line carried. A
//! call in flight draws its path from Claude Code to the service once, and
//! the service's ring turns while the record says it answers; when the
//! answer comes the path settles, the count on its line rolls on and a
//! mark is drawn. Picking a tool lights its lines and says what it is.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{swap_words, touch};

/// The tools of the MCP server, the service behind each, how many calls
/// went through and what the tool is.
const TOOLS: [(&str, &str, u32, &str); 4] = [
    (
        "回数を数える",
        "DiagnosticsOS",
        3,
        "回数を数える · 3 回 · システムコールの回数 · 平均 0.8 秒",
    ),
    (
        "KLog2 を読む",
        "KLog2",
        6,
        "KLog2 を読む · 6 回 · displayos の記録 · 平均 0.4 秒",
    ),
    (
        "ホストに頼む",
        "ホスト側の Claude",
        2,
        "ホストに頼む · 2 回 · mcpfs 経由 · 平均 11 秒",
    ),
    (
        "パッケージ",
        "pkgd",
        1,
        "パッケージ · 1 回 · pkg add ripgrep · 本人の許可つき",
    ),
];
/// The tool whose call is in flight in the sample, and the one that
/// fails.
const IN_FLIGHT: usize = 2;
const FAILS: usize = 3;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 440), scaled(th, 196))
}

struct Places {
    agent: ShellRect,
    tools: [ShellRect; 4],
    services: [ShellRect; 4],
}

fn places(th: &ShellThemeV1, r: ShellRect) -> Places {
    let pad = scaled(th, 12);
    let h = scaled(th, 22);
    let step = scaled(th, 32);
    let top = r.y + pad + scaled(th, 26);
    let row = |at: usize| top + at as i32 * step;
    let agent_w = scaled(th, 88);
    let tool_w = scaled(th, 112);
    let service_w = scaled(th, 118);
    let tool_x = r.x + pad + agent_w + scaled(th, 56);
    Places {
        agent: ShellRect {
            x: r.x + pad,
            // Level with the middle of the four rows.
            y: top + step * 3 / 2,
            w: agent_w,
            h,
        },
        tools: core::array::from_fn(|at| ShellRect {
            x: tool_x,
            y: row(at),
            w: tool_w,
            h,
        }),
        services: core::array::from_fn(|at| ShellRect {
            x: r.right() - pad - service_w,
            y: row(at),
            w: service_w,
            h,
        }),
    }
}

/// How the call in flight, or the one that failed, stands: since when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
    None,
    Flying(u64),
    Answered(u64),
    Failed(u64),
}

fn call(look: &PartLook) -> Call {
    if look.trying {
        return Call::None;
    }
    let since = if look.at_rest_now() || look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    match look.state {
        ShellPartStateV1::Running => Call::Flying(since),
        ShellPartStateV1::Done => Call::Answered(since),
        ShellPartStateV1::Failed => Call::Failed(since),
        _ => Call::None,
    }
}

fn node(
    surface: &mut Surface<'_>,
    r: ShellRect,
    words: &str,
    mono: bool,
    ink: Rgb,
    edge: (Rgb, u8),
    wash: u8,
) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, r.h / 2, th.card, 255);
    if wash > 0 {
        paint::fill_round_rect(surface, r, r.h / 2, edge.0, wash);
    }
    paint::stroke_round_rect(surface, r, r.h / 2, edge.0, edge.1);
    let style = th.text(11, ink);
    let style = if mono { kit::digits(style) } else { style };
    let w = paint::measure(words, style).min(r.w - 8);
    let _ = paint::text(
        surface,
        r.x + (r.w - w) / 2,
        th.text_top(r.y + r.h / 2, 11),
        style,
        words,
        w + 1,
    );
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let p = places(&th, r);
    let now = call(look);
    let chosen = look
        .trying
        .then(|| usize::from(look.value))
        .filter(|v| *v > 0)
        .map(|v| v - 1);
    let chose_t = if look.trying {
        look.value_out(MOVE_MS)
    } else {
        1.0
    };
    let head_cy = r.y + pad + scaled(&th, 4);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, th.ink).semibold(),
        "呼び出しのつながり",
        r.w / 2,
    );
    let _ = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(11, th.ink_faint),
        "Kagiroi の MCP サーバー（ゲスト内）",
        r.w / 2,
    );
    let mid = |rect: ShellRect, right: bool| {
        (
            (if right { rect.right() } else { rect.x }) as f32,
            (rect.y + rect.h / 2) as f32,
        )
    };
    let rest_line = (th.line, th.line_alpha.max(50));
    // The lines: from Claude Code to each tool, and on to its service.
    for at in 0..TOOLS.len() {
        let lit = chosen == Some(at);
        let faded = chosen.is_some_and(|c| c != at);
        let strength = if faded { 1.0 - 0.6 * chose_t } else { 1.0 };
        let (color, alpha) = if lit {
            (look.live, (120.0 + 135.0 * chose_t) as u8)
        } else {
            (rest_line.0, (f32::from(rest_line.1) * strength) as u8)
        };
        let a = mid(p.agent, true);
        let b = mid(p.tools[at], false);
        let c = mid(p.tools[at], true);
        let d = mid(p.services[at], false);
        paint::line(surface, a, b, 1.2, color, alpha);
        paint::line(surface, c, d, 1.2, color, alpha);
        // The path of the call in flight draws itself once, from Claude
        // Code to the service; a failed one is in the color of attention.
        let path = match now {
            Call::Flying(since) if at == IN_FLIGHT => Some((since, look.live)),
            Call::Failed(since) if at == FAILS => Some((since, th.attention)),
            _ => None,
        };
        if let Some((since, color)) = path {
            let t = if since == REST {
                1.0
            } else {
                ease_out(super::super::motion::progress(since, SHOW_MS))
            };
            let first = (t * 2.0).min(1.0);
            let second = (t * 2.0 - 1.0).clamp(0.0, 1.0);
            paint::line(
                surface,
                a,
                (a.0 + (b.0 - a.0) * first, a.1 + (b.1 - a.1) * first),
                2.2,
                color,
                255,
            );
            if second > 0.0 {
                paint::line(
                    surface,
                    c,
                    (c.0 + (d.0 - c.0) * second, c.1 + (d.1 - c.1) * second),
                    2.2,
                    color,
                    255,
                );
            }
        }
        // How many calls the line carried: it rolls on when an answer
        // comes in.
        let (count, rolling) = match now {
            Call::Answered(since) if at == IN_FLIGHT => {
                (TOOLS[at].2 + 1, (since != REST).then_some(since))
            }
            _ => (TOOLS[at].2, None),
        };
        let digits = kit::digits(th.text(11, kit::faded(look.ground, th.ink_soft, strength)));
        // Just before the tool, where the lines are apart.
        let label_x = b.0 as i32 - scaled(&th, 5);
        let label_y = b.1 as i32;
        paint::fill_rect(
            surface,
            ShellRect {
                x: label_x - kit::ticker_width(digits, 2) - 2,
                y: label_y - scaled(&th, 8),
                w: kit::ticker_width(digits, 2) + 4,
                h: scaled(&th, 16),
            },
            look.ground,
        );
        let (old, new) = (
            format::text(format_args!("{}", count - 1)),
            format::text(format_args!("{count}")),
        );
        kit::ticker(
            surface,
            label_x,
            th.text_top(label_y, 11),
            digits,
            old.as_str(),
            new.as_str(),
            2,
            rolling,
            TICKER_MS,
        );
    }
    // The nodes.
    node(
        surface,
        p.agent,
        "Claude",
        false,
        th.ink,
        (look.live, 160),
        0,
    );
    for (at, (tool, service, _, _)) in TOOLS.iter().enumerate() {
        let (lit, held) = touch(look, at as u8);
        let on = chosen == Some(at);
        let faded = chosen.is_some_and(|c| c != at);
        let strength = if faded { 1.0 - 0.5 * chose_t } else { 1.0 };
        let edge = if on {
            (look.live, 220)
        } else {
            (
                th.line,
                (f32::from(th.line_alpha.max(50)) * (1.0 + lit)).min(255.0) as u8,
            )
        };
        node(
            surface,
            p.tools[at],
            tool,
            false,
            kit::faded(
                look.ground,
                if on || lit > 0.0 { th.ink } else { th.ink_soft },
                strength,
            ),
            edge,
            (14.0 * lit + if held { 12.0 } else { 0.0 }) as u8,
        );
        let s = p.services[at];
        let failing = matches!(now, Call::Failed(_)) && at == FAILS;
        node(
            surface,
            s,
            service,
            false,
            kit::faded(
                look.ground,
                if failing { th.attention } else { th.ink_soft },
                strength,
            ),
            if failing {
                (th.attention, 200)
            } else {
                (th.line, th.line_alpha.max(50))
            },
            0,
        );
        // The service's ring while it answers, and its mark after.
        let icon = scaled(&th, 12) as f32;
        let (ix, iy) = ((s.x - scaled(&th, 10)) as f32, (s.y + s.h / 2) as f32);
        match now {
            Call::Flying(_) | Call::Answered(_) | Call::Failed(_)
                if (at == IN_FLIGHT && !matches!(now, Call::Failed(_)))
                    || (at == FAILS && matches!(now, Call::Failed(_))) =>
            {
                // A seat for the mark, off the line.
                paint::fill_circle(surface, ix, iy, icon / 2.0 + 3.0, look.ground, 255);
            }
            _ => {}
        }
        match now {
            Call::Flying(since) if at == IN_FLIGHT => {
                let clock = (since != REST && look.clock_ms != 0).then_some(look.clock_ms);
                spinner::draw_ring(surface, ix, iy, icon, Spin::Turning(clock));
            }
            Call::Answered(since) | Call::Failed(since)
                if (at == IN_FLIGHT && matches!(now, Call::Answered(_)))
                    || (at == FAILS && matches!(now, Call::Failed(_))) =>
            {
                let mut ended = *look;
                ended.state = if matches!(now, Call::Answered(_)) {
                    ShellPartStateV1::Done
                } else {
                    ShellPartStateV1::Failed
                };
                ended.since_ms = since;
                spinner::draw_ring(surface, ix, iy, icon, Spin::of(&ended));
            }
            _ => {}
        }
    }
    // What the tool chosen is, or what happened.
    let line_cy = r.bottom() - pad - scaled(&th, 6);
    let style = th.text(11, th.ink_soft);
    let clip = ShellRect {
        x: r.x + pad,
        y: line_cy - scaled(&th, 9),
        w: r.w - pad * 2,
        h: scaled(&th, 18),
    };
    let words = |at: Option<usize>| match at {
        Some(at) => TOOLS[at].3,
        None => match now {
            Call::Flying(_) => "ホスト側の Claude の答えを待っています（mcpfs 経由）",
            Call::Answered(_) => "答えが来ました。版 9c41e0 · check 合格",
            Call::Failed(_) => "pkg add: pkgd が 5 秒以内に応答しませんでした",
            Call::None => "この作業の呼び出し 12 回 · 道具を選ぶと中身が出ます",
        },
    };
    let before = look
        .trying
        .then(|| usize::from(look.was))
        .filter(|_| look.value != look.was)
        .map(|was| words(was.checked_sub(1)));
    swap_words(
        surface,
        clip,
        clip.x,
        th.text_top(line_cy, 11),
        before,
        words(chosen),
        if matches!(now, Call::Failed(_)) {
            th.text(11, th.attention)
        } else {
            style
        },
        chose_t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(TICKER_MS.max(kit::MARK_MS).max(SHOW_MS) + 45)
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for tool in places(th, r).tools {
        out.push(tool);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if usize::from(control) >= TOOLS.len() {
        return None;
    }
    let value = u16::from(control) + 1;
    let value = if tried.value == value { 0 } else { value };
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "tool-calls-network",
    group: ShellPartGroupV1::Runs,
    name: "呼び出しのつながり",
    role: "呼び出しが Claude から MCP の道具、その先のサービスへどうつながったかを、線と回数で示す。答えを待つ呼び出しは道筋を描き、答えが来ると回数が回る",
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
    play_ms: 1_400,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
