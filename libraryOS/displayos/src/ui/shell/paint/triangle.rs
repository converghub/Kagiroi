//! Projected faces for Dawn Ink. Clip once at recording time, then the
//! native and browser vertex shaders can emit an actual triangle. Software
//! fills half-open spans at pixel centres, including on a dense display.
use super::super::draw_list::TRIANGLE;
use super::{Rgb, Surface, blended, clipped, enclosing};

type Point = [f32; 2];

pub(in super::super) fn triangle(
    surface: &mut Surface<'_>,
    points: [Point; 3],
    rgb: Rgb,
    alpha: u8,
) {
    if alpha == 0 || points.iter().flatten().any(|v| !v.is_finite()) {
        return;
    }
    if let Some((mut dense, map)) = surface.dense() {
        return triangle(
            &mut dense,
            points.map(|p| p.map(|v| map.real(v))),
            rgb,
            alpha,
        );
    }
    let destination = if let Some(scene) = surface.scene.as_ref() {
        scene.bounds_of()
    } else {
        let r = surface.clip.unwrap_or(super::ShellRect {
            x: 0,
            y: 0,
            w: surface.w as i32,
            h: surface.h as i32,
        });
        [r.x, r.y, r.right(), r.bottom()]
    };
    // Use the exact same clipped edges in both paths. Recomputing the
    // slope of a long, uncut edge at playback can change a boundary pixel.
    cut(points, destination, |a, b, c| {
        if let Some(scene) = surface.scene.as_mut() {
            scene.push(
                bounds(a, b, c),
                [a[0], a[1], b[0], b[1]],
                TRIANGLE,
                [c[0], c[1], 0.],
                rgb,
                f32::from(alpha),
            );
        } else {
            spans(surface, [a, b, c], rgb, alpha);
        }
    });
}

pub(in super::super) fn spans(
    surface: &mut Surface<'_>,
    [a, b, c]: [Point; 3],
    rgb: Rgb,
    alpha: u8,
) {
    let Some((x0, y0, x1, y1)) = clipped(surface, bounds(a, b, c)) else {
        return;
    };
    let edges = [(a, b), (b, c), (c, a)].map(|(u, v)| if u[1] <= v[1] { (u, v) } else { (v, u) });
    for row in y0..y1 {
        let y = row as f32 + 0.5;
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        for ([ax, ay], [bx, by]) in edges {
            if ay <= y && y < by {
                let x = ax + (bx - ax) * ((y - ay) / (by - ay));
                left = left.min(x);
                right = right.max(x);
            }
        }
        let start = x0.max(libm::ceilf(left - 0.5) as usize);
        let end = x1.min(libm::ceilf(right - 0.5) as usize);
        if start < end {
            let offset = row * surface.w;
            let span = &mut surface.buf[offset + start..offset + end];
            if alpha == 255 {
                span.fill(super::pack(rgb));
            } else {
                for pixel in span {
                    *pixel = blended(*pixel, rgb, u32::from(alpha));
                }
            }
        }
    }
}

fn bounds(a: Point, b: Point, c: Point) -> super::ShellRect {
    enclosing(
        a[0].min(b[0]).min(c[0]),
        a[1].min(b[1]).min(c[1]),
        a[0].max(b[0]).max(c[0]),
        a[1].max(b[1]).max(c[1]),
    )
}

fn cut(
    [a, b, c]: [Point; 3],
    [x0, y0, x1, y1]: [i32; 4],
    mut emit: impl FnMut(Point, Point, Point),
) {
    let rect = bounds(a, b, c);
    if rect.x >= x1 || rect.y >= y1 || rect.right() <= x0 || rect.bottom() <= y0 {
        return;
    }
    if rect.x >= x0 && rect.y >= y0 && rect.right() <= x1 && rect.bottom() <= y1 {
        return emit(a, b, c);
    }

    // A convex triangle gains at most one vertex per clipping edge.
    let mut input = [[0.; 2]; 7];
    let mut output = input;
    input[..3].copy_from_slice(&[a, b, c]);
    let mut n = 3;
    for (axis, edge, dir) in [(0, x0, 1.), (0, x1, -1.), (1, y0, 1.), (1, y1, -1.)] {
        let cut = edge as f32;
        let mut p = input[n - 1];
        let mut count = 0;
        for &q in &input[..n] {
            let step = (p[axis] - cut) * dir;
            let end = (q[axis] - cut) * dir;
            if (step < 0. && end > 0.) || (step > 0. && end < 0.) {
                let mut v = [cut; 2];
                let other = 1 - axis;
                v[other] = p[other] + (q[other] - p[other]) * (step / (step - end));
                output[count] = v;
                count += 1;
            }
            if end >= 0. {
                output[count] = q;
                count += 1;
            }
            p = q;
        }
        if count < 3 {
            return;
        }
        core::mem::swap(&mut input, &mut output);
        n = count;
    }
    for i in 2..n {
        emit(input[0], input[i - 1], input[i]);
    }
}
