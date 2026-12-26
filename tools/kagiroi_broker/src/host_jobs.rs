//! Actual native Cargo jobs inputs, frozen before action/prejoin identity.
use crate::{
    envscan::{self, Env},
    protected_data as data,
};
use kagiroi_host_admission::cargo_jobs as jobs;
use serde_json::{Value, json};
use std::os::unix::ffi::OsStrExt;
use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

pub(crate) struct Plan {
    bytes: u64,
    effective: u64,
    jobs_env: Option<Vec<u8>>,
    files: Vec<data::Blob>,
    absent: BTreeSet<PathBuf>,
    semantic: Value,
}
impl Plan {
    pub(crate) fn semantic(&self) -> &Value {
        &self.semantic
    }
    pub(crate) fn unchanged(&self) -> bool {
        self.files.iter().all(data::Blob::unchanged)
            && self.absent.iter().all(|p| {
                fs::symlink_metadata(p).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            })
    }
    pub(crate) fn grant_matches(&self, bytes: u64, env: &Env) -> bool {
        bytes == self.bytes
            && self.unchanged()
            && self.effective > 0
            && envscan::lookup(env, "CARGO_BUILD_JOBS") == self.jobs_env.as_deref()
    }
}

/// The same Cargo config/cache root that native Cargo resolves for the producer.
fn cargo_home(env: &Env) -> io::Result<PathBuf> {
    let cargo_home = match envscan::lookup(env, "CARGO_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(std::ffi::OsStr::from_bytes(value)),
        _ => PathBuf::from(std::ffi::OsStr::from_bytes(
            envscan::lookup(env, "HOME")
                .ok_or_else(|| data::invalid("host_admission_cargo_home_unknown"))?,
        ))
        .join(".cargo"),
    };
    if !cargo_home.is_absolute() {
        return Err(data::invalid("host_admission_cargo_home_not_absolute"));
    }
    Ok(cargo_home)
}

/// The prebuilt owner does not have a Cargo parent to supply this variable.
/// Project the resolved root before computing either the action or the child env.
pub(crate) fn project_cargo_home(env: &mut Env) -> io::Result<()> {
    let path = cargo_home(env)?;
    env.retain(|(key, _)| key != b"CARGO_HOME");
    env.push((b"CARGO_HOME".to_vec(), path.as_os_str().as_bytes().to_vec()));
    Ok(())
}

pub(crate) fn prepare(
    repo: &Path,
    command: &[Vec<u8>],
    env: &mut Env,
    bytes: u64,
) -> io::Result<Option<Plan>> {
    if command
        .first()
        .is_none_or(|p| crate::command::basename(p) != b"cargo")
    {
        return Ok(None);
    }
    let args = command
        .iter()
        .skip(1)
        .map(|a| {
            std::str::from_utf8(a).map_err(|_| data::invalid("host_admission_cargo_argv_not_utf8"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let cargo_home = cargo_home(env)?;
    let files = RefCell::new(Vec::<data::Blob>::new());
    let absent = RefCell::new(BTreeSet::<PathBuf>::new());
    let visibility_error = RefCell::new(None);
    let visible = |path: &Path| match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => true,
        Ok(_) => {
            *visibility_error.borrow_mut() = Some("host_admission_cargo_config_kind_invalid");
            false
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            absent.borrow_mut().insert(path.into());
            false
        }
        Err(_) => {
            *visibility_error.borrow_mut() = Some("host_admission_cargo_config_visibility_unknown");
            false
        }
    };
    let read = |path: &Path| {
        let blob = data::Blob::read(path, jobs::CONFIG_MAX_BYTES, None)
            .map_err(|_| jobs::JobsError("host_admission_cargo_config_unreadable".into()))?;
        let bytes = blob.bytes.clone();
        files.borrow_mut().push(blob);
        Ok(bytes)
    };
    let parallelism = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
    let job_env = envscan::lookup(env, "CARGO_BUILD_JOBS")
        .map(std::str::from_utf8)
        .transpose()
        .map_err(|_| data::invalid("host_admission_cargo_jobs_not_utf8"))?;
    let settings = jobs::jobs_settings(
        &args,
        &jobs::JobsLookup {
            cwd: repo,
            cargo_home: &cargo_home,
            parallelism,
            visible: &visible,
            read_file: &read,
            cargo_build_jobs: job_env,
        },
    )
    .map_err(|e| data::invalid(&e.to_string()))?;
    if let Some(error) = *visibility_error.borrow() {
        return Err(data::invalid(error));
    }
    let decision = jobs::constrained_jobs(&settings, bytes, parallelism)
        .map_err(|e| data::invalid(&e.to_string()))?;
    if let Some(jobs) = decision.jobs_env {
        env.retain(|(k, _)| k != b"CARGO_BUILD_JOBS");
        env.push((b"CARGO_BUILD_JOBS".to_vec(), jobs.to_string().into_bytes()));
    }
    let files = files.into_inner();
    let absent = absent.into_inner();
    let logical_path = |path: &Path| {
        path.strip_prefix(repo)
            .map(|p| format!("checkout/{}", p.display()))
            .unwrap_or_else(|_| path.to_string_lossy().into_owned())
    };
    let mut inputs: Vec<_> = files
        .iter()
        .map(|b| json!({"path":logical_path(&b.path),"digest":b.digest}))
        .collect();
    // Absent ancestor candidates are launch guards, not semantic inputs:
    // two independent checkouts have different nonexistent ancestor paths.
    // Their appearance invalidates this Plan before spawn. A later Plan
    // includes the newly present file (and its digest) in the key below.
    // Existing external configs keep their absolute path: their relative
    // values can resolve differently and are not proven interchangeable.
    inputs.sort_by_key(Value::to_string);
    let semantic = json!({"schema":"kagiroi.host_ram.cargo_jobs.v2","budget_bytes":bytes,
        "effective_jobs":decision.effective,"allowed_jobs":decision.allowed,"config_inputs":inputs,
        "compiler_jobs_only":true,"test_threads_limited":false});
    let jobs_env = envscan::lookup(env, "CARGO_BUILD_JOBS").map(<[u8]>::to_vec);
    let plan = Plan {
        bytes,
        effective: decision.effective,
        jobs_env,
        files,
        absent,
        semantic,
    };
    if !plan.unchanged() {
        return Err(data::invalid("host_admission_cargo_config_changed"));
    }
    Ok(Some(plan))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command() -> Vec<Vec<u8>> {
        ["cargo", "build", "--package", "xtask", "--bin", "xtask"]
            .map(|s| s.as_bytes().to_vec())
            .into()
    }

    fn environment(home: &Path) -> Env {
        vec![
            (b"HOME".to_vec(), home.as_os_str().as_bytes().to_vec()),
            (b"CARGO_BUILD_JOBS".to_vec(), b"2".to_vec()),
        ]
    }

    #[test]
    fn projected_prebuilt_cargo_home_uses_the_same_root_as_native_cargo() {
        for (explicit, expected) in [
            (None, "/user/.cargo"),
            (Some(""), "/user/.cargo"),
            (Some("/pinned/registry"), "/pinned/registry"),
        ] {
            let mut env = vec![(b"HOME".to_vec(), b"/user".to_vec())];
            if let Some(value) = explicit {
                env.push((b"CARGO_HOME".to_vec(), value.as_bytes().to_vec()));
            }
            let producer = cargo_home(&env).unwrap();
            project_cargo_home(&mut env).unwrap();
            assert_eq!(producer, Path::new(expected));
            assert_eq!(
                envscan::lookup(&env, "CARGO_HOME"),
                Some(expected.as_bytes())
            );
            assert_eq!(
                env.iter().filter(|(key, _)| key == b"CARGO_HOME").count(),
                1
            );
        }
        for mut invalid in [
            Vec::new(),
            vec![(b"CARGO_HOME".to_vec(), b"relative".to_vec())],
        ] {
            assert!(project_cargo_home(&mut invalid).is_err());
        }
    }

    #[test]
    fn equivalent_jobs_at_independent_checkouts_have_the_same_semantic_key() {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().canonicalize().unwrap();
        let home = parent.join("home");
        fs::create_dir(&home).unwrap();
        let mut records = Vec::new();
        for name in ["first", "second/deeper"] {
            let checkout = parent.join(name).join("checkout");
            fs::create_dir_all(checkout.join(".cargo")).unwrap();
            fs::write(checkout.join(".cargo/config.toml"), "[build]\njobs = 2\n").unwrap();
            let plan = prepare(&checkout, &command(), &mut environment(&home), 4 << 30)
                .unwrap()
                .unwrap();
            assert!(plan.unchanged());
            records.push(plan.semantic().clone());
        }
        assert_eq!(records[0], records[1]);
    }

    #[test]
    fn an_absent_ancestor_config_appearing_invalidates_the_launch_guard_and_future_key() {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().canonicalize().unwrap();
        let checkout = parent.join("checkout");
        let home = parent.join("home");
        fs::create_dir(&checkout).unwrap();
        fs::create_dir(&home).unwrap();
        let before = prepare(&checkout, &command(), &mut environment(&home), 4 << 30)
            .unwrap()
            .unwrap();
        fs::create_dir(parent.join(".cargo")).unwrap();
        fs::write(parent.join(".cargo/config.toml"), "[build]\njobs = 2\n").unwrap();
        assert!(!before.unchanged());
        let after = prepare(&checkout, &command(), &mut environment(&home), 4 << 30)
            .unwrap()
            .unwrap();
        assert_ne!(before.semantic(), after.semantic());
    }

    #[test]
    fn effective_jobs_and_present_config_content_remain_in_the_semantic_key() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().canonicalize().unwrap();
        let root = path.as_path();
        fs::create_dir(root.join(".cargo")).unwrap();
        let path = root.join(".cargo/config.toml");
        fs::write(&path, "[build]\njobs = 2\n").unwrap();
        let first = prepare(root, &command(), &mut environment(root), 4 << 30)
            .unwrap()
            .unwrap();
        let mut env = environment(root);
        env[1].1 = b"1".to_vec();
        let jobs = prepare(root, &command(), &mut env, 4 << 30)
            .unwrap()
            .unwrap();
        assert_ne!(first.semantic(), jobs.semantic());
        fs::write(&path, "[build]\njobs = 1\n").unwrap();
        assert!(!first.unchanged());
        let changed = prepare(root, &command(), &mut environment(root), 4 << 30)
            .unwrap()
            .unwrap();
        assert_ne!(first.semantic(), changed.semantic());
    }
}
