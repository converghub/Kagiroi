//! Stamps: small marks of one color. The plain signs beside the shell's
//! words are a few lines of one width; the sign of a program becomes one
//! where a page has only its ink for it.
//!
//! A stamp is drawn on the square every sign is drawn on, 24 by 24. At the
//! size it is shown it is a picture of how much of the ink each pixel takes,
//! made once and kept: on the GPU's way it is a single brush, like a letter.

use super::layout::ShellRect;
use super::paint::{self, Rgb, Surface};
use super::sign::{Lines, Sign, outline};
use super::widgets::Icon;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

/// Units across a stamp at its usual size: a unit of the square is one of
/// the desktop's, and two on every side of the square stay empty.
pub(super) const WHOLE: i32 = 20;
const EDGE: f32 = 2.0;
/// The width of a line.
const LINE: f32 = 1.5;

/// The sign of a program as a stamp: its number among those that were told.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ShellStampV1(u16);

/// The signs of programs, and the most that are kept.
static PROGRAMS: spin::Mutex<Vec<(String, Sign)>> = spin::Mutex::new(Vec::new());
const PROGRAMS_MOST: usize = 128;

impl ShellStampV1 {
    /// Takes the text of a program's sign; `None` when it is not one, or
    /// there are too many already.
    pub fn of(text: &str) -> Option<Self> {
        let mut kept = PROGRAMS.lock();
        let at = match kept.iter().position(|(known, _)| known == text) {
            Some(at) => at,
            None if kept.len() < PROGRAMS_MOST => {
                kept.push((text.to_string(), Sign::parse(text)?));
                kept.len() - 1
            }
            None => return None,
        };
        Some(Self(at as u16))
    }
}

/// A piece of a plain sign.
#[derive(Clone, Copy)]
pub(super) enum Shape {
    /// Straight from point to point.
    Line(&'static [[f32; 2]]),
    /// A path as a sign's text has it.
    Path(&'static str),
    /// The same, filled.
    Full(&'static str),
    /// A frame with round corners: its left top and right foot, its radius.
    Frame([f32; 4], f32),
    Circle([f32; 2], f32),
    /// A part of a circle, clockwise from one angle to another: degrees from
    /// the right.
    Arc([f32; 2], f32, [f32; 2]),
    /// A filled circle.
    Dot([f32; 2], f32),
    /// Eight strokes around the middle, from one distance to another.
    Rays(f32, f32),
    /// A wheel with eight soft teeth.
    Wheel,
}

fn around([x, y]: [f32; 2], radius: f32, degrees: f32) -> [f32; 2] {
    let angle = degrees.to_radians();
    [
        x + libm::cosf(angle) * radius,
        y + libm::sinf(angle) * radius,
    ]
}

fn arc(middle: [f32; 2], radius: f32, [from, to]: [f32; 2]) -> Vec<[f32; 2]> {
    let steps = (libm::ceilf((to - from) / 7.5) as usize).max(1);
    (0..=steps)
        .map(|i| around(middle, radius, from + (to - from) * i as f32 / steps as f32))
        .collect()
}

impl Shape {
    /// Its outlines, and how wide a line goes along them: none is filled.
    fn lines(self) -> (Option<f32>, Lines) {
        const MIDDLE: [f32; 2] = [12.0; 2];
        let own = |lines| (Some(LINE), lines);
        match self {
            Self::Line(points) => own(vec![points.to_vec()]),
            Self::Path(path) => own(outline(path).unwrap_or_default()),
            Self::Full(path) => (None, outline(path).unwrap_or_default()),
            Self::Frame([x0, y0, x1, y1], r) => {
                let mut line = Vec::new();
                for (middle, from) in [
                    ([x1 - r, y0 + r], -90.0),
                    ([x1 - r, y1 - r], 0.0),
                    ([x0 + r, y1 - r], 90.0),
                    ([x0 + r, y0 + r], 180.0),
                ] {
                    line.extend(arc(middle, r, [from, from + 90.0]));
                }
                line.push(line[0]);
                own(vec![line])
            }
            Self::Circle(middle, r) => own(vec![arc(middle, r, [0.0, 360.0])]),
            Self::Arc(middle, r, angles) => own(vec![arc(middle, r, angles)]),
            Self::Dot(middle, r) => (None, vec![arc(middle, r, [0.0, 360.0])]),
            Self::Rays(near, far) => own((0..8)
                .map(|ray| {
                    let turn = ray as f32 * 45.0;
                    vec![around(MIDDLE, near, turn), around(MIDDLE, far, turn)]
                })
                .collect()),
            Self::Wheel => own(vec![
                (0..=120)
                    .map(|i| {
                        let turn = i as f32 * 3.0;
                        let tooth = (libm::cosf((turn * 8.0).to_radians()) * 1.7).clamp(-1.0, 1.0);
                        around(MIDDLE, 7.1 + 0.9 * tooth, turn)
                    })
                    .collect(),
            ]),
        }
    }
}

/// The filled middle of the sun, in a color of its own.
const SUN: &[Shape] = &[Shape::Dot([12.0; 2], 3.75)];

/// What a plain sign is made of. Straight lines lie a quarter of a unit
/// beside a whole one: at scale two, both of their edges are sharp.
fn shapes(icon: Icon) -> &'static [Shape] {
    use Shape::{Arc, Circle, Dot, Frame, Full, Line, Path, Rays, Wheel};
    match icon {
        Icon::Program(_) => &[],
        Icon::Light(None) => &[Circle([12.0, 12.0], 4.25)],
        Icon::Light(Some(_)) => &[Rays(6.6, 8.4)],
        Icon::Side(None) => &[Frame([3.25, 5.25, 20.75, 18.75], 3.5)],
        Icon::Side(Some(true)) => &[
            Frame([3.25, 5.25, 20.75, 18.75], 3.5),
            Line(&[[9.25, 5.25], [9.25, 18.75]]),
        ],
        Icon::Side(Some(false)) => &[
            Frame([3.25, 5.25, 20.75, 18.75], 3.5),
            Line(&[[14.75, 5.25], [14.75, 18.75]]),
        ],
        Icon::Tiles => &[
            Frame([4.25, 4.25, 10.25, 10.25], 1.75),
            Frame([13.75, 4.25, 19.75, 10.25], 1.75),
            Frame([4.25, 13.75, 10.25, 19.75], 1.75),
            Frame([13.75, 13.75, 19.75, 19.75], 1.75),
        ],
        Icon::Motion(true) => &[
            Circle([15.5, 12.0], 3.75),
            Line(&[[5.25, 8.25], [9.5, 8.25]]),
            Line(&[[3.25, 11.75], [8.25, 11.75]]),
            Line(&[[5.25, 15.25], [9.5, 15.25]]),
        ],
        Icon::Motion(false) => &[Circle([12.0, 12.0], 3.75)],
        Icon::Look => &[
            Circle([12.0, 12.0], 7.75),
            Full("M12 4.25C16.28 4.25 19.75 7.72 19.75 12C19.75 16.28 16.28 19.75 12 19.75Z"),
        ],
        Icon::Minus => &[Line(&[[7.5, 12.0], [16.5, 12.0]])],
        Icon::Plus => &[
            Line(&[[7.5, 12.0], [16.5, 12.0]]),
            Line(&[[12.0, 7.5], [12.0, 16.5]]),
        ],
        Icon::Search => &[
            Circle([10.75, 10.75], 5.75),
            Line(&[[15.0, 15.0], [19.25, 19.25]]),
        ],
        Icon::Terminal => &[
            Frame([3.25, 4.75, 20.75, 19.25], 3.75),
            Line(&[[7.5, 9.25], [10.25, 12.0], [7.5, 14.75]]),
            Line(&[[12.75, 14.75], [16.5, 14.75]]),
        ],
        Icon::Windows => &[
            Frame([8.75, 9.25, 20.25, 19.25], 3.0),
            Path(
                "M5.9 15.12C4.66 14.76 3.75 13.61 3.75 12.25L3.75 7.75C3.75 6.09 5.09 4.75 6.75 \
                 4.75L12.25 4.75C13.57 4.75 14.69 5.6 15.09 6.78",
            ),
        ],
        Icon::Pulse => &[Line(&[
            [3.25, 12.5],
            [7.25, 12.5],
            [9.9, 5.75],
            [14.1, 18.25],
            [16.75, 12.5],
            [20.75, 12.5],
        ])],
        Icon::Processes => &[
            Dot([5.25, 6.75], 1.15),
            Dot([5.25, 11.75], 1.15),
            Dot([5.25, 16.75], 1.15),
            Line(&[[9.25, 6.75], [19.75, 6.75]]),
            Line(&[[9.25, 11.75], [16.25, 11.75]]),
            Line(&[[9.25, 16.75], [18.25, 16.75]]),
        ],
        Icon::Bell => &[
            Path(
                "M12 3.75C9.1 3.75 6.75 6.1 6.75 9L6.75 11C6.75 12.7 6.25 13.85 5.35 14.95C4.8 \
                 15.65 5.25 16.75 6.15 16.75L17.85 16.75C18.75 16.75 19.2 15.65 18.65 \
                 14.95C17.75 13.85 17.25 12.7 17.25 11L17.25 9C17.25 6.1 14.9 3.75 12 3.75Z",
            ),
            Path("M9.75 19.25C10.3 19.95 11.1 20.35 12 20.35C12.9 20.35 13.7 19.95 14.25 19.25"),
        ],
        Icon::Messages => &[
            Path(
                "M12 4.75C7.4 4.75 3.75 7.7 3.75 11.5C3.75 13.55 4.8 15.35 6.5 16.6L6.15 \
                 18.75C6.05 19.4 6.7 19.85 7.25 19.55L9.65 18.05C10.4 18.2 11.2 18.25 12 \
                 18.25C16.6 18.25 20.25 15.3 20.25 11.5C20.25 7.7 16.6 4.75 12 4.75Z",
            ),
            Dot([8.5, 11.5], 1.0),
            Dot([12.0, 11.5], 1.0),
            Dot([15.5, 11.5], 1.0),
        ],
        Icon::Note => &[
            Path(
                "M13.25 3.75L8.75 3.75C7.1 3.75 5.75 5.1 5.75 6.75L5.75 17.25C5.75 18.9 7.1 \
                 20.25 8.75 20.25L15.25 20.25C16.9 20.25 18.25 18.9 18.25 17.25L18.25 8.75L13.25 \
                 3.75L13.25 7.25C13.25 8.1 13.9 8.75 14.75 8.75L18.25 8.75",
            ),
            Line(&[[9.0, 12.75], [15.0, 12.75]]),
            Line(&[[9.0, 16.25], [12.75, 16.25]]),
        ],
        Icon::Launch => &[
            Path(
                "M11.25 5.25L8.25 5.25C6.6 5.25 5.25 6.6 5.25 8.25L5.25 15.75C5.25 17.4 6.6 \
                 18.75 8.25 18.75L15.75 18.75C17.4 18.75 18.75 17.4 18.75 15.75L18.75 12.75",
            ),
            Line(&[[11.5, 12.5], [19.25, 4.75]]),
            Line(&[[14.25, 4.75], [19.25, 4.75], [19.25, 9.75]]),
        ],
        Icon::App => &[
            Frame([4.75, 4.75, 19.25, 19.25], 4.5),
            Circle([12.0, 12.0], 2.75),
        ],
        Icon::Gear => &[Wheel, Circle([12.0, 12.0], 2.75)],
        Icon::City => &[
            Line(&[
                [12.0, 3.75],
                [19.25, 7.9],
                [19.25, 16.1],
                [12.0, 20.25],
                [4.75, 16.1],
                [4.75, 7.9],
                [12.0, 3.75],
            ]),
            Line(&[[4.75, 7.9], [12.0, 12.0], [19.25, 7.9]]),
            Line(&[[12.0, 12.0], [12.0, 20.25]]),
        ],
        Icon::Parcel => &[
            Line(&[[12.0, 4.0], [12.0, 14.25]]),
            Line(&[[8.0, 10.5], [12.0, 14.5], [16.0, 10.5]]),
            Path(
                "M4.25 14.75L4.25 16.25C4.25 18.2 5.8 19.75 7.75 19.75L16.25 19.75C18.2 19.75 \
                 19.75 18.2 19.75 16.25L19.75 14.75",
            ),
        ],
        Icon::Core => &[
            Frame([6.75, 6.75, 17.25, 17.25], 2.75),
            Frame([10.25, 10.25, 13.75, 13.75], 0.75),
            Line(&[[9.25, 3.25], [9.25, 6.75]]),
            Line(&[[14.75, 3.25], [14.75, 6.75]]),
            Line(&[[9.25, 17.25], [9.25, 20.75]]),
            Line(&[[14.75, 17.25], [14.75, 20.75]]),
            Line(&[[3.25, 9.25], [6.75, 9.25]]),
            Line(&[[3.25, 14.75], [6.75, 14.75]]),
            Line(&[[17.25, 9.25], [20.75, 9.25]]),
            Line(&[[17.25, 14.75], [20.75, 14.75]]),
        ],
        Icon::Home => &[
            Path("M3.75 11.5L10.65 5.2C11.42 4.5 12.58 4.5 13.35 5.2L20.25 11.5"),
            Path(
                "M6.25 9.5L6.25 16.75C6.25 18.4 7.6 19.75 9.25 19.75L14.75 19.75C16.4 19.75 \
                 17.75 18.4 17.75 16.75L17.75 9.5",
            ),
        ],
        Icon::Folder => &[Path(
            "M3.75 8.25C3.75 6.6 5.1 5.25 6.75 5.25L9 5.25C9.8 5.25 10.55 5.55 11.1 6.1L11.75 \
             6.75C12.3 7.3 13.05 7.75 13.85 7.75L17.25 7.75C18.9 7.75 20.25 9.1 20.25 10.75L20.25 \
             15.75C20.25 17.4 18.9 18.75 17.25 18.75L6.75 18.75C5.1 18.75 3.75 17.4 3.75 15.75Z",
        )],
        Icon::Disk => &[
            Path(
                "M4.75 7C4.75 5.2 8 3.75 12 3.75C16 3.75 19.25 5.2 19.25 7C19.25 8.8 16 10.25 12 \
                 10.25C8 10.25 4.75 8.8 4.75 7Z",
            ),
            Path("M4.75 7L4.75 17C4.75 18.8 8 20.25 12 20.25C16 20.25 19.25 18.8 19.25 17L19.25 7"),
            Path("M4.75 12C4.75 13.8 8 15.25 12 15.25C16 15.25 19.25 13.8 19.25 12"),
        ],
        Icon::Display => &[
            Frame([3.25, 4.25, 20.75, 16.25], 3.25),
            Line(&[[12.0, 16.25], [12.0, 19.75]]),
            Line(&[[8.25, 19.75], [15.75, 19.75]]),
        ],
        Icon::Net => &[
            Circle([12.0, 12.0], 7.75),
            Line(&[[4.25, 12.0], [19.75, 12.0]]),
            Path(
                "M12 4.25C14.2 6.3 15.4 9 15.4 12C15.4 15 14.2 17.7 12 19.75C9.8 17.7 8.6 15 8.6 \
                 12C8.6 9 9.8 6.3 12 4.25Z",
            ),
        ],
        Icon::Watch => &[
            Path(
                "M12 3.75L18.1 6.05C18.65 6.25 19 6.8 19 7.4L19 11.4C19 15.5 16.3 18.7 12 \
                 20.25C7.7 18.7 5 15.5 5 11.4L5 7.4C5 6.8 5.35 6.25 5.9 6.05Z",
            ),
            Line(&[[9.0, 11.9], [11.25, 14.15], [15.25, 10.0]]),
        ],
        Icon::Done => &[Line(&[[6.5, 12.5], [10.25, 16.25], [17.5, 8.25]])],
        Icon::Alert => &[
            Line(&[[12.0, 6.25], [12.0, 13.25]]),
            Dot([12.0, 17.0], 1.15),
        ],
        Icon::Clock => &[
            Circle([12.0, 12.0], 7.75),
            Line(&[[12.0, 7.5], [12.0, 12.25], [15.0, 14.0]]),
        ],
        Icon::Power => &[
            Arc([12.0, 12.75], 7.0, [-50.0, 230.0]),
            Line(&[[12.0, 3.75], [12.0, 11.25]]),
        ],
        Icon::Camera => &[
            Path(
                "M3.75 9.75C3.75 8.1 5.1 6.75 6.75 6.75L7.35 6.75C8 6.75 8.6 6.4 8.95 5.85L9.15 \
                 5.5C9.5 4.95 10.1 4.75 10.75 4.75L13.25 4.75C13.9 4.75 14.5 4.95 14.85 5.5L15.05 \
                 5.85C15.4 6.4 16 6.75 16.65 6.75L17.25 6.75C18.9 6.75 20.25 8.1 20.25 9.75L20.25 \
                 15.75C20.25 17.4 18.9 18.75 17.25 18.75L6.75 18.75C5.1 18.75 3.75 17.4 3.75 \
                 15.75Z",
            ),
            Circle([12.0, 12.5], 3.25),
        ],
        Icon::Back => &[
            Path(
                "M4.75 9.25L14.25 9.25C17 9.25 19.25 11.5 19.25 14.25C19.25 17 17 19.25 14.25 \
                 19.25L9.25 19.25",
            ),
            Line(&[[8.75, 5.25], [4.75, 9.25], [8.75, 13.25]]),
        ],
        Icon::Keys => &[
            Frame([2.75, 6.25, 21.25, 17.75], 3.25),
            Dot([6.75, 10.25], 0.95),
            Dot([10.25, 10.25], 0.95),
            Dot([13.75, 10.25], 0.95),
            Dot([17.25, 10.25], 0.95),
            Line(&[[8.25, 14.25], [15.75, 14.25]]),
        ],
        Icon::Before => &[Line(&[[13.75, 7.5], [9.25, 12.0], [13.75, 16.5]])],
        Icon::After => &[Line(&[[10.25, 7.5], [14.75, 12.0], [10.25, 16.5]])],
    }
}

/// What a stamp is of, and what it is kept under.
#[derive(Clone, Copy)]
enum Of {
    Shapes(&'static [Shape]),
    Program(ShellStampV1),
}

pub(super) type StampKey = (bool, usize);

impl Of {
    fn key(self) -> StampKey {
        match self {
            Self::Shapes(shapes) => (false, shapes.as_ptr() as usize),
            Self::Program(stamp) => (true, usize::from(stamp.0)),
        }
    }

    /// Makes the picture of it, `side` pixels wide and high.
    fn make(self, side: usize) -> Arc<[u8]> {
        match self {
            Self::Shapes(shapes) => {
                Sign::plain(shapes.iter().map(|shape| shape.lines())).one_ink(side, EDGE)
            }
            Self::Program(stamp) => PROGRAMS
                .lock()
                .get(usize::from(stamp.0))
                .map_or_else(|| vec![0; side * side], |(_, sign)| sign.one_ink(side, 1.0)),
        }
        .into()
    }

    fn cover(self, side: usize) -> Arc<[u8]> {
        let key = (self.key(), side as u16);
        if let Some(kept) = COVERS.lock().get(&key) {
            return kept.clone();
        }
        let made = self.make(side);
        let mut covers = COVERS.lock();
        // Sizes come and go with the scale of the display.
        if covers.len() >= COVERS_MOST {
            covers.clear();
        }
        covers.insert(key, made.clone());
        made
    }
}

/// The pictures that were made, by what they are of and how wide.
static COVERS: spin::Mutex<BTreeMap<(StampKey, u16), Arc<[u8]>>> =
    spin::Mutex::new(BTreeMap::new());
const COVERS_MOST: usize = 256;

/// Stamps `icon` in the middle of (`cx`, `cy`), `side` units wide.
pub(super) fn draw(
    surface: &mut Surface<'_>,
    icon: Icon,
    (cx, cy): (i32, i32),
    side: i32,
    ink: Rgb,
) {
    let at = ShellRect {
        x: cx - side / 2,
        y: cy - side / 2,
        w: side,
        h: side,
    };
    match icon {
        Icon::Program(program) => return stamp(surface, Of::Program(program), at, ink),
        Icon::Light(Some(color)) => stamp(surface, Of::Shapes(SUN), at, color),
        _ => {}
    }
    stamp(surface, Of::Shapes(shapes(icon)), at, ink);
}

fn stamp(surface: &mut Surface<'_>, of: Of, at: ShellRect, ink: Rgb) {
    if let Some((mut dense, map)) = surface.dense() {
        // The same number of pixels wherever it stands.
        let (place, side) = (map.place(at), map.len(at.w));
        let at = ShellRect {
            x: place.x + (place.w - side) / 2,
            y: place.y + (place.h - side) / 2,
            w: side,
            h: side,
        };
        return stamp(&mut dense, of, at, ink);
    }
    if !(1..=512).contains(&at.w) {
        return;
    }
    if let Some(scene) = surface.scene.as_mut() {
        return scene.stamp(at, of.key(), ink, |side| of.cover(side));
    }
    let cover = of.cover(at.w as usize);
    for (i, strength) in cover.iter().enumerate().filter(|(_, cover)| **cover > 0) {
        let i = i as i32;
        let (x, y) = (at.x + i % at.w, at.y + i / at.w);
        paint::blend_px(surface, x, y, ink, u32::from(*strength));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Icon; 40] = [
        Icon::Light(None),
        Icon::Light(Some([255, 200, 80])),
        Icon::Side(None),
        Icon::Side(Some(true)),
        Icon::Side(Some(false)),
        Icon::Tiles,
        Icon::Motion(true),
        Icon::Motion(false),
        Icon::Look,
        Icon::Minus,
        Icon::Plus,
        Icon::Search,
        Icon::Terminal,
        Icon::Windows,
        Icon::Pulse,
        Icon::Processes,
        Icon::Messages,
        Icon::Bell,
        Icon::Note,
        Icon::Launch,
        Icon::App,
        Icon::Gear,
        Icon::City,
        Icon::Parcel,
        Icon::Core,
        Icon::Home,
        Icon::Folder,
        Icon::Disk,
        Icon::Display,
        Icon::Net,
        Icon::Watch,
        Icon::Done,
        Icon::Alert,
        Icon::Clock,
        Icon::Power,
        Icon::Camera,
        Icon::Back,
        Icon::Keys,
        Icon::Before,
        Icon::After,
    ];

    #[test]
    fn every_plain_sign_is_whole_and_keeps_off_the_edge() {
        for icon in ALL {
            for shape in shapes(icon) {
                let (wide, lines) = shape.lines();
                assert!(lines.iter().any(|line| line.len() > 1), "{icon:?}");
                // Nothing of a line lies past what is shown of the square.
                let half = wide.unwrap_or(0.0) / 2.0;
                let shown = EDGE - 0.01..=24.0 - EDGE + 0.01;
                for at in lines.iter().flatten().flatten() {
                    assert!(
                        shown.contains(&(at - half)) && shown.contains(&(at + half)),
                        "{icon:?} is cut at {at}"
                    );
                }
            }
            for side in [14usize, 20, 25, 30, 40, 60] {
                let cover = Of::Shapes(shapes(icon)).make(side);
                assert!(cover.iter().any(|c| *c > 120), "{icon:?} at {side}");
            }
        }
    }

    #[test]
    fn a_stamp_is_the_same_on_both_ways_and_takes_one_brush() {
        let th = super::super::ShellThemeV1::MIDNIGHT;
        let (w, h) = (48usize, 48usize);
        let ink = [230, 232, 240];
        for icon in ALL
            .into_iter()
            .filter(|icon| !matches!(icon, Icon::Light(Some(_))))
        {
            let mut drawn = vec![0xff101014u32; w * h];
            let mut surface = Surface::sized(&mut drawn, (w as i32, h as i32), (w, h), th)
                .expect("room for a stamp");
            draw(&mut surface, icon, (24, 24), 20, ink);
            let mut list = super::super::ShellDrawList::new(w, h);
            list.stamp(
                ShellRect {
                    x: 14,
                    y: 14,
                    w: 20,
                    h: 20,
                },
                Of::Shapes(shapes(icon)).key(),
                ink,
                |side| Of::Shapes(shapes(icon)).cover(side),
            );
            assert_eq!(list.brushes.len(), 1, "{icon:?}");
            let mut replayed = vec![0xff101014u32; w * h];
            assert!(list.render_cpu(&mut replayed, th), "{icon:?}");
            assert!(drawn == replayed, "{icon:?}");
        }
    }

    #[test]
    fn the_sign_of_a_program_is_told_once() {
        let text = "kagiroi-sign-v1\ntone 9a85ff\nfill 3 M4 4L20 4L20 20L4 20Z\n\
                    fill 1 M8 8L16 8L16 16L8 16Z\n";
        let stamp = ShellStampV1::of(text).unwrap();
        assert_eq!(ShellStampV1::of(text), Some(stamp));
        assert_eq!(ShellStampV1::of("no sign"), None);
        // What lies in front takes more of the ink than what is behind it.
        let cover = Of::Program(stamp).cover(44);
        let at = |x: usize, y: usize| cover[y * 44 + x];
        assert!(at(22, 22) > 240, "{}", at(22, 22));
        assert!((90..220).contains(&at(10, 22)), "{}", at(10, 22));
        assert_eq!(at(1, 1), 0);
    }

    /// Every sign on a dark and a light ground, at scale one and two.
    #[test]
    fn stamps_preview() {
        let Ok(out) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
            return;
        };
        use super::super::ShellThemeV1;
        let programs: Vec<Icon> = [
            "memo",
            "files",
            "timer",
            "sums",
            "calendar",
            "paint",
            "tiles",
            "assemblium",
        ]
        .iter()
        .filter_map(|name| {
            let path = std::format!(
                "{}/../../apps/shelf/{name}/share/icon.sign",
                env!("CARGO_MANIFEST_DIR")
            );
            let text = std::fs::read_to_string(path).ok()?;
            ShellStampV1::of(&text).map(Icon::Program)
        })
        .collect();
        let (w, h) = (1200usize, 800usize);
        let mut px = vec![0u32; w * h];
        for (half, th) in [ShellThemeV1::MIDNIGHT, ShellThemeV1::PAPER]
            .into_iter()
            .enumerate()
        {
            let mut surface = Surface::sized(&mut px, (w as i32, h as i32), (w, h), th).unwrap();
            let top = half as i32 * 400;
            let ground = ShellRect {
                x: 0,
                y: top,
                w: w as i32,
                h: 400,
            };
            paint::fill_rect(&mut surface, ground, th.card);
            for (at, icon) in ALL.into_iter().chain(programs.iter().copied()).enumerate() {
                let (col, row) = (at as i32 % 16, at as i32 / 16);
                let (x, y) = (40 + col * 74, top + 24 + row * 124);
                draw(&mut surface, icon, (x, y), 20, th.ink);
                draw(&mut surface, icon, (x, y + 48), 40, th.ink);
            }
        }
        let mut file = std::format!("P6\n{w} {h}\n255\n").into_bytes();
        for p in &px {
            file.extend([(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
        }
        std::fs::write(std::format!("{out}_stamps.ppm"), file).unwrap();
    }
}
