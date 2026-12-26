//! Marks the terminal draws as strokes because its faces do not have them:
//! the check mark the shell's prompt shows after a command that went well.
//! Pure, so host tests include it by path.

/// Half the stroke's width, as a part of the cell's width: about a pixel
/// and a half wide in a cell 9 pixels wide.
const HALF_STROKE: f32 = 0.085;

/// The stroke of `ch`: a path through points given as parts of the cell's
/// width and height. `None` for a character the faces draw.
fn path(ch: char) -> Option<&'static [(f32, f32)]> {
    match ch {
        // ✓ CHECK MARK, across the height of a small letter.
        '\u{2713}' => Some(&[(0.16, 0.56), (0.40, 0.75), (0.86, 0.28)]),
        _ => None,
    }
}

/// Whether `ch` is a mark drawn here.
pub fn draws(ch: char) -> bool {
    path(ch).is_some()
}

/// How much of pixel (`x`, `y`) of a cell `w` x `h` pixels wide the stroke
/// of `ch` covers, 0..=255, from 4 x 4 samples; 0 for a character that is
/// no mark drawn here.
pub fn cover(ch: char, (w, h): (usize, usize), (x, y): (usize, usize)) -> u8 {
    let Some(path) = path(ch) else {
        return 0;
    };
    let (w, h) = (w as f32, h as f32);
    let reach = (w * HALF_STROKE) * (w * HALF_STROKE);
    let near = |px: f32, py: f32| {
        path.windows(2).any(|pair| {
            let (ax, ay) = (pair[0].0 * w, pair[0].1 * h);
            let (dx, dy) = (pair[1].0 * w - ax, pair[1].1 * h - ay);
            let along = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            let (ex, ey) = (px - ax - along * dx, py - ay - along * dy);
            ex * ex + ey * ey <= reach
        })
    };
    let mut hits = 0u32;
    for sy in 0..4 {
        for sx in 0..4 {
            let px = x as f32 + (sx as f32 + 0.5) / 4.0;
            let py = y as f32 + (sy as f32 + 0.5) / 4.0;
            hits += u32::from(near(px, py));
        }
    }
    (hits * 255 / 16) as u8
}

/// How a block's mark is drawn: the ring of dots of a command that runs,
/// its head at `step` of the eight places around; or how it went, grown
/// by `scale` and `alpha` sixteenths strong while it lands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MarkForm {
    Spin(usize),
    Ended { how: Ended, scale: f32, alpha: u32 },
}

/// How a command went, as its mark says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// Status 0: a filled disc.
    Ok,
    /// Another status: a ring.
    Bad,
    /// No status known: a small soft disc.
    Unknown,
}

impl MarkForm {
    /// The mark at rest.
    pub const fn at_rest(how: Ended) -> Self {
        Self::Ended {
            how,
            scale: 1.0,
            alpha: 16,
        }
    }
}

/// The colors of the marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkColors {
    pub run: [u8; 3],
    pub ring: [u8; 3],
    pub ok: [u8; 3],
    pub bad: [u8; 3],
    pub soft: [u8; 3],
}

/// The ring turns once in this time (`.mk.run`).
pub const SPIN_MS: u64 = 700;
/// Places of the ring's head in a turn.
pub const SPIN_STEPS: u64 = 8;
/// How long an ended mark takes to land (`.mk.ok`, `.mk.bad`).
pub const POP_MS: u64 = 360;
/// How much larger a mark starts when it lands, and how strong.
const POP_SCALE: f32 = 2.2;
const POP_ALPHA: f32 = 0.2;

/// The eight places of the ring, clockwise from the top, as steps of a
/// mark's radius from its center.
const RING: [(i32, i32); 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];

/// The ring's head at `now_ms`, and when it moves on.
pub fn spin_step(now_ms: u64) -> (usize, u64) {
    let turn = now_ms.saturating_mul(SPIN_STEPS) / SPIN_MS;
    let next = ((turn + 1) * SPIN_MS).div_ceil(SPIN_STEPS);
    ((turn % SPIN_STEPS) as usize, next)
}

/// The form of a mark that is landing, `eased` along the spring of its
/// landing (`motion::ease_spring` of its progress).
pub fn landing(how: Ended, eased: f32) -> MarkForm {
    // A pending asynchronous result uses a three-pixel radius. At that
    // size the spring's undershoot flips the same edge samples off and
    // back on. Settle at the first crossing until a result is available.
    let eased = if how == Ended::Unknown {
        eased.min(1.0)
    } else {
        eased
    };
    MarkForm::Ended {
        how,
        scale: POP_SCALE + (1.0 - POP_SCALE) * eased,
        alpha: ((POP_ALPHA + (1.0 - POP_ALPHA) * eased).clamp(0.0, 1.0) * 16.0 + 0.5) as u32,
    }
}

/// Keep the radius spring, but fade a known outcome in with the clock.
/// Driving both with the spring made the same two edge patterns alternate
/// around its turning point, once the opacity had already saturated.
pub fn landing_at(how: Ended, eased: f32, elapsed_ms: u64) -> MarkForm {
    if elapsed_ms >= POP_MS {
        return MarkForm::at_rest(how);
    }
    let mut form = landing(how, eased);
    if how != Ended::Unknown
        && let MarkForm::Ended { alpha, .. } = &mut form
    {
        *alpha = 3 + (13 * elapsed_ms / POP_MS) as u32;
    }
    form
}

fn blend(buf: &mut [u32], stride: usize, x: i32, y: i32, rgb: [u8; 3], cover: u32) {
    if x < 0 || y < 0 || x as usize >= stride || cover == 0 {
        return;
    }
    let Some(px) = buf.get_mut(y as usize * stride + x as usize) else {
        return;
    };
    let [_, r, g, b] = px.to_be_bytes();
    let cover = cover.min(16);
    let mix = |a: u8, c: u8| ((u32::from(a) * (16 - cover) + u32::from(c) * cover) / 16) as u8;
    *px = u32::from_be_bytes([255, mix(r, rgb[0]), mix(g, rgb[1]), mix(b, rgb[2])]);
}

/// Paints `form` centered on the pixel corner `center` over what `buf`
/// holds, inside `clip` (left, top, right, bottom; right and bottom out).
/// `radius` is that of a mark at rest, 4 units of the display's scale: an
/// ended mark is a disc or a ring of it, its edges covered by 4x4 samples,
/// and the ring's dots are half of it square on a lattice that far apart.
pub fn paint_mark(
    buf: &mut [u32],
    stride: usize,
    clip: (i32, i32, i32, i32),
    (cx, cy): (i32, i32),
    radius: i32,
    form: MarkForm,
    colors: &MarkColors,
) {
    let inside = |x: i32, y: i32| x >= clip.0 && y >= clip.1 && x < clip.2 && y < clip.3;
    match form {
        MarkForm::Spin(step) => {
            let head = step % RING.len();
            let trail = (head + RING.len() - 1) % RING.len();
            for (at, (dx, dy)) in RING.iter().enumerate() {
                let (rgb, cover) = if at == head {
                    (colors.run, 16)
                } else if at == trail {
                    (colors.run, 7)
                } else {
                    (colors.ring, 9)
                };
                let side = radius / 2;
                let (x0, y0) = (cx + radius * dx - side / 2, cy + radius * dy - side / 2);
                for y in y0..y0 + side {
                    for x in x0..x0 + side {
                        if inside(x, y) {
                            blend(buf, stride, x, y, rgb, cover);
                        }
                    }
                }
            }
        }
        MarkForm::Ended { how, scale, alpha } => {
            let full = radius as f32 * scale;
            let (radius, ring, rgb) = match how {
                Ended::Ok => (full, 0.0, colors.ok),
                Ended::Bad => (full, full / 2.0, colors.bad),
                Ended::Unknown => (full * 0.75, 0.0, colors.soft),
            };
            let outer = radius * radius;
            let inner = if ring > 0.0 {
                let r = (radius - ring).max(0.0);
                r * r
            } else {
                -1.0
            };
            let reach = radius.max(0.0) as i32 + 2;
            for y in cy - reach..cy + reach {
                for x in cx - reach..cx + reach {
                    if !inside(x, y) {
                        continue;
                    }
                    let mut cover = 0u32;
                    for sy in 0..4 {
                        for sx in 0..4 {
                            let dx = x as f32 + (sx as f32 + 0.5) / 4.0 - cx as f32;
                            let dy = y as f32 + (sy as f32 + 0.5) / 4.0 - cy as f32;
                            let d = dx * dx + dy * dy;
                            if d <= outer && d > inner {
                                cover += 1;
                            }
                        }
                    }
                    blend(buf, stride, x, y, rgb, cover * alpha.min(16) / 16);
                }
            }
        }
    }
}
