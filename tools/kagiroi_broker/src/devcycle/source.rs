//! Dirty path state and the existing five-file generation preparation edge.

use super::data::{self, Identity};
use crate::{docgen, fsio, gitio::Git};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{self, Read},
    path::{Component, Path},
};

fn path_state(path: &Path) -> io::Result<Value> {
    let before = match fs::symlink_metadata(path) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(json!({"type":"missing"})),
        Err(e) => return Err(e),
    };
    let identity = Identity::from(&before);
    let value = if before.file_type().is_symlink() {
        json!({"type":"symlink","target_sha256":fsio::sha256_hex(fs::read_link(path)?.as_os_str().as_bytes())})
    } else if !before.is_file() {
        json!({"type":"special","mode":before.mode() & libc::S_IFMT as u32})
    } else {
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        if Identity::from(&file.metadata()?) != identity {
            return Err(data::invalid("development_source_changed_before_open"));
        }
        let mut hash = Sha256::new();
        let mut buffer = vec![0u8; 1 << 20];
        let mut count = 0u64;
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            count += n as u64;
        }
        if count != before.size() || Identity::from(&file.metadata()?) != identity {
            return Err(data::invalid("development_source_changed_during_read"));
        }
        json!({"type":"file","size":count,"sha256":hex::encode(hash.finalize()),"mode":before.mode() & 0o7777})
    };
    if !identity.unchanged(path) {
        return Err(data::invalid("development_source_path_changed"));
    }
    Ok(value)
}
pub fn capture(git: &Git, root: &Path) -> io::Result<Value> {
    let mut paths = BTreeSet::new();
    for args in [
        &["diff", "--name-only", "-z", "HEAD", "--"][..],
        &["ls-files", "--others", "--exclude-standard", "-z"][..],
    ] {
        let bytes = git
            .stdout(root, args)
            .ok_or_else(|| data::invalid("development_dirty_paths_query_failed"))?;
        for raw in bytes.split(|v| *v == 0).filter(|v| !v.is_empty()) {
            let name = std::str::from_utf8(raw)
                .map_err(|_| data::invalid("development_source_path_not_utf8"))?;
            let path = Path::new(name);
            if path.is_absolute()
                || path
                    .components()
                    .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
            {
                return Err(data::invalid("development_source_path_not_relative"));
            }
            paths.insert(name.to_string());
        }
    }
    let mut values = BTreeMap::new();
    for path in paths {
        values.insert(path.clone(), path_state(&root.join(path))?);
    }
    Ok(json!({"schema":"kagiroi.build_source_path_state.v1","paths":values}))
}

pub fn generated_transition(
    root: &Path,
    preparation: &Value,
    before: &Value,
    after: &Value,
    pre_generation: &str,
    post_generation: &str,
) -> io::Result<()> {
    if preparation["schema"] != "kagiroi.autogenesis.generation_preparation.v1"
        || preparation["acceptance_eligible"] != true
        || preparation["release_proof"] != false
        || preparation["authorized_generation_transition"] != true
        || preparation["generated_paths_were_clean_before_write"] != true
        || preparation["pre_source_generation"] != format!("sha256:{pre_generation}")
        || preparation["post_source_generation"] != format!("sha256:{post_generation}")
        || before["schema"] != "kagiroi.build_source_path_state.v1"
        || after["schema"] != "kagiroi.build_source_path_state.v1"
    {
        return Err(data::invalid("development_generation_preparation_invalid"));
    }
    let before = before["paths"]
        .as_object()
        .ok_or_else(|| data::invalid("development_pre_state_invalid"))?;
    let after = after["paths"]
        .as_object()
        .ok_or_else(|| data::invalid("development_post_state_invalid"))?;
    if docgen::OUTPUTS
        .iter()
        .any(|path| before.contains_key(*path))
    {
        return Err(data::invalid("development_generated_preimage_not_clean"));
    }
    let paths: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    let changed: Vec<_> = paths
        .into_iter()
        .filter(|p| before.get(*p) != after.get(*p))
        .collect();
    if changed.is_empty()
        || changed
            .iter()
            .any(|p| !docgen::OUTPUTS.contains(&p.as_str()))
    {
        return Err(data::invalid("development_source_delta_not_authorized"));
    }
    let outputs = preparation["outputs"]
        .as_array()
        .ok_or_else(|| data::invalid("development_outputs_missing"))?;
    let mut observed = BTreeSet::new();
    for item in outputs {
        let path = item["path"]
            .as_str()
            .ok_or_else(|| data::invalid("development_output_path_invalid"))?;
        if !docgen::OUTPUTS.contains(&path)
            || !observed.insert(path)
            || item["exists"] != true
            || !data::digest(&item["digest"])
        {
            return Err(data::invalid("development_output_roster_invalid"));
        }
        let value = path_state(&root.join(path))?;
        if value["type"] != "file"
            || item["digest"] != format!("sha256:{}", value["sha256"].as_str().unwrap_or(""))
        {
            return Err(data::invalid("development_output_digest_changed"));
        }
    }
    if observed.len() != docgen::OUTPUTS.len() {
        return Err(data::invalid("development_outputs_incomplete"));
    }
    Ok(())
}
