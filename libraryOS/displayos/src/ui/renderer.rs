#![allow(dead_code)]

use crate::drivers::framebuffer as fb;
use crate::drivers::framebuffer::ClipRect;
use crate::gsp;

#[inline]
fn shadow_blit_needed_for_virtio() -> bool {
    fb::shadow_enabled() && !crate::ui::compositor::renderer_mode_is_gpu_full()
}

#[inline]
fn scanout_flush_needed_for_virtio() -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        if crate::ui::compositor::renderer_mode_is_gpu_full() {
            return false;
        }
    }
    true
}

pub trait Renderer {
    fn clear_rgb(&mut self, r: u8, g: u8, b: u8);
    fn fill_rect_rgb(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: [u8; 3]);
    fn present(&mut self) -> bool;
    fn present_damage(&mut self, rects: &[ClipRect]) -> bool {
        let _ = rects;
        self.present()
    }
}

pub struct SoftwareRenderer;

impl Renderer for SoftwareRenderer {
    fn clear_rgb(&mut self, r: u8, g: u8, b: u8) {
        if let Some((w, h)) = fb::fb_size() {
            self.fill_rect_rgb(0, 0, w as i32, h as i32, [r, g, b]);
        }
    }

    fn fill_rect_rgb(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: [u8; 3]) {
        fb::fill_rect_rgb(x, y, w, h, rgb);
    }

    fn present(&mut self) -> bool {
        if cfg!(feature = "mac-graphics-workload") {
            return false; // actor-owned output; an untransferred job is not presented
        }
        if fb::shadow_enabled() && !fb::blit_full_to_scanout() {
            return false;
        }
        if crate::drivers::virtio_gpu::is_active() {
            if !crate::drivers::virtio_gpu::is_healthy() {
                return false;
            }
            if let Some((w, h)) = fb::fb_size() {
                let full = [ClipRect {
                    x: 0,
                    y: 0,
                    w: w as i32,
                    h: h as i32,
                }];
                fb::flush_scanout_writes();
                gsp::present_damage(&full)
            } else {
                false
            }
        } else {
            true
        }
    }

    fn present_damage(&mut self, rects: &[ClipRect]) -> bool {
        if cfg!(feature = "mac-graphics-workload") {
            return false;
        }
        if rects.is_empty() {
            return true;
        }
        // Composition stays on the CPU. A 2D output must retain the supplied
        // damage rather than turn a local update into a full framebuffer copy.
        if fb::shadow_enabled() && !fb::blit_damage_to_scanout(rects) {
            return false;
        }
        if crate::drivers::virtio_gpu::is_active() {
            if !crate::drivers::virtio_gpu::is_healthy() {
                return false;
            }
            fb::flush_scanout_writes_rects(rects);
            return gsp::present_damage(rects);
        }
        true
    }
}

pub struct VirtioGpuRenderer;

impl Renderer for VirtioGpuRenderer {
    fn clear_rgb(&mut self, r: u8, g: u8, b: u8) {
        if let Some((w, h)) = fb::fb_size() {
            self.fill_rect_rgb(0, 0, w as i32, h as i32, [r, g, b]);
        }
    }

    fn fill_rect_rgb(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: [u8; 3]) {
        fb::fill_rect_rgb(x, y, w, h, rgb);
    }

    fn present(&mut self) -> bool {
        let Some((w, h)) = fb::fb_size() else {
            return false;
        };
        let blit_ok = if shadow_blit_needed_for_virtio() {
            fb::blit_full_to_scanout()
        } else {
            true
        };
        let full = [ClipRect {
            x: 0,
            y: 0,
            w: w as i32,
            h: h as i32,
        }];
        if blit_ok && scanout_flush_needed_for_virtio() {
            fb::flush_scanout_writes();
        }
        let present_ok = gsp::present_damage(&full);
        blit_ok && present_ok
    }

    fn present_damage(&mut self, rects: &[ClipRect]) -> bool {
        let blit_ok = if shadow_blit_needed_for_virtio() {
            fb::blit_damage_to_scanout(rects)
        } else {
            true
        };
        let present_ok = if crate::drivers::virtio_gpu::is_active() {
            if !crate::drivers::virtio_gpu::is_healthy() {
                return false;
            }
            if blit_ok && scanout_flush_needed_for_virtio() {
                fb::flush_scanout_writes_rects(rects);
            }
            gsp::present_damage(rects)
        } else {
            true
        };
        blit_ok && present_ok
    }
}

pub enum ActiveRenderer {
    Software(SoftwareRenderer),
    VirtioGpu(VirtioGpuRenderer),
}

impl Renderer for ActiveRenderer {
    fn clear_rgb(&mut self, r: u8, g: u8, b: u8) {
        match self {
            Self::Software(inner) => inner.clear_rgb(r, g, b),
            Self::VirtioGpu(inner) => inner.clear_rgb(r, g, b),
        }
    }

    fn fill_rect_rgb(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: [u8; 3]) {
        match self {
            Self::Software(inner) => inner.fill_rect_rgb(x, y, w, h, rgb),
            Self::VirtioGpu(inner) => inner.fill_rect_rgb(x, y, w, h, rgb),
        }
    }

    fn present(&mut self) -> bool {
        match self {
            Self::Software(inner) => inner.present(),
            Self::VirtioGpu(inner) => inner.present(),
        }
    }

    fn present_damage(&mut self, rects: &[ClipRect]) -> bool {
        match self {
            Self::Software(inner) => inner.present_damage(rects),
            Self::VirtioGpu(inner) => inner.present_damage(rects),
        }
    }
}
