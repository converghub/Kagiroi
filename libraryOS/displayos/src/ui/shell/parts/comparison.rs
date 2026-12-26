//! A caller of Dawn's avatar, badge and separator parts, independent of
//! the gallery. A receipt supplies all the numbers and the verdict. Nothing
//! here picks a winner, reads an editor buffer or advances the experiment.

use super::super::{
    format::{self, ShellText},
    layout::ShellRect,
    paint::{self, Surface},
    scale::{DisplayScale, Pixels},
    theme::ShellThemeV1,
};
use super::{
    alloc::vec::Vec,
    base::{avatar, badge, separator},
    kit, scaled,
};

const LETTERS: [&str; 4] = ["A", "B", "C", "D"];
const PLANS: [&str; 4] = [
    "式を個別に計算",
    "下位から組む",
    "上位から組む",
    "共通の式をまとめる",
];
const OPTIONS: [&str; 3] = ["演算優先", "容量優先", "両立"];
const GUESTS: [&str; 3] = ["シオとコハク", "あなた", "旅人"];
const AIMS: [&str; 4] = ["命令の回数", "コードの長さ", "二つの積", "共同案"];

fn count(n: u32) -> ShellText {
    let k = n / 1_000;
    let m = k / 1_000;
    match n {
        0..1_000 => format::text(format_args!("{n}")),
        1_000..1_000_000 => format::text(format_args!("{k},{:03}", n % 1_000)),
        1_000_000..1_000_000_000 => {
            format::text(format_args!("{m},{:03},{:03}", k % 1_000, n % 1_000))
        }
        _ => format::text(format_args!(
            "{},{:03},{:03},{:03}",
            m / 1_000,
            m % 1_000,
            k % 1_000,
            n % 1_000
        )),
    }
}

fn ratio(n: u32) -> ShellText {
    if n == 65535 {
        format::text(format_args!("上限外"))
    } else {
        format::text(format_args!("{}.{}%", n / 10, n % 10))
    }
}

// Empty, adopted, checking, returned to parent, no winner, interrupted.
fn verdict(th: &ShellThemeV1, phase: u8, chosen: bool) -> badge::Tag<'static> {
    let (words, color, mark) = match (phase, chosen) {
        (1, true) => ("採用", th.ok, Some(kit::Mark::Check)),
        (2, true) => ("検証中", th.brand, None),
        (3, true) => ("撤回", th.attention, Some(kit::Mark::Cross)),
        (5, true) => ("除外", th.attention, Some(kit::Mark::Cross)),
        _ => ("見送り", th.ink_faint, None),
    };
    badge::Tag { words, color, mark }
}

/// Rasterise one comparison in the active look. Header bytes are the
/// kind (local, resident, author, traveller, XOR, guest pair, Qwen4, genetic),
/// phase, one-based winner, and one-based matching traveller (0 if none).
/// Only a complete measurement gets a graph. Invalid inputs leave the last
/// buffer untouched. The caller then uses its accessible text table.
pub fn shell_draw_comparison(
    buf: &mut Vec<u32>,
    width: usize,
    density: usize,
    th: ShellThemeV1,
    header: [u8; 4],
    primary: [u32; 4],
    secondary: [u32; 4],
) -> bool {
    let [kind, phase, chosen, visitor] = header;
    let n = if matches!(kind, 0 | 5) { 3 } else { 4 };
    if !(240..=864).contains(&width)
        || !(1..=2).contains(&density)
        || !(85..=120).contains(&th.font_scale)
        || kind > 7
        || (kind == 7 && (phase == 0 || secondary[3] == 0))
        || phase > 5
        || chosen > n
        || (chosen == 0) != matches!(phase, 0 | 4)
        || visitor > 3
        || (visitor != 0 && (kind != 0 || phase == 0))
        || (kind == 4 && (phase != 1 || chosen < 2 || secondary != [0; 4]))
        || (kind == 5
            && (!matches!(phase, 1 | 4) || primary.iter().chain(&secondary).any(|&v| v > 65535)))
        || (phase == 0 && (primary != [0; 4] || secondary != [0; 4]))
        || (n == 3 && (primary[3] != 0 || secondary[3] != 0))
    {
        return false;
    }
    let Some(scale) = DisplayScale::from_quarters(4 * density as u32) else {
        return false;
    };
    let px = |v| scaled(&th, v);
    let pad = px(10);
    let room = width as i32 - 2 * pad;
    let short = phase == 0;
    let row_h = px(if short { 38 } else { 52 });
    let height = px(6) * 2 + n as i32 * row_h;
    let (w, h) = (width * density, height as usize * density);
    let x = pad + px(36);
    let right = pad + room;
    let normal = th.text(12, th.ink);
    let small = kit::digits(th.text(11, th.ink_soft));
    let mut labels = [ShellText::EMPTY; 4];
    let mut values = [ShellText::EMPTY; 4];
    let mut amounts = [0; 4];
    for i in 0..n as usize {
        let title = match kind {
            4 => PLANS[i],
            5 => ["案 A", "案 B", "案 C"][i],
            6 if i == 3 => "Qwen4",
            7 if i == 3 => "遺伝探索",
            1..=3 if i == 3 => GUESTS[kind as usize - 1],
            _ => OPTIONS[i],
        };
        let suffix = if i + 1 == visitor as usize {
            " ＋ 旅人"
        } else {
            ""
        };
        labels[i] = format::text(format_args!("{title}{suffix}"));
        let a = primary[i];
        let b = secondary[i];
        values[i] = match kind {
            4 => format::text(format_args!("{} 回", count(a).as_str())),
            5 => format::text(format_args!(
                "順 {}　逆 {}",
                ratio(a).as_str(),
                ratio(b).as_str()
            )),
            _ if short => format::text(format_args!("{}", AIMS[i])),
            _ => format::text(format_args!(
                "{} 命令減　{} B 減",
                count(a).as_str(),
                count(b).as_str()
            )),
        };
        amounts[i] = match kind {
            5 if a == 65535 || b == 65535 => 0,
            5 => a.max(b),
            _ => a,
        };
        let tag = verdict(&th, phase, i + 1 == chosen as usize);
        let first = paint::measure(labels[i].as_str(), normal);
        let last = paint::measure(values[i].as_str(), small);
        let required = if short {
            first + px(8) + last
        } else {
            last.max(first + px(8) + badge::width(&th, &tag))
        };
        if required > right - x {
            return false;
        }
    }
    let max = amounts.into_iter().max().unwrap_or(0);
    buf.resize(w * h, 0);
    buf.fill(paint::pack(th.tile));
    let Some(mut surface) = Surface::over(buf, w, h, th) else {
        return false;
    };
    surface.w = width;
    surface.h = height as usize;
    surface.map = (!scale.is_one()).then(|| Pixels::of(scale, w, h));

    let cx = pad + px(12);
    for i in 0..n as usize {
        let y = px(6) + i as i32 * row_h;
        let cy = y + row_h / 2;
        let winner = chosen as usize == i + 1;
        let tag = verdict(&th, phase, winner);
        let color = if winner {
            tag.color
        } else if short {
            th.brand
        } else {
            th.ink_soft
        };
        if i > 0 {
            separator::draw_line(&mut surface, x, y, right - x);
            paint::line(
                &mut surface,
                (cx as f32, (cy - row_h + px(12)) as f32),
                (cx as f32, (cy - px(12)) as f32),
                1.0,
                th.line,
                th.line_alpha.max(48),
            );
        }
        let letter = if kind == 4 {
            ["元", "A", "B", "C"][i]
        } else {
            LETTERS[i]
        };
        let kind_of = match (kind, i) {
            (1 | 6, 3) => avatar::Kind::Agent,
            (2 | 3, 3) => avatar::Kind::Person,
            _ => avatar::Kind::Service,
        };
        avatar::draw_avatar(
            &mut surface,
            cx,
            cy,
            px(22),
            letter,
            kind_of,
            color,
            avatar::Face {
                ring: winner.then_some((color, 1.0)),
                ..avatar::Face::REST
            },
            th.tile,
        );
        let title_y = if short { cy } else { y + px(14) };
        paint::text(
            &mut surface,
            x,
            th.text_top(title_y, 12),
            normal,
            labels[i].as_str(),
            right - x,
        );
        if short {
            paint::text_right(
                &mut surface,
                right,
                th.text_top(cy, 11),
                small,
                values[i].as_str(),
                right - x,
            );
            continue;
        }
        if kind != 4 || i != 0 {
            badge::draw_tag(&mut surface, right, title_y, &tag, None, 1., 1., th.tile);
        }
        paint::text(
            &mut surface,
            x,
            th.text_top(y + px(31), 11),
            small,
            values[i].as_str(),
            right - x,
        );
        let track = ShellRect {
            x,
            y: y + px(42),
            w: right - x,
            h: px(3),
        };
        paint::fill_round_rect(&mut surface, track, px(2), th.line, th.line_alpha);
        if amounts[i] > 0 {
            let filled = (track.w as u64 * amounts[i] as u64 / max as u64).max(1) as i32;
            paint::fill_round_rect(
                &mut surface,
                ShellRect { w: filled, ..track },
                px(2),
                color,
                if winner { 255 } else { 142 },
            );
        }
    }
    true
}
