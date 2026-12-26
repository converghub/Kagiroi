//! Cargo build.jobs parsing shared by Task, direct gates and broker producers.
//!
//! Extracted from task_runtime::cargo_domain without interpreting test-binary
//! threads as Cargo jobs. Paths and actual child environment are explicit
//! observations supplied by the caller; no ambient I/O occurs in this module.
//! The callbacks must preserve their caller's bounded stable input validation.
use serde_json::json;
use std::path::{Path, PathBuf};

pub const PER_JOB_MEMORY_BYTES: u64 = 2 << 30;
pub const CONFIG_MAX_BYTES: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobsError(pub String);
impl std::fmt::Display for JobsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for JobsError {}
fn rejected(reason: impl Into<String>) -> JobsError {
    JobsError(reason.into())
}

/// Estimate of compile jobs the grant holds; not an OS memory quota.
/// A sub-job budget is refused before start, never rounded up to one job.
pub fn granted_jobs(bytes: u64, parallelism: u64) -> Result<u64, JobsError> {
    if parallelism == 0 {
        return Err(rejected("cargo_parallelism_zero"));
    }
    let allowed = parallelism.min(bytes / PER_JOB_MEMORY_BYTES);
    if allowed == 0 {
        return Err(rejected("cargo_ram_grant_cannot_hold_one_job"));
    }
    Ok(allowed)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobsDecision {
    pub allowed: u64,
    pub effective: u64,
    pub effective_source: String,
    /// Insert this only if Cargo has no higher-priority setting.
    pub jobs_env: Option<u64>,
}

pub fn constrained_jobs(
    settings: &[JobsSetting],
    bytes: u64,
    parallelism: u64,
) -> Result<JobsDecision, JobsError> {
    let allowed = granted_jobs(bytes, parallelism)?;
    if let Some(setting) = settings.first() {
        if setting.jobs == 0 {
            return Err(rejected("cargo_jobs_zero"));
        }
        if setting.jobs > allowed {
            return Err(rejected(format!(
                "cargo_jobs_exceed_ram_grant:requested={}:allowed={allowed}:source={}",
                setting.jobs, setting.source
            )));
        }
        Ok(JobsDecision {
            allowed,
            effective: setting.jobs,
            effective_source: setting.source.clone(),
            jobs_env: None,
        })
    } else {
        Ok(JobsDecision {
            allowed,
            effective: allowed,
            effective_source: "env:CARGO_BUILD_JOBS:ram_grant".into(),
            jobs_env: Some(allowed),
        })
    }
}

/// One setting of Cargo's `build.jobs` that applies to a run, and the count it
/// resolves to on this host (Cargo's rules: `default` and no setting are the
/// host's parallelism, a negative value is that plus the value, at least 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobsSetting {
    /// `argv:--jobs`, `argv:--config:<arg>`, `argv:--config-file:<path>` or
    /// `file:<path>`.
    pub source: String,
    /// The value as written.
    pub raw: String,
    pub jobs: u64,
}

impl JobsSetting {
    pub fn record(&self) -> serde_json::Value {
        json!({"source": self.source, "raw": self.raw, "jobs": self.jobs})
    }
}

/// What Cargo makes of a `build.jobs` value. Zero, a value that is neither an
/// integer nor `default`, or one out of range is refused (Cargo refuses them too).
fn resolve_jobs(value: &toml::Value, parallelism: u64) -> Result<(String, u64), JobsError> {
    let invalid = || rejected("cargo_jobs_not_a_count");
    match value {
        toml::Value::String(text) if text == "default" => Ok((text.clone(), parallelism)),
        toml::Value::Integer(jobs) => {
            let jobs = i32::try_from(*jobs).map_err(|_| invalid())?;
            let resolved = match jobs {
                0 => return Err(rejected("cargo_jobs_zero")),
                jobs if jobs < 0 => {
                    (i64::try_from(parallelism).unwrap_or(i64::MAX) + i64::from(jobs)).max(1) as u64
                }
                jobs => jobs as u64,
            };
            Ok((jobs.to_string(), resolved))
        }
        _ => Err(invalid()),
    }
}

/// A `-j`/`--jobs` value as Cargo's argument parser reads it: an integer, or
/// else a string (of which only `default` is valid).
fn argv_jobs(raw: &str, parallelism: u64) -> Result<(String, u64), JobsError> {
    let value = match raw.parse::<i64>() {
        Ok(jobs) => toml::Value::Integer(jobs),
        Err(_) => toml::Value::String(raw.to_string()),
    };
    resolve_jobs(&value, parallelism)
}

/// `build.jobs` in a TOML table, if it sets it.
fn table_jobs(table: &toml::Table, parallelism: u64) -> Result<Option<(String, u64)>, JobsError> {
    // Includes (`-Zconfig-include`) are not followed here: refused, not guessed.
    if table.contains_key("include") {
        return Err(rejected("cargo_config_include_not_supported"));
    }
    match table.get("build").map(|build| build.get("jobs")) {
        None | Some(None) => Ok(None),
        Some(Some(value)) => resolve_jobs(value, parallelism).map(Some),
    }
}

/// Where a run's Cargo looks for `build.jobs`, and what it can see.
pub struct JobsLookup<'a> {
    /// The child's cwd (Cargo's config walk starts here, not at the manifest).
    pub cwd: &'a Path,
    /// `CARGO_HOME` in the child's environment.
    pub cargo_home: &'a Path,
    /// The caller's view of a readable regular file. The caller retains its
    /// own sandbox/source/identity checks; this module does not inspect paths.
    pub visible: &'a dyn Fn(&Path) -> bool,
    /// A bounded stable read supplied by the caller. A visible file that
    /// cannot be read is an error, never an implicit empty configuration.
    pub read_file: &'a dyn Fn(&Path) -> Result<Vec<u8>, JobsError>,
    pub parallelism: u64,
    /// The value actually passed to Cargo, not an ambient environment probe.
    /// An isolated environment that removes it supplies None.
    pub cargo_build_jobs: Option<&'a str>,
}

impl JobsLookup<'_> {
    fn visible(&self, path: &Path) -> bool {
        (self.visible)(path)
    }

    /// The config file Cargo reads in `dir` (`config` before `config.toml`).
    fn config_in(&self, dir: &Path) -> Option<PathBuf> {
        ["config", "config.toml"]
            .iter()
            .map(|name| dir.join(name))
            .find(|path| self.visible(path))
    }

    fn file_jobs(&self, path: &Path) -> Result<Option<(String, u64)>, JobsError> {
        let bytes = (self.read_file)(path)?;
        if bytes.len() > CONFIG_MAX_BYTES {
            return Err(rejected("cargo_config_unreadable"));
        }
        let table: toml::Table = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| toml::from_str(text).ok())
            .ok_or_else(|| rejected("cargo_config_unreadable"))?;
        table_jobs(&table, self.parallelism)
    }
}

/// The short options of Cargo's build commands (and its global ones) that
/// take a value: `-j <N>`, `-p <SPEC>`, `-F <FEATURES>`, `-Z <FLAG>`,
/// `-C <DIR>`.
const CARGO_SHORT_WITH_VALUE: &[char] = &['j', 'p', 'F', 'Z', 'C'];
/// The short flags of Cargo's build commands that take none: `-q`, `-v`,
/// `-r`, `-h`, `-V`.
const CARGO_SHORT_FLAGS: &[char] = &['q', 'v', 'r', 'h', 'V'];

/// The `-j` value of one argument of short options, read as Cargo's argument
/// parser (clap) reads a cluster: flags without a value may be combined
/// (`-qv`); the first option that takes a value ends the cluster and takes
/// the rest of it (`-qj64`, `-pjfoo` is the package `jfoo`), less one `=`
/// (`-j=4`), or else the next argument (`-qj 64`). `Ok(None)`: no `-j`;
/// `Ok(Some(Some(raw)))`: `-j` with an attached value; `Ok(Some(None))`: `-j`
/// whose value is the next argument. A short option that is not one of
/// Cargo's build options is refused before start
/// (`cargo_short_option_unsupported`) rather than guessed at.
fn short_cluster_jobs(cluster: &str) -> Result<Option<Option<String>>, JobsError> {
    for (at, option) in cluster.char_indices() {
        if CARGO_SHORT_FLAGS.contains(&option) {
            continue;
        }
        // A managed caller has already fixed the source and config cwd.
        // Cargo's -C (including clusters) would change that input scope.
        if option == 'C' {
            return Err(rejected("cargo_cwd_override_not_supported"));
        }
        if !CARGO_SHORT_WITH_VALUE.contains(&option) {
            return Err(rejected("cargo_short_option_unsupported"));
        }
        let rest = &cluster[at + option.len_utf8()..];
        let value = rest.strip_prefix('=').unwrap_or(rest);
        return Ok(match (option, value.is_empty()) {
            ('j', true) => Some(None),
            ('j', false) => Some(Some(value.to_string())),
            _ => None,
        });
    }
    Ok(None)
}

/// Every setting of `build.jobs` the run's Cargo reads, highest precedence
/// first (Cargo's order): `-j/--jobs` on the argv (alone or in a cluster of
/// short options, [`short_cluster_jobs`]), then `--config` arguments
/// (a later one over an earlier one; a path the child can read is a file,
/// anything else a `KEY=VALUE` TOML expression), then config files from the
/// cwd up to the root (deeper over shallower), then `$CARGO_HOME`'s. The first
/// one is what Cargo uses; with none it uses the host's parallelism.
/// The explicit `cargo_build_jobs` input is between `--config` and files.
/// Callers with a closed environment supply None. This parser never reads
/// ambient process environment. Test-binary arguments after `--` are not Cargo's.
pub fn jobs_settings(
    cargo_args: &[&str],
    lookup: &JobsLookup<'_>,
) -> Result<Vec<JobsSetting>, JobsError> {
    if lookup.parallelism == 0 {
        return Err(rejected("cargo_parallelism_zero"));
    }
    let mut jobs_arg: Option<JobsSetting> = None;
    let mut configs: Vec<JobsSetting> = Vec::new();
    let mut args = cargo_args.iter().take_while(|arg| **arg != "--");
    while let Some(arg) = args.next() {
        let jobs = if *arg == "--jobs" {
            Some(args.next().copied().unwrap_or("").to_string())
        } else if let Some(value) = arg.strip_prefix("--jobs=") {
            Some(value.to_string())
        } else if let Some(cluster) = arg
            .strip_prefix('-')
            .filter(|rest| !rest.is_empty() && !rest.starts_with('-'))
        {
            // Another option's value in the next argument (`-p xtask`) is
            // never read as an option: it does not start with `-` in any
            // argv Cargo accepts.
            match short_cluster_jobs(cluster)? {
                Some(Some(value)) => Some(value),
                Some(None) => Some(args.next().copied().unwrap_or("").to_string()),
                None => None,
            }
        } else {
            None
        };
        if let Some(raw) = jobs {
            let (raw, jobs) = argv_jobs(&raw, lookup.parallelism)?;
            let setting = JobsSetting {
                source: "argv:--jobs".into(),
                raw,
                jobs,
            };
            if jobs_arg.replace(setting).is_some() {
                return Err(rejected("cargo_jobs_given_twice"));
            }
            continue;
        }
        let config = if *arg == "--config" {
            Some(
                args.next()
                    .copied()
                    .ok_or_else(|| rejected("cargo_config_value_missing"))?,
            )
        } else {
            arg.strip_prefix("--config=")
        };
        let Some(config) = config else {
            continue;
        };
        let path = lookup.cwd.join(config);
        let found = if !config.is_empty() && lookup.visible(&path) {
            lookup
                .file_jobs(&path)?
                .map(|(raw, jobs)| (format!("argv:--config-file:{}", path.display()), raw, jobs))
        } else {
            let table: toml::Table =
                toml::from_str(config).map_err(|_| rejected("cargo_config_value_unreadable"))?;
            table_jobs(&table, lookup.parallelism)?
                .map(|(raw, jobs)| (format!("argv:--config:{config}"), raw, jobs))
        };
        if let Some((source, raw, jobs)) = found {
            configs.push(JobsSetting { source, raw, jobs });
        }
    }
    let mut settings: Vec<JobsSetting> = jobs_arg.into_iter().collect();
    settings.extend(configs.into_iter().rev());
    if let Some(raw) = lookup.cargo_build_jobs {
        let (raw, jobs) = argv_jobs(raw, lookup.parallelism)?;
        settings.push(JobsSetting {
            source: "env:CARGO_BUILD_JOBS".into(),
            raw,
            jobs,
        });
    }
    let mut seen = Vec::new();
    for dir in lookup.cwd.ancestors() {
        if let Some(path) = lookup.config_in(&dir.join(".cargo")) {
            seen.push(path);
        }
    }
    if let Some(path) = lookup.config_in(lookup.cargo_home) {
        if !seen.contains(&path) {
            seen.push(path);
        }
    }
    for path in seen {
        if let Some((raw, jobs)) = lookup.file_jobs(&path)? {
            settings.push(JobsSetting {
                source: format!("file:{}", path.display()),
                raw,
                jobs,
            });
        }
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn settings(args: &[&str], env: Option<&str>) -> Result<Vec<JobsSetting>, JobsError> {
        jobs_settings(
            args,
            &JobsLookup {
                cwd: Path::new("/nonexistent/kagiroi-jobs"),
                cargo_home: Path::new("/nonexistent/kagiroi-jobs-home"),
                visible: &|_| false,
                read_file: &|_| Err(JobsError("unexpected_config_read".into())),
                parallelism: 16,
                cargo_build_jobs: env,
            },
        )
    }

    #[test]
    fn argv_jobs_keep_the_existing_cargo_forms_and_precedence() {
        let granted = |args: &[&str]| constrained_jobs(&settings(args, None)?, 8 << 30, 16);
        let ordinary = granted(&["test", "--package", "xtask"]).unwrap();
        assert_eq!(ordinary.allowed, 4);
        assert_eq!(ordinary.effective, 4);
        assert_eq!(ordinary.jobs_env, Some(4));
        assert_eq!(ordinary.effective_source, "env:CARGO_BUILD_JOBS:ram_grant");
        for (small, source) in [
            (&["test", "--jobs", "2"][..], "argv:--jobs"),
            (&["test", "-j2"], "argv:--jobs"),
            (&["test", "--jobs=2"], "argv:--jobs"),
            (&["test", "-j", "2"], "argv:--jobs"),
            (
                &["test", "--config", "build.jobs=2"],
                "argv:--config:build.jobs=2",
            ),
            (
                &["test", "--config=build.jobs=2"],
                "argv:--config:build.jobs=2",
            ),
            (&["test", "--config", "build.jobs=64", "-j2"], "argv:--jobs"),
            (
                &["test", "--config=build.jobs=64", "--config=build.jobs=2"],
                "argv:--config:build.jobs=2",
            ),
            (&["test", "-j-14"], "argv:--jobs"),
            (&["test", "-qj2"], "argv:--jobs"),
            (&["test", "-vvj", "2"], "argv:--jobs"),
            (&["test", "-rqj=2"], "argv:--jobs"),
            (&["test", "-j=2"], "argv:--jobs"),
        ] {
            let d = granted(small).unwrap();
            assert_eq!(d.effective, 2, "{small:?}");
            assert_eq!(d.jobs_env, None, "{small:?}");
            assert_eq!(d.effective_source, source, "{small:?}");
            assert_eq!(settings(small, None).unwrap()[0].jobs, 2);
        }
        for large in [
            &["test", "--jobs", "8"][..],
            &["check", "-j8"],
            &["check", "--jobs=16"],
            &["check", "--jobs", "default"],
            &["check", "-j-1"],
            &["check", "--config", "build.jobs=5"],
            &["check", "--config=build.jobs=-2"],
            &["check", "--config=build.jobs=1", "--config=build.jobs=9"],
            &["check", "-j9", "--config", "build.jobs=1"],
            &["check", "-qj64"],
            &["check", "-vj64"],
            &["check", "-qj", "64"],
            &["check", "-j=64"],
        ] {
            assert!(
                granted(large)
                    .unwrap_err()
                    .0
                    .starts_with("cargo_jobs_exceed_ram_grant:"),
                "{large:?}"
            );
        }
        assert!(
            settings(
                &[
                    "test",
                    "--",
                    "-j64",
                    "--jobs",
                    "64",
                    "--config",
                    "build.jobs=64"
                ],
                None
            )
            .unwrap()
            .is_empty()
        );
        for not_jobs in [
            &["check", "-pj64"][..],
            &["check", "-Fjson"],
            &["check", "-Zunstable-options"],
            &["check", "-p", "xtask"],
            &["check", "-pxtask"],
        ] {
            assert!(settings(not_jobs, None).unwrap().is_empty(), "{not_jobs:?}");
            assert_eq!(granted(not_jobs).unwrap().effective, 4);
        }
        for unknown in [&["check", "-xj2"][..], &["check", "-qJ2"], &["check", "-é"]] {
            assert_eq!(
                settings(unknown, None).unwrap_err().0,
                "cargo_short_option_unsupported"
            );
        }
        for bad in [
            &["test", "--jobs", "0"][..],
            &["test", "-jx"],
            &["test", "--jobs"],
            &["test", "-j1", "-j2"],
            &["test", "-qjx"],
            &["test", "-qj"],
            &["test", "-j1", "-qj1"],
            &["test", "--config", "build.jobs=0"],
            &["test", "--config", "build.jobs=\"many\""],
            &["test", "--config", "build.jobs=1.5"],
            &["test", "--config", "include=\"other.toml\""],
            &["test", "--config", "not toml"],
            &["test", "--config"],
            // Another working directory would hide its config from this scan.
            &["check", "-C", "elsewhere"],
            &["check", "-qCelsewhere"],
        ] {
            assert!(settings(bad, None).is_err(), "{bad:?}");
        }
        // A grant that cannot hold one job is refused, not rounded up.
        assert_eq!(
            granted_jobs(PER_JOB_MEMORY_BYTES - 1, 16).unwrap_err().0,
            "cargo_ram_grant_cannot_hold_one_job"
        );
    }

    #[test]
    fn config_hierarchy_and_read_visibility_match_the_existing_contract() {
        let cwd = Path::new("/fixture/lane/workspace");
        let home = Path::new("/fixture/cargo-home");
        let map = BTreeMap::from([
            (
                PathBuf::from("/fixture/.cargo/config.toml"),
                b"[build]\njobs=7\n".to_vec(),
            ),
            (
                PathBuf::from("/fixture/lane/.cargo/config.toml"),
                b"[build]\njobs=6\n".to_vec(),
            ),
            (home.join("config.toml"), b"[build]\njobs=5\n".to_vec()),
            (
                cwd.join(".cargo/config.toml"),
                b"[build]\njobs=4\n".to_vec(),
            ),
            (
                cwd.join(".cargo/config"),
                b"[build]\njobs=\"default\"\n".to_vec(),
            ),
            (cwd.join("jobs.toml"), b"[build]\njobs=3\n".to_vec()),
        ]);
        let evaluate = |args: &[&str], old_config: bool, env: Option<&str>| {
            jobs_settings(
                args,
                &JobsLookup {
                    cwd,
                    cargo_home: home,
                    parallelism: 16,
                    cargo_build_jobs: env,
                    visible: &|p| {
                        map.contains_key(p)
                            && (p.starts_with("/fixture/lane") || p.starts_with(home))
                            && (old_config || p != cwd.join(".cargo/config"))
                    },
                    read_file: &|p| {
                        map.get(p)
                            .cloned()
                            .ok_or_else(|| JobsError("cargo_config_unreadable".into()))
                    },
                },
            )
        };
        let found = evaluate(&["check"], true, None).unwrap();
        assert_eq!(found.len(), 3);
        assert_eq!(
            found[0].source,
            "file:/fixture/lane/workspace/.cargo/config"
        );
        assert_eq!((found[0].raw.as_str(), found[0].jobs), ("default", 16));
        assert!(constrained_jobs(&found, 8 << 30, 16).is_err());
        let found = evaluate(&["check"], false, None).unwrap();
        assert_eq!(
            found.iter().map(|x| x.jobs).collect::<Vec<_>>(),
            vec![4, 6, 5]
        );
        let d = constrained_jobs(&found, 8 << 30, 16).unwrap();
        assert_eq!(d.effective, 4);
        assert_eq!(d.jobs_env, None);
        let found = evaluate(&["check", "--config", "jobs.toml"], false, None).unwrap();
        assert_eq!(
            (found[0].source.as_str(), found[0].jobs),
            ("argv:--config-file:/fixture/lane/workspace/jobs.toml", 3)
        );
        assert!(
            evaluate(
                &["check", "--config", "/fixture/.cargo/config.toml"],
                false,
                None
            )
            .is_err()
        );
        let found = evaluate(&["check"], false, Some("2")).unwrap();
        assert_eq!(found[0].source, "env:CARGO_BUILD_JOBS");
        assert_eq!(found[0].jobs, 2);
        // The environment is between the command line and the files.
        let found = evaluate(&["check", "--config=build.jobs=1"], false, Some("2")).unwrap();
        assert_eq!(
            found.iter().map(|x| x.jobs).collect::<Vec<_>>(),
            vec![1, 2, 4, 6, 5]
        );
        // A config that is not TOML, too large or unreadable is not an empty one.
        for bytes in [
            Ok(b"[build\njobs=2".to_vec()),
            Ok(vec![b'x'; CONFIG_MAX_BYTES + 1]),
            Err(JobsError("source_changed".into())),
        ] {
            assert!(
                jobs_settings(
                    &["check"],
                    &JobsLookup {
                        cwd,
                        cargo_home: home,
                        parallelism: 16,
                        cargo_build_jobs: None,
                        visible: &|p| p == cwd.join(".cargo/config"),
                        read_file: &|_| bytes.clone(),
                    }
                )
                .is_err()
            );
        }
    }

    #[test]
    fn zero_job_capacity_is_refused_instead_of_rounded_up() {
        for bytes in [0, 1, PER_JOB_MEMORY_BYTES - 1] {
            assert_eq!(
                granted_jobs(bytes, 16).unwrap_err().0,
                "cargo_ram_grant_cannot_hold_one_job"
            );
            assert!(
                constrained_jobs(&settings(&["check", "-j1"], None).unwrap(), bytes, 16).is_err()
            );
        }
        assert_eq!(granted_jobs(PER_JOB_MEMORY_BYTES, 16).unwrap(), 1);
        assert_eq!(granted_jobs(8 << 30, 16).unwrap(), 4);
        assert_eq!(granted_jobs(8 << 30, 2).unwrap(), 2);
        assert!(granted_jobs(8 << 30, 0).is_err());
        // Cargo's negative job-count rule still has its own minimum of one;
        // that is distinct from rounding an insufficient RAM grant up.
        assert_eq!(settings(&["check", "-j-100"], None).unwrap()[0].jobs, 1);
        assert!(
            constrained_jobs(&settings(&["check", "-j-100"], None).unwrap(), 1 << 30, 16).is_err()
        );
    }
}
