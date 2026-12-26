#[path = "../src/drivers/input/virtio_input/bound_input_contract.rs"]
mod bound_input_contract;

use abi::capability::CapToken;
use abi::endpoint_mmio::Descriptor;
use abi::iommu_bootinfo::InputTransportEntryV2;
use bound_input_contract::{BoundInputPreparationV1, checked_bound_pair, checked_bound_roles};

#[test]
fn graphics_irq_stop_obligation_cannot_be_satisfied_without_a_closed_output() {
    assert!(!bound_input_contract::graphics_retirement_ready(
        true, true, true, None,
    ));
    // No graphics IRQ means this input owner has no graphics stop obligation.
    assert!(bound_input_contract::graphics_retirement_ready(
        false, false, false, None,
    ));
}

// Native fixtures test admission only; these bytes are not hardware authority.
fn pair() -> ([InputTransportEntryV2; 2], [Descriptor; 2]) {
    let entries = core::array::from_fn(|index| InputTransportEntryV2 {
        binding: CapToken {
            res_id: 0xf000_0010 + index as u32,
            rights: 3,
            mac: 20 + index as u64,
        },
        endpoint: 24 + index as u32,
        endpoint_resource: 0xf000_0100 + index as u32,
        endpoint_incarnation: 4 + index as u64,
        virtual_start: 0x0000_0003_3600_0000 + index as u64 * 0x1_0000,
        byte_len: 16384,
        common_offset: 0,
        common_len: 56,
        notify_offset: 12288,
        notify_len: 4096,
        notify_multiplier: 4,
        isr_offset: 4096,
        isr_len: 1,
        device_offset: 8192,
        device_len: 136,
    });
    let descriptors = core::array::from_fn(|index| Descriptor {
        version: abi::endpoint_mmio::VERSION,
        size: core::mem::size_of::<Descriptor>() as u16,
        flags: abi::endpoint_mmio::DEVICE_NX_FLAGS,
        generation: 9 + index as u64,
        endpoint_resource: entries[index].endpoint_resource,
        endpoint: entries[index].endpoint,
        virtual_start: entries[index].virtual_start,
        byte_len: u64::from(entries[index].byte_len),
        permissions: 3,
        page_count: 4,
        endpoint_incarnation: entries[index].endpoint_incarnation,
        address_space_incarnation: 8,
    });
    (entries, descriptors)
}

#[test]
fn exact_pair_accepts_both_orders_without_claiming_activation() {
    let (mut entries, mut descriptors) = pair();
    assert_eq!(checked_bound_pair(&entries, &descriptors), Ok(()));
    entries.swap(0, 1);
    descriptors.swap(0, 1);
    assert_eq!(checked_bound_pair(&entries, &descriptors), Ok(()));
}

#[test]
fn incomplete_or_reordered_observation_is_rejected() {
    let (entries, mut descriptors) = pair();
    assert!(checked_bound_pair(&entries[..1], &descriptors).is_err());
    assert!(checked_bound_pair(&entries, &descriptors[..1]).is_err());
    assert!(checked_bound_pair(&[], &[]).is_err());
    descriptors.swap(0, 1);
    assert!(checked_bound_pair(&entries, &descriptors).is_err());
}

#[test]
fn stale_partial_read_only_and_peer_descriptors_are_rejected() {
    let (entries, descriptors) = pair();
    let mutations: [fn(&mut Descriptor); 8] = [
        |d| d.endpoint += 1,
        |d| d.endpoint_resource += 1,
        |d| d.endpoint_incarnation += 1,
        |d| d.generation = 0,
        |d| d.permissions = 1,
        |d| d.page_count -= 1,
        |d| d.virtual_start += 4096,
        |d| d.address_space_incarnation += 1,
    ];
    for mutate in mutations {
        let mut bad = descriptors;
        mutate(&mut bad[0]);
        assert!(checked_bound_pair(&entries, &bad).is_err());
    }
}

#[test]
fn endpoint_binding_and_address_aliases_are_rejected() {
    let (entries, descriptors) = pair();
    for mutation in 0..6 {
        let mut bad_entries = entries;
        let mut bad_descriptors = descriptors;
        match mutation {
            0 => {
                bad_entries[1].endpoint = entries[0].endpoint;
                bad_descriptors[1].endpoint = entries[0].endpoint;
            }
            1 => {
                bad_entries[1].endpoint_resource = entries[0].endpoint_resource;
                bad_descriptors[1].endpoint_resource = entries[0].endpoint_resource;
            }
            2 => bad_entries[1].binding.res_id = entries[0].binding.res_id,
            3 => bad_entries[1].binding.res_id = entries[0].endpoint_resource,
            4 => bad_entries[0].binding.res_id = entries[1].endpoint_resource,
            5 => {
                bad_entries[1].virtual_start = entries[0].virtual_start + 4096;
                bad_descriptors[1].virtual_start = bad_entries[1].virtual_start;
            }
            _ => unreachable!(),
        }
        assert!(checked_bound_pair(&bad_entries, &bad_descriptors).is_err());
    }
}

#[test]
fn canonical_roles_require_distinct_keyboard_and_pointer() {
    let keyboard = (true, false, false);
    for pointer in [
        (true, false, true),
        (true, true, false),
        (false, true, false),
    ] {
        assert_eq!(checked_bound_roles([keyboard, pointer]), Ok(()));
        assert_eq!(checked_bound_roles([pointer, keyboard]), Ok(()));
    }
    for invalid in [
        [keyboard, keyboard],
        [(true, false, true), (true, true, false)],
        [(false, false, false), keyboard],
        [(false, false, false), (false, false, true)],
    ] {
        assert!(checked_bound_roles(invalid).is_err());
    }
}

#[test]
fn success_and_failure_both_forbid_preparation_replay() {
    for succeeded in [true, false] {
        let state = BoundInputPreparationV1::new();
        assert!(!state.attempted());
        assert!(!state.ready());
        state.begin().unwrap();
        assert!(!state.ready());
        assert!(state.begin().is_err());
        state.finish(succeeded);
        assert_eq!(state.ready(), succeeded);
        assert!(state.attempted());
        assert!(state.begin().is_err());
    }
}

#[test]
fn unwinding_attempt_remains_resident_and_cannot_replay() {
    let state = BoundInputPreparationV1::new();
    let result = std::panic::catch_unwind(|| {
        state.begin().unwrap();
        panic!("modeled queue setup unwind");
    });
    assert!(result.is_err());
    assert!(state.attempted());
    assert!(state.begin().is_err());
}

#[test]
fn first_preparation_failure_retains_frontier_resource_and_observed_result() {
    use libos_common::input_target_window::{
        PreparationFrontierV1 as F, PreparationResultKindV1 as K,
    };
    for raw in [false, true] {
        let state = BoundInputPreparationV1::new();
        state.begin().unwrap();
        state.enter(F::DmaRegistration, 1, 0x40000002).unwrap();
        if raw {
            state.note_kernel_failure(-16);
        } else {
            state.note_libos_failure(libos_common::Error::IOError);
        }
        // A later observation or success suffix cannot overwrite the prefix.
        state.note_kernel_failure(-1);
        state.note_libos_failure(libos_common::Error::NotFound);
        assert!(state.enter(F::QueueEnable, 0, 1).is_err());
        let failure = state
            .finish(true)
            .expect("observed failure cannot become ready");
        assert!(!state.ready());
        assert_eq!(failure.frontier, F::DmaRegistration);
        assert_eq!(failure.slot, 1);
        assert_eq!(failure.resource, 0x40000002);
        assert_eq!(
            failure.result_kind,
            if raw {
                K::KernelStatus
            } else {
                K::CanonicalLibosError
            }
        );
        assert_eq!(failure.observed_status, if raw { -16 } else { 5 });
        assert!(state.finish(false).is_none());
        assert!(state.begin().is_err());
    }
}

#[test]
fn frontier_without_status_does_not_classify_or_reconstruct_the_failure() {
    use libos_common::input_target_window::{
        PreparationFrontierV1 as F, PreparationResultKindV1 as K,
    };
    let state = BoundInputPreparationV1::new();
    assert!(state.enter(F::IrqBind, 0, 1).is_err());
    state.begin().unwrap();
    assert!(state.enter(F::IrqBind, 3, 1).is_err());
    state.enter(F::EvidenceMapping, 2, 0).unwrap();
    state.note_kernel_failure(0);
    let failure = state.finish(false).unwrap();
    assert_eq!(failure.frontier, F::EvidenceMapping);
    assert_eq!(failure.result_kind, K::NoStatusObserved);
    assert_eq!(failure.observed_status, 0);
    assert!(!state.ready());
}

#[path = "../src/drivers/input/virtio_input/root_graphics_observation.rs"]
mod root_graphics_observation;
