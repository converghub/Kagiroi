//! grid-background（格子の地）, read as the ground of a diagram: fine
//! lines and every fourth one stronger, under the boxes of a diagram.
//! While the diagram is laid out the lines come out from its middle and
//! the boxes after them; the pointer shows the lines it stands on. The
//! sample to try takes where the pointer presses (or the next place, by
//! the keys) and puts a mark there on the grid.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// The diagram on the grid: two boxes, by their place in cells, and their
/// names (sample data).
const BOXES: [(i32, i32, &str); 2] = [(2, 2, "kernel"), (13, 6, "IOOS")];
const BOX_CELLS: (i32, i32) = (5, 2);
/// How far apart the lines are, at the look's normal text size.
const CELL: i32 = 12;
/// Every this many lines one is stronger.
const MAJOR: i32 = 4;
/// Where the pointer stands in the state that shows it, in cells.
const POINTED: (i32, i32) = (10, 5);

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 132))
}

/// The grid inside `r`: where its first line is and how far apart.
fn grid(th: &ShellThemeV1, r: ShellRect) -> (i32, i32, i32) {
    let cell = scaled(th, CELL);
    let pad = (r.w % cell) / 2;
    (r.x + pad.max(1), r.y + (r.h % cell) / 2, cell)
}

fn draw_lines(surface: &mut Surface<'_>, r: ShellRect, shown: f32, ink: Rgb) {
    let th = surface.th;
    let (x0, y0, cell) = grid(&th, r);
    let (cx, cy) = ((r.x + r.w / 2) as f32, (r.y + r.h / 2) as f32);
    let reach = (r.w.max(r.h) as f32 / 2.0) * shown;
    let base = if th.dark() { 16.0 } else { 22.0 };
    let mut k = 0;
    let mut x = x0;
    while x < r.right() {
        if (x as f32 - cx).abs() <= reach {
            let a = if k % MAJOR == 0 { base * 2.2 } else { base };
            paint::blend_rect(
                surface,
                ShellRect {
                    x,
                    y: r.y,
                    w: 1,
                    h: r.h,
                },
                ink,
                a as u8,
            );
        }
        x += cell;
        k += 1;
    }
    k = 0;
    let mut y = y0;
    while y < r.bottom() {
        if (y as f32 - cy).abs() <= reach {
            let a = if k % MAJOR == 0 { base * 2.2 } else { base };
            paint::blend_rect(
                surface,
                ShellRect {
                    x: r.x,
                    y,
                    w: r.w,
                    h: 1,
                },
                ink,
                a as u8,
            );
        }
        y += cell;
        k += 1;
    }
}

fn draw_boxes(surface: &mut Surface<'_>, r: ShellRect, strength: f32) {
    let th = surface.th;
    if strength <= 0.0 {
        return;
    }
    let (x0, y0, cell) = grid(&th, r);
    let rect = |(cx, cy): (i32, i32)| ShellRect {
        x: x0 + cx * cell,
        y: y0 + cy * cell,
        w: BOX_CELLS.0 * cell,
        h: BOX_CELLS.1 * cell,
    };
    let a = rect((BOXES[0].0, BOXES[0].1));
    let b = rect((BOXES[1].0, BOXES[1].1));
    // The line between them, along the grid.
    let ink = kit::faded(th.card, th.ink_soft, strength);
    let mid_x = (a.right() + b.x) / 2;
    let ay = (a.y + a.h / 2) as f32;
    let by = (b.y + b.h / 2) as f32;
    paint::line(
        surface,
        (a.right() as f32, ay),
        (mid_x as f32, ay),
        1.2,
        ink,
        255,
    );
    paint::line(
        surface,
        (mid_x as f32, ay),
        (mid_x as f32, by),
        1.2,
        ink,
        255,
    );
    paint::line(surface, (mid_x as f32, by), (b.x as f32, by), 1.2, ink, 255);
    for (rect, (_, _, name)) in [(a, BOXES[0]), (b, BOXES[1])] {
        paint::fill_round_rect(
            surface,
            rect,
            scaled(&th, 4),
            th.card,
            (255.0 * strength) as u8,
        );
        paint::stroke_round_rect(
            surface,
            rect,
            scaled(&th, 4),
            th.line,
            (th.line_alpha.max(40) as f32 * 2.0 * strength) as u8,
        );
        let style = th.text(11, kit::faded(th.card, th.ink, strength));
        let w = paint::measure(name, style);
        let _ = kit::text_in(
            surface,
            rect,
            rect.x + (rect.w - w) / 2,
            th.text_top(rect.y + rect.h / 2, 11),
            style,
            name,
        );
    }
}

/// The lines through the intersection at `at` (in pixels of the surface)
/// lit `strength`, and a dot where they cross.
fn draw_cross(surface: &mut Surface<'_>, r: ShellRect, at: (i32, i32), strength: f32, live: Rgb) {
    if strength <= 0.0 {
        return;
    }
    let a = (60.0 * strength) as u8;
    paint::blend_rect(
        surface,
        ShellRect {
            x: at.0,
            y: r.y,
            w: 1,
            h: r.h,
        },
        live,
        a,
    );
    paint::blend_rect(
        surface,
        ShellRect {
            x: r.x,
            y: at.1,
            w: r.w,
            h: 1,
        },
        live,
        a,
    );
    paint::fill_circle(
        surface,
        at.0 as f32 + 0.5,
        at.1 as f32 + 0.5,
        2.5,
        live,
        (230.0 * strength) as u8,
    );
}

/// The intersection nearest to (`x`, `y`) inside `r`.
fn snapped(th: &ShellThemeV1, r: ShellRect, (x, y): (i32, i32)) -> (i32, i32) {
    let (x0, y0, cell) = grid(th, r);
    let near = |v: i32, o: i32, lo: i32, hi: i32| {
        let k = libm::floorf((v - o) as f32 / cell as f32 + 0.5) as i32;
        (o + k * cell).clamp(lo, hi - 1)
    };
    (near(x, x0, r.x, r.right()), near(y, y0, r.y, r.bottom()))
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let laying = look.state == ShellPartStateV1::Running;
    let lines = if laying {
        look.out(0, SHOW_MS * 2)
    } else {
        1.0
    };
    draw_lines(surface, r, lines, th.line);
    let boxes = if laying {
        look.out(SHOW_MS, SHOW_MS)
    } else {
        1.0
    };
    draw_boxes(surface, r, boxes);
    if look.state == ShellPartStateV1::Hover {
        let (x0, y0, cell) = grid(&th, r);
        let at = (x0 + POINTED.0 * cell, y0 + POINTED.1 * cell);
        draw_cross(surface, r, at, look.out(0, TOUCH_MS), look.live);
    }
}

// ---- the sample to try: put a mark where the pointer presses -----------------------

/// The sample's value: 0 for no mark; with `POINTED_BIT`, where the pointer
/// was let go in 2-pixel steps (7 bits each); with `STEP_BIT`, how many
/// times the keys moved the mark on from the middle.
const POINTED_BIT: u16 = 0x4000;
const STEP_BIT: u16 = 0x2000;

/// Where the mark of `value` stands, in pixels of the surface, if any.
fn mark_at(th: &ShellThemeV1, r: ShellRect, value: u16) -> Option<(i32, i32)> {
    if value & POINTED_BIT != 0 {
        let (x, y) = (
            i32::from(value & 0x7F) * 2,
            i32::from((value >> 7) & 0x7F) * 2,
        );
        return Some(snapped(th, r, (r.x + x, r.y + y)));
    }
    if value & STEP_BIT != 0 {
        let (x0, y0, cell) = grid(th, r);
        let cols = ((r.right() - x0) / cell).max(1);
        let step = i32::from(value & 0x1FFF);
        let start = cols / 2 + (r.bottom() - y0) / cell / 2 * cols;
        let at = (start + step) % (cols * ((r.bottom() - y0) / cell).max(1));
        return Some((x0 + at % cols * cell, y0 + at / cols * cell));
    }
    None
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    draw_lines(surface, r, 1.0, th.line);
    draw_boxes(surface, r, 1.0);
    // The lines the pointer stands on.
    if let Some((px, py)) = look.pointer {
        let at = snapped(&th, r, (r.x + px, r.y + py));
        draw_cross(surface, r, at, 0.6, look.live);
    }
    // The mark, moving from where it was.
    let now = mark_at(&th, r, look.value);
    let was = mark_at(&th, r, look.was);
    if let Some(now) = now {
        let t = ease_out(look.value_eased(0, MOVE_MS));
        let (x, y) = match was {
            Some(was) => (
                was.0 as f32 + (now.0 - was.0) as f32 * t,
                was.1 as f32 + (now.1 - was.1) as f32 * t,
            ),
            None => (now.0 as f32, now.1 as f32),
        };
        let grow = if was.is_none() { t } else { 1.0 };
        paint::fill_circle(surface, x + 0.5, y + 0.5, 4.5 * grow, look.live, 255);
        paint::ring(surface, x + 0.5, y + 0.5, 7.0 * grow, 1.2, look.live, 120);
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        paint::fill_round_rect(surface, r, scaled(&th, 8), th.card, 255);
        if look.trying {
            draw_try(surface, r, look);
        } else {
            draw_state(surface, r, look);
        }
        paint::stroke_round_rect(surface, r, scaled(&th, 8), th.line, th.line_alpha.max(24));
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Running => look.within(SHOW_MS * 2),
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        _ => false,
    }
}

fn controls(_th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        out.push(r);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if control != 0 {
        return None;
    }
    let value = match tried.pointer_up {
        Some((x, y)) => {
            let step = |v: i16| (v.max(0) as u16 / 2).min(0x7F);
            POINTED_BIT | step(x) | (step(y) << 7)
        }
        // The keys move the mark on a place at a time.
        None if tried.value & STEP_BIT != 0 => STEP_BIT | ((tried.value + 1) & 0x1FFF),
        None => STEP_BIT,
    };
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "grid-background",
    group: ShellPartGroupV1::Effects,
    name: "格子の地",
    role: "図の地。細い線と 4 本ごとの太い線の上に図の箱を置く。図を並べている間は線が真ん中から広がり、箱が後から出る。指の下の線が光り、押した交点に印を置ける",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS * 2 + MOVE_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
