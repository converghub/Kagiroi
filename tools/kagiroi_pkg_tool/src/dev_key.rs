//! 署名の鍵。
//!
//! パッケージ開発専用の公開テスト値を使う。対応する ML-DSA-87 公開鍵は
//! kagiroi_pkg_format の DEV_PUBLIC_KEY。KEX の開発鍵とは分離している。
//! 今の `tools/guest_image_pack` と同じく、鍵を argv や環境変数で受け取る方法は作らない。
//! 本番の鍵（P3 以降）は、所有者だけが読めるファイル（mode 0600）から読む形にする予定で、まだ無い。

/// どの鍵で署名するか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyChoice {
    /// 開発用の鍵。
    Dev,
    /// 署名しない（アプリだけ。server・libos・kernel は断る）。
    None,
}

/// 開発用の署名のシード。
pub(crate) const DEV_SIGNING_SEED: [u8; 32] = [
    0xa1, 0xf1, 0xde, 0x54, 0x1b, 0x8a, 0x1f, 0xd9, 0x5d, 0xd8, 0x65, 0x79, 0xed, 0x78, 0x1d, 0x94,
    0x8d, 0xf8, 0x0d, 0xbe, 0x5d, 0x02, 0x5e, 0xfb, 0xcd, 0x78, 0x97, 0xde, 0x71, 0x10, 0x9d, 0x01,
];
