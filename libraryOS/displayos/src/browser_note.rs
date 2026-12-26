//! Optional note surface policy. A recipe can only select the amount of
//! reusable work. It cannot replace shell code, the note VM, or its inputs.
use super::{FRAME, H, W, shell};
use std::cell::RefCell;

struct Layers {
    layout: shell::ShellLayoutV1,
    last: shell::ShellSnapshotV1,
    base: Vec<u32>,
    painted: Vec<u32>,
}

thread_local! {
    static LAYERS: RefCell<Option<Layers>> = const { RefCell::new(None) };
    static DAMAGE: RefCell<[u32;4]> = const { RefCell::new([0;4]) };
}

pub fn clear() {
    LAYERS.set(None);
}

#[unsafe(no_mangle)]
pub extern "C" fn note_damage() -> *const u32 {
    DAMAGE.with_borrow(|r| r.as_ptr())
}

fn surface() -> Option<Vec<u32>> {
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(W * H).ok()?;
    pixels.resize(W * H, 0);
    Some(pixels)
}

fn rgba(pixel: u32) -> u32 {
    let [b, g, r, _] = pixel.to_le_bytes();
    u32::from_le_bytes([r, g, b, 255])
}

const FULL: [u32; 4] = [0, 0, W as u32, H as u32];

pub fn render(
    layout: &shell::ShellLayoutV1,
    snapshot: &shell::ShellSnapshotV1,
    policy: u32,
) -> Option<*const u32> {
    if policy == 0 {
        clear();
        DAMAGE.set(FULL);
        return Some(FRAME.with_borrow_mut(|buf| {
            shell::render_shell_base(buf, layout);
            shell::render_shell_values(buf, layout, snapshot);
            for p in buf.iter_mut() {
                *p = rgba(*p);
            }
            buf.as_ptr()
        }));
    }
    if policy > 2 {
        return None;
    }

    LAYERS.with_borrow_mut(|slot| {
        let fresh = slot.as_ref().is_none_or(|layers| layers.layout != *layout);
        if fresh {
            // Drop the previous cache before allocating another pair.
            *slot = None;
            let mut base = surface()?;
            shell::render_shell_base(&mut base, layout);
            *slot = Some(Layers {
                layout: *layout,
                last: *snapshot,
                base,
                painted: surface()?,
            });
        }
        let layers = slot.as_mut()?;
        let damage = if fresh || policy == 1 {
            layers.painted.copy_from_slice(&layers.base);
            shell::render_shell_values(&mut layers.painted, layout, snapshot);
            FULL
        } else {
            let changed = shell::shell_region_changes(layout, &layers.last, snapshot);
            let mut bounds = (W as i32, H as i32, 0, 0);
            for (i, _) in changed.iter().enumerate().filter(|(_, flag)| **flag) {
                let r = shell::shell_region_rect(layout, i);
                if r.w > 0 && r.h > 0 {
                    bounds.0 = bounds.0.min(r.x.max(0));
                    bounds.1 = bounds.1.min(r.y.max(0));
                    bounds.2 = bounds.2.max((r.x + r.w).min(W as i32));
                    bounds.3 = bounds.3.max((r.y + r.h).min(H as i32));
                }
            }
            let (x, y, right, bottom) = bounds;
            if x >= right || y >= bottom {
                [0; 4]
            } else {
                shell::shell_redraw_regions(
                    &mut layers.painted,
                    &layers.base,
                    layout,
                    snapshot,
                    &changed,
                );
                [x as u32, y as u32, (right - x) as u32, (bottom - y) as u32]
            }
        };
        layers.last = *snapshot;
        DAMAGE.set(damage);
        let [x, y, w, h] = damage.map(|v| v as usize);
        Some(FRAME.with_borrow_mut(|out| {
            // FRAME always holds the entire RGBA result. A consumer that
            // missed a frame can recover it without replaying the user's edit.
            for row in y..y + h {
                let start = row * W + x;
                let end = start + w;
                for (dst, &src) in out[start..end].iter_mut().zip(&layers.painted[start..end]) {
                    *dst = rgba(src);
                }
            }
            out.as_ptr()
        }))
    })
}
