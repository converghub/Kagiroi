//! context-menu（右クリックの一覧）: what can be done with the thing that
//! was pressed — a tab, or the text chosen in the terminal — opened where
//! it was pressed. Its corner stands at the pointer and it opens toward
//! the room there: by the right edge it opens to the left, near the
//! bottom it opens upward. The rows are the shell's menu's (`menu.rs`):
//! what cannot be done now stays in its place, faint, and the keys pass
//! over it; once text was copied, pasting can be chosen.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::dropdown_menu::{Item, Slide, draw_menu, enabled_rows, menu_size, moved, row_rect};
use super::popover::{
    self, Side, draw_keys, float, key_rects, open_at, outside, sent, swing, swing_moving, swinging,
};

/// Where a menu `w` x `h` opened by a press at `at` goes inside `room`:
/// its corner at the pointer, on the side of it that has room, along each
/// way (`menu.rs`'s `place`). Returns it and whether it opened upward.
pub(in super::super) fn at_pointer(
    at: (i32, i32),
    (w, h): (i32, i32),
    room: ShellRect,
) -> (ShellRect, bool) {
    let along = |at: i32, len: i32, lo: i32, hi: i32| {
        let start = if at + len <= hi { at } else { at - len };
        (start.clamp(lo, (hi - len).max(lo)), at + len > hi)
    };
    let (x, _) = along(at.0, w, room.x, room.right());
    let (y, up) = along(at.1, h, room.y, room.bottom());
    (ShellRect { x, y, w, h }, up)
}

// ---- the sample: a window's tabs and its terminal -------------------------------

/// What can be pressed: a tab, or the chosen text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    /// The first terminal's tab.
    Terminal,
    /// The tab of a window behind its tab: the memo.
    Memo,
    /// Text chosen in the terminal.
    Chosen,
}

const TARGETS: [Target; 3] = [Target::Terminal, Target::Memo, Target::Chosen];

impl Target {
    const fn of(n: u16) -> Option<Self> {
        match n {
            1 => Some(Self::Terminal),
            2 => Some(Self::Memo),
            3 => Some(Self::Chosen),
            _ => None,
        }
    }

    const fn n(self) -> u16 {
        match self {
            Self::Terminal => 1,
            Self::Memo => 2,
            Self::Chosen => 3,
        }
    }

    /// The menu's rows, as the shell's menu has them for this target.
    fn items(self, clipboard: bool) -> [Option<Item<'static>>; 5] {
        let off = |label| Item {
            enabled: false,
            ..Item::new(label)
        };
        match self {
            Self::Terminal => [
                Some(Item::new("新しい端末")),
                Some(Item::new("作業領域を一枚に")),
                None,
                None,
                None,
            ],
            Self::Memo => [
                Some(Item::new("表示する")),
                Some(Item::new("右に分ける")),
                Some(off("移動・大きさの変更")),
                Some(off("最小化")),
                Some(Item {
                    key: Some("Alt+F4"),
                    parted: true,
                    ..Item::new("閉じる")
                }),
            ],
            Self::Chosen => [
                Some(Item {
                    key: Some("Ctrl+C"),
                    ..Item::new("写す")
                }),
                Some(Item {
                    key: Some("Ctrl+V"),
                    enabled: clipboard,
                    ..Item::new("貼り付ける")
                }),
                Some(Item {
                    parted: true,
                    ..Item::new("新しい端末")
                }),
                None,
                None,
            ],
        }
    }

    /// What a choice of row `at` comes to, and whether it went well.
    const fn outcome(self, at: usize) -> (&'static str, bool) {
        match (self, at) {
            (Self::Terminal, 0) | (Self::Chosen, 2) => ("新しい端末を開きました", true),
            (Self::Terminal, _) => ("作業領域を一枚にしました", true),
            (Self::Memo, 0) => ("メモを前に出しました", true),
            (Self::Memo, 1) => ("メモを右に分けました", true),
            (Self::Memo, _) => ("閉じられません。メモが保存されていません", false),
            (Self::Chosen, 0) => ("pkg gens を写しました", true),
            (Self::Chosen, _) => ("pkg gens を貼り付けました", true),
        }
    }
}

/// The rows of `target`'s menu that exist.
fn rows_of(target: Target, clipboard: bool) -> ([Item<'static>; 5], usize) {
    let all = target.items(clipboard);
    let mut out = [Item::new(""); 5];
    let mut n = 0;
    for item in all.into_iter().flatten() {
        out[n] = item;
        n += 1;
    }
    (out, n)
}

/// The sample's value: the target whose menu is open, the row the keys are
/// on, the row last chosen and on what, and whether text was copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    target: Option<Target>,
    active: Option<usize>,
    chosen: Option<(Target, usize)>,
    clipboard: bool,
}

impl Value {
    fn of(v: u16) -> Self {
        let nib = |n: u16| (n != 15).then_some(n as usize);
        if v == 0 {
            return Self {
                target: None,
                active: None,
                chosen: None,
                clipboard: false,
            };
        }
        let on = Target::of((v >> 11) & 3);
        Self {
            target: Target::of(v & 3),
            active: nib((v >> 2) & 0xF),
            chosen: on.zip(nib((v >> 6) & 0xF)),
            clipboard: (v >> 10) & 1 == 1,
        }
    }

    fn packed(self) -> u16 {
        let nib = |n: Option<usize>| n.map_or(15, |n| n as u16);
        0x8000
            | self.target.map_or(0, Target::n)
            | (nib(self.active) << 2)
            | (nib(self.chosen.map(|(_, at)| at)) << 6)
            | (u16::from(self.clipboard) << 10)
            | (self.chosen.map_or(0, |(t, _)| t.n()) << 11)
    }
}

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 372), scaled(th, 238))
}

/// The window: its tabs and its terminal; the keys go under it.
fn window(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: r.h - scaled(th, 30),
        ..r
    }
}

const TAB_NAMES: [&str; 3] = ["端末", "wayland probe", "メモ"];

/// Where the tabs stand: the first two from the left, the memo's at the
/// right end.
fn tab_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let w = window(th, r);
    let h = scaled(th, 26);
    let y = w.y + scaled(th, 5);
    let width = |name: &str| paint::measure(name, th.text(12, [0; 3])) + scaled(th, 24);
    let first = ShellRect {
        x: w.x + scaled(th, 6),
        y,
        w: width(TAB_NAMES[0]),
        h,
    };
    match at {
        0 => first,
        1 => ShellRect {
            x: first.right() + scaled(th, 4),
            w: width(TAB_NAMES[1]),
            ..first
        },
        _ => {
            let tw = width(TAB_NAMES[2]);
            ShellRect {
                x: w.right() - scaled(th, 6) - tw,
                w: tw,
                ..first
            }
        }
    }
}

/// The terminal's lines, and the chosen text on the last but one.
const LINES: [&str; 4] = [
    "kagi-sh › pkg list",
    "ripgrep 14.1.1    claude-code 2.1.332",
    "43  ripgrep を入れた",
    "kagi-sh › pkg gens",
];

fn line_y(th: &ShellThemeV1, r: ShellRect, at: usize) -> i32 {
    window(th, r).y + scaled(th, 48) + at as i32 * scaled(th, 20)
}

/// The chosen text: "pkg gens" on the last line, low in the window.
fn chosen_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let style = kit::digits(th.text(12, [0; 3]));
    let x0 = window(th, r).x + scaled(th, 12) + paint::measure("kagi-sh › ", style);
    let y = line_y(th, r, 3);
    ShellRect {
        x: x0 - 2,
        y: y - 1,
        w: paint::measure("pkg gens", style) + 4,
        h: kit::line_h(style) + 2,
    }
}

/// Where target `target` is pressed: the middle of a tab's lower half, or
/// the end of the chosen text.
fn target_rect(th: &ShellThemeV1, r: ShellRect, target: Target) -> ShellRect {
    match target {
        Target::Terminal => tab_rect(th, r, 0),
        Target::Memo => tab_rect(th, r, 2),
        Target::Chosen => chosen_rect(th, r),
    }
}

fn press_point(th: &ShellThemeV1, r: ShellRect, target: Target) -> (i32, i32) {
    let t = target_rect(th, r, target);
    match target {
        Target::Chosen => (t.right() - scaled(th, 6), t.bottom() + scaled(th, 2)),
        _ => (t.x + t.w * 2 / 3, t.bottom() - scaled(th, 4)),
    }
}

fn menu_rect(
    th: &ShellThemeV1,
    r: ShellRect,
    target: Target,
    clipboard: bool,
) -> (ShellRect, bool) {
    let (rows, n) = rows_of(target, clipboard);
    at_pointer(
        press_point(th, r, target),
        menu_size(th, &rows[..n]),
        window(th, r),
    )
}

const KEYS: [&str; 4] = ["↑", "↓", "Enter", "Esc"];

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 4] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// What the sample shows in `look`.
struct Shown {
    value: Value,
    open: f32,
    opened: bool,
    slide: Slide,
    result_since: u64,
    /// The target the pointer is on or presses, in a state's cell.
    touched: Option<(Target, Touch)>,
}

/// In a state's cell: when the wash moves to the chosen row, and when the
/// keys step down in the open menu.
const CHOICE_MS: u64 = 260;
const STEP_MS: u64 = 640;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let value = Value::of(look.value);
        let chose = matches!(
            look.state,
            ShellPartStateV1::Done | ShellPartStateV1::Failed
        );
        return Shown {
            value,
            open: open_at(look.spring, clock),
            opened: look.spring.to > 0.0,
            slide: Slide {
                from: Slide::unpacked(look.was),
                to: value.active,
                since_ms: if clock == 0 {
                    REST
                } else {
                    look.value_since_ms
                },
            },
            result_since: if chose && clock != 0 {
                look.since_ms
            } else {
                REST
            },
            touched: None,
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let base = Shown {
        value: Value::of(0),
        open: 0.0,
        opened: false,
        slide: Slide {
            from: None,
            to: None,
            since_ms: REST,
        },
        result_since: REST,
        touched: None,
    };
    let on_text = |target, active| Value {
        target: Some(target),
        active,
        ..Value::of(0)
    };
    let chose = |target: Target, row: usize| {
        let landed = since == REST || since >= CHOICE_MS + TOUCH_MS;
        Shown {
            value: Value {
                chosen: landed.then_some((target, row)),
                clipboard: target == Target::Chosen && landed,
                ..on_text(target, Some(row))
            },
            open: swing(look, false, CHOICE_MS + TOUCH_MS),
            slide: Slide {
                from: Some(0.0),
                to: Some(row),
                since_ms: if since == REST {
                    REST
                } else {
                    since.saturating_sub(CHOICE_MS)
                },
            },
            result_since: if since == REST {
                REST
            } else {
                since.saturating_sub(CHOICE_MS + TOUCH_MS)
            },
            ..base
        }
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            touched: Some((Target::Chosen, Touch::Hover)),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            touched: Some((Target::Chosen, Touch::Pressed)),
            ..base
        },
        // The memo's tab by the right edge: the menu opens to the left,
        // and the keys pass over the rows that cannot be chosen.
        ShellPartStateV1::Running => {
            let stepped = since == REST || since >= STEP_MS;
            Shown {
                value: on_text(Target::Memo, Some(if stepped { 1 } else { 0 })),
                open: swing(look, true, 0),
                opened: true,
                slide: Slide {
                    from: Some(0.0),
                    to: Some(if stepped { 1 } else { 0 }),
                    since_ms: if since == REST {
                        REST
                    } else {
                        since.saturating_sub(STEP_MS)
                    },
                },
                ..base
            }
        }
        // Copying the chosen text: near the bottom the menu opens upward.
        ShellPartStateV1::Done => chose(Target::Chosen, 0),
        ShellPartStateV1::Failed => chose(Target::Memo, 4),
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
    let w = window(&th, r);
    widgets::card(surface, w);
    // The tabs. The memo's window is behind its tab: its name is faint.
    let open_on = if s.opened { s.value.target } else { None };
    for (at, name) in TAB_NAMES.iter().enumerate() {
        let t = tab_rect(&th, r, at);
        let target = match at {
            0 => Some(Target::Terminal),
            2 => Some(Target::Memo),
            _ => None,
        };
        let touch = touch_of(look, &s, target);
        let pressed_on = target.is_some() && target == open_on;
        if pressed_on || touch != Touch::Rest {
            paint::fill_round_rect(
                surface,
                t,
                scaled(&th, 6),
                th.line,
                if pressed_on {
                    Touch::Pressed.wash()
                } else {
                    touch.wash()
                },
            );
        }
        let ink = match at {
            0 => th.ink,
            2 => th.ink_faint,
            _ => th.ink_soft,
        };
        let _ = paint::text(
            surface,
            t.x + scaled(&th, 12),
            th.text_top(t.y + t.h / 2, 12),
            th.text(12, ink),
            name,
            t.w - scaled(&th, 16),
        );
        if at == 0 {
            paint::fill_rect(
                surface,
                ShellRect {
                    x: t.x + scaled(&th, 10),
                    y: t.bottom() - 2,
                    w: t.w - scaled(&th, 20),
                    h: 2,
                },
                look.live,
            );
        }
    }
    // The terminal, with the chosen text.
    let chosen = chosen_rect(&th, r);
    let touch = touch_of(look, &s, Some(Target::Chosen));
    let held = open_on == Some(Target::Chosen);
    paint::fill_rect(surface, chosen, kit::faded(th.card, look.live, 0.28));
    if held || touch != Touch::Rest {
        paint::stroke_round_rect(
            surface,
            kit::grown(chosen, 1),
            3,
            look.live,
            if held || touch == Touch::Pressed {
                200
            } else {
                120
            },
        );
    }
    for (at, line) in LINES.iter().enumerate() {
        let _ = paint::text(
            surface,
            w.x + scaled(&th, 12),
            line_y(&th, r, at),
            kit::digits(th.text(
                12,
                if at == 1 || at == 2 {
                    th.ink_soft
                } else {
                    th.ink
                },
            )),
            line,
            w.w - scaled(&th, 24),
        );
    }
    // What came of the last choice, at the window's foot.
    let foot_cy = w.bottom() - scaled(&th, 16);
    if let Some((target, row)) = s.value.chosen {
        let (words, ok) = target.outcome(row);
        let mut moment = *look;
        moment.since_ms = s.result_since;
        let drawn = if s.result_since == REST {
            1.0
        } else {
            kit::mark_drawn(&moment)
        };
        popover::result_line(
            surface,
            ShellRect {
                x: w.x,
                y: foot_cy - scaled(&th, 10),
                w: w.w,
                h: scaled(&th, 20),
            },
            w.x + scaled(&th, 12),
            foot_cy,
            (words, if ok { th.ink_soft } else { th.attention }),
            None,
            Some((
                if ok {
                    kit::Mark::Check
                } else {
                    kit::Mark::Cross
                },
                drawn,
            )),
            s.result_since,
            th.card,
        );
    } else if !look.trying || !s.opened {
        let _ = paint::text(
            surface,
            w.x + scaled(&th, 12),
            th.text_top(foot_cy, 11),
            th.text(11, th.ink_faint),
            "タブか選んだ文字を押すと、その場に一覧が開きます",
            w.w - scaled(&th, 24),
        );
    }
    // The keys.
    let live = look.trying && s.opened;
    let n = s.value.target.map_or(0, |t| {
        let (rows, n) = rows_of(t, s.value.clipboard);
        enabled_rows(&rows[..n]).count()
    }) as u8;
    let k = |i: u8| live.then_some(n + i);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[k(0), k(1), k(2), k(3)],
    );
    // The menu.
    let Some(target) = s.value.target else {
        return;
    };
    if s.open <= 0.0 {
        return;
    }
    // Pasting can be chosen once something was copied, from the next
    // opening on.
    let clipboard = s.value.clipboard && s.value.chosen != Some((Target::Chosen, 0))
        || s.value.clipboard && look.trying && s.opened;
    let (rows, n) = rows_of(target, clipboard);
    let (rect, up) = menu_rect(&th, r, target, clipboard);
    let side = if up { Side::Above } else { Side::Below };
    let wash = s.slide.at();
    let accent = look.live;
    let enabled: [Option<usize>; 5] = {
        let mut out = [None; 5];
        for (k, at) in enabled_rows(&rows[..n]).enumerate() {
            out[k] = Some(at);
        }
        out
    };
    float(surface, rect, side, s.open, None, |surface, at| {
        draw_menu(surface, at, &rows[..n], wash, accent, |row| {
            if !live {
                return Touch::Rest;
            }
            enabled
                .iter()
                .position(|e| *e == Some(row))
                .map_or(Touch::Rest, |k| look.touch_of(k as u8))
        });
    });
}

/// How the pointer touches `target` in `look`.
fn touch_of(look: &PartLook, s: &Shown, target: Option<Target>) -> Touch {
    let Some(target) = target else {
        return Touch::Rest;
    };
    if look.trying {
        if s.opened {
            return Touch::Rest;
        }
        let at = TARGETS.iter().position(|t| *t == target).unwrap_or(0);
        return look.touch_of(at as u8);
    }
    match s.touched {
        Some((on, touch)) if on == target => touch,
        _ => Touch::Rest,
    }
}

fn moving(look: &PartLook) -> bool {
    let done_ms = kit::MARK_MS.max(MOVE_MS);
    if look.trying {
        let s = shown(look);
        return swinging(look.spring, look.clock_ms)
            || s.slide.moving()
            || (s.result_since != REST && s.result_since < done_ms);
    }
    match look.state {
        ShellPartStateV1::Running => swing_moving(look, true, 0) || look.within(STEP_MS + TOUCH_MS),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            swing_moving(look, false, CHOICE_MS + TOUCH_MS)
                || look.within(CHOICE_MS + TOUCH_MS + done_ms)
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = tried.state;
    look
}

/// What a control of the open menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    Row(usize),
    Up,
    Down,
    Enter,
    Esc,
    Outside,
}

fn open_list(value: Value) -> ([Open; 8], usize) {
    let mut out = [Open::Outside; 8];
    let mut n = 0;
    if let Some(target) = value.target {
        let (rows, count) = rows_of(target, value.clipboard);
        for at in enabled_rows(&rows[..count]) {
            out[n] = Open::Row(at);
            n += 1;
        }
    }
    for key in [Open::Up, Open::Down, Open::Enter, Open::Esc, Open::Outside] {
        out[n] = key;
        n += 1;
    }
    (out, n)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let s = shown(look);
    if !look.trying || !s.opened {
        for target in TARGETS {
            out.push(target_rect(th, r, target));
        }
        return out;
    }
    let Some(target) = s.value.target else {
        return out;
    };
    let (rows, n) = rows_of(target, s.value.clipboard);
    let (rect, _) = menu_rect(th, r, target, s.value.clipboard);
    let keys = keys_at(th, r);
    let (list, count) = open_list(s.value);
    for control in &list[..count] {
        out.push(match control {
            Open::Row(at) => row_rect(th, rect, &rows[..n], *at),
            Open::Up => keys[0],
            Open::Down => keys[1],
            Open::Enter => keys[2],
            Open::Esc => keys[3],
            Open::Outside => outside(r),
        });
    }
    out
}

fn wash_now(tried: &ShellPartsTryV1, now_ms: u64) -> Option<f32> {
    Slide {
        from: Slide::unpacked(tried.was),
        to: Value::of(tried.value).active,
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
        // A target pressed: its menu opens there, the keys on its first row.
        let target = *TARGETS.get(usize::from(control))?;
        let (rows, n) = rows_of(target, value.clipboard);
        let next = Value {
            target: Some(target),
            active: moved(&rows[..n], None, 1),
            ..value
        };
        return Some(
            ShellPartsTryV1 {
                value: next.packed(),
                was: 0,
                changed_ms: now_ms,
                ..tried.going(ShellPartStateV1::Running, now_ms)
            }
            .with_spring(sent(spring, true, now_ms)),
        );
    }
    let target = value.target?;
    let (rows, n) = rows_of(target, value.clipboard);
    let (list, count) = open_list(value);
    let did = *list[..count].get(usize::from(control))?;
    let slide_to = |active: Option<usize>| ShellPartsTryV1 {
        value: Value { active, ..value }.packed(),
        was: Slide::packed(wash_now(tried, now_ms)),
        changed_ms: now_ms,
        ..*tried
    };
    let choose = |at: usize| {
        let next = slide_to(Some(at));
        let (_, ok) = target.outcome(at);
        let v = Value {
            chosen: Some((target, at)),
            clipboard: value.clipboard || (target == Target::Chosen && at == 0),
            ..Value::of(next.value)
        };
        ShellPartsTryV1 {
            value: v.packed(),
            state: if ok {
                ShellPartStateV1::Done
            } else {
                ShellPartStateV1::Failed
            },
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms + TOUCH_MS,
            ..next
        }
        .with_spring(sent(spring, false, now_ms + TOUCH_MS))
    };
    Some(match did {
        Open::Row(at) => choose(at),
        Open::Up | Open::Down => slide_to(moved(
            &rows[..n],
            value.active,
            if did == Open::Up { -1 } else { 1 },
        )),
        Open::Enter => choose(value.active?),
        Open::Esc | Open::Outside => ShellPartsTryV1 {
            state: ShellPartStateV1::Idle,
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms,
            ..*tried
        }
        .with_spring(sent(spring, false, now_ms)),
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "context-menu",
    group: ShellPartGroupV1::Overlay,
    name: "右クリックの一覧",
    role: "タブや端末で選んだ文字への操作を、押した場所に開く。右の端では左へ、下の端では上へ開く。今できない行は薄く残し、キーは飛ばす",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 1_500,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
