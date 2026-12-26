use rand::SeedableRng;
pub use rand::{Rng, rngs::StdRng};

/// 再現可能なRNGを生成します。環境変数 `KAGIROI_TEST_SEED` が指定されていれば
/// その値をシードとして用います。
#[cfg(feature = "std")]
pub fn seeded_rng() -> StdRng {
    let seed = std::env::var("KAGIROI_TEST_SEED")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0x5EED_u64);
    StdRng::seed_from_u64(seed)
}

/// `std` が利用できない環境では固定シードで初期化します。
#[cfg(not(feature = "std"))]
pub fn seeded_rng() -> StdRng {
    StdRng::seed_from_u64(0x5EED_u64)
}

/// 上限`max`未満のフレーム番号を生成します。
pub fn gen_frame_num(rng: &mut impl Rng, max: usize) -> usize {
    rng.gen_range(0..max)
}
