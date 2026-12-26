//! effects（動き）: motions a part is drawn with, shown on a sample of
//! their own — a changing number, the light over working words, a ground
//! whose colors flow, words as they arrive, a card that leans. The
//! motions themselves are in `../motion` and `../kit.rs`. Written by the
//! foundation; add a file a motion (`CONTRACT.md`) and list its `PART` in
//! `PARTS` below, in the checklist's order.

use super::PartV1;

pub(super) mod apricot_gradient;
pub(super) mod blur_crossfade;
mod flow;
pub(super) mod gradient_floor;
pub(super) mod gradient_text;
pub(super) mod grid_background;
pub(super) mod iris_gradient;
pub(super) mod lagoon_gradient;
pub(super) mod number_ticker;
pub(super) mod shimmer_loader;
pub(super) mod text_reveal;
pub(super) mod tilt_card;

pub(super) const PARTS: &[&PartV1] = &[
    &apricot_gradient::PART,
    &blur_crossfade::PART,
    &gradient_floor::PART,
    &gradient_text::PART,
    &grid_background::PART,
    &iris_gradient::PART,
    &lagoon_gradient::PART,
    &number_ticker::PART,
    &shimmer_loader::PART,
    &text_reveal::PART,
    &tilt_card::PART,
];
