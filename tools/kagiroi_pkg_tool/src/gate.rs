//! 関門の記録の要約（`kagiroi-pkg gate attest`）と、置き場への登録（`kagiroi-pkg store gate`）。
//!
//! もとの記録は担当 agent-kit の `kagiroi-host` が書く `gate-records.jsonl`
//! （`kagiroi.agent.gate_record.v1`）。この道具は判定しない。パッケージ 1 つについて、
//! 次の 3 つの関門のいちばん新しい記録の結果を要約にまとめ、開発用の鍵で署名する
//! （[`kagiroi_pkg_format::gate`]）。判定はゲストの pkgd・`pkg add` が行う。
//!
//! - `delivered_to_store`: `subject.package_id` がこのパッケージの ID（説明書きの SHA-256）のもの
//! - `host_check`: このパッケージを指すもの（下の「指す」）
//! - `clone_compare`: このパッケージを指すもの。届けた記録に `rootfs_sha256` があり、比較の
//!   記録に `candidate_rootfs_sha256` があるときは、同じ rootfs でなければ使わない。その記録の
//!   `inputs.method`（比較の方法）を要約の `compare_method` に写す（判定は複製した VM での比較の方法
//!   だけを数える。`kagiroi_pkg_format::policy::VM_COMPARE_METHODS`）。同じ記録の `inputs.purpose`
//!   （目的の確かめ: pass・fail・none・not_run）と `inputs.expect`（期待した見え方）を、要約の `purpose`・
//!   `expect` に写す（2026-12-09。判定は purpose が pass のときだけ条件 4 を満たしたと数える）
//!
//! 要約の `vm_compare` は「壊していない」の結果: 比較の記録の `inputs.regression`（無い古い記録は
//! `result`）。`kagiroi-host` は目的の不合格でも記録の `result` を fail にするので、`result` が fail でも
//! `regression` が pass で `purpose` が fail なら `vm_compare` は pass とし、目的の不合格は `purpose` で
//! 伝える（判定は `PKG_POLICY_PURPOSE_FAILED`）。それ以外で `result` が pass でない記録は、
//! `regression` が pass でも `vm_compare` を fail にする（記録の食い違いを合格に倒さない）。
//!
//! 記録に明示された ID・名前・版のどれかが対象と食い違うなら、その記録を使わない。
//! 「指す」: `subject.package_id` がこのパッケージの ID か、`subject.package` がこの名前で
//! `subject.version` が説明書きの版のもの（12-08 夜。名前だけでは同じパッケージの別の版の記録を拾うので
//! 使わない）。比較の記録は、名前が合い、届けた記録と同じ rootfs（`candidate_rootfs_sha256`）を指すものも
//! 指すと数える。
//!
//! 置き場では `gates/<パッケージの ID>/gate.toml` と `signature.toml` に置き、像の索引の関門の表
//! （版 2）に入る。1 つのパッケージの ID に要約は 1 つ（違うものを重ねて置かない）。
use crate::dev_key::DEV_SIGNING_SEED;
use crate::error::ToolError;
use crate::fsx;
use crate::pack::read_package;
use crate::store::{Store, TRUSTED_KEYS};
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::gate::{GateAttestation, GatePurpose, GateResult};
use kagiroi_pkg_format::{Sha256Digest, Signature, SignedKind};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

pub const GATE_FILE: &str = "gate.toml";
pub const GATE_SIGNATURE_FILE: &str = "signature.toml";
pub(crate) const GATES: &str = "gates";

/// いちばん新しい記録（`t` の大きい方）を選ぶ。
fn latest(rows: &[(Value, String)], pick: impl Fn(&Value) -> bool) -> Option<&(Value, String)> {
    rows.iter().filter(|(row, _)| pick(row)).max_by(|a, b| {
        let t = |v: &Value| v.get("t").and_then(Value::as_f64).unwrap_or(0.0);
        t(&a.0)
            .partial_cmp(&t(&b.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

fn result_of(row: Option<&(Value, String)>) -> GateResult {
    match row
        .and_then(|(v, _)| v.get("result"))
        .and_then(Value::as_str)
    {
        Some("pass") => GateResult::Pass,
        Some(_) => GateResult::Fail,
        None => GateResult::Missing,
    }
}

/// 記録の `inputs.<key>` の文字列。
fn input<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get("inputs")
        .and_then(|inputs| inputs.get(key))
        .and_then(Value::as_str)
}

/// 比較の記録の「壊していない」の結果（モジュールの説明の `vm_compare`）。
fn regression_of(row: Option<&(Value, String)>) -> GateResult {
    let Some((v, _)) = row else {
        return GateResult::Missing;
    };
    let Some(result) = v.get("result").and_then(Value::as_str) else {
        return GateResult::Missing;
    };
    let regression = input(v, "regression").unwrap_or(result);
    let explained = result == "pass" || input(v, "purpose") == Some("fail");
    if regression == "pass" && explained {
        GateResult::Pass
    } else {
        GateResult::Fail
    }
}

/// `records`（gate-records.jsonl）からパッケージ `package`（.kpkg のフォルダー）の要約を作り、
/// 署名して `out`（まだ無いフォルダー）に置く。
pub fn attest(records: &Path, package: &Path, out: &Path) -> Result<Value> {
    fsx::ensure_absent(out)?;
    let packed = read_package(package, TRUSTED_KEYS)?;
    let id = packed.id;
    let id_hex = id.to_hex();
    let name = packed.manifest.name;
    let identity = [
        ("package_id", id_hex.as_str()),
        ("package", name.as_str()),
        ("version", packed.manifest.version.as_str()),
    ];
    let text =
        fs::read_to_string(records).with_context(|| format!("read {}", records.display()))?;
    let mut rows: Vec<(Value, String)> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let value: Value =
            serde_json::from_str(line).context("gate-records.jsonl の行が JSON でない")?;
        if value.get("schema").and_then(Value::as_str) != Some("kagiroi.agent.gate_record.v1") {
            continue;
        }
        let Some(subject) = value.get("subject").and_then(Value::as_object) else {
            continue;
        };
        // 古い記録では一部の項目を省略できる。明示された値が違えばほかの項目で補わない。
        if identity.iter().all(|(key, expected)| {
            subject
                .get(*key)
                .is_none_or(|value| value.as_str() == Some(*expected))
        }) {
            rows.push((value, line.to_string()));
        }
    }
    let gate_is = |v: &Value, gate: &str| v.get("gate").and_then(Value::as_str) == Some(gate);
    // ここに残る ID・名前・版はすべて対象と合っている。どの組がそろっているかを選ぶ。
    let key_of = |v: &Value| {
        let subject = &v["subject"];
        if subject.get("package_id").is_some() {
            Some("package_id")
        } else if subject.get("package").is_some() && subject.get("version").is_some() {
            Some("version")
        } else {
            None
        }
    };
    let delivered = latest(&rows, |v| {
        gate_is(v, "delivered_to_store") && key_of(v) == Some("package_id")
    });
    let host_check = latest(&rows, |v| gate_is(v, "host_check") && key_of(v).is_some());
    let delivered_rootfs = delivered.and_then(|(v, _)| v["subject"].get("rootfs_sha256"));
    let compare_key = |v: &Value| {
        let subject = &v["subject"];
        match (delivered_rootfs, subject.get("candidate_rootfs_sha256")) {
            (Some(a), Some(b)) => {
                if !a.is_string() || a != b || subject.get("package").is_none() {
                    return None;
                }
                key_of(v).or(Some("rootfs"))
            }
            _ => key_of(v),
        }
    };
    let vm_compare = latest(&rows, |v| {
        gate_is(v, "clone_compare") && compare_key(v).is_some()
    });
    let mut used: Vec<&(Value, String)> = [delivered, host_check, vm_compare]
        .into_iter()
        .flatten()
        .collect();
    used.sort_by_key(|(v, _)| {
        v.get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    });
    used.dedup_by_key(|(v, _)| {
        v.get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    });
    let ids: Vec<String> = used
        .iter()
        .filter_map(|(v, _)| v.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    // 目的の確かめ（比較の記録の inputs.purpose・inputs.expect）。知らない値の記録は写さずに断る。
    let purpose = match vm_compare.and_then(|(v, _)| input(v, "purpose")) {
        None => None,
        Some(text) => Some(GatePurpose::parse(text).with_context(|| {
            format!(
                "比較の記録の inputs.purpose {text:?} は pass・fail・none・not_run のどれでもない"
            )
        })?),
    };
    let expect = vm_compare
        .and_then(|(v, _)| input(v, "expect"))
        .map(str::to_string);
    let lines: Vec<&str> = used.iter().map(|(_, line)| line.as_str()).collect();
    let attestation = GateAttestation {
        package: id,
        name: name.clone(),
        delivered: result_of(delivered),
        host_check: result_of(host_check),
        vm_compare: regression_of(vm_compare),
        host_check_key: host_check.and_then(|(v, _)| key_of(v)).map(str::to_string),
        compare_key: vm_compare
            .and_then(|(v, _)| compare_key(v))
            .map(str::to_string),
        compare_method: vm_compare
            .and_then(|(v, _)| input(v, "method"))
            .map(str::to_string),
        purpose,
        expect,
        records: ids.clone(),
        records_sha256: Sha256Digest::of(lines.join("\n").as_bytes()),
    };
    // 正規の書き方で読み戻せること（id の形など）。
    GateAttestation::parse_canonical(attestation.to_canonical().as_bytes())?;
    let signature = Signature::sign(SignedKind::Gate, attestation.id(), &DEV_SIGNING_SEED);
    signature.verify(SignedKind::Gate, &attestation.id(), TRUSTED_KEYS)?;
    let stage = fsx::TempDir::new_in(fsx::output_parent(out), "gate")?;
    fsx::write_new_file(
        &stage.path().join(GATE_FILE),
        attestation.to_canonical().as_bytes(),
        0o444,
    )?;
    fsx::write_new_file(
        &stage.path().join(GATE_SIGNATURE_FILE),
        signature.to_canonical().as_bytes(),
        0o444,
    )?;
    fsx::sync_dir(stage.path())?;
    fsx::publish_dir(stage.path(), out)?;
    Ok(json!({
        "schema": "kagiroi.pkg.gate_attest.v1",
        "out": out.display().to_string(),
        "package": name,
        "package_id": id.to_text(),
        "gate_id": attestation.id().to_text(),
        "delivered": attestation.delivered.as_str(),
        "host_check": attestation.host_check.as_str(),
        "vm_compare": attestation.vm_compare.as_str(),
        "compare_method": attestation.compare_method,
        "host_check_key": attestation.host_check_key,
        "compare_key": attestation.compare_key,
        "compare_is_vm": attestation.compare_method.as_deref().is_some_and(|m| kagiroi_pkg_format::policy::VM_COMPARE_METHODS.contains(&m)),
        "purpose": attestation.purpose.map(GatePurpose::as_str),
        "expect": attestation.expect,
        "purpose_passed": attestation.purpose == Some(GatePurpose::Pass),
        "records": ids,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

/// 要約と署名を読み、署名を確かめる。
pub fn read_gate(dir: &Path) -> Result<(GateAttestation, Vec<u8>, Vec<u8>)> {
    let gate = fs::read(dir.join(GATE_FILE)).with_context(|| format!("read {}", dir.display()))?;
    let path = dir.join(GATE_SIGNATURE_FILE);
    let signature = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let attestation = verify_bytes(&gate, &signature, TRUSTED_KEYS)?;
    Ok((attestation, gate, signature))
}

pub(crate) fn verify_bytes(
    gate: &[u8],
    signature: &[u8],
    trusted: &[kagiroi_pkg_format::PackagePublicKey],
) -> Result<GateAttestation> {
    let attestation = GateAttestation::parse_canonical(gate)?;
    Signature::parse_canonical(SignedKind::Gate, signature)?.verify(
        SignedKind::Gate,
        &attestation.id(),
        trusted,
    )?;
    Ok(attestation)
}

/// 署名と、配置先のパッケージを指すことは別々に照合する。
pub(crate) fn check_subject(
    record: &GateAttestation,
    package: &Sha256Digest,
    name: &str,
) -> Result<()> {
    if record.package != *package || record.name != name {
        bail!(ToolError::GateSubjectMismatch {
            package: package.to_text(),
        });
    }
    Ok(())
}

/// 「記録なし」と「記録が読めない」を区別する。リンク切れも読み取り失敗とする。
pub(crate) fn has_directory(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => bail!(ToolError::StoreLayout {
            path: path.display().to_string(),
            reason: "関門の記録の置き場所がディレクトリでない",
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("stat {}", path.display())),
    }
}

/// 置き場に登録する（パッケージが置き場にあり、署名が通るもの）。
pub fn store_gate(store: &Store, dir: &Path) -> Result<Value> {
    let _lock = store.lock()?;
    let (attestation, gate, signature) = read_gate(dir)?;
    let manifest = store.load_manifest(&attestation.package)?;
    check_subject(&attestation, &attestation.package, &manifest.name)?;
    let target = store_gate_dir(store, &attestation.package);
    let parent = store.root().join(GATES);
    if !has_directory(&parent)? {
        fs::create_dir(&parent)?;
    }
    if has_directory(&target)? {
        let (_, existing, _) = read_gate(&target)?;
        if existing != gate {
            bail!(ToolError::GateExists {
                package: attestation.package.to_text(),
            });
        }
    } else {
        let stage = fsx::TempDir::new_in(&parent, "gate")?;
        fsx::write_new_file(&stage.path().join(GATE_FILE), &gate, 0o444)?;
        fsx::write_new_file(&stage.path().join(GATE_SIGNATURE_FILE), &signature, 0o444)?;
        fsx::sync_dir(stage.path())?;
        fsx::publish_dir(stage.path(), &target)?;
        fsx::sync_dir(store.root())?;
    }
    Ok(json!({
        "schema": "kagiroi.pkg.store_gate.v1",
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "package": attestation.name,
        "package_id": attestation.package.to_text(),
        "gate_id": attestation.id().to_text(),
        "delivered": attestation.delivered.as_str(),
        "host_check": attestation.host_check.as_str(),
        "vm_compare": attestation.vm_compare.as_str(),
        "purpose": attestation.purpose.map(GatePurpose::as_str),
        "expect": attestation.expect,
    }))
}

/// 置き場の中のパッケージ `id` の要約のフォルダー。
pub fn store_gate_dir(store: &Store, id: &Sha256Digest) -> std::path::PathBuf {
    store.root().join(GATES).join(id.to_store_name())
}
