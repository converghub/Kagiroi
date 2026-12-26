//! agent-trail（作業の足跡）: the way an agent went — the files it read,
//! the commands it ran, what it wrote — as a trail of steps down one line.
//! A step that comes in rises into place and the line is drawn down to
//! it; the step at work turns its ring until its record ends it. Each kind
//! of step has its own mark. Picking a step says it in full.
//!
//! Made anew in place of `codex_trail`, which had nothing to feed it.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{coming, row_wash, swap_words, text_fit, touch};

/// The kind of a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Step {
    /// A tool of Kagiroi's MCP server.
    Looked,
    Read,
    Ran,
    Wrote,
    Asked,
}

impl Step {
    const fn verb(self) -> &'static str {
        match self {
            Self::Looked => "調べた",
            Self::Read => "読んだ",
            Self::Ran => "走らせた",
            Self::Wrote => "書いた",
            Self::Asked => "頼んだ",
        }
    }
}

/// One step: its kind, what it touched, what came of it, and all of it.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Footstep<'a> {
    pub step: Step,
    pub target: &'a str,
    pub result: &'a str,
    pub full: &'a str,
}

const fn f(
    step: Step,
    target: &'static str,
    result: &'static str,
    full: &'static str,
) -> Footstep<'static> {
    Footstep {
        step,
        target,
        result,
        full,
    }
}

const TRAIL: [Footstep<'static>; 6] = [
    f(
        Step::Looked,
        "システムコールの回数（直近 10 秒）",
        "毎秒 5,000",
        "システムコールの回数 · displayos が accept4 を毎秒 約 5,000 回",
    ),
    f(
        Step::Ran,
        "rg -n accept4 src/runtime",
        "3 件",
        "rg -n accept4 src/runtime · 終了 0 · 3 件",
    ),
    f(
        Step::Read,
        "src/runtime/listen.rs",
        "210 行",
        "libraryOS/displayos/src/runtime/listen.rs を 210 行",
    ),
    f(
        Step::Wrote,
        "src/runtime/listen.rs",
        "+12 −4",
        "listen.rs · 接続が来るまで待つ形に直した下書き",
    ),
    f(
        Step::Asked,
        "ホスト側の Claude（mcpfs）",
        "11.3 秒",
        "ホストに頼んだ · ビルドと検査 · 版 9c41e0 が返った",
    ),
    f(
        Step::Looked,
        "システムコールの回数（直近 10 秒）",
        "accept4 0 回",
        "システムコールの回数 · accept4 は 0 回",
    ),
];
/// What the last step says when it failed.
const FAILED_RESULT: &str = "応答なし";

/// How often a step comes in the sample to try, and how long the last runs.
const STEP_MS: u64 = 450;
const LAST_MS: u64 = 700;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 420),
        scaled(th, 40) + row_h(th) * TRAIL.len() as i32 + scaled(th, 26),
    )
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

/// How the trail stands: how many steps are there, how long ago the last
/// came, whether it still runs, and how it ended.
#[derive(Clone, Copy, Debug)]
struct Trail {
    count: usize,
    last_since: u64,
    running: bool,
    end: Option<(kit::Mark, u64)>,
}

fn trail(look: &PartLook) -> Trail {
    let still = look.at_rest_now() || look.clock_ms == 0;
    let n = TRAIL.len();
    if look.trying {
        if still {
            return Trail {
                count: n,
                last_since: REST,
                running: false,
                end: Some((kit::Mark::Check, REST)),
            };
        }
        let t = look.since_ms;
        let count = ((t / STEP_MS) as usize + 1).min(n);
        let last_at = (count as u64 - 1) * STEP_MS;
        let since = t - last_at;
        let ended = count == n && since >= LAST_MS;
        return Trail {
            count,
            last_since: since,
            running: count == n && !ended,
            end: ended.then(|| (kit::Mark::Check, since - LAST_MS)),
        };
    }
    let since = if still { REST } else { look.since_ms };
    match look.state {
        ShellPartStateV1::Running => Trail {
            count: n,
            last_since: since,
            running: true,
            end: None,
        },
        ShellPartStateV1::Done => Trail {
            count: n,
            last_since: REST,
            running: false,
            end: Some((kit::Mark::Check, since)),
        },
        ShellPartStateV1::Failed => Trail {
            count: n,
            last_since: REST,
            running: false,
            end: Some((kit::Mark::Cross, since)),
        },
        _ => Trail {
            count: n,
            last_since: REST,
            running: false,
            end: None,
        },
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

/// The mark of a step's kind at (`cx`, `cy`).
fn step_mark(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    step: Step,
    strength: f32,
    ground: super::super::super::paint::Rgb,
) {
    let th = surface.th;
    let ink = kit::faded(ground, th.ink_soft, strength);
    match step {
        Step::Read => paint::ring(surface, cx, cy, 3.5, 1.3, ink, 255),
        Step::Looked => {
            let r = ShellRect {
                x: libm::roundf(cx - 3.5) as i32,
                y: libm::roundf(cy - 3.5) as i32,
                w: 7,
                h: 7,
            };
            paint::stroke_round_rect(surface, r, 2, ink, 255);
        }
        Step::Ran => {
            paint::line(surface, (cx - 3.0, cy - 3.5), (cx + 1.5, cy), 1.4, ink, 255);
            paint::line(surface, (cx + 1.5, cy), (cx - 3.0, cy + 3.5), 1.4, ink, 255);
        }
        Step::Wrote => paint::fill_circle(
            surface,
            cx,
            cy,
            3.8,
            kit::faded(ground, th.ink, strength),
            255,
        ),
        Step::Asked => {
            paint::fill_circle(
                surface,
                cx,
                cy,
                3.8,
                kit::faded(ground, th.brand_low, strength),
                255,
            );
        }
    }
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let now = trail(look);
    let head_cy = r.y + pad + scaled(&th, 5);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, th.ink).semibold(),
        "作業の足跡",
        r.w / 2,
    );
    let _ = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(11, th.ink_faint),
        "ゲスト内の Claude · accept4 の空回り",
        r.w / 2,
    );
    let rh = row_h(&th);
    let top = r.y + scaled(&th, 38);
    let line_x = (r.x + pad + scaled(&th, 8)) as f32;
    // The line down the trail, drawn down to the newest step.
    let last_cy = top as f32 + rh as f32 * (now.count as f32 - 0.5);
    let reach = if now.last_since != REST && now.count > 1 {
        let t = ease_out(super::super::motion::progress(now.last_since, SHOW_MS));
        top as f32 + rh as f32 * (now.count as f32 - 1.5) + rh as f32 * t
    } else {
        last_cy
    };
    paint::line(
        surface,
        (line_x, top as f32 + rh as f32 * 0.5),
        (line_x, reach),
        1.2,
        th.line,
        th.line_alpha.max(60),
    );
    let chosen = look
        .trying
        .then(|| usize::from(look.value))
        .filter(|v| *v > 0)
        .map(|v| v - 1);
    for (at, step) in TRAIL.iter().enumerate().take(now.count) {
        let y = top + at as i32 * rh;
        let newest = at + 1 == now.count;
        let (dy, strength) = if newest && now.last_since != REST {
            coming(&th, look, now.last_since, 0)
        } else {
            (0, 1.0)
        };
        let y = y + dy;
        let cy = y + rh / 2;
        let (lit, held) = touch(look, at as u8);
        let on = chosen == Some(at);
        row_wash(
            surface,
            ShellRect {
                x: r.x + pad / 2 + scaled(&th, 18),
                y: y + 1,
                w: r.w - pad - scaled(&th, 18),
                h: rh - 2,
            },
            lit.max(if on { 0.8 } else { 0.0 }),
            held,
        );
        // Its mark on the line: the ring while it runs, how it ended at
        // the last.
        paint::fill_circle(surface, line_x, cy as f32, 6.0, look.ground, 255);
        let last = at + 1 == TRAIL.len();
        if last && now.running {
            spinner::draw_ring(
                surface,
                line_x,
                cy as f32,
                scaled(&th, 12) as f32,
                Spin::Turning((look.clock_ms != 0 && !look.at_rest_now()).then_some(look.clock_ms)),
            );
        } else if let (true, Some((mark, since))) = (last, now.end) {
            let mut ended = *look;
            ended.state = if mark == kit::Mark::Check {
                ShellPartStateV1::Done
            } else {
                ShellPartStateV1::Failed
            };
            ended.since_ms = since;
            spinner::draw_ring(
                surface,
                line_x,
                cy as f32,
                scaled(&th, 12) as f32,
                Spin::of(&ended),
            );
        } else {
            step_mark(surface, line_x, cy as f32, step.step, strength, look.ground);
        }
        let fade = |c| kit::faded(look.ground, c, strength);
        let x = r.x + pad + scaled(&th, 24);
        let verb_w = paint::text(
            surface,
            x,
            th.text_top(cy, 12),
            th.text(12, fade(th.ink)).semibold(),
            step.step.verb(),
            scaled(&th, 64),
        );
        let failed = last && matches!(now.end, Some((kit::Mark::Cross, _)));
        let result = if failed { FAILED_RESULT } else { step.result };
        let result_w = paint::text_right(
            surface,
            r.right() - pad,
            th.text_top(cy, 11),
            kit::digits(th.text(11, fade(if failed { th.attention } else { th.ink_faint }))),
            result,
            scaled(&th, 90),
        );
        let target_x = x + verb_w + scaled(&th, 8);
        // Paths and commands in the face of code; words in the look's.
        let target = th.text(11, fade(th.ink_soft));
        let target = if step.target.is_ascii() {
            kit::digits(target)
        } else {
            target
        };
        let _ = text_fit(
            surface,
            target_x,
            th.text_top(cy, 11),
            target,
            step.target,
            r.right() - pad - result_w - scaled(&th, 10) - target_x,
        );
    }
    // The step chosen, in full.
    let line_cy = r.bottom() - pad - scaled(&th, 5);
    let style = th.text(11, th.ink_soft);
    let clip = ShellRect {
        x: r.x + pad,
        y: line_cy - scaled(&th, 9),
        w: r.w - pad * 2,
        h: scaled(&th, 18),
    };
    let words = |at: Option<usize>| match at {
        Some(at) => TRAIL[at].full,
        None if matches!(now.end, Some((kit::Mark::Cross, _))) => {
            "最後の確かめが答えを返さなかった · DiagnosticsOS が応答しない"
        }
        None => "段を選ぶと、読んだもの・走らせたものが全部出ます",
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
        if chosen.is_none() && matches!(now.end, Some((kit::Mark::Cross, _))) {
            th.text(11, th.attention)
        } else {
            style
        },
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
        let whole = STEP_MS * (TRAIL.len() as u64 - 1) + LAST_MS + kit::MARK_MS;
        return look.since_ms < whole || look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(kit::MARK_MS.max(MOVE_MS)),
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
    let rh = row_h(th);
    let top = r.y + scaled(th, 38);
    let pad = scaled(th, 12);
    for at in 0..trail(look).count {
        out.push(ShellRect {
            x: r.x + pad / 2 + scaled(th, 18),
            y: top + at as i32 * rh + 1,
            w: r.w - pad - scaled(th, 18),
            h: rh - 2,
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if usize::from(control) >= TRAIL.len() {
        return None;
    }
    let at = u16::from(control) + 1;
    let next = if tried.value == at { 0 } else { at };
    // Pressing keeps the trail where it is: only the step chosen changes.
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-trail",
    group: ShellPartGroupV1::Runs,
    name: "作業の足跡",
    role: "読んだファイル、走らせたコマンド、書いたもの、頼んだことを一本の線に並べる。段が来ると線が下へ伸び、動いている段だけ輪が回る。段を選ぶと全部が出る",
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
    play_ms: STEP_MS * TRAIL.len() as u64 + LAST_MS + 600,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
