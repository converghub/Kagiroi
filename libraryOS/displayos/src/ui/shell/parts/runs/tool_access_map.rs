//! tool-access-map（道具の権限の地図）: which agent may touch which tool
//! or resource, as the namespaces and the table of asked capabilities say:
//! a row an agent, a column a tool, and in each cell whether it is left to
//! the agent, asked first or out of its reach. Picking a column lights it
//! and says where the rule comes from. A rule being changed turns its
//! cell's ring until the record says it holds; then the new mark lands.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{Who, dot, swap_words, text_fit, touch};

/// What an agent may do with a tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum May {
    /// Left to it.
    Yes,
    /// Asked first.
    Ask,
    /// Out of its reach.
    No,
}

/// The tools, short, and where each rule comes from.
const TOOLS: [(&str, &str); 6] = [
    (
        "KLog2",
        "KLog2 · /svc/klog を読み取り専用で見せる（名前空間の表）",
    ),
    (
        "回数",
        "システムコールの回数 · DiagnosticsOS の読み口（名前空間の表）",
    ),
    ("/home", "/home · 説明書きの [caps] の home:rw から"),
    (
        "pkg",
        "pkg add · pkgd に頼む。任せる度合いが「範囲内」まで聞く",
    ),
    ("入れ替え", "入れ替え · 承認の関門で本人が通したものだけ"),
    (
        "外へ",
        "外への通信 · api.anthropic.com:443 だけ（NetworkOS）",
    ),
];

/// The agents, as rows.
const AGENTS: [(Who, &str); 3] = [
    (Who::Guest, "ゲストの Claude"),
    (Who::Host, "ホスト側の Claude"),
    (Who::Codex, "Codex（ゲスト）"),
];

use May::{Ask, No, Yes};
const RULES: [[May; 6]; 3] = [
    [Yes, Yes, Yes, Ask, Ask, Yes],
    [Yes, Yes, No, No, No, Yes],
    [Yes, No, Yes, Ask, No, Yes],
];
/// The rule the sample changes: Codex's pkg add, from asked to out of reach.
const CHANGED: (usize, usize) = (2, 3);

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 430), scaled(th, 176))
}

struct Grid {
    left: i32,
    col: i32,
    head_y: i32,
    top: i32,
    row_h: i32,
}

fn grid(th: &ShellThemeV1, r: ShellRect) -> Grid {
    let pad = scaled(th, 12);
    let label_w = scaled(th, 136);
    Grid {
        left: r.x + pad + label_w,
        col: (r.w - pad * 2 - label_w) / TOOLS.len() as i32,
        head_y: r.y + pad + scaled(th, 22),
        top: r.y + pad + scaled(th, 44),
        row_h: scaled(th, 24),
    }
}

impl Grid {
    fn column(&self, at: usize) -> ShellRect {
        ShellRect {
            x: self.left + self.col * at as i32,
            y: self.head_y - 2,
            w: self.col,
            h: self.top + self.row_h * AGENTS.len() as i32 - self.head_y + 2,
        }
    }
}

/// The rule in a cell as the sample's state has it, and how long ago it
/// changed when it is the changed one.
fn rule(look: &PartLook, agent: usize, tool: usize) -> (May, Option<u64>) {
    let base = RULES[agent][tool];
    if (agent, tool) != CHANGED || look.trying {
        return (base, None);
    }
    match look.state {
        ShellPartStateV1::Running => (base, Some(REST)),
        ShellPartStateV1::Done => (
            No,
            Some(if look.at_rest_now() || look.clock_ms == 0 {
                REST
            } else {
                look.since_ms
            }),
        ),
        _ => (base, None),
    }
}

fn mark(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    may: May,
    strength: f32,
    ground: Rgb,
    dim: bool,
) {
    let th = surface.th;
    let s = strength.clamp(0.0, 1.0);
    match may {
        May::Yes => {
            let color = if dim { th.ink_dim } else { th.ok };
            paint::fill_circle(surface, cx, cy, 4.0, kit::faded(ground, color, s), 255);
        }
        May::Ask => {
            let color = if dim { th.ink_dim } else { th.ink_soft };
            paint::ring(surface, cx, cy, 4.0, 1.4, kit::faded(ground, color, s), 255);
        }
        May::No => {
            let color = if dim { th.ink_dim } else { th.ink_faint };
            paint::line(
                surface,
                (cx - 4.0, cy),
                (cx + 4.0, cy),
                1.4,
                kit::faded(ground, color, s * 0.8),
                255,
            );
        }
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let g = grid(&th, r);
    let disabled = look.state == ShellPartStateV1::Disabled;
    let head_cy = r.y + pad + scaled(&th, 4);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, if disabled { th.ink_soft } else { th.ink })
            .semibold(),
        "道具の権限",
        r.w / 2,
    );
    // The legend.
    let legend_style = th.text(11, th.ink_faint);
    let mut x = r.right() - pad;
    for (may, words) in [(No, "触れない"), (Ask, "聞く"), (Yes, "任せる")] {
        let w = paint::measure(words, legend_style);
        x -= w;
        let _ = paint::text(
            surface,
            x,
            th.text_top(head_cy, 11),
            legend_style,
            words,
            w + 1,
        );
        x -= scaled(&th, 10);
        mark(
            surface,
            x as f32,
            head_cy as f32,
            may,
            1.0,
            look.ground,
            disabled,
        );
        x -= scaled(&th, 14);
    }
    // The column chosen, or touched.
    let chosen = look
        .trying
        .then(|| usize::from(look.value))
        .filter(|v| *v > 0)
        .map(|v| v - 1);
    for at in 0..TOOLS.len() {
        let col = g.column(at);
        let (lit, held) = if disabled {
            (0.0, false)
        } else {
            touch(look, at as u8)
        };
        if chosen == Some(at) {
            let t = look.value_out(MOVE_MS);
            paint::fill_round_rect(surface, col, scaled(&th, 5), look.live, (34.0 * t) as u8);
            paint::stroke_round_rect(surface, col, scaled(&th, 5), look.live, (180.0 * t) as u8);
        } else if lit > 0.0 {
            paint::fill_round_rect(
                surface,
                col,
                scaled(&th, 5),
                th.line,
                (12.0 * lit + if held { 10.0 } else { 0.0 }) as u8,
            );
        }
        let (name, _) = TOOLS[at];
        let style = th.text(
            11,
            if chosen == Some(at) {
                th.ink
            } else {
                th.ink_soft
            },
        );
        let w = paint::measure(name, style).min(g.col - 2);
        let _ = text_fit(
            surface,
            col.x + (g.col - w) / 2,
            g.head_y,
            if disabled {
                th.text(11, th.ink_dim)
            } else {
                style
            },
            name,
            g.col - 2,
        );
    }
    // The rows: each agent and its rules.
    for (row, (who, name)) in AGENTS.iter().enumerate() {
        let cy = g.top + row as i32 * g.row_h + g.row_h / 2;
        if row > 0 {
            paint::blend_rect(
                surface,
                ShellRect {
                    x: r.x + pad,
                    y: cy - g.row_h / 2,
                    w: r.w - pad * 2,
                    h: 1,
                },
                th.line,
                th.line_alpha.max(30) / 4,
            );
        }
        dot(
            surface,
            (r.x + pad + 3) as f32,
            cy as f32,
            3.0,
            if disabled { th.ink_dim } else { who.color(&th) },
            1.0,
        );
        let _ = text_fit(
            surface,
            r.x + pad + scaled(&th, 12),
            th.text_top(cy, 12),
            th.text(12, if disabled { th.ink_dim } else { th.ink }),
            name,
            g.left - r.x - pad - scaled(&th, 16),
        );
        for tool in 0..TOOLS.len() {
            let cx = (g.left + g.col * tool as i32 + g.col / 2) as f32;
            let (may, changed) = rule(look, row, tool);
            match changed {
                Some(REST) if look.state == ShellPartStateV1::Running => {
                    let spin = Spin::Turning(
                        (look.clock_ms != 0 && !look.at_rest_now()).then_some(look.clock_ms),
                    );
                    spinner::draw_ring(surface, cx, cy as f32, scaled(&th, 12) as f32, spin);
                }
                Some(ago) if ago != REST => {
                    // The new rule lands where the old one fades.
                    let mut one = *look;
                    one.since_ms = ago;
                    let t = one.out(0, SHOW_MS);
                    mark(surface, cx, cy as f32, Ask, 1.0 - t, look.ground, disabled);
                    mark(surface, cx, cy as f32, may, t, look.ground, disabled);
                    paint::ring(
                        surface,
                        cx,
                        cy as f32,
                        8.0 + 3.0 * t,
                        1.0,
                        look.live,
                        (160.0 * (1.0 - t)) as u8,
                    );
                }
                _ => mark(surface, cx, cy as f32, may, 1.0, look.ground, disabled),
            }
        }
    }
    // Where the rule of the column chosen comes from, or what changed.
    let line_cy = r.bottom() - pad - scaled(&th, 6);
    let style = th.text(11, if disabled { th.ink_dim } else { th.ink_soft });
    let clip = ShellRect {
        x: r.x + pad,
        y: line_cy - scaled(&th, 9),
        w: r.w - pad * 2,
        h: scaled(&th, 18),
    };
    let words = |at: Option<usize>| match at {
        Some(at) => TOOLS[at].1,
        None => match look.state {
            ShellPartStateV1::Running => "Codex の pkg add を「触れない」に変えています",
            ShellPartStateV1::Done => "Codex の pkg add を「触れない」にしました",
            ShellPartStateV1::Disabled => {
                "権限の表を読めません。OrchestratorOS の応答を待っています"
            }
            _ => "列を選ぶと、その決まりの出どころが出ます",
        },
    };
    let now = words(chosen);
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
        now,
        style,
        if look.trying {
            look.value_out(MOVE_MS)
        } else {
            1.0
        },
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
        ShellPartStateV1::Done => look.within(SHOW_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let g = grid(th, r);
    for at in 0..TOOLS.len() {
        out.push(g.column(at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if usize::from(control) >= TOOLS.len() {
        return None;
    }
    let value = u16::from(control) + 1;
    // Picked again, the column goes back to none.
    let value = if tried.value == value { 0 } else { value };
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "tool-access-map",
    group: ShellPartGroupV1::Runs,
    name: "道具の権限の地図",
    role: "どのエージェントがどの道具・資源に触れられるかを、任せる・聞く・触れないの印で並べる（名前空間と権限の表から）。列を選ぶと決まりの出どころが出る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_200,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
