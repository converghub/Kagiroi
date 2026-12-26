use super::super::qemu_profile::tests::SELECTED;
use super::*;
use std::{cell::Cell, fs, os::unix::fs::PermissionsExt, rc::Rc};

const PPM: &[u8] = b"synthetic scanout, never decoded";

/// The page, pixel and scanout rows of one window and the cursor above it.
fn shared_stream() -> Value {
    let hash = "12".repeat(32);
    let window = json!({"kind":1,"generation":1,"ordinal":19,"attach":3,"transfer":4,"detach":5,
        "readback_fence":6,"flush":7,"gpu_sha256":hash,"commit":11,"buffer":13,"session":8,
        "client":9,"surface":10,"domain":12,"mapping_generation":14,"bytes":256,"segments":2,
        "width":8,"height":8});
    let mut cursor = window.clone();
    cursor["kind"] = json!(2);
    cursor["surface"] = json!(30);
    cursor["buffer"] = json!(31);
    let pixels = json!({"generation":1,"ordinal":19,"readback_fence":6,"gpu_sha256":hash,
        "pixels":921600,"flat_max":0,"edge_max":1,"touched":20});
    json!({"shared_pages":[window,cursor],"surface_scanouts":[window],"window_comparisons":[pixels]})
}

/// A complete synthetic record of a successful capture. It exercises the
/// checks and the custody only; no guest ran.
pub(crate) fn receipt(selection: Selection, prejoin: &Value, action: &str) -> Value {
    let proof = json!({"acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    let join = |mut value: Value, other: &Value| {
        value
            .as_object_mut()
            .unwrap()
            .extend(other.as_object().unwrap().clone());
        value
    };
    let digest = format!("sha256:{}", "b".repeat(64));
    let (pid, identity) = (4242, "synthetic-fixed-qemu-birth");
    let binding = json!({"qemu_process_id":pid,"kernel_sha256":"1".repeat(64),
        "endpoint_binding_digest":"2".repeat(64),"qemu_process_start_identity_digest":"3".repeat(64)});
    let program = join(
        json!({"schema":"kagiroi.dawn_scanout_sequence.v1","script_sha256":SHARED_PROGRAM_SHA256,
            "binding":{"qemu_pid":pid,"kernel_sha256":"1".repeat(64),
                "endpoint_binding_digest":"2".repeat(64),"process_start_identity_digest":"3".repeat(64)}}),
        &proof,
    );
    let frames: Vec<Value> = (1..=3u64)
        .map(|n| {
            json!({"ordinal":n,"background_draw":11+n*5,"ui_draw":12+n*5,"readback":13+n*5,
                "flush":14+n*5,"output_rgb_sha256":digest})
        })
        .collect();
    let stream = join(
        join(
            json!({"schema":"kagiroi.dawn.composition_readback.v2","consumed_chunks":1,"binding":binding,
                "witness":{"generation":1,"blit_fence":10,"readback_fence":11,"surface_width":1280,
                    "surface_height":720,"texture_sha256":digest},"frames":frames}),
            &shared_stream(),
        ),
        &proof,
    );
    let capture = join(
        json!({"schema":"kagiroi.dawn.virgl_scanout.v2","source_generation":prejoin["source_generation"],
            "manifest_sha256":prejoin["manifest_sha256"],"action_id":action,"process_id":pid,
            "process_start_identity":identity,"ppm_sha256":fsio::sha256_label(PPM),"sample":0,
            "verified_scanout_pixels":1280*720,"matched_frame":2,"rgb_sha256":digest,
            "presentable_surface_audit":{"verdict":"pass"},"shared_program":program,"stream":stream}),
        &proof,
    );
    join(
        json!({"schema":"kagiroi.mac_graphics.guest_terminal.v1","contract":selection.contract(),
            "source_generation":prejoin["source_generation"],"action_id":action,
            "manifest_sha256":prejoin["manifest_sha256"],"actual_guest_started":true,
            "process_id":pid,"process_start_identity":identity,
            "capture_error":null,"termination_error":null,"ram_cleanup_error":null,
            "qemu_executable_final_fence":true,"child_terminal_observed":true,"child_custody_finished":true,
            "serial_reader_joined":true,"gtk_actual_surface_proven":false,"gpu_acceleration_proven":false,
            "capture":capture,
            "ram_cleanup":{"reader_worker_joined":true,"qemu_terminal_observed":true,"retained_ram_unlinked":true}}),
        &proof,
    )
}

pub(crate) fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

/// The three files a capture leaves in its evidence directory.
pub(crate) fn write_capture(root: &Path, receipt: &Value) {
    write(&root.join("guest-terminal.json"), &data::encode(receipt));
    write(
        &root.join("dawn-scanout.json"),
        &data::encode(&receipt["capture"]),
    );
    write(&root.join("dawn-scanout-00.ppm"), PPM);
}

fn action() -> String {
    format!("sha256:{}", "b".repeat(64))
}

struct Evidence {
    _temp: tempfile::TempDir,
    root: std::path::PathBuf,
    prejoin: Value,
    receipt: Value,
    deadline: u64,
}
impl Evidence {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let mut prejoin = qemu_profile::tests::fixture(SELECTED);
        prejoin["evidence_root"] = json!(root);
        prejoin.as_object_mut().unwrap().remove("projection_digest");
        prejoin["projection_digest"] = json!(SELECTED.digest(&prejoin, false));
        let receipt = receipt(SELECTED, &prejoin, &action());
        write_capture(&root, &receipt);
        Self {
            _temp: temp,
            root,
            prejoin,
            receipt,
            deadline: hostproc::monotonic_ms() + 10_000,
        }
    }
    fn open(&self) -> io::Result<Runtime> {
        Runtime::open(
            SELECTED,
            &self.prejoin,
            &"a".repeat(64),
            &action(),
            &mut Reader::default(),
            self.deadline,
        )
    }
}

fn rewrite_with_the_original_time(path: &Path) {
    let modified = fs::metadata(path).unwrap().modified().unwrap();
    let bytes = fs::read(path).unwrap();
    crate::test_files::next_file_time();
    fs::write(path, bytes).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

#[test]
fn a_success_needs_every_cleanup_identity_and_capture_field() {
    let prejoin = qemu_profile::tests::fixture(SELECTED);
    let valid = receipt(SELECTED, &prejoin, &action());
    let check = |value: &Value| validate_receipt(SELECTED, value, &prejoin, &action());
    check(&valid).unwrap();
    for key in [
        "schema",
        "contract",
        "source_generation",
        "action_id",
        "manifest_sha256",
        "actual_guest_started",
        "process_id",
        "process_start_identity",
        "qemu_executable_final_fence",
        "child_terminal_observed",
        "child_custody_finished",
        "serial_reader_joined",
        "capture",
        "ram_cleanup",
        "acceptance_eligible",
        "release_proof",
        "direct_merge",
    ] {
        let mut changed = valid.clone();
        changed.as_object_mut().unwrap().remove(key);
        assert!(check(&changed).is_err(), "{key}");
    }
    for (pointer, bad) in [
        ("/ram_cleanup/reader_worker_joined", json!(false)),
        ("/ram_cleanup/qemu_terminal_observed", json!(false)),
        ("/ram_cleanup/retained_ram_unlinked", json!(false)),
        ("/acceptance_eligible", json!(true)),
        ("/capture_error", json!("failed")),
        ("/termination_error", json!("unknown")),
        ("/ram_cleanup_error", json!("unknown")),
        ("/capture/release_proof", json!(true)),
        ("/capture/process_id", json!(4243)),
        ("/capture/verified_scanout_pixels", json!(921_599)),
        ("/capture/matched_frame", json!(4)),
        ("/capture/presentable_surface_audit/verdict", json!("fail")),
        (
            "/capture/shared_program/script_sha256",
            json!("0".repeat(64)),
        ),
        (
            "/capture/shared_program/binding/kernel_sha256",
            json!("9".repeat(64)),
        ),
        ("/capture/stream/consumed_chunks", json!(1025)),
        // The readback fence must be newer than the blit it reads.
        ("/capture/stream/witness/readback_fence", json!(10)),
    ] {
        let mut changed = valid.clone();
        *changed.pointer_mut(pointer).unwrap() = bad;
        assert!(check(&changed).is_err(), "{pointer}");
    }
}

#[test]
fn a_join_retains_the_original_runtime_bytes_and_never_promotes_diagnostic_flags() {
    let evidence = Evidence::new();
    let held = evidence.open().unwrap();
    qemu_profile::validate_terminal(SELECTED, held.value(), &evidence.prejoin, &"a".repeat(64))
        .unwrap();
    assert!(falses(held.value(), PROOF));
    assert_eq!(held.value()["runtime_receipt_joined"], true);
    held.unchanged(evidence.deadline).unwrap();
    rewrite_with_the_original_time(&evidence.root.join("guest-terminal.json"));
    assert!(held.unchanged(evidence.deadline).is_err());
}

#[test]
fn a_join_binds_the_report_and_the_picture_and_rejects_a_late_change_to_the_first_record() {
    let evidence = Evidence::new();
    let report = evidence.root.join("dawn-scanout.json");
    let picture = evidence.root.join("dawn-scanout-00.ppm");
    let mut other = evidence.receipt["capture"].clone();
    other["sample"] = json!(1);
    write(&report, &data::encode(&other));
    assert!(evidence.open().is_err());
    write_capture(&evidence.root, &evidence.receipt);
    write(&picture, b"another picture");
    assert!(evidence.open().is_err());
    write_capture(&evidence.root, &evidence.receipt);
    let held = evidence.open().unwrap();
    let first = evidence.root.join("guest-terminal.json");
    let fired = Rc::new(Cell::new(false));
    let observed = fired.clone();
    let _hook = crate::protected_assets::test_hooks::on_hash(move |path| {
        if path == picture && !observed.replace(true) {
            rewrite_with_the_original_time(&first);
        }
    });
    assert!(held.unchanged(evidence.deadline).is_err());
    assert!(fired.get());
}

#[test]
fn shared_surface_requires_same_frame_client_and_retirement_chain() {
    let stream = shared_stream();
    assert!(super::shared_page_scanout(&stream, qemu_profile::DISPLAY));
    // The samples are counted against the workload's display, not a literal.
    assert!(!super::shared_page_scanout(
        &stream,
        qemu_profile::Display {
            width: 1920,
            height: 1080
        }
    ));
    for (field, bad) in [
        ("client", json!(2)),
        ("surface", json!(10)),
        ("buffer", json!(13)),
        ("generation", json!(2)),
        ("attach", json!(5)),
        ("bytes", json!(255)),
        ("readback_fence", json!(5)),
        ("gpu_sha256", json!("00".repeat(32))),
    ] {
        let mut other = stream.clone();
        other["shared_pages"][1][field] = bad;
        assert!(
            !super::shared_page_scanout(&other, qemu_profile::DISPLAY),
            "{field}"
        );
    }
}
