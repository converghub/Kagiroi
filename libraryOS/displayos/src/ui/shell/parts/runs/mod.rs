//! runs（実行と承認）: an agent at work and what it asks — a tool's call,
//! a card to approve, the controls of a run, its log. Written by the runs
//! group alone: add a file a part (`CONTRACT.md`) and list its `PART` in
//! `PARTS` below, in the checklist's order.

use super::PartV1;

pub(super) mod agent_activity_log;
pub(super) mod agent_checkpoints;
pub(super) mod agent_handoff;
pub(super) mod agent_inbox;
pub(super) mod agent_monitor;
pub(super) mod agent_queue;
pub(super) mod agent_recap;
pub(super) mod agent_steering;
pub(super) mod agent_trail;
pub(super) mod approval_card;
pub(super) mod approval_gates;
pub(super) mod autonomy_dial;
pub(super) mod decision_card;
pub(super) mod decision_inbox;
pub(super) mod permission_request;
pub(super) mod review_center;
pub(super) mod run_controls;
pub(super) mod run_transit;
pub(super) mod run_window;
pub(super) mod running_now;
pub(super) mod scheduled_runs;
pub(super) mod tool_access_map;
pub(super) mod tool_activity;
pub(super) mod tool_call_card;
pub(super) mod tool_calls_network;

pub(super) const PARTS: &[&PartV1] = &[
    &approval_card::PART,
    &approval_gates::PART,
    &permission_request::PART,
    &autonomy_dial::PART,
    &run_controls::PART,
    &run_transit::PART,
    &run_window::PART,
    &running_now::PART,
    &scheduled_runs::PART,
    &tool_activity::PART,
    &tool_call_card::PART,
    &tool_access_map::PART,
    &tool_calls_network::PART,
    &agent_activity_log::PART,
    &agent_checkpoints::PART,
    &agent_handoff::PART,
    &agent_inbox::PART,
    &agent_queue::PART,
    &agent_recap::PART,
    &agent_trail::PART,
    &agent_steering::PART,
    &agent_monitor::PART,
    &decision_card::PART,
    &decision_inbox::PART,
    &review_center::PART,
];
