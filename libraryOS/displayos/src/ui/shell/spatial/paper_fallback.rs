//! Software path for the same two-sided fold as the Vermillion GPU pass.
//! Keep only the depth keys on the stack. No full-screen scratch buffer.

use super::super::paint::{self, Surface};
use super::camera::{Camera, NEAR};

const FACES: usize = 114;
const HALF: usize = FACES / 2;
const PAPER: &[u8; FACES * 3 * 32] = include_bytes!("../../../../assets/spatial/paper-dawn.f32le");

// The original triangles have mixed winding. Each bit is one outward
// winding in the first half. Reflection reverses the entire second half.
// The body and each doubled wing are independently closed at the hinge.
const OUTWARD: u64 = 0x3f81_f982_1401;

fn positive(face: usize) -> bool {
    (OUTWARD & (1 << (face % HALF)) != 0) != (face >= HALF)
}

fn value(i: usize) -> f32 {
    let p = i * 4;
    f32::from_le_bytes([PAPER[p], PAPER[p + 1], PAPER[p + 2], PAPER[p + 3]])
}

type Point = [f32; 3];
type Sheet = [Point; 3];

fn triangle(face: usize, rows: &[f32; 14], hinges: &[(f32, f32); 3]) -> Sheet {
    [0, 8, 16].map(|corner| {
        let i = 24 * face + corner;
        let side = value(i + 3);
        let (sn, cs) = hinges[(side + 1.0) as usize];
        let root = 0.45 * side;
        let u = value(i) - root;
        let v = value(i + 1) - 0.12;
        let x = root + u * cs - v * sn;
        let y = 0.12 + u * sn + v * cs;
        let z = value(i + 2);
        let axis = |j: usize| rows[j] * x + rows[j + 1] * y + rows[j + 2] * z + rows[j + 3];
        [axis(0), axis(4), axis(8)]
    })
}

fn normal([a, b, c]: Sheet) -> Point {
    let [u, v, w] = [0, 1, 2].map(|i| b[i] - a[i]);
    let [x, y, z] = [0, 1, 2].map(|i| c[i] - a[i]);
    [v * z - w * y, w * x - u * z, u * y - v * x]
}

fn dot(a: Point, b: Point) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn ginkgo(s: &mut Surface<'_>, [a, b, c]: [[f32; 2]; 3], width: f32, gold: [u8; 3]) {
    let u = [b[0] - a[0], b[1] - a[1]];
    let v = [c[0] - a[0], c[1] - a[1]];
    let area = (u[0] * v[1] - v[0] * u[1]).abs();
    let alpha = (201.0 * ((area - 98.0) / 630.0).clamp(0.0, 1.0)) as u8;
    if alpha == 0 {
        return;
    }
    // Barycentric fan with a central notch. Every ray is on the same
    // physical triangle, including on the folded underside.
    let at = |x: f32, y: f32| [a[0] + x * u[0] + y * v[0], a[1] + x * u[1] + y * v[1]];
    let start = at(0.18, 0.54);
    let end = at(0.16, 0.72);
    paint::line(
        s,
        (start[0], start[1]),
        (end[0], end[1]),
        width,
        gold,
        alpha,
    );
    let mut prior = at(0.041, 0.47);
    let mut light = false;
    for (x, y) in [
        (0.023, 0.365),
        (0.056, 0.282),
        (0.105, 0.215),
        (0.152, 0.148),
        (0.192, 0.244),
        (0.216, 0.113),
        (0.278, 0.062),
        (0.334, 0.082),
        (0.368, 0.146),
        (0.342, 0.224),
    ] {
        let next = at(x, y);
        let ink = if light { gold } else { [252, 155, 53] };
        paint::triangle(s, [start, prior, next], ink, alpha);
        light = !light;
        prior = next;
    }
}

pub(super) fn draw(s: &mut Surface<'_>, cam: &Camera, rows: &[f32; 14]) {
    let hinges = [libm::sincosf(rows[12]), (0.0, 1.0), libm::sincosf(rows[13])];
    let mut order = [(0.0_f32, 0_u8); FACES];
    let mut count = 0;
    for id in 0..FACES {
        let p = triangle(id, rows, &hinges);
        if !p.iter().all(|q| q[2] >= NEAR) {
            continue;
        }
        // Positive camera depth flips handedness. Reject the hidden sheet
        // before sorting so the return cannot overwrite the printed side.
        let facing = dot(normal(p), p[0]);
        if facing == 0.0 || (facing > 0.0) != positive(id) {
            continue;
        }
        let [a, b, c] = p.map(|q| q[2]);
        let depth = if id % HALF == 12 {
            // The recessed tail return sits behind both outer pleats.
            3.0 * a.max(b).max(c)
        } else {
            a + b + c
        };
        order[count] = (depth, id as u8);
        count += 1;
    }
    let order = &mut order[..count];
    order.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));

    let [x, y, z] = cam.eye;
    let [x, y, z] = cam.local([x + 0.11797, y + 0.17080, z - 0.97822]);
    let sun = [x, -y, z];
    let width = (cam.focal * 0.00091).clamp(0.64, 1.88);
    for &(_, face) in order.iter() {
        let id = usize::from(face);
        let p = triangle(id, rows, &hinges);
        let n = normal(p);
        let length = libm::sqrtf(dot(n, n).max(1e-18));
        let sign = if positive(id) { -1.0 } else { 1.0 };
        let key = sign * dot(n, sun) / length;
        let light = ((key + 0.09) / 0.53).clamp(0.0, 1.0);
        let shade = value(24 * id + 6);
        let code = value(24 * id + 7) as u16;
        let stock = code >> 6;
        let mask = (code >> 2) & 15;
        let gold = paint::mix([230, 135, 41], [255, 240, 161], 0.37 * shade + 0.63 * light);
        let red = paint::mix([76, 12, 26], [255, 76, 47], 0.61 * shade + 0.42 * light);
        let ink = match stock {
            2 => paint::mix([207, 153, 112], [255, 234, 196], light),
            3 => gold,
            4 => paint::mix(red, [251, 107, 46], 0.28),
            _ => red,
        };
        let xy = p.map(|[x, y, z]| cam.screen([x, -y, z]));
        paint::triangle(s, xy, ink, 255);
        if stock == 1 && matches!(id % HALF, 44 | 51) {
            ginkgo(s, xy, width, gold);
        }
        if stock == 5 {
            let [a, b, c] = xy;
            let x = 0.37 * a[0] + 0.39 * b[0] + 0.24 * c[0];
            let y = 0.37 * a[1] + 0.39 * b[1] + 0.24 * c[1];
            let r = (0.025 * cam.focal * libm::sqrtf(dot_row(rows)) / p[0][2]).min(8.0);
            if r > 0.53 {
                paint::fill_circle(s, x, y, r, gold, 255);
                paint::fill_circle(s, x, y, r * 0.7, [43, 8, 16], 255);
            }
        }
        // Bit j selects the edge opposite corner j. Only the gilded
        // folds get a highlight, never the mesh's internal diagonals.
        for j in 0..3 {
            if mask & (1 << j) != 0 {
                let [x, y] = xy[(j + 1) % 3];
                let [u, v] = xy[(j + 2) % 3];
                let (color, alpha) = if mask & 8 != 0 {
                    ([255, 227, 139], 231)
                } else {
                    (gold, 176)
                };
                paint::line(s, (x, y), (u, v), width, color, alpha);
            }
        }
    }
}

fn dot_row(rows: &[f32; 14]) -> f32 {
    rows[0] * rows[0] + rows[1] * rows[1] + rows[2] * rows[2]
}

#[cfg(test)]
#[test]
fn both_wing_tips_clear_the_near_plane_at_the_widest_lens() {
    use super::super::ShellRect;
    use super::{Navigation, World};
    let nav = Navigation {
        world: World::Daybreak,
        keyed: true,
        touring: true,
        orbit: [0, 0, -20, 0],
        ..Navigation::REST
    };
    let mesh = nav.world.mesh().unwrap();
    for (w, h) in [(3840, 2160), (844, 390), (390, 844)] {
        let r = ShellRect { x: 0, y: 0, w, h };
        for tick in (0..=22000).step_by(250) {
            let cam = Camera::new(r, &mesh, &nav, tick);
            let rows = cam.archive_paper(r, nav.seconds(tick)).unwrap();
            let hinges = [libm::sincosf(rows[12]), (0., 1.), libm::sincosf(rows[13])];
            for id in 0..FACES {
                for point in triangle(id, &rows, &hinges) {
                    assert!(point[2] > NEAR, "face {id} at {tick} ms");
                }
            }
        }
    }
}
