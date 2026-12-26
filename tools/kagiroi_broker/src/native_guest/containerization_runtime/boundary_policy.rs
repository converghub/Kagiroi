//! Native, read-only verification of the fixed checker. No Python execution,
//! acceptance conversion, source repair, or native-custody replay occurs here.
use super::*;

fn documents(
    manifest: &Value,
    request: &Value,
    worker: &Value,
    receipt: &Value,
    request_digest: &str,
    worker_digest: &str,
    binding_digest: &str,
) -> io::Result<()> {
    if !data::keys(
        request,
        &[
            "schema",
            "source_root",
            "source_generation",
            "git_commit",
            "source_archive_sha256",
            "build_inputs_sha256",
            "checker_source_sha256",
            "nonce",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ],
    ) || !data::keys(
        worker,
        &[
            "schema",
            "role",
            "request_sha256",
            "run_id",
            "source_generation",
            "git_commit",
            "checker_source_sha256",
            "source_archive_sha256",
            "build_inputs_sha256",
            "source_tree_digest",
            "source_file_count",
            "source_unchanged",
            "source_stage_removed",
            "logical_command",
            "checker_report",
            "execution_error",
            "succeeded",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ],
    ) || request["schema"] != "kagiroi.boundary_policy.vm_request.v1"
        || worker["schema"] != "kagiroi.boundary_policy.vm_worker_result.v1"
        || worker["role"] != "diagnostic_contained_checker"
        || !request["nonce"].as_str().is_some_and(data::hex64)
        || request["source_root"] != manifest["source_root"]
        || receipt["request_sha256"] != request_digest
        || receipt["worker_result_sha256"] != worker_digest
        || receipt["execution_binding_receipt_sha256"] != binding_digest
        || receipt["workspace_cleanup_observed"] != true
        || worker["request_sha256"] != request_digest.strip_prefix("sha256:").ok_or_else(invalid)?
        || worker["run_id"] != format!("boundary_policy-vm-{request_digest}")
        || receipt["run_id"] != worker["run_id"]
        || !false_flags(
            request,
            &["acceptance_eligible", "release_proof", "direct_merge"],
        )
        || !false_flags(
            worker,
            &["acceptance_eligible", "release_proof", "direct_merge"],
        )
        || ["succeeded", "source_unchanged", "source_stage_removed"]
            .iter()
            .any(|k| worker[k] != true)
        || !worker["execution_error"].is_null()
        || !data::digest(&worker["source_tree_digest"])
        || !worker["source_file_count"]
            .as_u64()
            .is_some_and(|n| (1..=20000).contains(&n))
        || worker["logical_command"]
            != json!([
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "check",
                "boundary-policy"
            ])
    {
        return Err(invalid());
    }
    for key in ["source_generation", "git_commit", "checker_source_sha256"] {
        if request[key] != manifest[key] || worker[key] != manifest[key] {
            return Err(invalid());
        }
    }
    for (field, key) in [
        ("source_archive_sha256", "source_archive"),
        ("build_inputs_sha256", "build_inputs"),
    ] {
        if request[field] != manifest[key]["sha256"] || worker[field] != request[field] {
            return Err(invalid());
        }
    }
    let checks = &worker["checker_report"];
    if !data::keys(checks, &["passed_checks", "total_checks", "failures"])
        || !checks["total_checks"].as_u64().is_some_and(|n| n > 0)
        || checks["passed_checks"] != checks["total_checks"]
        || checks["failures"] != json!([])
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn verify(
    expected: &Expected<'_>,
    root: &Path,
    receipt: &Value,
    binding_digest: &str,
    reader: &mut Reader,
    assets: &mut Vec<Asset>,
    deadline: u64,
) -> io::Result<Value> {
    let workload = Path::new(
        expected.projection["workload_input"]["root"]
            .as_str()
            .ok_or_else(invalid)?,
    );
    let manifest = reader.read(&workload.join("manifest.json"), 64 << 10, true, deadline)?;
    if manifest.digest() != expected.projection["workload_input"]["manifest"]["digest"] {
        return Err(invalid());
    }
    let manifest_value = manifest.json()?;
    if manifest_value["source_root"] != expected.projection["repo_root"]
        || manifest_value["source_generation"] != format!("sha256:{}", expected.source)
        || manifest_value["schema"] != "kagiroi.boundary_policy.workload_input.v1"
    {
        return Err(invalid());
    }
    let input = root.join("boundary_policy-inputs");
    let output = root.join("boundary_policy-output");
    exact_entries(
        &input,
        &["request.json", "worker", "build-inputs.json", "source.tar"],
    )?;
    exact_entries(
        &output,
        &[
            "boundary_policy-worker-result.json",
            "worker.stdout",
            "worker.stderr",
        ],
    )?;
    if !matches!(fs::symlink_metadata(root.join("boundary_policy-workspace.ext4")), Err(e) if e.kind() == io::ErrorKind::NotFound)
    {
        return Err(invalid());
    }
    for (key, name, maximum) in [
        ("worker", "worker", 64 << 20),
        ("build_inputs", "build-inputs.json", 32 << 20),
        ("source_archive", "source.tar", 1 << 30),
    ] {
        let asset = reader.read(&input.join(name), maximum, false, deadline)?;
        if manifest_value[key]["path"] != name
            || asset.digest() != manifest_value[key]["sha256"]
            || asset.binding()["identity"]["size"] != manifest_value[key]["bytes"]
        {
            return Err(invalid());
        }
        assets.push(asset);
    }
    let request = reader.read(&input.join("request.json"), 64 << 10, true, deadline)?;
    let worker = reader.read(
        &output.join("boundary_policy-worker-result.json"),
        4 << 20,
        true,
        deadline,
    )?;
    let worker_value = worker.json()?;
    documents(
        &manifest_value,
        &request.json()?,
        &worker_value,
        receipt,
        request.digest(),
        worker.digest(),
        binding_digest,
    )?;
    let value = json!({
        "contract":"ContainedBoundaryPolicyCheckV1", "status":"passed",
        "request":{"path":request.path(),"digest":request.digest()},
        "worker_result":{"path":worker.path(),"digest":worker.digest()},
        "checker_source_sha256":worker_value["checker_source_sha256"],
        "source_tree_digest":worker_value["source_tree_digest"],
        "source_file_count":worker_value["source_file_count"],
        "checks":worker_value["checker_report"],
        "role":"diagnostic_contained_static_check", "acceptance_eligible":false,
        "release_proof":false,"direct_merge":false,
    });
    assets.extend([manifest, request, worker]);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contained_check_rejects_empty_failed_replayed_or_promoted_reports() {
        let hash = format!("sha256:{}", "a".repeat(64));
        let manifest = json!({"source_root":"/repo/check", "source_generation":hash, "git_commit":"b".repeat(40),
            "checker_source_sha256":hash, "source_archive":{"sha256":hash}, "build_inputs":{"sha256":hash}});
        let request = json!({"schema":"kagiroi.boundary_policy.vm_request.v1", "source_root":"/repo/check",
            "source_generation":hash,"git_commit":"b".repeat(40),"checker_source_sha256":hash,
            "source_archive_sha256":hash,"build_inputs_sha256":hash,"nonce":"c".repeat(64),
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let worker = json!({"schema":"kagiroi.boundary_policy.vm_worker_result.v1","role":"diagnostic_contained_checker",
            "source_generation":hash,"git_commit":"b".repeat(40),"checker_source_sha256":hash,
            "request_sha256":"a".repeat(64),"run_id":format!("boundary_policy-vm-{hash}"),
            "source_archive_sha256":hash,"build_inputs_sha256":hash,"source_tree_digest":hash,"source_file_count":4,
            "source_unchanged":true,"source_stage_removed":true,"succeeded":true,"execution_error":null,
            "logical_command":["cargo","run","--package","xtask","--","check","boundary-policy"],
            "checker_report":{"total_checks":2,"passed_checks":2,"failures":[]},
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let receipt = json!({"request_sha256":hash,"worker_result_sha256":hash,"execution_binding_receipt_sha256":hash,
            "workspace_cleanup_observed":true,"run_id":format!("boundary_policy-vm-{hash}")});
        assert!(documents(&manifest, &request, &worker, &receipt, &hash, &hash, &hash).is_ok());
        for (pointer, value) in [
            ("/checker_report/total_checks", json!(0)),
            ("/checker_report/failed_checks", json!(0)),
            ("/checker_report/failures", json!(["rejected"])),
            ("/source_unchanged", json!(false)),
            ("/source_stage_removed", json!(false)),
            ("/acceptance_eligible", json!(true)),
            ("/request_sha256", json!("b".repeat(64))),
            ("/source_generation", json!("sha256:wrong")),
        ] {
            let mut bad = worker.clone();
            if let Some(slot) = bad.pointer_mut(pointer) {
                *slot = value;
            } else {
                bad["checker_report"]["failed_checks"] = value;
            }
            assert!(
                documents(&manifest, &request, &bad, &receipt, &hash, &hash, &hash).is_err(),
                "{pointer}"
            );
        }
    }
}
