//! Default target closure is checked from actual filesystem inputs, never
//! from a candidate-supplied list. Unknown inputs keep the full package test.
#[path = "../../../xtask/src/cmd/autogenesis/gate_target_inventory.rs"]
mod inventory;
use inventory::AuditedPair;
use std::fs;

fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("crates/kagiroi_contract_checks");
    fs::create_dir_all(package.join("tests")).unwrap();
    fs::write(
        package.join("Cargo.toml"),
        include_bytes!("../../../crates/kagiroi_contract_checks/Cargo.toml"),
    )
    .unwrap();
    for file in ["broker_policy_v1.rs", "power_controller_retirement.rs"] {
        fs::write(
            package.join("tests").join(file),
            b"// test contents do not define new targets\n",
        )
        .unwrap();
    }
    root
}

#[test]
fn complete_pair_is_observed_but_manifest_and_new_targets_refuse() {
    let root = fixture();
    let package = root.path().join("crates/kagiroi_contract_checks");
    let observed = AuditedPair::observe(root.path()).unwrap();
    assert_eq!(observed.record()["other_default_targets_absent"], true);
    // A non-target document can change without dropping either test target.
    fs::write(package.join("README.md"), b"candidate documentation").unwrap();
    AuditedPair::observe(root.path()).unwrap();
    for extra in ["build.rs", "src", "examples", "benches", "tests/new.rs"] {
        let root = fixture();
        let package = root.path().join("crates/kagiroi_contract_checks");
        fs::write(package.join(extra), b"extra").unwrap();
        assert!(AuditedPair::observe(root.path()).is_err(), "{extra}");
    }
    let mut changed = fs::read(package.join("Cargo.toml")).unwrap();
    changed.push(b'\n');
    fs::write(package.join("Cargo.toml"), changed).unwrap();
    assert!(AuditedPair::observe(root.path()).is_err());
}
