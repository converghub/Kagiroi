//! token-flow（トークンの流れ）: where the tokens of one request went: what
//! was sent (read from the cache, written to the cache, sent new) flowing
//! as bands into the model, and what came back out of it, each band as
//! thick as its amount, with a key of how thick 100,000 tokens is. The
//! parts sent differ by their fills and are named with their amounts.
//! While the answer is being written a ring turns where it will come out;
//! when it comes its band flows out to its end and its count rolls.
//!
//! The values are given by Claude Code; the part draws them. The sample
//! is an example of one request in a long session, most of it read back
//! from the cache.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{STROKE_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Reading};

/// What one request sent and got back, in tokens.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Flow {
    pub sent: [u32; 3],
    pub out: Reading,
}

const NAMES: [&str; 3] = ["キャッシュから読んだ", "キャッシュに書いた", "新しく送った"];
const FILLS: [Fill; 3] = [Fill::Stripes, Fill::Dots, Fill::Solid];

fn color(th: &ShellThemeV1, k: usize) -> Rgb {
    if k == 3 {
        th.ok
    } else {
        [th.ink_soft, th.ink_soft, th.brand_low][k]
    }
}

/// The flow in `r`; the answer coming out `since` ago; part `chosen` (3:
/// the answer) lit.
pub(in super::super) fn draw_flow(
    surface: &mut Surface<'_>,
    r: ShellRect,
    f: &Flow,
    since: Option<u64>,
    chosen: Option<(usize, f32)>,
    look: &PartLook,
) {
    let th = surface.th;
    let total: u32 = f.sent.iter().sum();
    let top = r.y + scaled(&th, 22);
    let height = scaled(&th, 60) as f32;
    let per = height / total as f32;
    let gap = scaled(&th, 3) as f32;
    let label_w = scaled(&th, 150);
    let left = (r.x + label_w) as f32;
    let node_w = scaled(&th, 6) as f32;
    let model_x = (r.x + label_w + scaled(&th, 92)) as f32;
    let out_x = (r.right() - scaled(&th, 70)) as f32;
    let dim = |k: usize| chosen.map_or(1.0, |(c, l)| if c == k { 1.0 } else { 1.0 - 0.55 * l });
    // What was sent: three stacked pieces, a little apart.
    let mut y = top as f32;
    let mut into = top as f32 + gap;
    // The names keep a line apart however thin their pieces.
    let mut last_label = i32::MIN;
    for k in 0..3 {
        let h = (f.sent[k] as f32 * per).max(2.0);
        let cy = (libm::roundf(y + h / 2.0) as i32)
            .max(top + scaled(&th, 5))
            .max(last_label + scaled(&th, 13));
        last_label = cy;
        let name = format::text(format_args!(
            "{} {}",
            NAMES[k],
            plot::count(u64::from(f.sent[k])).as_str()
        ));
        let style = plot::note(&th, kit::faded(look.ground, th.ink_soft, dim(k)));
        let _ = plot::words_right(surface, r, (left - 6.0) as i32, cy, style, name.as_str());
        plot::fill(
            surface,
            ShellRect {
                x: left as i32,
                y: libm::roundf(y) as i32,
                w: node_w as i32,
                h: libm::roundf(h).max(2.0) as i32,
            },
            FILLS[k],
            color(&th, k),
            dim(k),
        );
        plot::flow(
            surface,
            left + node_w,
            model_x,
            (y, y + h),
            (into, into + h),
            FILLS[k],
            color(&th, k),
            0.85 * dim(k),
            1.0,
        );
        if let Some((_, l)) = chosen.filter(|(c, _)| *c == k) {
            paint::stroke_round_rect(
                surface,
                kit::grown(
                    ShellRect {
                        x: left as i32,
                        y: libm::roundf(y) as i32,
                        w: node_w as i32,
                        h: libm::roundf(h).max(2.0) as i32,
                    },
                    2,
                ),
                scaled(&th, 3),
                look.live,
                (230.0 * l) as u8,
            );
        }
        y += h + gap;
        into += h;
    }
    // The model, as tall as all that went in.
    let model = ShellRect {
        x: model_x as i32,
        y: top + gap as i32,
        w: node_w as i32,
        h: libm::roundf(into - top as f32 - gap) as i32,
    };
    paint::fill_round_rect(surface, model, 2, th.ink, 230);
    let _ = plot::words_mid(
        surface,
        r,
        model.x + model.w / 2,
        top - scaled(&th, 5),
        plot::note(&th, th.ink_soft),
        "モデル",
    );
    // What came out.
    let ocy = model.y + model.h / 2;
    match f.out {
        Reading::Value(v) => {
            let h = (v * per).max(2.0);
            let reach = since.map_or(1.0, |t| {
                ease_out(super::super::motion::progress(t, STROKE_MS))
            });
            let a = (ocy as f32 - h / 2.0, ocy as f32 + h / 2.0);
            plot::flow(
                surface,
                model_x + node_w,
                out_x,
                a,
                a,
                Fill::Solid,
                color(&th, 3),
                dim(3),
                reach,
            );
            if reach >= 1.0 {
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: out_x as i32,
                        y: libm::roundf(a.0) as i32,
                        w: node_w as i32,
                        h: libm::roundf(h) as i32,
                    },
                    1,
                    color(&th, 3),
                    255,
                );
            }
            let new = plot::count(v as u64);
            let old = if since.is_some() {
                ShellText::EMPTY
            } else {
                new
            };
            let style = plot::digits(&th, 11, kit::faded(look.ground, th.ink, dim(3)));
            let cols = new.as_str().len();
            let right = r.right();
            kit::ticker(
                surface,
                right,
                plot::top(&th, ocy + scaled(&th, 8), 11),
                style,
                old.as_str(),
                new.as_str(),
                cols,
                since,
                TICKER_MS,
            );
            let _ = plot::words_right(
                surface,
                r,
                right,
                ocy - scaled(&th, 7),
                plot::note(&th, kit::faded(look.ground, th.ink_soft, dim(3))),
                "返った",
            );
            if let Some((_, l)) = chosen.filter(|(c, _)| *c == 3) {
                paint::stroke_round_rect(
                    surface,
                    kit::grown(
                        ShellRect {
                            x: out_x as i32,
                            y: libm::roundf(a.0) as i32,
                            w: node_w as i32,
                            h: libm::roundf(h) as i32,
                        },
                        3,
                    ),
                    scaled(&th, 3),
                    look.live,
                    (230.0 * l) as u8,
                );
            }
        }
        other => {
            let size = scaled(&th, 11) as f32;
            plot::missing(
                surface,
                other,
                out_x,
                ocy as f32,
                size,
                look,
                kit::mark_drawn(look),
            );
            let _ = plot::words_right(
                surface,
                r,
                r.right(),
                ocy + scaled(&th, 12),
                plot::note(&th, th.ink_faint),
                plot::missing_words(other),
            );
        }
    }
    // How thick 100,000 tokens is.
    let key_h = libm::roundf(100_000.0 * per) as i32;
    let kx = r.x;
    let ky = r.bottom() - scaled(&th, 14) - key_h / 2;
    let _ = ky;
    let key = ShellRect {
        x: kx,
        y: r.bottom() - key_h - scaled(&th, 1),
        w: scaled(&th, 3),
        h: key_h,
    };
    paint::fill_rect(surface, key, th.ink_faint);
    let _ = plot::words(
        surface,
        r,
        kx + scaled(&th, 8),
        key.y + key.h / 2,
        plot::note(&th, th.ink_faint),
        "＝ 100,000 トークン",
    );
}

// ---- the sample -------------------------------------------------------------------

/// One request of a long session (an example).
const FLOW: Flow = Flow {
    sent: [338_000, 52_000, 22_000],
    out: Reading::Value(18_500.0),
};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 112))
}

fn readout(k: usize) -> ShellText {
    let total: u32 = FLOW.sent.iter().sum();
    if k < 3 {
        format::text(format_args!(
            "{}　{} トークン（送った分の {}%）",
            NAMES[k],
            plot::count(u64::from(FLOW.sent[k])).as_str(),
            libm::roundf(FLOW.sent[k] as f32 / total as f32 * 100.0) as u32
        ))
    } else {
        format::plain("返った　18,500 トークン")
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let mut f = FLOW;
        let mut since = None;
        let mut chosen = None;
        let mut title = format::plain("1 回の頼みのトークン");
        if look.trying {
            let k = usize::from(look.value);
            if k > 0 {
                let lit = if look.was == look.value {
                    1.0
                } else {
                    look.value_out(TOUCH_MS)
                };
                chosen = Some((k - 1, lit));
                title = readout(k - 1);
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((0, look.out(0, TOUCH_MS)));
                    title = readout(0);
                }
                ShellPartStateV1::Running => {
                    f.out = Reading::Pending;
                    title = format::plain("答えを書いています");
                }
                ShellPartStateV1::Done => {
                    since = plot::since(look);
                    title = format::plain("答えが届きました");
                }
                ShellPartStateV1::Failed => {
                    f.out = Reading::Failed;
                    title = format::plain("答えが途中で切れました");
                }
                ShellPartStateV1::Disabled => {
                    let _ = plot::words(
                        surface,
                        r,
                        r.x,
                        r.y + scaled(&th, 7),
                        th.text(12, th.ink_soft),
                        "1 回の頼みのトークン",
                    );
                    plot::nothing(
                        surface,
                        ShellRect {
                            x: r.x,
                            y: r.y + scaled(&th, 18),
                            w: r.w,
                            h: r.h - scaled(&th, 20),
                        },
                        "値がありません",
                        "まだ頼んでいません",
                    );
                    return;
                }
                _ => {}
            }
        }
        let warn = look.state == ShellPartStateV1::Failed && !look.trying;
        let _ = plot::words(
            surface,
            ShellRect {
                w: r.w - plot::example_w(&th) - scaled(&th, 8),
                ..r
            },
            r.x,
            r.y + scaled(&th, 7),
            th.text(12, if warn { th.attention } else { th.ink_soft }),
            title.as_str(),
        );
        plot::example_tag(
            surface,
            ShellRect {
                h: scaled(&th, 15),
                ..r
            },
            look.ground,
        );
        draw_flow(surface, r, &f, since, chosen, look);
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(TOUCH_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(STROKE_MS.max(TICKER_MS + 5 * 45)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let total: u32 = FLOW.sent.iter().sum();
    let top = r.y + scaled(th, 22);
    let per = scaled(th, 60) as f32 / total as f32;
    let gap = scaled(th, 3) as f32;
    let mut y = top as f32;
    let mut last = i32::MIN;
    for k in 0..3 {
        let h = (FLOW.sent[k] as f32 * per).max(2.0);
        let cy = (libm::roundf(y + h / 2.0) as i32)
            .max(top + scaled(th, 5))
            .max(last + scaled(th, 13));
        last = cy;
        let hh = scaled(th, 13);
        out.push(ShellRect {
            x: r.x,
            y: (cy - hh / 2).max(r.y),
            w: scaled(th, 150) + scaled(th, 8),
            h: hh.min(r.bottom() - (cy - hh / 2).max(r.y)),
        });
        y += h + gap;
    }
    let ocy = top + scaled(th, 30);
    out.push(ShellRect {
        x: r.right() - scaled(th, 74),
        y: ocy - scaled(th, 14),
        w: scaled(th, 74),
        h: scaled(th, 28),
    });
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let k = u16::from(control) + 1;
    Some(tried.valued(if tried.value == k { 0 } else { k }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "token-flow",
    group: ShellPartGroupV1::Charts,
    name: "トークンの流れ",
    role: "1 回の頼みで送った量（キャッシュから読んだ分、書いた分、新しい分）と返った量を、量に比べた太さの帯で流して見せる",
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
    play_ms: plot::longest(STROKE_MS, TICKER_MS + 5 * 45),
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
