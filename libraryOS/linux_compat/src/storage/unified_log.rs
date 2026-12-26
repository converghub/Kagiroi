//! Unified logging helpers for libOS code.
//!
//! - serial.log: human-friendly, ASCII-oriented text lines (route=0).
//! - stdout ring: record-oriented output for high-frequency/structured logs (route=1).
//! - STORAGELOG: key=value line format (serial.log).
//! - SLOG: binary header + payload inside a single stdout ring record.

extern crate alloc;

use crate::{Error, Result, storage_log, sys_route_set, sys_write};
use core::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use libos_common::STDOUT_FD;

const SERIAL_LINE_MAX: usize = 768;
const SERIAL_TRUNC_SUFFIX: &[u8] = b"...";

#[inline(always)]
fn rdtsc() -> u64 {
    crate::arch::rdtsc()
}

pub fn emit_serial_line_bytes(message: &[u8]) -> Result<()> {
    // Build "message\n" as a single write to avoid interleaving.
    let mut buf = [0u8; SERIAL_LINE_MAX];
    let mut idx = 0usize;
    let available = buf.len().saturating_sub(1);
    if available > 0 && !message.is_empty() {
        if message.len() <= available {
            buf[..message.len()].copy_from_slice(message);
            idx = message.len();
        } else if available > SERIAL_TRUNC_SUFFIX.len() {
            let head_len = available - SERIAL_TRUNC_SUFFIX.len();
            buf[..head_len].copy_from_slice(&message[..head_len]);
            idx = head_len;
            buf[idx..idx + SERIAL_TRUNC_SUFFIX.len()].copy_from_slice(SERIAL_TRUNC_SUFFIX);
            idx += SERIAL_TRUNC_SUFFIX.len();
        } else {
            buf[..available].copy_from_slice(&message[..available]);
            idx = available;
        }
    }
    buf[idx] = b'\n';
    idx += 1;

    sys_route_set(0)?;
    let _ = sys_write(STDOUT_FD, buf.as_ptr(), idx)?;
    Ok(())
}

pub fn emit_serial_line_chunks(chunks: &[&[u8]]) -> Result<()> {
    let mut buf = [0u8; SERIAL_LINE_MAX];
    let mut idx = 0usize;
    // reserve newline
    let mut remaining = buf.len().saturating_sub(1);
    for chunk in chunks {
        if chunk.is_empty() || remaining == 0 {
            continue;
        }
        let copy_len = core::cmp::min(remaining, chunk.len());
        buf[idx..idx + copy_len].copy_from_slice(&chunk[..copy_len]);
        idx += copy_len;
        remaining -= copy_len;
        if copy_len < chunk.len() {
            // truncated; try to append suffix if possible
            if remaining >= SERIAL_TRUNC_SUFFIX.len() {
                buf[idx..idx + SERIAL_TRUNC_SUFFIX.len()].copy_from_slice(SERIAL_TRUNC_SUFFIX);
                idx += SERIAL_TRUNC_SUFFIX.len();
            }
            break;
        }
    }
    buf[idx] = b'\n';
    idx += 1;

    sys_route_set(0)?;
    let _ = sys_write(STDOUT_FD, buf.as_ptr(), idx)?;
    Ok(())
}

pub fn emit_storage_log(
    component: &str,
    event: &str,
    build: impl FnOnce(&mut storage_log::StorageLogBuilder),
) {
    let msg = storage_log::format_storage_log(component, event, build);
    // Storage logs are meant for serial.log (human + machine-parsable).
    let _ = emit_serial_line_bytes(msg.as_bytes());
}

static SLOG_SEQ: AtomicU64 = AtomicU64::new(0);

/// Emit a SLOG record into stdout ring via sys_write(fd=1).
/// Caller must ensure stdout route is ring (route=1) to avoid leaking binary to serial.log.
pub fn emit_slog_unchecked(facility: u16, level: u8, payload: &[u8]) -> Result<()> {
    const MAX_STACK: usize = 256;
    let hsz = core::mem::size_of::<abi::slog::HeaderV2>();
    if hsz >= MAX_STACK {
        return Err(Error::InvalidArgument);
    }
    let max_payload = MAX_STACK - hsz;
    let payload_len = core::cmp::min(payload.len(), max_payload);
    let flags = if payload_len < payload.len() {
        abi::slog::flags::TRUNCATED
    } else {
        0
    };
    let seq = SLOG_SEQ
        .fetch_add(1, AtomicOrdering::Relaxed)
        .wrapping_add(1);
    let hdr = abi::slog::HeaderV2 {
        magic: abi::slog::MAGIC,
        version: abi::slog::VERSION_2,
        facility,
        level,
        flags,
        reserved: 0,
        ts_tsc: rdtsc(),
        seq,
        payload_len: payload_len as u16,
    };
    let mut buf = [0u8; MAX_STACK];
    let hb = unsafe { core::slice::from_raw_parts(&hdr as *const _ as *const u8, hsz) };
    buf[..hsz].copy_from_slice(hb);
    if payload_len > 0 {
        buf[hsz..hsz + payload_len].copy_from_slice(&payload[..payload_len]);
    }
    let _ = sys_write(STDOUT_FD, buf.as_ptr(), hsz + payload_len)?;
    Ok(())
}

/// Emit a SLOG record with UTF-8 text payload.
pub fn emit_slog_text(facility: u16, level: u8, text: &str) -> Result<()> {
    emit_slog_unchecked(facility, level, text.as_bytes())
}
