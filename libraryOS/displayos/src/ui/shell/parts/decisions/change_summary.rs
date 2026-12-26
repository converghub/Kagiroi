//! change-summary（変更のまとめ）: what a change did, at a glance: why it
//! was made, how many files and lines, and each file with the lines it
//! added and took out (a plus and a minus beside the numbers, and a bar
//! split in two). While the change is checked a ring turns in its tag;
//! when the check ends the tag lands its mark and the line of why says
//! what the check found. Picking a file says what changed in it.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// One file of a change: its path, lines added and taken out, and what
/// changed in it.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct File<'a> {
    pub path: &'a str,
    pub added: u32,
    pub removed: u32,
    pub what: &'a str,
}

/// The files of a change from `y` down in `r`, one row each: the path cut
/// with an ellipsis, the numbers with their signs and a bar split in two.
/// `lit` washes a row.
pub(in super::super) fn draw_files(
    surface: &mut Surface<'_>,
    r: ShellRect,
    y: i32,
    files: &[File<'_>],
    lit: &[f32],
    wrong: Option<usize>,
    look: &PartLook,
) {
    let th = surface.th;
    let rh = row_h(&th);
    let most = files
        .iter()
        .map(|f| f.added + f.removed)
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    let bar_w = scaled(&th, 56);
    let nums_w = common::counts_w(&th, 11, 88, 88);
    for (at, file) in files.iter().enumerate() {
        let row = ShellRect {
            x: r.x,
            y: y + at as i32 * rh,
            w: r.w,
            h: rh,
        };
        if let Some(l) = lit.get(at) {
            common::row_wash(surface, row, *l, false);
        }
        let cy = row.y + rh / 2;
        let top = th.text_top(cy, 11);
        let bar_x = row.right() - scaled(&th, 4) - bar_w;
        let nums_x = bar_x - scaled(&th, 8) - nums_w;
        let mark_w = if wrong.is_some() { scaled(&th, 14) } else { 0 };
        if wrong == Some(at) {
            common::stand_mark(
                surface,
                (row.x + scaled(&th, 10)) as f32,
                cy as f32,
                scaled(&th, 9) as f32,
                Stand::Wrong,
                look,
                kit::mark_drawn(look),
            );
        }
        let _ = common::text_fit(
            surface,
            row.x + scaled(&th, 4) + mark_w,
            top,
            common::mono(&th, 11, th.ink_soft),
            file.path,
            nums_x - scaled(&th, 8) - row.x - mark_w,
        );
        let _ = common::counts(surface, nums_x, top, 11, file.added, file.removed);
        // The bar: as long as the file's lines against the most of any
        // file, split into added and taken out.
        let whole = libm::roundf(bar_w as f32 * (file.added + file.removed) as f32 / most) as i32;
        let added = libm::roundf(
            whole as f32 * file.added as f32 / (file.added + file.removed).max(1) as f32,
        ) as i32;
        let bh = scaled(&th, 5);
        let track = ShellRect {
            x: bar_x,
            y: cy - bh / 2,
            w: bar_w,
            h: bh,
        };
        paint::fill_round_rect(surface, track, 2, th.line, th.line_alpha.max(14));
        if added > 0 {
            paint::fill_rect(surface, ShellRect { w: added, ..track }, th.ok);
        }
        if whole > added {
            paint::fill_rect(
                surface,
                ShellRect {
                    x: track.x + added,
                    w: whole - added,
                    ..track
                },
                th.attention,
            );
        }
    }
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

// ---- the sample -------------------------------------------------------------------

const TITLE: &str = "accept4 の空回りを直す";
const FILES: [File<'static>; 3] = [
    File {
        path: "displayos/src/runtime/net/accept.rs",
        added: 3,
        removed: 2,
        what: "accept4 を呼び続けずに、読める知らせを待つ",
    },
    File {
        path: "displayos/src/runtime/net/wait.rs",
        added: 34,
        removed: 0,
        what: "新しいファイル。読めるようになるまで待つ関数",
    },
    File {
        path: "displayos/tests/net_accept_tests.rs",
        added: 24,
        removed: 10,
        what: "接続が来ない間に呼ぶ回数が 0 の試験を足した",
    },
];
const WHY: &str = "理由: displayos が accept4 を毎秒 約 5,000 回呼んでいた";
const PASSED: &str = "検査 5 段と複製した VM の比較に合格。CPU 0.9 → 0.01 コア";
const FAILED: &str = "試験 2 件が落ちた（net_accept_tests.rs）。入れていない";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        common::head_h(th) + scaled(th, 18) + row_h(th) * FILES.len() as i32 + scaled(th, 22),
    )
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("検査中", th.brand_low, None),
        ShellPartStateV1::Done => t("合格", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("不合格", th.attention, Some(kit::Mark::Cross)),
        _ => t("候補 9c41e0", th.ink_soft, None),
    }
}

fn files_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + common::head_h(th) + scaled(th, 18)
}

/// What the line at the bottom says in `look`.
fn said(look: &PartLook, value: u16) -> &'static str {
    if look.trying && value > 0 {
        return FILES[usize::from(value - 1).min(FILES.len() - 1)].what;
    }
    match look.state {
        ShellPartStateV1::Done => PASSED,
        ShellPartStateV1::Failed => FAILED,
        _ => WHY,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now = tag(&th, look.state);
    let tag_w = common::tag_w(&th, &now);
    let ring = scaled(&th, 16);
    let cy = common::head(
        surface,
        r,
        TITLE,
        None,
        tag_w
            + if look.state == ShellPartStateV1::Running {
                ring
            } else {
                0
            },
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    if look.state == ShellPartStateV1::Running {
        common::stand_mark(
            surface,
            (r.right() - tag_w - ring / 2 - scaled(&th, 2)) as f32,
            cy as f32,
            scaled(&th, 11) as f32,
            Stand::At,
            look,
            1.0,
        );
    }
    // How many files and lines.
    let sy = r.y + common::head_h(&th) + scaled(&th, 7);
    let total = (
        FILES.iter().map(|f| f.added).sum::<u32>(),
        FILES.iter().map(|f| f.removed).sum::<u32>(),
    );
    let lead = super::super::super::format::text(format_args!("{} ファイル", FILES.len()));
    let w = paint::text(
        surface,
        r.x,
        th.text_top(sy, 11),
        th.text(11, th.ink_faint),
        lead.as_str(),
        r.w / 2,
    );
    let _ = common::counts(
        surface,
        r.x + w + scaled(&th, 8),
        th.text_top(sy, 11),
        11,
        total.0,
        total.1,
    );
    let lit: [f32; 3] = core::array::from_fn(|at| {
        if look.trying {
            let (l, _) = common::touch(look, at as u8);
            let picked = look.value == at as u16 + 1;
            l.max(if picked { 1.0 } else { 0.0 })
        } else if look.state == ShellPartStateV1::Hover && at == 1 {
            look.out(0, TOUCH_MS)
        } else {
            0.0
        }
    });
    let wrong = (look.state == ShellPartStateV1::Failed).then_some(2);
    draw_files(surface, r, files_y(&th, r), &FILES, &lit, wrong, look);
    // Why, or what the check found, or what changed in the file picked.
    let ly = r.bottom() - scaled(&th, 9);
    let new = said(look, look.value);
    let old = if look.trying {
        common::was(look).map(|w| said(look, w))
    } else {
        look.from.map(|from| {
            let mut l = *look;
            l.state = from;
            said(&l, 0)
        })
    };
    let t = if look.trying {
        look.value_out(MOVE_MS)
    } else {
        look.out(0, MOVE_MS)
    };
    let ink = match look.state {
        ShellPartStateV1::Failed if !look.trying => th.attention,
        _ => th.ink_soft,
    };
    common::swap_words(
        surface,
        ShellRect {
            x: r.x,
            y: ly - scaled(&th, 9),
            w: r.w,
            h: scaled(&th, 18),
        },
        r.x,
        th.text_top(ly, 12),
        old,
        new,
        th.text(12, ink),
        t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let y = files_y(th, r);
    for at in 0..FILES.len() as i32 {
        out.push(ShellRect {
            x: r.x,
            y: y + at * row_h(th),
            w: r.w,
            h: row_h(th),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control) + 1;
    Some(tried.valued(if tried.value == value { 0 } else { value }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "change-summary",
    group: ShellPartGroupV1::Decisions,
    name: "変更のまとめ",
    role: "変更の理由、ファイルと行の数、ファイルごとの足した行（＋）と消した行（−）を一枚に。検査中は輪が回り、終わると札に印が付き、見つかったことに言い替わる",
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
    play_ms: MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
