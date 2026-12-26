//! run-controls（実行の操作）: one run of an agent with the answers a
//! person has for it while it goes: pause, go on, stop, start over. Its
//! steps lie along a track; the step the run is in is lit, and when a
//! record says it moved on, the next piece fills. Its ring turns and its
//! clock goes on only while the run goes; paused, the ring gives way to two
//! bars and the clock stands. When it ends, the pieces turn to how it went
//! one after another and a mark is drawn.
//!
//! The second half of the file holds small pieces the runs group's parts
//! share (a button as a part's control, words cut with an ellipsis, who
//! did a thing, times as they are written). They are here, in a part's own
//! file, until the foundation takes them into `kit.rs`.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{
    BAR_MS, MOVE_MS, RISE_PX, SHOW_MS, STAGGER_MS, SWAP_PX, TOUCH_MS, ease_out,
};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::spinner::{self, Spin};
use super::super::motion::stagger;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use crate::ui::text::vector::VectorTextStyle;

/// How a run stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum How {
    /// Not started.
    NotYet,
    /// Going: its ring turns, its clock goes on.
    Going,
    /// Paused by the person: the clock stands.
    Paused,
    /// Ended and did what it was for.
    Ended,
    /// Stopped by the person.
    Stopped,
    /// Ended without doing it.
    Failed,
}

/// One run as its record says.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Run<'a> {
    pub title: &'a str,
    /// The steps' short names, in order.
    pub steps: &'a [&'a str],
    /// The step it is in (or ended in).
    pub at: usize,
    pub how: How,
    /// How long it has run.
    pub elapsed_ms: u64,
    /// One line under the track: what it does now, or how it ended.
    pub line: &'a str,
}

// ---- the sample ---------------------------------------------------------------

const STEPS: [&str; 5] = ["調べる", "頼む", "作る", "比べる", "確かめる"];
const DOING: [&str; 5] = [
    "段 1 / 5　調べる · システムコールの回数と KLog2",
    "段 2 / 5　頼む · ホスト側の Claude に版の作り直し",
    "段 3 / 5　作る · dev-hotload の capsule をビルド",
    "段 4 / 5　比べる · 複製した VM で基準と候補を交互に",
    "段 5 / 5　確かめる · 入れた版で accept4 の回数",
];
const TITLE: &str = "夜間の改善 · accept4 の空回りを直す";

/// How long a step of the sample to try takes, and so the whole run.
const STEP_MS: u64 = 1_100;
const RUN_MS: u64 = STEP_MS * STEPS.len() as u64;
/// The run of the state cells: in its fourth step, twelve minutes in.
const CELL_AT: usize = 3;
const CELL_ELAPSED_MS: u64 = 12 * 60_000 + 4_000;

/// In the sample's value: paused, and stopped by the person; the rest is
/// how long it ran before, in tens of milliseconds.
const PAUSED: u16 = 0x8000;
const STOPPED: u16 = 0x4000;
const RAN: u16 = 0x3FFF;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 120))
}

/// The run the sample shows in `look`.
fn sample(look: &PartLook) -> Run<'static> {
    let state = look.state;
    if !look.trying {
        let (how, at, elapsed, line) = match state {
            ShellPartStateV1::Running => (
                How::Going,
                CELL_AT,
                CELL_ELAPSED_MS + if look.moves() { look.since_ms } else { 0 },
                DOING[CELL_AT],
            ),
            ShellPartStateV1::Done => (
                How::Ended,
                STEPS.len() - 1,
                18 * 60_000 + 22_000,
                "18 分 22 秒で終わりました。確認待ちが 1 件あります",
            ),
            ShellPartStateV1::Failed => (
                How::Failed,
                CELL_AT,
                CELL_ELAPSED_MS,
                "段 4 で止まりました: 複製した VM が起動しません",
            ),
            ShellPartStateV1::Disabled => (
                How::NotYet,
                0,
                0,
                "ホスト側とつながっていないので操作できません",
            ),
            _ => (How::NotYet, 0, 0, "22:30 に始まる予定です"),
        };
        return Run {
            title: TITLE,
            steps: &STEPS,
            at,
            how,
            elapsed_ms: elapsed,
            line,
        };
    }
    let ran = u64::from(look.value & RAN) * 10;
    let paused = look.value & PAUSED != 0;
    let (how, elapsed) = match state {
        ShellPartStateV1::Running if paused => (How::Paused, ran),
        ShellPartStateV1::Running => (
            How::Going,
            ran + if look.at_rest_now() { 0 } else { look.since_ms },
        ),
        ShellPartStateV1::Done => (How::Ended, RUN_MS),
        ShellPartStateV1::Failed if look.value & STOPPED != 0 => (How::Stopped, ran),
        ShellPartStateV1::Failed => (How::Failed, ran),
        _ => (How::NotYet, 0),
    };
    let at = ((elapsed / STEP_MS) as usize).min(STEPS.len() - 1);
    let line = match how {
        How::NotYet => "始めていません",
        How::Paused => "一時停止中。複製した VM はそのまま待っています",
        How::Ended => "終わりました。確認待ちが 1 件あります",
        How::Stopped => "止めました。複製した VM は片付けました",
        How::Failed => "止まりました: 複製した VM が起動しません",
        How::Going => DOING[at],
    };
    Run {
        title: TITLE,
        steps: &STEPS,
        at,
        how,
        elapsed_ms: elapsed,
        line,
    }
}

/// The answers the run offers as it stands.
fn answers(how: How, trying: bool) -> &'static [(&'static str, ButtonLevel)] {
    match how {
        How::NotYet => &[("始める", ButtonLevel::Primary)],
        How::Going => &[
            ("一時停止", ButtonLevel::Normal),
            ("止める", ButtonLevel::Quiet),
        ],
        How::Paused => &[
            ("続ける", ButtonLevel::Primary),
            ("止める", ButtonLevel::Quiet),
        ],
        How::Ended if trying => &[("もう一度", ButtonLevel::Normal)],
        How::Ended => &[("記録を見る", ButtonLevel::Normal)],
        How::Stopped | How::Failed => &[
            ("やり直す", ButtonLevel::Primary),
            ("記録を見る", ButtonLevel::Quiet),
        ],
    }
}

/// Where the answers stand, left to right along the bottom.
fn answer_rects(
    th: &ShellThemeV1,
    r: ShellRect,
    how: How,
    trying: bool,
) -> ([ShellRect; 2], usize) {
    let pad = scaled(th, 12);
    let h = scaled(th, 26);
    let y = r.bottom() - pad - h;
    let mut out = [ShellRect::EMPTY; 2];
    let list = answers(how, trying);
    let mut x = r.x + pad;
    for (at, (words, _)) in list.iter().enumerate() {
        let w = widgets::button_width(th, words);
        out[at] = ShellRect { x, y, w, h };
        x += w + scaled(th, 6);
    }
    (out, list.len())
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let run = sample(look);
        draw_run(surface, r, look, &run);
    });
}

/// A run in `r` as `look` shows it: its card, its head, its track, its
/// line and its answers.
pub(in super::super) fn draw_run(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    run: &Run<'_>,
) {
    let th = surface.th;
    let disabled = look.state == ShellPartStateV1::Disabled;
    widgets::card(surface, r);
    let pad = scaled(&th, 12);
    let head_cy = r.y + pad + scaled(&th, 8);
    let icon = scaled(&th, 14);
    let icon_cx = (r.x + pad + icon / 2) as f32;
    draw_how(surface, icon_cx, head_cy as f32, icon as f32, run.how, look);
    // The clock, then the title up to it.
    let clock_text = clock(run.elapsed_ms);
    let clock_style = kit::digits(th.text(
        12,
        if run.how == How::Going {
            th.ink
        } else {
            th.ink_soft
        },
    ));
    let clock_w = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 12),
        clock_style,
        clock_text.as_str(),
        scaled(&th, 60),
    );
    let title_x = r.x + pad + icon + scaled(&th, 9);
    let title = th
        .text(13, if disabled { th.ink_soft } else { th.ink })
        .semibold();
    let _ = text_fit(
        surface,
        title_x,
        th.text_top(head_cy, 13),
        title,
        run.title,
        r.right() - pad - clock_w - scaled(&th, 10) - title_x,
    );
    // The track of the steps.
    let track = ShellRect {
        x: r.x + pad,
        y: r.y + pad + scaled(&th, 24),
        w: r.w - pad * 2,
        h: scaled(&th, 4).max(3),
    };
    draw_track(surface, track, look, run);
    // What it does now, or how it ended: the words change places when the
    // step does.
    let line_y = track.bottom() + scaled(&th, 7);
    let line_style = th.text(12, if disabled { th.ink_dim } else { th.ink_soft });
    let clip = ShellRect {
        x: r.x + pad,
        y: line_y,
        w: r.w - pad * 2,
        h: kit::line_h(line_style),
    };
    let _ = text_fit(surface, clip.x, clip.y, line_style, run.line, clip.w);
    // The answers.
    let (rects, n) = answer_rects(&th, r, run.how, look.trying);
    let list = answers(run.how, look.trying);
    for at in 0..n {
        let (words, level) = list[at];
        if disabled {
            button_off(surface, rects[at], words);
        } else {
            button(surface, rects[at], look, at as u8, words, level);
        }
    }
}

/// The run's mark: a ring that turns while it goes, two bars while it is
/// paused, a mark when it ended.
fn draw_how(surface: &mut Surface<'_>, cx: f32, cy: f32, size: f32, how: How, look: &PartLook) {
    let th = surface.th;
    match how {
        How::NotYet => spinner::draw_ring(surface, cx, cy, size, Spin::Waiting),
        How::Going => spinner::draw_ring(
            surface,
            cx,
            cy,
            size,
            Spin::Turning((look.clock_ms != 0).then_some(look.clock_ms)),
        ),
        How::Paused => {
            let (bw, bh) = (size * 0.16, size * 0.56);
            for dx in [-size * 0.17, size * 0.17] {
                paint::fill_rect(
                    surface,
                    ShellRect {
                        x: libm::roundf(cx + dx - bw / 2.0) as i32,
                        y: libm::roundf(cy - bh / 2.0) as i32,
                        w: libm::roundf(bw).max(2.0) as i32,
                        h: libm::roundf(bh) as i32,
                    },
                    th.ink_soft,
                );
            }
        }
        How::Ended | How::Failed => spinner::draw_ring(
            surface,
            cx,
            cy,
            size,
            Spin::Ended {
                mark: if how == How::Ended {
                    kit::Mark::Check
                } else {
                    kit::Mark::Cross
                },
                t: look.out(0, MOVE_MS),
                drawn: kit::mark_drawn(look),
            },
        ),
        How::Stopped => {
            let b = size + 2.0;
            kit::mark(
                surface,
                cx - b / 2.0,
                cy - b / 2.0,
                b,
                kit::Mark::Cross,
                kit::mark_drawn(look),
                th.ink_soft,
            );
        }
    }
}

/// The steps along a track: those passed, the one it is in, those to come.
fn draw_track(surface: &mut Surface<'_>, track: ShellRect, look: &PartLook, run: &Run<'_>) {
    let th = surface.th;
    let n = run.steps.len().max(1) as i32;
    let gap = scaled(&th, 3);
    let seg_w = (track.w - gap * (n - 1)) / n;
    let passed = kit::faded(look.ground, th.ink_faint, 0.75);
    let rest = kit::faded(look.ground, th.line, 0.16);
    // When it ends, the pieces turn to how it went one after another.
    let ending = matches!(run.how, How::Ended | How::Failed | How::Stopped);
    let entering = look.state == ShellPartStateV1::Running && !look.trying;
    for i in 0..n as usize {
        let seg = ShellRect {
            x: track.x + i as i32 * (seg_w + gap),
            w: seg_w,
            ..track
        };
        paint::fill_round_rect(surface, seg, seg.h / 2, rest, 255);
        if run.how == How::Ended && !look.at_rest_now() {
            // Under the color of how it went, the pieces as they stood.
            let under = if i < run.at { passed } else { th.brand };
            paint::fill_round_rect(surface, seg, seg.h / 2, under, 255);
        }
        let (color, fill) = match run.how {
            How::NotYet => continue,
            How::Ended => (
                th.ok,
                ease_out(stagger::stagger(
                    look.since_ms.min(u64::MAX / 2),
                    i,
                    STAGGER_MS,
                    SHOW_MS,
                )),
            ),
            How::Failed | How::Stopped if i == run.at => (
                if run.how == How::Failed {
                    th.attention
                } else {
                    th.ink_soft
                },
                1.0,
            ),
            _ if i < run.at => (passed, 1.0),
            How::Going | How::Paused if i == run.at => {
                // The piece it is in fills when it came into it.
                let since = if look.trying {
                    run.elapsed_ms.saturating_sub(run.at as u64 * STEP_MS)
                } else if entering && look.moves() {
                    look.since_ms
                } else {
                    BAR_MS
                };
                let t = if look.at_rest_now() || look.clock_ms == 0 {
                    1.0
                } else {
                    super::super::super::motion::ease_spring(super::super::motion::progress(
                        since, BAR_MS,
                    ))
                    .clamp(0.0, 1.0)
                };
                (th.brand, t)
            }
            _ => continue,
        };
        let fill = if look.at_rest_now() && ending {
            1.0
        } else {
            fill
        };
        let w = libm::roundf(seg.w as f32 * fill.clamp(0.0, 1.0)) as i32;
        if w > 0 {
            paint::fill_round_rect(surface, ShellRect { w, ..seg }, seg.h / 2, color, 255);
        }
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        let paused = look.value & PAUSED != 0;
        return match look.state {
            ShellPartStateV1::Running => !paused && look.clock_ms != 0 && !look.at_rest_now(),
            ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(ending_ms()),
            _ => false,
        };
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(ending_ms()),
        _ => false,
    }
}

/// How long the end of a run takes to show: the pieces one after another,
/// and the mark.
fn ending_ms() -> u64 {
    stagger::stagger_total(STEPS.len(), STAGGER_MS, SHOW_MS).max(kit::MARK_MS)
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // The run ends by itself once its steps are through.
    if tried.state == ShellPartStateV1::Running && tried.value & PAUSED == 0 {
        let ran = u64::from(tried.value & RAN) * 10;
        let total = if look.at_rest_now() {
            u64::MAX
        } else {
            ran + look.since_ms
        };
        if total >= RUN_MS {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms = if look.at_rest_now() {
                super::super::REST
            } else {
                total - RUN_MS
            };
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let run = sample(look);
    let (rects, n) = answer_rects(th, r, run.how, look.trying);
    for rect in &rects[..n] {
        out.push(*rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    let run = sample(&look);
    let ran = |ms: u64| ((ms / 10).min(u64::from(RAN))) as u16;
    let at = |state, value| ShellPartsTryV1 {
        state,
        from: Some(look.state),
        at_ms: now_ms,
        value,
        was: tried.value,
        changed_ms: now_ms,
        ..*tried
    };
    Some(match (run.how, control) {
        (How::NotYet, 0) => at(ShellPartStateV1::Running, 0),
        (How::Going, 0) => at(ShellPartStateV1::Running, ran(run.elapsed_ms) | PAUSED),
        (How::Going | How::Paused, 1) => {
            at(ShellPartStateV1::Failed, ran(run.elapsed_ms) | STOPPED)
        }
        (How::Paused, 0) => at(ShellPartStateV1::Running, ran(run.elapsed_ms)),
        (How::Ended | How::Stopped | How::Failed, 0) => at(ShellPartStateV1::Running, 0),
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "run-controls",
    group: ShellPartGroupV1::Runs,
    name: "実行の操作",
    role: "動いている作業を止める・続ける・やり直す。段の帯で今どこかを示し、時計は動いている間だけ進む",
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

// ---- shared by the runs group's parts --------------------------------------------
//
// To be moved into `kit.rs` by the foundation: each is used by several of
// the runs group's parts.

/// How far control `control` of `look` is lit (0.0 to 1.0) and whether it
/// is held: the pointer's touch in a sample to try, and in a state's cell
/// the state's own touch on the first control.
pub(in super::super) fn touch(look: &PartLook, control: u8) -> (f32, bool) {
    if look.trying || look.touch.is_some() {
        return match look.touch_of(control) {
            Touch::Rest => (0.0, false),
            Touch::Hover => (1.0, false),
            Touch::Pressed => (1.0, true),
        };
    }
    if control != 0 {
        return (0.0, false);
    }
    match look.state {
        ShellPartStateV1::Hover => (look.out(0, TOUCH_MS), false),
        ShellPartStateV1::Pressed => (1.0, true),
        _ => (0.0, false),
    }
}

/// The shell's button (`widgets::button`) as control `control` of a part.
pub(in super::super) fn button(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    control: u8,
    words: &str,
    level: ButtonLevel,
) {
    let (lit, pressed) = touch(look, control);
    widgets::button(surface, r, words, level, lit, pressed);
}

/// A button that cannot be pressed now: a faint outline and dim words.
pub(in super::super) fn button_off(surface: &mut Surface<'_>, r: ShellRect, words: &str) {
    let th = surface.th;
    paint::stroke_round_rect(
        surface,
        r,
        widgets::BUTTON_RADIUS,
        th.line,
        th.line_alpha.max(40) / 2,
    );
    let style = th.text(widgets::BUTTON_TEXT_PX, th.ink_dim);
    let w = paint::measure(words, style).min(r.w - 4);
    let _ = paint::text(
        surface,
        r.x + (r.w - w) / 2,
        th.text_top(r.y + r.h / 2, widgets::BUTTON_TEXT_PX),
        style,
        words,
        w + 1,
    );
}

/// The washed ground of a row the pointer is on, `lit` of the way.
pub(in super::super) fn row_wash(surface: &mut Surface<'_>, r: ShellRect, lit: f32, pressed: bool) {
    let th = surface.th;
    let wash = if pressed { 26.0 } else { 14.0 } * lit.clamp(0.0, 1.0);
    if wash > 0.0 {
        paint::fill_round_rect(surface, r, scaled(&th, 6), th.line, wash as u8);
    }
}

/// Draws `s` from `x` with its line box top at `y` in at most `room`: cut
/// with an ellipsis where it no longer fits. Returns how wide it was drawn.
pub(in super::super) fn text_fit(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    room: i32,
) -> i32 {
    if room <= 0 {
        return 0;
    }
    if paint::measure(s, style) <= room {
        return paint::text(surface, x, y, style, s, room + 1);
    }
    let dots = paint::measure("…", style);
    let mut end = 0;
    for (at, ch) in s.char_indices() {
        let next = at + ch.len_utf8();
        if paint::measure(&s[..next], style) + dots > room {
            break;
        }
        end = next;
    }
    let head = s[..end].trim_end();
    let w = paint::text(surface, x, y, style, head, room);
    let _ = paint::text(surface, x + w, y, style, "…", (room - w).max(0) + 1);
    w + dots
}

/// `ms` as a run's clock: "12:04", "1:02:41".
pub(in super::super) fn clock(ms: u64) -> ShellText {
    let s = ms / 1000;
    if s >= 3600 {
        format::text(format_args!(
            "{}:{:02}:{:02}",
            s / 3600,
            s / 60 % 60,
            s % 60
        ))
    } else {
        format::text(format_args!("{}:{:02}", s / 60, s % 60))
    }
}

/// `ms` as a short length: "0.8 秒", "11.3 秒", "2 分 14 秒".
pub(in super::super) fn length(ms: u64) -> ShellText {
    if ms < 60_000 {
        format::text(format_args!("{}.{} 秒", ms / 1000, ms % 1000 / 100))
    } else {
        format::text(format_args!("{} 分 {} 秒", ms / 60_000, ms / 1000 % 60))
    }
}

/// Who did a thing on Kagiroi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Who {
    /// The person at the screen.
    Me,
    /// Claude Code in the guest.
    Guest,
    /// Claude on the host.
    Host,
    /// Kagiroi itself.
    System,
    /// Codex in the guest.
    Codex,
}

impl Who {
    /// The name, in full and short.
    pub(in super::super) const fn name(self) -> &'static str {
        match self {
            Self::Me => "本人",
            Self::Guest => "ゲスト内の Claude",
            Self::Host => "ホスト側の Claude",
            Self::System => "Kagiroi",
            Self::Codex => "Codex",
        }
    }

    pub(in super::super) const fn short(self) -> &'static str {
        match self {
            Self::Me => "本人",
            Self::Guest => "ゲスト",
            Self::Host => "ホスト",
            Self::System => "Kagiroi",
            Self::Codex => "Codex",
        }
    }

    /// The color of its dot. The words stay in the inks: the warm colors
    /// are not readable as small words in every look.
    pub(in super::super) const fn color(self, th: &ShellThemeV1) -> Rgb {
        match self {
            Self::Me => th.ink_soft,
            Self::Guest => th.brand,
            Self::Host => th.brand_low,
            Self::System => th.ok,
            Self::Codex => th.ink_faint,
        }
    }
}

/// A small round dot of `color` at (`cx`, `cy`), `strength` of the way in.
pub(in super::super) fn dot(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    color: Rgb,
    strength: f32,
) {
    if strength > 0.0 {
        paint::fill_circle(
            surface,
            cx,
            cy,
            radius,
            color,
            (255.0 * strength.clamp(0.0, 1.0)) as u8,
        );
    }
}

/// Where row `at` of rows that come one after another stands `since_ms`
/// after they began to come: how far below its place (pixels) and how
/// strong. At rest it is in its place.
pub(in super::super) fn coming(
    th: &ShellThemeV1,
    look: &PartLook,
    since_ms: u64,
    at: usize,
) -> (i32, f32) {
    if look.at_rest_now() || look.clock_ms == 0 {
        return (0, 1.0);
    }
    let rise = RISE_PX * th.font_scale as f32 / 100.0;
    let t = ease_out(stagger::stagger(since_ms, at, STAGGER_MS, SHOW_MS));
    let (dy, strength) = stagger::rise(t, rise);
    (libm::roundf(dy) as i32, strength)
}

/// True while `count` rows that came `since_ms` ago still move.
pub(in super::super) fn still_coming(count: usize, since_ms: u64) -> bool {
    since_ms < stagger::stagger_total(count, STAGGER_MS, SHOW_MS)
}

/// Words that make way for others in `clip`, `t` (eased) of the way: the
/// old ones go up and fade, the new ones come up into their place.
pub(in super::super) fn swap_words(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    old: Option<&str>,
    new: &str,
    style: VectorTextStyle,
    t: f32,
    ground: Rgb,
) {
    let th = surface.th;
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.8;
    kit::text_swap(
        surface,
        clip,
        x,
        y,
        old.filter(|o| *o != new).map(|o| (o, style)),
        (new, style),
        t,
        travel,
        ground,
    );
}

// ---- the live-swap supervisor's record ------------------------------------------
//
// What the parts that show a swap take: one line of the record the
// live-swap supervisor writes (`kagiroi.live_swap.record.v1`, see
// `apps/live_swap/README.md`), field by field, so that a caller reading the
// JSON lines hands each line on as it is.

/// One line of the live-swap supervisor's record.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct SwapRecord<'a> {
    pub seq: u32,
    /// The supervisor's version that wrote the line.
    pub supervisor: &'a str,
    /// The service; `None` for the supervisor itself.
    pub service: Option<&'a str>,
    /// `installed`, `swap_requested`, `swapping`, `started`, `applied`,
    /// `rolled_back`, `refused`, `supervisor_*` and the others of the record.
    pub event: &'a str,
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
    pub reason: Option<&'a str>,
    pub generation: Option<u32>,
    pub step: Option<u32>,
    /// The guest's monotonic clock: how long since the guest started.
    pub monotonic_ms: u64,
    /// `timings_ms`, by name.
    pub timings: &'a [(&'a str, u64)],
    /// `state`: the partial result a rollback went on with.
    pub state: Option<&'a str>,
    /// `package.sha256` of an `installed` line.
    pub sha256: Option<&'a str>,
}

impl SwapRecord<'_> {
    /// The timing `name` of `timings_ms`, if the line has it.
    pub(in super::super) fn timing(&self, name: &str) -> Option<u64> {
        self.timings
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, ms)| *ms)
    }

    /// What the line says happened, as a verb.
    pub(in super::super) fn verb(&self) -> &'static str {
        match self.event {
            "installed" => "届いた",
            "swap_requested" => "頼まれた",
            "swapping" | "supervisor_swapping" => "替えている",
            "started" => "起動した",
            "applied" | "supervisor_applied" => "入れた",
            "rolled_back" | "supervisor_rolled_back" => "戻した",
            "refused" => "断った",
            "outcome_unknown" | "stopped" => "止まった",
            "stop_unconfirmed" => "回収待ち",
            "reaped_late" => "あとで回収",
            "host_started" => "中心が起動",
            "host_exited" => "中心が終了",
            "finished" => "終わった",
            _ => "記録した",
        }
    }

    /// True for a line that says something went back or stopped.
    pub(in super::super) fn went_wrong(&self) -> bool {
        matches!(
            self.event,
            "rolled_back" | "supervisor_rolled_back" | "refused" | "outcome_unknown" | "stopped"
        )
    }

    /// What it was done to: the service, or the supervisor itself.
    pub(in super::super) fn subject(&self) -> &str {
        self.service.unwrap_or("監督")
    }
}

/// `ms` of the guest's monotonic clock as a log writes it: "2:47.8".
pub(in super::super) fn uptime(ms: u64) -> ShellText {
    format::text(format_args!(
        "{}:{:02}.{}",
        ms / 60_000,
        ms / 1000 % 60,
        ms % 1000 / 100
    ))
}

/// The record taken on a guest on 2026-12-08 (session `408826fc`): the
/// panel put in from 1.0.0 to 2.0.0, a broken 3.0.0 taken back after its
/// trial, the supervisor itself put in from 0.1.0 to 0.2.0 and a broken
/// 0.3.0 taken back. The values are the record's, as diagnostics.
pub(in super::super) const LIVE_SWAP: [SwapRecord<'static>; 21] = [
    SwapRecord {
        seq: 2,
        supervisor: "0.1.0",
        service: Some("live-swap-counter"),
        event: "started",
        from: None,
        to: Some("1.0.0"),
        reason: Some("first_start"),
        generation: Some(1),
        step: Some(0),
        monotonic_ms: 33870,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 3,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "installed",
        from: None,
        to: Some("1.0.0"),
        reason: None,
        generation: None,
        step: None,
        monotonic_ms: 50553,
        timings: &[],
        state: None,
        sha256: Some("e2583f6f29d0b46350675d5e84781f7bbde3c7a38d3ef13f67e3651c804abae4"),
    },
    SwapRecord {
        seq: 4,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "installed",
        from: None,
        to: Some("2.0.0"),
        reason: None,
        generation: None,
        step: None,
        monotonic_ms: 69740,
        timings: &[],
        state: None,
        sha256: Some("d547d5aa85abcb8c22eccad909c68370a7929a265dbd7c6172f39ed920a2b915"),
    },
    SwapRecord {
        seq: 5,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "installed",
        from: None,
        to: Some("3.0.0"),
        reason: None,
        generation: None,
        step: None,
        monotonic_ms: 87300,
        timings: &[],
        state: None,
        sha256: Some("140963e55f5e8fb5cc49600f91d5957607360687be339a5f17691137d12907cc"),
    },
    SwapRecord {
        seq: 6,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "host_started",
        from: None,
        to: Some("1.0.0"),
        reason: None,
        generation: Some(0),
        step: Some(0),
        monotonic_ms: 147801,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 7,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "started",
        from: None,
        to: Some("1.0.0"),
        reason: Some("first_start"),
        generation: Some(1),
        step: Some(0),
        monotonic_ms: 147839,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 8,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "swap_requested",
        from: None,
        to: Some("2.0.0"),
        reason: None,
        generation: Some(1),
        step: Some(35),
        monotonic_ms: 166981,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 9,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "swapping",
        from: Some("1.0.0"),
        to: Some("2.0.0"),
        reason: None,
        generation: Some(1),
        step: Some(36),
        monotonic_ms: 167135,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 10,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "started",
        from: None,
        to: Some("2.0.0"),
        reason: Some("live_swap"),
        generation: Some(2),
        step: Some(36),
        monotonic_ms: 167226,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 11,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "applied",
        from: Some("1.0.0"),
        to: Some("2.0.0"),
        reason: None,
        generation: Some(2),
        step: Some(38),
        monotonic_ms: 167840,
        timings: &[
            ("request_to_boundary", 153),
            ("boundary_to_old_reaped", 19),
            ("boundary_to_new_started", 92),
            ("boundary_to_first_checkpoint", 194),
            ("boundary_to_healthy", 705),
        ],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 12,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "swap_requested",
        from: None,
        to: Some("3.0.0"),
        reason: Some("after_6.0s"),
        generation: Some(2),
        step: Some(81),
        monotonic_ms: 191159,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 13,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "swapping",
        from: Some("2.0.0"),
        to: Some("3.0.0"),
        reason: None,
        generation: Some(2),
        step: Some(93),
        monotonic_ms: 197190,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 14,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "started",
        from: None,
        to: Some("3.0.0"),
        reason: Some("live_swap"),
        generation: Some(3),
        step: Some(93),
        monotonic_ms: 197251,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 15,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "rolled_back",
        from: Some("3.0.0"),
        to: Some("2.0.0"),
        reason: Some("no_health_within_20.0s"),
        generation: Some(3),
        step: Some(93),
        monotonic_ms: 217462,
        timings: &[("boundary_to_rollback", 20272)],
        state: Some("pre_swap_checkpoint"),
        sha256: None,
    },
    SwapRecord {
        seq: 16,
        supervisor: "0.1.0",
        service: Some("live-swap-panel"),
        event: "started",
        from: None,
        to: Some("2.0.0"),
        reason: Some("after_no_health_within_20.0s"),
        generation: Some(4),
        step: Some(93),
        monotonic_ms: 217653,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 17,
        supervisor: "0.1.0",
        service: Some("kagiroi-live-swap"),
        event: "installed",
        from: None,
        to: Some("0.2.0"),
        reason: None,
        generation: None,
        step: None,
        monotonic_ms: 311370,
        timings: &[],
        state: None,
        sha256: Some("74746dd79eeb85c54745cfd2e17e33207e73083906bb27906a318d4a080ad09a"),
    },
    SwapRecord {
        seq: 18,
        supervisor: "0.1.0",
        service: Some("kagiroi-live-swap"),
        event: "installed",
        from: None,
        to: Some("0.3.0"),
        reason: None,
        generation: None,
        step: None,
        monotonic_ms: 345084,
        timings: &[],
        state: None,
        sha256: Some("c88e59ad383664d70ff1cb97d621f0292f262ec6f3e1866fd0d7997b37c65bf8"),
    },
    SwapRecord {
        seq: 19,
        supervisor: "0.1.0",
        service: None,
        event: "supervisor_swapping",
        from: Some("0.1.0"),
        to: Some("0.2.0"),
        reason: None,
        generation: None,
        step: None,
        monotonic_ms: 450980,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 20,
        supervisor: "0.2.0",
        service: None,
        event: "supervisor_applied",
        from: Some("0.1.0"),
        to: Some("0.2.0"),
        reason: None,
        generation: None,
        step: None,
        monotonic_ms: 451453,
        timings: &[("exec_to_healthy", 471)],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 21,
        supervisor: "0.2.0",
        service: None,
        event: "supervisor_swapping",
        from: Some("0.2.0"),
        to: Some("0.3.0"),
        reason: None,
        generation: None,
        step: None,
        monotonic_ms: 470166,
        timings: &[],
        state: None,
        sha256: None,
    },
    SwapRecord {
        seq: 22,
        supervisor: "0.2.0",
        service: None,
        event: "supervisor_rolled_back",
        from: Some("0.3.0"),
        to: Some("0.2.0"),
        reason: Some("successor_failed:RuntimeError"),
        generation: None,
        step: None,
        monotonic_ms: 470470,
        timings: &[],
        state: None,
        sha256: None,
    },
];

/// The record's line `seq`.
pub(in super::super) fn swap_line(seq: u32) -> &'static SwapRecord<'static> {
    LIVE_SWAP
        .iter()
        .find(|line| line.seq == seq)
        .unwrap_or(&LIVE_SWAP[0])
}

// ---- the range that goes ahead by itself --------------------------------------------
//
// A swap inside a set range goes ahead without asking
// (`kagiroi_pkg_format::policy`). Whether a change lies inside it is
// decided by the package service and the swap supervisor from the manifest
// and the gates' records, with the reason when it does not; the parts draw
// that verdict and never decide it themselves.

/// How a change was decided, as the verdict handed on says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Decided {
    /// Inside the range: it went in without asking.
    Auto,
    /// Inside the range, but taken back by the supervisor after its trial.
    RolledBack,
    /// Waits for the person.
    Waiting,
    /// Outside the range: the person has to answer, for the reason given.
    Outside,
    /// Refused, by the person or by the package service.
    Refused,
}

impl Decided {
    pub(in super::super) const fn words(self) -> &'static str {
        match self {
            Self::Auto => "自動で入れた",
            Self::RolledBack => "自動で戻した",
            Self::Waiting => "確認待ち",
            Self::Outside => "範囲の外",
            Self::Refused => "断った",
        }
    }

    /// Its tag.
    pub(in super::super) fn tag(
        self,
        th: &ShellThemeV1,
    ) -> super::super::base::badge::Tag<'static> {
        let (color, mark) = match self {
            Self::Auto => (th.ok, Some(kit::Mark::Check)),
            Self::RolledBack => (th.ink_soft, None),
            Self::Waiting | Self::Outside => (th.attention, None),
            Self::Refused => (th.ink_soft, Some(kit::Mark::Cross)),
        };
        super::super::base::badge::Tag {
            words: self.words(),
            color,
            mark,
        }
    }
}

/// The six conditions a change meets to go ahead by itself: short, for a
/// gate, and in full, for the settings.
pub(in super::super) const RANGE: [(&str, &str); 6] = [
    (
        "カーネル外",
        "カーネルの外の変更（live-swap か next-launch）",
    ),
    ("権限", "求める権限が今の版と同じか、狭い"),
    ("署名", "署名とハッシュの照合が通っている"),
    ("検査・比較", "ホスト側の検査と、複製した VM での比較に合格"),
    ("戻せる", "試用で正常を知らせなければ、前の版に戻る"),
    ("記録", "何を、なぜ、どの証拠で入れたかが残る"),
];

/// What needs the person whatever the range says.
pub(in super::super) const ALWAYS_ASKED: &str =
    "カーネルと ABI、権限を広げる変更、新しい出どころ、削除、統合と push はいつも確認";
