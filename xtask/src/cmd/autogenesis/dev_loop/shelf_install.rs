//! Optional shelf applications are assembled by the packager, outside Cargo's graph.
//! Only recipes with a current-source guest trial select this path. An unknown
//! file, even under the same application, keeps its separate verification need.
use super::fixed_hello_capture::hash;
use super::*;
use anyhow::{Context, Result, ensure};

/// What the packages of the trial are made of. The identifier of a package
/// covers every file in it; the files of `apps/shelf/lib` go into each.
const INPUTS: &[&str] = &[
    "apps/shelf/assemblium/bin/assemblium",
    "apps/shelf/assemblium/kagiroi-package.toml",
    "apps/shelf/assemblium/lib/example.html",
    "apps/shelf/assemblium/lib/layout.html",
    "apps/shelf/assemblium/lib/reader.py",
    "apps/shelf/assemblium/share/icon.png",
    "apps/shelf/assemblium/share/icon.sign",
    "apps/shelf/calendar/bin/calendar",
    "apps/shelf/calendar/kagiroi-package.toml",
    "apps/shelf/calendar/lib/plans.py",
    "apps/shelf/calendar/share/icon.png",
    "apps/shelf/calendar/share/icon.sign",
    "apps/shelf/files/bin/files",
    "apps/shelf/files/kagiroi-package.toml",
    "apps/shelf/files/lib/place.py",
    "apps/shelf/files/share/icon.png",
    "apps/shelf/files/share/icon.sign",
    "apps/shelf/lib/fonts.conf",
    "apps/shelf/lib/kagi_gtk.py",
    "apps/shelf/memo/bin/memo",
    "apps/shelf/memo/kagiroi-package.toml",
    "apps/shelf/memo/share/icon.png",
    "apps/shelf/memo/share/icon.sign",
    "apps/shelf/paint/bin/paint",
    "apps/shelf/paint/kagiroi-package.toml",
    "apps/shelf/paint/share/icon.png",
    "apps/shelf/paint/share/icon.sign",
    "apps/shelf/sums/bin/sums",
    "apps/shelf/sums/kagiroi-package.toml",
    "apps/shelf/sums/lib/sums.py",
    "apps/shelf/sums/share/icon.png",
    "apps/shelf/sums/share/icon.sign",
    "apps/shelf/tiles/bin/tiles",
    "apps/shelf/tiles/kagiroi-package.toml",
    "apps/shelf/tiles/lib/slide.py",
    "apps/shelf/tiles/share/icon.png",
    "apps/shelf/tiles/share/icon.sign",
    "apps/shelf/timer/bin/timer",
    "apps/shelf/timer/kagiroi-package.toml",
    "apps/shelf/timer/share/icon.png",
    "apps/shelf/timer/share/icon.sign",
];

/// The programs of the shelf, in its order.
const NAMES: [&str; 8] = [
    "assemblium",
    "calendar",
    "files",
    "memo",
    "paint",
    "sums",
    "tiles",
    "timer",
];

pub(super) fn requested(items: &[LiveItem]) -> bool {
    let recipe = |i: &LiveItem| {
        i.rule == "apps-broad"
            && i.class == "guest-application"
            && INPUTS.contains(&i.path.as_str())
    };
    items.iter().any(recipe)
        && items
            .iter()
            .all(|i| recipe(i) || TARGET_LIFECYCLE_RULES.contains(&i.rule.as_str()))
}

fn complete(value: &Value, generation: &str) -> Result<()> {
    ensure!(
        value["schema"] == "kagiroi.shelf_install_trial.v2"
            && value["role"] == "diagnostic_fallback"
            && value["acceptance_eligible"] == false
            && value["release_proof"] == false
            && value["generation"] == format!("sha256:{generation}")
            // Nothing in, one more each time, and the last one out again.
            && value["sequences"] == json!([1, 10])
            && value["user_generations"] == json!([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
        "incomplete shelf trial or mismatched source"
    );
    let packages = value["packages"].as_array().context("missing packages")?;
    ensure!(
        packages.iter().map(|one| &one["name"]).eq(NAMES.iter()),
        "expected every program of the shelf"
    );
    for one in packages {
        let package = hash(&one["id"])?;
        ensure!(
            one["id"] == format!("sha256:{package}")
                && one["version"]
                    .as_str()
                    .is_some_and(|version| !version.is_empty()),
            "expected package ID"
        );
    }
    hash(&value["image"])?;
    Ok(())
}

fn witness(source: &str, base: &Value) -> Result<Value> {
    let generation = source.strip_prefix("sha256:").unwrap_or(source);
    let trial = desktop_witness::load(source, base, "out/review/shelf-trial")?;
    let value = &trial.value;
    complete(value, generation)?;
    let (terminal, result) = desktop_witness::broker_record(
        &trial.root,
        &trial.checkout,
        &trial.attempt,
        &value["receipts"],
        generation,
    )?;
    ensure!(
        desktop_witness::desktop_command(&result["command"], &trial.attempt.join("disk.img"), true),
        "unexpected desktop invocation"
    );
    // Independently read both signed disk images and reconstruct the package ID.
    // A screen, terminal message or an app's own status cannot close the trial.
    desktop_witness::replay(
        "scripts/kagiroi_shelf_trial.py",
        &trial.attempt,
        generation,
        &trial.raw,
    )?;
    Ok(json!({
        "source_generation": value["generation"],
        "attempt": trial.attempt,
        "witness_sha256": trial.locator["witness_sha256"],
        "desktop_image_sha256": value["image"],
        "action_id": terminal["action_id"],
        "terminal_sha256": value["receipts"]["terminal.json"],
        "packages": value["packages"],
        "user_generations": value["user_generations"],
        "not_guaranteed": ["what a program does once it is open: window layout, document rendering or remote web access"],
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

pub(super) fn verify(
    target_path: &Path,
    target: &Value,
    source: &str,
    base: &Value,
) -> LiveOutcome {
    match witness(source, base) {
        Ok(evidence) => {
            let mut outcome = target_lifecycle(target_path, target);
            outcome.evidence["shelf_install"] = evidence;
            outcome
        }
        Err(e) => failed(
            super::super::target_artifact_stream_receipt::ReceiptFailure::detail(
                "SHELF_INSTALL_WITNESS_INVALID",
                format!("{e:#}"),
            ),
            Value::Null,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_install_only_claims_measured_sources() {
        let app = |p: &str| LiveItem {
            rule: "apps-broad".into(),
            class: "guest-application".into(),
            path: p.into(),
        };
        let mut inputs: Vec<_> = INPUTS.iter().map(|p| app(p)).collect();
        assert!(!requested(&[]));
        assert!(requested(&inputs));
        inputs.push(LiveItem {
            rule: TARGET_LIFECYCLE_RULES[0].into(),
            class: "controller".into(),
            path: "xtask/src/cmd/autogenesis/dev_loop/live_paths.rs".into(),
        });
        assert!(requested(&inputs));
        assert!(!requested(&inputs[INPUTS.len()..]));
        for path in [
            "apps/shelf/other/bin/other",
            "apps/shelf/assemblium/lib/other",
        ] {
            inputs.push(app(path));
            assert!(!requested(&inputs));
            inputs.pop();
        }
        let impact = json!({"classifications":[{
            "manifest_rule_id": "apps-broad", "class":"guest-application",
            "scenario": SHARED_LIBOS_RUNTIME_SCENARIO, "path": INPUTS[0], "requires_live": true
        }]});
        assert_eq!(guest_preparations(&impact), json!(["shelf-trial"]));
    }

    #[test]
    fn shelf_install_needs_the_exact_source_and_full_transition() {
        let generation = "1".repeat(64);
        let packages = |id: &str| -> Vec<Value> {
            let one = |name: &&str| json!({"name":name, "version":"1.1", "id":id});
            NAMES.iter().map(one).collect()
        };
        let id = format!("sha256:{}", "3".repeat(64));
        let numbers: Vec<u32> = (1..=10).collect();
        let held = json!({
            "schema":"kagiroi.shelf_install_trial.v2", "role":"diagnostic_fallback",
            "acceptance_eligible":false, "release_proof":false,
            "generation":format!("sha256:{generation}"), "image":"2".repeat(64),
            "packages":packages(&id), "sequences":[1,10], "user_generations":numbers
        });
        complete(&held, &generation).unwrap();
        assert!(complete(&held, &"4".repeat(64)).is_err());
        for (key, replacement) in [
            ("schema", json!("other")),
            ("packages", json!(packages(&id)[..7])),
            ("packages", json!(packages(&"a".repeat(64)))),
            ("packages", json!([])),
            ("user_generations", json!([1, 10])),
            ("sequences", json!([1, 9])),
            ("acceptance_eligible", json!(true)),
            ("release_proof", json!(true)),
        ] {
            let mut changed = held.clone();
            changed[key] = replacement;
            assert!(complete(&changed, &generation).is_err());
        }
    }
}
