include!("hello_sink_admission.rs");

mod tests {
    use super::*;
    const IMAGE: &[u8] = b"opaque-pinned-image";
    #[test]
    fn gpu_mode_is_exact_request_data_and_generic_strict_image_admission_keeps_empty_argv() {
        use libos_common::spawn_request::SpawnRequestBuilderV2;
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(IMAGE);
        for (args, expected) in [
            (&[][..], Some(abi::gpu_arm::Mode::CpuClose)),
            (&["--arm-close"][..], Some(abi::gpu_arm::Mode::ArmClose)),
            (
                &["--scanout-close"][..],
                Some(abi::gpu_arm::Mode::ScanoutClose),
            ),
            (
                &["--frame-cycle-close"][..],
                Some(abi::gpu_arm::Mode::FrameCycleClose),
            ),
            (&["--frame-cycle-close", "--scanout-close"][..], None),
            (&["--frame-cycle-close "][..], None),
            (&["--scanout-close", "--mapped-dma-close"][..], None),
            (&["--scanout-close "][..], None),
            (
                &["--negative-fault-close"][..],
                Some(abi::gpu_arm::Mode::NegativeFaultClose),
            ),
            (&["--negative-fault-close", "--arm-close"][..], None),
            (&["--negative-fault-close "][..], None),
            (
                &["--mapped-dma-close"][..],
                Some(abi::gpu_arm::Mode::MappedDmaClose),
            ),
            (&["--mapped-dma-close", "--arm-close"][..], None),
            (&["--mapped-dma-close", "--mapped-dma-close"][..], None),
            (&["--mapped-dma-close "][..], None),
            (&["--arm-close", "--arm-close"][..], None),
            (&["--arm-close "][..], None),
            (&["--arm"][..], None),
            (&["host_admitted=true"][..], None),
        ] {
            let mut builder = SpawnRequestBuilderV2::new();
            builder
                .set_runtime(RuntimeId::LINUX)
                .set_entry_kind(EntryKind::LIBOS)
                .set_sandbox_service(SandboxServiceKind::USER)
                .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
                .set_integrity_hash(&digest)
                .set_image(ImageKind::KEX, IMAGE);
            for arg in args {
                builder.add_arg(arg);
            }
            let bytes = builder.build().unwrap();
            let req = abi::spawn::validate_spawn_request_v2(&bytes).unwrap();
            assert_eq!(gpu_mode(&req), expected);
            assert_eq!(
                allows_identity(
                    &req,
                    IMAGE,
                    &digest.into(),
                    ImageKind::KEX,
                    RuntimeId::LINUX
                ),
                args.is_empty()
            );
        }
    }

    #[test]
    fn legacy_v1_dedicated_gpu_image_is_denied_before_creation() {
        assert!(gpu_image_requires_v2(IMAGE, IMAGE));
        assert!(!gpu_image_requires_v2(b"other", IMAGE));
        assert!(!gpu_image_requires_v2(IMAGE, &[]));
        let source = include_str!("request_v1.rs");
        let guard = source
            .find("hello_sink_admission::gpu_image_requires_v2")
            .unwrap();
        let create = source
            .find("let creating_owner = match create_with_spawn_stdout_sink(")
            .unwrap();
        assert!(guard < create, "V1 must deny before any creation effect");
    }
    #[test]
    fn dedicated_gpu_image_requires_admission_even_when_request_posture_is_wrong() {
        use libos_common::spawn_request::SpawnRequestBuilderV2;
        for case in 0..3 {
            let mut builder = SpawnRequestBuilderV2::new();
            builder
                .set_runtime(RuntimeId::LINUX)
                .set_entry_kind(EntryKind::LIBOS)
                .set_sandbox_service(SandboxServiceKind::USER)
                .set_image(ImageKind::KEX, IMAGE);
            if case == 1 {
                builder.add_env("UNADMITTED=1");
            }
            if case == 2 {
                builder.set_image(ImageKind::KEX, b"other-image");
            }
            let payload = builder.build().unwrap();
            let request = abi::spawn::validate_spawn_request_v2(&payload).unwrap();
            assert_eq!(requires_gpu_admission(&request, IMAGE), case != 2);
            assert!(!requires_gpu_admission(&request, &[]));
        }
    }
    #[test]
    fn hello_observation_rejects_request_authority_and_image_expansion() {
        use abi::spawn::{BudgetSpecV1, EventRingSpecV1, IMAGE_REF_FLAG_PATH_REF};
        use libos_common::spawn_request::SpawnRequestBuilderV2;
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(IMAGE);
        for case in 0..18 {
            let mut builder = SpawnRequestBuilderV2::new();
            builder
                .set_runtime(RuntimeId::LINUX)
                .set_entry_kind(EntryKind::LIBOS)
                .set_sandbox_service(SandboxServiceKind::USER)
                .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
                .set_integrity_hash(&digest)
                .set_image(ImageKind::KEX, IMAGE);
            match case {
                0 => {
                    builder.set_image(ImageKind::KEX, b"another-kex");
                }
                1 => {
                    builder.set_integrity_hash(&[0; 32]);
                }
                2 => {
                    builder.set_image_with_flags(ImageKind::KEX, IMAGE, IMAGE_REF_FLAG_PATH_REF);
                }
                3 => {
                    builder.set_image(ImageKind::ELF, IMAGE);
                }
                4 => {
                    builder.set_runtime(RuntimeId::NATIVE);
                }
                5 => {
                    builder.set_sandbox_service(SandboxServiceKind::DISPLAY);
                }
                6 => {
                    builder.add_arg("hello");
                }
                7 => {
                    builder.add_env("HOME=/");
                }
                8 => {
                    builder.set_cwd("/");
                }
                9 => {
                    builder.set_rootfs_path("/", None);
                }
                10 => {
                    builder.set_namespace_hint(abi::namespace::NamespaceId(7));
                }
                11 => {
                    builder.add_required_cap(1, 1, Default::default());
                }
                12 => {
                    builder.add_optional_cap(1, 1, Default::default());
                }
                13 => {
                    builder.add_event_ring(EventRingSpecV1::default());
                }
                14 => {
                    builder.set_budget(BudgetSpecV1 {
                        mem_bytes: 4096,
                        ..Default::default()
                    });
                }
                15 => {
                    builder.set_integrity_hash(&[]);
                }
                16 => {
                    builder.add_mount(abi::spawn::MountKind::BIND, 0, "/src", "/dst", "", None);
                }
                17 => {
                    builder.set_entry_kind(EntryKind::NATIVE);
                }
                _ => unreachable!(),
            }
            let payload = builder.build().unwrap();
            if let Ok(request) = abi::spawn::validate_spawn_request_v2(&payload) {
                assert!(
                    !allows_identity(
                        &request,
                        IMAGE,
                        &digest.into(),
                        ImageKind::KEX,
                        RuntimeId::LINUX
                    ),
                    "case {case}"
                );
            }
        }
    }

    #[test]
    fn exact_identity_request_is_allowed() {
        use libos_common::spawn_request::SpawnRequestBuilderV2;
        let digest = [42; 32];
        let mut builder = SpawnRequestBuilderV2::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_image(ImageKind::KEX, IMAGE)
            .set_integrity_hash(&digest);
        let payload = builder.build().unwrap();
        let req = abi::spawn::validate_spawn_request_v2(&payload).unwrap();
        assert!(allows_identity(
            &req,
            IMAGE,
            &digest,
            ImageKind::KEX,
            RuntimeId::LINUX
        ));
        assert!(!allows_identity(
            &req,
            b"other",
            &digest,
            ImageKind::KEX,
            RuntimeId::LINUX
        ));
        assert!(!allows_identity(
            &req,
            IMAGE,
            &[0; 32],
            ImageKind::KEX,
            RuntimeId::LINUX
        ));
        assert!(!allows(&req, IMAGE));
        assert!(!allows_endpoint_mmio_probe(&req, IMAGE));
    }

    #[test]
    fn linux_probe_requires_exact_request_and_rejects_native_admission() {
        use libos_common::spawn_request::SpawnRequestBuilderV2;
        let digest = [42; 32];
        for case in 0..6 {
            let mut builder = SpawnRequestBuilderV2::new();
            builder
                .set_runtime(RuntimeId::LINUX)
                .set_image(ImageKind::KEX, IMAGE)
                .set_integrity_hash(&digest);
            match case {
                0 => {}
                1 => {
                    builder.set_runtime(RuntimeId::NATIVE);
                }
                2 => {
                    builder.add_arg("expanded");
                }
                3 => {
                    builder.set_namespace_hint(abi::namespace::NamespaceId(7));
                }
                4 => {
                    builder.add_required_cap(1, 1, Default::default());
                }
                5 => {
                    builder.set_integrity_hash(&[0; 32]);
                }
                _ => unreachable!(),
            }
            let bytes = builder.build().unwrap();
            let request = abi::spawn::validate_spawn_request_v2(&bytes).unwrap();
            assert_eq!(
                allows_identity(&request, IMAGE, &digest, ImageKind::KEX, RuntimeId::LINUX),
                case == 0
            );
            assert!(!allows_endpoint_mmio_probe(&request, b"unverified-kex"));
        }
    }

    #[test]
    fn pinned_hello_hotload_elf_requires_exact_bytes_digest_and_existing_authority_posture() {
        use libos_common::spawn_request::SpawnRequestBuilderV2;
        use sha2::{Digest, Sha256};
        // Posture fixture only: actual ELF loading remains the existing loader's job.
        const PINNED: &[u8] = b"\x7fELFfixed-hello-hotload-candidate";
        let pinned_digest = Sha256::digest(PINNED);
        for case in 0..9 {
            let mut builder = SpawnRequestBuilderV2::new();
            builder
                .set_runtime(RuntimeId::LINUX)
                .set_entry_kind(EntryKind::LIBOS)
                .set_sandbox_service(SandboxServiceKind::USER)
                .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
                .set_image(ImageKind::ELF, PINNED)
                .set_integrity_hash(&pinned_digest);
            match case {
                0 => {}
                1 => {
                    builder.set_image(ImageKind::ELF, b"\x7fELFother");
                }
                2 => {
                    builder.set_integrity_hash(&[0; 32]);
                }
                3 => {
                    builder.add_arg("extra");
                }
                4 => {
                    builder.add_env("MODE=other");
                }
                5 => {
                    builder.add_required_cap(1, 1, Default::default());
                }
                6 => {
                    builder.set_runtime(RuntimeId::NATIVE);
                }
                7 => {
                    builder.set_image(ImageKind::KEX, PINNED);
                }
                8 => {
                    builder.set_rootfs_path("/", None);
                }
                _ => unreachable!(),
            }
            let payload = builder.build().unwrap();
            let req = abi::spawn::validate_spawn_request_v2(&payload).unwrap();
            assert_eq!(allows_pinned_elf(&req, PINNED), case == 0, "case {case}");
            assert!(!allows_pinned_elf(&req, &[]));
            assert!(!allows_pinned_elf(&req, IMAGE));
        }
    }
}
