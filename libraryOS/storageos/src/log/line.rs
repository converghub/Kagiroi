//! StorageOS diagnostic log lines (serial route). Diagnostic only: these lines
//! are never acceptance evidence.

#[cfg(not(test))]
pub fn log_line(buf: &[u8]) {
    if !crate::VERBOSE_LOG_ENABLED && storage_log_should_drop(buf) {
        return;
    }
    crate::serial::write_line_bytes(buf);
}

#[cfg(test)]
pub fn log_line(_buf: &[u8]) {}

pub fn log_str(msg: &str) {
    log_line(msg.as_bytes());
}

#[cfg(not(test))]
fn storage_log_should_drop(buf: &[u8]) -> bool {
    // StorageOS は I/O パスのデバッグ用ログが多く、RemoteOps(fs_put) 等の Phase1 検証を阻害しやすい。
    // verbose-log feature が無効な場合は、致命的/診断上重要なもの以外を抑制する。
    let is_storage = buf.starts_with(b"[STORAGEOS") || buf.starts_with(b"[STORAGELOG");
    if !is_storage {
        return false;
    }

    // 重要語を含むログは常に残す（リング汚染/DMA不整合や致命的障害の痕跡）。
    const KEEP: [&[u8]; 10] = [
        b"PANIC",
        b"ERROR",
        b"PAGE FAULT",
        b"ring corrupt",
        b"DMA",
        b"dma",
        b"mismatch",
        b"inconsist",
        b"[BLOCKED]",
        b"[CHANNEL]",
    ];
    for needle in KEEP {
        if contains_bytes(buf, needle) {
            return false;
        }
    }

    // completion_ready の status が non-zero の場合はエラーの可能性が高いので残す。
    if contains_bytes(buf, b"status=0x") && !contains_bytes(buf, b"status=0x00000000") {
        return false;
    }

    // err=NotFound は高頻度で発生しやすく、通常は障害を示さないため抑制する。
    if contains_bytes(buf, b"err=") && !contains_bytes(buf, b"err=NotFound") {
        return false;
    }

    true
}

#[cfg(not(test))]
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}
