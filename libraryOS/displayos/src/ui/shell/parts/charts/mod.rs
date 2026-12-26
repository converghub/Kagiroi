//! charts（数値と図表）: numbers and how they move — meters, trends, a budget, the time an agent took.
//! Written by the charts group alone: add a file a part (`CONTRACT.md`) and
//! list its `PART` in `PARTS` below, in the checklist's order.
//!
//! `plot.rs` is not a part: it is the drawing the group's charts share
//! (scales, axes, lines, marks, fills, a legend, missing readings).

use super::PartV1;

mod plot;

pub(super) mod agent_time_split;
pub(super) mod agent_timing;
pub(super) mod billing_schedule;
pub(super) mod breakdown_chart;
pub(super) mod compact_breakdown;
pub(super) mod context_compaction;
pub(super) mod context_window;
pub(super) mod cost_waterfall;
pub(super) mod kpi_chart;
pub(super) mod latency_range;
pub(super) mod metering_chart;
pub(super) mod model_usage;
pub(super) mod plan_vs_actual;
pub(super) mod rate_limit_planner;
pub(super) mod stat_card;
pub(super) mod token_budget;
pub(super) mod token_flow;
pub(super) mod token_forecast;
pub(super) mod trace_waterfall;
pub(super) mod trend_chart;
pub(super) mod usage_meter;

pub(super) const PARTS: &[&PartV1] = &[
    &breakdown_chart::PART,
    &compact_breakdown::PART,
    &kpi_chart::PART,
    &metering_chart::PART,
    &trend_chart::PART,
    &stat_card::PART,
    &usage_meter::PART,
    &model_usage::PART,
    &token_forecast::PART,
    &token_budget::PART,
    &token_flow::PART,
    &cost_waterfall::PART,
    &latency_range::PART,
    &trace_waterfall::PART,
    &plan_vs_actual::PART,
    &rate_limit_planner::PART,
    &billing_schedule::PART,
    &context_window::PART,
    &context_compaction::PART,
    &agent_timing::PART,
    &agent_time_split::PART,
];
