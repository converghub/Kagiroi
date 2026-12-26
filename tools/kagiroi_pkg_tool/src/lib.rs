//! Kagiroi のパッケージ管理のホスト側の道具。
//!
//! 手元のフォルダー・tar・単体のファイル・Debian の `.deb` からパッケージを作り（[`pack`]）、
//! 置き場と世代を作って、進める・戻す・確かめる（[`store`]）。`fhs` のパッケージを重ねた Linux の
//! 根を tar に書き出す（[`root`]）。Debian のパッケージの固定した一覧を作る・確かめる
//! （[`deb_lists`]）。形式そのものは `kagiroi_pkg_format`（`no_std`）にあり、ゲストの pkgd が
//! 同じ形式と同じ順序で置き場を扱う。
//!
//! 起動用の書庫は [`compose`]、置き場のイメージは [`image`]、デスクトップのディスクは
//! [`disk`] で作る。いずれもホスト上の道具で、ゲストの起動や受入の判定は行わない。
pub mod collect;
pub mod compose;
pub mod deb;
pub mod deb_lists;
pub mod debian;
pub mod dev_key;
pub mod disk;
pub mod error;
pub mod fsx;
pub mod gate;
pub mod image;
pub mod live_core;
pub mod mime;
pub mod objects;
pub mod pack;
pub mod root;
pub mod store;

#[cfg(test)]
mod tests;
