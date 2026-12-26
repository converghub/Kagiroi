//! The files of the boundary policy workload, exactly as its producer wrote
//! them: the Linux worker, the build inputs and the source archive.
use super::{Binding, asset::Asset, namespace::Transition};
use crate::protected_data as data;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, io, path::Path};

pub(super) struct Inputs {
    root: data::Directory,
    manifest: data::Blob,
    assets: Vec<Asset>,
    names: BTreeSet<String>,
}

fn file(
    workspace: &Path,
    root: &Path,
    value: &Value,
    name: &str,
    maximum: u64,
    mode: u32,
    payload: bool,
) -> io::Result<(Asset, Vec<u8>)> {
    if !data::keys(value, &["path", "sha256", "bytes"])
        || value["path"] != name
        || !data::digest(&value["sha256"])
        || value["bytes"].as_u64().is_none()
    {
        return Err(data::invalid(
            "containerization_workload_file_binding_invalid",
        ));
    }
    let (asset, bytes) = Asset::open(
        workspace,
        &root.join(name),
        maximum,
        Some(mode),
        mode == 0o500,
        payload,
    )?;
    if value["sha256"] != asset.digest() || value["bytes"] != asset.size() {
        return Err(data::invalid("containerization_workload_file_changed"));
    }
    Ok((asset, bytes))
}

impl Inputs {
    pub(super) fn open(binding: &Binding) -> io::Result<Self> {
        let root = data::Directory::private(binding.destination.parent().unwrap())?;
        let manifest = data::Blob::read(&root.path.join("manifest.json"), 64 << 10, Some(0o400))?;
        let value = manifest.json()?;
        if !data::keys(
            &value,
            &[
                "schema",
                "role",
                "source_generation",
                "producer_action_id",
                "git_commit",
                "source_root",
                "worker",
                "build_inputs",
                "source_archive",
                "checker_source_sha256",
                "operation",
                "timeout_secs",
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
            ],
        ) || value["schema"] != "kagiroi.boundary_policy.workload_input.v1"
            || value["role"] != "diagnostic_build_provenance"
            || value["source_generation"] != format!("sha256:{}", binding.source_generation)
            || value["producer_action_id"] != format!("sha256:{}", binding.action_id)
            || value["source_root"] != json!(binding.workspace)
            || value["operation"] != "check boundary-policy"
            || value["timeout_secs"] != 300
            || !value["git_commit"].as_str().is_some_and(|v| {
                v.len() == 40
                    && v.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            || ["acceptance_eligible", "release_proof", "direct_merge"]
                .iter()
                .any(|k| value[k] != false)
        {
            return Err(data::invalid("boundary_policy_workload_manifest_invalid"));
        }
        let checker = crate::boundary_checker_sources::from_root(&binding.workspace)?;
        if value["checker_source_sha256"] != checker {
            return Err(data::invalid("boundary_policy_checker_source_changed"));
        }
        let mut assets = Vec::new();
        let mut names: BTreeSet<String> = ["manifest.json", "producer.json"]
            .into_iter()
            .map(String::from)
            .collect();
        for (key, name, maximum, mode, payload) in [
            ("worker", "worker", 64 << 20, 0o500, true),
            ("build_inputs", "build-inputs.json", 32 << 20, 0o400, true),
            ("source_archive", "source.tar", 1 << 30, 0o400, false),
        ] {
            let (asset, bytes) = file(
                &binding.workspace,
                &root.path,
                &value[key],
                name,
                maximum,
                mode,
                payload,
            )?;
            if key == "worker" {
                worker_elf(&bytes)?;
            }
            if key == "build_inputs" {
                let inputs = data::unique_json(&bytes)?;
                if inputs["schema"] != "kagiroi.boundary_policy.build_inputs.v1"
                    || inputs["source_root"] != json!(binding.workspace)
                    || inputs["source_generation"] != binding.source_generation
                    || ["acceptance_eligible", "release_proof", "direct_merge"]
                        .iter()
                        .any(|k| inputs[k] != false)
                {
                    return Err(data::invalid("boundary_policy_build_input_binding_invalid"));
                }
            }
            names.insert(name.into());
            assets.push(asset);
        }
        let result = Self {
            root,
            manifest,
            assets,
            names,
        };
        result.verify()?;
        Ok(result)
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        self.verify_namespace()?;
        for asset in &self.assets {
            asset.verify()?;
        }
        self.verify_namespace()
    }

    fn verify_namespace(&self) -> io::Result<()> {
        if !self.root.unchanged() || !self.manifest.unchanged() {
            return Err(data::invalid("containerization_workload_inputs_changed"));
        }
        for entry in fs::read_dir(&self.root.path)? {
            let name = entry?.file_name();
            if !name.to_str().is_some_and(|name| self.names.contains(name)) {
                return Err(data::invalid("containerization_workload_unknown_input"));
            }
        }
        if !self.root.unchanged() || !self.manifest.unchanged() {
            return Err(data::invalid("containerization_workload_inputs_changed"));
        }
        Ok(())
    }

    pub(super) fn manifest_digest(&self) -> &str {
        &self.manifest.digest
    }

    pub(super) fn check_transition(&self, transition: &Transition) -> io::Result<()> {
        self.verify_namespace()?;
        if !self
            .assets
            .iter()
            .any(|asset| asset.covers_transition(transition))
        {
            return Err(data::invalid(
                "containerization_workload_transition_scope_invalid",
            ));
        }
        for asset in &self.assets {
            asset.check_transition(transition)?;
        }
        self.verify_namespace()
    }

    pub(super) fn retain_transition(&self, transition: &Transition) {
        for asset in &self.assets {
            asset.retain_transition(transition);
        }
    }

    pub(super) fn reference(&self) -> Value {
        json!({"root":self.root.path,"manifest":{"path":self.manifest.path,"digest":self.manifest.digest},"assets":self.assets.iter().map(Asset::reference).collect::<Vec<_>>()})
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> io::Result<u16> {
    Ok(u16::from_le_bytes(
        bytes
            .get(offset..offset + 2)
            .ok_or_else(|| data::invalid("containerization_workload_binary_short"))?
            .try_into()
            .unwrap(),
    ))
}
fn u32_at(bytes: &[u8], offset: usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        bytes
            .get(offset..offset + 4)
            .ok_or_else(|| data::invalid("containerization_workload_binary_short"))?
            .try_into()
            .unwrap(),
    ))
}
fn u64_at(bytes: &[u8], offset: usize) -> io::Result<u64> {
    Ok(u64::from_le_bytes(
        bytes
            .get(offset..offset + 8)
            .ok_or_else(|| data::invalid("containerization_workload_binary_short"))?
            .try_into()
            .unwrap(),
    ))
}

fn worker_elf(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() < 64 || &bytes[..7] != b"\x7fELF\x02\x01\x01" {
        return Err(data::invalid(
            "containerization_workload_worker_elf_invalid",
        ));
    }
    let entry = u64_at(bytes, 24)?;
    let phoff = u64_at(bytes, 32)?;
    let phsize = u16_at(bytes, 54)?;
    let phnum = u16_at(bytes, 56)?;
    if u16_at(bytes, 16)? != 2
        || u16_at(bytes, 18)? != 183
        || entry == 0
        || phsize != 56
        || !(1..=64).contains(&phnum)
        || phoff
            .checked_add(u64::from(phsize) * u64::from(phnum))
            .is_none_or(|v| v > bytes.len() as u64)
    {
        return Err(data::invalid(
            "containerization_workload_worker_elf_shape_invalid",
        ));
    }
    let mut executable_entry = false;
    for index in 0..phnum {
        let at = (phoff + u64::from(index) * u64::from(phsize)) as usize;
        let kind = u32_at(bytes, at)?;
        let flags = u32_at(bytes, at + 4)?;
        let offset = u64_at(bytes, at + 8)?;
        let va = u64_at(bytes, at + 16)?;
        let filesz = u64_at(bytes, at + 32)?;
        let memsz = u64_at(bytes, at + 40)?;
        if kind == 3
            || kind == 1
                && (flags & 3 == 3
                    || filesz > memsz
                    || offset
                        .checked_add(filesz)
                        .is_none_or(|v| v > bytes.len() as u64))
        {
            return Err(data::invalid(
                "containerization_workload_worker_dynamic_or_invalid_load",
            ));
        }
        if kind == 1
            && flags & 1 != 0
            && va <= entry
            && va.checked_add(filesz).is_some_and(|end| entry < end)
        {
            executable_entry = true;
        }
    }
    if !executable_entry {
        return Err(data::invalid(
            "containerization_workload_worker_entry_not_executable",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "workload/tests.rs"]
mod tests;
