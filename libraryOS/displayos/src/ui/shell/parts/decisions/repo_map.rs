//! repo-map（リポジトリの地図）: where a branch changed the repository,
//! as a map of its folders: each folder a box as wide as the lines it
//! changed, the folders inside it stacked in it, washed as strongly as they
//! changed. The folders the branch must not touch stand at the end in a
//! faint outline, with the words that say so. Counted, the boxes grow to
//! their share; picking one says what changed in it.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common;

/// A top folder: its name, the lines the branch changed in it, its folders
/// with theirs, and what changed.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Folder<'a> {
    pub name: &'a str,
    pub lines: u32,
    pub inner: &'a [(&'a str, u32, &'a str)],
}

/// The branch `feature/parts-decisions` as of its first commits.
const FOLDERS: [Folder<'static>; 3] = [
    Folder {
        name: "libraryOS",
        lines: 4_652,
        inner: &[
            (
                "displayos/src/ui/shell/parts/decisions",
                4_150,
                "判断の組の部品と共有の描き方",
            ),
            (
                "displayos/tests/support/parts",
                470,
                "組の試験と写しを出す試験",
            ),
            ("parts/PARTS.md", 32, "PARTS.md の decisions の節"),
        ],
    },
    Folder {
        name: "kernel・abi",
        lines: 0,
        inner: &[("kernel・abi", 0, "触れない（カーネルの担当が書き換え中）")],
    },
    Folder {
        name: "linux_compat",
        lines: 0,
        inner: &[("linux_compat", 0, "触れない（カーネルの担当が書き換え中）")],
    },
];
/// Boxes the keyboard can reach, in order.
const BOXES: usize = 5;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 118))
}

/// The boxes in `r`: each folder's inner boxes, in order, with the folder
/// they are in.
fn boxes(th: &ShellThemeV1, r: ShellRect) -> [(ShellRect, usize, usize); BOXES] {
    let area = ShellRect {
        x: r.x,
        y: r.y + common::head_h(th),
        w: r.w,
        h: r.h - common::head_h(th) - common::foot_h(th) - scaled(th, 4),
    };
    let gap = scaled(th, 4);
    // Every folder at least this wide; the rest of the width by lines.
    let least = scaled(th, 84);
    let total: u32 = FOLDERS.iter().map(|f| f.lines).sum();
    let free = area.w - least * FOLDERS.len() as i32 - gap * (FOLDERS.len() as i32 - 1);
    let mut out = [(ShellRect::EMPTY, 0, 0); BOXES];
    let mut n = 0;
    let mut x = area.x;
    for (fi, f) in FOLDERS.iter().enumerate() {
        let w = least + (free as f32 * f.lines as f32 / total.max(1) as f32) as i32;
        let w = if fi == FOLDERS.len() - 1 {
            area.right() - x
        } else {
            w
        };
        let mut y = area.y;
        let inner_total: u32 = f.inner.iter().map(|i| i.1).sum::<u32>().max(1);
        // Every inner box at least one line high; the rest of the height by
        // lines.
        let low = scaled(th, 20);
        let count = f.inner.len() as i32;
        let spare = (area.h - gap * (count - 1) - low * count).max(0);
        for (ii, (_, lines, _)) in f.inner.iter().enumerate() {
            let h = if ii + 1 == f.inner.len() {
                area.bottom() - y
            } else {
                low + (spare as f32 * *lines as f32 / inner_total as f32) as i32
            };
            if n < BOXES {
                out[n] = (ShellRect { x, y, w, h }, fi, ii);
                n += 1;
            }
            y += h + gap;
        }
        x += w + gap;
    }
    out
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let _ = common::head(
        surface,
        r,
        "feature/parts-decisions",
        Some("変えた行の数で"),
        0,
    );
    let grow = match look.state {
        ShellPartStateV1::Done if !look.trying => look.out(0, SHOW_MS),
        _ => 1.0,
    };
    let picked = (look.trying && look.value > 0).then(|| usize::from(look.value - 1));
    let most = FOLDERS
        .iter()
        .flat_map(|f| f.inner.iter().map(|i| i.1))
        .max()
        .unwrap_or(1) as f32;
    for (k, (rect, fi, ii)) in boxes(&th, r).iter().enumerate() {
        let (name, lines, _) = FOLDERS[*fi].inner[*ii];
        let untouched = lines == 0;
        let radius = scaled(&th, 4);
        if untouched {
            paint::stroke_round_rect(surface, *rect, radius, th.line, th.line_alpha.max(46));
        } else {
            // The square root, so that small shares still show.
            let share = libm::sqrtf(lines as f32 / most);
            let alpha = (20.0 + 60.0 * share) * grow;
            paint::fill_round_rect(surface, *rect, radius, look.live, alpha as u8);
        }
        let (lit, held) = if look.trying {
            common::touch(look, k as u8)
        } else if look.state == ShellPartStateV1::Hover && k == 1 {
            (look.out(0, TOUCH_MS), false)
        } else {
            (0.0, false)
        };
        let on = picked == Some(k);
        if lit > 0.0 || on {
            paint::stroke_round_rect(
                surface,
                *rect,
                radius,
                th.ink_faint,
                (255.0 * lit.max(if on { 1.0 } else { 0.0 })) as u8,
            );
        }
        if held {
            paint::fill_round_rect(surface, *rect, radius, th.line, 20);
        }
        // Its name, cut at the start so the end of the path shows, and its
        // lines.
        let pad = scaled(&th, 6);
        let room = rect.w - pad * 2;
        let short = name.rsplit('/').next().unwrap_or(name);
        let label = if paint::measure(name, th.text(11, th.ink)) <= room {
            name
        } else {
            short
        };
        let _ = common::text_fit(
            surface,
            rect.x + pad,
            th.text_top(rect.y + scaled(&th, 9), 11),
            th.text(11, if untouched { th.ink_faint } else { th.ink }),
            label,
            room,
        );
        if rect.h >= scaled(&th, 30) || untouched {
            let words = if untouched {
                super::super::super::format::plain("変えていない")
            } else {
                super::super::super::format::text(format_args!("{lines} 行"))
            };
            let _ = common::text_fit(
                surface,
                rect.x + pad,
                th.text_top(rect.y + scaled(&th, 23), 11),
                common::mono(&th, 11, th.ink_faint),
                words.as_str(),
                room,
            );
        }
    }
    let say = |v: u16| -> &'static str {
        if v > 0 {
            let (_, fi, ii) = boxes(&th, r)[usize::from(v - 1).min(BOXES - 1)];
            FOLDERS[fi].inner[ii].2
        } else {
            match look.state {
                ShellPartStateV1::Done => "変えたのは displayos の部品と試験だけ",
                _ => "kernel と abi はカーネルの担当が書き換えている",
            }
        }
    };
    let value = if look.trying { look.value } else { 0 };
    common::foot(
        surface,
        r,
        r.x,
        r.right(),
        common::was(look).map(say),
        say(value),
        th.text(11, th.ink_soft),
        common::value_t(look),
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(SHOW_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for (rect, _, _) in boxes(th, r) {
        out.push(kit::intersect(r, rect));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control) + 1;
    Some(tried.valued(if tried.value == value { 0 } else { value }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "repo-map",
    group: ShellPartGroupV1::Decisions,
    name: "リポジトリの地図",
    role: "枝が変えた所をフォルダーの箱で示す。箱の幅は変えた行の数、中のフォルダーは箱の中に積み、変えた量で濃く洗う。触れてはいけないフォルダーは淡い枠で「変えていない」と書く。選ぶと何を変えたかが出る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
