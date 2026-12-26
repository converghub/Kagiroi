#[derive(Debug, Default)]
pub struct AllocStats {
    pub free_frames: usize,
    pub used_frames: usize,
}

/// 現在のアロケータ統計情報を取得します。
#[cfg(feature = "std")]
pub fn dump_alloc_state() -> AllocStats {
    // kernel 側の実装が揃うまではダミー値を返します。
    AllocStats::default()
}

#[cfg(not(feature = "std"))]
pub fn dump_alloc_state() -> AllocStats {
    AllocStats::default()
}
