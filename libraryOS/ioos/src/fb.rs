use crate::cap;
use core::fmt::{self, Write};
use core::ptr::{copy, write_bytes};
use font8x8::{BASIC_FONTS, UnicodeFonts};
use libos_common::{
    bootinfo::{BootFbInfo, BootInfo},
    cap::Rights,
    phys_page,
    resid::ResId,
};

const FB_VADDR_BASE: usize = 0x1000_0000_0000; // PML4 index = 2
const FONT_W: usize = 8;
const FONT_H: usize = 16; // 8x16 using doubled 8x8 font

static mut FB_INFO: Option<BootFbInfo> = None;
static mut FB_PTR: *mut u8 = core::ptr::null_mut();
static mut CUR_X: usize = 0;
static mut CUR_Y: usize = 0;

/// Initialize framebuffer console using BootInfo.
///
/// # Safety
///
/// The caller must provide boot framebuffer metadata that maps to valid physical
/// pages for the lifetime of the framebuffer console.
pub unsafe fn init(boot_info: &BootInfo) {
    unsafe {
        if FB_PTR.is_null() {
            let info = boot_info.fb_info();
            FB_INFO = Some(*info);
            let res_id = ResId(info.fb_range_cap.res_id);
            if res_id.ty() == 0x3 {
                let payload = res_id.payload();
                let page_cnt = (payload & 0x3fff) + 1;
                let base_pfn = payload >> 14;
                for i in 0..page_cnt {
                    let pfn = base_pfn + i;
                    if let Ok(cap) = cap::claim_for_process_lifetime(
                        phys_page!(pfn),
                        Rights::R | Rights::W | Rights::S,
                    ) {
                        let vaddr = FB_VADDR_BASE + (i as usize) * 0x1000;
                        // 旧: page_map(&cap, ...)
                        // 新API適用保留: フレームバッファはDisplayOS内の別実装を使用するため、ここでは何もしない
                        let _ = (cap, vaddr);
                        if i == 0 {
                            FB_PTR = vaddr as *mut u8;
                        }
                    }
                }
            }
        }
    }
}

/// Initialize framebuffer console state for tests.
///
/// # Safety
///
/// `fb_ptr` must point to a writable buffer large enough for `info.pitch *
/// info.height` bytes and remain valid until the next test initialization.
pub unsafe fn init_test(info: BootFbInfo, fb_ptr: *mut u8) {
    unsafe {
        FB_INFO = Some(info);
        FB_PTR = fb_ptr;
        CUR_X = 0;
        CUR_Y = 0;
    }
}

/// Clear entire screen.
pub fn clear() {
    unsafe {
        if let Some(info) = FB_INFO {
            let bytes = (info.pitch * info.height) as usize;
            if !FB_PTR.is_null() {
                write_bytes(FB_PTR, 0, bytes);
            }
            CUR_X = 0;
            CUR_Y = 0;
        }
    }
}

fn newline() {
    unsafe {
        if let Some(info) = FB_INFO {
            CUR_X = 0;
            CUR_Y += 1;
            let rows = (info.height as usize) / FONT_H;
            if CUR_Y >= rows {
                scroll();
            }
        }
    }
}

/// Scroll one line up.
pub fn scroll() {
    unsafe {
        if let Some(info) = FB_INFO {
            let row_bytes = info.pitch as usize * FONT_H;
            let rows = (info.height as usize) / FONT_H;
            if !FB_PTR.is_null() {
                for r in 1..rows {
                    let from = FB_PTR.add(r * row_bytes);
                    let to = FB_PTR.add((r - 1) * row_bytes);
                    copy(from, to, row_bytes);
                }
                let last = FB_PTR.add((rows - 1) * row_bytes);
                write_bytes(last, 0, row_bytes);
            }
            CUR_Y = CUR_Y.saturating_sub(1);
        }
    }
}

/// Draw a single character.
pub fn putc(c: u8) {
    unsafe {
        if FB_PTR.is_null() {
            return;
        }
        let info = match FB_INFO {
            Some(v) => v,
            None => return,
        };

        match c {
            b'\n' => {
                newline();
                return;
            }
            b'\r' => {
                CUR_X = 0;
                return;
            }
            b'\x08' => {
                CUR_X = CUR_X.saturating_sub(1);
                return;
            }
            _ => {}
        }

        let cols = (info.width as usize) / FONT_W;
        let bpp = (info.bpp / 8) as usize;
        let glyph = BASIC_FONTS.get(c as char).unwrap_or([0; 8]);
        for (row_idx, row) in glyph.iter().enumerate() {
            for bit in 0..8 {
                if (row >> bit) & 1 != 0 {
                    // bit 0 is LSB -> leftmost column
                    let x = CUR_X * FONT_W + (7 - bit as usize);
                    let y = CUR_Y * FONT_H + row_idx * 2;
                    draw_pixel(x, y, bpp);
                    draw_pixel(x, y + 1, bpp);
                }
            }
        }
        CUR_X += 1;
        if CUR_X >= cols {
            newline();
        }
    }
}

fn draw_pixel(x: usize, y: usize, bpp: usize) {
    unsafe {
        let info = FB_INFO.unwrap();
        if x >= info.width as usize || y >= info.height as usize {
            return;
        }
        let offset = y * info.pitch as usize + x * bpp;
        let ptr = FB_PTR.add(offset);
        match bpp {
            1 => *ptr = 0xFF,
            2 => *(ptr as *mut u16) = 0xFFFF,
            4 => *(ptr as *mut u32) = 0x00FFFFFF,
            _ => {}
        }
    }
}

/// Write a string.
pub fn puts(s: &str) {
    for b in s.bytes() {
        putc(b);
    }
}

pub struct ConsoleWriter;
impl Write for ConsoleWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        puts(s);
        Ok(())
    }
}

#[macro_export]
macro_rules! printf {
    ($($arg:tt)*) => {
        $crate::fb::ConsoleWriter.write_fmt(format_args!($($arg)*)).unwrap()
    };
}
