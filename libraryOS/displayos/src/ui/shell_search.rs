//! The open sheet over the windows of a desk, as it stands on the screen:
//! the search, the messages, the list of keys. What it lists and how it
//! looks are `ui::shell`'s (`shell_search_image`); this is the part that
//! touches the running system.
//!
//! It is drawn anew when what it shows changed, and at every step while it
//! comes, grows, shrinks or goes. A still one costs nothing.

use crate::ui::compositor::CARRY_SEARCH;
use crate::ui::shell::{
    self, ShellDockFaceV1, ShellEntrySignV1, ShellHitV1, ShellPaletteV1, ShellSheetV1,
    ShellSlideV1, ShellThemeV1,
};
use crate::ui::shell_raised::{Raised, eased};
use crate::util::sync::Mutex;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

/// How long it takes to grow to another height.
const GROWS_MS: u64 = 160;

/// What the image on the screen was drawn from.
#[derive(Clone, Copy, PartialEq)]
struct Seen {
    palette: ShellPaletteV1,
    hover: ShellHitV1,
    pressed: ShellHitV1,
    slide: Option<ShellSlideV1>,
    theme: ShellThemeV1,
    accent: [u8; 3],
    /// Its place and its height now.
    place: shell::ShellRect,
    high: i32,
    /// What moves by itself on the sheets that show it.
    second: u64,
    unsaved: bool,
}

struct Sheet {
    glass: Option<shell::Glass>,
    seen: Option<Seen>,
    raised: Raised,
    /// The heights it is between, and since when.
    grows: (i32, i32, u64),
    /// Its height still changes.
    grown: bool,
}

static SHEET: Mutex<Sheet> = Mutex::new(Sheet {
    glass: None,
    seen: None,
    raised: Raised::new(CARRY_SEARCH, 10),
    grows: (0, 0, 0),
    grown: true,
});
/// For the compositor, which asks with its windows held.
static SHOWN: AtomicBool = AtomicBool::new(false);

/// Whether an open sheet lies over the windows, which stay in view, or takes
/// their place on the shell's own surface.
pub fn lies_over(ui: &shell::ShellUiV1) -> bool {
    ui.desk
}

/// The sheet at the time of this step. Called once per shell step.
pub fn tick(now_ms: u64) {
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    let layout = crate::ui::window::shell_shown_layout();
    let open = ui
        .palette
        .filter(|_| lies_over(&ui) && !crate::ui::window::shell_boot_active());
    let mut sheet = SHEET.lock();
    let sheet = &mut *sheet;
    let (Some(palette), Some(layout)) = (open, layout) else {
        sheet.go(now_ms, cfg.motion);
        return;
    };
    let mut snap = crate::ui::shell_feed::snapshot();
    snap.ui = ui;
    let Some(place) = shell::shell_search_rect(&layout, &snap) else {
        sheet.go(now_ms, cfg.motion);
        return;
    };
    if sheet.raised.is_new() {
        // It opens: as high as what it lists, at once.
        sheet.raised.come(now_ms);
        sheet.grows = (place.h, place.h, 0);
    }
    if sheet.grows.1 != place.h {
        let from = sheet.high(now_ms, cfg.motion);
        sheet.grows = (from, place.h, now_ms);
    }
    let high = sheet.high(now_ms, cfg.motion);
    let seen = Seen {
        palette,
        hover: ui.hover,
        pressed: ui.pressed,
        slide: ui.slide,
        theme: cfg.theme,
        accent: cfg.accent(),
        place,
        high,
        second: match palette.sheet() {
            ShellSheetV1::Messages | ShellSheetV1::Mac => snap.uptime_ms / 1000,
            _ => 0,
        },
        unsaved: snap.unsaved_notes,
    };
    let anew = sheet.seen != Some(seen) || !sheet.raised.is_there();
    if anew {
        let faces = shell::shell_search_signs(&cfg, &palette).map(|sign| face(sign?));
        let at = shell::shell_search_image(
            &layout,
            &snap,
            &faces,
            high,
            &mut sheet.glass,
            &mut sheet.raised.image,
        );
        let Some(at) = at else {
            return;
        };
        sheet.raised.at = at;
        sheet.seen = Some(seen);
    }
    sheet.grown = high == place.h;
    sheet.raised.show(now_ms, cfg.motion, anew);
    SHOWN.store(true, Ordering::Relaxed);
}

/// The sign of what an entry names.
fn face(sign: ShellEntrySignV1) -> Option<Arc<ShellDockFaceV1>> {
    use crate::ui::shell_dock;
    match sign {
        ShellEntrySignV1::Dock(key) => shell_dock::face_of(key),
        ShellEntrySignV1::Window(id) => shell_dock::face_of_window(id),
    }
}

impl Sheet {
    /// How high it is now, in pixels.
    fn high(&self, now_ms: u64, motion: bool) -> i32 {
        let (from, to, since) = self.grows;
        if !motion || from == to {
            return to;
        }
        from + libm::roundf((to - from) as f32 * eased(since, now_ms, GROWS_MS)) as i32
    }

    /// It closed: the last of it fades.
    fn go(&mut self, now_ms: u64, motion: bool) {
        self.grown = true;
        if self.raised.go(now_ms, motion) {
            self.seen = None;
            SHOWN.store(false, Ordering::Relaxed);
        }
    }
}

/// When it next changes by itself; `None` while nothing on it moves.
pub fn deadline() -> Option<u64> {
    let sheet = SHEET.lock();
    let moves = sheet.raised.moves() || !sheet.grown;
    moves.then(|| crate::orchestrator::monotonic_ms().saturating_add(16))
}

/// Whether any of it is on the screen.
pub fn anything_shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}
