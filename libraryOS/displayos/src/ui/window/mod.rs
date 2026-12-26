#![allow(dead_code)]

pub(crate) mod arrange;
pub(crate) mod client_frame;
pub(crate) mod client_scale;
pub(crate) mod configure;
mod devpanel;
mod focus;
pub(crate) mod geometry;
mod manager;

pub(crate) const SHELL_WINDOW_ID: u16 = 6;
pub(crate) mod owned_alpha;
pub(crate) mod ownership;
pub(crate) mod panel_book;
pub(crate) mod panel_dock;
pub(crate) mod popup_place;
pub(crate) mod presence;
pub(crate) mod surface_pool;

pub use devpanel::*;
pub use focus::*;
pub use manager::*;
