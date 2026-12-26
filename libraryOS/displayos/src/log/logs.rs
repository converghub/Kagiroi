extern crate alloc;

use crate::drivers::framebuffer;
use crate::{display_state_mut, ui};
use alloc::format;

/// Emit a structured log record into stdout ring via sys_write(fd=1).
/// Writes a single ring record: [SLOG header | payload].
pub fn emit_slog(facility: u16, level: u8, payload: &[u8]) {
    // ルートがSerialのときにSLOGをsys_writeで流すと、ヘッダ('SLOG')が
    // serial.logに露出して可読性を損なう（GOLS 等）。DoDではserial.logは
    // [GUI]等のテキスト要約のみで十分なため、Serial経路ではSLOGを抑止。
    if !crate::drivers::framebuffer::hud_route_is_ring() {
        return;
    }
    let _ = kagiroi_compat_rt::unified_log::emit_slog_unchecked(facility, level, payload);
}

pub struct ParsedSlog<'a> {
    pub version: u16,
    pub facility: u16,
    pub level: u8,
    pub flags: u8,
    pub ts_tsc: u64,
    pub seq: Option<u64>,
    pub payload: &'a [u8],
}

#[inline]
pub fn has_slog_magic(record: &[u8]) -> bool {
    record.len() >= 4
        && u32::from_le_bytes([record[0], record[1], record[2], record[3]]) == abi::slog::MAGIC
}

/// Try parsing a SLOG header; returns a validated parsed record.
pub fn parse_slog(record: &[u8]) -> Option<ParsedSlog<'_>> {
    use abi::slog::{HeaderV1, HeaderV2, MAGIC, VERSION_1, VERSION_2};
    if record.len() < 6 {
        return None;
    }

    let magic = u32::from_le_bytes([record[0], record[1], record[2], record[3]]);
    if magic != MAGIC {
        return None;
    }
    let version = u16::from_le_bytes([record[4], record[5]]);

    match version {
        VERSION_1 => {
            if record.len() < core::mem::size_of::<HeaderV1>() {
                return None;
            }
            let mut hdr = HeaderV1 {
                magic: 0,
                version: 0,
                facility: 0,
                level: 0,
                reserved: 0,
                ts_tsc: 0,
                payload_len: 0,
            };
            let hsz = core::mem::size_of::<HeaderV1>();
            let hb = &record[..hsz];
            unsafe {
                core::ptr::copy_nonoverlapping(
                    hb.as_ptr(),
                    &mut hdr as *mut _ as *mut u8,
                    hb.len(),
                );
            }
            if hdr.magic != MAGIC || hdr.version != VERSION_1 {
                return None;
            }
            let plen = hdr.payload_len as usize;
            if hsz + plen != record.len() {
                return None;
            }
            let payload = &record[hsz..hsz + plen];
            Some(ParsedSlog {
                version: VERSION_1,
                facility: hdr.facility,
                level: hdr.level,
                flags: 0,
                ts_tsc: hdr.ts_tsc,
                seq: None,
                payload,
            })
        }
        VERSION_2 => {
            if record.len() < core::mem::size_of::<HeaderV2>() {
                return None;
            }
            let mut hdr = HeaderV2 {
                magic: 0,
                version: 0,
                facility: 0,
                level: 0,
                flags: 0,
                reserved: 0,
                ts_tsc: 0,
                seq: 0,
                payload_len: 0,
            };
            let hsz = core::mem::size_of::<HeaderV2>();
            let hb = &record[..hsz];
            unsafe {
                core::ptr::copy_nonoverlapping(
                    hb.as_ptr(),
                    &mut hdr as *mut _ as *mut u8,
                    hb.len(),
                );
            }
            if hdr.magic != MAGIC || hdr.version != VERSION_2 {
                return None;
            }
            let plen = hdr.payload_len as usize;
            if hsz + plen != record.len() {
                return None;
            }
            let payload = &record[hsz..hsz + plen];
            Some(ParsedSlog {
                version: VERSION_2,
                facility: hdr.facility,
                level: hdr.level,
                flags: hdr.flags,
                ts_tsc: hdr.ts_tsc,
                seq: Some(hdr.seq),
                payload,
            })
        }
        _ => None,
    }
}

/// Handle a parsed SLOG payload for known facilities (HUD updates etc.).
pub fn handle_slog(facility: u16, _level: u8, _ts: u64, payload: &[u8]) -> bool {
    match facility {
        abi::slog::facility::GUI => {
            // payload: frames:u32, avg_cyc:u64
            if payload.len() >= 12 {
                let frames = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let mut a = [0u8; 8];
                a.copy_from_slice(&payload[4..12]);
                let avg = u64::from_le_bytes(a);
                framebuffer::hud_set_gui_metrics(frames, avg as u128);
                framebuffer::hud_render();
                return true;
            }
            false
        }
        abi::slog::facility::LOGTEXT
        | abi::slog::facility::STORAGE
        | abi::slog::facility::NETWORK
        | abi::slog::facility::DIAG
        | abi::slog::facility::ORCH
        | abi::slog::facility::SHELL => {
            if slog_payload_looks_text(payload) {
                emit_text_payload(payload);
            } else {
                let msg = format!("[LOG] slog text payload dropped len={}\n", payload.len());
                emit_text_payload(msg.as_bytes());
            }
            true
        }
        _ => false,
    }
}

fn emit_text_payload(payload: &[u8]) {
    if framebuffer::text_console_enabled() {
        unsafe { display_state_mut().ansi.feed(payload) }
    } else {
        ui::terminal::surface_print_bytes(payload);
    }
}

fn slog_payload_looks_text(payload: &[u8]) -> bool {
    for &b in payload {
        match b {
            0x00 => return false,
            0x08 => {}
            b'\n' | b'\r' | b'\t' => {}
            0x1B => {}
            0x20..=0x7E => {}
            _ => {
                if b < 0x20 {
                    return false;
                }
            }
        }
    }
    true
}
