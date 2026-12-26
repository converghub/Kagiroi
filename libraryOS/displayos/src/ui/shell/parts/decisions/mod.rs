//! decisions（判断・差分・地図）: what was decided and changed — a diff, a decision's table, what came of it.
//! Written by the decisions group alone: add a file a part (`CONTRACT.md`) and
//! list its `PART` in `PARTS` below, in the checklist's order.

use super::PartV1;

/// Drawing the group's parts share.
mod common;

pub(super) mod case_model;
pub(super) mod change_summary;
pub(super) mod commit_trail;
pub(super) mod conflict_radar;
pub(super) mod context_map;
pub(super) mod critical_path;
pub(super) mod decision_loop;
pub(super) mod decision_pipeline;
pub(super) mod decision_table;
pub(super) mod decision_tree;
pub(super) mod diff_timeline;
pub(super) mod experiment_card;
pub(super) mod extraction_review;
pub(super) mod fallback_chain;
pub(super) mod flow_builder;
pub(super) mod guardrail_funnel;
pub(super) mod handoff_swimlanes;
pub(super) mod inline_diff;
pub(super) mod integration_picker;
pub(super) mod integration_settings;
pub(super) mod judge_bracket;
pub(super) mod memory_graph;
pub(super) mod memory_panel;
pub(super) mod parallel_attempts;
pub(super) mod petri_net;
pub(super) mod project_card;
pub(super) mod repo_map;
pub(super) mod rerank_list;
pub(super) mod rewind_branches;
pub(super) mod root_cause_tree;
pub(super) mod source_map;
pub(super) mod threat_model;

pub(super) const PARTS: &[&PartV1] = &[
    &handoff_swimlanes::PART,
    &case_model::PART,
    &change_summary::PART,
    &commit_trail::PART,
    &conflict_radar::PART,
    &context_map::PART,
    &critical_path::PART,
    &decision_loop::PART,
    &decision_pipeline::PART,
    &decision_table::PART,
    &decision_tree::PART,
    &diff_timeline::PART,
    &inline_diff::PART,
    &extraction_review::PART,
    &fallback_chain::PART,
    &flow_builder::PART,
    &guardrail_funnel::PART,
    &judge_bracket::PART,
    &memory_graph::PART,
    &memory_panel::PART,
    &parallel_attempts::PART,
    &petri_net::PART,
    &repo_map::PART,
    &rerank_list::PART,
    &rewind_branches::PART,
    &root_cause_tree::PART,
    &source_map::PART,
    &threat_model::PART,
    &experiment_card::PART,
    &integration_picker::PART,
    &integration_settings::PART,
    &project_card::PART,
];
