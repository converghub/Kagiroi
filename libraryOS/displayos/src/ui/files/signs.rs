//! The small signs of the files window: lines on a square of 24 by 24, each
//! with a short motion of its own. A motion runs once, when the pointer comes
//! or something has changed. It begins and ends as the sign stands at rest;
//! only the check is drawn from nothing.

use crate::ui::shell::{Image, Place};
use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::{PI, TAU};
use core::ops::Range;

type Rgb = [u8; 3];
type Point = [f32; 2];
/// A straight piece of a line.
type Piece = [Point; 2];

/// The side of the square, and half the width of the lines on it.
const SIDE: f32 = 24.0;
const HALF: f32 = 0.75;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sign {
    Home,
    Bin,
    Back,
    Next,
    Down,
    Search,
    Sort,
    Grid,
    List,
    Folder,
    NewFolder,
    Check,
    Cross,
    Undo,
    Play,
    Lock,
    Copy,
    Cut,
    Paste,
    Pencil,
    Eye,
    Picture,
    Film,
    Paper,
    Table,
    Music,
    Code,
    Pack,
    Link,
    Min,
    Max,
    Restore,
    Close,
}

/// What a sign is drawn with, and how strong, from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    pub line: Rgb,
    pub strength: f32,
    /// The core that is lit, on the signs that have one.
    pub tone: Rgb,
    pub lit: f32,
}

#[derive(Clone, Copy)]
enum Shape {
    /// A line along a path of `M`, `L`, `H`, `V`, `A` (round) and `Z`. Small
    /// letters count from the last point.
    Line(&'static str),
    /// A line around a box: left, top, width, height and radius. A circle is
    /// one as well.
    Edge([f32; 5]),
    /// A box filled with the ink of the lines, and one with the tone.
    Light([f32; 5]),
    Core([f32; 5]),
}

/// What a part does. Lengths are those of the square, angles are degrees; a
/// part turns and grows about its own middle where no other point is said.
#[derive(Clone, Copy)]
enum Way {
    /// Off to the right and down, turned about a point, or larger by a share;
    /// and back by a spring.
    Kick(f32, f32),
    Tilt(f32, Point),
    Swell(f32),
    /// To one side and the other, less and less.
    Shake(f32),
    Sway(f32, Point),
    /// Out on one side, and in again from the other.
    Slip(f32, f32),
    /// To the place of the next part, or turned, until it all looks the same.
    Step(f32, f32),
    Turn(f32),
    /// A gap runs along the line; it is so many times as long as the line.
    Flow(f32),
    /// The line is drawn from its first point on.
    Draw,
    /// Gone for a moment, and filled for a moment.
    Blink,
    Flash,
    /// Around in a small circle, as one who looks for something.
    Look(f32),
    /// A gleam on the glass.
    Gleam,
    /// Flat, it stands up from its foot and lies down again.
    Rise(Point),
    /// A lid opens about its hinge, falls shut and jumps a little.
    Open(f32, Point),
    /// A pencil goes back over a line this long and writes it again, its tip
    /// at a point; and the line it writes.
    Write(f32, Point),
    Written,
    /// An eyelid goes this high (1 is open, below 0 it hangs), and up again.
    Wink(f32),
    /// Fades on its way out, and comes back the same way.
    Leave(f32, f32),
    /// A light goes down the rows.
    Run,
}

use Shape::{Core, Edge, Light, Line};
use Way::*;

/// A part of a sign and its ways: how long each takes, and how much later it
/// sets out, in milliseconds.
type Part = (Shape, &'static [(Way, u32, u32)]);

const FRAME: Part = (Edge([3.5, 4.5, 17.0, 15.0, 2.0]), &[]);
const FOLDER: Part = (
    Line("M3.5 6.5h6l2 2.5h9v10h-17z"),
    &[(Kick(0.0, 0.6), 660, 0)],
);

impl Sign {
    pub const ALL: &'static [Self] = {
        use Sign::*;
        &[
            Home, Bin, Back, Next, Down, Search, Sort, Grid, List, Folder, NewFolder, Check, Cross,
            Undo, Play, Lock, Copy, Cut, Paste, Pencil, Eye, Picture, Film, Paper, Table, Music,
            Code, Pack, Link, Min, Max, Restore, Close,
        ]
    };

    /// How long its motion takes.
    pub fn motion_ms(self) -> u32 {
        let ways = self.parts().iter().flat_map(|part| part.1);
        ways.map(|(_, long, wait)| long + wait).max().unwrap_or(0)
    }

    #[rustfmt::skip]
    fn parts(self) -> &'static [Part] {
        match self {
            // The roof lifts, and the light in the window grows.
            Self::Home => &[
                (Line("M3.75 10.9l6.85 -6.05a2.1 2.1 0 0 1 2.8 0l6.85 6.05"), &[(Kick(0.0, -1.6), 660, 0)]),
                (Line("M5.5 9.7v7.8a2.25 2.25 0 0 0 2.25 2.25h8.5a2.25 2.25 0 0 0 2.25 -2.25V9.7"), &[]),
                (Core([10.0, 11.75, 4.0, 4.0, 1.0]), &[(Swell(0.38), 660, 90)]),
            ],
            // The lid opens, and what lies inside looks out.
            Self::Bin => &[
                (Line("M5 6.5h14M9.5 6.5V5.25a1.75 1.75 0 0 1 1.75 -1.75h1.5a1.75 1.75 0 0 1 1.75 1.75V6.5"), &[(Open(-11.0, [5.0, 6.5]), 760, 0)]),
                (Line("M6.75 6.5L7.34 18.11a2.25 2.25 0 0 0 2.25 2.14H14.41a2.25 2.25 0 0 0 2.25 -2.14L17.25 6.5"), &[]),
                (Core([10.0, 11.5, 4.0, 4.0, 1.0]), &[(Kick(0.0, -2.0), 700, 60)]),
            ],
            // A step the way they point.
            Self::Back => &[(Line("M14.5 6l-6 6l6 6"), &[(Kick(-2.7, 0.0), 660, 0)])],
            Self::Next => &[(Line("M9.5 6l6 6l-6 6"), &[(Kick(2.7, 0.0), 660, 0)])],
            Self::Down => &[(Line("M6 9.5l6 6l6 -6"), &[(Kick(0.0, 2.4), 660, 0)])],
            // It looks around, and the glass gleams.
            Self::Search => &[
                (Line("M11 4.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0 -13M16 16l4 4"), &[(Look(1.15), 840, 0)]),
                (Line("M7.8 10.8a3.3 3.3 0 0 1 2.5 -2.9"), &[(Look(1.15), 840, 0), (Gleam, 840, 0)]),
            ],
            // The arrows go on, and come again from behind.
            Self::Sort => &[
                (Line("M8 5v14M4.5 15.5L8 19l3.5 -3.5"), &[(Slip(0.0, 9.0), 640, 0)]),
                (Line("M16 19V5M12.5 8.5L16 5l3.5 3.5"), &[(Slip(0.0, -9.0), 640, 50)]),
            ],
            // Each takes the place of the next.
            Self::Grid => &[
                (Edge([4.25, 4.25, 6.5, 6.5, 1.7]), &[(Step(9.0, 0.0), 560, 0)]),
                (Edge([13.25, 4.25, 6.5, 6.5, 1.7]), &[(Step(0.0, 9.0), 560, 35)]),
                (Edge([13.25, 13.25, 6.5, 6.5, 1.7]), &[(Step(-9.0, 0.0), 560, 70)]),
                (Edge([4.25, 13.25, 6.5, 6.5, 1.7]), &[(Step(0.0, -9.0), 560, 105)]),
            ],
            // Row after row, the dot grows and the line is written again.
            Self::List => &[
                (Line("M4.5 6.5h.01"), &[(Swell(0.7), 660, 0)]),
                (Line("M8.5 6.5H20"), &[(Flow(0.5), 600, 0)]),
                (Line("M4.5 12h.01"), &[(Swell(0.7), 660, 70)]),
                (Line("M8.5 12H20"), &[(Flow(0.5), 600, 70)]),
                (Line("M4.5 17.5h.01"), &[(Swell(0.7), 660, 140)]),
                (Line("M8.5 17.5H20"), &[(Flow(0.5), 600, 140)]),
            ],
            // A sheet looks out.
            Self::Folder => &[
                FOLDER,
                (Line("M12.7 9V5.4h5.2V9"), &[(Kick(0.0, 0.6), 660, 0), (Rise([12.0, 9.0]), 660, 0)]),
            ],
            // The plus turns, and is larger while it does.
            Self::NewFolder => &[
                FOLDER,
                (Line("M12 11.5v5M9.5 14h5"), &[(Turn(90.0), 640, 0), (Swell(0.25), 660, 0)]),
            ],
            Self::Check => &[(Line("M5 12.5l4.5 4.5L19 7.5"), &[(Draw, 360, 0)])],
            // One line turns after the other.
            Self::Cross => &[
                (Line("M6 6l12 12"), &[(Turn(90.0), 640, 0)]),
                (Line("M18 6L6 18"), &[(Turn(90.0), 640, 50)]),
            ],
            // Back, as the arrow shows.
            Self::Undo => &[(Line("M9 8H5V4M5.5 8A8 8 0 1 1 4.5 14"), &[(Tilt(-46.0, [12.0; 2]), 760, 0)])],
            Self::Play => &[(Line("M8 5.5v13l10.5 -6.5z"), &[(Kick(1.6, 0.0), 660, 0), (Flash, 620, 0)])],
            // Somebody tries it, and it holds.
            Self::Lock => &[
                (Edge([6.0, 11.0, 12.0, 9.0, 2.0]), &[(Shake(1.7), 620, 0)]),
                (Line("M8.5 11V8a3.5 3.5 0 0 1 7 0v3"), &[(Shake(1.7), 620, 35)]),
            ],
            // The sheets lie on each other for a moment.
            Self::Copy => &[
                (Line("M15.25 5.75V5.5A2.25 2.25 0 0 0 13 3.25H5.5A2.25 2.25 0 0 0 3.25 5.5V13a2.25 2.25 0 0 0 2.25 2.25h.25"), &[(Kick(1.2, 1.2), 660, 0)]),
                (Edge([8.75, 8.75, 12.0, 12.0, 2.25]), &[(Kick(-3.4, -3.4), 660, 0)]),
                (Core([12.75, 12.75, 4.0, 4.0, 1.0]), &[(Kick(-3.4, -3.4), 660, 0)]),
            ],
            // The blades close once.
            Self::Cut => &[
                (Line("M15.43 4.4L9.1 16.3M9.24 17.12a2.5 2.5 0 0 1 -5 0a2.5 2.5 0 0 1 5 0"), &[(Tilt(-23.0, [12.0, 10.85]), 640, 0)]),
                (Line("M8.57 4.4L14.9 16.3M19.76 17.12a2.5 2.5 0 0 1 -5 0a2.5 2.5 0 0 1 5 0"), &[(Tilt(23.0, [12.0, 10.85]), 640, 0)]),
            ],
            // A sheet slides in, and the board gives way a little.
            Self::Paste => &[
                (Line("M7.25 18.75H5.5a2.25 2.25 0 0 1 -2.25 -2.25V7a2.25 2.25 0 0 1 2.25 -2.25h1M13.25 4.75h1a2.25 2.25 0 0 1 2.25 2.25v.25"), &[(Kick(-0.7, -0.7), 440, 290)]),
                (Edge([6.5, 3.25, 6.75, 3.0, 1.5]), &[(Kick(-0.7, -0.7), 440, 290)]),
                (Edge([10.25, 10.25, 10.5, 10.5, 2.25]), &[(Leave(3.0, 3.0), 720, 0)]),
                (Core([13.5, 13.5, 4.0, 4.0, 1.0]), &[(Leave(3.0, 3.0), 720, 0)]),
            ],
            Self::Pencil => &[
                (Line("M8 19.5L8.69 14.71L16.14 5.18A1.7 1.7 0 0 1 18.53 4.88L19.63 5.75A1.7 1.7 0 0 1 19.93 8.13L12.48 17.67Z"), &[(Write(4.75, [8.0, 19.5]), 900, 0)]),
                (Line("M3.25 19.5H8"), &[(Written, 900, 0)]),
            ],
            // It blinks.
            Self::Eye => &[
                (Line("M2.75 12a10.7 10.7 0 0 1 18.5 0"), &[(Wink(-0.3), 600, 0)]),
                (Line("M2.75 12a10.7 10.7 0 0 0 18.5 0"), &[(Wink(0.3), 600, 0)]),
                (Edge([9.4, 9.4, 5.2, 5.2, 2.6]), &[(Wink(0.1), 600, 0), (Kick(0.0, 1.5), 600, 0), (Swell(-0.4), 600, 0)]),
            ],
            // The sun goes down behind the hills, and comes up again.
            Self::Picture => &[
                FRAME,
                (Line("M3.8 16.6l4.2 -4.2a1.5 1.5 0 0 1 2.1 0l6.4 6.7"), &[(Kick(0.0, -0.7), 900, 120)]),
                (Line("M13.7 15.6l1.5 -1.5a1.5 1.5 0 0 1 2.1 0l3 3"), &[(Kick(0.0, -0.7), 900, 190)]),
                (Edge([14.9, 8.3, 1.2, 1.2, 0.6]), &[(Leave(-1.6, 5.6), 1050, 0)]),
            ],
            Self::Film => &[
                FRAME,
                (Line("M10.3 9.2v5.6l4.6 -2.8z"), &[(Kick(1.4, 0.0), 660, 0), (Flash, 620, 0)]),
            ],
            // The corner folds over further, and the lines are written again.
            Self::Paper => &[
                (Line("M7.5 3.5h6l5 5v10a2 2 0 0 1 -2 2h-9a2 2 0 0 1 -2 -2v-13a2 2 0 0 1 2 -2z"), &[]),
                (Line("M13.5 3.7v4.8h4.8"), &[(Kick(-0.8, 0.8), 660, 0)]),
                (Line("M8.7 12.5h6.6"), &[(Flow(1.0), 620, 0)]),
                (Line("M8.7 16h4.6"), &[(Flow(1.0), 620, 110)]),
            ],
            Self::Table => &[
                FRAME,
                (Line("M3.5 9.25h17M9.25 9.25v10.25M3.5 14.4h17"), &[]),
                (Light([4.25, 5.1, 15.5, 3.6, 0.6]), &[(Run, 1000, 0)]),
            ],
            // It hangs from its beam.
            Self::Music => &[
                (Line("M9.2 17.3V6.2l9.8 -1.9v11.2M9.2 17.3a2.5 2.5 0 1 1 -5 0a2.5 2.5 0 0 1 5 0zM19 15.5a2.5 2.5 0 1 1 -5 0a2.5 2.5 0 0 1 5 0z"), &[(Sway(10.0, [14.0, 5.0]), 1050, 0)]),
            ],
            // The brackets part, and the stroke leans over.
            Self::Code => &[
                (Line("M8.3 7.5L3.8 12l4.5 4.5"), &[(Kick(-1.9, 0.0), 660, 0)]),
                (Line("M15.7 7.5l4.5 4.5l-4.5 4.5"), &[(Kick(1.9, 0.0), 660, 0)]),
                (Line("M13.3 5.7l-2.6 12.6"), &[(Tilt(18.0, [12.0; 2]), 660, 0)]),
            ],
            // The pull goes up over the teeth and comes down.
            Self::Pack => &[
                (Edge([5.5, 3.25, 13.0, 17.5, 2.5]), &[]),
                (Line("M12 5.75v.9"), &[(Blink, 420, 170)]),
                (Line("M12 9.25v.9"), &[(Blink, 520, 90)]),
                (Core([10.25, 12.75, 3.5, 4.75, 1.1]), &[(Kick(0.0, -5.6), 860, 0)]),
            ],
            Self::Link => &[
                (Line("M10.5 5H6.5a2 2 0 0 0 -2 2v10.5a2 2 0 0 0 2 2H17a2 2 0 0 0 2 -2v-4"), &[]),
                (Line("M14 4.5h5.5V10M19 5l-7.5 7.5"), &[(Slip(5.0, -5.0), 640, 0)]),
            ],
            // What becomes of the window: down, larger, and one of two again.
            Self::Min => &[(Line("M7 12h10"), &[(Kick(0.0, 3.2), 660, 0)])],
            Self::Max => &[(Edge([7.25, 7.25, 9.5, 9.5, 2.6]), &[(Swell(0.24), 660, 0)])],
            Self::Restore => &[
                (Edge([7.25, 9.6, 7.1, 7.1, 2.0]), &[(Swell(0.2), 660, 0)]),
                (Line("M10.8 7.25h3.85a2.1 2.1 0 0 1 2.1 2.1v3.85"), &[(Kick(1.0, -1.0), 660, 0)]),
            ],
            Self::Close => &[
                (Line("M8 8l8 8"), &[(Turn(90.0), 640, 0)]),
                (Line("M16 8l-8 8"), &[(Turn(90.0), 640, 50)]),
            ],
        }
    }
}

/// Draws `sign` in the square `at`. `moved_ms` is how long ago its motion
/// began; without it, and when the motion is over, the sign is at rest.
pub fn draw(out: &mut Image, sign: Sign, at: Place, ink: Ink, moved_ms: Option<u32>) {
    let seen = |from: f32, side: usize| from + at.w > 0.0 && from < side as f32;
    if !(1.0..1024.0).contains(&at.w) || !seen(at.x, out.w) || !seen(at.y, out.h) {
        return;
    }
    let scale = at.w / SIDE;
    let moved = moved_ms.filter(|&ms| ms < sign.motion_ms());
    let mut cover = Cover::over(at);
    for &(shape, ways) in sign.parts() {
        let mut pose = Pose::REST;
        for &(way, long, wait) in ways {
            // At rest it is as when it sets out, but a drawn line is drawn.
            let rest = if matches!(way, Draw) { 1.0 } else { 0.0 };
            let t = moved.map_or(rest, |ms| (ms as f32 - wait as f32) / long as f32);
            pose.take(way, t.clamp(0.0, 1.0));
        }
        if pose.show <= 0.0 {
            continue;
        }
        let mut line = Vec::new();
        match shape {
            Line(text) => path(text, scale, &mut line),
            Edge(at) | Light(at) | Core(at) => around(at, scale, &mut line),
        }
        pose.place(&mut line, scale, cover.from);
        match shape {
            Light(_) => cover.fill(&line, 0, pose.show),
            Core(_) => cover.fill(&line, 1, pose.show),
            Line(_) | Edge(_) => {
                cover.stroke(&line, HALF * scale * pose.size, pose.show);
                cover.fill(&line, 0, pose.fill);
            }
        }
    }
    cover.lay(out, ink);
}

/// How a part stands.
struct Pose {
    x: f32,
    y: f32,
    turn: f32,
    size: f32,
    /// How high it stands, of its own height.
    high: f32,
    /// What it turns and grows about, if not its middle.
    about: Option<Point>,
    show: f32,
    /// How strong the inside of its line is.
    fill: f32,
    /// What is left out of its line, from one share of its length to another.
    gap: [f32; 2],
}

impl Pose {
    const REST: Self = Self {
        x: 0.0,
        y: 0.0,
        turn: 0.0,
        size: 1.0,
        high: 1.0,
        about: None,
        show: 1.0,
        fill: 0.0,
        gap: [2.0; 2],
    };

    /// Takes what `way` does at `t`, from 0 to 1.
    fn take(&mut self, way: Way, t: f32) {
        match way {
            Kick(x, y) => self.to(x, y, flick(t)),
            Tilt(by, about) => (self.turn, self.about) = (by * flick(t), Some(about)),
            Swell(by) => self.size = 1.0 + by * flick(t),
            Shake(by) => self.x = by * sway(t),
            Sway(by, about) => (self.turn, self.about) = (by * sway(t), Some(about)),
            Slip(x, y) if t < 0.38 => {
                let gone = curve([0.5, 0.0, 0.9, 0.5], t / 0.38);
                self.to(x, y, gone * 0.75);
                self.show = 1.0 - gone;
            }
            Slip(x, y) => {
                self.show = curve([0.12, 0.75, 0.2, 1.0], (t - 0.4).max(0.0) / 0.6);
                self.to(x, y, (self.show - 1.0) * 0.9);
            }
            Step(x, y) => self.to(x, y, spring(t, 0.72, 12.0)),
            Turn(by) => self.turn = by * spring(t, 0.62, 11.0),
            Flow(gap) => {
                let front = curve([0.5, 0.0, 0.2, 1.0], t) * (1.0 + gap);
                self.gap = [front - gap, front];
            }
            Draw => {
                let at = |t| curve([0.3, 0.1, 0.2, 1.0], t);
                self.gap[0] = 1.0 - (1.0 - at(t)) * 1.05;
                self.show = at(t / 0.14);
            }
            Blink => self.show = 1.0 - 0.9 * peak(t, 0.5),
            Flash => self.fill = 0.95 * peak(t, 0.28),
            Look(by) => {
                let angle = soft(t) * TAU;
                self.x = -by * libm::sinf(angle);
                self.y = by * (libm::cosf(angle) - 1.0);
            }
            Gleam => {
                self.gap[0] = t * 2.0;
                self.show = peak(t, 0.5);
            }
            Rise(foot) => {
                (self.high, self.about) = (flick(t), Some(foot));
                self.show = if self.high > 0.0 { 1.0 } else { 0.0 };
            }
            Open(by, hinge) => {
                let open = flick(t).abs();
                (self.y, self.turn, self.about) = (-0.8 * open, by * open, Some(hinge));
            }
            Write(long, tip) => {
                self.x = (written(t) - 1.0) * long;
                // The hand moves with the letters.
                let on = ((t - 0.24) / 0.7).clamp(0.0, 1.0) * PI;
                self.turn = 5.0 * libm::sinf(on) * libm::sinf(on * 5.0);
                self.about = Some(tip);
            }
            Written => self.gap[0] = written(t),
            Wink(to) => {
                let shut = flick(t);
                self.high = 1.0 + (to - 1.0) * shut.max(shut * 0.4);
                self.about = Some([12.0; 2]);
            }
            Leave(x, y) => {
                let gone = if t < 0.34 {
                    soft(t / 0.34)
                } else {
                    1.0 - spring((t - 0.34) / 0.66, 0.6, 9.0)
                };
                self.to(x, y, gone);
                self.show = (1.25 - 1.7 * gone).clamp(0.0, 1.0);
            }
            Run => {
                let row = |from: f32| {
                    let t = ((t - from) / 0.4).clamp(0.0, 1.0);
                    curve([0.6, 0.0, 0.2, 1.0], t)
                };
                self.y = 4.9 * row(0.1) + 5.1 * row(0.5);
                self.show = 0.36 * (t.min(1.0 - t) * 7.0).min(1.0);
            }
        }
    }

    /// Goes a share of the way to the right and down.
    fn to(&mut self, x: f32, y: f32, share: f32) {
        (self.x, self.y) = (x * share, y * share);
    }

    /// Puts a line of the square on the pixels of a cover.
    fn place(&self, line: &mut Vec<Piece>, scale: f32, from: Point) {
        let [ox, oy] = self.about.unwrap_or_else(|| {
            let [low, high] = bounds(line);
            [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0]
        });
        if self.gap[0] < 1.0 && self.gap[1] > 0.0 {
            *line = without(line, self.gap);
        }
        let angle = self.turn.to_radians();
        let (sin, cos) = (libm::sinf(angle) * self.size, libm::cosf(angle) * self.size);
        for p in line.iter_mut().flatten() {
            let (x, y) = (p[0] - ox, (p[1] - oy) * self.high);
            *p = [
                (ox + self.x + x * cos - y * sin) * scale + from[0],
                (oy + self.y + x * sin + y * cos) * scale + from[1],
            ];
        }
    }
}

/// Quickly from 0 to 1, and back by a spring.
fn flick(t: f32) -> f32 {
    if t < 0.28 {
        let left = 1.0 - t / 0.28;
        1.0 - left * left * left
    } else if t < 1.0 {
        1.0 - spring((t - 0.28) / 0.72, 0.46, 13.0)
    } else {
        0.0
    }
}

/// From 0 to 1 by a spring, past it and back: the further, the smaller
/// `brake` is.
fn spring(t: f32, brake: f32, speed: f32) -> f32 {
    let beat = speed * libm::sqrtf(1.0 - brake * brake);
    let swing = libm::cosf(beat * t) + brake * speed / beat * libm::sinf(beat * t);
    1.0 - libm::expf(-brake * speed * t) * swing
}

/// Three swings around 0 that die away.
fn sway(t: f32) -> f32 {
    libm::expf(-2.4 * t) * libm::sinf(t * 3.0 * TAU) * libm::sqrtf(1.0 - t)
}

/// From 0 to 1, slow at both ends.
fn soft(t: f32) -> f32 {
    let near = t.min(1.0 - t);
    let half = near * near * near * 4.0;
    if t < 0.5 { half } else { 1.0 - half }
}

/// Evenly from 0 to 1 at `top`, and back.
fn peak(t: f32, top: f32) -> f32 {
    (t / top).min((1.0 - t) / (1.0 - top))
}

/// How much of its line a pencil has written: back to the start, and on.
fn written(t: f32) -> f32 {
    if t < 0.24 {
        1.0 - soft(t / 0.24)
    } else {
        curve([0.4, 0.0, 0.3, 1.0], ((t - 0.24) / 0.7).min(1.0))
    }
}

/// The curve `cubic-bezier(x1, y1, x2, y2)` at `t`.
fn curve([x1, y1, x2, y2]: [f32; 4], t: f32) -> f32 {
    let at = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    if t >= 1.0 {
        return 1.0;
    }
    let (mut s, mut step) = (0.0, 0.5);
    for _ in 0..16 {
        if at(x1, x2, s + step) <= t {
            s += step;
        }
        step /= 2.0;
    }
    at(y1, y2, s)
}

/// The pieces of a path.
fn path(text: &str, scale: f32, out: &mut Vec<Piece>) {
    let (mut first, mut last) = ([0.0; 2], [0.0; 2]);
    let mut rest = text;
    while let Some(word) = rest.chars().next() {
        let next = rest[1..].find(|c: char| c.is_ascii_alphabetic());
        let (own, more) = rest.split_at(next.map_or(rest.len(), |at| at + 1));
        rest = more;
        let mut n = [0.0; 7];
        for (n, value) in n.iter_mut().zip(own[1..].split_ascii_whitespace()) {
            *n = value.parse().unwrap_or(0.0);
        }
        let [x, y] = if word.is_ascii_lowercase() {
            last
        } else {
            [0.0; 2]
        };
        let to = match word.to_ascii_uppercase() {
            'H' => [x + n[0], last[1]],
            'V' => [last[0], y + n[0]],
            'A' => [x + n[5], y + n[6]],
            'Z' => first,
            _ => [x + n[0], y + n[1]],
        };
        match word {
            'M' => first = to,
            'A' | 'a' => arc([last, to], n[0], n[3] > 0.0, n[4] > 0.0, scale, out),
            _ => out.push([last, to]),
        }
        last = to;
    }
}

/// The pieces of the edge of a round box.
fn around([x, y, w, h, q]: [f32; 5], scale: f32, out: &mut Vec<Piece>) {
    let (right, foot) = (x + w, y + h);
    let mut last = [x + q, y];
    for corner in [
        [[right - q, y], [right, y + q]],
        [[right, foot - q], [right - q, foot]],
        [[x + q, foot], [x, foot - q]],
        [[x, y + q], [x + q, y]],
    ] {
        out.push([last, corner[0]]);
        arc(corner, q, false, true, scale, out);
        last = corner[1];
    }
}

/// The pieces of an arc: the longer way around the circle or the shorter,
/// clockwise or not.
fn arc([a, b]: Piece, radius: f32, long: bool, clockwise: bool, scale: f32, out: &mut Vec<Piece>) {
    let (x, y) = ((a[0] - b[0]) / 2.0, (a[1] - b[1]) / 2.0);
    let off = libm::sqrtf((radius * radius / (x * x + y * y) - 1.0).max(0.0));
    let off = if long == clockwise { -off } else { off };
    let middle = [(a[0] + b[0]) / 2.0 + off * y, (a[1] + b[1]) / 2.0 - off * x];
    let angle = |p: Point| libm::atan2f(p[1] - middle[1], p[0] - middle[0]);
    let mut turn = angle(b) - angle(a);
    if clockwise && turn < 0.0 {
        turn += TAU;
    } else if !clockwise && turn > 0.0 {
        turn -= TAU;
    }
    // Enough of them that none is a thirtieth of a pixel off the circle.
    let count = libm::ceilf(turn.abs() * 2.0 * libm::sqrtf(radius * scale)).max(1.0);
    let (sin, cos) = (libm::sinf(turn / count), libm::cosf(turn / count));
    let mut last = a;
    for _ in 1..count as u32 {
        let (x, y) = (last[0] - middle[0], last[1] - middle[1]);
        let next = [middle[0] + x * cos - y * sin, middle[1] + x * sin + y * cos];
        out.push([last, next]);
        last = next;
    }
    out.push([last, b]);
}

/// A line without what lies between two shares of its length.
fn without(line: &[Piece], [from, to]: [f32; 2]) -> Vec<Piece> {
    let long = |[a, b]: &Piece| {
        let (x, y) = (b[0] - a[0], b[1] - a[1]);
        libm::sqrtf(x * x + y * y)
    };
    let whole: f32 = line.iter().map(long).sum();
    let mut out = Vec::with_capacity(line.len() + 1);
    let mut before = 0.0;
    for piece in line {
        let own = long(piece) / whole;
        let at = |share: f32| {
            let ([a, b], t) = (piece, ((share - before) / own).clamp(0.0, 1.0));
            [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
        };
        if from > before {
            out.push([piece[0], at(from)]);
        }
        if to < before + own {
            out.push([at(to), piece[1]]);
        }
        before += own;
    }
    out
}

/// The top left and the lower right of a line.
fn bounds(line: &[Piece]) -> [Point; 2] {
    let start = [[f32::MAX; 2], [f32::MIN; 2]];
    line.iter().flatten().fold(start, |[low, high], p| {
        [
            [low[0].min(p[0]), low[1].min(p[1])],
            [high[0].max(p[0]), high[1].max(p[1])],
        ]
    })
}

/// How much the lines cover of each pixel the square touches, and how much
/// the core does.
struct Cover {
    x: i32,
    y: i32,
    w: usize,
    h: usize,
    /// Where the square begins in the first pixel.
    from: Point,
    cells: Vec<[f32; 2]>,
}

impl Cover {
    fn over(at: Place) -> Self {
        let (x, y) = (libm::floorf(at.x), libm::floorf(at.y));
        let from = [at.x - x, at.y - y];
        let [w, h] = from.map(|v| libm::ceilf(v + at.w) as usize);
        Self {
            x: x as i32,
            y: y as i32,
            w,
            h,
            from,
            cells: vec![[0.0; 2]; w * h],
        }
    }

    /// A line with round ends and corners, `half` its width.
    fn stroke(&mut self, line: &[Piece], half: f32, show: f32) {
        let reach = half + 0.5;
        for &piece in line {
            let [across, down] = self.span(&[piece], reach);
            for y in down {
                for x in across.clone() {
                    let away = away(piece, x, y);
                    if away < reach * reach {
                        let cell = &mut self.cells[y * self.w + x][0];
                        *cell = cell.max((reach - libm::sqrtf(away)).min(1.0) * show);
                    }
                }
            }
        }
    }

    /// The inside of a closed line.
    fn fill(&mut self, line: &[Piece], layer: usize, show: f32) {
        if show <= 0.0 {
            return;
        }
        let [across, down] = self.span(line, 0.5);
        for y in down {
            let py = y as f32 + 0.5;
            for x in across.clone() {
                let px = x as f32 + 0.5;
                let (mut near, mut inside) = (f32::MAX, false);
                for &[a, b] in line {
                    near = near.min(away([a, b], x, y));
                    let passes = (a[1] > py) != (b[1] > py);
                    inside ^= passes && px < a[0] + (py - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
                }
                let near = libm::sqrtf(near);
                let cover = if inside { 0.5 + near } else { 0.5 - near };
                let cell = &mut self.cells[y * self.w + x][layer];
                *cell = cell.max(cover.min(1.0) * show);
            }
        }
    }

    /// The columns and the rows a line may touch.
    fn span(&self, line: &[Piece], reach: f32) -> [Range<usize>; 2] {
        let [low, high] = bounds(line);
        [(0, self.w), (1, self.h)].map(|(axis, side)| {
            let end = (libm::ceilf(high[axis] + reach) as usize).min(side);
            libm::floorf(low[axis] - reach) as usize..end
        })
    }

    /// Lays the lines on an image, and the core over them.
    fn lay(&self, out: &mut Image, ink: Ink) {
        for (row, cells) in self.cells.chunks_exact(self.w).enumerate() {
            let y = self.y + row as i32;
            if !(0..out.h as i32).contains(&y) {
                continue;
            }
            for (col, [line, core]) in cells.iter().enumerate() {
                let x = self.x + col as i32;
                if (0..out.w as i32).contains(&x) {
                    let at = y as usize * out.w + x as usize;
                    out.lay(at, ink.line, line * ink.strength);
                    out.lay(at, ink.tone, core * ink.lit);
                }
            }
        }
    }
}

/// How far the middle of a pixel is from a piece of a line, squared.
#[inline]
fn away([a, b]: Piece, x: usize, y: usize) -> f32 {
    let (x, y) = (x as f32 + 0.5 - a[0], y as f32 + 0.5 - a[1]);
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let long = (dx * dx + dy * dy).max(1e-9);
    let t = ((x * dx + y * dy) / long).clamp(0.0, 1.0);
    let (x, y) = (x - dx * t, y - dy * t);
    x * x + y * y
}
