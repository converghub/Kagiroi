//! command-menu（コマンドパレット）: Ctrl+P's sheet, as the shell draws it
//! (`palette.rs`): a field to type in, the entries that answer it, the
//! chosen one washed in the accent, and the keys at its foot. The work
//! area steps back and the sheet comes down from the top. Each letter
//! typed narrows the list: the entries that no longer answer fade where
//! they stood, those that stay move up into their new places, and the
//! count rolls. The chosen row slides from where it was drawn; Enter runs
//! it and the sheet goes back up.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TICKER_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Icon, Touch};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::dialog::veil;
use super::dropdown_menu::Slide;
use super::popover::{
    self, Side, draw_keys, float, key_rects, open_at, outside, sent, swing, swing_moving, swinging,
    ticker_ms,
};

/// What the palette offers in the sample, with the English words it is
/// found by too (`palette.rs` finds by both).
const ENTRIES: [(&str, &str); 8] = [
    ("表示: 部品の一覧", "parts view"),
    ("表示: 世代の履歴", "generations"),
    ("パッケージを入れる…", "package add"),
    ("世代を戻す…", "generation undo"),
    ("見た目を変える", "look theme"),
    ("端末を消す", "clear terminal"),
    ("知らせの一覧", "messages notices"),
    ("設定", "settings"),
];

/// What the sample types, a letter a press; and what does not answer.
const QUERY: &str = "gen";
const NOTHING: &str = "zz";

/// Rows the sheet shows at once.
const ROWS: usize = 4;

/// The entries that answer `query`, in order: every letter of it in the
/// title or its words.
fn answers(query: &str) -> ([usize; ENTRIES.len()], usize) {
    let mut out = [0; ENTRIES.len()];
    let mut n = 0;
    for (at, (title, words)) in ENTRIES.iter().enumerate() {
        if query.is_empty() || words.contains(query) || title.contains(query) {
            out[n] = at;
            n += 1;
        }
    }
    (out, n)
}

/// The query of the sample: `typed` letters of `QUERY`, or what answers
/// nothing.
fn query_of(typed: usize) -> &'static str {
    if typed > QUERY.len() {
        NOTHING
    } else {
        &QUERY[..typed]
    }
}

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 380), scaled(th, 246))
}

fn page(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: r.h - scaled(th, 30),
        ..r
    }
}

const FIELD_H: i32 = 42;
const ROW_H: i32 = 28;
const ROWS_PAD: i32 = 5;
const FOOT_H: i32 = 26;

fn sheet(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let p = page(th, r);
    let w = p.w - scaled(th, 36);
    ShellRect {
        x: p.x + (p.w - w) / 2,
        y: p.y + scaled(th, 12),
        w,
        h: scaled(th, FIELD_H + ROWS_PAD * 2 + FOOT_H) + scaled(th, ROW_H) * ROWS as i32,
    }
}

fn row_rect(th: &ShellThemeV1, s: ShellRect, at: f32) -> ShellRect {
    ShellRect {
        x: s.x + scaled(th, 6),
        y: s.y
            + scaled(th, FIELD_H + ROWS_PAD)
            + libm::roundf(scaled(th, ROW_H) as f32 * at) as i32,
        w: s.w - scaled(th, 12),
        h: scaled(th, ROW_H),
    }
}

fn opener(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let p = page(th, r);
    let w = widgets::button_width(th, "探して実行");
    let h = scaled(th, 26);
    ShellRect {
        x: p.right() - scaled(th, 12) - w,
        y: p.bottom() - scaled(th, 12) - h,
        w,
        h,
    }
}

/// The keys: the next letter, Backspace, the arrows, Enter, Esc.
fn keys(typed: usize) -> [&'static str; 6] {
    let next = match QUERY.as_bytes().get(typed) {
        Some(b'g') => "g",
        Some(b'e') => "e",
        Some(b'n') => "n",
        _ => "z",
    };
    [next, "⌫", "↑", "↓", "Enter", "Esc"]
}

fn keys_at(th: &ShellThemeV1, r: ShellRect, typed: usize) -> [ShellRect; 6] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        keys(typed),
    )
}

/// The sample's value: how many letters are typed (0..=4, 4 for what
/// answers nothing), the chosen row and what was run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    typed: usize,
    chosen: usize,
    ran: Option<usize>,
}

impl Value {
    const fn of(v: u16) -> Self {
        Self {
            typed: (v & 7) as usize,
            chosen: ((v >> 3) & 7) as usize,
            ran: if (v >> 6) & 15 == 15 || v == 0 {
                None
            } else {
                Some(((v >> 6) & 15) as usize)
            },
        }
    }

    const fn packed(self) -> u16 {
        0x8000
            | self.typed as u16
            | ((self.chosen as u16) << 3)
            | (match self.ran {
                Some(at) => at as u16,
                None => 15,
            } << 6)
    }
}

/// What the sample shows in `look`.
struct Shown {
    value: Value,
    /// Letters typed before the last change, and how long ago it changed.
    was_typed: usize,
    changed_ms: u64,
    slide: Slide,
    open: f32,
    opened: bool,
    ran_since: u64,
}

/// In a state's cell: the letters come one after another.
const TYPE_MS: u64 = 420;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let value = Value::of(look.value);
        let changed = if clock == 0 {
            REST
        } else {
            look.value_since_ms
        };
        let ran = matches!(look.state, ShellPartStateV1::Done);
        return Shown {
            value,
            was_typed: usize::from(look.was & 7),
            changed_ms: changed,
            slide: Slide {
                from: Slide::unpacked(look.was >> 3),
                to: Some(value.chosen),
                since_ms: changed,
            },
            open: open_at(look.spring, clock),
            opened: look.spring.to > 0.0,
            ran_since: if ran && clock != 0 {
                look.since_ms
            } else {
                REST
            },
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let base = Shown {
        value: Value {
            typed: 0,
            chosen: 0,
            ran: None,
        },
        was_typed: 0,
        changed_ms: REST,
        slide: Slide {
            from: None,
            to: Some(0),
            since_ms: REST,
        },
        open: 0.0,
        opened: false,
        ran_since: REST,
    };
    // The letters of the query come one after another.
    let typing = |upto: usize| {
        let typed = if since == REST {
            upto
        } else {
            ((since / TYPE_MS) as usize).min(upto)
        };
        let changed = if since == REST || typed == 0 {
            REST
        } else {
            since - typed as u64 * TYPE_MS
        };
        (typed, changed)
    };
    match look.state {
        ShellPartStateV1::Running => {
            let (typed, changed) = typing(QUERY.len());
            Shown {
                value: Value {
                    typed,
                    chosen: 0,
                    ran: None,
                },
                was_typed: typed.saturating_sub(1),
                changed_ms: changed,
                open: swing(look, true, 0),
                opened: true,
                ..base
            }
        }
        // It ran the chosen entry: the sheet goes up, a line says so.
        ShellPartStateV1::Done => Shown {
            value: Value {
                typed: QUERY.len(),
                chosen: 0,
                ran: Some(1),
            },
            was_typed: QUERY.len(),
            open: swing(look, false, 0),
            ran_since: since,
            ..base
        },
        // Nothing answers: the sheet says so, and Enter does nothing.
        ShellPartStateV1::Failed => Shown {
            value: Value {
                typed: QUERY.len() + 1,
                chosen: 0,
                ran: None,
            },
            was_typed: QUERY.len() + 1,
            open: 1.0,
            opened: true,
            ..base
        },
        _ => base,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        draw_inside(surface, super::popover::with_keys(&th, r, look), look)
    });
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let p = page(&th, r);
    widgets::card(surface, p);
    for (at, line) in ["kagi-sh › pkg gens", "43  ripgrep を入れた"]
        .iter()
        .enumerate()
    {
        let _ = paint::text(
            surface,
            p.x + scaled(&th, 12),
            p.y + scaled(&th, 12) + at as i32 * scaled(&th, 18),
            kit::digits(th.text(12, if at == 0 { th.ink } else { th.ink_soft })),
            line,
            p.w - scaled(&th, 24),
        );
    }
    let b = opener(&th, r);
    let (lit, pressed) = if look.trying && !s.opened {
        popover::touched(look, 0)
    } else {
        (0.0, false)
    };
    popover::small_button(
        surface,
        b,
        "探して実行",
        ButtonLevel::Normal,
        lit,
        pressed,
        true,
    );
    let _ = widgets::key_cap(surface, b.x - scaled(&th, 8), b.y + b.h / 2, "Ctrl+P");
    if let Some(ran) = s.value.ran {
        let cy = b.y + b.h / 2;
        let mut moment = *look;
        moment.since_ms = s.ran_since;
        let drawn = if s.ran_since == REST {
            1.0
        } else {
            kit::mark_drawn(&moment)
        };
        let words = super::super::super::format::text(format_args!(
            "{} を開きました",
            ENTRIES[ran].0.trim_start_matches("表示: ")
        ));
        popover::result_line(
            surface,
            ShellRect {
                x: p.x,
                y: cy - scaled(&th, 10),
                w: b.x - p.x - scaled(&th, 70),
                h: scaled(&th, 20),
            },
            p.x + scaled(&th, 12),
            cy,
            (words.as_str(), th.ink_soft),
            None,
            Some((kit::Mark::Check, drawn)),
            s.ran_since,
            th.card,
        );
    }
    // The keys.
    let live = look.trying && s.opened;
    let k = |i: u8| live.then_some(i);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &keys(s.value.typed),
        &keys_at(&th, r, s.value.typed),
        &[
            (s.value.typed <= QUERY.len()).then_some(0).filter(|_| live),
            k(1),
            k(2),
            k(3),
            k(4),
            k(5),
        ],
    );
    if s.open <= 0.0 {
        return;
    }
    veil(surface, p, s.open);
    let rect = sheet(&th, r);
    let accent = look.live;
    float(surface, rect, Side::Below, s.open, None, |surface, at| {
        draw_sheet(surface, at, &s, accent);
    });
}

fn draw_sheet(
    surface: &mut Surface<'_>,
    at: ShellRect,
    s: &Shown,
    accent: super::super::super::paint::Rgb,
) {
    let th = surface.th;
    let field_cy = at.y + scaled(&th, FIELD_H) / 2;
    widgets::icon(
        surface,
        Icon::Search,
        at.x + scaled(&th, 20),
        field_cy,
        th.ink_soft,
    );
    let text_x = at.x + scaled(&th, 38);
    let query = query_of(s.value.typed);
    let caret_x = if query.is_empty() {
        let _ = paint::text(
            surface,
            text_x,
            th.text_top(field_cy, 13),
            th.text(13, th.ink_faint),
            "打って探す。> で始めるとコマンドを実行",
            at.w - scaled(&th, 90),
        );
        text_x
    } else {
        text_x
            + paint::text(
                surface,
                text_x,
                th.text_top(field_cy, 13),
                th.text(13, th.ink),
                query,
                at.w - scaled(&th, 90),
            )
            + 1
    };
    paint::fill_rect(
        surface,
        ShellRect {
            x: caret_x,
            y: field_cy - scaled(&th, 8),
            w: 2,
            h: scaled(&th, 16),
        },
        accent,
    );
    let (now, n) = answers(query);
    let (before, n_before) = answers(query_of(s.was_typed));
    let changing = s.changed_ms != REST && s.changed_ms < MOVE_MS.max(ticker_ms(1));
    let t = if s.changed_ms == REST {
        1.0
    } else {
        ease_out(progress(s.changed_ms, MOVE_MS))
    };
    // The count, rolling.
    let count = kit::digits(th.text(11, th.ink_faint));
    kit::ticker(
        surface,
        at.right() - scaled(&th, 16),
        th.text_top(field_cy, 11),
        count,
        super::super::super::format::text(format_args!("{n_before}")).as_str(),
        super::super::super::format::text(format_args!("{n}")).as_str(),
        1,
        changing.then_some(s.changed_ms),
        TICKER_MS,
    );
    paint::blend_rect(
        surface,
        ShellRect {
            x: at.x + 1,
            y: at.y + scaled(&th, FIELD_H) - 1,
            w: at.w - 2,
            h: 1,
        },
        th.line,
        th.line_alpha.max(24),
    );
    // The rows: where each stood before the last letter, and where now.
    let rows_clip = ShellRect {
        x: at.x + 1,
        y: at.y + scaled(&th, FIELD_H),
        w: at.w - 2,
        h: scaled(&th, ROWS_PAD * 2) + scaled(&th, ROW_H) * ROWS as i32,
    };
    let chosen = s.value.chosen.min(n.saturating_sub(1));
    if n > 0 {
        let wash = s.slide.at().unwrap_or(chosen as f32);
        let wash = if t < 1.0 { chosen as f32 } else { wash };
        widgets::chosen_row(surface, row_rect(&th, at, wash), accent, Touch::Rest);
    }
    popover::clipped(surface, rows_clip, |surface| {
        for (place, entry) in now[..n].iter().enumerate() {
            let was_at = before[..n_before].iter().position(|e| e == entry);
            let y = match was_at {
                Some(w) if t < 1.0 => w as f32 + (place as f32 - w as f32) * t,
                _ => place as f32,
            };
            if y > ROWS as f32 {
                continue;
            }
            let strength = if was_at.is_none() { t } else { 1.0 };
            let lit = place == chosen;
            let row = row_rect(&th, at, y);
            let style_ink = if lit { th.ink } else { th.ink_soft };
            let ink = kit::faded(th.card, style_ink, strength);
            let _ = paint::text(
                surface,
                row.x + scaled(&th, 12),
                th.text_top(row.y + row.h / 2, 13),
                th.text(13, ink),
                ENTRIES[*entry].0,
                row.w - scaled(&th, 80),
            );
            if lit && t >= 1.0 {
                let _ = paint::text_right(
                    surface,
                    row.right() - scaled(&th, 12),
                    th.text_top(row.y + row.h / 2, 11),
                    th.text(11, th.ink_faint),
                    "Enter",
                    scaled(&th, 60),
                );
            }
        }
        // Those that no longer answer fade where they stood.
        for (place, entry) in before[..n_before].iter().enumerate() {
            if now[..n].contains(entry) || t >= 1.0 || place >= ROWS {
                continue;
            }
            let row = row_rect(&th, at, place as f32);
            let _ = paint::text(
                surface,
                row.x + scaled(&th, 12),
                th.text_top(row.y + row.h / 2, 13),
                th.text(13, kit::faded(th.card, th.ink_soft, 1.0 - t)),
                ENTRIES[*entry].0,
                row.w - scaled(&th, 80),
            );
        }
    });
    if n == 0 {
        let row = row_rect(&th, at, 0.0);
        let _ = paint::text(
            surface,
            row.x + scaled(&th, 12),
            th.text_top(row.y + row.h / 2, 13),
            th.text(13, th.ink_faint),
            "合う項目はありません",
            row.w - scaled(&th, 24),
        );
    }
    // The foot.
    let foot_cy = at.bottom() - scaled(&th, FOOT_H) / 2;
    paint::blend_rect(
        surface,
        ShellRect {
            x: at.x + 1,
            y: at.bottom() - scaled(&th, FOOT_H),
            w: at.w - 2,
            h: 1,
        },
        th.line,
        th.line_alpha.max(24),
    );
    let _ = paint::text(
        surface,
        at.x + scaled(&th, 16),
        th.text_top(foot_cy, 11),
        th.text(11, th.ink_faint),
        "↑↓ 選ぶ\u{3000}Enter 実行\u{3000}Esc 閉じる",
        at.w - scaled(&th, 32),
    );
    if n > ROWS {
        let more = super::super::super::format::text(format_args!("ほか {} 件", n - ROWS));
        let _ = paint::text_right(
            surface,
            at.right() - scaled(&th, 16),
            th.text_top(foot_cy, 11),
            th.text(11, th.ink_faint),
            more.as_str(),
            scaled(&th, 90),
        );
    }
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let changing = s.changed_ms != REST && s.changed_ms < MOVE_MS.max(ticker_ms(1));
    if look.trying {
        return swinging(look.spring, look.clock_ms)
            || changing
            || s.slide.moving()
            || (s.ran_since != REST && s.ran_since < kit::MARK_MS.max(MOVE_MS));
    }
    match look.state {
        ShellPartStateV1::Running => {
            swing_moving(look, true, 0)
                || look.within(QUERY.len() as u64 * TYPE_MS + MOVE_MS.max(ticker_ms(1)))
        }
        ShellPartStateV1::Done => {
            swing_moving(look, false, 0) || look.within(kit::MARK_MS.max(MOVE_MS))
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = tried.state;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    let s = shown(look);
    if !s.opened {
        out.push(opener(th, r));
        return out;
    }
    for k in keys_at(th, r, s.value.typed) {
        out.push(k);
    }
    out.push(outside(r));
    out
}

/// Where the wash stands now in a sample left as `tried`, in rows.
fn wash_now(tried: &ShellPartsTryV1, now_ms: u64) -> Option<f32> {
    let value = Value::of(tried.value);
    Slide {
        from: Slide::unpacked(tried.was >> 3),
        to: Some(value.chosen),
        since_ms: if tried.changed_ms == 0 {
            REST
        } else {
            now_ms.saturating_sub(tried.changed_ms)
        },
    }
    .at()
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = Value::of(tried.value);
    let spring = tried.spring();
    if tried.spring_to <= 0 {
        // Ctrl+P: the sheet comes down, empty.
        let next = Value {
            typed: 0,
            chosen: 0,
            ..value
        };
        return Some(
            ShellPartsTryV1 {
                value: next.packed(),
                was: 0,
                changed_ms: 0,
                ..tried.going(ShellPartStateV1::Running, now_ms)
            }
            .with_spring(sent(spring, true, now_ms)),
        );
    }
    let (_, n) = answers(query_of(value.typed));
    // `was` keeps the letters typed before (bits 0..3) and where the wash
    // was drawn (from bit 3 on).
    let changed = |next: Value, keep_wash: bool| {
        let wash = if keep_wash {
            wash_now(tried, now_ms)
        } else {
            None
        };
        ShellPartsTryV1 {
            value: next.packed(),
            was: (value.typed as u16 & 7) | (Slide::packed(wash) << 3),
            changed_ms: now_ms,
            ..*tried
        }
    };
    let shut = |state| {
        ShellPartsTryV1 {
            state,
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms,
            ..*tried
        }
        .with_spring(sent(spring, false, now_ms))
    };
    Some(match control {
        // A letter: the list narrows, the first answer is chosen.
        0 if value.typed <= QUERY.len() => changed(
            Value {
                typed: value.typed + 1,
                chosen: 0,
                ..value
            },
            false,
        ),
        1 if value.typed > 0 => changed(
            Value {
                typed: if value.typed > QUERY.len() {
                    QUERY.len()
                } else {
                    value.typed - 1
                },
                chosen: 0,
                ..value
            },
            false,
        ),
        2 | 3 if n > 0 => {
            let by = if control == 2 { n - 1 } else { 1 };
            let chosen = (value.chosen + by) % n.min(ROWS);
            let mut next = changed(Value { chosen, ..value }, true);
            // The letters did not change.
            next.was = (value.typed as u16 & 7) | (next.was & !7);
            next
        }
        4 if n > 0 => {
            let (list, _) = answers(query_of(value.typed));
            let ran = list[value.chosen.min(n - 1)];
            let mut out = shut(ShellPartStateV1::Done);
            out.value = Value {
                ran: Some(ran),
                ..value
            }
            .packed();
            out
        }
        5 | 6 => shut(ShellPartStateV1::Idle),
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "command-menu",
    group: ShellPartGroupV1::Overlay,
    name: "コマンドパレット",
    role: "Ctrl+P で上から下りてくる、探して実行する面。一文字ごとに一覧が絞られ、合わなくなった行はその場で薄れ、残る行は新しい位置へ動き、件数が回る。Enter で実行して閉じる",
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
    play_ms: QUERY.len() as u64 * TYPE_MS + 1_000,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
