//! Kagiroi のパッケージ管理の形式（マニフェスト v1、署名 v2）。
//!
//! 説明書き（マニフェスト）、パッケージの木のハッシュ、署名、世代、今の世代を指す記録、
//! Debian のパッケージの固定した一覧、`fhs` のパッケージを重ねた Linux の根の、読み書きと照合の
//! 中心をここに置く。ゲストの pkgd からも使えるように `no_std` + `alloc` で書き、ファイルの
//! 読み書きはしない。ホスト側の道具は `tools/kagiroi_pkg_tool` にある。
//!
//! 形式の決まりは `docs/plans/package-manager-p0-format-v1-20261208.md` に書いた。
//! 後から変えにくいのは次の 3 つで、どれも版の名前（`kagiroi-package-v1` など）で区別する。
//!
//! - 木のハッシュの符号化（[`tree`]）
//! - 説明書きの正規の書き方と、それから決まるパッケージの名前（[`manifest`]）
//! - 署名の対象（[`signature`]）
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

/// 決まった語だけを取る列挙。`as_str` と `parse` が対になる。
macro_rules! word_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($(#[$vmeta])* $variant),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some($name::$variant),)+ _ => None }
            }
        }
    };
}

pub mod abi_map;
pub mod compose;
pub mod deb_list;
pub mod digest;
pub mod error;
pub mod gate;
pub mod generation;
pub mod host_note;
pub mod image;
pub mod image_read;
pub mod live_code;
pub mod live_data;
pub mod manifest;
pub mod names;
pub mod overlay;
pub mod policy;
pub mod reach;
pub mod rollback;
pub mod service;
pub mod setup;
pub mod signature;
pub mod toml_subset;
pub mod tree;
pub mod trial_note;

#[cfg(test)]
mod format_tests;
#[cfg(test)]
mod image_read_tests;
#[cfg(test)]
mod layout_tests;

pub use digest::Sha256Digest;
pub use error::Error;
pub use generation::{
    Generation, GenerationPackage, GenerationPointer, PreviousGeneration, Profile,
};
pub use manifest::{
    Apply, Arch, Caps, Entry, FsCap, FsMode, FsScope, Layout, Manifest, NetCap, PackageKind,
    Runtime, Source,
};
pub use signature::{
    DEFAULT_TRUSTED_KEYS, DEV_PUBLIC_KEY, PackagePublicKey, Signature, SignedKind, Signer,
};
pub use tree::{Tree, TreeEntry, TreeEntryKind};
