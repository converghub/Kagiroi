//! Experimental native call scope (`kernel/src/proc/native_scope.rs`).
#[path = "../src/proc/native_scope.rs"]
mod native_scope;
use abi::native_scope::{
    NATIVE_CLASS_CAP_V1, NATIVE_CLASS_SELF_V1, NATIVE_SCOPE_CONFINED_LIBOS_V1, NATIVE_SCOPE_SET_V1,
};
use abi::syscall::{SYS_EXO_EVENT_SIGNAL, SYS_EXO_KILL, SYS_EXO_WAITSET_WAIT};
use native_scope::NativeScopeTableV1;

const PID: u32 = 0x0010_0123;

#[test]
fn a_scope_only_narrows_and_rejects_unknown_classes() {
    let table = NativeScopeTableV1::<4096>::new();
    assert_eq!(table.narrow(PID, u64::from(NATIVE_CLASS_SELF_V1)), Ok(1));
    // Asking for more classes later keeps the narrower set.
    assert_eq!(table.narrow(PID, 0x1f), Ok(1));
    assert!(!table.admits(PID, SYS_EXO_EVENT_SIGNAL));
    assert_eq!(table.narrow(PID, 0x20), Err(-abi::errno::EINVAL));
    assert_eq!(table.narrow(PID, 0), Ok(0));
    assert!(!table.admits(PID, SYS_EXO_WAITSET_WAIT));
    assert_eq!(table.query(PID), u64::from(NATIVE_SCOPE_SET_V1));
    assert_eq!(table.narrow(0, 1), Err(-abi::errno::EPERM));
}

#[test]
fn a_clone_child_starts_with_its_parent_scope_and_a_reused_slot_starts_clean() {
    let table = NativeScopeTableV1::<4096>::new();
    let child = 0x0020_0456;
    table
        .narrow(PID, u64::from(NATIVE_CLASS_CAP_V1 | NATIVE_CLASS_SELF_V1))
        .unwrap();
    table.inherit(PID, child);
    assert_eq!(table.get(child), Some(3));
    assert!(!table.admits(child, SYS_EXO_KILL));
    // The same slot with another generation never sees the earlier set.
    let reused = child + 0x0010_0000;
    assert_eq!(reused as usize % 4096, child as usize % 4096);
    assert_eq!(table.get(reused), None);
    // An unscoped parent publishes no scope over a stale slot.
    table.inherit(0x0030_0777, child);
    assert_eq!(table.get(child), None);
    assert!(table.admits(child, SYS_EXO_KILL));
}

#[test]
fn an_own_process_scope_admits_only_the_own_form_of_the_image_operations() {
    use abi::image_replacement::{
        IMAGE_BATCH_PREFIX_BYTES_V1, IMAGE_ENDORSEMENT_DIGEST_BYTES_V3, OP_ABORT_V1,
        OP_APPLY_IMAGE_BATCH_V1, OP_BEGIN_V1, OP_ENDORSE_IMAGE_V3, OP_FINISH_IMAGE_V1,
        ROLE_NETWORK_SERVICE_V1,
    };
    use abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1 as NR;
    let table = NativeScopeTableV1::<4096>::new();
    let batch = IMAGE_BATCH_PREFIX_BYTES_V1 as u64;
    // No scope: the previous rules decide, for every form.
    assert!(table.admits_call(
        PID,
        NR,
        &[OP_APPLY_IMAGE_BATCH_V1, 0x2000, 0x1000, 64, 0, 0]
    ));
    table.narrow(PID, u64::from(NATIVE_CLASS_SELF_V1)).unwrap();
    for own in [
        [OP_BEGIN_V1, 0, 0, 0, 0, 0],
        [OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, batch, 0, 0],
        [OP_FINISH_IMAGE_V1, 0, 0x40_1000, 0x7fff_fff0, 0, 0],
        [OP_ABORT_V1, 0, 0, 0, 0, 0],
    ] {
        assert!(table.admits_call(PID, NR, &own), "{own:?}");
    }
    // The server form, the broker form and the server's endorsement stay
    // service calls: an own-process scope never reaches another's image.
    for other in [
        [OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, batch, 0, u64::from(PID)],
        [
            OP_FINISH_IMAGE_V1,
            0,
            0x40_1000,
            0x7fff_fff0,
            0,
            u64::from(PID),
        ],
        [OP_APPLY_IMAGE_BATCH_V1, 0x2000, 0x1000, batch, 0, 0],
        [
            OP_ENDORSE_IMAGE_V3,
            u64::from(PID),
            0x1000,
            IMAGE_ENDORSEMENT_DIGEST_BYTES_V3 as u64,
            7,
            ROLE_NETWORK_SERVICE_V1,
        ],
    ] {
        assert!(!table.admits_call(PID, NR, &other), "{other:?}");
    }
    assert!(!table.admits_call(PID, SYS_EXO_KILL, &[OP_BEGIN_V1, 0, 0, 0, 0, 0]));
}

#[test]
fn confined_calls_need_a_scope_of_the_exact_subject_and_current_class() {
    let table = NativeScopeTableV1::<4096>::new();
    let reused = PID + 4096;
    for subject in [None, Some(0), Some(PID)] {
        assert!(!table.admits_confined(subject, SYS_EXO_WAITSET_WAIT, || panic!("no grant")));
    }
    table
        .narrow(PID, u64::from(NATIVE_SCOPE_CONFINED_LIBOS_V1))
        .unwrap();
    assert!(!table.admits_confined(Some(reused), SYS_EXO_WAITSET_WAIT, || panic!("stale")));
    assert!(table.admits_confined(Some(PID), SYS_EXO_EVENT_SIGNAL, || [0; 6]));
    assert!(!table.admits_confined(Some(PID), SYS_EXO_KILL, || [0; 6]));
    table.narrow(PID, u64::from(NATIVE_CLASS_SELF_V1)).unwrap();
    assert!(!table.admits_confined(Some(PID), SYS_EXO_EVENT_SIGNAL, || [0; 6]));
}
