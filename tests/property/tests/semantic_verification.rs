use abi::namespace::NamespaceId;
use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, validate_spawn_request_v3};
use libos_common::spawn_request::SpawnRequestBuilderV3;
use libos_common::task::{WaitSet, waitset_without_cancel};
use proptest::prelude::*;

proptest! {
    #[test]
    fn waitset_without_cancel_is_projection(mask in any::<u64>()) {
        let waitset = WaitSet::from_bits_truncate(mask);
        let normalized = waitset_without_cancel(waitset);
        prop_assert_eq!(normalized.bits(), waitset.bits() & !WaitSet::CANCEL.bits());
        prop_assert!(!normalized.contains(WaitSet::CANCEL));
    }

    #[test]
    fn spawn_request_v3_roundtrip_preserves_runtime_policy_and_namespace(
        ns in 1u32..1024,
        runtime_native in any::<bool>(),
        strict_policy in any::<bool>(),
        entry_user in any::<bool>(),
        payload in proptest::collection::vec(any::<u8>(), 1..96),
    ) {
        let mut builder = SpawnRequestBuilderV3::new_relaxed_dev();
        let runtime = if runtime_native { RuntimeId::NATIVE } else { RuntimeId::LINUX };
        let integrity = if strict_policy {
            IntegrityPolicy::REQUIRE_HASH
        } else {
            IntegrityPolicy::ALLOW_UNSIGNED
        };
        let entry_kind = if entry_user { EntryKind::SERVER } else { EntryKind::LIBOS };
        builder
            .set_runtime(runtime)
            .set_integrity_policy(integrity)
            .set_entry_kind(entry_kind)
            .set_namespace_hint(NamespaceId::new(ns))
            .set_image(ImageKind::KEX, payload.as_slice())
            .set_integrity_hash(&[0xAB; 32]);
        if !strict_policy {
            // ALLOW_UNSIGNED path must not carry a hash requirement.
            builder = SpawnRequestBuilderV3::new_relaxed_dev();
            builder
                .set_runtime(runtime)
                .set_integrity_policy(integrity)
                .set_entry_kind(entry_kind)
                .set_namespace_hint(NamespaceId::new(ns))
                .set_image(ImageKind::KEX, payload.as_slice());
        }

        let buf = builder.build().expect("spawn request build");
        let req = validate_spawn_request_v3(buf.as_slice()).expect("spawn request validate");
        prop_assert_eq!(req.header.runtime, runtime);
        prop_assert_eq!(req.header.integrity.policy, integrity);
        prop_assert_eq!(req.header.domain.entry.kind, entry_kind);
        prop_assert_eq!(req.header.namespace_hint, NamespaceId::new(ns));
        prop_assert_eq!(req.header.image.kind, ImageKind::KEX);
    }
}
