mod reader_restart {
    use super::*;
    use abi::storage::reader::{ReaderStateV1, selection as wire};
    const IMAGES: [[u8; 32]; 2] = [[17; 32], [19; 32]];
    const TAG: [u8; 16] = *b"abcdef1234567890";
    const KEEP: &[u8] = b"keep 1 abcdef1234567890";
    const OFF: &[u8] = b"retire 3 abcdef1234567890";

    fn state(s: &mut StorageOs, io: &mut FaultDisk) -> ReaderStateV1 {
        let b = s
            .reader
            .control_with_module(io, &s.file_table, NS, b"status", None)
            .unwrap();
        ReaderStateV1::decode(&b).unwrap()
    }

    fn sample() -> Vec<u8> {
        let mut data = TAG.repeat(125);
        data.push(b'\n');
        data
    }

    fn tested() -> (StorageOs, FaultDisk) {
        let mut s = StorageOs::default();
        let mut disk = FaultDisk::default();
        s.reader
            .restore_selection(&mut disk, &s.file_table, IMAGES)
            .unwrap();
        save(&mut s, &mut disk, &wire::canary_name(TAG), &sample()).unwrap();
        s.reader
            .control_with_module(
                &mut disk,
                &s.file_table,
                NS,
                b"wasm 0 reader-abcdef1234567890",
                Some(wire::MODULE),
            )
            .unwrap();
        for count in 0..wire::MIN_READS {
            let before = disk.ops;
            assert!(matches!(
                s.reader
                    .prepare_selection(&mut disk, &s.file_table, KEEP, 7),
                Err(FileStoreError::ReaderNotReady)
            ));
            assert_eq!(disk.ops, before, "premature keep on {count}");
            assert_eq!(
                s.reader
                    .load(&mut disk, &s.file_table, NS, &wire::canary_name(TAG))
                    .unwrap(),
                sample()
            );
        }
        (s, disk)
    }

    fn write(s: &mut StorageOs, disk: &mut FaultDisk, command: &[u8]) {
        let change = s
            .reader
            .prepare_selection(disk, &s.file_table, command, 7)
            .unwrap();
        save(s, disk, wire::NAME, &change.bytes).unwrap();
        let reply = ReaderStateV1::decode(&change.commit(&mut s.reader)).unwrap();
        assert_eq!(reply, state(s, disk));
    }

    fn load(disk: &FaultDisk) -> (StorageOs, FaultDisk) {
        let (mut s, mut io) = reboot(disk, Survivors::Prefix(0));
        s.reader
            .restore_selection(&mut io, &s.file_table, IMAGES)
            .unwrap();
        (s, io)
    }

    #[test]
    fn retained_query_binds_the_committed_sample_and_never_provisions_or_writes() {
        const READ: &[u8] = b"retained abcdef1234567890";
        let (mut s, mut io) = tested();
        let inspect = |s: &mut StorageOs, io: &mut FaultDisk, ns, command: &[u8]| {
            let before = io.ops;
            let value = s
                .reader
                .control_with_module(io, &s.file_table, ns, command, None);
            assert_eq!(io.ops, before);
            value.map(|v| ReaderStateV1::decode(&v).unwrap())
        };
        assert_eq!(
            inspect(&mut s, &mut io, NS, READ),
            Err(FileStoreError::NotFound)
        );
        write(&mut s, &mut io, KEEP);
        for cold in [false, true] {
            if cold {
                (s, io) = load(&io);
            }
            let expected = state(&mut s, &mut io);
            assert_eq!(expected.generation, if cold { 3 } else { 1 });
            assert_eq!(inspect(&mut s, &mut io, NS, READ), Ok(expected));
            assert!(inspect(&mut s, &mut io, NS + 1, READ).is_err());
            for name in [
                b"retained abcdef1234567891".as_slice(),
                b"retained abcdef1234567890 ",
                b"retained abcdef123456789X",
                b"retained ",
            ] {
                assert!(inspect(&mut s, &mut io, NS, name).is_err());
            }
            assert_eq!(state(&mut s, &mut io), expected);
        }
        write(&mut s, &mut io, OFF);
        assert_eq!(
            inspect(&mut s, &mut io, NS, READ),
            Err(FileStoreError::NotFound)
        );
        s.reader.selection_commit_failed();
        assert!(inspect(&mut s, &mut io, NS, READ).is_err());
    }

    #[test]
    fn power_cuts_at_every_checkpoint_and_retirement_operation_never_mix_versions() {
        for retiring in [false, true] {
            let prepare = || {
                let (mut s, mut io) = tested();
                if retiring {
                    write(&mut s, &mut io, KEEP);
                    (s, io) = load(&io);
                }
                let cmd = if retiring { OFF } else { KEEP };
                let change = s
                    .reader
                    .prepare_selection(&mut io, &s.file_table, cmd, 7)
                    .unwrap();
                (s, io, cmd, change)
            };
            let (mut s, mut io, _, change) = prepare();
            let base = io.ops;
            save(&mut s, &mut io, wire::NAME, &change.bytes).unwrap();
            let total = io.ops - base;
            assert!(total >= 4);
            for stop in 1..=total {
                let (mut s, mut io, cmd, change) = prepare();
                let before = state(&mut s, &mut io);
                io.stop_at_op = Some(io.ops + stop);
                assert!(matches!(
                    save(&mut s, &mut io, wire::NAME, &change.bytes),
                    Err(FileStoreError::NotCommitted(_))
                ));
                s.reader.selection_commit_failed();
                assert!(s.snapshot_state.quarantined);
                assert_eq!(state(&mut s, &mut io), before);
                let n = io.ops;
                assert!(matches!(
                    s.reader.prepare_selection(&mut io, &s.file_table, cmd, 8),
                    Err(FileStoreError::ReaderNotReady)
                ));
                assert_eq!(io.ops, n);
                for survivors in SURVIVOR_CASES {
                    let (mut next, mut cold) = reboot(&io, survivors);
                    if !next.snapshot_state.quarantined {
                        next.reader
                            .restore_selection(&mut cold, &next.file_table, IMAGES)
                            .unwrap();
                    }
                    let outcome = state(&mut next, &mut cold);
                    let epoch = outcome.generation;
                    assert_eq!(
                        outcome.module_digest,
                        if epoch == 3 {
                            wire::module_digest()
                        } else {
                            [0; 32]
                        }
                    );
                    if !next.snapshot_state.quarantined {
                        let previous = if retiring { 3 } else { 0 };
                        let latest = if retiring { 4 } else { 3 };
                        assert!(
                            epoch == previous || (epoch == latest && stop == total),
                            "{retiring} {stop}/{total} {survivors:?} {epoch}"
                        );
                        assert_eq!(
                            load_file(&mut cold, &next.file_table, NS, &wire::canary_name(TAG))
                                .unwrap(),
                            sample()
                        );
                    } else {
                        assert_eq!(epoch, 0);
                    }
                }
            }
        }
    }

    #[test]
    fn the_next_boot_revalidates_the_function_and_reserves_a_new_epoch() {
        let (mut s, mut io) = tested();
        assert!(
            s.reader
                .prepare_selection(&mut io, &s.file_table, b"keep 1 abcdef1234567891", 7)
                .is_err()
        );
        write(&mut s, &mut io, KEEP);
        assert!(
            s.reader
                .prepare_selection(&mut io, &s.file_table, KEEP, 7)
                .is_err()
        );
        assert_eq!(state(&mut s, &mut io).generation, 1);
        let (mut restored, mut next) = load(&io);
        let first = state(&mut restored, &mut next);
        assert_eq!(
            (first.generation, first.candidate_reads, first.module_digest),
            (3, 0, wire::module_digest())
        );
        assert!(
            restored
                .reader
                .restore_selection(&mut next, &restored.file_table, IMAGES)
                .is_err()
        );
        assert!(matches!(
            restored.reader.prepare_selection(
                &mut next,
                &restored.file_table,
                b"retire 1 abcdef1234567890",
                9
            ),
            Err(FileStoreError::ReaderStaleGeneration)
        ));
        assert!(
            restored
                .reader
                .control_with_module(&mut next, &restored.file_table, NS, b"undo 3", None)
                .is_err()
        );
        assert_eq!(
            restored
                .reader
                .load(&mut next, &restored.file_table, NS, &wire::canary_name(TAG))
                .unwrap(),
            sample()
        );
        write(&mut restored, &mut next, OFF);
        let (mut original, mut cold) = load(&next);
        let last = state(&mut original, &mut cold);
        assert_eq!((last.generation, last.module_digest), (4, [0; 32]));
    }

    #[test]
    fn live_replacement_with_equal_bytes_withdraws_once_and_reboot_cannot_reactivate() {
        for cold_start in [false, true] {
            let (mut s, mut io) = tested();
            write(&mut s, &mut io, KEEP);
            if cold_start {
                (s, io) = load(&io);
            }
            let initial = state(&mut s, &mut io);
            let name = wire::canary_name(TAG);
            let old = *find_file(&s.file_table, NS, &name).unwrap();
            s.reader.file_committed(&old);
            let spare = save(&mut s, &mut io, b"other", b"other").unwrap().record;
            s.reader.file_committed(&spare);
            assert_eq!(state(&mut s, &mut io), initial);
            let saved = save(&mut s, &mut io, &name, &sample()).unwrap().record;
            assert_eq!(old.payload_digest, saved.payload_digest);
            assert_eq!(old.revision + 1, saved.revision);
            s.reader.file_committed(&StorageFileRecordV1 {
                namespace_id: NS + 1,
                ..saved
            });
            assert_eq!(state(&mut s, &mut io), initial);
            let ops = io.ops;
            s.reader.file_committed(&saved);
            s.reader.file_committed(&saved);
            assert_eq!(io.ops, ops);
            let off = state(&mut s, &mut io);
            assert_eq!(off.generation, initial.generation + 1);
            assert_eq!(off.faults, 1);
            assert_eq!(off.module_digest, [0; 32]);
            assert_eq!(off.candidate_reads, initial.candidate_reads);
            assert_eq!(
                s.reader.load(&mut io, &s.file_table, NS, &name).unwrap(),
                sample()
            );
            assert_eq!(
                state(&mut s, &mut io).original_reads,
                initial.original_reads + 1
            );
            let (mut b, mut next) = reboot(&io, Survivors::Prefix(0));
            assert!(
                b.reader
                    .restore_selection(&mut next, &b.file_table, IMAGES)
                    .is_err()
            );
            assert_eq!(state(&mut b, &mut next), ReaderStateV1::default());
            // An explicit retirement can still fence the obsolete record.
            let retire = alloc::format!("retire {} abcdef1234567890", off.generation);
            write(&mut s, &mut io, retire.as_bytes());
            let (mut b, mut next) = load(&io);
            let restored = state(&mut b, &mut next);
            assert_eq!(restored.generation, off.generation);
            assert_eq!(restored.module_digest, [0; 32]);
        }
    }

    #[test]
    fn different_images_new_file_revision_and_untrusted_media_cannot_reactivate() {
        let (mut s, mut io) = tested();
        write(&mut s, &mut io, KEEP);
        for case in 0..6 {
            let (mut boot, mut cold) = reboot(&io, Survivors::Prefix(0));
            let mut images = IMAGES;
            match case {
                0 => images.swap(0, 1),
                1 => images[1][31] ^= 1,
                2 => {
                    save(&mut boot, &mut cold, &wire::canary_name(TAG), &sample()).unwrap();
                }
                3 | 4 => {
                    let name = wire::canary_name(TAG);
                    let key = if case == 3 { wire::NAME } else { &name };
                    let r = find_file(&boot.file_table, NS, key).unwrap();
                    cold.durable.get_mut(&r.data_lba).unwrap()[0] ^= 1;
                }
                _ => {
                    let mut raw = load_file(&mut cold, &boot.file_table, NS, wire::NAME).unwrap();
                    raw[24] = b'2'; // a different, syntactically valid tag
                    save(&mut boot, &mut cold, wire::NAME, &raw).unwrap();
                }
            }
            let (mut b, mut io) = reboot(&cold, Survivors::Prefix(0));
            let count = io.writes;
            assert!(
                b.reader
                    .restore_selection(&mut io, &b.file_table, images)
                    .is_err(),
                "{case}"
            );
            assert_eq!(state(&mut b, &mut io).module_digest, [0; 32]);
            assert_eq!(io.writes, count);
        }
    }
}
