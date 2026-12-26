//! graphs（エージェントの図）: how agents and their work hang together, drawn — boards, trees, lanes, a map.
//! Written by the graphs group alone: add a file a part (`CONTRACT.md`) and
//! list its `PART` in `PARTS` below, in the checklist's order.
//!
//! `diagram.rs` holds what the group's parts draw alike (who works, nodes,
//! lines and arrows, rows that come in, the choosing of a node).

use super::PartV1;

pub(super) mod agent_board;
pub(super) mod agent_branches;
pub(super) mod agent_crew;
pub(super) mod agent_cursors;
pub(super) mod agent_finder;
pub(super) mod agent_findings;
pub(super) mod agent_flame_graph;
pub(super) mod agent_fleet;
pub(super) mod agent_graph;
pub(super) mod agent_issue_stack;
pub(super) mod agent_lanes;
pub(super) mod agent_ledger;
pub(super) mod agent_loop;
pub(super) mod agent_metro_map;
pub(super) mod agent_org_chart;
pub(super) mod agent_overlap_map;
pub(super) mod agent_plan;
pub(super) mod agent_router;
pub(super) mod agent_sequence;
pub(super) mod agent_state_machine;
pub(super) mod agent_tree;
pub(super) mod agent_workbench;
pub(super) mod delegate_board;
mod diagram;
pub(super) mod fan_out_grid;
pub(super) mod handoff_relay;

pub(super) const PARTS: &[&PartV1] = &[
    &agent_board::PART,
    &agent_branches::PART,
    &agent_crew::PART,
    &agent_cursors::PART,
    &agent_finder::PART,
    &agent_findings::PART,
    &agent_flame_graph::PART,
    &agent_fleet::PART,
    &agent_graph::PART,
    &agent_issue_stack::PART,
    &agent_lanes::PART,
    &agent_ledger::PART,
    &agent_loop::PART,
    &agent_metro_map::PART,
    &agent_org_chart::PART,
    &agent_overlap_map::PART,
    &agent_plan::PART,
    &agent_router::PART,
    &agent_sequence::PART,
    &agent_state_machine::PART,
    &agent_tree::PART,
    &agent_workbench::PART,
    &delegate_board::PART,
    &fan_out_grid::PART,
    &handoff_relay::PART,
];
