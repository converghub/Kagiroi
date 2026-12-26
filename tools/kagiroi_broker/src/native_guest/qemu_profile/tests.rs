use super::*;

pub(crate) const SELECTED: Selection = Selection(Qemu::DawnVirglShared);

pub(crate) fn fixture(s: Selection) -> Value {
    let label = format!("sha256:{}", "a".repeat(64));
    let mut value = json!({"schema":s.schema(),"contract":s.contract(),"required":true,"valid":true,
        "blocking_reason":"not_applicable","execution_class":"qemu-guest-contained","platform":"macos_aarch64",
        "execution_backend":"qemu_system_aarch64_hvf","containment_scope":"kagiroi_guest_workload_only",
        "source_generation":label,"workload_root":"/fixture/out/review/workload","evidence_root":"/fixture/out/review/capture",
        "manifest_sha256":label,"manifest_binding":{"path":"/fixture/out/review/workload/workload-manifest.json","identity":{},"sha256":label},
        "xtask_path":"out/cargo/debug/xtask","xtask_sha256":label,"xtask_size":123,
        "producer_receipt_path":"out/cargo/debug/xtask.kagiroi-build-receipt.json","producer_receipt_digest":label,
        "build_producer_action_id":label,"guest_timeout_secs":180,"broker_timeout_secs":900,
        "host_descendant_containment_claim":false,"guest_workload_containment_claim":true,"secret_projection":false,
        "network_enabled":false,"runtime_receipt_joined":false,"complete":true,"acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    value["projection_digest"] = json!(s.digest(&value, false));
    value
}
fn rehash(s: Selection, value: &mut Value, terminal: bool) {
    let key = if terminal {
        "terminal_binding_digest"
    } else {
        "projection_digest"
    };
    value.as_object_mut().unwrap().remove(key);
    value[key] = json!(s.digest(value, terminal));
}

#[test]
fn prejoin_exact_keys_source_and_authority_reject_even_a_rehashed_change() {
    let source = "a".repeat(64);
    let s = SELECTED;
    let value = fixture(s);
    assert!(validate_prejoin(s, &value, &source).is_ok());
    for key in PREJOIN_KEYS {
        let mut changed = value.clone();
        changed[*key] = Value::Null;
        if *key != "projection_digest" {
            rehash(s, &mut changed, false);
        }
        assert!(validate_prejoin(s, &changed, &source).is_err(), "{key}");
    }
    for (key, replacement) in [
        ("secret_projection", json!(true)),
        ("network_enabled", json!(true)),
        ("guest_timeout_secs", json!(181)),
        ("broker_timeout_secs", json!(901)),
        ("execution_class", json!("authority-free-local-diagnostic")),
        ("xtask_size", json!((512u64 << 20) + 1)),
        ("unknown", json!(false)),
        (
            "source_generation",
            json!(format!("sha256:{}", "b".repeat(64))),
        ),
    ] {
        let mut changed = value.clone();
        changed[key] = replacement;
        rehash(s, &mut changed, false);
        assert!(validate_prejoin(s, &changed, &source).is_err(), "{key}");
    }
}

#[test]
fn terminal_rebind_cannot_rewrite_the_original_prejoin() {
    let source = "a".repeat(64);
    let s = SELECTED;
    let prejoin = fixture(s);
    let mut value = prejoin.clone();
    for key in [
        "runtime_terminal_digest",
        "runtime_terminal_shape_digest",
        "runtime_action_id",
    ] {
        value[key] = json!(format!("sha256:{}", "b".repeat(64)));
    }
    value["cleanup_complete"] = json!(true);
    value["runtime_receipt_joined"] = json!(true);
    rehash(s, &mut value, true);
    assert!(validate_terminal(s, &value, &prejoin, &source).is_ok());
    for (key, replacement) in [
        ("cleanup_complete", json!(false)),
        ("runtime_receipt_joined", json!(false)),
        ("runtime_action_id", json!("invalid")),
        ("guest_timeout_secs", json!(181)),
        (
            "manifest_sha256",
            json!(format!("sha256:{}", "c".repeat(64))),
        ),
        ("secret_projection", json!(true)),
        ("extra", json!(false)),
    ] {
        let mut changed = value.clone();
        changed[key] = replacement;
        rehash(s, &mut changed, true);
        assert!(
            validate_terminal(s, &changed, &prejoin, &source).is_err(),
            "{key}"
        );
    }
}

/// The device, the build inputs and the verified pixel counts all come from
/// the workload's one display; at 1280x720 they are the former literals.
#[test]
fn the_workload_derives_device_build_and_limits_from_its_one_display() {
    assert_eq!((DISPLAY.width, DISPLAY.height), (1280, 720));
    assert_eq!(DISPLAY.pixels(), 921_600);
    assert_eq!(DISPLAY.ppm_bytes_limit(), 1280 * 720 * 3 + 8192);
    let profile = SELECTED.profile();
    assert_eq!(
        profile["gpu"],
        "virtio-gpu-gl-pci,id=video0,addr=05.0,iommu_platform=on,disable-legacy=on,edid=off,xres=1280,yres=720"
    );
    assert!(!SELECTED.names_other_display(&profile));
    let inputs = SELECTED.build_inputs();
    assert_eq!(inputs[10], json!(["KAGIROI_FB_MIN_W", "1280"]));
    assert_eq!(inputs[11], json!(["KAGIROI_FB_MIN_H", "720"]));
    let mut other = profile.clone();
    other["gpu"] = json!(
        other["gpu"]
            .as_str()
            .unwrap()
            .replace("xres=1280,yres=720", "xres=1920,yres=1080")
    );
    assert!(SELECTED.names_other_display(&other));
}

#[test]
fn a_device_names_a_display_only_with_one_plain_decimal_pair() {
    assert_eq!(
        Display::of_device("virtio-gpu-pci,xres=1920,yres=1080"),
        Some(Display {
            width: 1920,
            height: 1080
        })
    );
    for device in [
        "arbitrary",
        "xres=1280",
        "yres=720",
        "xres=1280,yres=720,xres=1280",
        "xres=,yres=720",
        "xres=0,yres=720",
        "xres=+1,yres=2",
        "xres=123456,yres=1",
    ] {
        assert_eq!(Display::of_device(device), None, "{device}");
    }
}
