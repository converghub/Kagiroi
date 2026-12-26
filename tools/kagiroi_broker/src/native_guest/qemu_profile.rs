//! The fixed, authority-free QEMU workload contract. These pure checks describe
//! the existing sealed manifest and terminal formats; they do not validate
//! the on-disk producer chain, admit a flight, or prove a guest stopped.
use super::workload::Qemu;
use crate::{fsio, protected_data as data};
use serde_json::{Value, json};
use std::io;

/// The display of the sealed QEMU workload: the size its image is built
/// for, its GPU is created with and its scanout is verified at. The provider
/// and readback references of this workload were captured at this size, so
/// a manifest that names another one is refused with
/// `native_qemu_manifest_display_size_fixed`. The broker cannot depend on
/// libos_common, which defines the default display size; xtask's
/// `default_display_size_mirrors` test keeps this pair equal to it.
pub const DISPLAY: Display = Display {
    width: 1280,
    height: 720,
};

/// Width and height of a display in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    pub width: u64,
    pub height: u64,
}
impl Display {
    pub const fn pixels(self) -> u64 {
        self.width * self.height
    }
    /// Read limit for one P6 screen dump of this display.
    pub const fn ppm_bytes_limit(self) -> u64 {
        self.pixels() * 3 + 8192
    }
    /// The size a display device argument asks QEMU for.
    pub fn of_device(device: &str) -> Option<Self> {
        let field = |name: &str| {
            let mut found = device
                .split(',')
                .filter_map(|part| part.strip_prefix(name)?.strip_prefix('='));
            let value = found.next()?;
            (found.next().is_none()
                && !value.is_empty()
                && value.len() <= 5
                && value.bytes().all(|b| b.is_ascii_digit()))
            .then(|| value.parse::<u64>().ok())
            .flatten()
            .filter(|v| *v != 0)
        };
        Some(Self {
            width: field("xres")?,
            height: field("yres")?,
        })
    }
}

const GPU_BASE: &str =
    "virtio-gpu-gl-pci,id=video0,addr=05.0,iommu_platform=on,disable-legacy=on,edid=off";
fn gpu(display: Display) -> String {
    format!("{GPU_BASE},xres={},yres={}", display.width, display.height)
}
const INPUTS: [&str; 3] = [
    "virtio-iommu-pci,id=input-iommu,addr=02.0,granule=4k",
    "virtio-keyboard-pci,id=input-kbd,addr=03.0,iommu_platform=on,disable-legacy=on",
    "virtio-tablet-pci,id=input-pointer,addr=04.0,iommu_platform=on,disable-legacy=on",
];

/// The QEMU and renderer builds the workload runs on, by content.
const LIBRARY_PREFIX: &str = "out/toolchains/qemu-virgl-metal-native-v19/prefix";
const QEMU_DIGEST: &str = "sha256:b113630eb2b80b7534cfeddeb8292962255d18beab1358fe52058528d8bb034a";
const RENDERER_DIGEST: &str =
    "sha256:2f27505e897128ea12296f20fa1113e02f2bbe9b7dc0a7d806f75a882a75bc94";

/// The workload a request selected, with its fixed inputs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Selection(Qemu);
impl Selection {
    pub fn new(workload: Qemu) -> Self {
        Self(workload)
    }
    pub fn workload(self) -> Qemu {
        self.0
    }
    /// The one display this workload builds for, starts and verifies.
    pub fn display(self) -> Display {
        DISPLAY
    }
    /// Whether a manifest profile asks for a display this workload does not have.
    pub fn names_other_display(self, profile: &Value) -> bool {
        profile["gpu"]
            .as_str()
            .and_then(Display::of_device)
            .is_some_and(|display| display != self.display())
    }
    pub fn contract(self) -> &'static str {
        match self.0 {
            Qemu::DawnVirglShared => "DawnVirglSharedPagesV1",
        }
    }
    pub fn selector(self) -> &'static str {
        match self.0 {
            Qemu::DawnVirglShared => "dawn-virgl-shared",
        }
    }
    pub fn library_prefix(self) -> &'static str {
        LIBRARY_PREFIX
    }
    pub fn qemu_path(self) -> String {
        format!("{LIBRARY_PREFIX}/bin/qemu-system-aarch64")
    }
    pub fn qemu_digest(self) -> &'static str {
        QEMU_DIGEST
    }
    pub fn renderer_digest(self) -> &'static str {
        RENDERER_DIGEST
    }
    pub fn profile(self) -> Value {
        json!({
            "contract":self.contract(),"execution_class":"qemu-guest-contained",
            "machine":"virt,gic-version=3,accel=hvf","cpu":"host","smp":4,
            "memory_mib":2048,"display":"cocoa,gl=es","gpu":gpu(self.display()),"input_devices":INPUTS,
            "nic":"none","guest_budget_secs":180,"outer_budget_secs":900,
            "secret_projection":false,"host_descendant_containment_claim":false,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
            "displayos_features":[self.selector()],
            "orchestratoros_features":["embed-display-kex"],
            "expected_stopped_mode":self.selector()})
    }
    pub fn build_inputs(self) -> Value {
        const KERNEL: &str = "aarch64-run-orchestrator,aarch64-use-virtual-timer";
        json!([
            ["KAGIROI_FAST_BUILD", "1"],
            ["ORCHESTRATOROS_FEATURES", "embed-display-kex"],
            ["DIAGNOSTICSOS_FEATURES", ""],
            ["DISPLAYOS_FEATURES", self.selector()],
            ["KAGIROI_KERNEL_FEATURES", KERNEL],
            ["KAGIROI_FEATURES", KERNEL],
            ["KAGIROI_AARCH64_RUN_ORCHESTRATOR", "1"],
            ["KAGIROI_AARCH64_RUN_DISPLAYOS", "1"],
            ["KAGIROI_AARCH64_USE_VIRTUAL_TIMER", "1"],
            ["KAGIROI_QEMU_ACCEL", "hvf"],
            ["KAGIROI_FB_MIN_W", self.display().width.to_string()],
            ["KAGIROI_FB_MIN_H", self.display().height.to_string()]
        ])
    }
    pub fn schema(self) -> &'static str {
        "kagiroi.build_flight_broker.mac_graphics_guest_workload.v1"
    }
    pub fn digest(self, value: &Value, terminal: bool) -> String {
        let suffix = if terminal { "terminal" } else { "projection" };
        let mut payload = format!("{}.{suffix}\0", self.contract()).into_bytes();
        payload.extend_from_slice(fsio::canonical_json(value).as_bytes());
        fsio::sha256_label(&payload)
    }
}

const PREJOIN_KEYS: &[&str] = &[
    "schema",
    "contract",
    "required",
    "valid",
    "blocking_reason",
    "execution_class",
    "platform",
    "execution_backend",
    "containment_scope",
    "source_generation",
    "workload_root",
    "evidence_root",
    "manifest_sha256",
    "manifest_binding",
    "xtask_path",
    "xtask_sha256",
    "xtask_size",
    "producer_receipt_path",
    "producer_receipt_digest",
    "build_producer_action_id",
    "guest_timeout_secs",
    "broker_timeout_secs",
    "host_descendant_containment_claim",
    "guest_workload_containment_claim",
    "secret_projection",
    "network_enabled",
    "runtime_receipt_joined",
    "complete",
    "acceptance_eligible",
    "release_proof",
    "direct_merge",
    "projection_digest",
];
const TERMINAL_KEYS: &[&str] = &[
    "runtime_terminal_digest",
    "runtime_terminal_shape_digest",
    "runtime_action_id",
    "cleanup_complete",
    "terminal_binding_digest",
];

fn canonical_absolute(value: &Value) -> bool {
    value.as_str().is_some_and(|path| {
        path.starts_with('/')
            && !path.ends_with('/')
            && !path.contains('\0')
            && path[1..].split('/').all(|v| !matches!(v, "" | "." | ".."))
    })
}

pub fn validate_prejoin(selection: Selection, value: &Value, source: &str) -> io::Result<()> {
    let invalid = || data::invalid("native_qemu_projection_record_invalid");
    let mut unsigned = value.clone();
    if let Some(map) = unsigned.as_object_mut() {
        map.remove("projection_digest");
    }
    let manifest = &value["manifest_binding"];
    if !data::keys(value, PREJOIN_KEYS)
        || !data::hex64(source)
        || value["schema"] != selection.schema()
        || value["contract"] != selection.contract()
        || value["execution_class"] != "qemu-guest-contained"
        || value["platform"] != "macos_aarch64"
        || value["execution_backend"] != "qemu_system_aarch64_hvf"
        || value["containment_scope"] != "kagiroi_guest_workload_only"
        || value["source_generation"] != format!("sha256:{source}")
        || value["blocking_reason"] != "not_applicable"
        || [
            "required",
            "valid",
            "complete",
            "guest_workload_containment_claim",
        ]
        .iter()
        .any(|k| value[*k] != true)
        || [
            "host_descendant_containment_claim",
            "secret_projection",
            "network_enabled",
            "runtime_receipt_joined",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ]
        .iter()
        .any(|k| value[*k] != false)
        || !canonical_absolute(&value["workload_root"])
        || !canonical_absolute(&value["evidence_root"])
        || !data::keys(manifest, &["path", "identity", "sha256"])
        || manifest["path"]
            != format!(
                "{}/workload-manifest.json",
                value["workload_root"].as_str().unwrap_or("")
            )
        || manifest["sha256"] != value["manifest_sha256"]
        || [
            "manifest_sha256",
            "xtask_sha256",
            "producer_receipt_digest",
            "build_producer_action_id",
        ]
        .iter()
        .any(|k| !data::digest(&value[*k]))
        || !matches!(
            value["xtask_path"].as_str(),
            Some("out/cargo/debug/xtask" | "out/cargo/release/xtask")
        )
        || value["xtask_size"]
            .as_u64()
            .is_none_or(|n| n == 0 || n > 512 << 20)
        || value["producer_receipt_path"]
            != format!(
                "{}.kagiroi-build-receipt.json",
                value["xtask_path"].as_str().unwrap_or("")
            )
        || value["guest_timeout_secs"] != 180
        || value["broker_timeout_secs"] != 900
        || value["projection_digest"] != selection.digest(&unsigned, false)
    {
        return Err(invalid());
    }
    Ok(())
}

pub fn validate_terminal(
    selection: Selection,
    value: &Value,
    prejoin: &Value,
    source: &str,
) -> io::Result<()> {
    let invalid = || data::invalid("native_qemu_terminal_record_invalid");
    let keys = [PREJOIN_KEYS, TERMINAL_KEYS].concat();
    if !data::keys(value, &keys) {
        return Err(invalid());
    }
    let mut restored = value.clone();
    for key in TERMINAL_KEYS {
        restored.as_object_mut().unwrap().remove(*key);
    }
    restored["runtime_receipt_joined"] = json!(false);
    validate_prejoin(selection, &restored, source)?;
    let mut unsigned = value.clone();
    unsigned
        .as_object_mut()
        .unwrap()
        .remove("terminal_binding_digest");
    if &restored != prejoin
        || value["runtime_receipt_joined"] != true
        || value["cleanup_complete"] != true
        || [
            "runtime_terminal_digest",
            "runtime_terminal_shape_digest",
            "runtime_action_id",
        ]
        .iter()
        .any(|k| !data::digest(&value[*k]))
        || value["terminal_binding_digest"] != selection.digest(&unsigned, true)
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
