use crate::sync::Mutex;
use core::sync::atomic::{AtomicU64, Ordering};

const RING_CAP: usize = 64 * 1024; // 64KiB のテキストリング

pub struct TextRing {
    buf: [u8; RING_CAP],
    prod: usize, // 書き込み総量カウンタ
    len: usize,  // 現在有効なバイト数（最大 RING_CAP）
    pub dropped: u64,
}

impl TextRing {
    pub const fn new() -> Self {
        Self {
            buf: [0; RING_CAP],
            prod: 0,
            len: 0,
            dropped: 0,
        }
    }

    #[inline]
    fn push_byte(&mut self, b: u8) {
        let idx = self.prod % RING_CAP;
        self.buf[idx] = b;
        self.prod = self.prod.wrapping_add(1);
        if self.len < RING_CAP {
            self.len += 1;
        } else {
            // 古いデータが1バイト押し出された
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    pub fn append(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.push_byte(b);
        }
    }
}

lazy_static::lazy_static! {
    pub static ref DMESG_RING: Mutex<TextRing> = Mutex::new(TextRing::new());
}
static DMESG_RING_DROPPED: AtomicU64 = AtomicU64::new(0);

/// フォーマット済み文字列をリングへ追記
#[allow(dead_code)]
pub fn append_str(s: &str) {
    append_bytes(s.as_bytes());
}

/// 生バイトをリングへ追記
pub fn append_bytes(b: &[u8]) {
    if let Some(mut ring) = DMESG_RING.try_lock() {
        ring.append(b);
    } else {
        DMESG_RING_DROPPED.fetch_add(b.len() as u64, Ordering::Relaxed);
    }
}
