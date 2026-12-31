#![allow(dead_code)]

/// Process-lifetime, CPU-only pixels. Map on first use so loading the KEX
/// need not allocate and zero every page before the framebuffer is usable.
struct PixelBacking {
    bytes: usize,
    base: spin::Once<core::num::NonZeroUsize>,
}

impl PixelBacking {
    const fn new(bytes: usize) -> Self {
        Self {
            bytes,
            base: spin::Once::new(),
        }
    }

    fn map(&self) -> Option<*mut u8> {
        use libos_common::{MmapFlags, MmapProt};
        let base = self
            .base
            .try_call_once(|| {
                let base = kagiroi_compat_rt::sys_mmap(
                    0,
                    self.bytes,
                    (MmapProt::READ | MmapProt::WRITE).to_raw(),
                    (MmapFlags::PRIVATE | MmapFlags::ANONYMOUS).to_raw(),
                    -1,
                    0,
                )?;
                core::num::NonZeroUsize::new(base).ok_or(libos_common::Error::InvalidArgument)
            })
            .ok()?;
        Some(base.get() as *mut u8)
    }

    fn get(&self) -> Option<*mut u8> {
        self.base.get().map(|base| base.get() as *mut u8)
    }
}

pub mod autogenesis_feed;
pub(crate) mod client_ime;
pub(crate) mod client_seat;
pub mod clipboard;
pub mod codex_trail;
pub(crate) mod codex_view;
pub mod command_palette;
#[path = "compositor/mod.rs"]
pub mod compositor;
pub mod dawn;
pub mod dispatch;
pub mod files;
pub mod gpu;
pub mod ime;
pub mod input;
pub mod material;
pub mod memo;
pub mod pointer;
pub mod renderer;
pub mod renderer_engine;
pub mod runtime;
pub mod scenegraph;
pub mod shell;
pub mod shell_bar;
pub mod shell_dock;
pub mod shell_feed;
pub mod shell_menu;
pub mod shell_overview;
pub mod shell_palette;
pub mod shell_programs;
pub mod shell_raised;
pub mod shell_search;
pub mod shell_sources;
pub mod shell_store;
pub mod shell_toast;
pub mod shell_welcome;
pub mod soul;
pub mod startup_phase;
pub mod surface; // experimental: external/zero-copy surface descriptor
#[path = "surfv2/mod.rs"]
pub mod surfv2;
pub mod task;
#[path = "terminal/mod.rs"]
pub mod terminal;
pub mod text;
pub mod text_target;
pub mod theme;
pub mod visual_design;
#[path = "window/mod.rs"]
pub mod window; // SURF v2 (Ctrl v2 + Damage Ring)
pub mod window_keys;

use crate::util::sync::Mutex;

pub struct UiState {
    pub inited: bool,
}

static UI: Mutex<UiState> = Mutex::new(UiState { inited: false });

pub fn init() {
    crate::serial_println!("[GUI] ui::init enter");
    let mut ui = UI.lock();
    if ui.inited {
        crate::serial_println!("[GUI] ui::init already");
        return;
    }
    ui.inited = true;
    crate::serial_println!("[GUI] ui::init done");
}

/// Temporary demo entry: draws a simple framed window to show the skeleton.
pub fn demo_frame() {
    crate::serial_println!("[GUI] demo_frame enter");
    compositor::demo_draw_once();
}
