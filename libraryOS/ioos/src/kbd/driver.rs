//! キーボードドライバ本体
#![allow(static_mut_refs)]

use core::sync::atomic::{AtomicBool, Ordering};

use crate::kbd::low_level;
use crate::kbd::ring::{EventRing, RING_LEN};
use crate::kbd::scancode::{NORMAL_MAP, SHIFT_MAP};

/// 全局状態
static mut RING: EventRing = EventRing::new();
static INIT: AtomicBool = AtomicBool::new(false);
static mut SHIFT: bool = false;
static mut CAPS: bool = false;
static mut BUF: [u8; 256] = [0; 256];
static mut POS: usize = 0;

/// コールバック型
pub type KeyCallback = fn(u8);
pub type LineCallback = fn(&[u8]);

static mut KEY_CB: Option<KeyCallback> = None;
static mut LINE_CB: Option<LineCallback> = None;

/// IRQ1を取得しリングに結合
pub fn init() -> Result<(), &'static str> {
    if INIT.swap(true, Ordering::SeqCst) {
        return Err("already initialized");
    }
    unsafe {
        let cap = low_level::claim_irq1_for_process_lifetime().ok_or("IRQ1 claim failed")?;
        if !low_level::exo_bind_irq(&cap, RING.buf.as_mut_ptr(), RING_LEN as u32) {
            return Err("exo_bind_irq failed");
        }
    }
    Ok(())
}

/// 1キーごとのコールバック
pub fn on_key(cb: KeyCallback) {
    unsafe {
        KEY_CB = Some(cb);
    }
}

/// 行完了時のコールバック
pub fn on_line(cb: LineCallback) {
    unsafe {
        LINE_CB = Some(cb);
    }
}

fn handle_sc(sc: u8) -> Option<u8> {
    let release = sc & 0x80 != 0;
    let code = (sc & 0x7F) as usize;
    unsafe {
        match code as u8 {
            0x2A | 0x36 => {
                SHIFT = !release;
                return None;
            }
            0x3A if !release => {
                CAPS = !CAPS;
                return None;
            }
            _ => {}
        }
        if release {
            return None;
        }
        let mut ch = if SHIFT {
            SHIFT_MAP[code]
        } else {
            NORMAL_MAP[code]
        };
        if ch.is_ascii_alphabetic() {
            let upper = CAPS ^ SHIFT;
            ch = if upper {
                ch.to_ascii_uppercase()
            } else {
                ch.to_ascii_lowercase()
            };
        }
        if ch == 0 {
            return None;
        }
        match ch {
            0x08 => {
                POS = POS.saturating_sub(1);
            }
            b'\n' => {
                if let Some(cb) = LINE_CB {
                    cb(&BUF[..POS]);
                }
                POS = 0;
            }
            _ => {
                if POS < BUF.len() {
                    BUF[POS] = ch;
                    POS += 1;
                }
            }
        }
        if let Some(cb) = KEY_CB {
            cb(ch);
        }
        Some(ch)
    }
}

/// ポーリング関数
pub fn poll() {
    unsafe {
        while let Some(ev) = RING.pop() {
            if ev.type_ == low_level::EVENT_TYPE_IRQ && ev.data32 == 1 {
                let sc = ev.data64 as u8;
                handle_sc(sc);
            }
        }
    }
}

/// テスト用: スキャンコードを直接変換
pub fn test_handle(sc: u8) -> Option<u8> {
    handle_sc(sc)
}

/// テスト用: キーボードドライバの共有テスト状態を初期化
pub fn test_reset_state() {
    unsafe {
        SHIFT = false;
        CAPS = false;
        BUF = [0; 256];
        POS = 0;
        KEY_CB = None;
        LINE_CB = None;
    }
}
