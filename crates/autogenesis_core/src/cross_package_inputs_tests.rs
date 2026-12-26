//! Issue #239: guard of [`CROSS_PACKAGE_INPUT_OBLIGATIONS`].
//!
//! The impact manifest selects gates by the changed path's own package. The
//! table adds the gates of the tests in other packages that read the file;
//! a row is useful only while both files exist, the reader still names the
//! input and the gate can be planned.

use super::*;
use crate::impact_manifest::{impact_manifest_from_value, manifest_classification_for_path};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn repo_root() -> PathBuf {
    let view = crate::source_context::core_test_view();
    view.revalidate_root()
        .expect("cross-package input root changed");
    view.root().to_owned()
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn repo_root() -> PathBuf {
    crate::source_context::in_place_core_inventory_root()
        .expect("cross-package input source unavailable")
}

fn args() -> GatePlanInput {
    GatePlanInput {
        artifact_dir: PathBuf::from("out/test/gate-plan"),
        full: false,
    }
}

#[test]
fn every_table_row_is_still_read_and_names_a_plannable_gate() {
    let root = repo_root();
    let mut rows = BTreeSet::new();
    for row in CROSS_PACKAGE_INPUT_OBLIGATIONS {
        assert!(rows.insert((row.path, row.reader)), "duplicate row {row:?}");
        assert!(root.join(row.path).is_file(), "{row:?}: no such file");
        let text = std::fs::read_to_string(root.join(row.reader))
            .unwrap_or_else(|error| panic!("{row:?}: reader unreadable: {error}"));
        let name = match row.read {
            // An include path is relative to the reader.
            CrossPackageRead::Include => row.path.rsplit('/').next().unwrap(),
            CrossPackageRead::Runtime => row.path,
        };
        assert!(
            text.contains(name),
            "{row:?}: the reader no longer names it"
        );
        let command = normalize_gate_command(row.verification, &args());
        let gate = gate_spec_for_command(&command, "host", "none", row.path, &args());
        crate::gate_executor::contract(&gate).unwrap_or_else(|error| panic!("{row:?}: {error}"));
    }
}

#[test]
fn a_broker_policy_change_selects_every_reader_gate() {
    let path = "xtask/support/broker-policy.v1.json";
    let root = repo_root();
    let doc = serde_json::from_slice(&std::fs::read(root.join(IMPACT_MANIFEST_PATH)).unwrap());
    let manifest =
        impact_manifest_from_value(Path::new(IMPACT_MANIFEST_PATH), doc.unwrap(), &|input| {
            root.join(input).exists()
        });
    let classification = manifest_classification_for_path(path, &manifest);
    let gates = invalidated_gate_specs(&args(), &json!({"classifications": [classification]}));
    for row in CROSS_PACKAGE_INPUT_OBLIGATIONS {
        if row.path == path {
            let command = normalize_gate_command(row.verification, &args());
            assert!(gates.iter().any(|gate| gate.command == command), "{row:?}");
        }
    }
}
