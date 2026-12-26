//! metering-chart（使った量の図）: what was used in each stretch of time,
//! a column a stretch, the users stacked in it and told apart by their
//! fills (plain, striped, dotted) and named in a legend. A moment worth
//! knowing (a swap) is a dashed line with its name. Pointed at, a column
//! is lit and its numbers are written under the plot; a service hidden or
//! shown again takes its share out of or back into every column. The
//! stretch still being counted is a dashed column with a turning ring.
//!
//! The sample is an example: the CPU of three services in ten-second
//! stretches around the swap that stopped DisplayOS's busy accept4 loop
//! (the busy loop itself, about 5,000 calls a second, was measured).

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Key, Reading, Scale};

/// One user of what is measured: its name and fill.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct User<'a> {
    pub name: &'a str,
    pub fill: Fill,
}

/// How the columns show: how strongly each user is in them, the column
/// pointed at.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Shown {
    pub share: [f32; 3],
    pub chosen: Option<(usize, f32)>,
}

fn colors(th: &ShellThemeV1) -> [Rgb; 3] {
    [th.brand_low, th.ink_soft, th.ink_faint]
}

fn plot_rect(th: &ShellThemeV1, r: ShellRect, scale: &Scale) -> ShellRect {
    let labels_w = plot::y_labels_w(th, scale);
    ShellRect {
        x: r.x + labels_w,
        y: r.y + scaled(th, 24),
        w: r.w - labels_w - scaled(th, 4),
        h: scaled(th, 60),
    }
}

fn column(th: &ShellThemeV1, plot_r: ShellRect, k: usize, n: usize) -> (i32, i32) {
    let step = plot_r.w as f32 / n as f32;
    let x0 = plot_r.x as f32 + step * k as f32;
    let gap = scaled(th, 3) as f32;
    (
        libm::roundf(x0 + gap / 2.0) as i32,
        libm::roundf(step - gap).max(1.0) as i32,
    )
}

/// The columns in `r`: `data[k][s]` is what user `s` used in stretch `k`
/// (the last stretch may be missing); `marks` are moments (stretch, name).
pub(in super::super) fn draw_columns(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    users: &[User<'_>; 3],
    data: &[[f32; 3]],
    last: Reading,
    scale: &Scale,
    marks: &[(usize, &str)],
    ticks: &[(usize, &str)],
    shown: &Shown,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let palette = colors(&th);
    let cy = r.y + scaled(&th, 7);
    let mut x = r.right();
    for s in (0..3).rev() {
        let key = Key::Area(users[s].fill);
        x -= plot::entry_w(&th, key, users[s].name);
        let _ = plot::entry(
            surface,
            r,
            x,
            cy,
            key,
            palette[s],
            users[s].name,
            ground,
            0.35 + 0.65 * shown.share[s],
        );
        x -= scaled(&th, 10);
    }
    let _ = plot::words(
        surface,
        ShellRect { w: x - r.x, ..r },
        r.x,
        cy,
        th.text(12, th.ink_soft),
        title,
    );
    let plot_r = plot_rect(&th, r, scale);
    plot::y_axis(surface, r, plot_r, scale, "", true);
    let n = data.len();
    let y_of = |v: f32| scale.at(v, plot_r.bottom() as f32, plot_r.y as f32);
    for (k, col) in data.iter().enumerate() {
        let (x0, w) = column(&th, plot_r, k, n);
        let lit = shown
            .chosen
            .filter(|(c, _)| *c == k)
            .map_or(0.0, |(_, l)| l);
        if k + 1 == n && last.value().is_none() {
            // The stretch still being counted, or that could not be.
            let piece = ShellRect {
                x: x0,
                y: plot_r.y + plot_r.h / 3,
                w,
                h: plot_r.bottom() - plot_r.y - plot_r.h / 3,
            };
            plot::vdash(
                surface,
                piece.x,
                piece.y,
                piece.bottom(),
                th.ink_faint,
                160,
                3,
                2,
            );
            plot::vdash(
                surface,
                piece.right() - 1,
                piece.y,
                piece.bottom(),
                th.ink_faint,
                160,
                3,
                2,
            );
            plot::hdash(
                surface,
                piece.x,
                piece.right(),
                piece.y,
                th.ink_faint,
                160,
                3,
                2,
            );
            let size = (w as f32 - 2.0).min(scaled(&th, 11) as f32);
            plot::missing(
                surface,
                last,
                (x0 + w / 2) as f32,
                (piece.bottom() - scaled(&th, 8)) as f32,
                size,
                look,
                kit::mark_drawn(look),
            );
            continue;
        }
        let mut base = 0.0;
        for s in 0..3 {
            let v = col[s] * shown.share[s];
            if v <= 0.0 {
                continue;
            }
            let (ya, yb) = (y_of(base), y_of(base + v));
            let piece = ShellRect {
                x: x0,
                y: libm::roundf(yb) as i32,
                w,
                h: (libm::roundf(ya) - libm::roundf(yb)).max(1.0) as i32,
            };
            plot::fill(surface, piece, users[s].fill, palette[s], 1.0);
            base += v;
        }
        if lit > 0.0 {
            let top = libm::roundf(y_of(base)) as i32;
            paint::stroke_round_rect(
                surface,
                kit::grown(
                    ShellRect {
                        x: x0,
                        y: top,
                        w,
                        h: plot_r.bottom() - top,
                    },
                    2,
                ),
                scaled(&th, 3),
                look.live,
                (230.0 * lit) as u8,
            );
        }
    }
    // Moments, and the time under the columns.
    for (k, name) in marks {
        let (x0, w) = column(&th, plot_r, *k, n);
        let x = x0 + w / 2;
        plot::vdash(surface, x, plot_r.y, plot_r.bottom(), th.ink, 200, 3, 3);
        let _ = plot::words(
            surface,
            r,
            x + scaled(&th, 4),
            plot_r.y + scaled(&th, 5),
            plot::note(&th, th.ink_soft),
            name,
        );
    }
    for (k, name) in ticks {
        let (x0, w) = column(&th, plot_r, *k, n);
        let _ = plot::words_mid(
            surface,
            r,
            (x0 + w / 2).min(r.right() - paint::measure(name, plot::note(&th, [0; 3])) / 2),
            plot_r.bottom() + scaled(&th, 8),
            plot::note(&th, th.ink_faint),
            name,
        );
    }
}

// ---- the sample -------------------------------------------------------------------

const USERS: [User<'static>; 3] = [
    User {
        name: "displayos",
        fill: Fill::Solid,
    },
    User {
        name: "networkos",
        fill: Fill::Stripes,
    },
    User {
        name: "Linux 互換",
        fill: Fill::Dots,
    },
];

/// The CPU of the three in each ten seconds (an example).
const DATA: [[f32; 3]; 12] = [
    [0.88, 0.02, 0.03],
    [0.91, 0.02, 0.03],
    [0.90, 0.03, 0.03],
    [0.89, 0.02, 0.04],
    [0.92, 0.02, 0.03],
    [0.90, 0.02, 0.03],
    [0.47, 0.02, 0.05],
    [0.01, 0.02, 0.03],
    [0.01, 0.03, 0.03],
    [0.02, 0.02, 0.03],
    [0.01, 0.02, 0.03],
    [0.01, 0.02, 0.04],
];

const SCALE: Scale = Scale::new(0.0, 1.0, 0.5);
const TITLE: &str = "CPU（コア、10 秒ごと）";
const TICKS: [(usize, &str); 3] = [(0, "2 分前"), (6, "1 分前"), (11, "今")];
const MARKS: [(usize, &str); 1] = [(6, "入れ替え")];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 116))
}

fn readout(k: usize) -> ShellText {
    let col = DATA[k];
    format::text(format_args!(
        "{} 秒前　displayos {}・networkos {}・Linux 互換 {}",
        (DATA.len() - 1 - k) * 10,
        plot::number(f64::from(col[0]), 2).as_str(),
        plot::number(f64::from(col[1]), 2).as_str(),
        plot::number(f64::from(col[2]), 2).as_str()
    ))
}

fn hidden(value: u16, s: usize) -> bool {
    value & (1 << s) != 0
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let mut shown = Shown {
            share: [1.0; 3],
            chosen: None,
        };
        let mut last = Reading::Value(0.0);
        let mut line = format::plain("入れ替えのあと、displayos の CPU が下がった");
        if look.trying {
            let t = ease_out(look.value_out(MOVE_MS));
            for s in 0..3 {
                let a = if hidden(look.was, s) { 0.0 } else { 1.0 };
                let b = if hidden(look.value, s) { 0.0 } else { 1.0 };
                shown.share[s] = plot::lerp(a, b, t);
            }
            if look.value & 0b111 == 0b111 {
                line = format::plain("すべて隠しています。名前を押すと戻ります");
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    shown.chosen = Some((4, look.out(0, TOUCH_MS)));
                    line = readout(4);
                }
                ShellPartStateV1::Running => {
                    last = Reading::Pending;
                    line = format::plain("今の 10 秒を数えています");
                }
                ShellPartStateV1::Failed => {
                    last = Reading::Failed;
                    line = format::plain("今の 10 秒は数えられませんでした");
                }
                ShellPartStateV1::Disabled => {
                    let _ = plot::words(
                        surface,
                        r,
                        r.x,
                        r.y + scaled(&th, 7),
                        th.text(12, th.ink_soft),
                        TITLE,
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
                        "CPU の記録を取っていません",
                    );
                    return;
                }
                _ => {}
            }
        }
        draw_columns(
            surface, r, TITLE, &USERS, &DATA, last, &SCALE, &MARKS, &TICKS, &shown, look,
        );
        let tag_w = plot::example_w(&th);
        let cy = r.bottom() - scaled(&th, 7);
        plot::example_tag(
            surface,
            ShellRect {
                y: cy - scaled(&th, 15) / 2,
                h: scaled(&th, 15),
                ..r
            },
            look.ground,
        );
        let _ = plot::words(
            surface,
            ShellRect {
                w: r.w - tag_w - scaled(&th, 8),
                ..r
            },
            r.x,
            cy,
            plot::note(&th, th.ink_faint),
            line.as_str(),
        );
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let cy = r.y + scaled(th, 7);
    let mut spans = [(0, 0); 3];
    let mut x = r.right();
    for s in (0..3).rev() {
        let w = plot::entry_w(th, Key::Area(USERS[s].fill), USERS[s].name);
        x -= w;
        spans[s] = (x, w);
        x -= scaled(th, 10);
    }
    let h = scaled(th, 16);
    for (x, w) in spans {
        out.push(ShellRect {
            x: x - scaled(th, 3),
            y: (cy - h / 2).max(r.y),
            w: (w + scaled(th, 6)).min(r.right() - (x - scaled(th, 3))),
            h,
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    Some(tried.valued(tried.value ^ (1 << control.min(2)), now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "metering-chart",
    group: ShellPartGroupV1::Charts,
    name: "使った量の図",
    role: "時間ごとに使った量を、使い手ごとに積み上げた柱で見せる（サービスごとの CPU を 10 秒ごと）。入れ替えの時刻を線で示す",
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
    play_ms: kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
