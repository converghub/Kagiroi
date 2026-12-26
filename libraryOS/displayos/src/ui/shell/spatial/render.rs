//! Project an indexed mesh once per camera. The same visible primitives go
//! to the software canvas or to the instanced Dawn Ink stream. The shell's
//! transparent layers share a painter, so order faces, paths and lights
//! together back to front with stable ties in the source's order. What lies
//! flat on a board says so (`ON_LAST`): its own middle does not tell whether it
//! is before or behind a face that is much larger.
use super::super::{
    ShellRect,
    alloc::vec::Vec,
    paint::{self, Surface},
};
use super::{
    camera::{Camera, NEAR, mix},
    mesh::{Mesh, ON_LAST, V3, index},
};

#[derive(Clone, Copy)]
struct Vertex {
    local: V3,
    xy: [f32; 2],
    outside: u8,
}

fn vertex(cam: &Camera, view: ShellRect, local: V3) -> Vertex {
    if local[2] < NEAR {
        return Vertex {
            local,
            xy: [0.; 2],
            outside: 16,
        };
    }
    let xy = cam.screen(local);
    let [x, y] = xy;
    // Leave the footprint of round points and strokes in the frustum.
    let outside = u8::from(x < view.x as f32 - 12.)
        | u8::from(y < view.y as f32 - 12.) << 1
        | u8::from(x > view.right() as f32 + 12.) << 2
        | u8::from(y > view.bottom() as f32 + 12.) << 3;
    Vertex { local, xy, outside }
}

fn intersection(cam: &Camera, a: Vertex, b: Vertex) -> [f32; 2] {
    let t = (NEAR - a.local[2]) / (b.local[2] - a.local[2]);
    let [x, y, _] = mix(a.local, b.local, t);
    cam.screen([x, y, NEAR])
}

fn face(s: &mut Surface<'_>, cam: &Camera, points: [Vertex; 3], rgb: [u8; 3], alpha: u8) {
    if points.iter().all(|v| v.local[2] >= NEAR) {
        return paint::triangle(s, points.map(|v| v.xy), rgb, alpha);
    }
    let mut cut = [[0.; 2]; 4];
    let mut last = points[2];
    let mut n = 0;
    for next in points {
        if (last.local[2] < NEAR) != (next.local[2] < NEAR) {
            cut[n] = intersection(cam, last, next);
            n += 1;
        }
        if next.local[2] >= NEAR {
            cut[n] = next.xy;
            n += 1;
        }
        last = next;
    }
    for i in 2..n {
        paint::triangle(s, [cut[0], cut[i - 1], cut[i]], rgb, alpha);
    }
}

pub(super) fn world(
    s: &mut Surface<'_>,
    view: ShellRect,
    cam: &Camera,
    mesh: Mesh<'_>,
) -> Option<()> {
    let mut projected = Vec::new();
    let mut order = Vec::new();
    projected.try_reserve_exact(mesh.vertices().len()).ok()?;
    order.try_reserve_exact(mesh.primitives.len() / 12).ok()?;
    projected.extend(mesh.vertices().map(|p| vertex(cam, view, cam.local(p))));
    let mut z = 0;
    for (id, p) in mesh.primitives.chunks_exact(12).enumerate() {
        let a = *projected.get(index(p, 0))?;
        let b = *projected.get(index(p, 2))?;
        let c = *projected.get(index(p, 4))?;
        let kind = p[6] & !ON_LAST;
        if kind > 2 {
            return None;
        }
        // Before anything is left out: the next one may lie on it.
        if p[6] & ON_LAST == 0 {
            let depth = if kind == 0 {
                (a.local[2] + b.local[2] + c.local[2]) / 3.
            } else {
                (a.local[2] + b.local[2]) * 0.5
            };
            z = (depth * 128.) as u16;
        }
        if kind == 0 && !cam.visible_panel(p[7]) {
            continue;
        }
        if a.outside & b.outside & c.outside != 0 {
            continue;
        }
        order.push((u32::from(u16::MAX - z) << 16) | id as u32);
    }
    order.sort_unstable();
    if let Some(scene) = s.scene.as_mut() {
        // On a dense view an incremental 16K -> 32K growth keeps both
        // brush arrays live while the projector still owns its depth and
        // vertex buffers. Estimate from the culled set, leaving room for
        // split faces and the folded guide. This is a hint: clipping can
        // exceed it and the checked recorder still handles each brush.
        let hint = order.len() + order.len().div_ceil(8) + 256;
        let _ = scene.brushes.try_reserve_exact(hint);
    }
    for key in order {
        let p = &mesh.primitives[(key as u16 as usize) * 12..];
        let a = projected[index(p, 0)];
        let b = projected[index(p, 2)];
        let (rgb, alpha) = ([p[8], p[9], p[10]], p[11]);
        match p[6] & !ON_LAST {
            0 => face(s, cam, [a, b, projected[index(p, 4)]], rgb, alpha),
            1 => {
                let [x, y] = if a.local[2] < NEAR {
                    intersection(cam, a, b)
                } else {
                    a.xy
                };
                let [u, v] = if b.local[2] < NEAR {
                    intersection(cam, b, a)
                } else {
                    b.xy
                };
                let width =
                    f32::from(p[7]) * cam.focal / (128. * (a.local[2] + b.local[2]).max(NEAR));
                paint::line(s, (x, y), (u, v), width.clamp(0.85, 4.), rgb, alpha);
            }
            _ => {
                let radius = f32::from(p[7]) * cam.focal / (256. * a.local[2]);
                paint::fill_circle(s, a.xy[0], a.xy[1], radius.clamp(0.65, 9.), rgb, alpha);
            }
        }
    }
    Some(())
}
