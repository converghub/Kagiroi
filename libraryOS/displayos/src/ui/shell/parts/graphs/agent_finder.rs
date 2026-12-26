//! agent-finder（エージェントを探す）: looking for an agent, a piece of
//! work or a line of the record by a word — here 監督 — with chips that
//! narrow it to who, work or record. The part of each result that matches
//! is marked under the words (not by color alone). The results come in one
//! after another when the search answers; while it is still looking a ring
//! turns in the field. Nothing found says so and what to try.

extern crate alloc;

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Work};

/// What is looked for.
const QUERY: &str = "監督";

/// The chips: all, and the three kinds.
const CHIPS: [&str; 4] = ["全部", "者", "作業", "記録"];

/// A result: its kind (1 to 3), whose, its words, and what is said of it.
type Found = (usize, Actor, &'static str, &'static str);

const FOUND: [Found; 4] = [
    (
        1,
        Actor::Swapd,
        "入れ替えの監督 0.2.0",
        "者 · swapd 0.2.0 · ゲストの中で動いている",
    ),
    (
        2,
        Actor::Lane,
        "監督自身の入れ替え",
        "作業 · live-swap · ゲストで確認済み",
    ),
    (
        3,
        Actor::Swapd,
        "seq 22 監督 0.3.0 を戻した",
        "記録 · successor_failed:RuntimeError",
    ),
    (
        2,
        Actor::Guest,
        "監督の再開の失敗を直す",
        "作業 · 未着手 · 問題の山の 1 番下",
    ),
];

/// How the search stands in `state`.
fn search(state: ShellPartStateV1) -> Work {
    match state {
        ShellPartStateV1::Running => Work::Running,
        ShellPartStateV1::Done => Work::Done,
        ShellPartStateV1::Failed => Work::Failed,
        _ => Work::Waiting,
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 176))
}

fn field_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = diagram::frame(th, r);
    ShellRect {
        x: f.body.x,
        y: f.body.y,
        w: f.body.w,
        h: scaled(th, 22),
    }
}

fn chip_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let w = scaled(th, 38);
    ShellRect {
        x: f.body.x + (w + scaled(th, 4)) * at as i32,
        y: field_rect(th, r).bottom() + scaled(th, 5),
        w,
        h: scaled(th, 16),
    }
}

fn result_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let top = chip_rect(th, r, 0).bottom() + scaled(th, 5);
    let h = (f.body.bottom() - top) / FOUND.len() as i32;
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: top + h * at as i32,
        w: f.body.w + scaled(th, 4),
        h,
    }
}

/// The chip pressed on (`None`: none, all shown) and the result chosen, as
/// the sample's value keeps them: 1 + the chip in the high byte, 1 + the
/// result's row in the low one.
fn picked_value(value: u16) -> (Option<usize>, Option<usize>) {
    (
        usize::from(value >> 8).checked_sub(1),
        usize::from(value & 0xFF).checked_sub(1),
    )
}

fn picked(look: &PartLook) -> (Option<usize>, Option<usize>) {
    if look.trying {
        picked_value(look.value)
    } else {
        (None, None)
    }
}

/// The results shown with chip `chip` on.
fn results(state: ShellPartStateV1, chip: usize) -> impl Iterator<Item = usize> {
    let none = search(state) == Work::Failed;
    (0..FOUND.len()).filter(move |k| !none && (chip == 0 || FOUND[*k].0 == chip))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let work = search(look.state);
    let (chip_on, result) = picked(look);
    let chip = chip_on.unwrap_or(0);
    let shown: alloc::vec::Vec<usize> = results(look.state, chip).collect();
    let aside = match work {
        Work::Running => super::super::super::format::plain("探しています"),
        _ => super::super::super::format::text(format_args!("{} 件", shown.len())),
    };
    diagram::head(surface, f.head, "エージェントを探す", aside.as_str());
    let chose_t = if look.trying {
        look.value_out(MOVE_MS)
    } else {
        1.0
    };
    // The field, with the words looked for and the ring while it looks.
    let field = field_rect(&th, r);
    paint::fill_round_rect(surface, field, scaled(&th, 5), th.card, 255);
    paint::stroke_round_rect(
        surface,
        field,
        scaled(&th, 5),
        if work == Work::Running {
            look.live
        } else {
            th.line
        },
        if work == Work::Running {
            200
        } else {
            diagram::line_alpha(&th).saturating_add(30)
        },
    );
    let cy = field.y + field.h / 2;
    let glass = (field.x + scaled(&th, 11)) as f32;
    paint::ring(
        surface,
        glass,
        cy as f32 - 1.0,
        scaled(&th, 4) as f32,
        1.4,
        th.ink_soft,
        230,
    );
    paint::line(
        surface,
        (glass + 3.0, cy as f32 + 2.0),
        (glass + 6.0, cy as f32 + 5.0),
        1.6,
        th.ink_soft,
        230,
    );
    let _ = paint::text(
        surface,
        field.x + scaled(&th, 22),
        th.text_top(cy, 12),
        diagram::value(&th, th.ink),
        QUERY,
        field.w - scaled(&th, 44),
    );
    if work == Work::Running {
        let size = scaled(&th, 10) as f32;
        diagram::work_mark(
            surface,
            (field.right() - scaled(&th, 12)) as f32,
            cy as f32,
            size,
            work,
            look,
            th.card,
        );
    }
    // The chips.
    for (k, name) in CHIPS.iter().enumerate() {
        let rect = chip_rect(&th, r, k);
        let (lit, held) = diagram::touch(look, k as u8);
        let on = chip_on == Some(k);
        if on {
            paint::fill_round_rect(surface, rect, rect.h / 2, th.ink, 30);
        }
        let wash = diagram::wash(lit, held);
        if wash > 0 {
            paint::fill_round_rect(surface, rect, rect.h / 2, th.line, wash);
        }
        paint::stroke_round_rect(
            surface,
            rect,
            rect.h / 2,
            if on { th.ink_soft } else { th.line },
            if on { 220 } else { diagram::line_alpha(&th) },
        );
        diagram::fit_center(
            surface,
            rect.x + rect.w / 2,
            th.text_top(rect.y + rect.h / 2, 11),
            diagram::note(&th, if on { th.ink } else { th.ink_soft }),
            name,
            rect.w - 4,
        );
    }
    // The results, or what to try when there are none.
    if shown.is_empty() {
        let at = result_rect(&th, r, 1);
        let s = look.out(0, SHOW_MS);
        diagram::fit_center(
            surface,
            at.x + at.w / 2,
            th.text_top(at.y + at.h / 2, 12),
            diagram::value(&th, kit::faded(look.ground, th.ink_soft, s)),
            "「監督」は見つかりません",
            at.w,
        );
        let below = result_rect(&th, r, 2);
        diagram::fit_center(
            surface,
            below.x + below.w / 2,
            th.text_top(below.y + below.h / 2, 11),
            diagram::note(&th, kit::faded(look.ground, th.ink_faint, s)),
            "ゲストが止まっています。記録はホスト側で探せます",
            below.w,
        );
    }
    for (row, k) in shown.iter().enumerate() {
        let (_, who, words, _) = FOUND[*k];
        let rect = result_rect(&th, r, row);
        let cy = rect.y + rect.h / 2;
        let control = (CHIPS.len() + row) as u8;
        let (lit, held) = diagram::touch(look, control);
        let on = result == Some(row);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, rect, scaled(&th, 4), th.line, wash);
        }
        let (dy, s) = if work == Work::Done && !look.trying {
            diagram::appear(&th, look, row)
        } else {
            (0, 1.0)
        };
        let cy = cy + dy;
        diagram::glyph(
            surface,
            (rect.x + scaled(&th, 9)) as f32,
            cy as f32,
            scaled(&th, 8) as f32,
            who.shape(),
            who.color(&th),
            s,
        );
        let x = rect.x + scaled(&th, 20);
        let style = diagram::note(&th, kit::faded(look.ground, th.ink, s));
        let room = rect.right() - x - scaled(&th, 4);
        // The match, marked under the words.
        if let Some(at) = words.find(QUERY) {
            let before = paint::measure(&words[..at], style);
            let wide = paint::measure(QUERY, style);
            if before + wide <= room {
                paint::fill_rect(
                    surface,
                    ShellRect {
                        x: x + before,
                        y: cy + scaled(&th, 6),
                        w: wide,
                        h: 2,
                    },
                    kit::faded(look.ground, look.live, s),
                );
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: x + before - 1,
                        y: cy - scaled(&th, 7),
                        w: wide + 2,
                        h: scaled(&th, 14),
                    },
                    2,
                    look.live,
                    (40.0 * s) as u8,
                );
            }
        }
        let _ = diagram::fit(surface, x, th.text_top(cy, 11), style, words, room);
    }
    let said = match (result, look.state) {
        (Some(row), _) => shown.get(row).map_or("", |k| FOUND[*k].3),
        (None, ShellPartStateV1::Running) => "ゲストの記録と作業の板を探しています",
        (None, ShellPartStateV1::Done) => "4 件見つかりました。札で種類を絞れます",
        (None, ShellPartStateV1::Failed) => "見つかりませんでした",
        _ => "札で絞り、行を選ぶと中身が出ます",
    };
    let style = diagram::note(&th, th.ink_soft);
    diagram::foot(surface, f.foot, None, said, style, 1.0, look.ground);
}

fn moving(look: &PartLook) -> bool {
    diagram::moving(
        look,
        diagram::appear_ms(FOUND.len()).max(SHOW_MS).max(MOVE_MS),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for k in 0..CHIPS.len() {
        out.push(chip_rect(th, r, k));
    }
    let (chip, _) = picked(look);
    for (row, _) in results(look.state, chip.unwrap_or(0)).enumerate() {
        out.push(result_rect(th, r, row));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let (chip, result) = picked_value(tried.value);
    let control = usize::from(control);
    let value = if control < CHIPS.len() {
        // A chip: on, or off again; the choice of a result goes.
        if chip == Some(control) {
            0
        } else {
            (control as u16 + 1) << 8
        }
    } else {
        let row = control - CHIPS.len();
        if row >= results(tried.state, chip.unwrap_or(0)).count() {
            return None;
        }
        let chip_bits = chip.map_or(0, |c| (c as u16 + 1) << 8);
        if result == Some(row) {
            chip_bits
        } else {
            chip_bits | (row as u16 + 1)
        }
    };
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-finder",
    group: ShellPartGroupV1::Graphs,
    name: "エージェントを探す",
    role: "言葉（ここでは「監督」）で、者・作業・記録を探す。札で種類を絞り、合ったところは言葉の下の線でも示す。探している間だけ欄の中で輪が回り、見つからなければそう言って、次に試すことを書く",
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
    play_ms: 1_200,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
