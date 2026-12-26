//! overlay（重ねて出すもの・選ぶもの）: what lies over the shell for a
//! moment or picks a value — a dialog, a menu, a picker, a list to choose
//! from, the steps of a task. Written by the overlay group alone: add a
//! file a part (`CONTRACT.md`) and list its `PART` in `PARTS` below, in the
//! checklist's order.

use super::PartV1;

pub(super) mod color_picker;
pub(super) mod command_menu;
pub(super) mod context_menu;
pub(super) mod data_table;
pub(super) mod date_picker;
pub(super) mod date_range_picker;
pub(super) mod dialog;
pub(super) mod dropdown_menu;
pub(super) mod dropzone;
pub(super) mod filter_menu;
pub(super) mod hover_card;
pub(super) mod notification_stack;
pub(super) mod popover;
pub(super) mod profile_menu;
pub(super) mod progress_tracker;
pub(super) mod resizable;
pub(super) mod scroll_area;
pub(super) mod stepper_form;
pub(super) mod time_picker;
pub(super) mod toaster;
pub(super) mod tooltip;
pub(super) mod tree_view;

pub(super) const PARTS: &[&PartV1] = &[
    &dialog::PART,
    &dropdown_menu::PART,
    &context_menu::PART,
    &popover::PART,
    &hover_card::PART,
    &tooltip::PART,
    &toaster::PART,
    &notification_stack::PART,
    &command_menu::PART,
    &filter_menu::PART,
    &profile_menu::PART,
    &color_picker::PART,
    &date_picker::PART,
    &date_range_picker::PART,
    &time_picker::PART,
    &dropzone::PART,
    &resizable::PART,
    &scroll_area::PART,
    &tree_view::PART,
    &data_table::PART,
    &stepper_form::PART,
    &progress_tracker::PART,
];
