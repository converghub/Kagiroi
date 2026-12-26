use super::*;
use crate::native_guest::{
    failure::tests::{self, Exit, Fixture},
    qemu_stopped,
};
use std::fs;

pub(crate) fn closed_as(kind: Exit) -> Fixture {
    let f = tests::fixture(kind);
    let failed = tests::publish(&f);
    let result = crate::native_guest::observed_result::tests::render(
        &f.active,
        &f.frozen,
        &f.launch,
        crate::native_guest::observed_result::Custody::Failed(&failed),
        f.deadline,
    );
    let owner = f.frozen.owner();
    let publish = |stem: &str, bytes: &[u8]| {
        f.publications
            .publish(owner, stem, bytes, &mut || {
                failed.check(&f.frozen, &f.launch, f.deadline)
            })
            .unwrap()
    };
    let result_digest = publish("result", &data::encode(&result));
    let publication = evidence::publication(&evidence::Publication {
        snapshot: None,
        action_id: &f.active.action,
        source_generation: &f.active.generation,
        epoch: f.active.epoch,
        nonce: &f.active.nonce,
        result_path: &owner.join("result.json").to_string_lossy(),
        result_digest_hex: result_digest.strip_prefix("sha256:").unwrap(),
        terminal_path: &owner.join("terminal.json").to_string_lossy(),
        transition: &docgen::Evidence::default().transition,
    });
    let publication_digest = publish("publication", &publication);
    let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
        snapshot: None,
        capture_references: None,
        action_id: &f.active.action,
        source_generation: &f.active.generation,
        epoch: f.active.epoch,
        nonce: &f.active.nonce,
        result_path: &owner.join("result.json").to_string_lossy(),
        result_digest: &result_digest,
        publication_path: &owner.join("publication.json").to_string_lossy(),
        publication_digest: &publication_digest,
        diagnostics: vec![],
        custody_terminal_path: &failed.blob().path.to_string_lossy(),
        custody_terminal_digest: &failed.blob().digest,
        status: "awaiting_review",
        blocked: true,
        reason: failed.reason(),
        exit_code: failed.exit_code(),
    });
    publish("terminal", &terminal);
    f
}
fn closed() -> Fixture {
    closed_as(Exit::Nonzero)
}
#[test]
fn complete_timeout_and_signal_keep_the_production_result_shape() {
    for kind in [Exit::Timeout, Exit::Signal] {
        let f = closed_as(kind);
        let chain = Chain::open(&f.active, f.deadline).unwrap();
        chain.check(f.deadline).unwrap();
        let result = chain.result().json().unwrap();
        assert!(result.get("role").is_none());
        assert_eq!(result["execution"]["role"], "owner");
        assert_eq!(
            result["execution"]["exit_code"],
            chain.failure().exit_code()
        );
        assert_eq!(
            result["child_receipt"]["verified"],
            !matches!(kind, Exit::Signal)
        );
    }
}
#[test]
fn complete_failure_keeps_the_original_result_and_signed_empty_diagnostic_slot() {
    let f = closed();
    let chain = Chain::open(&f.active, f.deadline).unwrap();
    chain.check(f.deadline).unwrap();
    assert_eq!(chain.failure().exit_code(), 7);
    assert_eq!(chain.result().json().unwrap()["execution"]["exit_code"], 7);
    assert_eq!(
        chain.terminal().json().unwrap()["verdict"]["status"],
        "awaiting_review"
    );
    assert_eq!(chain.projection().unwrap()["runtime_receipt_joined"], false);
    assert_eq!(
        chain.adoption_digest(),
        Chain::open(&f.active, f.deadline)
            .unwrap()
            .adoption_digest()
    );
    assert!(crate::native_guest::owner_success::Chain::open(&f.active, f.deadline).is_err());
    assert!(
        !f.frozen
            .owner()
            .join("native-same-posix-session-diagnostic.json")
            .exists()
    );
    f.publications
        .publish(
            f.frozen.owner(),
            "native-same-posix-session-diagnostic",
            b"{}\n",
            &mut || Ok(()),
        )
        .unwrap();
    assert!(chain.check(f.deadline).is_err());
    assert!(Chain::open(&f.active, f.deadline).is_err());
}
#[test]
fn partial_owner_decisions_are_not_forwarded_or_fabricated_by_the_reader() {
    let f = tests::fixture(Exit::Nonzero);
    let failed = tests::publish(&f);
    assert!(Chain::open(&f.active, f.deadline).is_err());
    for name in ["result.json", "publication.json", "terminal.json"] {
        assert!(!f.frozen.owner().join(name).exists());
    }
    failed.check(&f.frozen, &f.launch, f.deadline).unwrap();
    let f = closed();
    let path = f.frozen.owner().join("publication.json");
    let before = fs::read(&path).unwrap();
    fs::rename(&path, path.with_extension("kept")).unwrap();
    assert!(Chain::open(&f.active, f.deadline).is_err());
    assert_eq!(fs::read(path.with_extension("kept")).unwrap(), before);
    assert!(!path.exists());
}
#[test]
fn failed_owner_rejects_rehashed_success_cross_owner_and_capture_authority_claims() {
    for case in 0..7 {
        let f = closed();
        let owner = f.frozen.owner();
        let mut result = data::unique_json(&fs::read(owner.join("result.json")).unwrap()).unwrap();
        match case {
            0 => {
                result["status"] = json!("done");
                result["blocked"] = json!(false);
                result["blocking_reason"] = json!("not_applicable");
                result["execution"]["exit_code"] = json!(0);
            }
            1 => result["lease"]["owner_pid"] = json!(f.active.pid + 1),
            2 => {
                result["request_metadata"]["qemu_guest_consumer_failure"] =
                    json!({"required":false,"contract":"not_applicable"})
            }
            3 => result["source_generation"]["after"] = json!("f".repeat(64)),
            4 => result["secret_authority"]["present"] = json!(true),
            5 => result["captured_stdout_v1"]["required"] = json!(true),
            6 => result["acceptance_eligible"] = json!(true),
            _ => unreachable!(),
        }
        qemu_stopped::tests::write(&owner.join("result.json"), &result);
        let result_digest = fsio::sha256_label(&data::encode(&result));
        let mut publication =
            data::unique_json(&fs::read(owner.join("publication.json")).unwrap()).unwrap();
        publication["result_digest"] = json!(result_digest);
        qemu_stopped::tests::write(&owner.join("publication.json"), &publication);
        let mut terminal =
            data::unique_json(&fs::read(owner.join("terminal.json")).unwrap()).unwrap();
        terminal["owner_artifacts"]["result_digest"] = json!(result_digest);
        terminal["owner_artifacts"]["publication_digest"] =
            json!(fsio::sha256_label(&data::encode(&publication)));
        qemu_stopped::tests::write(&owner.join("terminal.json"), &terminal);
        assert!(Chain::open(&f.active, f.deadline).is_err(), "case {case}");
    }
}
#[test]
fn later_namespace_changes_and_unwitnessed_retirement_aliases_stay_closed() {
    let f = closed();
    let chain = Chain::open(&f.active, f.deadline).unwrap();
    let p = f.frozen.owner().join(".result.stage.json");
    fs::write(&p, b"partial").unwrap();
    assert!(chain.check(f.deadline).is_err());
    fs::remove_file(&p).unwrap();
    assert!(chain.check(f.deadline).is_err());
    let mut alias = f.active.clone();
    alias.nlink = 2;
    assert!(Chain::open(&alias, f.deadline).is_err());
    let mut wrong = f.active.clone();
    wrong.custody = Custody::Native;
    assert!(Chain::open(&wrong, f.deadline).is_err());
    let f = closed();
    let chain = Chain::open(&f.active, f.deadline).unwrap();
    let path = chain.result().path.clone();
    let replacement = path.with_extension("replacement");
    qemu_stopped::tests::write(&replacement, &chain.result().json().unwrap());
    fs::rename(&replacement, &path).unwrap();
    assert!(chain.check(f.deadline).is_err());
    assert!(Chain::open(&f.active, f.deadline).is_err());
}
