//! Autogenesis impact manifest parsing and path classification (Issue #195 D1).
//!
//! Moved without behaviour change from `xtask/src/cmd/autogenesis/impact.rs`.
//! The manifest document is parsed from a value; the one filesystem question it
//! asks (does a rule's path root exist in the repository) is answered by the
//! caller's `root_exists` predicate for a repository-relative path. Reading the
//! manifest file, the changed-path inventory and the source fence stay in the
//! xtask controller.

use crate::constants::DIAGNOSTIC_ROLE;
use crate::gate_plan::sha256_json;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;

/// One tracked inventory preserves both ends of a move as a deletion and an
/// addition. Full object names make the Git SHA-1 and SHA-256 formats explicit.
pub const TRACKED_DIFF_SOURCE: &str =
    "git diff --raw --no-abbrev -z --no-renames --end-of-options <base> --";
pub const LEGACY_TRACKED_DIFF_SOURCE: &str =
    "git diff --name-only -z --no-renames --end-of-options <base> --";

#[derive(Debug, Default, PartialEq)]
pub struct TrackedDiff {
    pub paths: Vec<String>,
    pub modified_regular: BTreeSet<String>,
    pub added_regular: BTreeSet<String>,
    pub deleted_regular: BTreeSet<String>,
    pub previous_impact_manifest_blob: Option<String>,
}

pub fn parse_tracked_diff(bytes: &[u8]) -> Result<TrackedDiff, (&'static str, bool, bool)> {
    let framing = ("IMPACT_CHANGED_PATH_SOURCE_INVALID_NUL_FRAME", true, false);
    let format = ("IMPACT_CHANGED_PATH_SOURCE_INVALID_GIT_RECORD", true, true);
    let text = std::str::from_utf8(bytes)
        .map_err(|_| ("IMPACT_CHANGED_PATH_SOURCE_INVALID_UTF8", false, false))?;
    let mut parsed = TrackedDiff::default();
    if text.is_empty() {
        return Ok(parsed);
    }
    let mut fields = text.strip_suffix('\0').ok_or(framing)?.split('\0');
    let mut seen = BTreeSet::new();
    while let Some(header) = fields.next() {
        let path = fields.next().filter(|p| !p.is_empty()).ok_or(framing)?;
        let words: Vec<_> = header.strip_prefix(':').ok_or(format)?.split(' ').collect();
        let [old, new, from, to, status] = words.as_slice() else {
            return Err(format);
        };
        let mode = |v: &str| v.len() == 6 && v.bytes().all(|c| matches!(c, b'0'..=b'7'));
        let oid = |v: &str| {
            matches!(v.len(), 40 | 64)
                && v.bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
        };
        if !mode(old)
            || !mode(new)
            || !oid(from)
            || !oid(to)
            || from.len() != to.len()
            || !matches!(*status, "A" | "D" | "M" | "T" | "U" | "X" | "B")
            || !seen.insert(path)
        {
            return Err(format);
        }
        if *status == "M"
            && [*old, *new]
                .iter()
                .all(|m| matches!(*m, "100644" | "100755"))
        {
            parsed.modified_regular.insert(path.to_owned());
            if path == crate::gate_plan::IMPACT_MANIFEST_PATH && from.bytes().any(|b| b != b'0') {
                parsed.previous_impact_manifest_blob = Some((*from).to_string());
            }
        }
        if *status == "A"
            && *old == "000000"
            && matches!(*new, "100644" | "100755")
            && from.bytes().all(|b| b == b'0')
        {
            parsed.added_regular.insert(path.to_owned());
        }
        if *status == "D"
            && matches!(*old, "100644" | "100755")
            && *new == "000000"
            && from.bytes().any(|b| b != b'0')
            && to.bytes().all(|b| b == b'0')
        {
            parsed.deleted_regular.insert(path.to_owned());
        }
        parsed.paths.push(path.to_owned());
    }
    Ok(parsed)
}

/// Older, absent or malformed inventory carries no permission to omit a
/// supplemental check. A currently accepted inventory is made by the same
/// generation-fenced Git scan that supplied the complete changed path set.
pub fn observed_modified_regular(impact: &Value) -> Option<BTreeSet<&str>> {
    observed_regular_paths(impact, "modified_regular_paths")
}

pub fn observed_added_regular(impact: &Value) -> Option<BTreeSet<&str>> {
    let modified = observed_modified_regular(impact)?;
    let added = observed_regular_paths(impact, "added_regular_paths")?;
    (added.is_disjoint(&modified)
        && added.len() + modified.len()
            <= impact["diff_source"]["tracked_diff"]["path_count"].as_u64()? as usize)
        .then_some(added)
}

pub(crate) fn document_path(path: &str) -> bool {
    path.starts_with("docs/") && path.ends_with(".md")
}

/// Require one consistent regular-file observation for every path of a document
/// candidate. Older records omit empty additions and deletions.
pub fn observed_document_paths(impact: &Value) -> Option<BTreeSet<&str>> {
    let mut paths = observed_modified_regular(impact)?;
    let tracked = &impact["diff_source"]["tracked_diff"];
    for key in ["added_regular_paths", "deleted_regular_paths"] {
        if tracked.get(key).is_some() {
            let more = observed_regular_paths(impact, key)?;
            if !paths.is_disjoint(&more) {
                return None;
            }
            paths.extend(more);
        }
    }
    (paths.len() as u64 == tracked["path_count"].as_u64()?
        && paths.iter().all(|p| document_path(p)))
    .then_some(paths)
}

fn observed_regular_paths<'a>(impact: &'a Value, key: &str) -> Option<BTreeSet<&'a str>> {
    let source = &impact["diff_source"];
    let tracked = &source["tracked_diff"];
    let generation = source["stable_source_generation"].as_str()?;
    if generation.is_empty()
        || source["generation_before"] != generation
        || source["generation_after"] != generation
        || source["source_generation_stable"] != true
        || source["acceptance_eligible"] != true
        || tracked["acceptance_eligible"] != true
        || tracked["source"] != TRACKED_DIFF_SOURCE
    {
        return None;
    }
    let changed: BTreeSet<_> = impact["changed_paths"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<_>>()?;
    let rows = tracked[key].as_array()?;
    let modified: BTreeSet<_> = rows.iter().map(Value::as_str).collect::<Option<_>>()?;
    if modified.len() != rows.len()
        || rows.len() as u64 > tracked["path_count"].as_u64()?
        || !modified.is_subset(&changed)
    {
        return None;
    }
    Some(modified)
}

pub const AUTOGENESIS_IMPACT_MANIFEST_SCHEMA: &str = "kagiroi.autogenesis.impact_manifest.v1";
pub const IMPACT_MANIFEST_ROOT_MISSING: &str = "IMPACT_MANIFEST_ROOT_MISSING";
pub const IMPACT_MANIFEST_STALE_PATH_ROOT: &str = "IMPACT_MANIFEST_STALE_PATH_ROOT";
pub const IMPACT_MANIFEST_INVALID: &str = "IMPACT_MANIFEST_INVALID";

#[derive(Clone, Debug, PartialEq, Eq)]
struct ImpactManifestRule {
    rule_id: String,
    path_root: String,
    match_kind: String,
    class: String,
    baseline_effect: String,
    scenario: String,
    verification: String,
    requires_live: bool,
    live_evidence_contract: Option<String>,
    root_must_exist: bool,
    stale_path_root: bool,
}

/// A parsed impact manifest: its rules (only readable through the classifier)
/// and the typed manifest report.
#[derive(Clone, Debug)]
pub struct ImpactManifestLoad {
    rules: Vec<ImpactManifestRule>,
    pub report: Value,
    pub acceptance_eligible: bool,
    pub blocking_reason: String,
}

pub fn manifest_driven_autogenesis_impact_report_from_paths(
    git: &Value,
    base: &str,
    changed: Vec<String>,
    diff_source: Value,
    manifest: ImpactManifestLoad,
) -> Value {
    let classifications = changed
        .iter()
        .map(|path| manifest_classification_for_path(path, &manifest))
        .collect::<Vec<_>>();
    let paths_manifest_matched = classifications.iter().all(|item| {
        item.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
            || item.get("blocking_reason").and_then(Value::as_str)
                != Some(IMPACT_MANIFEST_STALE_PATH_ROOT)
    });
    let categorized = manifest.acceptance_eligible && paths_manifest_matched;
    let changed_path_count = changed.len();
    let delta_present = changed_path_count != 0;
    let docs_only = delta_present
        && classifications
            .iter()
            .all(|item| item.get("class").and_then(Value::as_str) == Some("docs"));
    let critical_path_missing = classifications.iter().any(|item| {
        item.get("class").and_then(Value::as_str) == Some("source")
            && item.get("baseline_effect").and_then(Value::as_str) == Some("impact-review-required")
    });
    let diff_accepted = diff_source
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let accepted = categorized && diff_accepted;
    let no_delta_observed = diff_accepted && !delta_present;
    let blocking_reason = if !diff_accepted {
        diff_source
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("IMPACT_BASE_DIFF_FAILED")
            .to_string()
    } else if !manifest.acceptance_eligible {
        manifest.blocking_reason.clone()
    } else if !paths_manifest_matched {
        IMPACT_MANIFEST_STALE_PATH_ROOT.to_string()
    } else {
        "not_applicable".to_string()
    };
    json!({
        "schema": "kagiroi.autogenesis.impact_engine.v1",
        "git": git,
        "base": base,
        "diff_source": diff_source,
        "manifest": manifest.report,
        "changed_paths": changed,
        "classifications": classifications,
        "changed_path_count": changed_path_count,
        "delta_present": delta_present,
        "no_delta_observed": no_delta_observed,
        "changed_paths_categorized": categorized,
        "docs_only_change_set": docs_only,
        "critical_path_review_required": critical_path_missing,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": blocking_reason,
    })
}

pub fn manifest_classification_for_path(path: &str, manifest: &ImpactManifestLoad) -> Value {
    let explicit = manifest
        .rules
        .iter()
        .find(|rule| rule.match_kind != "fallback" && impact_manifest_rule_matches(rule, path));
    // A Python helper package split out of a registered script inherits that
    // script's complete obligations. Explicit directory/file rules keep precedence.
    let module = if explicit.is_none() && path.starts_with("scripts/") && path.ends_with(".py") {
        path.strip_prefix("scripts/").and_then(|relative| {
            let (package, file) = relative.split_once('/')?;
            if !package.starts_with("kagiroi_")
                || !file
                    .split('/')
                    .all(|part| !part.is_empty() && !part.starts_with('.') && part != "..")
            {
                return None;
            }
            let owner = format!("scripts/{package}.py");
            manifest.rules.iter().find(|rule| {
                rule.match_kind == "exact" && rule.path_root == owner && !rule.stale_path_root
            })
        })
    } else {
        None
    };
    let suite = if explicit.is_none() && crate::orchestration_suites::id(path).is_some() {
        manifest
            .rules
            .iter()
            .find(|rule| rule.rule_id == "build-orchestration-tests" && !rule.stale_path_root)
    } else {
        None
    };
    let matched = explicit.or(module).or(suite).or_else(|| {
        manifest
            .rules
            .iter()
            .find(|rule| rule.match_kind == "fallback")
    });
    match matched {
        Some(rule) => {
            let accepted = !rule.stale_path_root;
            json!({
                "path": path,
                "class": rule.class,
                "baseline_effect": rule.baseline_effect,
                "scenario": rule.scenario,
                "verification": rule.verification,
                "requires_live": rule.requires_live,
                "live_evidence_contract": rule.live_evidence_contract,
                "manifest_rule_id": rule.rule_id,
                "manifest_path_root": rule.path_root,
                "manifest_match": if module.is_some() { "script_module" } else if suite.is_some() { "registered_suite" } else { &rule.match_kind },
                "acceptance_eligible": accepted,
                "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
                "blocking_reason": if accepted { "not_applicable" } else { IMPACT_MANIFEST_STALE_PATH_ROOT },
            })
        }
        None => json!({
            "path": path,
            "class": "source",
            "baseline_effect": "impact-review-required",
            "scenario": "frontier-plus-domain-check",
            "verification": "cargo check --package xtask --all-targets",
            "requires_live": false,
            "live_evidence_contract": Value::Null,
            "manifest_rule_id": Value::Null,
            "manifest_path_root": Value::Null,
            "manifest_match": "none",
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": IMPACT_MANIFEST_STALE_PATH_ROOT,
        }),
    }
}

/// A non-exact rule can affect paths that do not exist yet. Require their
/// entire ordered sequence to match, then check the first effective rule at
/// every exact path in either document. This covers shadowing by an exact rule.
pub fn unchanged_fault_matrix_routing(old: &Value, new: &Value) -> bool {
    let roots = |_: &Path| true;
    let parse = |doc: &Value| {
        impact_manifest_from_value(
            Path::new(crate::gate_plan::IMPACT_MANIFEST_PATH),
            doc.clone(),
            &roots,
        )
    };
    let before = parse(old);
    let after = parse(new);
    if !before.acceptance_eligible
        || !after.acceptance_eligible
        || ["schema", "version", "owner"]
            .iter()
            .any(|key| old[key] != new[key])
    {
        return false;
    }
    let nonexact = |r: &&ImpactManifestRule| {
        r.match_kind != "exact"
            || (r.path_root.starts_with("scripts/kagiroi_") && r.path_root.ends_with(".py"))
    };
    if !before
        .rules
        .iter()
        .filter(nonexact)
        .eq(after.rules.iter().filter(nonexact))
    {
        return false;
    }
    let exact_paths: BTreeSet<_> = before
        .rules
        .iter()
        .chain(&after.rules)
        .filter(|r| r.match_kind == "exact")
        .map(|r| &r.path_root)
        .collect();
    fn effective<'a>(
        rules: &'a [ImpactManifestRule],
        path: &str,
    ) -> Option<&'a ImpactManifestRule> {
        rules
            .iter()
            .find(|r| r.match_kind != "fallback" && impact_manifest_rule_matches(r, path))
            .or_else(|| rules.iter().find(|r| r.match_kind == "fallback"))
            .filter(|r| r.verification.contains("fault-matrix"))
    }
    exact_paths
        .into_iter()
        .all(|p| effective(&before.rules, p) == effective(&after.rules, p))
}

pub const MANIFEST_COMPARISON_LIMIT: usize = 1024 * 1024;

pub fn matrix_comparison(blob: &str, old: &[u8], new: &Value) -> Option<Value> {
    if old.len() > MANIFEST_COMPARISON_LIMIT {
        return None;
    }
    let old = serde_json::from_slice(old).ok()?;
    unchanged_fault_matrix_routing(&old, new).then(|| {
        json!({
            "base_blob":blob, "manifest_digest":sha256_json(new)
        })
    })
}

/// Resolve shared verification settings without changing the order or identity of
/// rules. Membership is always explicit. No inheritance or per-rule overrides.
pub fn expanded_impact_rules(manifest: &Value) -> Result<Vec<Value>, &'static str> {
    let rules = manifest["rules"]
        .as_array()
        .ok_or("rules must be an array")?;
    let profiles = match manifest.get("profiles") {
        None => None,
        Some(value) => Some(value.as_object().ok_or("profiles must be an object")?),
    };
    if let Some(profiles) = profiles {
        for settings in profiles.values() {
            let fields = settings.as_object().ok_or("profile must be an object")?;
            if !fields.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "class"
                        | "baseline_effect"
                        | "scenario"
                        | "verification"
                        | "requires_live"
                        | "live_evidence_contract"
                )
            }) || !["class", "baseline_effect", "scenario", "verification"]
                .iter()
                .all(|k| fields.contains_key(*k))
            {
                return Err("invalid profile fields");
            }
        }
    }
    rules
        .iter()
        .map(|rule| {
            let Some(reference) = rule.get("profile") else {
                return Ok(rule.clone());
            };
            let mut fields = rule.as_object().ok_or("rule must be an object")?.clone();
            let name = reference.as_str().ok_or("profile name must be a string")?;
            let profile = profiles
                .and_then(|table| table.get(name))
                .and_then(Value::as_object)
                .ok_or("unknown profile")?;
            fields.remove("profile");
            for (key, value) in profile {
                if fields.insert(key.clone(), value.clone()).is_some() {
                    return Err("a rule cannot override its profile");
                }
            }
            Ok(Value::Object(fields))
        })
        .collect()
}

/// Parse a manifest document. `root_exists` answers whether a repository-relative
/// path exists; it is asked only for rules whose root must exist.
pub fn impact_manifest_from_value(
    path: &Path,
    value: Value,
    root_exists: &dyn Fn(&Path) -> bool,
) -> ImpactManifestLoad {
    let mut issues = Vec::new();
    if value.get("schema").and_then(Value::as_str) != Some(AUTOGENESIS_IMPACT_MANIFEST_SCHEMA) {
        issues.push(json!({
            "blocking_reason": IMPACT_MANIFEST_INVALID,
            "field": "schema",
            "expected": AUTOGENESIS_IMPACT_MANIFEST_SCHEMA,
            "actual": value.get("schema").cloned().unwrap_or(Value::Null),
            "acceptance_eligible": false,
        }));
    }
    let mut rules = Vec::new();
    let mut rule_ids = BTreeSet::new();
    let mut match_roots = BTreeSet::new();
    let expanded = match expanded_impact_rules(&value) {
        Ok(rules) => rules,
        Err(error) => {
            return invalid_impact_manifest_report(
                path,
                json!([{
                    "blocking_reason": IMPACT_MANIFEST_INVALID, "error": error, "acceptance_eligible": false
                }]),
            );
        }
    };
    match expanded.as_slice() {
        raw_rules if !raw_rules.is_empty() => {
            for (index, raw_rule) in raw_rules.iter().enumerate() {
                match impact_manifest_rule_from_value(index, raw_rule) {
                    Ok(rule) => {
                        let unique_rule_id = rule_ids.insert(rule.rule_id.clone());
                        let unique_match_root =
                            match_roots.insert((rule.match_kind.clone(), rule.path_root.clone()));
                        if !unique_rule_id {
                            issues.push(json!({
                                "blocking_reason": IMPACT_MANIFEST_INVALID,
                                "rule_id": rule.rule_id,
                                "error": "rule_id must be unique",
                                "acceptance_eligible": false,
                            }));
                        }
                        if !unique_match_root {
                            issues.push(json!({
                                "blocking_reason": IMPACT_MANIFEST_INVALID,
                                "rule_id": rule.rule_id,
                                "path_root": rule.path_root,
                                "match": rule.match_kind,
                                "error": "match and path_root pair must be unique",
                                "acceptance_eligible": false,
                            }));
                        }
                        if !impact_manifest_root_is_safe(&rule.path_root) {
                            issues.push(json!({
                                "blocking_reason": IMPACT_MANIFEST_INVALID,
                                "rule_id": rule.rule_id,
                                "path_root": rule.path_root,
                                "error": "path_root must be repository-relative and must not contain parent components",
                                "acceptance_eligible": false,
                            }));
                        } else if rule.root_must_exist
                            && !impact_manifest_root_exists(
                                &rule.path_root,
                                &rule.match_kind,
                                root_exists,
                            )
                        {
                            issues.push(json!({
                                "blocking_reason": IMPACT_MANIFEST_ROOT_MISSING,
                                "rule_id": rule.rule_id,
                                "path_root": rule.path_root,
                                "match": rule.match_kind,
                                "acceptance_eligible": false,
                            }));
                        }
                        rules.push(rule);
                    }
                    Err(issue) => issues.push(issue),
                }
            }
        }
        _ => issues.push(json!({
            "blocking_reason": IMPACT_MANIFEST_INVALID,
            "field": "rules",
            "error": "rules must be a non-empty array",
            "acceptance_eligible": false,
        })),
    }
    let accepted = issues.is_empty();
    let blocking_reason = issues
        .iter()
        .find_map(|issue| issue.get("blocking_reason").and_then(Value::as_str))
        .unwrap_or("not_applicable")
        .to_string();
    let report = json!({
        "schema": AUTOGENESIS_IMPACT_MANIFEST_SCHEMA,
        "path": path.display().to_string(),
        "manifest_digest": sha256_json(&value),
        "rule_count": rules.len(),
        "root_validation": {
            "checked": true,
            "issues": issues,
        },
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else { blocking_reason.as_str() },
    });
    ImpactManifestLoad {
        rules,
        report,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

pub fn invalid_impact_manifest_report(path: &Path, issues: Value) -> ImpactManifestLoad {
    let blocking_reason = issues
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find_map(|item| item.get("blocking_reason").and_then(Value::as_str))
        })
        .unwrap_or(IMPACT_MANIFEST_INVALID)
        .to_string();
    ImpactManifestLoad {
        rules: Vec::new(),
        report: json!({
            "schema": AUTOGENESIS_IMPACT_MANIFEST_SCHEMA,
            "path": path.display().to_string(),
            "manifest_digest": Value::Null,
            "rule_count": 0,
            "root_validation": {
                "checked": false,
                "issues": issues,
            },
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": blocking_reason,
        }),
        acceptance_eligible: false,
        blocking_reason,
    }
}

fn impact_manifest_rule_from_value(
    index: usize,
    value: &Value,
) -> std::result::Result<ImpactManifestRule, Value> {
    let rule_id = required_manifest_string(index, value, "rule_id")?;
    let path_root = required_manifest_string(index, value, "path_root")?;
    let match_kind = required_manifest_string(index, value, "match")?;
    if !matches!(
        match_kind.as_str(),
        "exact" | "prefix" | "suffix" | "contains" | "fallback"
    ) {
        return Err(json!({
            "blocking_reason": IMPACT_MANIFEST_INVALID,
            "rule_index": index,
            "rule_id": rule_id,
            "field": "match",
            "actual": match_kind,
            "acceptance_eligible": false,
        }));
    }
    let requires_live = value
        .get("requires_live")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let live_evidence_contract = value
        .get("live_evidence_contract")
        .and_then(Value::as_str)
        .filter(|contract| !contract.trim().is_empty())
        .map(str::to_string);
    if requires_live && live_evidence_contract.is_none() {
        return Err(json!({
            "blocking_reason": IMPACT_MANIFEST_INVALID,
            "rule_index": index,
            "rule_id": rule_id,
            "field": "live_evidence_contract",
            "error": "requires_live rules need a typed live evidence contract",
            "acceptance_eligible": false,
        }));
    }
    Ok(ImpactManifestRule {
        rule_id,
        path_root,
        match_kind,
        class: required_manifest_string(index, value, "class")?,
        baseline_effect: required_manifest_string(index, value, "baseline_effect")?,
        scenario: required_manifest_string(index, value, "scenario")?,
        verification: required_manifest_string(index, value, "verification")?,
        requires_live,
        live_evidence_contract,
        root_must_exist: value
            .get("root_must_exist")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        stale_path_root: value
            .get("stale_path_root")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn required_manifest_string(
    index: usize,
    value: &Value,
    field: &str,
) -> std::result::Result<String, Value> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|item| !item.trim().is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            json!({
                "blocking_reason": IMPACT_MANIFEST_INVALID,
                "rule_index": index,
                "field": field,
                "error": "required non-empty string",
                "acceptance_eligible": false,
            })
        })
}

fn impact_manifest_rule_matches(rule: &ImpactManifestRule, path: &str) -> bool {
    match rule.match_kind.as_str() {
        "exact" => path == rule.path_root,
        "prefix" => path.starts_with(&rule.path_root),
        "suffix" => path.ends_with(&rule.path_root),
        "contains" => path.contains(&rule.path_root),
        "fallback" => true,
        _ => false,
    }
}

fn impact_manifest_root_is_safe(root: &str) -> bool {
    root == "*"
        || (!Path::new(root).is_absolute()
            && !Path::new(root)
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir)))
}

fn impact_manifest_root_exists(
    root: &str,
    match_kind: &str,
    root_exists: &dyn Fn(&Path) -> bool,
) -> bool {
    if root == "*" || matches!(match_kind, "contains" | "fallback" | "suffix") {
        return true;
    }
    let normalized = if match_kind == "prefix" {
        root.trim_end_matches('/')
    } else {
        root
    };
    root_exists(Path::new(normalized))
}

#[cfg(test)]
mod matrix_comparison_tests {
    use super::*;

    #[test]
    fn compare_routing_including_shadows_and_the_exact_command() {
        let gate = crate::fault_matrix_gate::FAULT_MATRIX_GATES[0].command;
        let rule = |id, kind, path, command| {
            json!({"rule_id":id,"match":kind,"path_root":path,
            "class":"tests","baseline_effect":"none","scenario":"test","verification":command})
        };
        let doc = |rows| json!({"schema":AUTOGENESIS_IMPACT_MANIFEST_SCHEMA,"version":"v1","owner":"test","rules":rows});
        let prefix = rule("runtime", "prefix", "runtime/", gate);
        let exact = rule("ui", "exact", "ui/test", "cargo test --package xtask");
        let old = doc(vec![exact.clone(), prefix.clone()]);
        let mut changed = old.clone();
        changed["rules"][0]["verification"] = json!("host-gate doc-lint");
        assert!(unchanged_fault_matrix_routing(&old, &changed));
        let shadow = rule("shadow", "exact", "runtime/file", "host-gate doc-lint");
        assert!(unchanged_fault_matrix_routing(
            &old,
            &doc(vec![exact.clone(), prefix.clone(), shadow.clone()])
        ));
        assert!(!unchanged_fault_matrix_routing(
            &old,
            &doc(vec![exact.clone(), shadow, prefix.clone()])
        ));
        changed = old.clone();
        changed["rules"][1]["verification"] =
            json!(crate::fault_matrix_gate::FAULT_MATRIX_GATES[1].command);
        assert!(!unchanged_fault_matrix_routing(&old, &changed));
        assert!(!unchanged_fault_matrix_routing(
            &old,
            &doc(vec![prefix.clone(), prefix])
        ));
    }

    #[test]
    fn profile_expansion_preserves_identity_order_and_rejects_unknown_or_overridden_fields() {
        let settings = json!({"class":"build", "baseline_effect":"none", "scenario":"test",
            "verification":"host-gate build-orchestration", "requires_live":false});
        let mut doc = json!({"profiles":{"shared":settings}, "rules":[
            {"match":"exact", "path_root":"a", "rule_id":"a", "profile":"shared"},
            {"match":"prefix", "path_root":"a", "rule_id":"prefix", "profile":"shared"}
        ]});
        let rules = expanded_impact_rules(&doc).unwrap();
        assert_eq!(rules[0]["verification"], settings["verification"]);
        assert_eq!(rules[1]["rule_id"], "prefix");
        doc["rules"][0]["profile"] = json!("missing");
        assert!(expanded_impact_rules(&doc).is_err());
        doc["rules"][0]["profile"] = json!("shared");
        doc["rules"][0]["requires_live"] = json!(true);
        assert!(expanded_impact_rules(&doc).is_err());
        doc["profiles"]["shared"]["path_root"] = json!("different");
        assert!(expanded_impact_rules(&doc).is_err());
    }
}
