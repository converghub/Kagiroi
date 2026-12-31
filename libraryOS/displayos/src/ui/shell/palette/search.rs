//! The open sheet as it lies over the windows of a desk: what is typed on
//! top, and under it what that leaves, each with the sign it has on the dock.
//!
//! The bench draws the sheet on its own surface, over a work area that steps
//! back (`super::draw`). On a desk the windows stay where they are and in
//! view: the sheet is an image of its own above them (`shell_search_image`),
//! as high as what it lists, and the caller lets it grow and shrink.

use super::super::alloc::sync::Arc;
use super::super::app_dock::{self, ShellDockFaceV1, ShellDockKeyV1};
use super::super::glass::{Glass, Look, Stand};
use super::super::pixels::{Image, Place, Rgb};
use super::super::widgets::Touch;
use super::*;

/// The side of the sign before an entry, and the room around it.
const SIGN: i32 = 30;
const SIGN_AT: i32 = 9;
const WORDS_AT: i32 = SIGN_AT + SIGN + 13;

/// What an entry's sign is taken from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellEntrySignV1 {
    /// What stands on the dock for it.
    Dock(ShellDockKeyV1),
    /// The program whose window this is.
    Window(u16),
}

/// The name of the package a line of the store's programs starts.
fn program(line: &str) -> Option<ShellEntrySignV1> {
    let name = line.trim().strip_prefix("pkg run ")?;
    ShellDockKeyV1::of_program(name.trim()).map(ShellEntrySignV1::Dock)
}

/// The signs the listed entries have, by their place in the list; `None` for
/// one that is no program and no window: it shows a plain mark.
pub fn shell_search_signs(
    cfg: &ShellConfigV1,
    palette: &ShellPaletteV1,
) -> [Option<ShellEntrySignV1>; SHELL_PALETTE_ROWS] {
    use ShellActionV1 as A;
    use ShellEntrySignV1::{Dock, Window};
    palette.rows.map(|row| match row?.action {
        A::Launch(slot) => program(cfg.apps.get(usize::from(slot))?.command.as_str()),
        A::Program(slot) => program(palette.programs.get(usize::from(slot))?.command.as_str()),
        A::Window(id) | A::Tile(id, _) | A::Arrange(id) | A::Minimize(id) | A::CloseWindow(id) => {
            Some(Window(id))
        }
        A::Shelf => Some(Dock(ShellDockKeyV1::Shelf)),
        A::NewWindow | A::RunTyped | A::View(ShellViewV1::Terminal) => {
            Some(Dock(ShellDockKeyV1::Terminal))
        }
        A::View(ShellViewV1::Settings) => Some(Dock(ShellDockKeyV1::Settings)),
        A::Memo | A::Note(_) => Some(Dock(ShellDockKeyV1::Notes)),
        A::Files => Some(Dock(ShellDockKeyV1::Files)),
        _ => None,
    })
}

/// What kind of thing an entry is, as it says at its end, and the mark of one
/// without a sign.
fn kind(action: ShellActionV1) -> (&'static str, Icon) {
    use ShellActionV1 as A;
    match action {
        A::Launch(_) | A::Program(_) => ("アプリ", Icon::App),
        A::Shelf => ("アプリ", Icon::Parcel),
        A::NewWindow | A::View(ShellViewV1::Terminal) => ("アプリ", Icon::Terminal),
        A::View(ShellViewV1::Settings) => ("アプリ", Icon::Gear),
        A::Memo => ("アプリ", Icon::Note),
        A::Files => ("アプリ", Icon::Folder),
        A::Window(_) => ("開いている窓", Icon::Windows),
        A::Tile(..) | A::Arrange(_) | A::Minimize(_) | A::CloseWindow(_) => {
            ("窓の操作", Icon::Windows)
        }
        A::Split(..) | A::Unsplit => ("窓の操作", Icon::Tiles),
        A::Note(_) => ("ノート", Icon::Note),
        A::Open(_) => ("続き", Icon::Clock),
        A::FindFiles => ("ファイル", Icon::Folder),
        A::RunTyped => ("端末", Icon::Terminal),
        A::View(ShellViewV1::Home) => ("画面", Icon::Home),
        A::View(ShellViewV1::System) => ("画面", Icon::Pulse),
        A::View(ShellViewV1::Processes) => ("画面", Icon::Processes),
        A::View(ShellViewV1::Updates) => ("画面", Icon::Parcel),
        A::View(ShellViewV1::City) => ("画面", Icon::City),
        A::View(_) => ("画面", Icon::Windows),
        A::Overview => ("画面", Icon::Windows),
        A::Welcome => ("画面", Icon::Home),
        A::Messages => ("画面", Icon::Bell),
        A::Keys => ("画面", Icon::Keys),
        A::Mac | A::Changes => ("画面", Icon::Note),
        A::Picture(_) => ("操作", Icon::Camera),
        A::Undo | A::Redo | A::Reset => ("操作", Icon::Back),
        A::Trial(_) | A::Fix | A::SendFix => ("試し", Icon::Messages),
        A::ShutDown | A::Restart | A::ConfirmPower => ("電源", Icon::Power),
        A::CancelPower => ("", Icon::Back),
        A::Clock(_) => ("設定", Icon::Clock),
        A::Theme(_) | A::Light(_) | A::Font(_) | A::TextSize(_) => ("設定", Icon::Look),
        A::Motion(_)
        | A::Side(_)
        | A::Panel(..)
        | A::Edit(_)
        | A::Tool(..)
        | A::Rail(_)
        | A::Save
        | A::Load => ("設定", Icon::Gear),
    }
}

/// The part of `title` that `query` is found in: its first word, for a query
/// of several.
fn found(title: &str, query: &str) -> Option<core::ops::Range<usize>> {
    let word = query.split_whitespace().next()?;
    let same = |a: char, b: char| a.eq_ignore_ascii_case(&b);
    title.char_indices().find_map(|(at, _)| {
        let mut end = at;
        let mut rest = title[at..].chars();
        for wanted in word.chars() {
            let one = rest.next().filter(|one| same(*one, wanted))?;
            end += one.len_utf8();
        }
        Some(at..end)
    })
}

/// Where the open sheet lies, in pixels of the shell's surface, when it has
/// grown to what it lists.
pub fn shell_search_rect(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Option<ShellRect> {
    let palette = snap.ui.palette.as_ref()?;
    let units = layout.in_units();
    floats(&units).then(|| layout.pixels().place(sheet_of(&units, palette, &snap.mac)))
}

/// The sheet with its shadow, `high` pixels high at this moment, into `out`;
/// `glass` keeps what it stands on from one image to the next. `faces` are
/// the signs `shell_search_signs` asked for. Returns where the image goes on
/// the shell's surface.
pub fn shell_search_image(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    faces: &[Option<Arc<ShellDockFaceV1>>; SHELL_PALETTE_ROWS],
    high: i32,
    glass: &mut Option<Glass>,
    out: &mut Image,
) -> Option<(i32, i32)> {
    let palette = snap.ui.palette.as_ref()?;
    let place = shell_search_rect(layout, snap)?;
    let units = layout.in_units();
    let th = units.theme;
    let look = Look::of(&th);
    if !glass
        .as_ref()
        .is_some_and(|glass| glass.suits(look, Stand::HIGH))
    {
        *glass = Some(Glass::new(look, Stand::HIGH));
    }
    let glass = glass.as_ref()?;
    let (w, h) = (place.w.max(1) as usize, high.max(1) as usize);
    let [r, g, b] = look.ground.map(u32::from);
    let mut own = Image {
        w,
        h,
        px: super::super::alloc::vec![0xFF00_0000 | r << 16 | g << 8 | b; w * h],
    };
    // The same layout with the sheet in the corner of its image.
    let sheet = sheet_of(&units, palette, &snap.mac);
    let mut at = units;
    at.main.x -= sheet.x;
    at.main.y -= sheet.y;
    let shown = ShellRect {
        x: 0,
        y: 0,
        w: sheet.w,
        h: super::super::scale::to_units(high).min(sheet.h.max(1)),
    };
    let mut surface = Surface::sized(&mut own.px, (sheet.w, shown.h), (w, h), th)?;
    let has = faces.each_ref().map(|face| face.is_some());
    draw(&mut surface, shown, &at, snap, look, &has);
    if matches!(palette.sheet, ShellSheetV1::Commands | ShellSheetV1::Fix) {
        let foot = shown.bottom() - DESK.foot;
        for (slot, row) in palette.visible_rows(&at).enumerate() {
            let (Some(face), r) = (&faces[row], row_rect(&at, slot)) else {
                continue;
            };
            if r.bottom() <= foot {
                sign(&mut own, face, sign_rect(r), th.outlined());
            }
        }
    }
    glass.sheet(w, h, &own, out);
    let (side, above, _) = glass.room();
    Some((place.x - side, place.y - above))
}

fn sign_rect(row: ShellRect) -> ShellRect {
    ShellRect {
        x: row.x + SIGN_AT,
        y: row.y + (row.h - SIGN) / 2,
        w: SIGN,
        h: SIGN,
    }
}

/// Lays the sign of a program down in `r`, in units.
fn sign(out: &mut Image, face: &ShellDockFaceV1, r: ShellRect, contrast: bool) {
    let px = |units: i32| super::super::scale::to_px(units) as f32;
    let at = Place::new(px(r.x), px(r.y), px(r.w), px(r.h));
    app_dock::paint_sign(out, face, at, contrast);
}

/// The words of the open sheet in `sheet`, whose ground is there already.
fn draw(
    surface: &mut Surface<'_>,
    sheet: ShellRect,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    look: Look,
    has_sign: &[bool; SHELL_PALETTE_ROWS],
) {
    let Some(palette) = &snap.ui.palette else {
        return;
    };
    let th = surface.th;
    match palette.sheet {
        ShellSheetV1::Mac => {
            return mac::draw_sheet(surface, layout, snap, mac_first(layout, palette, &snap.mac));
        }
        ShellSheetV1::Keys => {
            return keys::draw_sheet(surface, layout, keys_first(layout, palette));
        }
        _ => {}
    }
    let m = &DESK;
    let cy = sheet.y + m.field / 2;
    let hairline = |surface: &mut Surface<'_>, y: i32| {
        let line = ShellRect {
            x: sheet.x,
            y,
            w: sheet.w,
            h: 1,
        };
        paint::blend_rect(surface, line, look.edge, look.edge_alpha);
    };
    if let ShellSheetV1::Power { restart } = palette.sheet {
        let question = power_question(snap, restart);
        widgets::icon(surface, Icon::Power, sheet.x + 30, cy, th.ink_soft);
        let _ = paint::text(
            surface,
            sheet.x + 56,
            th.text_top(cy, 17),
            th.text(17, th.ink),
            question,
            sheet.w - 80,
        );
    } else {
        draw_field(surface, sheet, palette, layout.accent);
    }
    hairline(surface, sheet.y + m.field - 1);

    let foot = sheet.bottom() - m.foot;
    let foot_cy = foot + m.foot / 2;
    if palette.sheet == ShellSheetV1::Messages {
        surface.inside(
            ShellRect {
                h: foot - sheet.y,
                ..sheet
            },
            |surface| {
                draw_message_rows(
                    surface,
                    layout,
                    sheet,
                    palette,
                    snap.uptime_ms,
                    snap.boot_ms,
                );
            },
        );
    } else {
        surface.inside(
            ShellRect {
                h: foot - sheet.y,
                ..sheet
            },
            |surface| {
                draw_rows(surface, layout, snap, palette, look, has_sign);
            },
        );
    }

    hairline(surface, foot);
    let hints: &[(&str, &str)] = match palette.sheet {
        ShellSheetV1::Power { .. } => &[("↑↓", "選ぶ"), ("Enter", "決める"), ("Esc", "やめる")],
        ShellSheetV1::Messages => &[("↑↓", "送る"), ("Esc", "閉じる")],
        ShellSheetV1::Fix => &[("Enter", "送る"), ("Esc", "やめる")],
        _ => &[("↑↓", "選ぶ"), ("Enter", "開く"), ("Esc", "閉じる")],
    };
    let mut x = sheet.x + 18;
    for (key, what) in hints {
        let cap = widgets::key_cap_width(surface, key);
        widgets::key_cap(surface, x + cap, foot_cy, key);
        x += cap + 7;
        x += paint::text(
            surface,
            x,
            th.text_top(foot_cy, 12),
            th.text(12, th.ink_faint),
            what,
            120,
        ) + 18;
    }
    let below = match palette.sheet {
        ShellSheetV1::Commands => {
            let last = usize::from(palette.first) + palette.visible_rows(layout).end;
            usize::from(palette.total).saturating_sub(last)
        }
        ShellSheetV1::Messages => usize::from(palette.total)
            .saturating_sub(usize::from(palette.first) + messages_fitting(layout)),
        _ => 0,
    };
    if below > 0 {
        let _ = paint::text_right(
            surface,
            sheet.right() - 18,
            th.text_top(foot_cy, 12),
            th.text(12, th.ink_faint),
            format::text(format_args!("ほか {below} 件")).as_str(),
            120,
        );
    }
}

/// What is typed, with the sign of what the sheet is for.
fn draw_field(surface: &mut Surface<'_>, sheet: ShellRect, palette: &ShellPaletteV1, accent: Rgb) {
    let th = surface.th;
    let cy = sheet.y + DESK.field / 2;
    let (sign, invitation) = match palette.sheet {
        ShellSheetV1::Messages => (Icon::Bell, "知らせを絞り込む"),
        ShellSheetV1::Fix => (Icon::Messages, "どう直しますか（例: 1 秒あたりにして）"),
        _ => (Icon::Search, "アプリ・窓・設定を探す"),
    };
    widgets::icon(surface, sign, sheet.x + 30, cy, th.ink_soft);
    let x = sheet.x + 56;
    let w = sheet.w - 56 - 84;
    let top = th.text_top(cy, 19);
    let (query, preedit) = fitting_end(palette, &th, 19, w);
    let caret = if query.is_empty() && preedit.is_empty() {
        let _ = paint::text(
            surface,
            x + 5,
            top,
            th.text(19, th.ink_faint),
            invitation,
            w,
        );
        x
    } else {
        let style = th.text(19, th.ink);
        let typed = x + paint::text(surface, x, top, style, query, w);
        let end = typed + paint::text(surface, typed, top, style, preedit, x + w - typed);
        if end > typed {
            // What is still being composed has a line under it.
            let line = ShellRect {
                x: typed,
                y: cy + 14,
                w: end - typed,
                h: 2,
            };
            paint::fill_round_rect(surface, line, 1, accent, 255);
        }
        end + 1
    };
    let line = ShellRect {
        x: caret,
        y: cy - 12,
        w: 2,
        h: 24,
    };
    paint::fill_rect(surface, line, accent);
    if palette.sheet != ShellSheetV1::Fix && !palette.query().is_empty() {
        let _ = paint::text_right(
            surface,
            sheet.right() - 20,
            th.text_top(cy, 12),
            th.text(12, th.ink_faint),
            format::text(format_args!("{} 件", palette.total)).as_str(),
            64,
        );
    }
}

/// The entries in view.
fn draw_rows(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    palette: &ShellPaletteV1,
    look: Look,
    has_sign: &[bool; SHELL_PALETTE_ROWS],
) {
    let th = surface.th;
    let wash = |surface: &mut Surface<'_>, r: ShellRect, alpha: u8| {
        paint::fill_round_rect(surface, r, 11, look.edge, alpha);
    };
    // Under the words, so that it passes behind them on its way.
    if let Some(r) = chosen_rect(layout, palette) {
        let r = super::super::pointer::chosen_drawn(&snap.ui, r);
        wash(surface, r, look.wash);
        if th.outlined() {
            paint::stroke_round_rect(surface, r, 11, look.edge, 255);
        }
    }
    for (slot, at) in palette.visible_rows(layout).enumerate() {
        let Some(row) = palette.rows[at] else {
            continue;
        };
        let r = row_rect(layout, slot);
        let cy = r.y + r.h / 2;
        let chosen = at == usize::from(palette.selected);
        let touch = snap.ui.touch(ShellHitV1::PaletteRow(at as u8));
        if touch == Touch::Pressed || touch == Touch::Hover && !chosen {
            wash(surface, r, look.wash / 2);
        }
        let (kind, mark) = kind(row.action);
        let grave = row.action == ShellActionV1::ConfirmPower;
        if !has_sign[at] {
            let plate = sign_rect(r);
            paint::fill_round_rect(
                surface,
                plate,
                8,
                look.edge,
                look.edge_alpha.min(60) * 2 / 3,
            );
            let ink = if grave { look.grave } else { th.ink_soft };
            widgets::icon(surface, mark, plate.x + SIGN / 2, plate.y + SIGN / 2, ink);
        }
        let mut right = r.right() - 14;
        if chosen {
            right -= widgets::key_cap(surface, right, cy, "Enter") + 12;
        }
        right -= paint::text_right(
            surface,
            right,
            th.text_top(cy, 12),
            th.text(12, th.ink_faint),
            kind,
            110,
        ) + 14;
        let x = r.x + WORDS_AT;
        let ink = if grave { look.grave } else { th.ink };
        draw_title(
            surface,
            (x, cy),
            row.title(),
            found(row.title(), palette.query()),
            ink,
            right - x,
        );
    }
    if palette.total == 0 {
        let r = row_rect(layout, 0);
        let _ = paint::text(
            surface,
            r.x + 14,
            th.text_top(r.y + r.h / 2, 15),
            th.text(15, th.ink_faint),
            "合う項目はありません",
            r.w - 28,
        );
    }
}

/// The words of an entry; what was typed stands out in them.
fn draw_title(
    surface: &mut Surface<'_>,
    (x, cy): (i32, i32),
    title: &str,
    found: Option<core::ops::Range<usize>>,
    ink: Rgb,
    w: i32,
) {
    const SIZE: u16 = 15;
    let th = surface.th;
    let top = th.text_top(cy, SIZE);
    let Some(found) = found else {
        let _ = paint::text(surface, x, top, th.text(SIZE, ink), title, w);
        return;
    };
    let calm = th.text(SIZE, th.ink_soft);
    let mut at = x;
    for (words, style) in [
        (&title[..found.start], calm),
        (&title[found.clone()], th.text(SIZE, ink)),
        (&title[found.end..], calm),
    ] {
        if !words.is_empty() && at < x + w {
            at += paint::text(surface, at, top, style, words, x + w - at);
        }
    }
}
