//! base（基本の部品）: the parts the others are made of — a button, a tag,
//! a card, a spinner, fields and lists. Written by the base group alone:
//! add a file a part (`CONTRACT.md`) and list its `PART` in `PARTS` below,
//! in the checklist's order. Other groups may use what a file here makes
//! visible to `parts`.

use super::PartV1;

pub(super) mod avatar;
pub(super) mod badge;
pub(super) mod breadcrumb;
pub(super) mod button;
pub(super) mod card;
pub(super) mod checkbox;
pub(super) mod combobox;
pub(super) mod empty_state;
pub(super) mod form_field;
pub(super) mod icon_button;
pub(super) mod kbd;
pub(super) mod number_input;
pub(super) mod otp_input;
pub(super) mod pagination;
pub(super) mod rating;
pub(super) mod reaction_bar;
pub(in super::super) mod segmented_control;
pub(super) mod select;
pub(super) mod separator;
pub(super) mod skeleton;
pub(super) mod spinner;
pub(in super::super) mod switch;
pub(super) mod tag_input;
pub(super) mod text_area;
pub(super) mod text_field;
pub(super) mod toggle_group;

pub(super) const PARTS: &[&PartV1] = &[
    &avatar::PART,
    &badge::PART,
    &breadcrumb::PART,
    &button::PART,
    &card::PART,
    &checkbox::PART,
    &icon_button::PART,
    &kbd::PART,
    &separator::PART,
    &skeleton::PART,
    &spinner::PART,
    &switch::PART,
    &toggle_group::PART,
    &segmented_control::PART,
    &tag_input::PART,
    &text_field::PART,
    &text_area::PART,
    &number_input::PART,
    &otp_input::PART,
    &form_field::PART,
    &rating::PART,
    &reaction_bar::PART,
    &select::PART,
    &combobox::PART,
    &pagination::PART,
    &empty_state::PART,
];
