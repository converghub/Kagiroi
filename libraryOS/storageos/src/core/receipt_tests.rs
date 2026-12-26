// The real two-plane writer and selector run against FaultDisk.
// Every request deliberately reuses the same channel sequence and token.
use super::super::receipt::Stamp;
use super::super::request::{FileOp, StorageRequest};

fn pending_save() -> StorageRequest {
    StorageRequest {
        slot: 2,
        seq_no: 7,
        user_token: 9,
        namespace_id: NS,
        opcode: abi::storage::StorageOpcode::Write,
        lba: 0,
        block_count: 0,
        file: Some(FileOp::Save),
        payload: Vec::new(),
    }
}

fn assert_answer(data: [u8; 64], receipt: FileSaveReceiptV1) {
    assert_eq!(&data[..32], &receipt.record.payload_digest);
    assert_eq!(&data[32..], &receipt.receipt_digest);
}

#[test]
fn receipt_restores_exact_bytes_but_never_writes_even_if_a_read_fails() {
    const PEER: [u8; 32] = [11; 32];
    for name in [&b"note.index"[..], b"arbitrary.file"] {
        for bytes in [&b""[..], b"a", &[0x35; 1700]] {
            let mut storage = StorageOs::default();
            let mut disk = FaultDisk::default();
            let job = pending_save();
            let receipt = save(&mut storage, &mut disk, name, bytes).unwrap();
            let state = storage.snapshot_state;
            let stamp = Stamp::committed(PEER, &job, state, &receipt).unwrap();
            assert_eq!(core::mem::size_of_val(&stamp), 32);
            let mut fresh = disk.crash(Survivors::Prefix(0));
            let answer = stamp.rebuild(PEER, &job, state, &mut fresh).unwrap();
            assert_answer(answer, receipt);
            assert!(stamp.matches(PEER, &job, state, &answer));
            assert!(!stamp.matches(PEER, &job, state, &[]));
            assert!(!stamp.matches(PEER, &job, state, &[0; 64]));
            for position in 0..64 {
                let mut torn = answer;
                torn[position] ^= 1;
                assert!(!stamp.matches(PEER, &job, state, &torn));
            }
            assert!(fresh.ops >= 2);
            assert_eq!((fresh.writes, fresh.flushes), (0, 0));
            for stop in 1..=fresh.ops {
                let mut failing = disk.crash(Survivors::Prefix(0));
                failing.stop_at_op = Some(stop);
                assert_eq!(stamp.rebuild(PEER, &job, state, &mut failing), None);
                assert_eq!((failing.writes, failing.flushes), (0, 0));
                let mut resumed = failing.crash(Survivors::Prefix(0));
                assert_eq!(stamp.rebuild(PEER, &job, state, &mut resumed), Some(answer));
                assert_eq!((resumed.writes, resumed.flushes), (0, 0));
            }
        }
    }
}

#[test]
fn receipt_rejects_new_owner_descriptor_and_different_or_damaged_generation() {
    let mut storage = StorageOs::default();
    let mut disk = FaultDisk::default();
    let job = pending_save();
    let old = save(&mut storage, &mut disk, b"report", b"same bytes").unwrap();
    let first = storage.snapshot_state;
    let old_stamp = Stamp::committed([41; 32], &job, first, &old).unwrap();
    let new = save(&mut storage, &mut disk, b"report", b"same bytes").unwrap();
    let state = storage.snapshot_state;
    let stamp = Stamp::committed([41; 32], &job, state, &new).unwrap();
    assert_ne!(stamp, old_stamp);
    assert_eq!(new.record.revision, 2);
    let mut fresh = disk.crash(Survivors::Prefix(0));
    assert_eq!(old_stamp.rebuild([41; 32], &job, first, &mut fresh), None);
    assert_eq!(old_stamp.rebuild([41; 32], &job, state, &mut fresh), None);
    assert_eq!(stamp.rebuild([42; 32], &job, state, &mut fresh), None);
    assert_eq!(
        stamp.rebuild(
            [41; 32],
            &job,
            SnapshotState {
                quarantined: true,
                ..state
            },
            &mut fresh
        ),
        None
    );
    for i in 0..10 {
        let mut other = pending_save();
        match i {
            0 => other.seq_no += 1,
            1 => other.user_token += 1,
            2 => other.lba += 1,
            3 => other.slot += 1,
            4 => other.opcode = abi::storage::StorageOpcode::Read,
            5 => other.namespace_id += 1,
            6 => other.file = Some(FileOp::BuildCopy),
            7 => other.file = Some(FileOp::OwnerSave),
            8 => other.block_count += 1,
            _ => other.file = None,
        }
        assert_eq!(stamp.rebuild([41; 32], &other, state, &mut fresh), None);
    }
    assert_eq!((fresh.writes, fresh.flushes), (0, 0));
    let mut fallback = fresh.clone();
    fallback
        .durable
        .get_mut(&state.current.unwrap().plane.start_lba())
        .unwrap()[0] ^= 1;
    assert!(
        matches!(select_authority_snapshot(&mut fallback),Ok(SnapshotSelection::Selected{snapshot,..})
        if Some(snapshot.location)==first.current)
    );
    assert_eq!(stamp.rebuild([41; 32], &job, state, &mut fallback), None);
    fresh.durable.get_mut(&new.record.data_lba).unwrap()[0] ^= 1;
    assert_eq!(stamp.rebuild([41; 32], &job, state, &mut fresh), None);
    assert_eq!((fresh.writes, fresh.flushes), (0, 0));
}

#[test]
fn receipt_still_binds_the_original_sequence_after_compaction() {
    let bound = first_compacting_save();
    let mut storage = StorageOs::default();
    let mut disk = FaultDisk::default();
    for index in 0..=bound {
        let receipt = save(
            &mut storage,
            &mut disk,
            CYCLE_NAMES[index % 3],
            &cycle_content(index),
        )
        .unwrap();
        if index == bound {
            assert!(receipt.compacted);
            assert_eq!(
                storage
                    .authority_journal
                    .records_for(NS, EPOCH)
                    .last()
                    .unwrap()
                    .storage_seq_no,
                0
            );
            let state = storage.snapshot_state;
            let mut fresh = disk.crash(Survivors::Prefix(0));
            let stamp = Stamp::committed([9; 32], &pending_save(), state, &receipt).unwrap();
            assert_answer(
                stamp
                    .rebuild([9; 32], &pending_save(), state, &mut fresh)
                    .unwrap(),
                receipt,
            );
            assert_eq!((fresh.writes, fresh.flushes), (0, 0));
        }
    }
}

#[test]
fn failed_final_flush_does_not_issue_a_receipt_even_with_readable_bytes() {
    let mut stable = FaultDisk::default();
    let mut good = StorageOs::default();
    save(&mut good, &mut stable, b"late", b"probe").unwrap();
    let mut bad = StorageOs::default();
    let mut loss = FaultDisk {
        stop_at_op: Some(stable.ops),
        ..FaultDisk::default()
    };
    assert!(matches!(
        save(&mut bad, &mut loss, b"late", b"probe"),
        Err(FileStoreError::NotCommitted(_))
    ));
    assert!(bad.snapshot_state.quarantined);
    let mut survived = loss.crash(Survivors::Prefix(usize::MAX));
    assert!(matches!(
        select_authority_snapshot(&mut survived),
        Ok(SnapshotSelection::Selected { .. })
    ));
    assert_eq!((survived.writes, survived.flushes), (0, 0));
}

#[test]
fn owner_receipts_require_the_private_opcode_and_valid_owner_names() {
    use abi::storage::owner_file::{MANIFEST, chunk_name, permitted_name};
    let mut storage = StorageOs::default();
    let mut disk = FaultDisk::default();
    let public = pending_save();
    let mut owner = public.without_payload();
    owner.file = Some(FileOp::OwnerSave);
    for name in [
        MANIFEST,
        chunk_name(0, 0).unwrap(),
        chunk_name(1, 1).unwrap(),
    ] {
        assert!(permitted_name(true, &name));
        assert!(!permitted_name(false, &name));
        let receipt = save(&mut storage, &mut disk, &name, b"private fixture").unwrap();
        let state = storage.snapshot_state;
        let stamp = Stamp::committed([41; 32], &owner, state, &receipt).unwrap();
        let mut fresh = disk.crash(Survivors::Prefix(0));
        assert_eq!(stamp.rebuild([41; 32], &public, state, &mut fresh), None);
        assert_answer(
            stamp.rebuild([41; 32], &owner, state, &mut fresh).unwrap(),
            receipt,
        );
        assert_eq!((fresh.writes, fresh.flushes), (0, 0));
    }
}
