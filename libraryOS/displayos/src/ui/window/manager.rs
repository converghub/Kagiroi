use crate::drivers::framebuffer as fb;
use crate::ui::surface::ExternalSurfaceRef;
use crate::ui::theme::{TITLE_BAR_H, tint};

use super::focus::seed_surface;

// ------------------ Surface Pool (ARGB32) ------------------
// Enough for the desktop and four terminals over its work area, with room to
// spare: on a 1280×720 display, 921,600 + 4 × 458,532 pixels and the memo or a
// scratch window. Windows grow with the work area, so the pool keeps that same
// proportion to the display the boot information describes.
const SURF_POOL_BASE_PIXELS: usize = 4_194_304; // 16 MiB at the base display
const SURF_POOL_BASE_DISPLAY_PIXELS: usize = 1280 * 720;
/// The largest framebuffer one boot can be given, in pixels.
pub(crate) const DISPLAY_MAX_PIXELS: usize = 3840 * 2160;
const _: () = assert!(
    DISPLAY_MAX_PIXELS * core::mem::size_of::<u32>()
        <= abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1 * 4096
);
/// Address space only: pages are mapped when a window first writes them.
const SURF_POOL_RESERVED_PIXELS: usize = surf_pool_pixels_for(DISPLAY_MAX_PIXELS);
static SURF_POOL: crate::ui::PixelBacking =
    crate::ui::PixelBacking::new(SURF_POOL_RESERVED_PIXELS * core::mem::size_of::<u32>());

/// Pool capacity for a display of `display_pixels`. Never below the base
/// capacity and never above what is reserved.
pub(super) const fn surf_pool_pixels_for(display_pixels: usize) -> usize {
    let display = if display_pixels > DISPLAY_MAX_PIXELS {
        DISPLAY_MAX_PIXELS
    } else {
        display_pixels
    };
    let scaled = display.saturating_mul(SURF_POOL_BASE_PIXELS) / SURF_POOL_BASE_DISPLAY_PIXELS;
    if scaled < SURF_POOL_BASE_PIXELS {
        SURF_POOL_BASE_PIXELS
    } else {
        scaled
    }
}

/// Capacity for the largest display this boot can show. A smaller mode keeps
/// it: windows made at a larger one still lie in the pool. Before the
/// framebuffer is known, the base.
fn surf_pool_pixels() -> usize {
    surf_pool_pixels_for(
        crate::drivers::framebuffer::fb_reserved_size()
            .map_or(SURF_POOL_BASE_DISPLAY_PIXELS, |(w, h)| w.saturating_mul(h)),
    )
}
static mut SURF_NEXT: usize = 0; // 次の未使用ピクセルオフセット

pub(super) fn surf_alloc(w: i32, h: i32) -> Option<usize> {
    unsafe {
        let mut next = SURF_NEXT;
        let off = super::surface_pool::allocate(&mut next, surf_pool_pixels(), w.max(0), h.max(0))?;
        SURF_POOL.map()?;
        SURF_NEXT = next;
        Some(off)
    }
}

pub(super) fn surf_reserve_resize(
    old: super::surface_pool::Backing,
    width: i32,
    height: i32,
) -> Option<super::surface_pool::Backing> {
    unsafe {
        let mut next = SURF_NEXT;
        let backing =
            super::surface_pool::reserve_resize(old, width, height, &mut next, surf_pool_pixels())?;
        SURF_POOL.map()?;
        SURF_NEXT = next;
        Some(backing)
    }
}

/// Caller holds the compositor's WINS lock, as for all backing allocation.
pub(crate) fn surf_pool_compact(backings: &mut [super::surface_pool::Backing]) -> bool {
    unsafe {
        let mut next = SURF_NEXT;
        let Some(base) = SURF_POOL.map() else {
            return false;
        };
        let pixels = core::slice::from_raw_parts_mut(base.cast::<u32>(), surf_pool_pixels());
        if super::surface_pool::compact(pixels, backings, &mut next).is_err() {
            return false;
        }
        SURF_NEXT = next;
        true
    }
}

/// The compositor holds WINS across packing, resizing and publishing every offset.
pub(crate) fn resize_tile_backing(windows: &mut [Window], slot: usize, rect: Rect) -> bool {
    use super::surface_pool::{self, Backing};
    let win = &windows[slot];
    let client = win.client_rect_for(rect);
    if win.owner.is_some() {
        // The Wayland runtime sends the latest desired size after the client
        // has acknowledged and committed its preceding configure. Until that
        // commit the window stays drawn where it is: its pixels are still
        // those of the old size.
        windows[slot].tile_configure = super::configure::ConfigureSize::new(rect.w, rect.h);
        #[cfg(not(feature = "mac-graphics-workload"))]
        {
            let shown = windows[slot].shown_rect();
            windows[slot].held = Some(shown);
        }
        return true;
    }
    if win.ext.is_some() || (win.surf_w, win.surf_h) == (client.w, client.h) {
        return true;
    }
    let mut backings = [Backing::default(); surface_pool::MAX_BACKINGS];
    let Some(active) = backings.get_mut(..windows.len()) else {
        return false;
    };
    for (b, w) in active.iter_mut().zip(windows.iter()) {
        *b = Backing {
            offset: w.surf_off,
            width: w.surf_w,
            height: w.surf_h,
        };
    }
    let Some(base) = SURF_POOL.map() else {
        return false;
    };
    let [r, g, b] = client_bg_color(win);
    let color = u32::from_be_bytes([255, r, g, b]);
    unsafe {
        let pixels = core::slice::from_raw_parts_mut(base.cast::<u32>(), surf_pool_pixels());
        let mut next = SURF_NEXT;
        if surface_pool::resize_tile(pixels, active, slot, &mut next, client.w, client.h, color)
            .is_err()
        {
            return false;
        }
        SURF_NEXT = next;
    }
    for (w, b) in windows.iter_mut().zip(active) {
        (w.surf_off, w.surf_w, w.surf_h) = (b.offset, b.width, b.height);
    }
    true
}

pub(crate) fn surf_slice_mut(off: usize, w: i32, h: i32) -> Option<&'static mut [u32]> {
    let len = (w.max(0) as usize).saturating_mul(h.max(0) as usize);
    unsafe {
        if off.checked_add(len)? > surf_pool_pixels() {
            return None;
        }
        Some(core::slice::from_raw_parts_mut(
            SURF_POOL.get()?.cast::<u32>().add(off),
            len,
        ))
    }
}

pub(crate) fn surf_slice(off: usize, w: i32, h: i32) -> Option<&'static [u32]> {
    let len = (w.max(0) as usize).saturating_mul(h.max(0) as usize);
    unsafe {
        if off.checked_add(len)? > surf_pool_pixels() {
            return None;
        }
        Some(core::slice::from_raw_parts(
            SURF_POOL.get()?.cast::<u32>().add(off),
            len,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinState {
    Normal,
    Maximized,
}

pub use super::geometry::{Decoration, Rect};

#[derive(Clone, Copy, Debug)]
pub struct Window {
    pub id: u16,
    pub z: i16,
    pub rect: Rect,
    pub(crate) decoration: Decoration,
    // 最大化前の通常時矩形を保持（最大化解除で復元）
    pub prev_normal_rect: Option<Rect>,
    pub state: WinState,
    pub title: &'static str,
    pub(crate) owner: Option<super::ownership::WindowLease>,
    pub(crate) retired: bool,
    pub(crate) tile_configure: Option<super::configure::ConfigureSize>,
    pub visible: bool,
    /// The user put it behind its tab: out of view, and open all the same.
    pub(crate) minimized: bool,
    // ARGB32 surface backing store for client area
    pub surf_off: usize, // offset in SURF_POOL (pixels)
    pub surf_w: i32,
    pub surf_h: i32,
    // Optional external surface (ARGB8888, stride in pixels). When present, preferred for blit.
    pub ext: Option<ExternalSurfaceRef>,
    pub(crate) wayland_commit: Option<abi::klog2::DawnSurfaceCommit>,
    pub(crate) owned_alpha: super::owned_alpha::OwnedSurfaceAlpha,
    /// How the client's buffer lies around the window it draws.
    pub(crate) frame: super::client_frame::ClientFrame,
    /// A menu or a tooltip of the window with this id: it lies above every
    /// window and is none of its own (no tab, no focus, no tile).
    pub(crate) popup_of: Option<u16>,
    /// The window this one belongs to, as a dialog: it lies above it.
    pub(crate) transient_for: Option<u16>,
    /// Where the window is still drawn while its client has not drawn the
    /// size it was asked for.
    pub(crate) held: Option<Rect>,
}

impl Window {
    /// Where the window is drawn now.
    pub(crate) fn shown_rect(&self) -> Rect {
        self.held.unwrap_or(self.rect)
    }

    pub(crate) fn is_popup(&self) -> bool {
        self.popup_of.is_some()
    }

    /// Whether the window takes the pointer at (x, y).
    pub(crate) fn takes_pointer(&self, x: i32, y: i32) -> bool {
        match self.decoration {
            Decoration::Server | Decoration::Own => hit_rect(self.rect, x, y),
            Decoration::Client => self.frame.takes_pointer(self.shown_rect(), x, y),
        }
    }

    /// Everything the window draws when it stands at `rect`: its frame's
    /// shadow, or the margin a client draws its own in.
    pub(crate) fn footprint_at(&self, rect: Rect) -> Rect {
        let shadow = super::focus::window_shadow_bounds(rect);
        let client = self.client_rect_for(rect);
        let x0 = shadow.x.min(client.x);
        let y0 = shadow.y.min(client.y);
        Rect {
            x: x0,
            y: y0,
            w: (shadow.x + shadow.w).max(client.x + client.w) - x0,
            h: (shadow.y + shadow.h).max(client.y + client.h) - y0,
        }
    }

    /// Everything the window draws where it is drawn now.
    pub(crate) fn footprint(&self) -> Rect {
        self.footprint_at(self.shown_rect())
    }

    /// The modal palette occupies the desktop. Do not change application
    /// visibility or ownership while temporarily showing its host alone.
    pub(crate) fn visible_in_workspace(&self, palette_open: bool) -> bool {
        self.visible
            && (!palette_open || self.id == super::SHELL_WINDOW_ID)
            // The shell's entrance draws for it until its last row is there.
            && !super::shell_fx_veils(self.id)
    }

    pub fn new(id: u16, x: i32, y: i32, w: i32, h: i32, title: &'static str) -> Self {
        Self::new_with_decoration(id, Rect { x, y, w, h }, title, Decoration::Server)
    }

    pub(crate) fn new_with_decoration(
        id: u16,
        rect: Rect,
        title: &'static str,
        decoration: Decoration,
    ) -> Self {
        let client = decoration.content_rect(rect, TITLE_BAR_H);
        let (cw, ch) = (client.w, client.h);
        // A client's window shows the client's own buffer: it needs no
        // pixels of DisplayOS's. The captured workload copies them instead.
        let keeps_pixels =
            decoration.has_server_chrome() || cfg!(feature = "mac-graphics-workload");
        let (surf_off, surf_w, surf_h) = match keeps_pixels.then(|| surf_alloc(cw, ch)).flatten() {
            Some(off) => (off, cw, ch),
            None => (0, 0, 0),
        };
        let mut win = Self {
            id,
            z: id as i16,
            rect,
            decoration,
            prev_normal_rect: None,
            state: WinState::Normal,
            title,
            owner: None,
            retired: false,
            tile_configure: None,
            visible: true,
            minimized: false,
            surf_off,
            surf_w,
            surf_h,
            ext: None,
            wayland_commit: None,
            owned_alpha: super::owned_alpha::OwnedSurfaceAlpha::Opaque,
            frame: super::client_frame::ClientFrame::NONE,
            popup_of: None,
            transient_for: None,
            held: None,
        };
        // seed simple content into surface
        seed_surface(&mut win);
        win
    }

    /// Reinitialize only the DisplayOS-owned backing when assigning a retired
    /// window to a new client. Shared client memory is never retained here.
    pub(crate) fn reseed_backing(&mut self) {
        self.owned_alpha = super::owned_alpha::OwnedSurfaceAlpha::Opaque;
        self.frame = super::client_frame::ClientFrame::NONE;
        self.popup_of = None;
        self.transient_for = None;
        self.held = None;
        seed_surface(self);
    }

    /// What decides whether the window is open; `aside` says it stepped
    /// aside for a view that fills the work area.
    pub(crate) fn presence(&self, aside: bool) -> super::presence::Presence {
        super::presence::Presence {
            retired: self.retired,
            visible: self.visible,
            maximized: self.state == WinState::Maximized,
            minimized: self.minimized,
            aside,
            owned: self.owner.is_some(),
        }
    }

    /// True for a window that has no pixels of its own although its client
    /// area is not empty: the pool had no room for them.
    pub(crate) fn lacks_backing(&self) -> bool {
        let client = self.client_rect();
        client.w > 0 && client.h > 0 && (self.surf_w <= 0 || self.surf_h <= 0)
    }

    /// Takes pixels for a window that lacks them, once the pool has room
    /// again. False when it still has none.
    pub(crate) fn take_backing(&mut self) -> bool {
        let client = self.client_rect();
        let Some(off) = surf_alloc(client.w, client.h) else {
            return false;
        };
        (self.surf_off, self.surf_w, self.surf_h) = (off, client.w, client.h);
        seed_surface(self);
        true
    }

    pub fn client_rect(&self) -> Rect {
        self.client_rect_for(self.shown_rect())
    }

    pub fn client_rect_for(&self, rect: Rect) -> Rect {
        match self.decoration {
            Decoration::Server | Decoration::Own => self.decoration.content_rect(rect, TITLE_BAR_H),
            Decoration::Client => self.frame.buffer_rect(rect),
        }
    }

    pub fn has_server_chrome(&self) -> bool {
        self.decoration.has_server_chrome()
    }

    /// The height of the title band DisplayOS draws; 0 where there is none.
    pub fn title_h(&self) -> i32 {
        self.decoration.title_h(TITLE_BAR_H)
    }
}

#[inline]
pub(super) fn reserved_start_y(fbh: i32) -> i32 {
    if fb::text_console_enabled() {
        fbh - fb::text_cell_px_h()
    } else {
        fbh
    }
}

#[inline]
pub(super) fn client_bg_color(win: &Window) -> [u8; 3] {
    match win.id {
        1 => [0x06, 0x09, 0x0C],
        // The sample windows stand on the look the desktop is in now.
        2 => tint(crate::ui::theme::live_colors().card, 6),
        3 => tint(crate::ui::theme::live_colors().card, 2),
        4 => tint(crate::ui::theme::live_colors().card, 4),
        5 => tint(crate::ui::theme::live_colors().card, 8),
        6 => [0x05, 0x07, 0x0B],
        _ => super::focus::plain_client_color(),
    }
}

/// True when the window's external client buffer covers its whole client
/// area, so painting the window background underneath would be wasted.
pub(super) fn ext_covers_client(win: &Window, client_w: i32, client_h: i32) -> bool {
    win.ext
        .is_some_and(|ext| !ext.is_null() && ext.w >= client_w && ext.h >= client_h)
}

/// True for a client's window that has no pixels of DisplayOS's behind the
/// client's buffer: nothing is drawn where that buffer does not reach.
pub(super) fn is_bare_client(win: &Window) -> bool {
    !win.has_server_chrome() && win.surf_w == 0
}

// --- Titlebar buttons (min, max, close) ---
/// A length of the window frame in device pixels: so many units of the
/// display's scale.
const fn frame_px(units: i32) -> i32 {
    crate::drivers::framebuffer::UI_SCALE.px(units)
}
const BTN_SZ: i32 = frame_px(10);
const BTN_GAP: i32 = frame_px(2);

pub fn button_rects_for_rect(r: Rect) -> (Rect, Rect, Rect) {
    let pad = frame_px(8);
    let y = r.y + ((TITLE_BAR_H - BTN_SZ) / 2).max(1);
    let close = Rect {
        x: r.x + r.w - pad - BTN_SZ,
        y,
        w: BTN_SZ,
        h: BTN_SZ,
    };
    let max = Rect {
        x: close.x - BTN_GAP - BTN_SZ,
        y,
        w: BTN_SZ,
        h: BTN_SZ,
    };
    let min = Rect {
        x: max.x - BTN_GAP - BTN_SZ,
        y,
        w: BTN_SZ,
        h: BTN_SZ,
    };
    (min, max, close)
}

pub fn hit_rect(r: Rect, x: i32, y: i32) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h
}

pub fn hit_test_titlebar_rect(r: Rect, mx: i32, my: i32) -> bool {
    if mx < r.x || my < r.y {
        return false;
    }
    if mx >= r.x + r.w || my >= r.y + TITLE_BAR_H {
        return false;
    }
    true
}
