//! agent-monitor（エージェントの見張り）: each agent at work as a tile —
//! Claude Code in the guest, Claude on the host, the cloned VM — with what
//! it is doing, the CPU it uses over the last samples, its memory and how
//! long ago it last answered. When a new sample comes in, the line moves
//! along by one and the numbers roll; an agent that has not answered for
//! too long is outlined in the color of attention. Picking a tile says
//! more of it.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{Who, dot, swap_words, text_fit, touch};

/// One agent watched.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Watched<'a> {
    pub who: Who,
    pub name: &'a str,
    pub doing: &'a str,
    /// CPU in hundredths of a core, one sample a second, oldest first.
    pub cpu: &'a [u16],
    pub memory: &'a str,
    pub detail: &'a str,
}

/// Samples of each agent: twelve shown, and four more that come in while
/// the sample to try runs.
const GUEST_CPU: [u16; 16] = [8, 9, 14, 12, 10, 11, 18, 16, 12, 13, 12, 12, 15, 11, 9, 10];
const HOST_CPU: [u16; 16] = [0, 0, 1, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0];
const VM_CPU: [u16; 16] = [
    180, 192, 188, 195, 176, 190, 185, 191, 189, 194, 187, 190, 193, 186, 190, 188,
];

const WATCHED: [Watched<'static>; 3] = [
    Watched {
        who: Who::Guest,
        name: "ゲストの Claude",
        doing: "作業中",
        cpu: &GUEST_CPU,
        memory: "412 MiB",
        detail: "ゲストの Claude · pid 212 · Linux 互換 · 文脈の 61% を使用",
    },
    Watched {
        who: Who::Host,
        name: "ホスト側の Claude",
        doing: "待機",
        cpu: &HOST_CPU,
        memory: "—",
        detail: "ホスト側の Claude · mcpfs で待ち受け · 今日の利用量は上限の 38%",
    },
    Watched {
        who: Who::System,
        name: "複製した VM",
        doing: "比べている",
        cpu: &VM_CPU,
        memory: "2.0 GiB",
        detail: "複製した VM · 基準と候補を交互に · 5 / 10 回 · 残り 約 12 分",
    },
];

/// Samples shown at once, how often one comes in the sample to try, and how
/// many come.
const SHOWN: usize = 12;
const SAMPLE_MS: u64 = 1_400;
const COMING: usize = 4;
/// How long the cloned VM has not answered when it failed.
const SILENT_S: u32 = 45;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 450), scaled(th, 170))
}

fn tiles(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    let pad = scaled(th, 12);
    let gap = scaled(th, 8);
    let w = (r.w - pad * 2 - gap * 2) / 3;
    core::array::from_fn(|at| ShellRect {
        x: r.x + pad + at as i32 * (w + gap),
        y: r.y + pad + scaled(th, 22),
        w,
        h: scaled(th, 104),
    })
}

/// How many samples have come in, and how long ago the last came.
fn samples(look: &PartLook) -> (usize, u64) {
    if look.at_rest_now() || look.clock_ms == 0 {
        return (if look.trying { COMING } else { 0 }, REST);
    }
    if look.trying {
        let k = ((look.since_ms / SAMPLE_MS) as usize).min(COMING);
        if k == 0 {
            return (0, REST);
        }
        return (k, look.since_ms - k as u64 * SAMPLE_MS);
    }
    match look.state {
        // In the state of work going on, one sample has just come in.
        ShellPartStateV1::Running => (1, look.since_ms),
        _ => (0, REST),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let disabled = look.state == ShellPartStateV1::Disabled;
    let failed = look.state == ShellPartStateV1::Failed && !look.trying;
    let head_cy = r.y + pad + scaled(&th, 5);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, if disabled { th.ink_soft } else { th.ink })
            .semibold(),
        "エージェントの見張り",
        r.w / 2,
    );
    let _ = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(11, if disabled { th.attention } else { th.ink_faint }),
        if disabled {
            "見張りを止めています"
        } else {
            "1 秒ごと · 直近 12 秒"
        },
        r.w / 2,
    );
    let (k, ago) = samples(look);
    let entering = (ago != REST && look.clock_ms != 0)
        .then(|| ease_out(super::super::motion::progress(ago, MOVE_MS)));
    let chosen = look
        .trying
        .then(|| usize::from(look.value))
        .filter(|v| *v > 0)
        .map(|v| v - 1);
    for (at, (tile, w)) in tiles(&th, r).iter().zip(WATCHED.iter()).enumerate() {
        let silent = failed && at == 2;
        let (lit, held) = if disabled {
            (0.0, false)
        } else {
            touch(look, at as u8)
        };
        let on = chosen == Some(at);
        paint::fill_round_rect(
            surface,
            *tile,
            scaled(&th, 7),
            th.line,
            (8.0 + 10.0 * lit + if held { 8.0 } else { 0.0 }) as u8,
        );
        let (edge, alpha) = if silent {
            (th.attention, 220)
        } else if on {
            (look.live, 200)
        } else {
            (th.line, th.line_alpha.max(40) / 2)
        };
        paint::stroke_round_rect(surface, *tile, scaled(&th, 7), edge, alpha);
        let x = tile.x + scaled(&th, 10);
        let name_cy = tile.y + scaled(&th, 14);
        dot(
            surface,
            x as f32 + 3.0,
            name_cy as f32,
            3.0,
            if disabled {
                th.ink_dim
            } else {
                w.who.color(&th)
            },
            1.0,
        );
        let _ = text_fit(
            surface,
            x + scaled(&th, 10),
            th.text_top(name_cy, 12),
            th.text(12, if disabled { th.ink_dim } else { th.ink })
                .semibold(),
            w.name,
            tile.w - scaled(&th, 30),
        );
        // What it is doing, with its ring while it works.
        let doing_cy = name_cy + scaled(&th, 19);
        let mut dx = x;
        // Only work going on has its ring; at rest the agents wait.
        let works = (look.trying || look.state == ShellPartStateV1::Running) && at != 1;
        if works {
            let icon = scaled(&th, 11) as f32;
            let turning = look.clock_ms != 0
                && !look.at_rest_now()
                && (look.trying || look.state == ShellPartStateV1::Running);
            spinner::draw_ring(
                surface,
                dx as f32 + icon / 2.0,
                doing_cy as f32,
                icon,
                Spin::Turning(turning.then_some(look.clock_ms)),
            );
            dx += scaled(&th, 15);
        }
        let doing = if silent {
            format::plain("応答なし")
        } else if !works && at == 2 {
            format::plain("待機 · 次は 23:00")
        } else if !works {
            format::plain("待機")
        } else if at == 2 {
            format::text(format_args!("比べている {} / 10", 4 + k.min(1)))
        } else {
            format::plain(w.doing)
        };
        let _ = paint::text(
            surface,
            dx,
            th.text_top(doing_cy, 11),
            th.text(
                11,
                if silent {
                    th.attention
                } else if disabled {
                    th.ink_dim
                } else {
                    th.ink_soft
                },
            ),
            doing.as_str(),
            tile.right() - scaled(&th, 8) - dx,
        );
        // The CPU over the last samples, moving along as one comes in.
        let start = k;
        let values = &w.cpu[start..start + SHOWN];
        let max = if at == 2 { 400 } else { 40 };
        let line = ShellRect {
            x,
            y: doing_cy + scaled(&th, 12),
            w: tile.w - scaled(&th, 20),
            h: scaled(&th, 22),
        };
        let color = if disabled {
            th.ink_dim
        } else if silent {
            th.attention
        } else {
            w.who.color(&th)
        };
        let enter = entering
            .filter(|t| *t < 1.0 && start > 0)
            .map(|t| (w.cpu[start - 1], 1.0 - t));
        paint::sparkline(surface, line, values, max, color, None, enter);
        // The numbers: they roll when a sample comes in.
        let num_y = line.bottom() + scaled(&th, 5);
        let cpu_now = values[SHOWN - 1];
        let cpu_was = if start > 0 {
            w.cpu[start + SHOWN - 2]
        } else {
            cpu_now
        };
        let (old, new) = (
            format::text(format_args!("{}.{:02}", cpu_was / 100, cpu_was % 100)),
            format::text(format_args!("{}.{:02}", cpu_now / 100, cpu_now % 100)),
        );
        let digits = kit::digits(th.text(11, if disabled { th.ink_dim } else { th.ink }));
        let cols = 4;
        kit::ticker(
            surface,
            x + kit::ticker_width(digits, cols),
            num_y,
            digits,
            old.as_str(),
            new.as_str(),
            cols,
            (ago != REST && look.clock_ms != 0 && cpu_was != cpu_now).then_some(ago),
            TICKER_MS,
        );
        let unit_x = x + kit::ticker_width(digits, cols) + scaled(&th, 3);
        let unit_w = paint::text(
            surface,
            unit_x,
            num_y,
            th.text(11, th.ink_faint),
            "コア",
            scaled(&th, 30),
        );
        let _ = text_fit(
            surface,
            unit_x + unit_w + scaled(&th, 8),
            num_y,
            th.text(11, th.ink_faint),
            w.memory,
            tile.right() - scaled(&th, 8) - unit_x - unit_w - scaled(&th, 8),
        );
        // How long ago it last answered.
        let answer_y = num_y + scaled(&th, 16);
        let answered = if silent {
            format::text(format_args!("最後の応答 {SILENT_S} 秒前"))
        } else if at == 1 {
            format::plain("最後の応答 41 秒前")
        } else {
            format::plain("最後の応答 1 秒前")
        };
        let _ = text_fit(
            surface,
            x,
            answer_y,
            th.text(11, if silent { th.attention } else { th.ink_faint }),
            answered.as_str(),
            tile.w - scaled(&th, 16),
        );
    }
    // More of the tile chosen.
    let line_cy = r.bottom() - pad - scaled(&th, 4);
    let style = th.text(11, if failed { th.attention } else { th.ink_soft });
    let clip = ShellRect {
        x: r.x + pad,
        y: line_cy - scaled(&th, 9),
        w: r.w - pad * 2,
        h: scaled(&th, 18),
    };
    let words = |at: Option<usize>| match at {
        Some(at) => WATCHED[at].detail,
        None if failed => "複製した VM が 45 秒応答しません。比べるのを止めて記録を残しました",
        None => "タイルを選ぶと、そのエージェントの詳しいことが出ます",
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
        return true;
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => true,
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
    for tile in tiles(th, r) {
        out.push(tile);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if usize::from(control) >= WATCHED.len() {
        return None;
    }
    let at = u16::from(control) + 1;
    let next = if tried.value == at { 0 } else { at };
    // The samples keep coming as they did: only the tile chosen changes.
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-monitor",
    group: ShellPartGroupV1::Runs,
    name: "エージェントの見張り",
    role: "動いているエージェントごとに、していること、CPU の推移、記憶、最後の応答を並べる。新しい値が来ると線が一つ進み数が回る。応答が途絶えると注意の色で囲む",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: SAMPLE_MS * COMING as u64 + 600,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
