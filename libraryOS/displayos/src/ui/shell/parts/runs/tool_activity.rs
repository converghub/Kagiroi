//! tool-activity（道具の動き）: the calls of a run's tools put together —
//! how many of each kind and how long they took in all, and the latest
//! calls as lines (tool-call-card's). A call that comes in adds to its kind
//! and to the total: the digits roll. Picking a kind shows its calls alone;
//! the lines make way for the others one after another.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, STAGGER_MS, TICKER_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::spinner::Spin;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{coming, length, still_coming, touch};
use super::tool_call_card::{self, Call, Line};

/// The kinds of calls.
const KINDS: [&str; 4] = ["読む", "調べる", "頼む", "書く"];

/// The run's calls, newest first: the call, its kind and how long it took.
const CALLS: [(Call<'static>, usize, u64); 6] = [
    (
        Call {
            verb: "確かめる",
            object: "システムコールの回数（直近 10 秒）",
            detail: "accept4 は 0 回",
        },
        1,
        900,
    ),
    (
        Call {
            verb: "書く",
            object: "報告の下書き（改善の記録）",
            detail: "見つけた問題・変更・確かめた結果",
        },
        3,
        300,
    ),
    (
        Call {
            verb: "頼む",
            object: "ホスト側の Claude（MCP）",
            detail: "接続が来るまで待つ形に直した版を作ってほしい",
        },
        2,
        1_600,
    ),
    (
        Call {
            verb: "読む",
            object: "displayos の接続待ちの処理",
            detail: "接続が来たかを、待たずに繰り返し確かめている",
        },
        0,
        400,
    ),
    (
        Call {
            verb: "調べる",
            object: "システムコールの回数（直近 10 秒）",
            detail: "displayos が accept4 を毎秒 約 5,000 回",
        },
        1,
        800,
    ),
    (
        Call {
            verb: "読む",
            object: "KLog2 の displayos の記録（直近 1 分）",
            detail: "接続待ちの行が 1 秒に 5,000 行",
        },
        0,
        600,
    ),
];

/// How many calls of each kind the run made in all, with the newest; and
/// how long all of them took.
const COUNTS: [u32; 4] = [6, 3, 2, 1];
const TOTAL_MS: u64 = 18_400;
/// How long the newest call runs in the sample.
const NEWEST_MS: u64 = 900;
/// Lines shown at once.
const SHOWN: usize = 3;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 400),
        scaled(th, 70) + tool_call_card::line_h(th) * SHOWN as i32 + scaled(th, 22),
    )
}

/// The calls of kind `filter` (0: all), newest first, by their place.
fn listed(filter: usize) -> impl Iterator<Item = usize> {
    CALLS
        .iter()
        .enumerate()
        .filter(move |(_, (_, kind, _))| filter == 0 || *kind + 1 == filter)
        .map(|(at, _)| at)
}

/// How the newest call stands: running since, or ended since; and how the
/// run's other calls went.
#[derive(Clone, Copy, Debug)]
struct Newest {
    /// How long ago it came in; `REST`: long ago.
    came_ms: u64,
    running: bool,
    /// How long ago it ended; `REST`: long ago.
    ended_ms: u64,
    failed: bool,
}

fn newest(look: &PartLook) -> Newest {
    let still = look.at_rest_now() || look.clock_ms == 0;
    if look.trying {
        let since = look.since_ms;
        return Newest {
            came_ms: if still { REST } else { since },
            running: !still && since < NEWEST_MS,
            ended_ms: if still || since < NEWEST_MS {
                REST
            } else {
                since - NEWEST_MS
            },
            failed: false,
        };
    }
    let since = if still { REST } else { look.since_ms };
    match look.state {
        ShellPartStateV1::Running => Newest {
            came_ms: since,
            running: true,
            ended_ms: REST,
            failed: false,
        },
        ShellPartStateV1::Done => Newest {
            came_ms: REST,
            running: false,
            ended_ms: since,
            failed: false,
        },
        ShellPartStateV1::Failed => Newest {
            came_ms: REST,
            running: false,
            ended_ms: since,
            failed: true,
        },
        _ => Newest {
            came_ms: REST,
            running: false,
            ended_ms: REST,
            failed: false,
        },
    }
}

fn chip_rects(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 5] {
    let pad = scaled(th, 12);
    let y = r.y + pad + scaled(th, 24);
    let h = scaled(th, 24);
    let mut x = r.x + pad;
    let mut out = [ShellRect::EMPTY; 5];
    let style = th.text(11, [0; 3]);
    for (at, slot) in out.iter_mut().enumerate() {
        let name = if at == 0 { "すべて" } else { KINDS[at - 1] };
        let w = paint::measure(name, style)
            + if at == 0 {
                0
            } else {
                kit::ticker_width(kit::digits(style), 2) + scaled(th, 4)
            }
            + scaled(th, 18);
        *slot = ShellRect { x, y, w, h };
        x += w + scaled(th, 6);
    }
    out
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let now = newest(look);
    // Before the newest came in, it was one less.
    let arrived = now.came_ms != REST && look.clock_ms != 0;
    let rolling = arrived.then_some(now.came_ms);
    // The head: the run's calls and their time in all.
    let head_cy = r.y + pad + scaled(&th, 6);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, th.ink).semibold(),
        "道具の動き",
        r.w / 2,
    );
    let total: u32 = COUNTS.iter().sum();
    let digits = kit::digits(th.text(12, th.ink_soft));
    let time = length(TOTAL_MS);
    let time_w = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 12),
        th.text(12, th.ink_faint),
        time.as_str(),
        scaled(&th, 80),
    );
    let unit_x = r.right() - pad - time_w - scaled(&th, 8);
    let unit_w = paint::text_right(
        surface,
        unit_x,
        th.text_top(head_cy, 12),
        th.text(12, th.ink_faint),
        "回 ·",
        scaled(&th, 30),
    );
    let (old, new) = (
        format::text(format_args!("{}", total - 1)),
        format::text(format_args!("{total}")),
    );
    kit::ticker(
        surface,
        unit_x - unit_w - scaled(&th, 3),
        th.text_top(head_cy, 12),
        digits,
        old.as_str(),
        new.as_str(),
        2,
        rolling,
        TICKER_MS,
    );
    // The kinds, each with its count; the chosen one outlined.
    let chosen = if look.trying {
        usize::from(look.value)
    } else {
        0
    };
    let newest_kind = CALLS[0].1;
    for (at, chip) in chip_rects(&th, r).iter().enumerate() {
        let (lit, held) = touch(look, at as u8);
        let on = at == chosen;
        paint::fill_round_rect(
            surface,
            *chip,
            chip.h / 2,
            if on { look.live } else { th.line },
            if on {
                40
            } else {
                (10.0 + 14.0 * lit + if held { 12.0 } else { 0.0 }) as u8
            },
        );
        paint::stroke_round_rect(
            surface,
            *chip,
            chip.h / 2,
            if on { look.live } else { th.line },
            if on { 200 } else { th.line_alpha.max(40) / 2 },
        );
        let cy = chip.y + chip.h / 2;
        let name = if at == 0 { "すべて" } else { KINDS[at - 1] };
        let failed_kind = now.failed && at == newest_kind + 1;
        let style = th.text(11, if on || lit > 0.0 { th.ink } else { th.ink_soft });
        let w = paint::text(
            surface,
            chip.x + scaled(&th, 9),
            th.text_top(cy, 11),
            style,
            name,
            chip.w,
        );
        if at > 0 {
            let n = COUNTS[at - 1];
            let (old, new) = (
                format::text(format_args!("{}", n - 1)),
                format::text(format_args!("{n}")),
            );
            let style = kit::digits(th.text(
                11,
                if failed_kind {
                    th.attention
                } else {
                    th.ink_faint
                },
            ));
            kit::ticker(
                surface,
                chip.x + scaled(&th, 9) + w + scaled(&th, 4) + kit::ticker_width(style, 2),
                th.text_top(cy, 11),
                style,
                old.as_str(),
                new.as_str(),
                2,
                rolling.filter(|_| at == newest_kind + 1),
                TICKER_MS,
            );
        }
    }
    // The latest calls of the kind chosen.
    let lh = tool_call_card::line_h(&th);
    let list_y = r.y + pad + scaled(&th, 56);
    let switched = look.trying && look.value_since_ms != REST && look.clock_ms != 0;
    let mut shown = 0;
    for (row, at) in listed(chosen).take(SHOWN).enumerate() {
        let (call, _, ms) = CALLS[at];
        let is_newest = at == 0;
        let (spin, taken) = if is_newest && now.running {
            (
                Spin::Turning((look.clock_ms != 0).then_some(look.clock_ms)),
                // At rest, the moment a state's cell shows.
                if now.came_ms == REST {
                    400
                } else {
                    now.came_ms
                },
            )
        } else if is_newest {
            let mut ended = *look;
            ended.state = if now.failed {
                ShellPartStateV1::Failed
            } else {
                ShellPartStateV1::Done
            };
            ended.since_ms = now.ended_ms;
            (Spin::of(&ended), if now.failed { 1_200 } else { NEWEST_MS })
        } else {
            (
                Spin::Ended {
                    mark: kit::Mark::Check,
                    t: 1.0,
                    drawn: 1.0,
                },
                ms,
            )
        };
        let text = if is_newest && now.failed {
            format::plain("止まった")
        } else {
            length(taken.min(u64::MAX / 4))
        };
        let (dy, strength) = if switched {
            coming(&th, look, look.value_since_ms, row)
        } else if is_newest && arrived {
            coming(&th, look, now.came_ms, 0)
        } else {
            (0, 1.0)
        };
        let line = Line {
            spin,
            seconds: text.as_str(),
            wash: 0.0,
            open: 0.0,
            coming: (dy as f32, strength),
        };
        tool_call_card::draw_line(
            surface,
            ShellRect {
                x: r.x + pad / 2,
                y: list_y + row as i32 * lh,
                w: r.w - pad,
                h: lh,
            },
            &call,
            &line,
            look.ground,
        );
        shown += 1;
    }
    // How many more there are.
    let rest = COUNTS
        .iter()
        .enumerate()
        .filter(|(kind, _)| chosen == 0 || *kind + 1 == chosen)
        .map(|(_, n)| *n as usize)
        .sum::<usize>()
        .saturating_sub(shown);
    if rest > 0 {
        let text = format::text(format_args!("ほか {rest} 回"));
        let _ = paint::text(
            surface,
            r.x + pad,
            list_y + SHOWN as i32 * lh + scaled(&th, 4),
            th.text(11, th.ink_faint),
            text.as_str(),
            r.w - pad * 2,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        let came = look.since_ms < NEWEST_MS + kit::MARK_MS.max(TICKER_MS + 2 * STAGGER_MS);
        return came || (look.value_since_ms != REST && still_coming(SHOWN, look.value_since_ms));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = ShellPartStateV1::Running;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for chip in chip_rects(th, r) {
        out.push(chip);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if usize::from(control) > KINDS.len() || u16::from(control) == tried.value {
        return None;
    }
    Some(tried.valued(u16::from(control), now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "tool-activity",
    group: ShellPartGroupV1::Runs,
    name: "道具の動き",
    role: "道具の呼び出しを種類ごとの回数と合計の時間にまとめ、新しい呼び出しの行を並べる。呼び出しが来ると数が回る。種類を選ぶとその行だけになる",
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
    play_ms: 2_400,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
