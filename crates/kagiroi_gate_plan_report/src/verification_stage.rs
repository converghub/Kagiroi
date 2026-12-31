//! Fast feedback, local integration and the explicit whole-tree audit.
use autogenesis_core::{
    fault_matrix_gate::{DEVELOPMENT_SAMPLE, FAULT_MATRIX_GATES, fault_matrix_gate},
    gate_plan::{
        COMPILE_INPUT_AUDIT_COMMAND, CONTROLLER_CHECKS_TEST_COMMAND as CHECKS,
        CROSS_PACKAGE_INPUT_GUARD_OBLIGATION, FULL_BROKER_TEST_COMMAND, GatePlanInput, GateSpec,
        IMPACT_MANIFEST_PATH, gate_execution_order, gate_spec_for_command, insert_or_merge_gate,
        merge_baseline_commands, typed_host_gate_command,
    },
    orchestration_suites,
};
use std::collections::{BTreeMap, BTreeSet};

const ARM_KERNEL: &str = "cargo check --package kagiroi_kernel --bin kagiroi_kernel --features kernel-build --target aarch64-unknown-none";
const DISPLAY: &str = "cargo test --package displayos --tests";
const REPORT: &str = "cargo test --package kagiroi_gate_plan_report";
const STAGE: &str = "cargo test --package kagiroi_gate_plan_report --lib verification_stage";
const CROSS: &str = CROSS_PACKAGE_INPUT_GUARD_OBLIGATION.verification;
const MATRIX: &str = DEVELOPMENT_SAMPLE.command;

const CORE: &str = "cargo test --package autogenesis_core";
const KERNEL: &str = "cargo test --package kagiroi_kernel --lib --tests";
const ABI: &str = "cargo test --package abi";
const RUNTIME: &str = "cargo test --package kagiroi_task_runtime --lib --tests";
const CONTROLLER: &str = "cargo test --package kagiroi_dev_controller --lib --tests";

enum Selection<'a> {
    Filter(&'a str),
    Target(&'a str),
    Library,
}

// Only plain filters or single Cargo targets with the *same* package,
// profile, feature set and harness. Flags or mixed selectors stay separate.
fn parent(command: &str) -> Option<(&'static str, Selection<'_>)> {
    let simple =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let args = command.strip_prefix("cargo test --package ")?;
    match args.split_once(' ')? {
        ("autogenesis_core", filter) if simple(filter) => Some((CORE, Selection::Filter(filter))),
        ("abi", "--lib") => Some((ABI, Selection::Library)),
        ("kagiroi_task_runtime", filter @ "canonical::tests") => {
            Some((RUNTIME, Selection::Filter(filter)))
        }
        ("kagiroi_task_runtime", "--test agent_task") => {
            Some((RUNTIME, Selection::Target("agent_task")))
        }
        ("kagiroi_dev_controller", "--test controller_managed_flight") => {
            Some((CONTROLLER, Selection::Target("controller_managed_flight")))
        }
        (package, args) => {
            let target = args.strip_prefix("--test ")?;
            simple(target).then_some((
                match package {
                    "displayos" => DISPLAY,
                    "kagiroi_kernel" => KERNEL,
                    "kagiroi_controller_checks" => CHECKS,
                    _ => return None,
                },
                Selection::Target(target),
            ))
        }
    }
}

// Fold only after the stage has selected its work. Keep the earliest slot
// (notably before fault injection), paths and reasons of every covered test.
// A slow gate that covers a quick one is no quick feedback itself: it goes
// after the quick gates that remain, so that they still answer first.
pub(super) fn combine_tests(
    gates: &mut Vec<GateSpec>,
    args: &GatePlanInput,
) -> BTreeMap<String, Vec<String>> {
    let mut covered = BTreeMap::new();
    // All three installer routes use the same isolated unittest runner, which
    // requires the executed and passed IDs to match the discovered cases.
    let bundle = typed_host_gate_command("build-orchestration", args);
    let harness = typed_host_gate_command("build-source-regular-development", args);
    let installer = typed_host_gate_command("kagiroi_broker_install_test", args);
    let measured = matches!(
        orchestration_suites::suite("kagiroi_broker_install_test"),
        Some((path, orchestration_suites::Runner::SystemUnittest))
            if path == orchestration_suites::BROKER_INSTALL.0
    );
    for command in [
        CORE, DISPLAY, KERNEL, ABI, RUNTIME, CONTROLLER, CHECKS, &bundle, &harness,
    ] {
        let Some(index) = gates
            .iter()
            .position(|g| g.command == command && g.invalidated)
        else {
            continue;
        };
        let mut full = gates.remove(index);
        let mut slot = index;
        let mut commands = Vec::new();
        let mut kept = 0;
        gates.retain(|gate| {
            let same_installer = measured
                && ((command == bundle && (gate.command == harness || gate.command == installer))
                    || (command == harness && gate.command == installer));
            if gate.invalidated
                && (same_installer || parent(&gate.command).is_some_and(|(p, _)| p == command))
            {
                slot = slot.min(kept);
                full.changed_paths.extend_from_slice(&gate.changed_paths);
                full.invalidation_reasons
                    .extend_from_slice(&gate.invalidation_reasons);
                full.invalidation_reasons
                    .push(format!("covered_test={}", gate.command));
                commands.push(gate.command.clone());
                false
            } else {
                kept += 1;
                true
            }
        });
        if !commands.is_empty() {
            full.changed_paths.sort();
            full.changed_paths.dedup();
            full.invalidation_reasons.sort();
            full.invalidation_reasons.dedup();
            covered.insert(full.gate_id.clone(), commands);
        }
        if !full.impacted_semantic_feedback_eligible {
            let quick = gates
                .iter()
                .rposition(|g| g.impacted_semantic_feedback_eligible);
            slot = slot.max(quick.map_or(0, |at| at + 1));
        }
        gates.insert(slot, full);
    }
    covered
}

// A successful package may still have run zero tests for a required filter
// or target. Compare this child's Cargo launches with its libtest summaries
// in execution order, never another run's supplementary names record.
pub fn covered_tests_passed(
    command: &str,
    covered: &serde_json::Value,
    stdout: &[u8],
    stderr: &[u8],
) -> bool {
    let Some(tests) = covered.as_array().filter(|items| !items.is_empty()) else {
        return false;
    };
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    let binaries: Vec<_> = stderr
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            line.strip_prefix("Running ")
                .or_else(|| line.strip_prefix("Doc-tests "))
        })
        .collect();
    let summaries: Vec<_> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("test result: ok. "))
        .collect();
    let ran = |path: &str| {
        binaries.len() == summaries.len()
            && binaries.iter().zip(&summaries).any(|(binary, summary)| {
                binary
                    .split_once(" (")
                    .is_some_and(|(name, _)| name == path)
                    && summary
                        .trim_start()
                        .split_once(" passed")
                        .is_some_and(|(count, _)| count.parse::<usize>().is_ok_and(|n| n > 0))
            })
    };
    tests.iter().all(|value| {
        let Some((full, selection)) = value.as_str().and_then(parent) else {
            return false;
        };
        full == command
            && match selection {
                Selection::Filter(filter) => stdout.lines().any(|line| {
                    line.strip_prefix("test ")
                        .and_then(|s| s.strip_suffix(" ... ok"))
                        .map(|name| name.strip_suffix(" - should panic").unwrap_or(name))
                        .is_some_and(|name| name.contains(filter))
                }),
                Selection::Target(target) => ran(&format!("tests/{target}.rs")),
                Selection::Library => ran("unittests src/lib.rs"),
            }
    })
}

fn ensure(gates: &mut Vec<GateSpec>, command: &str, args: &GatePlanInput) {
    if !gates.iter().any(|g| g.command == command) {
        gates.push(gate_spec_for_command(
            command,
            "merge-check",
            "full-local-gate-set",
            "full-cycle",
            args,
        ));
    }
}

fn finish(mut gates: Vec<GateSpec>, args: &GatePlanInput, matrix: bool) -> Vec<GateSpec> {
    if matrix {
        for group in FAULT_MATRIX_GATES {
            ensure(&mut gates, group.command, args);
        }
    }
    gates.sort_by_key(gate_execution_order);
    // Check the planner and its input table before spending minutes injecting faults.
    if let Some(first) = gates
        .iter()
        .position(|g| fault_matrix_gate(&g.command).is_some())
    {
        gates[first..].sort_by_key(|g| {
            !matches!(
                g.command.as_str(),
                "cargo test --package autogenesis_core gate_plan" | CROSS
            )
        });
    }
    gates
}

// The full planner already includes the workspace, documentation and xtask.
// Cover the expensive suites whose local routes can use individual targets.
pub(super) fn exhaustive(mut gates: Vec<GateSpec>, args: &GatePlanInput) -> Vec<GateSpec> {
    for command in [FULL_BROKER_TEST_COMMAND, DISPLAY, REPORT, CONTROLLER] {
        ensure(&mut gates, command, args);
    }
    finish(gates, args, true)
}

pub(super) fn merge(mut gates: Vec<GateSpec>, args: &GatePlanInput) -> Vec<GateSpec> {
    let matrix = gates
        .iter()
        .any(|g| fault_matrix_gate(&g.command).is_some());
    for command in merge_baseline_commands(args) {
        ensure(&mut gates, &command, args);
    }
    finish(gates, args, matrix)
}

fn replace(gate: &GateSpec, command: &str, args: &GatePlanInput) -> GateSpec {
    let mut result = gate_spec_for_command(command, "focused-check", "targeted-test", "", args);
    result.changed_paths.clone_from(&gate.changed_paths);
    result
        .invalidation_reasons
        .extend(gate.invalidation_reasons.iter().cloned());
    result
}

// These modules are compiled only by the broker library test harness.
// A tests.rs suffix alone does not establish that a file is private.
fn broker_unit_module(path: &str) -> Option<&'static str> {
    Some(match path.strip_prefix("tools/kagiroi_broker/src/")? {
        "compiler_wrapper/tests.rs" => "compiler_wrapper",
        "containerization_projection/tests.rs" => "containerization_projection",
        "devcycle/tests.rs" | "devcycle/snapshot/tree/tests.rs" => "devcycle",
        "docgen_tests.rs" => "docgen",
        "flight_prejoin_lifecycle_tests.rs" | "flight_publication_failure_tests.rs" => "flight",
        "host_admission/child_share_tests.rs" => "host_admission",
        "prebuilt_tests.rs" => "prebuilt",
        "reserved_publication/tests.rs" => "reserved_publication",
        _ => return None,
    })
}

fn broker_test_target(path: &str) -> Option<&'static str> {
    (path == "tools/kagiroi_broker/tests/cli.rs").then_some("cli")
}

// The broker's library audits every test source (fsio and supervise).
// Retain those audits and both binaries. Narrow the integration targets only
// when the *entire* candidate edits these existing, private test sources.
pub(super) fn focus_broker_tests(
    gates: &mut [GateSpec],
    args: &GatePlanInput,
    impact: &serde_json::Value,
) {
    let Some(gate) = gates
        .iter_mut()
        .find(|g| g.command == FULL_BROKER_TEST_COMMAND)
    else {
        return;
    };
    let Some(paths) = autogenesis_core::impact_manifest::observed_modified_regular(impact) else {
        return;
    };
    if paths.is_empty()
        || paths.len() != gate.changed_paths.len()
        || impact["changed_paths"].as_array().map(Vec::len) != Some(paths.len())
        || !gate
            .changed_paths
            .iter()
            .all(|p| paths.contains(p.as_str()))
    {
        return;
    }
    let mut targets = BTreeSet::new();
    for path in paths {
        if broker_unit_module(path).is_some() {
            continue;
        }
        let Some(target) = broker_test_target(path) else {
            return;
        };
        targets.insert(target);
    }
    let mut command = String::from("cargo test --package kagiroi_broker --lib --bins");
    for name in targets {
        command.push_str(" --test ");
        command.push_str(name);
    }
    command.push_str(" -- --test-threads=4");
    *gate = replace(gate, &command, args);
}

// Name the test that imports the code before using the directory's
// representative. A package shelf edit, for example, never reaches shell input.
fn display_target(path: &str, modified: bool) -> Option<&'static str> {
    let src = path.strip_prefix("libraryOS/displayos/src/")?;
    Some(match src {
        "shell/pkg.rs"
        | "shell/pkg_board.rs"
        | "shell/pkg_core.rs"
        | "shell/pkg_live.rs"
        | "shell/pkg_rollback.rs"
        | "shell/pkg_shelf.rs" => "pkg_command_tests",
        "shell/commands/command_hash.rs" => "registered_wait_driver_tests",
        "shell/licences.rs" => "ime_mozc_contract_tests",
        "ui/terminal/application.rs" => "terminal_application_grid",
        "ui/terminal/raster.rs" => "terminal_raster_tests",
        _ if src.starts_with("ui/terminal/") => "terminal_damage_regression_tests",
        _ if src.starts_with("session/") => "display_session_readiness_tests",
        _ if src.starts_with("shell/")
            || src.starts_with("ui/ime/")
            || src.starts_with("ui/pointer/") =>
        {
            "shell_input_batch_contract_tests"
        }
        _ if src.starts_with("runtime/tasks/wayland_runtime/") => {
            match src.strip_prefix("runtime/tasks/wayland_runtime/")? {
                "core.rs" | "output_events.rs" | "wayland_dispatch.rs" => {
                    "wayland_window_ownership_tests"
                }
                "clipboard_stream.rs"
                | "desktop_keymap.rs"
                | "seat_input.rs"
                | "seat_output.rs" => "wayland_seat_input_contract",
                "dbus_auth.rs"
                | "dbus_budget.rs"
                | "dbus_hello_observer.rs"
                | "dbus_transport.rs"
                | "service_cycle.rs" => "wayland_dbus_io_budget_tests",
                "dbus_match_rule.rs" => "wayland_dbus_match_rule_tests",
                "pid_match.rs" => "wayland_pid_match_tests",
                "presentable_surface_stop_judgement.rs" => {
                    "presentable_surface_stop_judgement_tests"
                }
                "scheduler_candidate.rs" => "display_session_readiness_tests",
                "subsurfaces.rs" => "wayland_subsurfaces",
                _ => "wayland_dbus_activation_policy_tests",
            }
        }
        // New and removed modules outside the representative directories
        // still require the package suite.
        _ if !modified => return None,
        "ui/renderer.rs" | "ui/input/pending.rs" => "software_renderer_damage_tests",
        "ui/gpu/composite.rs" => "rounded_wayland_composition_tests",
        "ui/dawn.rs"
        | "ui/gpu/scene3d.rs"
        | "ui/gpu/render_graph.rs"
        | "ui/gpu/zero_waste.rs"
        | "ui/renderer_engine.rs"
        | "ui/command_palette.rs"
        | "ui/autogenesis_feed.rs" => "dawn_zero_contract_tests",
        _ if src.starts_with("ui/renderer_engine/") && src.ends_with(".rs") => {
            "dawn_zero_contract_tests"
        }
        "runtime/lifecycle.rs" => "replay_contract",
        _ if src.starts_with("runtime/replay/")
            && (src.ends_with(".py") || src.ends_with(".rs")) =>
        {
            "replay_contract"
        }
        "runtime/reader_compat.rs"
        | "runtime/reader_compat.py"
        | "runtime/reader_diagnostics.rs"
        | "runtime/reader_glass.rs"
        | "runtime/reader_lab.rs"
        | "runtime/reader_lab.py"
        | "runtime/reader_stream.rs"
        | "storage/reader_source.rs"
        | "storage/transfers.rs" => "registered_wait_driver_tests",
        _ if src.starts_with("storage/live_") && src.ends_with(".rs") => {
            "registered_wait_driver_tests"
        }
        _ => return None,
    })
}

// Prefer the test for the edited package to tests of its consumers. A
// repository-wide audit must never displace the product test, even if it
// sorts first or there is a named test in the auditor's own package.
fn rank(command: &str, path: &str) -> u8 {
    if matches!(command, CROSS | COMPILE_INPUT_AUDIT_COMMAND) {
        return 4;
    }
    if let Some(test) = command.strip_prefix("cargo test --package ") {
        let package = test.split_whitespace().next().unwrap_or_default();
        if path.split('/').take(2).any(|part| part == package)
            || (package == "libos_common" && path.starts_with("libraryOS/common/"))
        {
            return if command.contains(" --test ") { 0 } else { 1 };
        }
        return 2;
    }
    3
}

// dawn_zero_contract_tests loads the production shell through shell_workbench_tests.
// Only name modules present in that host build. In particular, the readers need
// reader-restart, pkg_command_tests also loads update_board, and memo_routing
// loads spatial/turns. Unknown files keep the full suite.
fn workbench_source(path: &str) -> bool {
    let Some(stem) = path
        .strip_prefix("libraryOS/displayos/src/ui/shell/")
        .and_then(|path| path.strip_suffix(".rs"))
    else {
        return false;
    };
    let (directory, module) = stem.split_at(stem.rfind('/').map_or(0, |index| index + 1));
    let modules = match directory {
        "" => {
            "aliases apps arrangement boot carry command config custom describe dots draw_list
            format fx grain_paint grain_scene history input_line keys layout menu mod motion
            notices paint palette panels panes pointer processes programs rates requests scale settings
            settings_file snapshot stage start task theme toasts trial undo update_art
            update_points update_shelf updates views widgets"
        }
        "draw_list/" => "projection",
        "mac/" => "draw lane mod words",
        "paint/" => "triangle",
        "parts/" => "checklist comparison field float gallery kit mod",
        "parts/base/" => {
            "avatar badge breadcrumb button card checkbox combobox empty_state
            form_field icon_button kbd mod number_input otp_input pagination
            rating reaction_bar segmented_control select separator skeleton
            spinner switch tag_input text_area text_field toggle_group"
        }
        "parts/charts/" => {
            "agent_time_split agent_timing billing_schedule breakdown_chart
            compact_breakdown context_compaction context_window
            cost_waterfall kpi_chart latency_range metering_chart mod
            model_usage plan_vs_actual plot rate_limit_planner stat_card
            token_budget token_flow token_forecast trace_waterfall
            trend_chart usage_meter"
        }
        "parts/chat/" => {
            "ai_answer away_summary chat_composer cited_answer code_block
            collaboration_stream comment_thread comments_panel
            deep_research_progress email_draft message_actions mod
            model_picker model_router prompt_history prompt_library
            reasoning_summary response_stream setup_guide smart_recommendation
            thinking_loader thinking_state tips_panel writing_assistant"
        }
        "parts/decisions/" => {
            "case_model change_summary commit_trail common conflict_radar
            context_map critical_path decision_loop decision_pipeline
            decision_table decision_tree diff_timeline experiment_card
            extraction_review fallback_chain flow_builder
            guardrail_funnel handoff_swimlanes inline_diff
            integration_picker integration_settings judge_bracket
            memory_graph memory_panel mod parallel_attempts petri_net
            project_card repo_map rerank_list rewind_branches
            root_cause_tree source_map threat_model"
        }
        "parts/effects/" => {
            "apricot_gradient blur_crossfade flow gradient_floor
            gradient_text grid_background iris_gradient lagoon_gradient mod
            number_ticker shimmer_loader text_reveal tilt_card"
        }
        "parts/graphs/" => {
            "agent_board agent_branches agent_crew agent_cursors agent_finder
            agent_findings agent_flame_graph agent_fleet agent_graph
            agent_issue_stack agent_lanes agent_ledger agent_loop
            agent_metro_map agent_org_chart agent_overlap_map agent_plan
            agent_router agent_sequence agent_state_machine agent_tree
            agent_workbench delegate_board diagram fan_out_grid
            handoff_relay mod"
        }
        "parts/motion/" => "mod sheen spin spring stagger stroke swap ticker",
        "parts/overlay/" => {
            "color_picker command_menu context_menu data_table date_picker
            date_range_picker dialog dropdown_menu dropzone filter_menu
            hover_card mod notification_stack popover profile_menu
            progress_tracker resizable scroll_area stepper_form time_picker
            toaster tooltip tree_view"
        }
        "parts/runs/" => {
            "agent_activity_log agent_checkpoints agent_handoff agent_inbox
            agent_monitor agent_queue agent_recap agent_steering agent_trail
            approval_card approval_gates autonomy_dial decision_card
            decision_inbox mod permission_request review_center run_controls
            run_transit run_window running_now scheduled_runs tool_access_map
            tool_activity tool_call_card tool_calls_network"
        }
        "spatial/" => {
            "arrivals camera city daybreak desktop entry guide hud
            internet mesh mod orbits pace paper_fallback render
            ribbon softsky tests tour transition vermillion wires"
        }
        "task/" => "retained",
        "task/retained/" => "tests",
        _ => return false,
    };
    modules.split_ascii_whitespace().any(|name| name == module)
}

// Called only for paths already mapped to dawn_zero_contract_tests below.
// One libtest filter must exercise the entire sample. With two filters a
// missing module could be masked by the other module's successful tests.
fn workbench_filter(path: &str) -> Option<String> {
    let stem = path
        .strip_prefix("libraryOS/displayos/")?
        .strip_suffix(".rs")?;
    if let Some(module) = stem.strip_prefix("tests/support/") {
        return match module {
            // Both provide fixtures to other modules in this binary.
            "document_memo_tests" | "shell_system_tests" => None,
            _ => Some(match module.strip_prefix("parts/") {
                Some(group) => format!("shell_parts_tests::{group}::"),
                None => format!("{module}::"),
            }),
        };
    }
    let source = stem.strip_prefix("src/ui/shell/")?;
    let filter = match source {
        "update_art" | "update_points" | "update_shelf" | "updates" => "shell_updates_tests::",
        "task/retained" | "task/retained/tests" => "task::retained::",
        "parts/motion/spring" => "parts_motion_tests::",
        // softsky is included by draw_list, outside the spatial module.
        "spatial/softsky" => "draw_list::softsky::",
        _ if source.starts_with("spatial/") => "spatial",
        _ if source.starts_with("mac/") => "shell_mac_tests::",
        _ => {
            let (group, _) = source.strip_prefix("parts/")?.split_once('/')?;
            return match group {
                "motion" => None,
                // Include the flow renderer's own tests as well.
                "effects" => Some("::effects".into()),
                _ => Some(format!("shell_parts_tests::{group}_tests::")),
            };
        }
    };
    Some(filter.into())
}

// Select existing integration tests and their known private modules.
// Shared helpers, target-set changes and unknown options keep the suite.
fn integration_targets(gate: &GateSpec, modified: &BTreeSet<&str>) -> Option<String> {
    let (package, root) = match gate.command.as_str() {
        DISPLAY => ("displayos", "libraryOS/displayos/tests/"),
        "cargo test --package property-tests" => ("property-tests", "tests/property/tests/"),
        CONTROLLER => (
            "kagiroi_dev_controller",
            "tools/kagiroi_dev_controller/tests/",
        ),
        CHECKS => (
            "kagiroi_controller_checks",
            "crates/kagiroi_controller_checks/tests/",
        ),
        "cargo test --package kagiroi_rt" => ("kagiroi_rt", "libraryOS/kagiroi_rt/tests/"),
        "cargo test --package mcp-kagiroi-bridge" => {
            ("mcp-kagiroi-bridge", "tools/mcp_bridge/tests/")
        }
        "cargo test --package libos_common" => ("libos_common", "libraryOS/common/tests/"),
        "cargo test --package ioos" => ("ioos", "libraryOS/ioos/tests/"),
        "cargo test --package storageos" => ("storageos", "libraryOS/storageos/tests/"),
        _ => return None,
    };
    let mut targets = BTreeSet::new();
    for path in &gate.changed_paths {
        let edited = modified.contains(path.as_str());
        if package == "displayos"
            && let Some(target) = display_target(path, edited)
        {
            targets.insert(target);
            continue;
        }
        if !edited {
            return None;
        }
        if package == "displayos" && workbench_source(path) {
            targets.insert("dawn_zero_contract_tests");
            continue;
        }
        let name = path.strip_prefix(root)?.strip_suffix(".rs")?;
        // DisplayOS keeps private modules under the two respective test
        // roots. Coalesce multiple edits into one invocation of each owner.
        let name = if package == "displayos" && name.starts_with("support/") {
            match name.strip_prefix("support/")?.strip_suffix("_tests")? {
                "terminal_ansi_sample"
                | "terminal_ansi"
                | "terminal_assist"
                | "terminal_block"
                | "terminal_reflow"
                | "terminal_selection"
                | "terminal_vt_keys"
                | "terminal_vt_parser"
                | "terminal_vt_program"
                | "terminal_vt_screen"
                | "terminal_word" => "terminal_damage_regression_tests",
                "shell_workbench"
                | "shell_dock"
                | "shell_key_sheet"
                | "shell_mac"
                | "shell_parts"
                | "shell_polish"
                | "shell_scale"
                | "shell_settings"
                | "shell_spatial"
                | "shell_system"
                | "shell_toast"
                | "shell_trial"
                | "shell_updates"
                | "parts_motion"
                | "document_memo"
                | "orchestrator_runtime_report"
                | "caret_blink"
                | "parts/base"
                | "parts/charts"
                | "parts/chat"
                | "parts/decisions"
                | "parts/effects"
                | "parts/graphs"
                | "parts/overlay"
                | "parts/runs" => "dawn_zero_contract_tests",
                _ => return None,
            }
        } else {
            name
        };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        targets.insert(name);
    }
    let mut cmd = format!("cargo test --package {package}");
    for name in &targets {
        cmd.push_str(" --test ");
        cmd.push_str(name);
    }
    if package == "displayos"
        && targets.len() == 1
        && targets.contains("dawn_zero_contract_tests")
        && let Some((first, rest)) = gate.changed_paths.split_first()
        && let Some(filter) = workbench_filter(first)
        && rest
            .iter()
            .all(|p| workbench_filter(p).as_ref() == Some(&filter))
    {
        cmd.push(' ');
        cmd.push_str(&filter);
    }
    (!gate.changed_paths.is_empty()).then_some(cmd)
}

pub(super) fn development(
    all: &[GateSpec],
    args: &GatePlanInput,
    modified: &BTreeSet<&str>,
) -> Vec<GateSpec> {
    let mut selected = BTreeMap::new();
    let mut local = BTreeMap::new();
    for gate in all {
        let command = gate.command.as_str();
        if fault_matrix_gate(command).is_some() {
            insert_or_merge_gate(&mut selected, replace(gate, MATRIX, args));
        } else if gate.impacted_semantic_feedback_eligible
            || command == ARM_KERNEL
            || gate.gate_id == "docs-doc-lint"
            || orchestration_suites::command_id(command).is_some()
        {
            insert_or_merge_gate(&mut selected, gate.clone());
        } else {
            for path in &gate.changed_paths {
                let priority = (rank(command, path), gate.estimated_ms, &gate.gate_id);
                let best = local.entry(path).or_insert((priority, gate));
                if priority < best.0 {
                    *best = (priority, gate);
                }
            }
        }
    }
    // The harness tests only the broker installer. Check the entire plan:
    // edits to the broker's policy can be listed under a different gate.
    const HARNESS: &str = "build-source-regular-development";
    if !args.full
        && let Some(harness) = selected.get(HARNESS)
        && !harness.changed_paths.is_empty()
        && all.iter().flat_map(|gate| &gate.changed_paths).all(|path| {
            let runs = |id: &str| {
                selected.get(id).is_some_and(|suite| {
                    suite.invalidated
                        && suite.command == typed_host_gate_command(id, args)
                        && suite.changed_paths.contains(path)
                })
            };
            modified.contains(path.as_str())
                && orchestration_suites::consumers(path)
                    .is_some_and(|ids| ids.into_iter().all(runs))
        })
    {
        selected.remove(HARNESS);
    }
    // A cheap host check is not a substitute for the Rust test of the
    // edited file. Only defer fallbacks and the broad kernel/inventory
    // companions when the production check already covers the same path.
    let covered: BTreeSet<_> = selected
        .values()
        .filter(|g| g.command != MATRIX)
        .flat_map(|g| g.changed_paths.iter().cloned())
        .collect();
    // Keep the package's ordinary rank over repository-wide consumers.
    let broker_sample = all
        .iter()
        .find(|g| g.command == FULL_BROKER_TEST_COMMAND)
        .and_then(|g| {
            let first = g.changed_paths.first()?;
            if !g.changed_paths.iter().all(|p| modified.contains(p.as_str())) {
                return None;
            }
            if let Some(target) = broker_test_target(first) {
                return g
                    .changed_paths
                    .iter()
                    .all(|p| broker_test_target(p) == Some(target))
                    .then(|| format!("cargo test --package kagiroi_broker --test {target} -- --test-threads=4"));
            }
            let module = broker_unit_module(first)?;
            g.changed_paths.iter().all(|p| broker_unit_module(p) == Some(module)).then(|| {
                format!("cargo test --package kagiroi_broker --lib {module}:: -- --test-threads=4")
            })
        });
    let mut focused = BTreeMap::new();
    for (path, ((priority, ..), gate)) in local {
        if covered.contains(path)
            && (priority >= 3
                || gate.command == "cargo test --package kagiroi_kernel --lib --tests"
                || matches!(
                    path.as_str(),
                    "xtask/support/boundary-policy/release_budgets.yaml"
                        | "xtask/support/boundary-policy/kernel_linux_policy_backflow_counts.txt"
                ))
        {
            continue;
        }
        let command = match gate.command.as_str() {
            // The Rust contract reads the built dictionary. Only narrow the
            // target when the generator's own Python suite also runs.
            DISPLAY
                if modified.contains(path.as_str())
                    && selected
                        .get("kagiroi_ime_mozc_test")
                        .is_some_and(|suite| suite.changed_paths.contains(path)) =>
            {
                "cargo test --package displayos --test ime_mozc_contract_tests"
            }
            FULL_BROKER_TEST_COMMAND if path == "tools/kagiroi_broker/src/lanes.rs" => {
                "cargo test --package kagiroi_broker --lib lanes::tests"
            }
            FULL_BROKER_TEST_COMMAND if path == "tools/kagiroi_broker/src/identity.rs" => {
                "cargo test --package kagiroi_broker --lib identity::tests"
            }
            FULL_BROKER_TEST_COMMAND => broker_sample.as_deref().unwrap_or(
                "cargo test --package kagiroi_broker --test flight development_cycle_releases_its_",
            ),
            "cargo test --package xtask impact_manifest" if path == IMPACT_MANIFEST_PATH => STAGE,
            REPORT if path == "crates/kagiroi_gate_plan_report/src/verification_stage.rs" => STAGE,
            "cargo test --package xtask" | "cargo test --package xtask autogenesis" => {
                "cargo check --package xtask --all-targets"
            }
            RUNTIME => {
                "cargo test --package kagiroi_task_runtime --lib a_lane_gone_after_a_release_is_retired"
            }
            other => other,
        };
        let sample = focused.entry(command).or_insert_with(|| {
            let mut sample = if command == gate.command {
                gate.clone()
            } else {
                replace(gate, command, args)
            };
            sample.changed_paths.clear();
            sample
        });
        sample.changed_paths.push(path.clone());
    }
    // The package's default test set already contains its library tests.
    if focused.contains_key(REPORT)
        && let Some(stage) = focused.remove(STAGE)
    {
        let full = focused.get_mut(REPORT).unwrap();
        full.changed_paths.extend(stage.changed_paths);
        full.changed_paths.sort();
        full.changed_paths.dedup();
        full.invalidation_reasons.extend(stage.invalidation_reasons);
    }
    // The manifest may also select one of these targets directly (including
    // through a support file). Only exact, unfiltered invocations overlap.
    if let Some(mut display) = focused.remove(DISPLAY) {
        if let Some(command) = integration_targets(&display, modified) {
            for target in command.split(" --test ").skip(1) {
                let direct = format!("cargo test --package displayos --test {target}");
                if parent(&direct).is_some()
                    && let Some(single) = focused.remove(direct.as_str())
                {
                    insert_or_merge_gate(&mut selected, replace(&single, &command, args));
                }
            }
            display = replace(&display, &command, args);
        }
        insert_or_merge_gate(&mut selected, display);
    }
    for mut sample in focused.into_values() {
        if let Some(command) = integration_targets(&sample, modified) {
            sample = replace(&sample, &command, args);
        }
        insert_or_merge_gate(&mut selected, sample);
    }
    let mut gates: Vec<_> = selected.into_values().collect();
    gates.sort_by_key(gate_execution_order);
    gates
}

#[cfg(test)]
mod tests {
    use super::*;
    use autogenesis_core::gate_plan::FULL_XTASK_TEST_COMMAND;

    fn development(all: &[GateSpec], args: &GatePlanInput) -> Vec<GateSpec> {
        super::development(all, args, &BTreeSet::new())
    }

    #[test]
    fn installer_runs_once_without_expanding_a_focused_edit() {
        let script = "scripts/tests/kagiroi_broker_install_test.py";
        let policy = "xtask/support/broker-policy.v1.json";
        let installer = typed_host_gate_command("build-source-regular-development", &input());
        for id in [
            "build-orchestration",
            orchestration_suites::id(script).unwrap(),
        ] {
            let command = typed_host_gate_command(id, &input());
            let mut gates = vec![routed(&installer, script), routed(&command, policy)];
            let mut distinct = gates.clone();
            distinct[1].command.push_str(" --other");
            assert!(combine_tests(&mut distinct, &input()).is_empty());
            let mut inactive = gates.clone();
            inactive[0].invalidated = false;
            assert!(combine_tests(&mut inactive, &input()).is_empty());
            let covered = combine_tests(&mut gates, &input());
            assert_eq!(gates.len(), 1);
            assert_eq!(gates[0].changed_paths, [script, policy]);
            assert_eq!(covered[&gates[0].gate_id].len(), 1);
            assert_eq!(has(&gates, &command), id == "build-orchestration");
        }
    }

    #[test]
    fn a_slow_bundle_does_not_take_the_place_of_the_quick_gates_left() {
        let [harness, inventory, bundle] = [
            "build-source-regular-development",
            "kernel-source-inventory",
            "build-orchestration",
        ]
        .map(|id| typed_host_gate_command(id, &input()));
        let mut gates: Vec<_> = [&harness, &inventory, CROSS, &bundle]
            .map(|c| routed(c, c))
            .to_vec();
        for gate in &mut gates {
            gate.impacted_semantic_feedback_eligible =
                gate.command == harness || gate.command == inventory;
        }
        let covered = combine_tests(&mut gates, &input());
        // Every test is still there; only the first answer comes sooner.
        let order: Vec<_> = gates.iter().map(|g| g.command.as_str()).collect();
        assert_eq!(order, [inventory.as_str(), bundle.as_str(), CROSS]);
        assert_eq!(covered[&gates[1].gate_id], [harness.clone()]);
        assert!(gates[1].changed_paths.contains(&harness));
        // With no quick gate left the bundle keeps the earliest slot.
        let mut gates = [&harness, CROSS, &bundle].map(|c| routed(c, c)).to_vec();
        for gate in &mut gates {
            gate.impacted_semantic_feedback_eligible = gate.command == harness;
        }
        combine_tests(&mut gates, &input());
        assert_eq!(gates[0].command, bundle);
        assert_eq!(gates.len(), 2);
    }

    #[test]
    fn whole_packages_cover_only_their_plain_subsets_in_the_first_slot() {
        let commands = [
            CROSS,
            "cargo test --package abi --lib",
            ABI,
            CORE,
            "cargo test --package displayos --test first",
            DISPLAY,
            KERNEL,
            "cargo test --package kagiroi_kernel --test boot_archive_loading",
            "cargo test --package displayos --test second",
            "cargo test --package autogenesis_core gate_plan",
            "cargo test --package displayos --test third --features alternate",
            "cargo test --package kagiroi_kernel --lib --features host-registered-wait-contract",
            "cargo test --package autogenesis_core gate_plan -- --exact",
            "cargo test --package xtask gate_plan",
        ];
        let mut gates = commands.map(|cmd| routed(cmd, cmd)).to_vec();
        let covered = combine_tests(&mut gates, &input());
        assert_eq!(gates.len(), 8);
        assert_eq!(gates[0].command, CORE);
        assert_eq!(gates[0].changed_paths.len(), 3);
        assert!(gates[0].changed_paths.iter().any(|p| p == CROSS));
        assert_eq!(covered[&gates[0].gate_id].len(), 2);
        assert_eq!(covered[&gates[2].gate_id].len(), 2);
        assert_eq!(covered.len(), 4);
        for command in &commands[10..] {
            assert!(has(&gates, command));
        }
        let filter = "cargo test --package kagiroi_task_runtime canonical::tests";
        let mut runtime = [filter, RUNTIME].map(|c| routed(c, c)).to_vec();
        let covered = combine_tests(&mut runtime, &input());
        assert_eq!(runtime.len(), 1);
        assert_eq!(covered[&runtime[0].gate_id], [filter]);
        assert!(covered_tests_passed(
            RUNTIME,
            &serde_json::json!([filter]),
            b"test canonical::tests::binding ... ok\n",
            b""
        ));
        assert!(!covered_tests_passed(
            RUNTIME,
            &serde_json::json!([filter]),
            b"test other::tests::binding ... ok\n",
            b""
        ));
        for (full, target) in [
            (RUNTIME, "agent_task"),
            (CONTROLLER, "controller_managed_flight"),
            (CHECKS, "controller_compile_inputs"),
            (CHECKS, "controller_gate_inventory"),
            (CHECKS, "controller_source_checks"),
        ] {
            let package = full.strip_suffix(" --lib --tests").unwrap_or(full);
            let command = format!("{package} --test {target}");
            let mut gates = [command.as_str(), full].map(|c| routed(c, c)).to_vec();
            let covered = combine_tests(&mut gates, &input());
            assert_eq!(gates.len(), 1);
            let tests = serde_json::json!(covered[&gates[0].gate_id]);
            let launch = format!("Running tests/{target}.rs (out/test)");
            let ok = b"test result: ok. 1 passed; 0 failed\n";
            assert!(covered_tests_passed(full, &tests, ok, launch.as_bytes()));
            assert!(!covered_tests_passed(full, &tests, ok, b""));
        }
        let mut alone = vec![routed(CROSS, "src/foo.rs")];
        assert!(combine_tests(&mut alone, &input()).is_empty());
        assert!(has(&alone, CROSS));
    }

    #[test]
    fn another_binary_or_an_ignored_test_cannot_satisfy_a_covered_selection() {
        use serde_json::json;
        let target = json!(["cargo test --package displayos --test surface"]);
        let launches =
            b"     Running unittests src/lib.rs (lib)\n     Running tests/surface.rs (test)\n";
        let ok = "test result: ok. 1 passed; 0 failed\n";
        let zero = "test result: ok. 0 passed; 0 failed\n";
        assert!(covered_tests_passed(
            DISPLAY,
            &target,
            format!("{zero}{ok}").as_bytes(),
            launches
        ));
        assert!(!covered_tests_passed(
            DISPLAY,
            &target,
            format!("{ok}{zero}").as_bytes(),
            launches
        ));
        assert!(!covered_tests_passed(
            DISPLAY,
            &target,
            ok.as_bytes(),
            launches
        ));
        assert!(!covered_tests_passed(
            DISPLAY,
            &target,
            ok.as_bytes(),
            b"Running tests/other.rs (test)\n"
        ));
        assert!(covered_tests_passed(
            ABI,
            &json!(["cargo test --package abi --lib"]),
            ok.as_bytes(),
            b"Running unittests src/lib.rs (lib)\n"
        ));
        let filters = json!([CROSS, "cargo test --package autogenesis_core gate_plan"]);
        let all = b"test cross_package_inputs::a ... ok\ntest gate_plan::b ... ok\n";
        assert!(covered_tests_passed(CORE, &filters, all, b""));
        assert!(!covered_tests_passed(ABI, &filters, all, b""));
        let panic = json!(["cargo test --package autogenesis_core panic"]);
        let label = b"test unrelated - should panic ... ok\n";
        let named = b"test panic_handler - should panic ... ok\n";
        assert!(!covered_tests_passed(CORE, &panic, label, b""));
        assert!(covered_tests_passed(CORE, &panic, named, b""));
        assert!(!covered_tests_passed(
            CORE,
            &filters,
            b"test cross_package_inputs::a ... ok\ntest gate_plan::b ... ignored\n",
            b""
        ));
    }

    #[test]
    fn only_observed_edits_to_cargo_test_roots_run_as_named_targets() {
        let a = "libraryOS/displayos/tests/registered_wait_driver_tests.rs";
        let b = "libraryOS/displayos/tests/terminal_application_grid.rs";
        let mut broad = routed(DISPLAY, a);
        broad.changed_paths.push(b.into());
        let both = BTreeSet::from([a, b]);
        let quick = super::development(std::slice::from_ref(&broad), &input(), &both);
        assert_eq!(quick.len(), 1);
        assert_eq!(
            quick[0].command,
            "cargo test --package displayos --test registered_wait_driver_tests --test terminal_application_grid"
        );
        assert_eq!(quick[0].changed_paths, broad.changed_paths);
        assert!(has(&merge(vec![broad.clone()], &input()), DISPLAY));
        assert!(integration_targets(&broad, &BTreeSet::from([a])).is_none());
        for path in [
            "support/helper.rs",
            "--help.rs",
            "a b.rs",
            "a;true.rs",
            "*.rs",
            ".rs",
        ] {
            let path = format!("libraryOS/displayos/tests/{path}");
            assert!(
                integration_targets(&routed(DISPLAY, &path), &BTreeSet::from([path.as_str()]))
                    .is_none()
            );
        }
        let main = "libraryOS/displayos/src/main.rs";
        assert!(integration_targets(&routed(DISPLAY, main), &BTreeSet::from([main])).is_none());
    }

    #[test]
    fn an_explicit_display_test_in_a_batch_runs_once() {
        let shelf = "libraryOS/displayos/src/shell/pkg_shelf.rs";
        let alias = "libraryOS/displayos/src/shell/alias_cmd.rs";
        let test = "libraryOS/displayos/tests/shell_input_batch_contract_tests.rs";
        let explicit = "cargo test --package displayos --test shell_input_batch_contract_tests";
        let mut display = routed(DISPLAY, shelf);
        display.changed_paths.push(alias.into());
        let edited = BTreeSet::from([shelf, alias, test]);
        let sample = super::development(
            &[display.clone(), routed(explicit, test)],
            &input(),
            &edited,
        );
        assert_eq!(sample.len(), 1);
        assert_eq!(
            sample[0].command,
            "cargo test --package displayos --test pkg_command_tests --test shell_input_batch_contract_tests"
        );
        assert_eq!(
            sample[0].changed_paths,
            Vec::from_iter(edited.iter().copied())
        );
        let filtered = format!("{explicit} routing_a_key");
        let distinct = super::development(&[display, routed(&filtered, test)], &input(), &edited);
        assert_eq!(distinct.len(), 2);
        assert!(has(&distinct, &filtered));
    }

    #[test]
    fn development_keeps_every_short_host_check_before_ranking_fallbacks() {
        let args = input();
        let ids = [
            "kernel-source-inventory",
            "boundary-wiring-development",
            "mac-vz-containerization-controller-static",
            "lean-diagnostic-admission",
            "build-process-custodian-protocol",
            "parallel-workspace",
            "build-source-regular-development",
            "input-proof-regression",
        ];
        let path = "xtask/support/broker-policy.v1.json";
        let mut all = ids
            .map(|id| routed(&typed_host_gate_command(id, &args), path))
            .to_vec();
        all.push(routed(FULL_XTASK_TEST_COMMAND, path));
        let sample = development(&all, &args);
        for id in ids {
            let cmd = typed_host_gate_command(id, &args);
            assert_eq!(
                sample
                    .iter()
                    .filter(|gate| gate.invalidated && gate.command == cmd)
                    .count(),
                1,
                "{id}"
            );
        }
    }

    #[test]
    fn a_dedicated_python_test_edit_only_runs_its_own_consumers_in_development() {
        let test = "scripts/tests/test_kagiroi_kernel_ledger.py";
        let source = "scripts/kagiroi_kernel_ledger.py";
        let harness = typed_host_gate_command("build-source-regular-development", &input());
        let suite = typed_host_gate_command(orchestration_suites::id(test).unwrap(), &input());
        let gates = [routed(&harness, test), routed(&suite, test)];
        let modified = BTreeSet::from([test]);
        let sample = super::development(&gates, &input(), &modified);
        assert_eq!(sample.len(), 1);
        assert!(has(&sample, &suite));
        assert!(has(&development(&gates, &input()), &harness));
        assert!(has(&merge(gates.to_vec(), &input()), &harness));
        assert!(has(
            &super::development(&gates[..1], &input(), &modified),
            &harness
        ));
        let mut mixed = gates;
        let edits = BTreeSet::from([test, source]);
        mixed[0].changed_paths.push(source.into());
        assert!(has(&super::development(&mixed, &input(), &edits), &harness));
        mixed[1].changed_paths.push(source.into());
        let both = super::development(&mixed, &input(), &edits);
        assert_eq!(both.len(), 1);
        assert!(has(&both, &suite));
        assert!(has(&merge(mixed.to_vec(), &input()), &harness));

        let policy = "xtask/support/broker-policy.v1.json";
        let mut with_policy = mixed.to_vec();
        with_policy.push(routed(FULL_XTASK_TEST_COMMAND, policy));
        let plan = super::development(
            &with_policy,
            &input(),
            &BTreeSet::from([test, source, policy]),
        );
        assert!(has(&plan, &harness) && has(&plan, &suite));
    }

    #[test]
    fn a_shared_script_needs_both_selected_suites_before_deferring_the_harness() {
        let source = "scripts/kagiroi_update.py";
        let edits = BTreeSet::from([source]);
        let harness = typed_host_gate_command("build-source-regular-development", &input());
        let update = typed_host_gate_command("test_kagiroi_update", &input());
        let dev = typed_host_gate_command("kagiroi_development_commands_test", &input());
        let gates = [&harness, &update, &dev].map(|command| routed(command, source));
        let plan = super::development(&gates, &input(), &edits);
        assert_eq!(plan.len(), 2);
        assert!(has(&plan, &update) && has(&plan, &dev));
        for index in [1, 2] {
            let mut incomplete = gates.clone();
            incomplete[index].invalidated = false;
            assert!(has(
                &super::development(&incomplete, &input(), &edits),
                &harness
            ));
            incomplete[index].invalidated = true;
            incomplete[index].command.push_str(" --other");
            assert!(has(
                &super::development(&incomplete, &input(), &edits),
                &harness
            ));
        }
        assert!(has(
            &super::development(&gates[..2], &input(), &edits),
            &harness
        ));
        assert!(has(&merge(gates.to_vec(), &input()), &harness));
    }

    #[test]
    fn shared_codec_needs_every_consumer_before_deferring_the_harness() {
        let source = "tools/kagiroi_resident_client/lab_codec.py";
        let edits = BTreeSet::from([source]);
        let args = input();
        let harness = typed_host_gate_command("build-source-regular-development", &args);
        let mut all = vec![routed(&harness, source)];
        for id in [
            "lab_codec_test",
            "lab_pack_test",
            "lab_session_test",
            "guest_lab_test",
        ] {
            all.push(routed(&typed_host_gate_command(id, &args), source));
        }
        let plan = super::development(&all, &args, &edits);
        assert_eq!(plan.len(), all.len() - 1);
        assert!(!has(&plan, &harness));
        for i in 1..all.len() {
            let mut partial = all.clone();
            partial.remove(i);
            assert!(has(&super::development(&partial, &args, &edits), &harness));
        }
        assert!(has(&merge(all, &args), &harness));
    }

    #[test]
    fn scoped_test_edits_keep_their_owners_and_fall_back_for_shared_inputs() {
        let paths = [
            "libraryOS/displayos/tests/support/terminal_ansi_tests.rs",
            "libraryOS/displayos/tests/support/terminal_vt_parser_tests.rs",
            "libraryOS/displayos/tests/terminal_damage_regression_tests.rs",
        ];
        let mut display = routed(DISPLAY, paths[0]);
        display.changed_paths = paths.map(String::from).to_vec();
        assert_eq!(
            integration_targets(&display, &BTreeSet::from(paths)).as_deref(),
            Some("cargo test --package displayos --test terminal_damage_regression_tests")
        );
        let city = "libraryOS/displayos/src/ui/shell/spatial/city.rs";
        let sample_for = |paths: &[&str]| {
            let mut gate = routed(DISPLAY, paths[0]);
            gate.changed_paths = paths.iter().map(|p| p.to_string()).collect();
            let edits = paths.iter().copied().collect();
            let sample = super::development(&[gate], &input(), &edits);
            assert_eq!(sample.len(), 1);
            sample[0].command.clone()
        };
        let dawn = "cargo test --package displayos --test dawn_zero_contract_tests";
        let camera = "libraryOS/displayos/src/ui/shell/spatial/camera.rs";
        let shelf = "libraryOS/displayos/src/ui/shell/update_shelf.rs";
        let button = "libraryOS/displayos/src/ui/shell/parts/base/button.rs";
        let base = "libraryOS/displayos/tests/support/parts/base_tests.rs";
        let package = "libraryOS/displayos/src/shell/pkg_shelf.rs";
        let package_test = "libraryOS/displayos/tests/pkg_command_tests.rs";
        let gfx = "libraryOS/displayos/src/ui/gpu/scene3d.rs";
        for ime in [
            "scripts/kagiroi_ime_dictionary.py",
            "scripts/kagiroi_ime_mozc.py",
            "scripts/kagiroi_ime_quality.py",
            "scripts/tests/kagiroi_ime_mozc_test.py",
        ] {
            let suite = typed_host_gate_command("kagiroi_ime_mozc_test", &input());
            let gates = [routed(DISPLAY, ime), routed(&suite, ime)];
            let modified = BTreeSet::from([ime]);
            let plan = super::development(&gates, &input(), &modified);
            assert!(has(&plan, &suite));
            assert!(has(
                &plan,
                "cargo test --package displayos --test ime_mozc_contract_tests"
            ));
            assert!(!has(&plan, DISPLAY));
            assert!(has(
                &super::development(&gates[..1], &input(), &modified),
                DISPLAY
            ));
            assert!(has(&development(&gates, &input()), DISPLAY));
            assert!(has(&merge(gates.to_vec(), &input()), DISPLAY));
        }
        assert_eq!(
            sample_for(&[
                package,
                "libraryOS/displayos/src/shell/pkg.rs",
                package_test
            ]),
            "cargo test --package displayos --test pkg_command_tests"
        );
        assert_eq!(
            sample_for(&[gfx, city, package]),
            format!("{dawn} --test pkg_command_tests")
        );
        assert_eq!(
            sample_for(&[package, "libraryOS/displayos/src/main.rs"]),
            DISPLAY
        );
        for (src, target) in [
            ("ui/terminal/raster.rs", "terminal_raster_tests"),
            (
                "runtime/tasks/wayland_runtime/seat_input.rs",
                "wayland_seat_input_contract",
            ),
            ("runtime/replay/automatic.py", "replay_contract"),
            ("storage/live_frontier.rs", "registered_wait_driver_tests"),
            (
                "ui/renderer_engine/native_vulkan.rs",
                "dawn_zero_contract_tests",
            ),
        ] {
            let path = format!("libraryOS/displayos/src/{src}");
            assert_eq!(
                sample_for(&[&path]),
                format!("cargo test --package displayos --test {target}")
            );
        }
        assert_eq!(sample_for(&[city, camera]), format!("{dawn} spatial"));
        assert_eq!(
            sample_for(&[shelf]),
            format!("{dawn} shell_updates_tests::")
        );
        assert_eq!(
            sample_for(&[button, base]),
            format!("{dawn} shell_parts_tests::base_tests::")
        );
        assert_eq!(sample_for(&[city, shelf]), dawn);
        for shared in ["shell_system", "document_memo"] {
            let path = format!("libraryOS/displayos/tests/support/{shared}_tests.rs");
            assert_eq!(sample_for(&[&path]), dawn);
        }
        let workbench = [
            city,
            shelf,
            button,
            "libraryOS/displayos/tests/dawn_zero_contract_tests.rs",
            "libraryOS/displayos/tests/support/shell_workbench_tests.rs",
            "libraryOS/displayos/tests/support/shell_spatial_tests.rs",
        ];
        display.changed_paths = workbench.map(String::from).to_vec();
        let edits = BTreeSet::from(workbench);
        let gates = std::slice::from_ref(&display);
        let sample = super::development(gates, &input(), &edits);
        assert_eq!(sample.len(), 1);
        assert_eq!(
            sample[0].command,
            "cargo test --package displayos --test dawn_zero_contract_tests"
        );
        assert_eq!(sample[0].changed_paths.len(), workbench.len());
        assert!(has(&merge(gates.to_vec(), &input()), DISPLAY));
        assert!(has(&development(gates, &input()), DISPLAY));
        let mut incomplete = edits;
        incomplete.remove(city);
        assert!(has(
            &super::development(gates, &input(), &incomplete),
            DISPLAY
        ));
        for other in [
            "src/ui/shell/reader_model.rs",
            "src/ui/shell/reader_view.rs",
            "src/ui/shell/update_board.rs",
            "src/ui/shell/spatial/turns.rs",
            "src/ui/shell/spatial/unknown.rs",
            "src/ui/shell/parts/base/unknown.rs",
            "tests/support/shell_unknown_tests.rs",
        ] {
            let other = format!("libraryOS/displayos/{other}");
            let mut mixed = routed(DISPLAY, city);
            mixed.changed_paths.push(other.clone());
            let observed = BTreeSet::from([city, other.as_str()]);
            assert!(has(
                &super::development(&[mixed], &input(), &observed),
                DISPLAY
            ));
        }
        let property = "tests/property/tests/basic.rs";
        let sample = super::development(
            &[routed("cargo test --package property-tests", property)],
            &input(),
            &BTreeSet::from([property]),
        );
        assert!(has(
            &sample,
            "cargo test --package property-tests --test basic"
        ));

        let cli = "tools/kagiroi_broker/tests/cli.rs";
        let shared = "tools/kagiroi_broker/tests/support/fixture_processes.rs";
        let select = |changed: &[&str], modified: &[&str]| {
            use autogenesis_core::impact_manifest::TRACKED_DIFF_SOURCE;
            let impact = serde_json::json!({
                "changed_paths": changed,
                "diff_source": {
                    "stable_source_generation": "g", "generation_before":"g", "generation_after":"g",
                    "source_generation_stable":true, "acceptance_eligible":true,
                    "tracked_diff":{"source":TRACKED_DIFF_SOURCE, "acceptance_eligible":true,
                        "path_count":changed.len(), "modified_regular_paths":modified}
                }
            });
            let mut gate = routed(FULL_BROKER_TEST_COMMAND, cli);
            gate.changed_paths = changed.iter().map(|p| p.to_string()).collect();
            focus_broker_tests(std::slice::from_mut(&mut gate), &input(), &impact);
            gate.command
        };
        assert_eq!(
            select(&[cli], &[cli]),
            "cargo test --package kagiroi_broker --lib --bins --test cli -- --test-threads=4"
        );
        assert_eq!(select(&[cli], &[]), FULL_BROKER_TEST_COMMAND);
        let unit = "tools/kagiroi_broker/src/compiler_wrapper/tests.rs";
        assert_eq!(
            select(&[unit], &[unit]),
            "cargo test --package kagiroi_broker --lib --bins -- --test-threads=4"
        );
        let private = [unit, cli];
        assert_eq!(
            select(&private, &private),
            "cargo test --package kagiroi_broker --lib --bins --test cli -- --test-threads=4"
        );
        for other in [
            "tools/kagiroi_broker/src/compiler_wrapper/mod.rs",
            "tools/kagiroi_broker/src/unknown/tests.rs",
        ] {
            assert_eq!(
                select(&[unit, other], &[unit, other]),
                FULL_BROKER_TEST_COMMAND
            );
        }
        let broker = [
            routed(FULL_BROKER_TEST_COMMAND, unit),
            routed(
                "cargo test --package kagiroi_contract_checks --test broker_policy_v1",
                unit,
            ),
        ];
        let sample =
            "cargo test --package kagiroi_broker --lib compiler_wrapper:: -- --test-threads=4";
        let plan = super::development(&broker, &input(), &BTreeSet::from([unit]));
        assert_eq!(plan.len(), 1);
        assert!(has(&plan, sample));
        for (path, expected) in [
            (
                cli,
                "cargo test --package kagiroi_broker --test cli -- --test-threads=4",
            ),
            (
                "tools/kagiroi_broker/src/docgen_tests.rs",
                "cargo test --package kagiroi_broker --lib docgen:: -- --test-threads=4",
            ),
        ] {
            let gates = [routed(FULL_BROKER_TEST_COMMAND, path)];
            let plan = super::development(&gates, &input(), &BTreeSet::from([path]));
            assert!(has(&plan, expected));
        }
        assert!(!has(&development(&broker, &input()), sample));
        assert_eq!(
            select(&[cli, shared], &[cli, shared]),
            FULL_BROKER_TEST_COMMAND
        );
    }

    fn input() -> GatePlanInput {
        GatePlanInput {
            artifact_dir: "out/test".into(),
            full: false,
        }
    }

    fn routed(command: &str, path: &str) -> GateSpec {
        gate_spec_for_command(command, "workspace-crate", "changed", path, &input())
    }

    fn has(plan: &[GateSpec], command: &str) -> bool {
        plan.iter().any(|g| g.command == command)
    }

    #[test]
    fn current_manifest_routes_host_and_live_work_to_their_consumers() {
        use autogenesis_core::impact_manifest::{
            expanded_impact_rules, impact_manifest_from_value, manifest_classification_for_path,
        };
        use std::path::Path;

        // Read at test time so editing a rule never relinks the controller.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let path = Path::new(IMPACT_MANIFEST_PATH);
        let doc = serde_json::from_slice(&std::fs::read(root.join(path)).unwrap()).unwrap();
        let mut checked = BTreeSet::new();
        for rule in expanded_impact_rules(&doc).unwrap() {
            for raw in rule["verification"].as_str().unwrap().split(';') {
                let cmd = autogenesis_core::gate_plan::normalize_gate_command(raw, &input());
                if !cmd.is_empty() && checked.insert(cmd.clone()) {
                    autogenesis_core::gate_executor::contract(&routed(&cmd, "manifest"))
                        .unwrap_or_else(|reason| panic!("{raw}: {reason}"));
                }
            }
        }
        let manifest = impact_manifest_from_value(path, doc, &|p| root.join(p).exists());
        assert!(manifest.acceptance_eligible, "invalid impact manifest");
        for (path, live) in [
            ("libraryOS/displayos/src/session/mod.rs", true),
            (
                "libraryOS/displayos/tests/display_session_readiness_tests.rs",
                false,
            ),
        ] {
            let row = manifest_classification_for_path(path, &manifest);
            assert_eq!(row["requires_live"], live);
            let checks = row["verification"].as_str().unwrap();
            let gates = checks
                .split("; ")
                .map(|cmd| routed(cmd, path))
                .collect::<Vec<_>>();
            assert!(has(
                &development(&gates, &input()),
                "cargo test --package displayos --test display_session_readiness_tests"
            ));
            if live {
                assert_eq!(row["manifest_rule_id"], "displayos");
                assert_eq!(row["scenario"], "hotload-displayos-dawn");
                assert!(has(&merge(gates, &input()), DISPLAY));
                assert_eq!(
                    row["live_evidence_contract"],
                    "kagiroi.autogenesis.dev_loop_closeout.v1"
                );
                assert!(checks.contains("cargo test --package xtask displayos"));
                assert!(checks.contains("cargo test --package kagiroi_contract_checks displayos"));
            }
        }
        let row = manifest_classification_for_path(
            "xtask/src/cmd/autogenesis/impact_inputs.rs",
            &manifest,
        );
        let checks = row["verification"].as_str().unwrap();
        for target in [
            "dev_loop_support::tests",
            "impact_manifest",
            "cmd::autogenesis::gate_plan::tests",
        ] {
            assert!(checks.contains(target));
        }
        assert!(!checks.contains("cargo test --package xtask autogenesis"));
    }

    #[test]
    fn no_package_limit_drops_an_unrelated_change_or_an_explicit_test() {
        let a = "crates/kagiroi_gate_plan_report/src/verification_stage.rs";
        let b = "libraryOS/linux_compat/src/lib.rs";
        let linux = "cargo test --package linux_compat";
        let report = vec![
            routed(
                "cargo test --package xtask impact_manifest",
                IMPACT_MANIFEST_PATH,
            ),
            routed(REPORT, a),
            routed(CROSS, a),
            routed(linux, b),
            routed(CROSS, b),
        ];
        let sample = development(&report, &input());
        assert_eq!(sample.len(), 2);
        assert!(has(&sample, STAGE) && has(&sample, linux));
        assert_eq!(
            sample
                .iter()
                .find(|g| g.command == STAGE)
                .unwrap()
                .changed_paths
                .len(),
            2
        );
        assert!(has(
            &merge(report, &input()),
            "cargo test --package xtask impact_manifest"
        ));
        assert!(has(&development(&[routed(CROSS, a)], &input()), CROSS));
        assert!(development(&[], &input()).is_empty());
        let mut report = routed(REPORT, a);
        report
            .changed_paths
            .push("crates/kagiroi_gate_plan_report/src/lib.rs".into());
        let sample = development(&[report], &input());
        assert_eq!(sample.len(), 1);
        assert_eq!(sample[0].command, REPORT);
        assert_eq!(sample[0].changed_paths.len(), 2);
    }

    #[test]
    fn the_common_merge_checks_and_both_production_architectures_survive() {
        let args = input();
        let workspace = "cargo check --workspace";
        let baseline = merge_baseline_commands(&args);
        let bare = merge(vec![routed(workspace, "kernel/src/main.rs")], &args);
        assert_eq!(
            baseline,
            [
                "cargo fmt --check".to_string(),
                workspace.to_string(),
                typed_host_gate_command("doc-index", &args),
                typed_host_gate_command("doc-lint", &args),
                typed_host_gate_command("boundary-policy", &args),
            ]
        );
        assert_eq!(bare.len(), baseline.len());
        assert!(baseline.iter().all(|cmd| has(&bare, cmd)));
        let x86 = ARM_KERNEL.replace("aarch64", "x86_64");
        let inventory = typed_host_gate_command("kernel-source-inventory", &args);
        let gates: Vec<_> = [
            workspace,
            ARM_KERNEL,
            &x86,
            &inventory,
            CROSS,
            FULL_XTASK_TEST_COMMAND,
        ]
        .into_iter()
        .map(|cmd| routed(cmd, "kernel/src/main.rs"))
        .collect();
        let sample = development(&gates, &args);
        assert!(has(&sample, ARM_KERNEL) && has(&sample, &inventory));
        let plan = merge(gates.clone(), &args);
        assert!(gates.iter().all(|g| has(&plan, &g.command)));
    }

    #[test]
    fn a_retirement_change_and_the_explicit_audit_run_every_group_exactly_once() {
        let args = input();
        let group = routed(
            FAULT_MATRIX_GATES[0].command,
            "crates/kagiroi_task_runtime/src/lane_sweep.rs",
        );
        let quick = development(std::slice::from_ref(&group), &args);
        assert_eq!(quick.len(), 1);
        assert!(has(&quick, MATRIX));
        let path = "crates/autogenesis_core/src/gate_plan_tests.rs";
        let direct = "cargo test --package autogenesis_core gate_plan";
        let mixed = development(
            &[
                routed(FAULT_MATRIX_GATES[0].command, path),
                routed(direct, path),
            ],
            &args,
        );
        assert!(has(&mixed, direct) && has(&mixed, MATRIX));
        let ordinary = merge(vec![group, routed(CROSS, "planner.rs")], &args);
        let audit = exhaustive(vec![], &args);
        for command in [FULL_BROKER_TEST_COMMAND, DISPLAY, REPORT] {
            assert!(has(&audit, command));
            assert!(!has(&ordinary, command));
        }
        for plan in [&ordinary, &audit] {
            assert!(!has(plan, MATRIX));
            for group in FAULT_MATRIX_GATES {
                assert_eq!(
                    plan.iter().filter(|g| g.command == group.command).count(),
                    1
                );
            }
        }
        assert!(
            ordinary.iter().position(|g| g.command == CROSS).unwrap()
                < ordinary
                    .iter()
                    .position(|g| fault_matrix_gate(&g.command).is_some())
                    .unwrap()
        );
    }
}
