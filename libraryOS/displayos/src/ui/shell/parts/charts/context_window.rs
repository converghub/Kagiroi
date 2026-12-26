//! context-window（文脈の量）: how much of Claude Code's context window is
//! in use, as one band on a scale of tokens: its instructions, its tools,
//! its notes, the conversation, the room left, and the share kept free for
//! the summary of old turns (where the summing up begins). A new answer
//! grows the conversation on a spring and rolls the count; while Claude
//! Code is answering a ring turns where the conversation ends.
//!
//! The values are given by Claude Code; the part draws them. The sample
//! is an example of a 200,000-token window.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{TICKER_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::button::{self, Words};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Key, Reading, Scale};

/// What fills a window, in tokens.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Window {
    pub size: u32,
    /// Instructions, tools, notes: what is there before any turn.
    pub fixed: [u32; 3],
    pub conversation: Reading,
    pub talk: u32,
    /// Kept free at the end for the summary.
    pub kept: u32,
    /// An answer is being written: its tokens have not come yet.
    pub answering: bool,
}

const NAMES: [&str; 4] = ["指示", "道具", "覚え書き", "会話"];
const FILLS: [Fill; 4] = [Fill::Solid, Fill::Stripes, Fill::Dots, Fill::Solid];

fn color(th: &ShellThemeV1, k: usize) -> Rgb {
    if k == 3 { th.brand_low } else { th.ink_soft }
}

/// The window in `r`; the conversation grown from `was_talk` tokens `since`
/// ago; part `chosen` lit; `line` under it.
pub(in super::super) fn draw_window(
    surface: &mut Surface<'_>,
    r: ShellRect,
    w: &Window,
    was_talk: Option<u32>,
    since: Option<u64>,
    chosen: Option<(usize, f32)>,
    line: (&str, bool),
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + scaled(&th, 7);
    let fixed: u32 = w.fixed.iter().sum();
    let used = fixed + w.talk;
    // The count at the right.
    let size_text = format::text(format_args!(
        " / {}",
        plot::count(u64::from(w.size)).as_str()
    ));
    let size_w = plot::words_right(
        surface,
        r,
        r.right(),
        cy,
        plot::digits(&th, 11, th.ink_faint),
        size_text.as_str(),
    );
    let digits = plot::digits(&th, 12, th.ink);
    let new = plot::count(u64::from(used));
    let old = was_talk.map_or(ShellText::EMPTY, |t| plot::count(u64::from(fixed + t)));
    let cols = new.as_str().len().max(old.as_str().len());
    if w.conversation.value().is_some() {
        kit::ticker(
            surface,
            r.right() - size_w,
            plot::top(&th, cy, 12),
            digits,
            old.as_str(),
            new.as_str(),
            cols,
            since,
            TICKER_MS,
        );
    }
    let _ = plot::words(
        surface,
        ShellRect { w: r.w / 2, ..r },
        r.x,
        cy,
        th.text(12, th.ink_soft),
        "文脈の窓（トークン）",
    );
    let band = ShellRect {
        x: r.x,
        y: r.y + scaled(&th, 18),
        w: r.w,
        h: scaled(&th, 12),
    };
    let scale = Scale::new(0.0, w.size as f32 / 1000.0, 50.0);
    let x_of = |tokens: f32| scale.at(tokens / 1000.0, band.x as f32, band.right() as f32);
    paint::fill_round_rect(
        surface,
        band,
        scaled(&th, 3),
        th.line,
        plot::grid_alpha(&th),
    );
    // What is kept for the summary, at the end.
    let kept_x = libm::roundf(x_of((w.size - w.kept) as f32)) as i32;
    plot::fill(
        surface,
        ShellRect {
            x: kept_x,
            w: band.right() - kept_x,
            ..band
        },
        Fill::Stripes,
        th.ink_faint,
        0.8,
    );
    let mut at = 0.0f32;
    for k in 0..4 {
        let tokens = if k < 3 {
            w.fixed[k] as f32
        } else {
            match w.conversation {
                Reading::Value(_) => plot::lerp(
                    was_talk.unwrap_or(w.talk) as f32,
                    w.talk as f32,
                    plot::bar_t(since),
                ),
                _ => break,
            }
        };
        let x0 = libm::roundf(x_of(at)) as i32;
        let x1 = libm::roundf(x_of(at + tokens)).min(band.right() as f32) as i32;
        at += tokens;
        let piece = ShellRect {
            x: x0,
            w: (x1 - x0 - 1).max(1),
            ..band
        };
        let dim = chosen.map_or(1.0, |(c, l)| if c == k { 1.0 } else { 1.0 - 0.5 * l });
        plot::fill(surface, piece, FILLS[k], color(&th, k), dim);
        if let Some((_, l)) = chosen.filter(|(c, _)| *c == k) {
            paint::stroke_round_rect(
                surface,
                kit::grown(piece, 2),
                scaled(&th, 3),
                look.live,
                (230.0 * l) as u8,
            );
        }
    }
    let pending = if w.answering {
        Reading::Pending
    } else {
        w.conversation
    };
    if pending.value().is_none() {
        let size = scaled(&th, 10) as f32;
        plot::missing(
            surface,
            pending,
            x_of(at) + size / 2.0 + 3.0,
            (band.y + band.h / 2) as f32,
            size,
            look,
            kit::mark_drawn(look),
        );
    }
    // Where the summing up begins.
    plot::vrule(
        surface,
        kept_x,
        band.y - scaled(&th, 3),
        band.bottom() + scaled(&th, 3),
        th.ink,
        220,
    );
    for k in 0..scale.ticks() {
        let x =
            libm::roundf(scale.at(scale.tick(k), band.x as f32, (band.right() - 1) as f32)) as i32;
        plot::vrule(
            surface,
            x,
            band.bottom() + 1,
            band.bottom() + scaled(&th, 4),
            th.line,
            plot::grid_alpha(&th).saturating_mul(2),
        );
    }
    plot::x_axis(
        surface,
        r,
        ShellRect {
            y: band.bottom(),
            h: 0,
            ..band
        },
        &scale,
        band.bottom() + scaled(&th, 11),
        "千",
        false,
    );
    // The legend: the four, and what is kept.
    let mut ly = band.bottom() + scaled(&th, 26);
    let mut x = r.x;
    for k in 0..5 {
        let (key, name, c) = if k < 4 {
            (Key::Area(FILLS[k]), NAMES[k], color(&th, k))
        } else {
            (Key::Area(Fill::Stripes), "まとめ用に空ける分", th.ink_faint)
        };
        let label = if k < 3 {
            format::text(format_args!(
                "{} {}",
                name,
                plot::count(u64::from(w.fixed[k])).as_str()
            ))
        } else if k == 3 {
            match w.conversation {
                Reading::Value(_) => format::text(format_args!(
                    "{} {}",
                    name,
                    plot::count(u64::from(w.talk)).as_str()
                )),
                other => format::text(format_args!("{} {}", name, plot::missing_words(other))),
            }
        } else {
            format::text(format_args!(
                "{} {}",
                name,
                plot::count(u64::from(w.kept)).as_str()
            ))
        };
        let ew = plot::entry_w(&th, key, label.as_str());
        if x + ew > r.right() && x > r.x {
            x = r.x;
            ly += scaled(&th, 15);
        }
        let dim = chosen.map_or(1.0, |(c, l)| if c == k { 1.0 } else { 1.0 - 0.5 * l });
        let _ = plot::entry(surface, r, x, ly, key, c, label.as_str(), ground, dim);
        x += ew + scaled(&th, 10);
    }
    let (words, warn) = line;
    let _ = plot::words(
        surface,
        r,
        r.x,
        r.bottom() - scaled(&th, 6),
        plot::note(&th, if warn { th.attention } else { th.ink_faint }),
        words,
    );
    let _ = used;
}

// ---- the sample -------------------------------------------------------------------

const WINDOW: Window = Window {
    size: 200_000,
    fixed: [3_100, 14_800, 6_200],
    conversation: Reading::Value(98_400.0),
    talk: 98_400,
    kept: 40_000,
    answering: false,
};

/// The conversation after each answer the sample adds (an example).
const TALK: [u32; 5] = [98_400, 102_600, 109_400, 121_900, 139_900];

const ADD: Words<'static> = Words {
    ready: "応答を 1 つ足す",
    working: "応答を 1 つ足す",
    done: "応答を 1 つ足す",
    failed: "応答を 1 つ足す",
};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 340), scaled(th, 104))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 340), scaled(th, 104) + scaled(th, 30))
}

fn button_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let h = scaled(th, 24);
    ShellRect {
        x: r.x,
        y: r.bottom() - h,
        w: button::width(th, &ADD),
        h,
    }
}

/// What is left before the summing up, in words.
fn left_words(w: &Window) -> (ShellText, bool) {
    let used = w.fixed.iter().sum::<u32>() + w.talk;
    let begins = w.size - w.kept;
    if used >= begins {
        (
            format::plain("まとめる所を越えました。古い会話をまとめます"),
            true,
        )
    } else {
        (
            format::text(format_args!(
                "あと {} トークンで古い会話をまとめます",
                plot::count(u64::from(begins - used)).as_str()
            )),
            false,
        )
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let body = ShellRect {
            h: size(&th).1,
            ..r
        };
        let mut w = WINDOW;
        let mut was = None;
        let mut since = None;
        let mut chosen = None;
        let (mut line, mut warn) = left_words(&w);
        if look.trying {
            let k = usize::from(look.value) % TALK.len();
            w.talk = TALK[k];
            w.conversation = Reading::Value(w.talk as f32);
            if let Some(t) = plot::value_since(look) {
                was = Some(TALK[usize::from(look.was) % TALK.len()]);
                since = Some(t);
            }
            (line, warn) = left_words(&w);
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((3, look.out(0, TOUCH_MS)));
                    line = format::text(format_args!(
                        "会話　{} トークン（窓の 49%）",
                        plot::count(u64::from(w.talk)).as_str()
                    ));
                    warn = false;
                }
                ShellPartStateV1::Running => {
                    w.talk = 94_200;
                    w.conversation = Reading::Value(94_200.0);
                    w.answering = true;
                    line = format::plain("応答を待っています");
                    warn = false;
                }
                ShellPartStateV1::Done => {
                    was = Some(94_200);
                    since = plot::since(look);
                    line = format::plain("応答が届き、会話が 4,200 トークン増えた");
                    warn = false;
                }
                ShellPartStateV1::Failed => {
                    w.conversation = Reading::Failed;
                    w.talk = 0;
                    line = format::plain("Claude から量が届きませんでした");
                    warn = true;
                }
                ShellPartStateV1::Disabled => {
                    let _ = plot::words(
                        surface,
                        body,
                        body.x,
                        body.y + scaled(&th, 7),
                        th.text(12, th.ink_soft),
                        "文脈の窓（トークン）",
                    );
                    plot::nothing(
                        surface,
                        ShellRect {
                            x: body.x,
                            y: body.y + scaled(&th, 18),
                            w: body.w,
                            h: body.h - scaled(&th, 20),
                        },
                        "値がありません",
                        "Claude が動いていません",
                    );
                    return;
                }
                _ => {}
            }
        }
        draw_window(
            surface,
            body,
            &w,
            was,
            since,
            chosen,
            (line.as_str(), warn),
            look,
        );
        plot::example_tag(
            surface,
            ShellRect {
                x: body.right() - plot::example_w(&th),
                y: body.bottom() - scaled(&th, 14),
                w: plot::example_w(&th),
                h: scaled(&th, 15),
            },
            look.ground,
        );
        if look.trying {
            let mut one = *look;
            one.state = ShellPartStateV1::Idle;
            button::draw_button(
                surface,
                button_rect(&th, r),
                &one,
                ButtonLevel::Quiet,
                &ADD,
                0.0,
                0,
            );
        }
    });
}

/// How long an answer takes to settle.
const SETTLE_MS: u64 = super::super::super::motion::BAR_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SETTLE_MS.max(TICKER_MS + 6 * 45));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(SETTLE_MS.max(TICKER_MS + 6 * 45)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(button_rect(th, r));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    Some(tried.valued((tried.value + 1) % TALK.len() as u16, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "context-window",
    group: ShellPartGroupV1::Charts,
    name: "文脈の量",
    role: "Claude の文脈の窓をどれだけ使っているかを、中身（指示、道具、覚え書き、会話）ごとの帯で示し、古い会話をまとめる所までの残りを書く",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: SETTLE_MS + kit::MARK_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};
