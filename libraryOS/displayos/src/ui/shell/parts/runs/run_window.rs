//! run-window（実行の枠）: the window of time a night's runs have, from
//! when it opens to when it closes, with each run as a block where its
//! record puts it and a line where now is. What is done is solid; what is
//! planned is an outline; the run at work is solid up to now and turns its
//! ring. A run that would not end before the window closes spills past the
//! line of the end in the color of attention. Picking a block says what it
//! is and when it ran.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, MOVE_MS, STAGGER_MS, ease_spring};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{swap_words, text_fit, touch};

/// One run in the window: its name, and from when to when, in minutes from
/// the window's opening.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Block<'a> {
    pub name: &'a str,
    pub from: u32,
    pub to: u32,
    /// What it was, with its times, in one line.
    pub line: &'a str,
}

/// The window: 22:30 to 06:00.
const OPEN_MIN: u32 = 22 * 60 + 30;
const LENGTH_MIN: u32 = 450;
/// The axis runs half an hour past the window's end, for what spills.
const AXIS_MIN: u32 = 480;

const BLOCKS: [Block<'static>; 4] = [
    Block {
        name: "測る",
        from: 1,
        to: 40,
        line: "測る　22:31〜23:10 · accept4、待機中の CPU、ログインまでの時間",
    },
    Block {
        name: "作る",
        from: 40,
        to: 190,
        line: "作る　23:10〜1:40 · ホスト側の Claude が候補を 3 つ作った",
    },
    Block {
        name: "比べる",
        from: 190,
        to: 350,
        line: "比べる　1:40〜4:20 · 複製した VM で基準と候補を 10 回ずつ",
    },
    Block {
        name: "まとめ",
        from: 350,
        to: 365,
        line: "まとめ　4:20〜4:35 · 結果を「改善の記録」に置いた",
    },
];

/// Where now is in the state cells, in minutes from the opening.
const NOW_RUNNING: u32 = 225;
/// How far the third run went in the failed night.
const OVERRUN_TO: u32 = 470;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 420), scaled(th, 132))
}

/// The time `minutes` after the opening, as a clock shows it.
fn at_clock(minutes: u32) -> super::super::super::format::ShellText {
    let m = (OPEN_MIN + minutes) % (24 * 60);
    super::super::super::format::text(format_args!("{}:{:02}", m / 60, m % 60))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Planned,
    Done,
    Working,
    Over,
}

/// How the blocks show in `state`, and where now is.
fn night(state: ShellPartStateV1) -> ([Shown; 4], Option<u32>) {
    use Shown::*;
    match state {
        ShellPartStateV1::Running => ([Done, Done, Working, Planned], Some(NOW_RUNNING)),
        ShellPartStateV1::Done => ([Done, Done, Done, Done], Some(BLOCKS[3].to)),
        ShellPartStateV1::Failed => ([Done, Done, Over, Planned], Some(LENGTH_MIN)),
        _ => ([Planned; 4], None),
    }
}

struct Axis {
    left: i32,
    width: i32,
    y: i32,
    h: i32,
}

fn axis(th: &ShellThemeV1, r: ShellRect) -> Axis {
    let pad = scaled(th, 12);
    Axis {
        left: r.x + pad,
        width: r.w - pad * 2,
        y: r.y + pad + scaled(th, 30),
        h: scaled(th, 26),
    }
}

impl Axis {
    fn x(&self, minutes: u32) -> i32 {
        self.left + (self.width as i64 * i64::from(minutes) / i64::from(AXIS_MIN)) as i32
    }

    fn block(&self, b: &Block<'_>) -> ShellRect {
        let x0 = self.x(b.from);
        ShellRect {
            x: x0,
            y: self.y,
            w: (self.x(b.to) - x0 - 2).max(4),
            h: self.h,
        }
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let state = if look.trying {
        ShellPartStateV1::Done
    } else {
        look.state
    };
    let (shown, now) = night(state);
    let a = axis(&th, r);
    // The head.
    let head_cy = r.y + pad + scaled(&th, 7);
    let title_w = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, th.ink).semibold(),
        "夜間の実行の枠",
        r.w / 2,
    );
    let left_words = match state {
        ShellPartStateV1::Running => "残り 3 時間 45 分",
        ShellPartStateV1::Done => "1 時間 25 分を残して終わった",
        ShellPartStateV1::Failed => "枠の中に終わらなかった",
        _ => "始まるまで 40 分",
    };
    let _ = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(
            11,
            if state == ShellPartStateV1::Failed {
                th.attention
            } else {
                th.ink_faint
            },
        ),
        left_words,
        r.w - pad * 3 - title_w,
    );
    // The hours under the blocks.
    let hours_y = a.y + a.h + scaled(&th, 5);
    let mut m = 30;
    while m <= LENGTH_MIN {
        let x = a.x(m);
        paint::blend_rect(
            surface,
            ShellRect {
                x,
                y: a.y - scaled(&th, 3),
                w: 1,
                h: a.h + scaled(&th, 6),
            },
            th.line,
            th.line_alpha.max(30) / 3,
        );
        let hour = (OPEN_MIN + m) / 60 % 24;
        let label = super::super::super::format::text(format_args!("{hour}"));
        let style = kit::digits(th.text(11, th.ink_faint));
        let w = paint::measure(label.as_str(), style);
        let _ = paint::text(surface, x - w / 2, hours_y, style, label.as_str(), w + 1);
        m += 60;
    }
    // The end of the window.
    let end_x = a.x(LENGTH_MIN) - 1;
    paint::fill_rect(
        surface,
        ShellRect {
            x: end_x,
            y: a.y - scaled(&th, 4),
            w: 1,
            h: a.h + scaled(&th, 8),
        },
        th.ink_faint,
    );
    // The blocks, growing from their left ends as they show up.
    let chosen = look.trying.then_some(usize::from(look.value));
    let grows = look.moves() && !look.trying;
    for (at, (b, how)) in BLOCKS.iter().zip(shown).enumerate() {
        let mut rect = a.block(b);
        if how == Shown::Over {
            rect.w = a.x(OVERRUN_TO) - rect.x;
        }
        if how == Shown::Working {
            rect.w = a.x(now.unwrap_or(b.to)) - rect.x;
        }
        let t = if grows {
            ease_spring(super::super::motion::progress(
                look.since_ms.saturating_sub(STAGGER_MS * at as u64),
                BAR_MS,
            ))
            .max(0.0)
        } else {
            1.0
        };
        let radius = scaled(&th, 4);
        let planned = a.block(b);
        match how {
            Shown::Planned => {
                paint::stroke_round_rect(surface, planned, radius, th.line, th.line_alpha.max(50));
            }
            Shown::Done | Shown::Working | Shown::Over => {
                if how == Shown::Working {
                    // What is still to come of it: an outline.
                    paint::stroke_round_rect(
                        surface,
                        planned,
                        radius,
                        th.line,
                        th.line_alpha.max(50),
                    );
                }
                let w = libm::roundf(rect.w as f32 * t) as i32;
                let color = match how {
                    Shown::Over => th.attention,
                    Shown::Working => look.live,
                    _ => th.ink_faint,
                };
                if w > 0 {
                    paint::fill_round_rect(
                        surface,
                        ShellRect { w, ..rect },
                        radius,
                        color,
                        if how == Shown::Done { 70 } else { 110 },
                    );
                }
            }
        }
        if chosen == Some(at) {
            paint::stroke_round_rect(surface, kit::grown(planned, 2), radius + 2, look.live, 220);
        } else {
            let (lit, _) = touch(look, at as u8);
            if lit > 0.0 {
                paint::stroke_round_rect(
                    surface,
                    kit::grown(planned, 2),
                    radius + 2,
                    th.ink_faint,
                    (140.0 * lit) as u8,
                );
            }
        }
        // The name inside, when it fits; a ring before it while it works.
        let style = th.text(
            11,
            if how == Shown::Planned {
                th.ink_soft
            } else {
                th.ink
            },
        );
        let mut x = planned.x + scaled(&th, 6);
        let cy = planned.y + planned.h / 2;
        if how == Shown::Working {
            let size = scaled(&th, 11) as f32;
            spinner::draw_ring(
                surface,
                x as f32 + size / 2.0,
                cy as f32,
                size,
                Spin::Turning((look.clock_ms != 0 && !look.at_rest_now()).then_some(look.clock_ms)),
            );
            x += scaled(&th, 15);
        }
        let room = planned.right() - scaled(&th, 4) - x;
        if paint::measure(b.name, style) <= room {
            let _ = paint::text(surface, x, th.text_top(cy, 11), style, b.name, room + 1);
        }
    }
    // Now.
    if let Some(now) = now.filter(|_| state == ShellPartStateV1::Running) {
        let x = a.x(now);
        let t = if grows { look.out(0, MOVE_MS) } else { 1.0 };
        let x = a.left + libm::roundf((x - a.left) as f32 * t) as i32;
        paint::fill_rect(
            surface,
            ShellRect {
                x,
                y: a.y - scaled(&th, 6),
                w: 2,
                h: a.h + scaled(&th, 12),
            },
            th.ink,
        );
        let label = at_clock(now);
        let style = kit::digits(th.text(11, th.ink));
        let w = paint::measure(label.as_str(), style);
        let _ = paint::text(
            surface,
            x - w / 2,
            a.y - scaled(&th, 21),
            style,
            label.as_str(),
            w + 1,
        );
    }
    // What the chosen block, or the night, is.
    let line_cy = r.bottom() - pad - scaled(&th, 8);
    let style = th.text(12, th.ink_soft);
    let clip = ShellRect {
        x: r.x + pad,
        y: line_cy - scaled(&th, 10),
        w: r.w - pad * 2,
        h: scaled(&th, 20),
    };
    match chosen {
        Some(at) => {
            let now_text = BLOCKS[at.min(BLOCKS.len() - 1)].line;
            let was_text = BLOCKS[usize::from(look.was).min(BLOCKS.len() - 1)].line;
            let t = look.value_out(MOVE_MS);
            swap_words(
                surface,
                clip,
                clip.x,
                th.text_top(line_cy, 12),
                (look.value != look.was).then_some(was_text),
                now_text,
                style,
                t,
                look.ground,
            );
        }
        None => {
            let words = match state {
                ShellPartStateV1::Running => {
                    "比べる　1:40〜 · 複製した VM で基準と候補を 10 回ずつ"
                }
                ShellPartStateV1::Done => "4 つとも枠の中で終わった · 結果は「改善の記録」に",
                ShellPartStateV1::Failed => "比べる　1:40〜6:20 · 枠を 20 分過ぎたので止めた",
                _ => "今夜の予定 4 つ · 22:30 に「測る」から始まる",
            };
            let _ = text_fit(
                surface,
                clip.x,
                th.text_top(line_cy, 12),
                if state == ShellPartStateV1::Failed {
                    th.text(12, th.attention)
                } else {
                    style
                },
                words,
                clip.w,
            );
        }
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(BAR_MS + STAGGER_MS * BLOCKS.len() as u64)
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let a = axis(th, r);
    let mut out = Controls::NONE;
    for b in &BLOCKS {
        out.push(a.block(b));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let at = u16::from(control);
    if usize::from(at) >= BLOCKS.len() {
        return None;
    }
    // As it starts, the third block is the one chosen.
    let shown = if tried.changed_ms == 0 {
        2
    } else {
        tried.value
    };
    Some(
        ShellPartsTryV1 {
            value: shown,
            ..*tried
        }
        .valued(at, now_ms),
    )
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.changed_ms == 0 {
        // The chosen block starts as the third, the one that ran longest.
        look.value = 2;
        look.was = 2;
    }
    look
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "run-window",
    group: ShellPartGroupV1::Runs,
    name: "実行の枠",
    role: "夜間の実行の時間の枠に、作業ごとの時間を置き、今どこかを線で示す。枠を過ぎた作業は注意の色ではみ出す",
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
    play_ms: BAR_MS + 600,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
