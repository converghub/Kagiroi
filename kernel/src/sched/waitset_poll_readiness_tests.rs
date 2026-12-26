// The production rescan and live channel/bell facts. The registry and
// device stand-ins below make no claim about user copies, SMP or guest I/O.
#[cfg(test)]
mod poll_readiness_contract {
    use super::{COHORT_WAITSET_TEST_LOCK, RegisteredEmptyWaitFixture};
    use crate::bell;
    use crate::sync::Mutex;
    use alloc::{collections::BTreeMap, string::String, sync::Arc, vec::Vec};

    // The Kernel's readiness facts (`abi::poll_arm::READY_*_V1`, stage EP).
    const READY_IN: u32 = abi::poll_arm::READY_READ_V1 as u32;
    const READY_PRI: u32 = abi::poll_arm::READY_URGENT_V1 as u32;
    const READY_OUT: u32 = abi::poll_arm::READY_WRITE_V1 as u32;
    const READY_ERR: u32 = abi::poll_arm::READY_ERR_V1 as u32;
    const READY_HUP: u32 = abi::poll_arm::READY_HUP_V1 as u32;
    const READY_RDHUP: u32 = abi::poll_arm::READY_READ_END_V1 as u32;
    const FD_STDIN: i32 = 0;
    #[derive(Clone)]
    struct Handle {
        owner: u32,
        readable: Result<bool, isize>,
    }
    impl Handle {
        fn ready(&self, pid: u32) -> Result<bool, isize> {
            assert_eq!(pid, self.owner, "provider called before owner admission");
            self.readable
        }
    }
    fn admit_device(pid: u32, handle: &Handle) -> bool {
        handle.owner == pid
    }
    #[derive(Clone)]
    enum FdKind {
        FidoRaw {
            handle: Handle,
        },
        File,
        Bell {
            bell: Arc<Mutex<bell::Bell>>,
            end: bell::End,
        },
        Channel {
            channel: Arc<crate::channel::Channel>,
            end: bell::End,
        },
        PidFd {
            target_pid: u32,
        },
        EphemeralPrivateFile {
            path: String,
            generation: u64,
            consumer_tgid: u32,
            len: usize,
        },
    }
    impl core::fmt::Debug for FdKind {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            core::fmt::Debug::fmt(&core::mem::discriminant(self), f)
        }
    }

    struct FdEntry {
        kind: FdKind,
    }
    #[derive(Default)]
    struct FdTable(BTreeMap<i32, FdEntry>);
    impl FdTable {
        fn get(&self, fd: i32) -> Option<&FdEntry> {
            self.0.get(&fd)
        }
    }
    #[derive(Default)]
    struct State {
        fds: FdTable,
    }
    static STATES: Mutex<BTreeMap<u32, State>> = Mutex::new(BTreeMap::new());
    fn with_state_mut<R>(pid: u32, action: impl FnOnce(&mut State) -> R) -> R {
        action(STATES.lock().entry(pid).or_default())
    }
    fn with_fds<R>(pid: u32, action: impl FnOnce(&mut FdTable) -> R) -> R {
        with_state_mut(pid, |st| action(&mut st.fds))
    }
    fn target_ended(pid: u32) -> bool {
        pid == 9
    }
    fn linux_compat_ephemeral_private_file_open_v1(
        pid: u32,
        _: &str,
    ) -> Result<(u64, u32, usize), ()> {
        Ok((1, pid, 7))
    }
    mod descriptor_facts {
        include!("descriptor_facts.rs");
    }

    fn object(pid: u32, fd: i32) -> Option<FdKind> {
        with_fds(pid, |fds| fds.get(fd).map(|entry| entry.kind.clone()))
    }

    fn observed(pid: u32, fd: i32, requested: u32) -> u32 {
        use abi::poll_arm::ObjectV1;
        let mut entries = [ObjectV1 {
            fd,
            want: requested as u16,
            ready: u16::MAX,
        }];
        let n = descriptor_facts::scan(&mut entries, pid, object, admit_device);
        assert_eq!(n, usize::from(entries[0].ready != 0));
        u32::from(entries[0].ready)
    }

    #[test]
    fn a_device_checks_its_owner_before_querying_the_provider() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        reset();
        for (readable, expected) in [
            (Ok(false), READY_OUT),
            (Ok(true), READY_IN | READY_OUT),
            (Err(-1), READY_ERR | READY_HUP),
        ] {
            let hid = FdKind::FidoRaw {
                handle: Handle {
                    owner: 17,
                    readable,
                },
            };
            install(17, 3, hid.clone());
            install(19, 3, hid);
            assert_eq!(observed(17, 3, READY_IN | READY_OUT), expected);
            assert_eq!(
                observed(17, 3, READY_PRI),
                expected & (READY_ERR | READY_HUP)
            );
            assert_eq!(observed(19, 3, 0), READY_ERR | READY_HUP);
        }
    }

    #[test]
    fn a_rescan_uses_current_holders_and_skips_edge_and_negative_numbers() {
        use abi::poll_arm::{ObjectV1, READY_CLOSED_V1, READY_READ_V1, WANT_EDGE_V1};
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        reset();
        let pid = 17;
        let entry = |fd, want| ObjectV1 {
            fd,
            want,
            ready: u16::MAX,
        };
        let mut entries = [
            entry(-1, READY_READ_V1),
            entry(7, WANT_EDGE_V1),
            entry(8, READY_READ_V1),
            entry(9, READY_READ_V1),
        ];
        install(pid, 8, FdKind::PidFd { target_pid: 7 });
        let lookup = |caller, fd| {
            assert_eq!(pid, caller);
            assert!(fd >= 8);
            object(caller, fd)
        };
        assert_eq!(
            descriptor_facts::scan(&mut entries, pid, lookup, admit_device),
            1
        );
        assert_eq!(entries.map(|entry| entry.ready), [0, 0, 0, READY_CLOSED_V1]);
        install(pid, 8, FdKind::PidFd { target_pid: 9 });
        install(pid, 9, FdKind::File);
        assert_eq!(
            descriptor_facts::scan(&mut entries, pid, lookup, admit_device),
            2
        );
        assert_eq!(
            entries.map(|entry| entry.ready),
            [0, 0, READY_READ_V1, READY_READ_V1]
        );
    }

    #[test]
    fn stale_private_descriptions_report_error_and_hangup_even_without_interest() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        reset();
        let pid = 17;
        for (generation, consumer_tgid, len) in [(2, pid, 7), (1, 18, 7), (1, pid, 8)] {
            install(
                pid,
                9,
                FdKind::EphemeralPrivateFile {
                    path: String::from("fixture"),
                    generation,
                    consumer_tgid,
                    len,
                },
            );
            assert_eq!(observed(pid, 9, 0), READY_ERR | READY_HUP);
        }
    }

    fn install(pid: u32, fd: i32, kind: FdKind) {
        with_state_mut(pid, |st| {
            st.fds.0.insert(fd, FdEntry { kind });
        });
    }
    fn reset() {
        STATES.lock().clear();
    }
    #[test]
    fn a_bell_end_reads_its_unacknowledged_rings_and_its_peers_hang_up() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        reset();
        let pid = (0x05f5 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa5;
        let pair = Arc::new(Mutex::new(bell::Bell::new()));
        pair.lock().retain(bell::End::First);
        pair.lock().retain(bell::End::Second);
        let first = FdKind::Bell {
            bell: pair.clone(),
            end: bell::End::First,
        };
        install(pid, 70, first.clone());
        let requested = READY_IN | READY_OUT | READY_PRI | READY_RDHUP;
        assert_eq!(observed(pid, 70, requested), 0);
        // A ring of the second end is a ring of the first one only, and
        // names the threads enrolled there.
        pair.lock().register(bell::End::First, pid);
        assert_eq!(pair.lock().ring(bell::End::Second), Ok(alloc::vec![pid]));
        pair.lock().unregister(bell::End::First, pid);
        assert_eq!(observed(pid, 70, requested), READY_IN);
        assert_eq!(observed(pid, 70, READY_OUT), 0);
        let second = FdKind::Bell {
            bell: pair.clone(),
            end: bell::End::Second,
        };
        install(pid, 71, second.clone());
        assert_eq!(observed(pid, 71, requested), 0);
        assert_eq!(pair.lock().ack(bell::End::First), 1);
        assert_eq!(observed(pid, 70, requested), 0);
        // No table holds the second end any more: the first is hung up,
        // whatever was asked, and stays readable while rung.
        assert_eq!(pair.lock().ring(bell::End::Second), Ok(Vec::new()));
        assert!(pair.lock().release(bell::End::Second).is_empty());
        assert_eq!(observed(pid, 70, 0), READY_HUP);
        assert_eq!(observed(pid, 70, requested), READY_IN | READY_HUP);
        // Gone with its last holder (stage B4: a network socket lives while
        // a table or a message holds it; stage EP: no Kernel set keeps it).
        with_state_mut(pid, |st| st.fds.0.clear());
        drop(first);
        drop(second);
        assert_eq!(Arc::strong_count(&pair), 1);
        drop(pair);
        // A watched end's last release is noted for the Kernel's sweep.
        let watched = Arc::new(Mutex::new(bell::Bell::new()));
        watched.lock().retain(bell::End::First);
        watched.lock().watch(bell::End::First);
        bell::note_watched_release();
        assert!(bell::take_watched_release());
        assert!(watched.lock().release(bell::End::First).is_empty());
        assert!(bell::take_watched_release());
    }

    #[test]
    fn poll_observes_the_open_description_duplicated_onto_stdin() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        reset();
        let pid = (0x05f4 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa4;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        // A pipe's read end is a channel end (stage U-1).
        let channel = Arc::new(crate::channel::Channel::new([1024, 0], [2, 1]));
        channel.retain(bell::End::First);
        channel.retain(bell::End::Second);
        let end = bell::End::First;
        install(
            pid,
            FD_STDIN,
            FdKind::Channel {
                channel: channel.clone(),
                end,
            },
        );
        assert_eq!(observed(pid, FD_STDIN, READY_IN), 0);
        assert_eq!(
            channel.send(bell::End::Second, &[2], false).map(|r| r.0),
            Ok(1)
        );
        assert_eq!(observed(pid, FD_STDIN, READY_IN), READY_IN);
        // The peer loses only its send right, then the last holder.
        drop(channel.narrow(bell::End::Second, 0));
        assert_eq!(observed(pid, FD_STDIN, READY_RDHUP), READY_RDHUP);
        assert_eq!(observed(pid, FD_STDIN, 0), 0);
        drop(channel.release(bell::End::Second));
        assert_eq!(observed(pid, FD_STDIN, 0), READY_HUP);
        assert_eq!(
            observed(pid, FD_STDIN, READY_RDHUP),
            READY_HUP | READY_RDHUP
        );
    }

    #[test]
    fn a_pipe_without_a_reader_reports_error_even_without_write_interest() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        reset();
        let pid = 17;
        let channel = Arc::new(crate::channel::Channel::new([16, 0], [2, 1]));
        channel.retain(bell::End::Second);
        install(
            pid,
            4,
            FdKind::Channel {
                channel: channel.clone(),
                end: bell::End::Second,
            },
        );
        assert_eq!(observed(pid, 4, 0), READY_ERR);
        assert_eq!(
            observed(pid, 4, READY_IN | READY_OUT | READY_RDHUP),
            READY_OUT | READY_ERR
        );
        channel.retain(bell::End::First);
        assert_eq!(observed(pid, 4, READY_OUT), READY_OUT);
        drop(channel.narrow(bell::End::First, 0));
        assert_eq!(observed(pid, 4, 0), READY_ERR);
    }
}
