//! compact-breakdown（小さな内訳）: a whole as one band that fits a panel,
//! cut into its parts by fills that differ by pattern as well as color,
//! with a scale of shares under it and the largest parts named beside
//! their fills. Pointed at, a part is lit, the others step back, and its
//! numbers are written under the band. A part not counted yet is a dashed
//! stretch with a turning ring; the band says so instead of showing zero.
//!
//! The sample is measured (2026-12-08): what takes the room in the
//! `linux-base` package, the place to look for what can go so that the
//! rootfs stays under 1 GiB.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::TOUCH_MS;
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Key, Reading, Scale};

/// One part of the whole.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Slice<'a> {
    pub name: &'a str,
    pub bytes: Reading,
    pub exact: u64,
    pub files: u32,
}

/// How each slice is filled, in order: told apart by the pattern too.
const FILLS: [Fill; 5] = [
    Fill::Solid,
    Fill::Stripes,
    Fill::Dots,
    Fill::Solid,
    Fill::Outline,
];

fn fill_color(th: &ShellThemeV1, k: usize) -> Rgb {
    match k {
        0..=2 => th.brand_low,
        3 => paint::mix(th.brand_low, th.ink_faint, 0.6),
        _ => th.ink_faint,
    }
}

/// The band in `r`: `slices` of a `whole` of `exact` bytes, slice `chosen`
/// lit.
pub(in super::super) fn draw_band(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    slices: &[Slice<'_>],
    whole: u64,
    chosen: Option<(usize, f32)>,
    line: &str,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + scaled(&th, 7);
    let total = format::text(format_args!(
        "{} MB",
        plot::number(whole as f64 / 1e6, 1).as_str()
    ));
    let total_w = plot::words_right(
        surface,
        r,
        r.right(),
        cy,
        plot::digits(&th, 11, th.ink_soft),
        total.as_str(),
    );
    let _ = plot::words(
        surface,
        ShellRect {
            w: r.w - total_w - scaled(&th, 8),
            ..r
        },
        r.x,
        cy,
        th.text(12, th.ink_soft),
        title,
    );
    let band = ShellRect {
        x: r.x,
        y: r.y + scaled(&th, 18),
        w: r.w,
        h: scaled(&th, 12),
    };
    let scale = Scale::new(0.0, 100.0, 25.0);
    // The slices, one after the other; one not counted is a dashed stretch.
    let mut at = 0.0f32;
    let gap = 1;
    for (k, slice) in slices.iter().enumerate() {
        let share = match slice.bytes {
            Reading::Value(_) => slice.exact as f32 / whole as f32 * 100.0,
            _ => (whole - counted(slices)) as f32 / whole as f32 * 100.0,
        };
        let x0 = libm::roundf(scale.at(at, band.x as f32, band.right() as f32)) as i32;
        let x1 = libm::roundf(scale.at(at + share, band.x as f32, band.right() as f32)) as i32;
        at += share;
        let piece = ShellRect {
            x: x0,
            w: (x1 - x0 - gap).max(1),
            ..band
        };
        let lit = chosen.filter(|(c, _)| *c == k).map_or(0.0, |(_, l)| l);
        let dim = chosen.map_or(1.0, |(c, l)| if c == k { 1.0 } else { 1.0 - 0.55 * l });
        match slice.bytes {
            Reading::Value(_) => plot::fill(surface, piece, FILLS[k], fill_color(&th, k), dim),
            other => {
                paint::stroke_round_rect(surface, piece, scaled(&th, 2), th.ink_faint, 120);
                let size = scaled(&th, 10) as f32;
                plot::missing(
                    surface,
                    other,
                    piece.x as f32 + size / 2.0 + 3.0,
                    (band.y + band.h / 2) as f32,
                    size,
                    look,
                    kit::mark_drawn(look),
                );
            }
        }
        if lit > 0.0 {
            paint::stroke_round_rect(
                surface,
                kit::grown(piece, 2),
                scaled(&th, 3),
                look.live,
                (230.0 * lit) as u8,
            );
        }
    }
    // The scale of shares.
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
        "%",
        false,
    );
    // The parts by name, with their fills.
    let mut ly = band.bottom() + scaled(&th, 26);
    let mut x = r.x;
    for (k, slice) in slices.iter().enumerate() {
        let key = Key::Area(FILLS[k]);
        let label = match slice.bytes {
            Reading::Value(_) => format::text(format_args!(
                "{} {}",
                slice.name,
                plot::number(slice.exact as f64 / 1e6, 1).as_str()
            )),
            other => format::text(format_args!(
                "{} {}",
                slice.name,
                plot::missing_words(other)
            )),
        };
        let w = plot::entry_w(&th, key, label.as_str());
        if x + w > r.right() && x > r.x {
            // On to a second line.
            x = r.x;
            ly += scaled(&th, 15);
        }
        let dim = chosen.map_or(1.0, |(c, l)| if c == k { 1.0 } else { 1.0 - 0.5 * l });
        let _ = plot::entry(
            surface,
            r,
            x,
            ly,
            key,
            fill_color(&th, k),
            label.as_str(),
            ground,
            dim,
        );
        x += w + scaled(&th, 10);
    }
    let _ = plot::words(
        surface,
        r,
        r.x,
        r.bottom() - scaled(&th, 6),
        plot::note(&th, th.ink_faint),
        line,
    );
}

fn counted(slices: &[Slice<'_>]) -> u64 {
    slices
        .iter()
        .filter(|s| s.bytes.value().is_some())
        .map(|s| s.exact)
        .sum()
}

// ---- the sample -------------------------------------------------------------------

const WHOLE: u64 = 286_128_686;

const fn slice(name: &'static str, exact: u64, files: u32) -> Slice<'static> {
    Slice {
        name,
        bytes: Reading::Value(exact as f32),
        exact,
        files,
    }
}

/// `linux-base`'s groups, measured; the rest is the files
/// in no group.
const SLICES: [Slice<'static>; 5] = [
    slice("Perl", 52_106_236, 1_702),
    slice("gconv", 19_602_430, 256),
    slice("アイコン", 18_100_781, 5_555),
    slice("Python", 5_137_736, 276),
    slice("そのほか", 191_181_503, 2_709),
];

const TITLE: &str = "linux-base の中身";
const NOTE: &str = "削れる候補を探す（実測）";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 340), scaled(th, 96))
}

fn readout(slice: &Slice<'_>) -> ShellText {
    format::text(format_args!(
        "{}　{} ファイル　{} バイト（{}%）",
        slice.name,
        plot::count(u64::from(slice.files)).as_str(),
        plot::count(slice.exact).as_str(),
        plot::number(slice.exact as f64 / WHOLE as f64 * 100.0, 1).as_str()
    ))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let mut slices = SLICES;
        let mut chosen = None;
        let mut line = format::plain(NOTE);
        if look.trying {
            let k = usize::from(look.value);
            if k > 0 {
                let lit = if look.was == look.value {
                    1.0
                } else {
                    look.value_out(TOUCH_MS)
                };
                chosen = Some((k - 1, lit));
                line = readout(&slices[k - 1]);
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((0, look.out(0, TOUCH_MS)));
                    line = readout(&slices[0]);
                }
                ShellPartStateV1::Running => {
                    slices[4].bytes = Reading::Pending;
                    line = format::plain("グループに入らないファイルを数えています");
                }
                ShellPartStateV1::Failed => {
                    slices[4].bytes = Reading::Failed;
                    line = format::plain("そのほかのファイルを読めませんでした");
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
                        "このパッケージはまだ入っていません",
                    );
                    return;
                }
                _ => {}
            }
        }
        draw_band(
            surface,
            r,
            TITLE,
            &slices,
            WHOLE,
            chosen,
            line.as_str(),
            look,
        );
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(TOUCH_MS);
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
    let band = ShellRect {
        x: r.x,
        y: r.y + scaled(th, 18),
        w: r.w,
        h: scaled(th, 12),
    };
    let mut at = 0.0f32;
    for slice in &SLICES {
        let share = slice.exact as f32 / WHOLE as f32;
        let x0 = band.x + libm::roundf(band.w as f32 * at) as i32;
        let x1 = band.x + libm::roundf(band.w as f32 * (at + share)) as i32;
        at += share;
        out.push(ShellRect {
            x: x0,
            y: band.y - scaled(th, 3),
            w: (x1 - x0).max(4).min(band.right() - x0),
            h: band.h + scaled(th, 6),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let k = u16::from(control) + 1;
    Some(tried.valued(if tried.value == k { 0 } else { k }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "compact-breakdown",
    group: ShellPartGroupV1::Charts,
    name: "小さな内訳",
    role: "パネルに収まる一本の帯で内訳を示す。切れ目を押すと、その部分の大きさとファイルの数が出る（linux-base の中で場所を取っているもの）",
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
