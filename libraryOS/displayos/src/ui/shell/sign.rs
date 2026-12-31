//! The signs of programs: a few shapes at different depths, and how they
//! move while the pointer is on them.
//!
//! The text a package brings (`share/icon.sign`) begins with the line
//! `kagiroi-sign-v1`. `tone` is the color it is remembered by, six hex
//! digits. Each part begins with `fill <depth> <path>` or
//! `stroke <depth> <width> <path>`; the lines after it say more about it:
//!
//! ```text
//! kagiroi-sign-v1
//! tone 9a85ff
//! fill 1 M19.5 14L13 21Z      a path of M, L, C and Z, on 24 by 24
//!  lift                       it casts a shadow on what is behind it
//!  from 0 0 .62 1 0           at rest: moved, scaled (x and y), turned
//!  to -.8 -.9 1.12 1.12 0     while the pointer is on the sign
//!  about 13 14                the point it is scaled and turned about
//!  wait 90                    milliseconds it sets out later
//!  show .55 1                 how strong it is at rest, and then
//! ```
//!
//! A depth is `1` (in front, the brightest), `2`, `3` (the farthest) or `w`
//! (paper). The colors follow from the tone, so that every sign on a dock is
//! lit from the same side.

use super::pixels::{Image, Place, Rgb, mix};
use alloc::vec;
use alloc::vec::Vec;

/// The longest text that is read, and the most a sign may hold.
pub const SIGN_MAX_BYTES: usize = 8 * 1024;
pub const SIGN_MAX_PARTS: usize = 16;
const MAX_POINTS: usize = 2048;
/// A curve becomes this many straight pieces.
const PIECES: usize = 10;
/// The side of the square a sign is drawn on.
const SIDE: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    x: f32,
    y: f32,
    sx: f32,
    sy: f32,
    turn: f32,
}

impl Pose {
    const REST: Self = Self {
        x: 0.0,
        y: 0.0,
        sx: 1.0,
        sy: 1.0,
        turn: 0.0,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Depth {
    Front,
    Middle,
    Back,
    Paper,
}

#[derive(Clone, Debug, PartialEq)]
struct Part {
    depth: Depth,
    /// The width of its line; `None` for a filled shape.
    stroke: Option<f32>,
    /// Its outlines, as points on the square.
    lines: Lines,
    lift: bool,
    from: Pose,
    to: Pose,
    about: [f32; 2],
    wait_ms: u16,
    show: [f32; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sign {
    pub tone: Rgb,
    parts: Vec<Part>,
}

impl Sign {
    /// Reads the text of a sign; `None` when it is not one, or holds more
    /// than a sign may.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > SIGN_MAX_BYTES {
            return None;
        }
        let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        if lines.next()? != "kagiroi-sign-v1" {
            return None;
        }
        let mut sign = Self {
            tone: [0xB9, 0xBF, 0xD0],
            parts: Vec::new(),
        };
        let mut points = 0;
        for line in lines {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            let rest = rest.trim();
            match word {
                "tone" => sign.tone = color(rest)?,
                "fill" | "stroke" => {
                    let (depth, rest) = rest.split_once(' ')?;
                    let (stroke, path) = if word == "stroke" {
                        let (width, path) = rest.trim_start().split_once(' ')?;
                        (Some(number(width)?.clamp(0.1, SIDE)), path)
                    } else {
                        (None, rest)
                    };
                    let lines = outline(path)?;
                    points += lines.iter().map(Vec::len).sum::<usize>();
                    if sign.parts.len() >= SIGN_MAX_PARTS || points > MAX_POINTS {
                        return None;
                    }
                    sign.parts.push(Part {
                        depth: match depth {
                            "1" => Depth::Front,
                            "2" => Depth::Middle,
                            "3" => Depth::Back,
                            "w" => Depth::Paper,
                            _ => return None,
                        },
                        stroke,
                        lines,
                        lift: false,
                        from: Pose::REST,
                        to: Pose::REST,
                        about: [SIDE / 2.0; 2],
                        wait_ms: 0,
                        show: [1.0; 2],
                    });
                }
                _ => sign.parts.last_mut()?.say(word, rest)?,
            }
        }
        (!sign.parts.is_empty()).then_some(sign)
    }

    /// A sign that stands still, of outlines that are all in front: each is
    /// filled, or a line that wide.
    pub(super) fn plain(outlines: impl Iterator<Item = (Option<f32>, Lines)>) -> Self {
        Self {
            tone: [255; 3],
            parts: outlines
                .map(|(stroke, lines)| Part {
                    depth: Depth::Front,
                    stroke,
                    lines,
                    lift: false,
                    from: Pose::REST,
                    to: Pose::REST,
                    about: [SIDE / 2.0; 2],
                    wait_ms: 0,
                    show: [1.0; 2],
                })
                .collect(),
        }
    }

    /// How much of the ink each pixel takes where the sign has one color:
    /// less, the deeper a part lies. The picture is `side` pixels wide and
    /// high, and leaves out `edge` units on every side of the square.
    pub(super) fn one_ink(&self, side: usize, edge: f32) -> Vec<u8> {
        let scale = side as f32 / (SIDE - edge * 2.0);
        let white = Self {
            tone: [255; 3],
            parts: self.parts.clone(),
        };
        let mut out = Image::new(side, side);
        white.paint(&mut out, -edge * scale, -edge * scale, SIDE * scale, &[]);
        // Premultiplied: a color holds both how much is covered and how
        // bright it is there.
        out.px.iter().map(|px| (px >> 8) as u8).collect()
    }

    /// How many parts it has: each moves by an amount of its own.
    pub fn parts(&self) -> usize {
        self.parts.len()
    }

    /// How much later than the pointer part `at` sets out, in milliseconds.
    pub fn wait_ms(&self, at: usize) -> u16 {
        self.parts.get(at).map_or(0, |part| part.wait_ms)
    }

    /// True when the pointer changes nothing about it.
    pub fn is_still(&self) -> bool {
        self.parts
            .iter()
            .all(|part| part.from == part.to && part.show[0] == part.show[1])
    }

    /// Paints it on the square whose top left is (`x`, `y`) and whose side is
    /// `side` pixels. `moved` says how far each part is on its way, 0 at rest
    /// to 1; a spring may go a little past either.
    pub fn paint(&self, out: &mut Image, x: f32, y: f32, side: f32, moved: &[f32]) {
        let scale = side / SIDE;
        if scale <= 0.0 {
            return;
        }
        for (at, part) in self.parts.iter().enumerate() {
            let t = moved.get(at).copied().unwrap_or(0.0).clamp(-0.5, 1.5);
            let show = (part.show[0] + (part.show[1] - part.show[0]) * t).clamp(0.0, 1.0);
            if show <= 0.0 {
                continue;
            }
            let way = Way::new(part, t, x, y, scale);
            let Some(mask) = Mask::of(part, &way, scale, out) else {
                continue;
            };
            if part.lift {
                mask.cast(out, 0.7 * scale, 0.8 * scale, 0.6 * show);
            }
            mask.lay(out, show, &way, inks(self.tone, part.depth));
        }
    }
}

impl Part {
    /// Takes one more line about the part.
    fn say(&mut self, word: &str, rest: &str) -> Option<()> {
        let mut values = rest.split_ascii_whitespace().map(number);
        let mut next = || values.next().flatten();
        match word {
            "lift" => self.lift = true,
            "from" | "to" => {
                let pose = Pose {
                    x: next()?,
                    y: next()?,
                    sx: next()?,
                    sy: next()?,
                    turn: next()?,
                };
                if word == "from" {
                    self.from = pose;
                } else {
                    self.to = pose;
                }
            }
            "about" => self.about = [next()?, next()?],
            "wait" => self.wait_ms = next()?.clamp(0.0, 1000.0) as u16,
            "show" => self.show = [next()?, next()?],
            _ => return None,
        }
        Some(())
    }
}

/// Six hex digits.
fn color(text: &str) -> Option<Rgb> {
    if text.len() != 6 || !text.is_ascii() {
        return None;
    }
    let part = |at: usize| u8::from_str_radix(&text[at..at + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

fn number(text: &str) -> Option<f32> {
    text.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && libm::fabsf(*v) <= 1000.0)
}

/// Outlines, each as the points it goes through.
pub(super) type Lines = Vec<Vec<[f32; 2]>>;

/// The outlines of a path of `M`, `L`, `C` and `Z`.
pub(super) fn outline(path: &str) -> Option<Lines> {
    let mut out: Lines = Vec::new();
    let mut rest = path.trim();
    let mut count = 0;
    while let Some(word) = rest.chars().next() {
        rest = &rest[word.len_utf8()..];
        let end = rest
            .find(|c: char| c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let mut values = [0.0_f32; 6];
        let mut n = 0;
        for value in rest[..end].split_ascii_whitespace() {
            *values.get_mut(n)? = number(value)?;
            n += 1;
        }
        rest = &rest[end..];
        match (word, n) {
            ('M', 2) => out.push(vec![[values[0], values[1]]]),
            ('L', 2) => out.last_mut()?.push([values[0], values[1]]),
            ('C', 6) => {
                let line = out.last_mut()?;
                let [x0, y0] = *line.last()?;
                let [x1, y1, x2, y2, x3, y3] = values;
                for piece in 1..=PIECES {
                    let t = piece as f32 / PIECES as f32;
                    let u = 1.0 - t;
                    let [a, b, c, d] = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                    line.push([
                        a * x0 + b * x1 + c * x2 + d * x3,
                        a * y0 + b * y1 + c * y2 + d * y3,
                    ]);
                }
            }
            ('Z', 0) => {
                let line = out.last_mut()?;
                let first = *line.first()?;
                line.push(first);
            }
            _ => return None,
        }
        count += 1;
        if count > MAX_POINTS {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Where a part's points go: a matrix and a move, and the way back for the
/// light, which moves with the part.
struct Way {
    m: [f32; 4],
    to: [f32; 2],
    /// How much further down on the square a pixel to the right and a pixel
    /// below lie, and where the first pixel does.
    down: [f32; 3],
}

impl Way {
    fn new(part: &Part, t: f32, x: f32, y: f32, scale: f32) -> Self {
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let (a, b) = (&part.from, &part.to);
        let pose = Pose {
            x: lerp(a.x, b.x),
            y: lerp(a.y, b.y),
            sx: lerp(a.sx, b.sx),
            sy: lerp(a.sy, b.sy),
            turn: lerp(a.turn, b.turn).to_radians(),
        };
        let (sin, cos) = (libm::sinf(pose.turn), libm::cosf(pose.turn));
        let m = [
            cos * pose.sx * scale,
            -sin * pose.sy * scale,
            sin * pose.sx * scale,
            cos * pose.sy * scale,
        ];
        let [ox, oy] = part.about;
        let to = [
            x + (ox + pose.x) * scale - (m[0] * ox + m[1] * oy),
            y + (oy + pose.y) * scale - (m[2] * ox + m[3] * oy),
        ];
        let det = m[0] * m[3] - m[1] * m[2];
        let down = if libm::fabsf(det) < 1e-6 {
            [0.0, 0.0, SIDE / 2.0]
        } else {
            let (dx, dy) = (-m[2] / det, m[0] / det);
            [dx, dy, -(dx * to[0] + dy * to[1])]
        };
        Self { m, to, down }
    }

    fn go(&self, p: [f32; 2]) -> [f32; 2] {
        [
            self.m[0] * p[0] + self.m[1] * p[1] + self.to[0],
            self.m[2] * p[0] + self.m[3] * p[1] + self.to[1],
        ]
    }
}

/// How much of each pixel a part covers, over the pixels it touches.
struct Mask {
    x: i32,
    y: i32,
    w: usize,
    h: usize,
    cover: Vec<f32>,
}

impl Mask {
    fn of(part: &Part, way: &Way, scale: f32, out: &Image) -> Option<Self> {
        let lines: Lines = part
            .lines
            .iter()
            .map(|line| line.iter().map(|p| way.go(*p)).collect())
            .collect();
        let half = part.stroke.map(|width| width * scale / 2.0);
        // Room for the line's width, the soft edge and the shadow.
        let room = half.unwrap_or(0.0) + 1.5 + if part.lift { 3.5 * scale } else { 0.0 };
        let (mut low, mut high) = ([f32::MAX; 2], [f32::MIN; 2]);
        for p in lines.iter().flatten() {
            for axis in 0..2 {
                low[axis] = low[axis].min(p[axis]);
                high[axis] = high[axis].max(p[axis]);
            }
        }
        // A part far off the image is not painted; one that reaches over its
        // edge is, and cut there when it is laid down.
        let far = |v: f32, side: usize| v > side as f32 + 64.0;
        if low[0] > high[0]
            || far(low[0], out.w)
            || far(low[1], out.h)
            || high[0] < -64.0
            || high[1] < -64.0
        {
            return None;
        }
        let x = libm::floorf(low[0] - room) as i32;
        let y = libm::floorf(low[1] - room) as i32;
        let w = (libm::ceilf(high[0] + room) as i32 - x).clamp(1, 4096) as usize;
        let h = (libm::ceilf(high[1] + room) as i32 - y).clamp(1, 4096) as usize;
        let mut mask = Self {
            x,
            y,
            w,
            h,
            cover: vec![0.0; w * h],
        };
        let own = |p: [f32; 2]| [p[0] - x as f32, p[1] - y as f32];
        for line in &lines {
            match half {
                Some(half) => {
                    for pair in line.windows(2) {
                        mask.stroke(own(pair[0]), own(pair[1]), half);
                    }
                }
                None => {
                    for pair in line.windows(2) {
                        mask.edge(own(pair[0]), own(pair[1]));
                    }
                    // An outline left open is closed by a straight line.
                    if let (Some(first), Some(last)) = (line.first(), line.last()) {
                        mask.edge(own(*last), own(*first));
                    }
                }
            }
        }
        if half.is_none() {
            // The edges left the change of cover in each pixel: along a row
            // they add up to the cover itself.
            for row in mask.cover.chunks_exact_mut(w) {
                let mut sum = 0.0;
                for cell in row {
                    sum += *cell;
                    *cell = libm::fabsf(sum).min(1.0);
                }
            }
        }
        Some(mask)
    }

    /// Adds the signed area to the right of an edge, pixel by pixel.
    fn edge(&mut self, a: [f32; 2], b: [f32; 2]) {
        if a[1] == b[1] {
            return;
        }
        let (sign, top, foot) = if a[1] < b[1] {
            (1.0, a, b)
        } else {
            (-1.0, b, a)
        };
        let slope = (foot[0] - top[0]) / (foot[1] - top[1]);
        let first = libm::floorf(top[1]).max(0.0) as usize;
        let last = (libm::ceilf(foot[1]).max(0.0) as usize).min(self.h);
        for y in first..last {
            let y0 = top[1].max(y as f32);
            let y1 = foot[1].min(y as f32 + 1.0);
            let high = y1 - y0;
            if high <= 0.0 {
                continue;
            }
            let xa = top[0] + (y0 - top[1]) * slope;
            let xb = top[0] + (y1 - top[1]) * slope;
            let (left, right) = if xa < xb { (xa, xb) } else { (xb, xa) };
            let left = left.clamp(0.0, (self.w - 1) as f32);
            let right = right.clamp(left, (self.w - 1) as f32);
            let row = y * self.w;
            let from = left as usize;
            let to = right as usize;
            let whole = sign * high;
            if from == to {
                let middle = (left + right) / 2.0 - from as f32;
                self.add(row + from, whole * (1.0 - middle));
                self.add(row + from + 1, whole * middle);
                continue;
            }
            // The edge crosses several pixels of this row: each takes the
            // area to its right, less what those before it took.
            let across = right - left;
            let mut before = 0.0;
            for col in from..=to {
                // The mean cover of pixel `col` by what lies right of the
                // edge.
                let end = col as f32 + 1.0;
                let start = left.max(col as f32);
                let stop = right.min(end);
                let inside = stop - start;
                let share = inside / across;
                let passed = (start - left).max(0.0) / across;
                let cover = passed + share * (end - (start + stop) / 2.0);
                self.add(row + col, whole * (cover - before));
                before = cover;
            }
            self.add(row + to + 1, whole * (1.0 - before));
        }
    }

    #[inline]
    fn add(&mut self, at: usize, amount: f32) {
        if let Some(cell) = self.cover.get_mut(at) {
            *cell += amount;
        }
    }

    /// A line with round ends, `half` its width.
    fn stroke(&mut self, a: [f32; 2], b: [f32; 2], half: f32) {
        let reach = half + 1.0;
        let from = |v: f32| libm::floorf(v - reach).max(0.0) as usize;
        let to = |v: f32, side: usize| (libm::ceilf(v + reach).max(0.0) as usize).min(side);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let long = dx * dx + dy * dy;
        for y in from(a[1].min(b[1]))..to(a[1].max(b[1]), self.h) {
            let py = y as f32 + 0.5 - a[1];
            for x in from(a[0].min(b[0]))..to(a[0].max(b[0]), self.w) {
                let px = x as f32 + 0.5 - a[0];
                let t = if long > 0.0 {
                    ((px * dx + py * dy) / long).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (ex, ey) = (px - dx * t, py - dy * t);
                let away = ex * ex + ey * ey;
                if away < reach * reach {
                    let cover = (half - libm::sqrtf(away) + 0.5).clamp(0.0, 1.0);
                    let cell = &mut self.cover[y * self.w + x];
                    *cell = cell.max(cover);
                }
            }
        }
    }

    /// Lays the part down, lit from above.
    fn lay(&self, out: &mut Image, show: f32, way: &Way, inks: (Rgb, Rgb)) {
        // The light in steps: a color for each, made once.
        let steps: [Rgb; 33] = core::array::from_fn(|at| mix(inks.0, inks.1, at as f32 / 32.0));
        self.each(out, 0, |out, at, x, y, cover| {
            let down = way.down[0] * x + way.down[1] * y + way.down[2];
            let t = ((down - 2.0) / 20.0).clamp(0.0, 1.0);
            out.lay(at, steps[(t * 32.0) as usize], cover * show);
        });
    }

    /// The shadow it casts on what is behind it.
    fn cast(&self, out: &mut Image, fall: f32, soft: f32, strength: f32) {
        let mut soft_cover = self.cover.clone();
        let reach = libm::roundf(soft).max(1.0) as usize;
        let mut line = vec![0.0; self.w.max(self.h)];
        for _ in 0..2 {
            for row in 0..self.h {
                blur(&mut soft_cover, row * self.w, 1, self.w, reach, &mut line);
            }
            for col in 0..self.w {
                blur(&mut soft_cover, col, self.w, self.h, reach, &mut line);
            }
        }
        let shade = Self {
            cover: soft_cover,
            ..*self
        };
        shade.each(out, libm::roundf(fall) as i32, |out, at, _, _, cover| {
            out.lay(at, [0; 3], cover * strength);
        });
    }

    /// Goes over the covered pixels that lie on `out`, `fall` lower.
    fn each(
        &self,
        out: &mut Image,
        fall: i32,
        mut f: impl FnMut(&mut Image, usize, f32, f32, f32),
    ) {
        let (w, h) = (out.w as i32, out.h as i32);
        for row in 0..self.h {
            let y = self.y + row as i32 + fall;
            if !(0..h).contains(&y) {
                continue;
            }
            let first = (-self.x).max(0) as usize;
            let last = (w - self.x).clamp(0, self.w as i32) as usize;
            for col in first..last {
                let cover = self.cover[row * self.w + col];
                if cover > 0.002 {
                    let x = self.x + col as i32;
                    let at = y as usize * out.w + x as usize;
                    f(out, at, x as f32 + 0.5, y as f32 + 0.5, cover);
                }
            }
        }
    }
}

/// A row or a column (`step` apart), each cell the mean of those within
/// `reach`.
fn blur(cells: &mut [f32], from: usize, step: usize, count: usize, reach: usize, line: &mut [f32]) {
    for (at, value) in line.iter_mut().take(count).enumerate() {
        *value = cells[from + at * step];
    }
    let share = 1.0 / (reach * 2 + 1) as f32;
    let mut sum: f32 = line[..reach.min(count)].iter().sum();
    for at in 0..count {
        if at + reach < count {
            sum += line[at + reach];
        }
        if at > reach {
            sum -= line[at - reach - 1];
        }
        cells[from + at * step] = (sum * share).max(0.0);
    }
}

/// The color of a depth at the top and at the foot of the square.
fn inks(tone: Rgb, depth: Depth) -> (Rgb, Rgb) {
    let white = [255; 3];
    let dark = [24, 24, 28];
    match depth {
        Depth::Front => (mix(tone, white, 0.74), mix(tone, white, 0.3)),
        Depth::Middle => (mix(tone, dark, 0.06), mix(tone, dark, 0.24)),
        Depth::Back => (mix(tone, dark, 0.26), mix(tone, dark, 0.48)),
        Depth::Paper => (white, mix(tone, white, 0.62)),
    }
}

impl Image {
    /// The plate a sign stands on: a dark glass block, `unit` pixels to a
    /// unit of the desktop, with the sign's tone rising from its foot.
    pub fn plate(&mut self, at: Place, tone: Rgb, unit: f32) {
        let radius = at.w.min(at.h) * 0.24;
        self.shadow(at, radius, (0.0, 3.0 * unit), 7.0 * unit, 0.5);
        let steps = [[0x46, 0x46, 0x4D], [0x2B, 0x2B, 0x30], [0x1C, 0x1C, 0x20]];
        self.round(at, radius, |t| {
            let color = if t < 0.48 {
                mix(steps[0], steps[1], t / 0.48)
            } else {
                mix(steps[1], steps[2], (t - 0.48) / 0.52)
            };
            (color, 1.0)
        });
        self.glow_inside(
            at,
            radius,
            (at.x + at.w / 2.0, at.y + at.h * 1.12),
            (at.w * 0.9, at.h * 0.62),
            tone,
            0.34,
        );
        self.outline(at, radius, unit.max(1.0), [255; 3], 0.07);
        self.top_light(at, radius, unit.max(1.0), 0.26);
    }
}
