//! Read-only forecast for a resident request. The unit is one tracked file
//! changed on its own. No diff exists yet: never fabricate an observation to
//! obtain a smaller plan, or carry any decision over to a verification run.
use super::{Git, IntegrationViews, is_oid};
use crate::{canonical, model, runner};
use autogenesis_core::gate_plan::{ForecastGate, forecast_tracked_edit, forecast_tracked_edits};
use autogenesis_core::impact_manifest::{
    impact_manifest_from_value, manifest_classification_for_path,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const LIMIT: usize = 512;

impl IntegrationViews {
    /// Use the same bounded, offline git reader as the branch view. A scope
    /// never becomes a Git argument, command or path in the working tree.
    pub fn verification_preview(
        &self,
        repo: &Path,
        paths: &[String],
    ) -> Result<Value, &'static str> {
        model::validate_paths(paths, 32).map_err(|_| "invalid_scope")?;
        let _guard = self.previewing.try_lock().map_err(|_| "preview_busy")?;
        let git = Git {
            stop: &self.stop,
            deadline: Instant::now() + Duration::from_secs(5),
        };
        let read = |args: &[&str]| git.text(repo, None, args, &[]);
        let commit =
            || read(&["rev-parse", "--verify", "HEAD^{commit}"]).map(|id| id.trim().to_owned());
        let head = commit()?;
        if !is_oid(&head) {
            return Err("unknown_base");
        }
        let tree = read(&[
            "ls-tree",
            "-r",
            "-z",
            "--format=%(objectmode) %(objectsize) %(path)",
            "--full-tree",
            &head,
        ])?;
        let names = runner::admit_source_listing(tree.as_bytes())
            .map_err(|_| "source_not_admitted")?
            .names;
        if !canonical::planner_available(&names) {
            return Err("planner_unavailable");
        }
        let mut selected = BTreeSet::new();
        for root in paths {
            let prefix = format!("{root}/");
            let mut matched = false;
            for name in &names {
                if name == root || name.starts_with(&prefix) {
                    matched = true;
                    selected.insert(name.as_str());
                    if selected.len() > LIMIT {
                        return Err("narrow_scope");
                    }
                }
            }
            if !matched {
                return Err("no_tracked_match");
            }
        }
        let roots: BTreeSet<_> = names
            .iter()
            .flat_map(|name| Path::new(name).ancestors())
            .collect();
        let raw = read(&[
            "cat-file",
            "blob",
            &format!("{head}:{}", canonical::IMPACT_MANIFEST),
        ])?;
        let rules = impact_manifest_from_value(
            Path::new(canonical::IMPACT_MANIFEST),
            serde_json::from_str(&raw).map_err(|_| "invalid_manifest")?,
            &|path| roots.contains(path),
        );
        if !rules.acceptance_eligible {
            return Err("invalid_manifest");
        }
        let (mut local, mut outside, mut manual, mut live, mut unknown) = (0, 0, 0, 0, 0);
        let mut items = Vec::with_capacity(selected.len());
        let mut group = Vec::new();
        let mut remaining = 8192usize;
        for &path in &selected {
            if self.stop.load(Ordering::SeqCst) || Instant::now() >= git.deadline {
                return Err("preview_interrupted");
            }
            let row = manifest_classification_for_path(path, &rules);
            let gates = if row["acceptance_eligible"] == true
                && row["manifest_match"] != "fallback"
                && row["baseline_effect"] != "impact-review-required"
            {
                forecast_tracked_edit(&row)
            } else {
                None
            };
            let Some(gates) = gates else {
                unknown += 1;
                items.push(json!({
                    "path": path, "route": "unknown", "reason": "unplanned",
                    "live": false, "gates": [],
                }));
                continue;
            };
            // Bound repeated plans for large directories. Never return only a prefix.
            remaining = remaining.checked_sub(gates.len()).ok_or("narrow_scope")?;
            let needs_live = row["requires_live"] == true;
            live += usize::from(needs_live);
            let (route, reason) = classify(&[path.to_owned()], &gates, needs_live);
            if selected.len() <= 32 {
                group.push(row);
            }
            match route {
                "manual" => manual += 1,
                "outside" => outside += 1,
                _ => local += 1,
            }
            let checks = describe(gates);
            items.push(json!({
                "path": path, "route": route, "reason": reason,
                "live": needs_live, "gates": checks,
            }));
        }
        // Only evaluate complete, bounded selections. The UI submits the
        // exact selected file set again before changing its draft.
        let combined =
            if selected.len() > 1 && group.len() == selected.len() {
                let paths = selected.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
                forecast_tracked_edits(&group).filter(|g|g.len()<=8192).map(|gates| {
                let (route, reason) = classify(&paths, &gates, live > 0);
                json!({"route":route, "reason":reason, "live":live>0, "gates":describe(gates)})
            })
            } else {
                None
            };
        if self.stop.load(Ordering::SeqCst) || Instant::now() >= git.deadline {
            return Err("preview_interrupted");
        }
        if commit()? != head {
            return Err("base_changed");
        }
        Ok(json!({
            "schema": "kagiroi.task.verification_preview.v1", "role": "diagnostic_candidate",
            "acceptance_eligible": false, "release_proof": false,
            "base": head, "files": selected.len(), "isolated_only": local,
            "outside": outside, "manual": manual, "unknown": unknown, "live": live, "items": items, "combined":combined,
        }))
    }
}

fn classify(
    paths: &[String],
    gates: &[ForecastGate],
    needs_live: bool,
) -> (&'static str, &'static str) {
    let needs_host = gates.iter().any(|g| !g.isolated);
    if !runner::evaluator_inputs(paths, true).is_empty() {
        ("manual", "evaluator")
    } else if (needs_live || needs_host)
        && paths
            .iter()
            .any(|path| path.starts_with(canonical::SCRIPT_PREFIX))
    {
        ("manual", "scripts")
    } else if !gates.iter().any(|g| g.isolated) {
        ("manual", "no_isolated_gate")
    } else if needs_live {
        ("outside", "os")
    } else if needs_host {
        ("outside", "host")
    } else {
        ("isolated_only", "isolated")
    }
}

fn describe(gates: Vec<ForecastGate>) -> Vec<Value> {
    gates
        .into_iter()
        .map(|g| {
            json!({
                "id": g.id, "isolated": g.isolated, "package": g.package,
            })
        })
        .collect()
}
