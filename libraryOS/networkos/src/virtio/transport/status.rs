use core::cmp::min;
use core::fmt::{self, Write};

use crate::net::Ipv4Addr;

pub const STATUS_MAX_PAYLOAD: usize = 1500;
pub const STATUS_UPDATE_MS: u64 = 1000;
pub const STATUS_MAX_STALE_MS: u64 = 5000;

const STATUS_SCHEMA_VERSION: u64 = 1;
const STATUS_BUILD_ID_MAX_LEN: usize = 32;
const STATUS_RATE_LIMIT_BURST: u32 = 3;
const STATUS_RATE_LIMIT_PER_SEC: u32 = 1;
const STATUS_RATE_TABLE_SIZE: usize = 8;

#[derive(Clone, Copy, Debug, Default)]
pub struct NetStats {
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub drops: u64,
}

impl NetStats {
    pub fn note_rx(&mut self, len: usize) {
        self.rx_packets = self.rx_packets.saturating_add(1);
        self.rx_bytes = self.rx_bytes.saturating_add(len as u64);
    }

    pub fn note_tx(&mut self, len: usize) {
        self.tx_packets = self.tx_packets.saturating_add(1);
        self.tx_bytes = self.tx_bytes.saturating_add(len as u64);
    }

    pub fn note_drop(&mut self) {
        self.drops = self.drops.saturating_add(1);
    }
}

#[derive(Clone, Copy, Debug)]
pub enum StatusErrorCode {
    NotReady { stale_ms: u64 },
    RateLimited { retry_after_ms: u64 },
    ResponseTooLarge,
    InternalError,
}

pub struct StatusCache {
    payload: [u8; STATUS_MAX_PAYLOAD],
    len: usize,
    last_update_ms: u64,
    last_now_ms: u64,
    build_id: [u8; STATUS_BUILD_ID_MAX_LEN],
    build_id_len: usize,
    stale_offset: usize,
    stale_width: usize,
}

impl StatusCache {
    pub fn new() -> Self {
        let raw = option_env!("KAGIROI_BUILD_ID").unwrap_or("dev");
        let (build_id, build_id_len) = sanitize_ascii(raw, STATUS_BUILD_ID_MAX_LEN);
        Self {
            payload: [0; STATUS_MAX_PAYLOAD],
            len: 0,
            last_update_ms: 0,
            last_now_ms: 0,
            build_id,
            build_id_len,
            stale_offset: 0,
            stale_width: 0,
        }
    }

    pub fn record_now_ms(&mut self, now_ms: u64) {
        if now_ms > self.last_now_ms {
            self.last_now_ms = now_ms;
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.last_now_ms
    }

    pub fn maybe_refresh(&mut self, now_ms: u64, stats: &NetStats) {
        if self.len == 0 || now_ms.saturating_sub(self.last_update_ms) >= STATUS_UPDATE_MS {
            self.refresh(now_ms, stats);
        }
    }

    pub fn payload(&mut self, now_ms: u64) -> Result<&[u8], StatusErrorCode> {
        if self.len == 0 {
            return Err(StatusErrorCode::NotReady { stale_ms: now_ms });
        }
        let stale = now_ms.saturating_sub(self.last_update_ms);
        if stale > STATUS_MAX_STALE_MS {
            return Err(StatusErrorCode::NotReady { stale_ms: stale });
        }
        self.write_stale_ms(stale);
        Ok(&self.payload[..self.len])
    }

    fn refresh(&mut self, now_ms: u64, stats: &NetStats) {
        match self.write_ok_payload(now_ms, stats) {
            Ok(len) => {
                self.len = len;
                self.last_update_ms = now_ms;
            }
            Err(StatusErrorCode::ResponseTooLarge) => {
                let _ = self.write_error_payload(StatusErrorCode::ResponseTooLarge);
                self.last_update_ms = now_ms;
            }
            Err(_) => {
                let _ = self.write_error_payload(StatusErrorCode::InternalError);
                self.last_update_ms = now_ms;
            }
        }
    }

    fn write_ok_payload(
        &mut self,
        now_ms: u64,
        stats: &NetStats,
    ) -> Result<usize, StatusErrorCode> {
        let mut w = BufWriter::new(&mut self.payload);
        let arch = if cfg!(target_arch = "x86_64") {
            "x86_64"
        } else if cfg!(target_arch = "aarch64") {
            "aarch64"
        } else {
            "unknown"
        };

        if write!(
            w,
            "{{\"schema_version\":{},\"ok\":true,\"server_time_ms\":{},\"uptime_ms\":{},\"build_id\":\"",
            STATUS_SCHEMA_VERSION,
            now_ms,
            now_ms
        )
        .is_err()
        {
            return Err(StatusErrorCode::ResponseTooLarge);
        }
        if w.write_ascii_bytes(&self.build_id[..self.build_id_len])
            .is_err()
        {
            return Err(StatusErrorCode::ResponseTooLarge);
        }
        if write!(w, "\",\"stale_ms\":").is_err() {
            return Err(StatusErrorCode::ResponseTooLarge);
        }
        let stale_offset = w.len();
        const STALE_MS_WIDTH: usize = 13;
        for _ in 0..STALE_MS_WIDTH {
            if w.write_byte(b'0').is_err() {
                return Err(StatusErrorCode::ResponseTooLarge);
            }
        }
        self.stale_offset = stale_offset;
        self.stale_width = STALE_MS_WIDTH;
        if write!(
            w,
            ",\"os\":{{\"name\":\"kagiroi\",\"arch\":\"{}\",\"libos\":\"networkos\"}}",
            arch
        )
        .is_err()
        {
            return Err(StatusErrorCode::ResponseTooLarge);
        }
        if write!(
            w,
            ",\"net\":{{\"rx_packets\":{},\"tx_packets\":{},\"rx_bytes\":{},\"tx_bytes\":{},\"drops\":{}}}",
            stats.rx_packets,
            stats.tx_packets,
            stats.rx_bytes,
            stats.tx_bytes,
            stats.drops
        )
        .is_err()
        {
            return Err(StatusErrorCode::ResponseTooLarge);
        }
        if w.write_str("}").is_err() {
            return Err(StatusErrorCode::ResponseTooLarge);
        }
        Ok(w.len())
    }

    fn write_error_payload(&mut self, err: StatusErrorCode) -> Result<usize, StatusErrorCode> {
        let mut w = BufWriter::new(&mut self.payload);
        self.stale_offset = 0;
        self.stale_width = 0;
        let err_name = match err {
            StatusErrorCode::NotReady { .. } => "not_ready",
            StatusErrorCode::RateLimited { .. } => "rate_limited",
            StatusErrorCode::ResponseTooLarge => "response_too_large",
            StatusErrorCode::InternalError => "internal_error",
        };
        if write!(
            w,
            "{{\"schema_version\":{},\"ok\":false,\"error\":\"{}\"",
            STATUS_SCHEMA_VERSION, err_name
        )
        .is_err()
        {
            return Err(StatusErrorCode::ResponseTooLarge);
        }
        match err {
            StatusErrorCode::NotReady { stale_ms } => {
                let _ = write!(w, ",\"stale_ms\":{}", stale_ms);
            }
            StatusErrorCode::RateLimited { retry_after_ms } => {
                let _ = write!(w, ",\"retry_after_ms\":{}", retry_after_ms);
            }
            _ => {}
        }
        if w.write_str("}").is_err() {
            return Err(StatusErrorCode::ResponseTooLarge);
        }
        self.len = w.len();
        Ok(self.len)
    }

    fn write_stale_ms(&mut self, stale_ms: u64) {
        if self.stale_width == 0 || self.stale_offset + self.stale_width > self.payload.len() {
            return;
        }
        let mut buf = [b'0'; 20];
        let width = self.stale_width.min(buf.len());
        let mut value = stale_ms;
        for i in 0..width {
            let idx = width - 1 - i;
            buf[idx] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        if value != 0 {
            for byte in buf.iter_mut().take(width) {
                *byte = b'9';
            }
        }
        let end = self.stale_offset + width;
        self.payload[self.stale_offset..end].copy_from_slice(&buf[..width]);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct RateEntry {
    ip: Ipv4Addr,
    tokens: u32,
    last_refill_ms: u64,
    last_seen_ms: u64,
    used: bool,
}

pub struct StatusRateLimiter {
    entries: [RateEntry; STATUS_RATE_TABLE_SIZE],
}

impl StatusRateLimiter {
    pub fn new() -> Self {
        Self {
            entries: [RateEntry::default(); STATUS_RATE_TABLE_SIZE],
        }
    }

    pub fn allow(&mut self, ip: Ipv4Addr, now_ms: u64) -> Result<(), StatusErrorCode> {
        let idx = self.find_or_alloc(ip, now_ms);
        let entry = &mut self.entries[idx];
        Self::refill(entry, now_ms);
        entry.last_seen_ms = now_ms;
        if entry.tokens > 0 {
            entry.tokens -= 1;
            Ok(())
        } else {
            let retry_after_ms = next_refill_ms(entry, now_ms);
            Err(StatusErrorCode::RateLimited { retry_after_ms })
        }
    }

    fn find_or_alloc(&mut self, ip: Ipv4Addr, now_ms: u64) -> usize {
        let mut free = None;
        let mut oldest_idx = 0;
        let mut oldest_ts = u64::MAX;
        for (idx, entry) in self.entries.iter().enumerate() {
            if entry.used && entry.ip == ip {
                return idx;
            }
            if !entry.used && free.is_none() {
                free = Some(idx);
            }
            if entry.last_seen_ms < oldest_ts {
                oldest_ts = entry.last_seen_ms;
                oldest_idx = idx;
            }
        }
        let idx = free.unwrap_or(oldest_idx);
        let entry = &mut self.entries[idx];
        *entry = RateEntry {
            ip,
            tokens: STATUS_RATE_LIMIT_BURST,
            last_refill_ms: now_ms,
            last_seen_ms: now_ms,
            used: true,
        };
        idx
    }

    fn refill(entry: &mut RateEntry, now_ms: u64) {
        let elapsed = now_ms.saturating_sub(entry.last_refill_ms);
        if elapsed < 1000 {
            return;
        }
        let quanta = elapsed / 1000;
        let add = (quanta as u32).saturating_mul(STATUS_RATE_LIMIT_PER_SEC);
        if add > 0 {
            entry.tokens = min(STATUS_RATE_LIMIT_BURST, entry.tokens.saturating_add(add));
            entry.last_refill_ms = entry
                .last_refill_ms
                .saturating_add(quanta.saturating_mul(1000));
        }
    }
}

fn next_refill_ms(entry: &RateEntry, now_ms: u64) -> u64 {
    let elapsed = now_ms.saturating_sub(entry.last_refill_ms);
    if elapsed >= 1000 {
        return 0;
    }
    1000 - elapsed
}

pub fn write_error_response(
    out: &mut [u8],
    err: StatusErrorCode,
) -> Result<usize, StatusErrorCode> {
    let mut w = BufWriter::new(out);
    let err_name = match err {
        StatusErrorCode::NotReady { .. } => "not_ready",
        StatusErrorCode::RateLimited { .. } => "rate_limited",
        StatusErrorCode::ResponseTooLarge => "response_too_large",
        StatusErrorCode::InternalError => "internal_error",
    };
    if write!(
        w,
        "{{\"schema_version\":{},\"ok\":false,\"error\":\"{}\"",
        STATUS_SCHEMA_VERSION, err_name
    )
    .is_err()
    {
        return Err(StatusErrorCode::ResponseTooLarge);
    }
    match err {
        StatusErrorCode::NotReady { stale_ms } => {
            let _ = write!(w, ",\"stale_ms\":{}", stale_ms);
        }
        StatusErrorCode::RateLimited { retry_after_ms } => {
            let _ = write!(w, ",\"retry_after_ms\":{}", retry_after_ms);
        }
        _ => {}
    }
    if w.write_str("}").is_err() {
        return Err(StatusErrorCode::ResponseTooLarge);
    }
    Ok(w.len())
}

struct BufWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> BufWriter<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn write_ascii_bytes(&mut self, bytes: &[u8]) -> fmt::Result {
        for &b in bytes {
            let out = if b.is_ascii() { b } else { b'?' };
            self.write_byte(out)?;
        }
        Ok(())
    }

    fn write_byte(&mut self, b: u8) -> fmt::Result {
        if self.len >= self.buf.len() {
            return Err(fmt::Error);
        }
        self.buf[self.len] = b;
        self.len += 1;
        Ok(())
    }
}

impl<'a> Write for BufWriter<'a> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        if self.len + bytes.len() > self.buf.len() {
            return Err(fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

fn sanitize_ascii(src: &str, max_len: usize) -> ([u8; STATUS_BUILD_ID_MAX_LEN], usize) {
    let mut out = [0u8; STATUS_BUILD_ID_MAX_LEN];
    let mut len = 0;
    for b in src.bytes() {
        if len >= max_len {
            break;
        }
        out[len] = if b.is_ascii() { b } else { b'?' };
        len += 1;
    }
    (out, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_payload_reports_only_generic_network_state() {
        let mut cache = StatusCache::new();
        let stats = NetStats {
            rx_packets: 1,
            tx_packets: 2,
            rx_bytes: 3,
            tx_bytes: 4,
            drops: 5,
        };

        cache.record_now_ms(1000);
        cache.maybe_refresh(1000, &stats);
        let payload = cache.payload(1000).expect("status payload");
        let text = core::str::from_utf8(payload).expect("utf8");

        assert!(text.contains("\"net\":{\"rx_packets\":1,\"tx_packets\":2"));
        let retired_transport_key = ["q", "uic"].concat();
        let retired_control_key = ["remote", "_ops"].concat();
        assert!(!text.contains(&retired_transport_key));
        assert!(!text.contains(&retired_control_key));
    }
}
