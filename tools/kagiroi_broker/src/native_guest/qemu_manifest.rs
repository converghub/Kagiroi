//! Retained no-secret workload manifests and their exact asset rosters.
//! This layer does not prove a successful native build owner or a current
//! prebuilt xtask. The full projection must additionally verify both producer
//! chains before granting execution.
use super::qemu_profile::Selection;
use crate::{
    protected_assets::{Asset, Reader},
    protected_data as data,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

pub struct Request<'a> {
    pub repo: &'a Path,
    pub source: &'a str,
    pub selection: Selection,
    pub workload_root: &'a Path,
    pub manifest_hex: &'a str,
    pub output_root: &'a Path,
    /// The initial capture requires an absent output. Later rechecks must
    /// inspect the original output identity through the runtime owner.
    pub final_check: bool,
}

fn text(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .ok_or_else(|| data::invalid("native_qemu_manifest_string_required"))
}
fn review_path(repo: &Path, path: &Path) -> bool {
    path.is_absolute()
        && path
            .strip_prefix(repo.join("out/review"))
            .is_ok_and(|r| !r.as_os_str().is_empty())
        && data::absolute(Path::new("/"), path).is_ok_and(|p| p.as_os_str() == path.as_os_str())
}
fn header(selection: Selection, value: &Value, source: &str) -> io::Result<()> {
    let keys = [
        "schema",
        "contract",
        "source_generation",
        "profile",
        "build_producer",
        "build_terminal",
        "build_result",
        "files",
        "library_search_path",
        "actual_guest_started",
        "acceptance_eligible",
        "release_proof",
        "direct_merge",
    ];
    // Say why, instead of only that the header differs.
    if selection.names_other_display(&value["profile"]) {
        return Err(data::invalid("native_qemu_manifest_display_size_fixed"));
    }
    if !data::keys(value, &keys)
        || !data::hex64(source)
        || value["schema"] != "kagiroi.mac_graphics.workload_manifest.v1"
        || value["contract"] != selection.contract()
        || value["source_generation"] != format!("sha256:{source}")
        || value["profile"] != selection.profile()
        || !value["files"].is_object()
        || [
            "actual_guest_started",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ]
        .iter()
        .any(|k| value[*k] != false)
        || ["build_producer", "build_terminal", "build_result"]
            .iter()
            .any(|k| {
                !data::keys(&value[*k], &["path", "identity", "sha256"])
                    || !data::digest(&value[*k]["sha256"])
            })
    {
        return Err(data::invalid("native_qemu_manifest_header_invalid"));
    }
    Ok(())
}

pub struct Manifest {
    record: Asset,
    value: Value,
    repo: PathBuf,
    build_root: PathBuf,
    selection: Selection,
}
impl Manifest {
    pub fn read(request: &Request<'_>, reader: &mut Reader, deadline: u64) -> io::Result<Self> {
        if fs::canonicalize(request.repo)?.as_os_str() != request.repo.as_os_str()
            || !review_path(request.repo, request.workload_root)
            || !review_path(request.repo, request.output_root)
            || !data::hex64(request.manifest_hex)
        {
            return Err(data::invalid("native_qemu_manifest_roots_invalid"));
        }
        if !request.final_check {
            match fs::symlink_metadata(request.output_root) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
                Ok(_) => return Err(data::invalid("native_qemu_manifest_fresh_output_required")),
            }
        }
        let record = reader.read(
            &request.workload_root.join("workload-manifest.json"),
            64 << 10,
            true,
            deadline,
        )?;
        if record.digest() != format!("sha256:{}", request.manifest_hex) {
            return Err(data::invalid("native_qemu_manifest_digest_mismatch"));
        }
        let value = record.json()?;
        header(request.selection, &value, request.source)?;
        let prefix = request.repo.join(request.selection.library_prefix());
        if value["library_search_path"]
            != format!(
                "{}/lib:{}/ANGLE.xcarchive/Products/usr/local/lib",
                prefix.display(),
                prefix.display()
            )
        {
            return Err(data::invalid("native_qemu_manifest_libraries_invalid"));
        }
        let producer = Path::new(text(&value["build_producer"]["path"])?);
        if producer.file_name().and_then(|v| v.to_str()) != Some("build-producer.json")
            || !review_path(request.repo, producer)
        {
            return Err(data::invalid("native_qemu_manifest_build_root_invalid"));
        }
        let build_root = producer
            .parent()
            .ok_or_else(|| data::invalid("native_qemu_manifest_build_root_invalid"))?
            .to_path_buf();
        record.unchanged(deadline)?;
        Ok(Self {
            record,
            value,
            repo: request.repo.into(),
            build_root,
            selection: request.selection,
        })
    }
    pub fn value(&self) -> &Value {
        &self.value
    }
    pub fn binding(&self) -> Value {
        self.record.binding()
    }
    pub fn build_root(&self) -> &Path {
        &self.build_root
    }
    pub fn unchanged(&self, deadline: u64) -> io::Result<()> {
        self.record.unchanged(deadline)
    }
    pub fn metadata_unchanged(&self, deadline: u64) -> io::Result<()> {
        if crate::hostproc::monotonic_ms() >= deadline || !self.record.metadata_unchanged() {
            return Err(data::invalid("native_qemu_manifest_changed"));
        }
        Ok(())
    }

    pub fn capture_assets(&self, reader: &mut Reader, deadline: u64) -> io::Result<Captured> {
        self.unchanged(deadline)?;
        let files = &self.value["files"];
        let prefix = self.repo.join(self.selection.library_prefix());
        let fixed: BTreeMap<&str, (PathBuf, u64)> = BTreeMap::from([
            (
                "qemu_cli",
                (self.repo.join(self.selection.qemu_path()), 64 << 20),
            ),
            (
                "angle_egl",
                (
                    prefix.join("ANGLE.xcarchive/Products/usr/local/lib/libEGL.dylib"),
                    16 << 20,
                ),
            ),
            (
                "angle_gles",
                (
                    prefix.join("ANGLE.xcarchive/Products/usr/local/lib/libGLESv2.dylib"),
                    32 << 20,
                ),
            ),
            ("epoxy", (prefix.join("lib/libepoxy.0.dylib"), 16 << 20)),
            (
                "virglrenderer",
                (prefix.join("lib/libvirglrenderer.1.dylib"), 16 << 20),
            ),
            (
                "kernel_elf",
                (self.build_root.join("kernel.elf"), 1024 << 20),
            ),
            (
                "kernel_image",
                (self.build_root.join("kernel.bin"), 1024 << 20),
            ),
            (
                "spec_loader",
                (self.build_root.join("spec-loader.bin"), 4096),
            ),
            (
                "gtk_rootfs",
                (self.repo.join("dist/compat/rootfs.cpio"), 512 << 20),
            ),
        ]);
        let keys = fixed.keys().copied().collect::<Vec<_>>();
        if !data::keys(files, &keys) {
            return Err(data::invalid("native_qemu_asset_roster_invalid"));
        }
        let mut assets = BTreeMap::new();
        for (role, (path, maximum)) in fixed {
            let asset = reader.read(&path, maximum, false, deadline)?;
            if asset.binding() != files[role] {
                return Err(data::invalid("native_qemu_manifest_asset_changed"));
            }
            assets.insert(role.to_string(), asset);
        }
        if assets["qemu_cli"].digest() != self.selection.qemu_digest() {
            return Err(data::invalid("native_qemu_fixed_executable_pin_mismatch"));
        }
        for (role, digest) in [
            ("virglrenderer", self.selection.renderer_digest()),
            (
                "epoxy",
                "sha256:fd3138decc94b6e2572b5ae1db0e4aa36198650c42b7e14e5f3a6e9b18eba9c9",
            ),
            (
                "angle_egl",
                "sha256:b93c5bd448f2fda21b36420f3169c349d3e87c87ab2357ee5d461fc015b08241",
            ),
            (
                "angle_gles",
                "sha256:c59a2c7dfbd607e9b3f53627a24140a0df6bfa3d5f4f94e75c19888c9fd9b67b",
            ),
        ] {
            if assets[role].digest() != digest {
                return Err(data::invalid("native_qemu_fixed_library_pin_mismatch"));
            }
        }
        self.unchanged(deadline)?;
        Ok(Captured { assets })
    }
}

pub struct Captured {
    assets: BTreeMap<String, Asset>,
}
impl Captured {
    pub fn bindings(&self) -> Value {
        Value::Object(
            self.assets
                .iter()
                .map(|(role, asset)| (role.clone(), asset.binding()))
                .collect(),
        )
    }
    pub fn unchanged(&self, deadline: u64) -> io::Result<()> {
        for asset in self.assets.values() {
            asset.unchanged(deadline)?;
        }
        self.metadata_unchanged(deadline)
    }
    pub fn metadata_unchanged(&self, deadline: u64) -> io::Result<()> {
        for asset in self.assets.values() {
            if crate::hostproc::monotonic_ms() >= deadline || !asset.metadata_unchanged() {
                return Err(data::invalid("native_qemu_asset_changed"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_guest::qemu_profile::tests::SELECTED;
    use serde_json::json;
    fn fixture(selection: Selection) -> Value {
        let binding = json!({"path":"/fixture/out/review/build/build-producer.json","identity":{},"sha256":format!("sha256:{}","a".repeat(64))});
        json!({"schema":"kagiroi.mac_graphics.workload_manifest.v1",
            "contract":selection.contract(),"source_generation":format!("sha256:{}","a".repeat(64)),
            "profile":selection.profile(),"build_producer":binding,"build_terminal":binding,"build_result":binding,
            "files":{},"library_search_path":"unused by pure header", "actual_guest_started":false,"acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }
    #[test]
    fn exact_manifest_header_rejects_other_contracts_displays_and_authority() {
        let value = fixture(SELECTED);
        let source = "a".repeat(64);
        header(SELECTED, &value, &source).unwrap();
        let mut other_device = value["profile"].clone();
        other_device["gpu"] = json!("arbitrary");
        let mut longer = value["profile"].clone();
        longer["guest_budget_secs"] = json!(181);
        for (key, replacement) in [
            ("acceptance_eligible", json!(true)),
            ("actual_guest_started", json!(true)),
            (
                "source_generation",
                json!(format!("sha256:{}", "b".repeat(64))),
            ),
            ("extra", json!(false)),
            ("contract", json!("MacGraphicsGuestWorkloadV1")),
            ("files", Value::Null),
            ("profile", other_device),
            ("profile", longer),
        ] {
            let mut changed = value.clone();
            changed[key] = replacement;
            assert!(header(SELECTED, &changed, &source).is_err(), "{key}");
        }
        // Another display size is refused with its own reason.
        let mut changed = value.clone();
        changed["profile"]["gpu"] = json!(
            value["profile"]["gpu"]
                .as_str()
                .unwrap()
                .replace("xres=1280,yres=720", "xres=1920,yres=1080")
        );
        assert_eq!(
            header(SELECTED, &changed, &source).unwrap_err().to_string(),
            "native_qemu_manifest_display_size_fixed"
        );
    }
    #[test]
    fn review_roots_require_exact_absolute_spelling_and_a_descendant() {
        let repo = Path::new("/fixture");
        assert!(review_path(repo, Path::new("/fixture/out/review/input")));
        for p in [
            "/fixture/out/review",
            "/fixture/out/reviewer/input",
            "/fixture/out/review/../other",
            "/fixture/out/review//input",
            "/fixture/out/review/./input",
            "out/review/input",
        ] {
            assert!(!review_path(repo, Path::new(p)), "{p}");
        }
    }
    #[test]
    fn held_manifest_rejects_changes_and_existing_output_before_asset_capture() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let workload = root.join("out/review/workload");
        let output = root.join("out/review/output");
        fs::create_dir_all(&workload).unwrap();
        let selected = SELECTED;
        let source = "a".repeat(64);
        let mut value = fixture(selected);
        let prefix = root.join(selected.library_prefix());
        value["library_search_path"] = json!(format!(
            "{}/lib:{}/ANGLE.xcarchive/Products/usr/local/lib",
            prefix.display(),
            prefix.display()
        ));
        value["build_producer"]["path"] = json!(root.join("out/review/build/build-producer.json"));
        let bytes = data::encode(&value);
        let path = workload.join("workload-manifest.json");
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let hash = crate::fsio::sha256_hex(&bytes);
        let request = Request {
            repo: &root,
            source: &source,
            selection: selected,
            workload_root: &workload,
            manifest_hex: &hash,
            output_root: &output,
            final_check: false,
        };
        let deadline = crate::hostproc::monotonic_ms() + 5000;
        let mut reader = Reader::default();
        let manifest = Manifest::read(&request, &mut reader, deadline).unwrap();
        // Header parsing does not make an empty roster admissible.
        assert!(manifest.capture_assets(&mut reader, deadline).is_err());
        fs::create_dir(&output).unwrap();
        assert!(Manifest::read(&request, &mut reader, deadline).is_err());
        let replacement = path.with_file_name("replacement.json");
        fs::write(&replacement, &bytes).unwrap();
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&replacement, &path).unwrap();
        assert!(manifest.unchanged(deadline).is_err());
    }
}
