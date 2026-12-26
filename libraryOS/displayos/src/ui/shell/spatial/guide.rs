//! Soranowa's 40 original folded faces, viewed through each scene's original lens.
use super::super::{
    ShellRect,
    paint::{self, Surface},
};
use super::{World, camera::Camera};

const POSES: usize = 3 * 16;
const MODEL: &[u8; 4 * (POSES + 40 * 15)] =
    include_bytes!("../../../../assets/spatial/crane.f32le");

fn value(i: usize) -> f32 {
    let b = 4 * i;
    f32::from_le_bytes([MODEL[b], MODEL[b + 1], MODEL[b + 2], MODEL[b + 3]])
}

struct Stroke {
    flutter: f32,
    counter: f32,
    lift: f32,
    pitch: f32,
    roll: f32,
}

// Evaluate from the playhead alone, even when seeking backwards. A broad
// cos^8 envelope separates a short powered stroke from a long glide. The
// shoulders lead the paper by 0.44 radians of the stroke. Both wings pivot
// as rigid sheets on (0, .12, z), including every duplicate seam vertex.
fn stroke(time: f32, period: f32, bank: f32) -> Stroke {
    let phase = core::f32::consts::TAU * (time / period - 0.25);
    let (s, c) = libm::sincosf(phase);
    let gust = 0.5 + 0.5 * c;
    let thrust = gust * gust * gust * gust;
    let drive = 4. * phase;
    let wing = libm::sinf(drive - 0.44);
    let drift = 2. * s * c;
    Stroke {
        flutter: 0.046 + 0.029 * drift + thrust * (0.086 - 0.218 * wing) - 0.018 * wing,
        counter: -0.067 * bank * (1. - 0.58 * thrust),
        lift: 0.047 * drift + 0.077 * thrust * libm::sinf(drive),
        pitch: 0.014 * c + 0.045 * thrust * libm::cosf(drive),
        roll: 0.42 * bank + 0.024 * s,
    }
}

/// Identical view-space rows and hinge for the GPU pass and CPU fallback.
pub(super) fn pose(area: ShellRect, world: World, cam: &Camera, time: f32) -> [f32; 16] {
    let ink = world == World::Ink;
    let film = cam.shot.filter(|_| ink);
    let docking = cam.docking;
    let preset = if world == World::Internet {
        World::Corridor
    } else {
        world
    };
    let m = |i: usize| film.map_or_else(|| value(preset as usize * 16 + i), |key| key.value(9 + i));
    let k = if world == World::Internet {
        0.54 - 0.20 * docking
    } else if ink {
        (0.604 * area.w as f32 / area.h as f32).min(1.)
    } else {
        0.96
    };
    let motion = film.map_or_else(
        || stroke(time, cam.guide_period, cam.guide_bank),
        |key| Stroke {
            flutter: key.value(8),
            counter: 0.,
            lift: 0.,
            pitch: 0.,
            roll: 0.,
        },
    );
    let lift = if ink { 0. } else { motion.lift };
    let mut rows = [
        m(0) * k,
        m(4) * k,
        m(8) * k,
        m(12) * k + docking * (1.13 * area.w as f32 / area.h as f32).min(2.1),
        m(1) * k,
        m(5) * k,
        m(9) * k,
        m(13) + lift
            - if world == World::Internet {
                0.48 + 0.25 * docking
            } else {
                0.
            },
        -m(2) * k,
        -m(6) * k,
        -m(10) * k,
        -m(14),
        motion.flutter,
        motion.counter,
        0.,
        0.,
    ];
    if film.is_none() {
        // Local pitch first, then a view-space bank about the body. Leave
        // all translations alone, especially the Internet docking anchor.
        let (s, c) = libm::sincosf(motion.pitch);
        for i in [0, 4, 8] {
            let (y, z) = (rows[i + 1], rows[i + 2]);
            rows[i + 1] = c * y + s * z;
            rows[i + 2] = c * z - s * y;
        }
        let (s, c) = libm::sincosf(motion.roll);
        for i in 0..3 {
            let (a, b) = (rows[i], rows[i + 4]);
            rows[i] = c * a - s * b;
            rows[i + 4] = s * a + c * b;
        }
    }
    rows
}

fn folded(i: usize, rows: &[f32; 16]) -> [f32; 3] {
    let side = value(i + 4);
    let (s, c) = libm::sincosf(side * rows[12] + side.abs() * rows[13]);
    let x = value(i) * c - (value(i + 1) - 0.12) * s;
    let y = value(i) * s + (value(i + 1) - 0.12) * c + 0.12;
    let z = value(i + 2);
    let axis = |j: usize| rows[j] * x + rows[j + 1] * y + rows[j + 2] * z + rows[j + 3];
    [axis(0), axis(4), axis(8)]
}

// The small software proxy also samples the moving face normal. Use a
// two-sided key because the mirrored paper has opposite winding.
fn irradiance([a, b, c]: [[f32; 3]; 3]) -> f32 {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let x = u[1] * v[2] - u[2] * v[1];
    let y = u[2] * v[0] - u[0] * v[2];
    let z = u[0] * v[1] - u[1] * v[0];
    (0.32 * x + 0.85 * y + 0.43 * z).abs() / libm::sqrtf((x * x + y * y + z * z).max(1e-18))
}

// The two broad upper wing faces each carry one five-petal crest and
// three waves. Barycentric coordinates keep every stroke inside the sheet.
// Restrict the proxy to the existing line and triangle brush vocabulary.
fn print_wing(s: &mut Surface<'_>, [a, b, c]: [[f32; 2]; 3], thickness: f32) {
    let (ux, uy) = (b[0] - a[0], b[1] - a[1]);
    let (vx, vy) = (c[0] - a[0], c[1] - a[1]);
    let area = (ux * vy - uy * vx).abs();
    let alpha = (168. * ((area - 140.) / 900.).clamp(0., 1.)) as u8;
    if alpha == 0 {
        return;
    }
    let point = |u: f32, v: f32| [a[0] + u * ux + v * vx, a[1] + u * uy + v * vy];
    let gold = [255, 231, 157];
    for r in [0.075, 0.119, 0.163] {
        let mut prev = point(0.23 - r, 0.41 + r);
        for j in 1..=8 {
            let (sn, cs) = libm::sincosf(j as f32 * core::f32::consts::FRAC_PI_8);
            let next = point(0.23 - r * cs, 0.41 + r * (cs - 1.38 * sn));
            paint::line(
                s,
                (prev[0], prev[1]),
                (next[0], next[1]),
                thickness,
                gold,
                alpha,
            );
            prev = next;
        }
    }
    let petal = |angle: f32, radius: f32| {
        let (sn, cs) = libm::sincosf(angle);
        point(0.57 + radius * cs, 0.21 + radius * (1.6 * sn - cs))
    };
    let center = point(0.57, 0.21);
    for j in 0..5 {
        let angle = j as f32 * (core::f32::consts::TAU / 5.);
        let tip = petal(angle, 0.098);
        for d in [-0.52, 0.52] {
            paint::triangle(
                s,
                [center, tip, petal(angle + d, 0.062)],
                [255, 249, 220],
                alpha,
            );
        }
    }
}

pub(super) fn draw(s: &mut Surface<'_>, area: ShellRect, cam: &Camera, world: World, time: f32) {
    let rows = pose(area, world, cam, time);
    let ink = world == World::Ink;
    let line = (area.h as f32 * 0.00076).clamp(0.72, 1.8);
    let mut faces = core::array::from_fn::<_, 40, _>(|id| {
        let i = POSES + 15 * id;
        let p = [i, i + 5, i + 10].map(|v| folded(v, &rows));
        let points = p.map(|[x, y, z]| cam.screen([x, -y, z]));
        let depth = p[0][2] + p[1][2] + p[2][2];
        (points, depth, value(i + 3), irradiance(p))
    });
    faces.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
    for ([a, b, c], _, shade, light) in faces {
        let color = paint::mix(
            [119, 23, 28],
            if ink { [255, 82, 32] } else { [255, 148, 44] },
            shade * (0.68 + 0.4 * light),
        );
        paint::triangle(s, [a, b, c], color, 255);
        if shade > 1. {
            let midpoint = |[x, y]: [f32; 2]| [x + 0.56 * (b[0] - x), y + 0.56 * (b[1] - y)];
            let sun = paint::mix(color, [255, 218, 122], if ink { 0.22 } else { 0.62 });
            paint::triangle(s, [midpoint(a), b, midpoint(c)], sun, 255);
            print_wing(s, [a, b, c], line);
        }
        let edge = paint::mix([235, 115, 48], [255, 247, 192], 0.56 * shade + 0.44 * light);
        for ([x, y], [u, v]) in [(a, b), (b, c), (c, a)] {
            paint::line(s, (x, y), (u, v), line, edge, 230);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Navigation;
    use super::*;

    const AREA: ShellRect = ShellRect {
        x: 0,
        y: 0,
        w: 3840,
        h: 2160,
    };

    #[test]
    fn the_two_rigid_wings_share_the_body_hinge_throughout_a_stroke() {
        let world = World::Nexus;
        let mesh = world.mesh().unwrap();
        let mut cam = Camera::new(AREA, &mesh, &Navigation::REST, 0);
        let length = |a: [f32; 3], b: [f32; 3]| {
            let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
            libm::sqrtf(d[0] * d[0] + d[1] * d[1] + d[2] * d[2])
        };
        let baseline = pose(AREA, world, &cam, 0.);
        let head = POSES + 10;
        let tail = POSES + 20;
        for bank in [-1., 0., 1.] {
            cam.guide_bank = bank;
            for frame in 0..=360 {
                let rows = pose(AREA, world, &cam, frame as f32 / 60.);
                assert!(rows[12] - rows[13].abs() > -0.17);
                assert!(rows[12] + rows[13].abs() < 0.44);
                assert!(rows[13] * bank <= 0.);
                for side in [17, 37] {
                    let hinge = POSES + 15 * side;
                    assert_eq!(folded(hinge, &rows), folded(head, &rows));
                    assert_eq!(folded(hinge + 5, &rows), folded(tail, &rows));
                    for i in [hinge, hinge + 15, hinge + 30] {
                        for (j, k) in [(i, i + 5), (i + 5, i + 10), (i + 10, i)] {
                            let rest = length(folded(j, &baseline), folded(k, &baseline));
                            let now = length(folded(j, &rows), folded(k, &rows));
                            assert!((now - rest).abs() < 0.00001);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn retargeting_and_pausing_a_manual_turn_preserve_the_paper_bank() {
        let still = Navigation::REST;
        let mesh = still.world.mesh().unwrap();
        let at = |nav: &Navigation, now| Camera::new(AREA, &mesh, nav, now).guide_bank;
        let mut right = still;
        right.move_by(0, true, 512);
        right.begin(&still, 100, true);
        assert_eq!(at(&right, 100), 0.);
        let bank = at(&right, 310);
        assert!(bank > 0.12);
        let mut left = still;
        left.begin(&right, 310, true);
        assert_eq!(at(&left, 310), bank);
        assert_eq!(at(&right.paused(310), 7000), bank);
        assert!(at(&left, 600) < 0.);
        assert_eq!(at(&left, 730), 0.);
        let mut reduced = still;
        reduced.move_by(0, true, 512);
        reduced.begin(&still, 100, false);
        assert_eq!(at(&reduced, 310), 0.);
    }
}
