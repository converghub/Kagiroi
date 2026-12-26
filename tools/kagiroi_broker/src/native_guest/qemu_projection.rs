//! The no-secret fixed QEMU projection holds the manifest, assets and both
//! native producer chains. It grants no execution by itself. Failed preparation
//! remains owned by its caller and cannot refresh its baseline.
use super::{
    producers::{Build, Xtask},
    qemu_manifest::{Captured, Manifest, Request},
    qemu_profile::{self, Selection},
    workload::Qemu,
};
use crate::{
    gitio::Git, hostproc, prebuilt::Profile, protected_assets::Reader, protected_data as data,
    runtime, scheduler::StateRoots, sourcegen,
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io,
    path::{Path, PathBuf},
};

fn invalid() -> io::Error {
    data::invalid("native_qemu_projection_changed_or_invalid")
}

#[derive(PartialEq, Eq)]
pub struct Command {
    selection: Selection,
    profile: Profile,
    workload: PathBuf,
    manifest_hex: String,
    output: PathBuf,
}
impl Command {
    /// The existing exact eleven-argument capture grammar only. Container
    /// workloads have separate admission and can never fall through.
    pub fn parse(args: &[Vec<u8>], class: &str, timeout: u64) -> io::Result<Self> {
        let args: Vec<&str> = args
            .iter()
            .map(|v| std::str::from_utf8(v).map_err(|_| invalid()))
            .collect::<Result<_, _>>()?;
        if class != "qemu-guest-contained"
            || timeout != 900
            || args.len() != 11
            || args[1..3] != ["--arch", "aarch64"]
            || args[4] != "capture"
            || args[5] != "--workload-root"
            || args[7] != "--manifest-sha256"
            || args[9] != "--evidence-root"
            || !data::hex64(args[8])
        {
            return Err(invalid());
        }
        let profile = match args[0] {
            "out/cargo/debug/xtask" => Profile::Debug,
            "out/cargo/release/xtask" => Profile::Release,
            _ => return Err(invalid()),
        };
        let workload = match args[3] {
            "dawn-virgl-shared" => Qemu::DawnVirglShared,
            _ => return Err(invalid()),
        };
        Ok(Self {
            selection: Selection::new(workload),
            profile,
            workload: args[6].into(),
            manifest_hex: args[8].into(),
            output: args[10].into(),
        })
    }
    pub fn selection(&self) -> Selection {
        self.selection
    }
    pub fn output(&self) -> &Path {
        &self.output
    }
}

pub struct Session {
    repo: PathBuf,
    source: String,
    command: Command,
    manifest: Option<Manifest>,
    assets: Option<Captured>,
    build: Option<Build>,
    xtask: Option<Xtask>,
    value: Option<Value>,
    started: bool,
    invalidated: Cell<bool>,
}
impl Session {
    pub fn new(repo: &Path, source: &str, command: Command) -> io::Result<Self> {
        if !data::hex64(source) {
            return Err(invalid());
        }
        Ok(Self {
            repo: repo.into(),
            source: source.into(),
            command,
            manifest: None,
            assets: None,
            build: None,
            xtask: None,
            value: None,
            started: false,
            invalidated: Cell::new(false),
        })
    }
    fn request(&self) -> Request<'_> {
        Request {
            repo: &self.repo,
            source: &self.source,
            selection: self.command.selection,
            workload_root: &self.command.workload,
            manifest_hex: &self.command.manifest_hex,
            output_root: &self.command.output,
            final_check: false,
        }
    }
    pub fn prepare(&mut self, git: &Git, roots: &StateRoots, deadline: u64) -> io::Result<()> {
        if self.started || self.invalidated.get() {
            self.invalidated.set(true);
            return Err(invalid());
        }
        self.started = true;
        let host = runtime::host_identity();
        if host.system != "Darwin"
            || host.machine != "arm64"
            || roots.repo_root.as_os_str() != self.repo.as_os_str()
            || sourcegen::source_generation(git, &self.repo).map_err(|_| invalid())? != self.source
        {
            return Err(invalid());
        }
        let mut reader = Reader::default();
        self.manifest = Some(Manifest::read(&self.request(), &mut reader, deadline)?);
        let manifest = self.manifest.as_ref().unwrap();
        self.assets = Some(manifest.capture_assets(&mut reader, deadline)?);
        self.build = Some(Build::open(
            &self.request(),
            roots,
            manifest,
            self.assets.as_ref().unwrap(),
            &mut reader,
            deadline,
        )?);
        self.xtask = Some(Xtask::open(
            &self.repo,
            roots,
            &self.source,
            self.command.profile,
            &mut reader,
            deadline,
        )?);
        self.check_components(git, deadline)?;
        let value = project_value(
            &self.request(),
            manifest.binding(),
            self.xtask.as_ref().unwrap().projection_fields(),
            self.build.as_ref().unwrap().action(),
        )?;
        self.value = Some(value);
        Ok(())
    }
    pub fn value(&self) -> Option<&Value> {
        self.value.as_ref()
    }
    pub fn selection(&self) -> Selection {
        self.command.selection
    }
    /// The request's immutable bare source generation. Public projection
    /// records carry a separately labelled representation of this value.
    pub fn source_generation(&self) -> &str {
        &self.source
    }
    /// Bind the existing Bash invocation frame only after this session has
    /// verified its original projection. This is not an exec grant.
    pub fn invocation_digest(&self, input: &crate::identity::Invocation<'_>) -> io::Result<String> {
        if self.invalidated.get() {
            return Err(invalid());
        }
        let command = Command::parse(input.argv, input.execution_class, 900)?;
        if command != self.command {
            return Err(invalid());
        }
        let value = self.value.as_ref().ok_or_else(invalid)?;
        qemu_profile::validate_prejoin(self.command.selection, value, &self.source)?;
        crate::identity::qemu_invocation_digest(
            input,
            value["projection_digest"].as_str().ok_or_else(invalid)?,
        )
        .map_err(|_| invalid())
    }
    fn check_components(&self, git: &Git, deadline: u64) -> io::Result<()> {
        if !self.started || hostproc::monotonic_ms() >= deadline {
            return Err(invalid());
        }
        self.manifest
            .as_ref()
            .ok_or_else(invalid)?
            .unchanged(deadline)?;
        self.assets
            .as_ref()
            .ok_or_else(invalid)?
            .unchanged(deadline)?;
        self.build.as_ref().ok_or_else(invalid)?.check(deadline)?;
        self.xtask.as_ref().ok_or_else(invalid)?.check(deadline)?;
        self.final_fence(git, deadline)
    }
    /// Always compare with the original source and held records; success does
    /// not replace any observation with the latest metadata or bytes.
    pub fn unchanged(&self, git: &Git, deadline: u64) -> io::Result<()> {
        self.checked(|| {
            qemu_profile::validate_prejoin(
                self.command.selection,
                self.value.as_ref().ok_or_else(invalid)?,
                &self.source,
            )?;
            self.check_components(git, deadline)
        })
    }

    /// Final effect fence within this original retained observation. Full
    /// asset/producer reads remain mandatory in prepare/unchanged; repeated
    /// publication steps do not restart those reads or refresh a baseline.
    /// Every held descriptor, pathname, parent and source must still
    /// match the originals after the last expensive semantic observation.
    pub fn effect_fence(&self, git: &Git, deadline: u64) -> io::Result<()> {
        self.checked(|| {
            if !self.started || hostproc::monotonic_ms() >= deadline {
                return Err(invalid());
            }
            qemu_profile::validate_prejoin(
                self.command.selection,
                self.value.as_ref().ok_or_else(invalid)?,
                &self.source,
            )?;
            self.final_fence(git, deadline)
        })
    }
    fn checked(&self, operation: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        if self.invalidated.get() {
            return Err(invalid());
        }
        let result = operation();
        if result.is_err() {
            self.invalidated.set(true);
        }
        result
    }
    fn final_fence(&self, git: &Git, deadline: u64) -> io::Result<()> {
        if sourcegen::source_generation(git, &self.repo).map_err(|_| invalid())? != self.source {
            return Err(invalid());
        }
        // The full reads above are mandatory. This final sweep closes changes
        // to an earlier input while a later producer/source was being read.
        self.manifest
            .as_ref()
            .ok_or_else(invalid)?
            .metadata_unchanged(deadline)?;
        self.assets
            .as_ref()
            .ok_or_else(invalid)?
            .metadata_unchanged(deadline)?;
        self.build
            .as_ref()
            .ok_or_else(invalid)?
            .metadata_unchanged(deadline)?;
        self.xtask
            .as_ref()
            .ok_or_else(invalid)?
            .metadata_unchanged(deadline)?;
        if hostproc::monotonic_ms() >= deadline {
            return Err(invalid());
        }
        Ok(())
    }
}

fn project_value(
    request: &Request<'_>,
    manifest: Value,
    xtask: Value,
    action: &str,
) -> io::Result<Value> {
    let mut value = json!({"schema":request.selection.schema(),"contract":request.selection.contract(),
        "required":true,"valid":true,"blocking_reason":"not_applicable","execution_class":"qemu-guest-contained",
        "platform":"macos_aarch64","execution_backend":"qemu_system_aarch64_hvf","containment_scope":"kagiroi_guest_workload_only",
        "source_generation":format!("sha256:{}",request.source),"workload_root":request.workload_root,"evidence_root":request.output_root,
        "manifest_sha256":format!("sha256:{}",request.manifest_hex),"manifest_binding":manifest,
        "build_producer_action_id":action,"guest_timeout_secs":180,"broker_timeout_secs":900,
        "host_descendant_containment_claim":false,"guest_workload_containment_claim":true,
        "secret_projection":false,"network_enabled":false,"runtime_receipt_joined":false,
        "complete":true,"acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    value
        .as_object_mut()
        .unwrap()
        .extend(xtask.as_object().ok_or_else(invalid)?.clone());
    value["projection_digest"] = json!(request.selection.digest(&value, false));
    qemu_profile::validate_prejoin(request.selection, &value, request.source)?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(selector: &str) -> Vec<Vec<u8>> {
        [
            "out/cargo/debug/xtask",
            "--arch",
            "aarch64",
            selector,
            "capture",
            "--workload-root",
            "/fixture/out/review/workload",
            "--manifest-sha256",
            &"a".repeat(64),
            "--evidence-root",
            "/fixture/out/review/consumer",
        ]
        .into_iter()
        .map(|s| s.as_bytes().to_vec())
        .collect()
    }
    #[test]
    fn an_effect_fence_requires_the_original_completed_observation_and_latches_failure() {
        let command =
            Command::parse(&args("dawn-virgl-shared"), "qemu-guest-contained", 900).unwrap();
        let session = Session::new(Path::new("/fixture"), &"a".repeat(64), command).unwrap();
        let loaded = crate::policy::testing::checkout_policy();
        // Deliberately nonexistent: the unprepared fence must stop before
        // any source query rather than starting a fresh observation.
        let git = Git::new(&loaded.policy, Path::new("/no-git-helper"));
        let deadline = hostproc::monotonic_ms() + 1000;
        assert!(session.effect_fence(&git, deadline).is_err());
        assert!(session.invalidated.get());
        assert!(session.unchanged(&git, deadline).is_err());
        assert!(session.value().is_none());
    }
    #[test]
    fn fixed_capture_grammar_excludes_other_workloads_classes_and_arguments() {
        let a = args("dawn-virgl-shared");
        let parsed = Command::parse(&a, "qemu-guest-contained", 900).unwrap();
        assert_eq!(parsed.selection().selector(), "dawn-virgl-shared");
        assert!(Command::parse(&a, "authority-free-local-diagnostic", 900).is_err());
        assert!(Command::parse(&a, "qemu-guest-contained", 901).is_err());
        let mut extra = a.clone();
        extra.push(b"--with-net".to_vec());
        assert!(Command::parse(&extra, "qemu-guest-contained", 900).is_err());
        for other in ["run", "mac-graphics-workload"] {
            assert!(Command::parse(&args(other), "qemu-guest-contained", 900).is_err());
        }
    }
}
