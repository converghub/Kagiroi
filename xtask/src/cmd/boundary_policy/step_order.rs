//! Steps that must stay in order in code that no host test can run.
//!
//! Some kernel paths change a translation table, a hardware register or an
//! owner that another core reads. Swapping two of their steps, or leaving one
//! out, still compiles and passes every host test, but opens a window in which
//! memory or authority leaks. Each such function has one short entry in
//! `support/boundary-policy/step_order.txt`. The same table lists the few
//! instructions that may appear in one place only. A rule that a type or a
//! test can hold does not belong there.

use super::{
    collect_rs_paths_from_root, extract_braced_item_from_start, fs,
    rust_code_without_cfg_test_items_exact, rust_lexical_tokens,
};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::path::Path;

const TABLE_PATH: &str = "xtask/support/boundary-policy/step_order.txt";

#[derive(Debug, Default)]
struct Rule {
    path: String,
    /// The enclosing items, outermost first; the last one is the function.
    scopes: Vec<String>,
    why: String,
    steps: Vec<String>,
}

/// A text that may appear in the listed kernel files only, and how often.
#[derive(Debug, Default)]
struct Place {
    text: String,
    why: String,
    at: BTreeMap<String, usize>,
}

/// Code as one string of space-separated tokens, so that neither comments nor
/// line breaks matter and `drop(a)` does not match inside `my_drop(a)`.
fn token_text(source: &str) -> String {
    format!(" {} ", rust_lexical_tokens(source).join(" "))
}

fn parse(table: &str) -> Result<(Vec<Rule>, Vec<Place>)> {
    let mut rules: Vec<Rule> = Vec::new();
    let mut places: Vec<Place> = Vec::new();
    let mut in_place = false;
    for (index, line) in table.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        let value = value.trim_start();
        if key == "file" {
            in_place = false;
            rules.push(Rule {
                path: value.to_string(),
                ..Rule::default()
            });
            continue;
        }
        if key == "only" {
            in_place = true;
            places.push(Place {
                text: value.to_string(),
                ..Place::default()
            });
            continue;
        }
        if in_place && let Some(place) = places.last_mut() {
            match (key, value.split_once(' ')) {
                ("why", _) => place.why = value.to_string(),
                ("at", Some((count, path))) => {
                    place.at.insert(path.to_string(), count.parse()?);
                }
                _ => bail!("{TABLE_PATH}:{}: unknown word `{key}`", index + 1),
            }
            continue;
        }
        let rule = rules
            .last_mut()
            .with_context(|| format!("{TABLE_PATH}:{}: no `file` yet", index + 1))?;
        match key {
            "in" => rule.scopes.push(value.to_string()),
            "why" => rule.why = value.to_string(),
            "step" => rule.steps.push(token_text(value)),
            _ => bail!("{TABLE_PATH}:{}: unknown word `{key}`", index + 1),
        }
    }
    for rule in &rules {
        if rule.scopes.is_empty() || rule.why.is_empty() || rule.steps.is_empty() {
            bail!("{TABLE_PATH}: incomplete entry for {}", rule.path);
        }
    }
    if let Some(place) = places.iter().find(|p| p.why.is_empty() || p.at.is_empty()) {
        bail!("{TABLE_PATH}: incomplete entry for {}", place.text);
    }
    Ok((rules, places))
}

/// All items that start with `signature`, each up to its closing brace.
fn items<'a>(source: &'a str, signature: &str) -> Vec<&'a str> {
    source
        .match_indices(signature)
        .filter_map(|(start, _)| {
            let mut end = start;
            loop {
                end += extract_braced_item_from_start(&source[end..], 0)?.len();
                // A brace in a generic argument, `Claim<{ CORES }>`, is not
                // the body yet.
                if !source[end..].trim_start().starts_with(['>', ',']) {
                    return Some(&source[start..end]);
                }
            }
        })
        .collect()
}

/// Every step occurs in order, and nowhere else in the function.
fn violation(source: &str, rule: &Rule) -> Option<String> {
    let found = rule.scopes.iter().fold(vec![source], |outer, scope| {
        outer.iter().flat_map(|item| items(item, scope)).collect()
    });
    let [item] = found[..] else {
        return Some(format!("found {} such functions", found.len()));
    };
    let body = token_text(item);
    let mut position = 0;
    for step in &rule.steps {
        match body[position..].find(step.as_str()) {
            Some(found) => position += found + step.len() - 1,
            None => return Some(format!("`{}` is missing or too early", step.trim())),
        }
        let expected: usize = rule
            .steps
            .iter()
            .map(|s| s.matches(step.as_str()).count())
            .sum();
        if body.matches(step.as_str()).count() != expected {
            return Some(format!("`{}` also occurs elsewhere", step.trim()));
        }
    }
    None
}

/// Assembly sits in string literals, so this looks at the text of each line
/// and skips only comments and test files.
fn occurrences(source: &str, text: &str) -> usize {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .map(|line| line.matches(text).count())
        .sum()
}

fn collect_issues(root: &Path, table: &str) -> Result<Vec<String>> {
    let mut sources = BTreeMap::new();
    let mut issues = Vec::new();
    let (rules, places) = parse(table)?;
    for path in collect_rs_paths_from_root(root, "kernel/src")? {
        if path.ends_with("tests.rs") {
            continue;
        }
        let source = fs::read_to_string(root.join(&path))
            .with_context(|| format!("failed to read {path}"))?;
        for place in &places {
            let found = occurrences(&source, &place.text);
            let expected = place.at.get(&path).copied().unwrap_or(0);
            if found != expected {
                issues.push(format!(
                    "{path}: `{}` occurs {found} times, not {expected} ({})",
                    place.text, place.why
                ));
            }
        }
    }
    for rule in rules {
        if !sources.contains_key(&rule.path) {
            let source = fs::read_to_string(root.join(&rule.path))
                .with_context(|| format!("failed to read {}", rule.path))?;
            sources.insert(
                rule.path.clone(),
                rust_code_without_cfg_test_items_exact(&source),
            );
        }
        if let Some(problem) = violation(&sources[&rule.path], &rule) {
            issues.push(format!(
                "{} {}: {problem} ({})",
                rule.path,
                rule.scopes.join(" > "),
                rule.why
            ));
        }
    }
    Ok(issues)
}

pub(super) fn check(failures: &mut Vec<String>, pass_count: &mut usize) -> Result<()> {
    let table =
        fs::read_to_string(TABLE_PATH).with_context(|| format!("failed to read {TABLE_PATH}"))?;
    let issues = collect_issues(Path::new(""), &table)?;
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "steps that must stay in order ({TABLE_PATH})\n  {}",
            issues.join("\n  ")
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str =
        "file a.rs\nin impl Owner\nin fn end(\nwhy test\nstep flush();\nstep drop(pool);\n";

    fn judge(body: &str) -> Option<String> {
        let source =
            format!("impl Owner {{ fn end(self) {{ {body} }} fn other() {{ drop(pool); }} }}");
        violation(
            &rust_code_without_cfg_test_items_exact(&source),
            &parse(TABLE).unwrap().0[0],
        )
    }

    #[test]
    fn only_the_listed_steps_in_the_listed_order_pass() {
        assert_eq!(judge("flush(); note(); drop(pool);"), None);
        assert_eq!(judge("flush(); /* why */\n drop( pool );"), None);
        for wrong in [
            "drop(pool); flush();",
            "flush();",
            "drop(pool);",
            "drop(pool); flush(); drop(pool);",
            "flush(); // drop(pool);",
            "flush(); keep_drop(pool);",
            "flush(); #[cfg(test)] { drop(pool); }",
        ] {
            assert!(judge(wrong).is_some(), "{wrong}");
        }
        assert!(violation("fn end() {}", &parse(TABLE).unwrap().0[0]).is_some());
        assert!(parse("file a.rs\nin fn end(\nstep flush();").is_err());
        assert!(parse("step flush();").is_err());
    }

    #[test]
    fn assembly_is_counted_and_comments_are_not() {
        let source = "// msr ttbr0_el1\nasm!(\"msr ttbr0_el1, {v}\");\n";
        assert_eq!(occurrences(source, "msr ttbr0_el1"), 1);
        assert!(parse("only msr ttbr0_el1\nwhy test\nat 1 a.rs").is_ok());
        assert!(parse("only msr ttbr0_el1\nwhy test").is_err());
    }

    #[test]
    fn both_builders_reject_an_uninspected_cached_or_fresh_kernel() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
        let table = std::fs::read_to_string(root.join(TABLE_PATH)).unwrap();
        let rules = parse(&table).unwrap().0;
        let path = "xtask/src/cmd/build.rs";
        let source = std::fs::read_to_string(root.join(path)).unwrap();
        let code = rust_code_without_cfg_test_items_exact(&source);
        for scope in [
            "fn build_inspected_kernel(",
            "fn build_inspected_kernel_async(",
        ] {
            let rule = rules
                .iter()
                .find(|r| r.path == path && r.scopes == [scope])
                .unwrap();
            assert_eq!(violation(&code, rule), None);
            let start = code.find(scope).unwrap();
            for origin in ["CacheHit", "FreshBuild"] {
                let call = format!("VerificationOriginV1::{origin}");
                let mut broken = code.clone();
                let at = start + code[start..].find(&call).unwrap();
                broken.replace_range(at..at + call.len(), "unverified");
                assert!(violation(&broken, rule).is_some(), "{scope} {origin}");
            }
        }
    }

    #[test]
    fn the_table_holds_for_this_source_tree() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
        let table = std::fs::read_to_string(root.join(TABLE_PATH)).unwrap();
        assert_eq!(collect_issues(root, &table).unwrap(), Vec::<String>::new());
    }
}
