use super::*;

#[test]
fn gate_records_are_summarized_signed_stored_and_written_into_the_image_index() {
    use crate::gate::{attest, store_gate};
    use crate::image::{ImageAt, build_image, update_image};
    use kagiroi_pkg_format::image_read::{ImageReader as FormatReader, ReadAt, ReadLimits};
    let fx = Fixture::new();
    let hello = fx.pack_hello("1.0", b"one");
    let id = Sha256Digest::of(&fs::read(hello.join("manifest.toml")).unwrap());
    let records = fx.path("gate-records.jsonl");
    let row = |id: &str, gate: &str, result: &str, t: f64, subject: serde_json::Value| {
        let mut row = serde_json::json!({"schema": "kagiroi.agent.gate_record.v1", "id": id, "gate": gate,
            "result": result, "t": t, "subject": subject});
        if gate == "clone_compare" {
            // kagiroi-host の比べの形（c9b5eca）: 壊していないと目的を分けて持つ。
            row["inputs"] = serde_json::json!({"method": "clone_vm_probe_compare",
                "regression": result, "purpose": "pass", "expect": "3 乗"});
        }
        row.to_string()
    };
    let lines = [
        row(
            "gr-000000000001",
            "host_check",
            "fail",
            1.0,
            serde_json::json!({"package": "hello", "version": "1.0"}),
        ),
        row(
            "gr-000000000002",
            "host_check",
            "pass",
            2.0,
            serde_json::json!({"package": "hello", "version": "1.0"}),
        ),
        // 別の版（2.0）の新しい記録や、版の無い記録は、1.0 の要約に使わない。
        row(
            "gr-00000000000a",
            "host_check",
            "fail",
            9.0,
            serde_json::json!({"package": "hello", "version": "2.0"}),
        ),
        row(
            "gr-00000000000b",
            "host_check",
            "fail",
            9.5,
            serde_json::json!({"package": "hello"}),
        ),
        row(
            "gr-000000000003",
            "delivered_to_store",
            "pass",
            3.0,
            serde_json::json!({"package": "hello", "package_id": id.to_hex(), "rootfs_sha256": "aa"}),
        ),
        row(
            "gr-000000000004",
            "clone_compare",
            "pass",
            4.0,
            serde_json::json!({"package": "hello", "candidate_rootfs_sha256": "bb"}),
        ),
        row(
            "gr-000000000005",
            "clone_compare",
            "pass",
            5.0,
            serde_json::json!({"package": "hello", "candidate_rootfs_sha256": "aa"}),
        ),
        row(
            "gr-000000000006",
            "host_check",
            "pass",
            6.0,
            serde_json::json!({"package": "other"}),
        ),
    ];
    fs::write(&records, lines.join("\n") + "\n").unwrap();
    let attested = attest(&records, &hello, &fx.path("gate")).unwrap();
    assert_eq!(attested["delivered"], "pass");
    assert_eq!(attested["host_check"], "pass");
    assert_eq!(attested["vm_compare"], "pass");
    assert_eq!(attested["compare_method"], "clone_vm_probe_compare");
    assert_eq!(attested["compare_is_vm"], true);
    assert_eq!(attested["purpose"], "pass");
    assert_eq!(attested["expect"], "3 乗");
    assert_eq!(attested["purpose_passed"], true);
    // 何で合わせたかも残る（host_check は名前と版、比較は届けた rootfs）。
    assert_eq!(attested["host_check_key"], "version");
    assert_eq!(attested["compare_key"], "rootfs");
    // 別の版（1.0）の合格の記録しか無い 3.0 は、ホストの検査も比較も「記録なし」で、判定は確認待ち。
    {
        use kagiroi_pkg_format::policy::{Autonomy, Change, Decision, judge};
        let two = fx.pack_hello("3.0", b"three-for-gate");
        let two_id = Sha256Digest::of(&fs::read(two.join("manifest.toml")).unwrap());
        let records2 = fx.path("gate-records-2.jsonl");
        let lines2 = [
            row(
                "gr-000000000101",
                "host_check",
                "pass",
                1.0,
                serde_json::json!({"package": "hello", "version": "1.0"}),
            ),
            row(
                "gr-000000000102",
                "clone_compare",
                "pass",
                2.0,
                serde_json::json!({"package": "hello", "version": "1.0"}),
            ),
            row(
                "gr-000000000103",
                "delivered_to_store",
                "pass",
                3.0,
                serde_json::json!({"package": "hello", "package_id": two_id.to_hex()}),
            ),
        ];
        fs::write(&records2, lines2.join("\n") + "\n").unwrap();
        let other = attest(&records2, &two, &fx.path("gate-2")).unwrap();
        assert_eq!(other["host_check"], "missing");
        assert_eq!(other["vm_compare"], "missing");
        assert!(other["host_check_key"].is_null());
        let (summary, _, _) = crate::gate::read_gate(&fx.path("gate-2")).unwrap();
        let record = summary.to_policy(true);
        let manifest = crate::pack::read_package(&two, crate::store::TRUSTED_KEYS)
            .unwrap()
            .manifest;
        let change = |gate| {
            judge(
                // 前の版も同じ権限（新しく入るパッケージの権限の条件は、ここでは見ない）。
                &Change {
                    previous: Some(&manifest),
                    next: &manifest,
                    next_id: two_id,
                    verified: true,
                    gate,
                    rollback: true,
                    rolled_back: None,
                },
                Autonomy::AutoWithinScope,
            )
        };
        assert_eq!(change(Some(&record)).decision, Decision::Confirm);
        // 同じ版（3.0）の合格の記録があれば、ホストの検査も比較も合格で auto。
        let records3 = fx.path("gate-records-3.jsonl");
        let lines3 = [
            row(
                "gr-000000000201",
                "host_check",
                "pass",
                1.0,
                serde_json::json!({"package": "hello", "version": "3.0"}),
            ),
            row(
                "gr-000000000202",
                "clone_compare",
                "pass",
                2.0,
                serde_json::json!({"package": "hello", "package_id": two_id.to_hex()}),
            ),
            row(
                "gr-000000000203",
                "delivered_to_store",
                "pass",
                3.0,
                serde_json::json!({"package": "hello", "package_id": two_id.to_hex()}),
            ),
        ];
        fs::write(&records3, lines3.join("\n") + "\n").unwrap();
        let same = attest(&records3, &two, &fx.path("gate-3")).unwrap();
        assert_eq!(
            (same["host_check"].as_str(), same["vm_compare"].as_str()),
            (Some("pass"), Some("pass"))
        );
        assert_eq!(
            (
                same["host_check_key"].as_str(),
                same["compare_key"].as_str()
            ),
            (Some("version"), Some("package_id"))
        );
        let (summary, _, _) = crate::gate::read_gate(&fx.path("gate-3")).unwrap();
        let judged = change(Some(&summary.to_policy(true)));
        assert_eq!(judged.decision, Decision::Auto, "{judged:?}");
    }
    // いちばん新しい記録だけ（host_check は 2、比較は届けた rootfs と同じ 5）。
    assert_eq!(
        attested["records"],
        serde_json::json!(["gr-000000000002", "gr-000000000003", "gr-000000000005"])
    );
    // 記録の無いパッケージは missing。
    let other = fx.pack_tool();
    let missing = attest(&records, &other, &fx.path("gate-tool")).unwrap();
    assert_eq!(missing["delivered"], "missing");
    let store_root = fx.path("store");
    Store::init(&store_root, Arch::Aarch64, &[], &[hello]).unwrap();
    let store = Store::open(&store_root).unwrap();
    // 置き場に無いパッケージの要約は登録できない。
    assert!(store_gate(&store, &fx.path("gate-tool")).is_err());
    store_gate(&store, &fx.path("gate")).unwrap();
    store_gate(&store, &fx.path("gate")).unwrap();
    let image = fx.path("store.img");
    build_image(&store, &image).unwrap();
    struct File(Vec<u8>);
    impl ReadAt for File {
        fn read_exact_at(
            &mut self,
            offset: u64,
            out: &mut [u8],
        ) -> Result<(), kagiroi_pkg_format::image_read::ImageReadError> {
            let start = offset as usize;
            out.copy_from_slice(&self.0[start..start + out.len()]);
            Ok(())
        }
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
    }
    let limits = ReadLimits {
        whole_bytes: 1 << 20,
        window_bytes: 1 << 16,
    };
    let mut reader = FormatReader::open(File(fs::read(&image).unwrap()), limits).unwrap();
    let record = reader.gate_record(&id, TRUSTED_KEYS).unwrap().unwrap();
    assert!(record.signature_ok && record.host_checks_passed && record.vm_compare_passed);
    // 書き足しても関門の行は残る。
    let hello2 = fx.pack_hello("2.0", b"two");
    store.commit(Profile::User, &[hello2], &[]).unwrap();
    update_image(&store, &ImageAt::file(&image)).unwrap();
    let mut reader = FormatReader::open(File(fs::read(&image).unwrap()), limits).unwrap();
    assert!(
        reader
            .gate_record(&id, TRUSTED_KEYS)
            .unwrap()
            .unwrap()
            .signature_ok
    );
}
