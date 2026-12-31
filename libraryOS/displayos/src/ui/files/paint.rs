//! What the window shows, as a list of things that lie on each other. Only
//! the places where the list differs from the one before are drawn again.

use super::art::{self, Band, Face, Folder, Rgb, Shown};
use super::signs::{self, Ink, Sign};
use crate::ui::shell::{Image, Place};
use crate::ui::text::vector::{self, VectorTextStyle, VectorWeight};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

/// Pixels from `x0`, `y0` up to `x1`, `y1` and without those.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Area {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    /// Every pixel a place touches.
    pub fn of(at: Place) -> Self {
        Self::new(
            libm::floorf(at.x) as i32,
            libm::floorf(at.y) as i32,
            libm::ceilf(at.x + at.w) as i32,
            libm::ceilf(at.y + at.h) as i32,
        )
    }

    pub const fn w(self) -> i32 {
        self.x1 - self.x0
    }

    pub const fn h(self) -> i32 {
        self.y1 - self.y0
    }

    pub const fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub const fn holds(self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }

    pub fn within(self, other: Self) -> Self {
        Self::new(
            self.x0.max(other.x0),
            self.y0.max(other.y0),
            self.x1.min(other.x1),
            self.y1.min(other.y1),
        )
    }

    pub fn meets(self, other: Self) -> bool {
        !self.within(other).is_empty()
    }

    pub fn place(self) -> Place {
        Place::new(
            self.x0 as f32,
            self.y0 as f32,
            self.w() as f32,
            self.h() as f32,
        )
    }
}

/// Something shared, equal only to itself.
#[derive(Debug, Default)]
pub struct Held<T>(pub Arc<T>);

impl<T> Held<T> {
    pub fn new(it: T) -> Self {
        Self(Arc::new(it))
    }
}

impl<T> Clone for Held<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> PartialEq for Held<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> core::ops::Deref for Held<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Fill {
        at: Place,
        radius: f32,
        color: Rgb,
        strength: f32,
    },
    /// Rounded at its upper corners alone.
    Sheet { at: Place, radius: f32, color: Rgb },
    Ring {
        at: Place,
        radius: f32,
        thick: f32,
        color: Rgb,
        strength: f32,
    },
    TopLight {
        at: Place,
        radius: f32,
        thick: f32,
        strength: f32,
    },
    Shadow {
        at: Place,
        radius: f32,
        fall: f32,
        soft: f32,
        strength: f32,
    },
    Words {
        x: i32,
        y: i32,
        room: i32,
        style: VectorTextStyle,
        text: Arc<str>,
    },
    Picture {
        face: Held<Face>,
        at: Place,
        shown: Shown,
        turn: f32,
    },
    Band {
        face: Held<Face>,
        at: Place,
        band: Band,
    },
    Plate {
        image: Held<Image>,
        at: Place,
        strength: f32,
    },
    /// The front of a folder.
    Front {
        plate: Held<Image>,
        folder: Folder,
        unit: f32,
        open: f32,
        strength: f32,
    },
    Sign {
        sign: Sign,
        at: Place,
        ink: Ink,
        moved_ms: Option<u32>,
    },
    /// Thin upright strokes, `lit` of them stronger than the others.
    Ticks {
        at: Place,
        pitch: f32,
        thick: f32,
        many: u8,
        lit: u8,
        color: Rgb,
        strength: f32,
    },
    /// Part of a ring, from its top around.
    Arc {
        at: Place,
        thick: f32,
        to: f32,
        color: Rgb,
        strength: f32,
    },
}

/// One of the things that are shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Thing {
    /// Tells it from the others, in this list and the next.
    pub id: u64,
    pub area: Area,
    /// It is seen in the pane only.
    pub inside: bool,
    pub shape: Shape,
}

impl Shape {
    pub fn area(&self) -> Area {
        match self {
            Self::Fill { at, .. } | Self::Sheet { at, .. } => Area::of(*at),
            Self::Ring { at, .. } | Self::TopLight { at, .. } => Area::of(at.grown(1.0)),
            Self::Shadow { at, fall, soft, .. } => Area::of(at.grown(soft + 2.0).moved(0.0, *fall)),
            Self::Words {
                x,
                y,
                room,
                style,
                text,
            } => {
                let long = vector::measure(text, *style).min(*room);
                Area::new(x - 2, y - 1, x + long + 3, y + i32::from(style.px) * 3 / 2)
            }
            Self::Picture { at, turn, .. } if *turn != 0.0 => Area::of(art::turned(*at, *turn)),
            Self::Picture { at, .. } | Self::Plate { at, .. } => Area::of(*at),
            Self::Band { at, band, .. } => {
                let more = band.spill + band.dot;
                let (w, h) = if band.down {
                    (at.w + 2.0, at.h + more)
                } else {
                    (at.w + more, at.h + 2.0)
                };
                Area::of(Place {
                    w,
                    h,
                    ..at.grown(1.0)
                })
            }
            Self::Front { folder, unit, .. } => Area::of(art::tipped(folder, *unit)),
            Self::Sign { at, .. } => Area::of(at.grown(at.w * 0.3 + 1.0)),
            Self::Ticks {
                at, pitch, many, ..
            } => Area::of(Place {
                w: pitch * f32::from(*many),
                ..at.grown(1.0)
            }),
            Self::Arc { at, .. } => Area::of(at.grown(1.0)),
        }
    }

    /// Draws it on `out`, whose upper left corner is `x`, `y` of the window.
    fn draw(&self, out: &mut Image, x: i32, y: i32) {
        let (dx, dy) = (-(x as f32), -(y as f32));
        match self {
            Self::Fill {
                at,
                radius,
                color,
                strength,
            } => out.round(at.moved(dx, dy), *radius, |_| (*color, *strength)),
            Self::Sheet { at, radius, color } => {
                // The lower corners lie outside of what is shown.
                let at = Place {
                    h: at.h + radius * 2.0,
                    ..at.moved(dx, dy)
                };
                out.round(at, *radius, |_| (*color, 1.0));
            }
            Self::Ring {
                at,
                radius,
                thick,
                color,
                strength,
            } => art::ring(out, at.moved(dx, dy), *radius, *thick, *color, *strength),
            Self::TopLight {
                at,
                radius,
                thick,
                strength,
            } => out.top_light(at.moved(dx, dy), *radius, *thick, *strength),
            Self::Shadow {
                at,
                radius,
                fall,
                soft,
                strength,
            } => out.shadow(at.moved(dx, dy), *radius, (0.0, *fall), *soft, *strength),
            Self::Words {
                x: left,
                y: top,
                room,
                style,
                text,
            } => {
                let (w, h) = (out.w, out.h);
                vector::draw_text(&mut out.px, w, h, left - x, top - y, *style, text, *room);
            }
            Self::Picture {
                face,
                at,
                shown,
                turn,
            } => art::tilted(out, face, at.moved(dx, dy), *shown, *turn),
            Self::Band { face, at, band } => art::band(out, face, at.moved(dx, dy), *band),
            Self::Plate {
                image,
                at,
                strength,
            } => out.image_at(image, at.moved(dx, dy), *strength),
            Self::Front {
                plate,
                folder,
                unit,
                open,
                strength,
            } => {
                let folder = Folder {
                    at: folder.at.moved(dx, dy),
                    ..*folder
                };
                art::front(out, plate, &folder, *unit, *open, *strength);
            }
            Self::Sign {
                sign,
                at,
                ink,
                moved_ms,
            } => signs::draw(out, *sign, at.moved(dx, dy), *ink, *moved_ms),
            Self::Ticks {
                at,
                pitch,
                thick,
                many,
                lit,
                color,
                strength,
            } => {
                for one in 0..*many {
                    let tick = Place {
                        x: at.x + dx + f32::from(one) * pitch,
                        y: at.y + dy,
                        w: *thick,
                        h: at.h,
                    };
                    let light = if one < *lit { 0.62 } else { 0.16 };
                    out.round(tick, 0.0, |_| (*color, light * strength));
                }
            }
            Self::Arc {
                at,
                thick,
                to,
                color,
                strength,
            } => out.arc(at.moved(dx, dy), *thick, 0.0, *to, *color, *strength),
        }
    }
}

/// Everything the window shows at a time, the lowest first.
#[derive(Debug, Default)]
pub struct Scene {
    things: Vec<Thing>,
    size: (i32, i32),
    pane: Area,
    /// The things added now are seen in the pane only.
    pub inside: bool,
}

impl Scene {
    pub fn new(size: (i32, i32), pane: Area) -> Self {
        Self {
            things: Vec::new(),
            size,
            pane,
            inside: false,
        }
    }

    pub fn add(&mut self, id: u64, shape: Shape) {
        let whole = Area::new(0, 0, self.size.0, self.size.1);
        let bounds = if self.inside { self.pane } else { whole };
        let area = shape.area().within(bounds);
        if !area.is_empty() {
            self.things.push(Thing {
                id,
                area,
                inside: self.inside,
                shape,
            });
        }
    }

    pub fn fill(&mut self, id: u64, at: Place, radius: f32, color: Rgb, strength: f32) {
        if strength > 0.0 {
            self.add(
                id,
                Shape::Fill {
                    at,
                    radius,
                    color,
                    strength,
                },
            );
        }
    }

    /// One line of text whose capitals have their middle at `middle`; gives
    /// how wide it is. What does not fit is cut off at its end.
    pub fn words(
        &mut self,
        id: u64,
        (x, middle): (f32, f32),
        room: f32,
        style: VectorTextStyle,
        text: &str,
    ) -> f32 {
        let room = room as i32;
        if text.is_empty() || room <= 0 {
            return 0.0;
        }
        let text = fitted(text, style, room, 0);
        let long = vector::measure(&text, style);
        self.add(
            id,
            Shape::Words {
                x: libm::roundf(x) as i32,
                y: libm::roundf(middle) as i32 - vector::cap_middle(style.face, style.px),
                room: room + 2,
                style,
                text,
            },
        );
        long as f32
    }

    #[cfg(test)]
    pub fn things(&self) -> &[Thing] {
        &self.things
    }
}

/// `text`, or as much of it as `room` holds around "…". The last `keep`
/// letters stay: the ending of a name says what it is.
pub fn fitted(text: &str, style: VectorTextStyle, room: i32, keep: usize) -> Arc<str> {
    if vector::measure(text, style) <= room {
        return Arc::from(text);
    }
    let step =
        |ch: char| vector::advance_q6(ch, style.face, style.px) + i32::from(style.tracking) * 64;
    let chars: Vec<char> = text.chars().collect();
    let keep = keep.min(chars.len() / 2);
    let end = &chars[chars.len() - keep..];
    let bold = i32::from(style.weight == VectorWeight::Semibold);
    let mut left = (room - bold) * 64 - step('…') - end.iter().map(|&ch| step(ch)).sum::<i32>();
    if left < 0 && keep > 0 {
        return fitted(text, style, room, 0);
    }
    let mut out = alloc::string::String::new();
    for &ch in &chars[..chars.len() - keep] {
        left -= step(ch);
        if left < 0 {
            break;
        }
        out.push(ch);
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out.extend(end);
    Arc::from(out.as_str())
}

/// Places are drawn again in squares of so many pixels.
const SQUARE: i32 = 64;
/// So many rows of squares at once: that much memory it takes.
const ROWS: usize = 4;

/// Draws a scene into the window's pixels, as far as it differs from what
/// they show.
#[derive(Default)]
pub struct Painter {
    shown: Scene,
    whole: bool,
    piece: Image,
}

impl Painter {
    /// The pixels are not what was drawn into them any more.
    pub fn forget(&mut self) {
        self.whole = true;
    }

    /// Gives the places that were drawn.
    pub fn draw(&mut self, scene: Scene, pixels: &mut [u32]) -> Vec<Area> {
        let (w, h) = scene.size;
        if w <= 0 || h <= 0 || pixels.len() < (w * h) as usize {
            return Vec::new();
        }
        let columns = (w + SQUARE - 1) / SQUARE;
        let rows = (h + SQUARE - 1) / SQUARE;
        let mut old = vec![self.whole; (columns * rows) as usize];
        if self.whole || self.shown.size != scene.size || self.shown.pane != scene.pane {
            old.fill(true);
        } else {
            differ(&self.shown.things, &scene.things, |area| {
                for row in area.y0 / SQUARE..=(area.y1 - 1) / SQUARE {
                    for column in area.x0 / SQUARE..=(area.x1 - 1) / SQUARE {
                        old[(row * columns + column) as usize] = true;
                    }
                }
            });
        }
        self.whole = false;
        self.shown = scene;
        let whole = Area::new(0, 0, w, h);
        let areas = joined(&old, columns as usize);
        for area in &areas {
            self.piece_by_piece(area.within(whole), pixels);
        }
        areas.into_iter().map(|area| area.within(whole)).collect()
    }

    /// The pane and what lies around it are drawn each by itself.
    fn piece_by_piece(&mut self, area: Area, pixels: &mut [u32]) {
        let pane = self.shown.pane.within(area);
        if pane.is_empty() {
            return self.piece(area, false, pixels);
        }
        let around = [
            Area::new(area.x0, area.y0, area.x1, pane.y0),
            Area::new(area.x0, pane.y1, area.x1, area.y1),
            Area::new(area.x0, pane.y0, pane.x0, pane.y1),
            Area::new(pane.x1, pane.y0, area.x1, pane.y1),
        ];
        for one in around {
            self.piece(one, false, pixels);
        }
        self.piece(pane, true, pixels);
    }

    fn piece(&mut self, area: Area, inside: bool, pixels: &mut [u32]) {
        if area.is_empty() {
            return;
        }
        let (w, h) = (area.w() as usize, area.h() as usize);
        self.piece.renew(w, h);
        for thing in &self.shown.things {
            if (inside || !thing.inside) && thing.area.meets(area) {
                thing.shape.draw(&mut self.piece, area.x0, area.y0);
            }
        }
        let stride = self.shown.size.0 as usize;
        for (y, row) in self.piece.px.chunks_exact(w).enumerate() {
            let at = (area.y0 as usize + y) * stride + area.x0 as usize;
            for (to, px) in pixels[at..at + w].iter_mut().zip(row) {
                *to = px | 0xFF00_0000;
            }
        }
    }
}

/// Tells `changed` every place where two lists show something else.
fn differ(old: &[Thing], new: &[Thing], mut changed: impl FnMut(Area)) {
    let was: BTreeMap<u64, usize> = old
        .iter()
        .enumerate()
        .map(|(at, one)| (one.id, at))
        .collect();
    let mut stays = vec![false; old.len()];
    // What lay below another and lies above it now looks different too.
    let mut last = 0;
    for thing in new {
        let Some(&at) = was.get(&thing.id) else {
            changed(thing.area);
            continue;
        };
        stays[at] = true;
        if old[at] != *thing {
            changed(old[at].area);
            changed(thing.area);
        } else if at < last {
            changed(thing.area);
        }
        last = last.max(at);
    }
    for (thing, stays) in old.iter().zip(stays) {
        if !stays {
            changed(thing.area);
        }
    }
}

/// The marked squares as few areas, none of them higher than `ROWS`.
fn joined(marked: &[bool], columns: usize) -> Vec<Area> {
    let mut out: Vec<Area> = Vec::new();
    // Areas that end above the row that is looked at.
    let mut open: Vec<usize> = Vec::new();
    for (row, marks) in marked.chunks(columns).enumerate() {
        let (top, mut next) = (row as i32 * SQUARE, Vec::new());
        let mut column = 0;
        while column < columns {
            if !marks[column] {
                column += 1;
                continue;
            }
            let from = column;
            while column < columns && marks[column] {
                column += 1;
            }
            let (x0, x1) = (from as i32 * SQUARE, column as i32 * SQUARE);
            let above = open.iter().copied().find(|&at| {
                let one = &out[at];
                (one.x0, one.x1) == (x0, x1) && one.h() < ROWS as i32 * SQUARE
            });
            match above {
                Some(at) => {
                    out[at].y1 = top + SQUARE;
                    next.push(at);
                }
                None => {
                    next.push(out.len());
                    out.push(Area::new(x0, top, x1, top + SQUARE));
                }
            }
        }
        open = next;
    }
    out
}
