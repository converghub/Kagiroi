//! Original native build owners and current prebuilt xtask producers. Their
//! completed custody is necessary for a projection; it does not admit a guest.
use super::{
    qemu_manifest::{Captured, Manifest, Request},
    qemu_profile::Selection,
};
use crate::{
    completed_owner::CompletedOwner,
    prebuilt,
    protected_assets::{Asset, Reader},
    protected_data as data,
    scheduler::StateRoots,
};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

fn invalid() -> io::Error {
    data::invalid("native_qemu_producer_chain_invalid")
}
fn text(value: &Value) -> io::Result<&str> {
    value.as_str().ok_or_else(invalid)
}
fn absolute_inside(root: &Path, path: &Path) -> bool {
    path.is_absolute()
        && path
            .strip_prefix(root)
            .is_ok_and(|v| !v.as_os_str().is_empty())
        && data::absolute(Path::new("/"), path).is_ok_and(|v| v.as_os_str() == path.as_os_str())
}
fn false_fields(value: &Value, fields: &[&str]) -> bool {
    fields.iter().all(|k| value[*k] == false)
}

/// Retain all eight original history records and their parent FDs, plus the
/// exact child receipt whose digest the original native result verified.
pub struct Owner {
    history: CompletedOwner,
    records: Vec<Asset>,
}
impl Owner {
    pub fn open(
        repo: &Path,
        roots: &StateRoots,
        terminal: &Value,
        source: &str,
        reader: &mut Reader,
        deadline: u64,
    ) -> io::Result<Self> {
        if roots.repo_root.as_os_str() != repo.as_os_str() || !data::hex64(source) {
            return Err(invalid());
        }
        let path = Path::new(text(&terminal["path"])?);
        if !absolute_inside(repo, path)
            || path.file_name().and_then(|s| s.to_str()) != Some("terminal.json")
        {
            return Err(invalid());
        }
        let first = reader.read(path, 16 << 20, true, deadline)?;
        if first.binding() != *terminal {
            return Err(invalid());
        }
        let history = CompletedOwner::open(
            repo,
            roots,
            path.parent().ok_or_else(invalid)?,
            first.digest(),
        )?;
        let t = history.terminal.json()?;
        let result = history.result.json()?;
        if !history.successful
            || history.original.generation != source
            || t["verdict"]
                != json!({"status":"done","blocked":false,"blocking_reason":"not_applicable","exit_code":0,"acceptance_eligible":false})
            || result["source_generation"]["stable"] != true
            || result["source_generation"]["before"] != source
            || result["source_generation"]["after"] != source
            || result["child_receipt"]["verified"] != true
            || result["execution"]["exit_code"] != 0
        {
            return Err(invalid());
        }
        let mut records = vec![first];
        for reference in history.references().as_array().ok_or_else(invalid)? {
            let record = reader.read(
                Path::new(text(&reference["path"])?),
                16 << 20,
                false,
                deadline,
            )?;
            if record.digest() != text(&reference["digest"])? {
                return Err(invalid());
            }
            records.push(record);
        }
        let raw = text(&result["child_receipt"]["path"])?;
        let child_path = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            repo.join(raw)
        };
        if !absolute_inside(&repo.join("out/run/build-singleflight"), &child_path)
            || !data::hex64(text(&result["child_receipt"]["digest"])?)
        {
            return Err(invalid());
        }
        let child = reader.read(&child_path, 16 << 20, true, deadline)?;
        let c = child.json()?;
        if child.digest() != format!("sha256:{}", text(&result["child_receipt"]["digest"])?)
            || c["schema"] != "kagiroi.build_singleflight.v1"
            || c["status"] != "done"
            || c["blocked"] != false
            || c["exit_code"] != 0
            || c["command"] != result["command"]
            || !false_fields(&c, &["acceptance_eligible", "release_proof"])
        {
            return Err(invalid());
        }
        records.push(child);
        let held = Self { history, records };
        held.check(deadline)?;
        Ok(held)
    }
    pub fn result(&self) -> io::Result<Value> {
        self.history.result.json()
    }
    pub fn terminal(&self) -> &data::Blob {
        &self.history.terminal
    }
    pub fn result_binding(&self) -> io::Result<Value> {
        self.records
            .iter()
            .find(|v| v.path() == self.history.result.path)
            .map(Asset::binding)
            .ok_or_else(invalid)
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        self.history.check()?;
        for record in &self.records {
            record.unchanged(deadline)?;
        }
        self.metadata_unchanged(deadline)
    }
    pub fn metadata_unchanged(&self, deadline: u64) -> io::Result<()> {
        // Preserve original history and namespace assertions after other
        // assets were read; a new stage is not part of an old completed owner.
        self.history.check()?;
        for record in &self.records {
            if crate::hostproc::monotonic_ms() >= deadline || !record.metadata_unchanged() {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

fn check_build(
    selection: Selection,
    source: &str,
    build_root: &Path,
    manifest: &Value,
    producer: &Value,
    result: &Value,
) -> io::Result<()> {
    let command = [
        "cargo",
        "run",
        "--package",
        "xtask",
        "--",
        "--arch",
        "aarch64",
        selection.selector(),
        "build",
        "--artifact-dir",
        build_root.to_str().ok_or_else(invalid)?,
    ];
    let external = &result["request_metadata"]["semantic_env"]["external_compile_inputs"];
    let files = &manifest["files"];
    if result["command"] != json!(command)
        || producer["producer_action_id"]
            != format!("sha256:{}", text(&result["action_identity"]["digest"])?)
        || producer["source_generation"] != format!("sha256:{source}")
        || producer["schema"] != "kagiroi.mac_graphics.build_producer.v1"
        || producer["profile"] != selection.profile()
        || producer["build_inputs"] != selection.build_inputs()
        || !false_fields(
            producer,
            &[
                "actual_guest_started",
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
            ],
        )
        || external["applicable"] != true
        || external["valid"] != true
        || external["present"] != true
        || external["consumer"] != "xtask_kernel_build"
        || external["contract"] != "BuildFlightBrokerV1.ExternalCompileInputProjectionV1"
        || external["sha256"] != files["gtk_rootfs"]["sha256"]
        || external["byte_len"] != files["gtk_rootfs"]["identity"]["size"]
        || [
            ("kernel_elf", "kernel"),
            ("kernel_image", "raw_kernel"),
            ("spec_loader", "spec_loader"),
            ("gtk_rootfs", "gtk_rootfs"),
        ]
        .iter()
        .any(|(role, key)| producer[*key] != files[*role])
    {
        return Err(invalid());
    }
    Ok(())
}

pub struct Build {
    owner: Owner,
    producer: Asset,
    action: String,
}
impl Build {
    pub fn open(
        request: &Request<'_>,
        roots: &StateRoots,
        manifest: &Manifest,
        captured: &Captured,
        reader: &mut Reader,
        deadline: u64,
    ) -> io::Result<Self> {
        let (repo, source, selection) = (request.repo, request.source, request.selection);
        manifest.unchanged(deadline)?;
        captured.unchanged(deadline)?;
        if captured.bindings() != manifest.value()["files"]
            || manifest.value()["source_generation"] != format!("sha256:{source}")
            || manifest.value()["contract"] != selection.contract()
        {
            return Err(invalid());
        }
        let producer = reader.read(
            &manifest.build_root().join("build-producer.json"),
            64 << 10,
            true,
            deadline,
        )?;
        let m = manifest.value();
        let owner = Owner::open(repo, roots, &m["build_terminal"], source, reader, deadline)?;
        if producer.binding() != m["build_producer"] || owner.result_binding()? != m["build_result"]
        {
            return Err(invalid());
        }
        let p = producer.json()?;
        check_build(
            selection,
            source,
            manifest.build_root(),
            m,
            &p,
            &owner.result()?,
        )?;
        let action = text(&p["producer_action_id"])?.to_string();
        let build = Self {
            owner,
            producer,
            action,
        };
        build.check(deadline)?;
        Ok(build)
    }
    pub fn action(&self) -> &str {
        &self.action
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        self.producer.unchanged(deadline)?;
        self.owner.check(deadline)?;
        self.metadata_unchanged(deadline)
    }
    pub fn metadata_unchanged(&self, deadline: u64) -> io::Result<()> {
        self.owner.metadata_unchanged(deadline)?;
        if crate::hostproc::monotonic_ms() >= deadline || !self.producer.metadata_unchanged() {
            return Err(invalid());
        }
        Ok(())
    }
}

pub struct Xtask {
    owner: Owner,
    binary: Asset,
    stamp: Asset,
    profile: prebuilt::Profile,
    root: PathBuf,
    snapshot: String,
}
impl Xtask {
    pub fn open(
        repo: &Path,
        roots: &StateRoots,
        source: &str,
        profile: prebuilt::Profile,
        reader: &mut Reader,
        deadline: u64,
    ) -> io::Result<Self> {
        let binary = reader.read(&repo.join(profile.binary()), 512 << 20, false, deadline)?;
        let stamp = reader.read(
            &repo.join(format!("{}.kagiroi-build-receipt.json", profile.binary())),
            64 << 10,
            true,
            deadline,
        )?;
        let receipt = stamp.json()?;
        let relative = Path::new(text(&receipt["broker_terminal_path"])?);
        if relative.is_absolute() || data::normalized(relative)?.as_os_str() != relative.as_os_str()
        {
            return Err(invalid());
        }
        let terminal = reader.read(&repo.join(relative), 16 << 20, true, deadline)?;
        let owner = Owner::open(repo, roots, &terminal.binding(), source, reader, deadline)?;
        let mut command = vec!["cargo", "build"];
        if profile == prebuilt::Profile::Release {
            command.push("--release");
        }
        command.extend(["--package", "xtask", "--bin", "xtask"]);
        let result = owner.result()?;
        let binding = binary.binding();
        if receipt["schema"] != "kagiroi.build_flight_broker.prebuilt_xtask_producer.v1"
            || receipt["contract"] != "BuildFlightBrokerV1.PrebuiltXtaskProducerV1"
            || receipt["source_generation"] != format!("sha256:{source}")
            || receipt["binary_path"] != profile.binary()
            || receipt["binary_sha256"] != binary.digest()
            || receipt["binary_size"] != binding["identity"]["size"]
            || receipt["complete"] != true
            || result["command"] != json!(command)
            || receipt["child_receipt_digest"]
                != format!("sha256:{}", text(&result["child_receipt"]["digest"])?)
            || receipt["broker_terminal_digest"] != terminal.digest()
            || receipt["build_action_id"] != result["action_identity"]["digest"]
            || !false_fields(&receipt, &["acceptance_eligible", "release_proof"])
        {
            return Err(invalid());
        }
        let snapshot = prebuilt::snapshot(repo, terminal.path(), profile)?;
        let held = Self {
            owner,
            binary,
            stamp,
            profile,
            root: repo.into(),
            snapshot,
        };
        held.check(deadline)?;
        Ok(held)
    }
    pub fn projection_fields(&self) -> Value {
        json!({"xtask_path":self.profile.binary(),"xtask_sha256":self.binary.digest(),
            "xtask_size":self.binary.binding()["identity"]["size"],
            "producer_receipt_path":format!("{}.kagiroi-build-receipt.json",self.profile.binary()),"producer_receipt_digest":self.stamp.digest()})
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        self.owner.check(deadline)?;
        self.binary.unchanged(deadline)?;
        self.stamp.unchanged(deadline)?;
        if prebuilt::snapshot(&self.root, &self.owner.terminal().path, self.profile)?
            != self.snapshot
        {
            return Err(invalid());
        }
        self.owner.check(deadline)?;
        self.metadata_unchanged(deadline)
    }
    pub fn metadata_unchanged(&self, deadline: u64) -> io::Result<()> {
        self.owner.metadata_unchanged(deadline)?;
        if crate::hostproc::monotonic_ms() >= deadline
            || !self.binary.metadata_unchanged()
            || !self.stamp.metadata_unchanged()
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_guest::qemu_profile::tests::SELECTED;

    #[test]
    fn a_build_is_bound_to_its_command_source_inputs_and_products() {
        let source = "b".repeat(64);
        let root = Path::new("/fixture/out/review/products/build");
        let files: serde_json::Map<String, Value> =
            ["kernel_elf", "kernel_image", "spec_loader", "gtk_rootfs"]
                .into_iter()
                .map(|role| {
                    (
                        role.into(),
                        json!({"path":root.join(role),
                "sha256":format!("sha256:{}","c".repeat(64)),"identity":{"size":12}}),
                    )
                })
                .collect();
        let manifest = json!({"files":files});
        let producer = json!({"schema":"kagiroi.mac_graphics.build_producer.v1",
            "producer_action_id":format!("sha256:{}","a".repeat(64)),"source_generation":format!("sha256:{source}"),
            "profile":SELECTED.profile(),"build_inputs":SELECTED.build_inputs(),
            "kernel":files["kernel_elf"],"raw_kernel":files["kernel_image"],
            "spec_loader":files["spec_loader"],"gtk_rootfs":files["gtk_rootfs"],
            "actual_guest_started":false,"acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let external = json!({"applicable":true,"valid":true,"present":true,"consumer":"xtask_kernel_build",
            "contract":"BuildFlightBrokerV1.ExternalCompileInputProjectionV1","sha256":format!("sha256:{}","c".repeat(64)),"byte_len":12});
        let result = json!({"command":["cargo","run","--package","xtask","--","--arch","aarch64","dawn-virgl-shared","build",
                "--artifact-dir",root],"action_identity":{"digest":"a".repeat(64)},
            "request_metadata":{"semantic_env":{"external_compile_inputs":external}}});
        let check = |manifest: &Value, producer: &Value, result: &Value| {
            check_build(SELECTED, &source, root, manifest, producer, result)
        };
        check(&manifest, &producer, &result).unwrap();
        for (field, replacement) in [
            (
                "producer_action_id",
                json!(format!("sha256:{}", "e".repeat(64))),
            ),
            (
                "source_generation",
                json!(format!("sha256:{}", "e".repeat(64))),
            ),
            ("profile", Value::Null),
            ("build_inputs", json!([])),
            ("actual_guest_started", json!(true)),
            ("release_proof", json!(true)),
            ("direct_merge", json!(true)),
            ("raw_kernel", Value::Null),
        ] {
            let mut bad = producer.clone();
            bad[field] = replacement;
            assert!(check(&manifest, &bad, &result).is_err(), "{field}");
        }
        for field in [
            "applicable",
            "valid",
            "present",
            "consumer",
            "contract",
            "sha256",
            "byte_len",
        ] {
            let mut bad = result.clone();
            bad["request_metadata"]["semantic_env"]["external_compile_inputs"][field] = Value::Null;
            assert!(check(&manifest, &producer, &bad).is_err(), "{field}");
        }
        let mut bad = result.clone();
        bad["command"][0] = json!("/different/xtask");
        assert!(check(&manifest, &producer, &bad).is_err());
    }
}
