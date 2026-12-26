mod tests {
    use super::*;
    use std::io::Read as _;
    use std::process::Stdio;

    fn exact_arguments() -> Vec<String> {
        EXACT_PRIMARY_SERIAL_QEMU_ARGS_V1
            .iter()
            .map(|argument| (*argument).to_string())
            .collect()
    }

    fn exact_child_test_filter_v1(test_name: &str) -> String {
        // `module_path!()` includes the crate name, while libtest exposes test
        // names relative to the crate root. Passing the untrimmed path to
        // `--exact` therefore runs zero tests and closes the inherited peer
        // before the parent can observe the child marker.
        let crate_prefix = concat!(env!("CARGO_CRATE_NAME"), "::");
        let harness_module = module_path!()
            .strip_prefix(crate_prefix)
            .expect("test module path must be rooted in the current crate");
        format!("{harness_module}::{test_name}")
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn exact_test_command(arguments: &[String], script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", script, "/bin/sh"])
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn assert_target_available() {
        assert!(
            !descriptor_is_open(EXACT_PRIMARY_SERIAL_CHILD_FD_V1)
                .expect("inspect exact target descriptor"),
            "test requires the exact target descriptor to be free"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn exact_arguments_and_reuse_are_one_shot() {
        let _guard = EXACT_SERIAL_TEST_LOCK_V1.lock().expect("test lock");
        assert_target_available();
        let mut plan = ExactPrimarySerialChardevPlanV1::new().expect("exact serial plan");
        let mut arguments = vec!["-machine".to_string(), "virt".to_string()];
        plan.append_qemu_args(&mut arguments)
            .expect("append exact arguments");
        assert_eq!(&arguments[2..], exact_arguments().as_slice());
        assert!(matches!(
            plan.append_qemu_args(&mut arguments),
            Err(ExactPrimarySerialChardevErrorV1::ExactArgumentsAlreadyAppended)
        ));

        let mut command = exact_test_command(&arguments, "exit 0");
        let _session = plan.bind_to_command(&mut command).expect("bind once");
        assert!(matches!(
            plan.bind_to_command(&mut command),
            Err(ExactPrimarySerialChardevErrorV1::AlreadyBound)
        ));
        assert!(matches!(
            plan.append_qemu_args(&mut Vec::new()),
            Err(ExactPrimarySerialChardevErrorV1::AlreadyBound)
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn reserved_descriptors_and_occupied_target_are_rejected() {
        let _guard = EXACT_SERIAL_TEST_LOCK_V1.lock().expect("test lock");
        for descriptor in [
            BUILD_BROKER_RESERVED_FD_V1,
            RAM_BACKEND_RESERVED_FD_V1,
            EXACT_LOAD_QMP_RESERVED_FD_V1,
            QEMU_EXECUTABLE_RESERVED_FD_V1,
            QEMU_KERNEL_RESERVED_FD_V1,
            RETIRED_AUTH_RESERVED_FD_V1,
        ] {
            assert!(matches!(
                validate_endpoint_descriptor_v1(descriptor, ExactSerialEndpointRoleV1::Child),
                Err(ExactPrimarySerialChardevErrorV1::ReservedEndpointDescriptor {
                    descriptor: actual,
                    ..
                }) if actual == descriptor
            ));
        }

        assert_target_available();
        let source = std::fs::File::open("/dev/null").expect("open collision source");
        let occupied = unsafe {
            libc::fcntl(
                source.as_raw_fd(),
                libc::F_DUPFD_CLOEXEC,
                EXACT_PRIMARY_SERIAL_CHILD_FD_V1,
            )
        };
        assert_eq!(occupied, EXACT_PRIMARY_SERIAL_CHILD_FD_V1);
        let occupied = unsafe { OwnedFd::from_raw_fd(occupied) };
        assert!(matches!(
            ExactPrimarySerialChardevPlanV1::new(),
            Err(ExactPrimarySerialChardevErrorV1::TargetDescriptorCollision)
        ));
        drop(occupied);

        let mut plan = ExactPrimarySerialChardevPlanV1::new().expect("post-plan collision plan");
        let mut arguments = Vec::new();
        plan.append_qemu_args(&mut arguments)
            .expect("append arguments");
        let mut command = exact_test_command(&arguments, "exit 0");
        let occupied = unsafe {
            libc::fcntl(
                source.as_raw_fd(),
                libc::F_DUPFD_CLOEXEC,
                EXACT_PRIMARY_SERIAL_CHILD_FD_V1,
            )
        };
        assert_eq!(occupied, EXACT_PRIMARY_SERIAL_CHILD_FD_V1);
        let occupied = unsafe { OwnedFd::from_raw_fd(occupied) };
        assert!(matches!(
            plan.bind_to_command(&mut command),
            Err(ExactPrimarySerialChardevErrorV1::TargetDescriptorAllocationDrift {
                actual
            }) if actual > EXACT_PRIMARY_SERIAL_CHILD_FD_V1
        ));
        drop(occupied);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn endpoint_identities_are_distinct_and_wrong_identity_is_rejected() {
        let _guard = EXACT_SERIAL_TEST_LOCK_V1.lock().expect("test lock");
        assert_target_available();
        let mut plan = ExactPrimarySerialChardevPlanV1::new().expect("exact serial plan");
        assert_ne!(plan.child_identity, plan.host_peer_identity);
        assert_ne!(
            plan.child_endpoint.as_ref().unwrap().as_raw_fd(),
            plan.host_peer.as_ref().unwrap().as_raw_fd()
        );
        assert!(plan.child_endpoint.as_ref().unwrap().as_raw_fd() >= FIRST_PRIVATE_ENDPOINT_FD_V1);
        assert!(plan.host_peer.as_ref().unwrap().as_raw_fd() >= FIRST_PRIVATE_ENDPOINT_FD_V1);
        verify_close_on_exec_v1(
            plan.child_endpoint.as_ref().unwrap().as_raw_fd(),
            ExactSerialEndpointRoleV1::Child,
        )
        .expect("child endpoint CLOEXEC");
        verify_close_on_exec_v1(
            plan.host_peer.as_ref().unwrap().as_raw_fd(),
            ExactSerialEndpointRoleV1::HostPeer,
        )
        .expect("host endpoint CLOEXEC");
        assert!(matches!(
            verify_endpoint_identity_v1(
                plan.child_endpoint.as_ref().unwrap().as_raw_fd(),
                plan.host_peer_identity,
                ExactSerialEndpointRoleV1::Child,
            ),
            Err(ExactPrimarySerialChardevErrorV1::EndpointIdentityDrift {
                role: ExactSerialEndpointRoleV1::Child
            })
        ));

        plan.child_identity = plan.host_peer_identity;
        let mut arguments = Vec::new();
        plan.append_qemu_args(&mut arguments)
            .expect("append arguments");
        let mut command = exact_test_command(&arguments, "exit 0");
        assert!(matches!(
            plan.bind_to_command(&mut command),
            Err(ExactPrimarySerialChardevErrorV1::EndpointIdentityDrift {
                role: ExactSerialEndpointRoleV1::Child
            })
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn pre_exec_rejects_target_identity_drift() {
        let _guard = EXACT_SERIAL_TEST_LOCK_V1.lock().expect("test lock");
        assert_target_available();
        let mut plan = ExactPrimarySerialChardevPlanV1::new().expect("exact serial plan");
        let mut empty_child = plan
            .child_endpoint
            .as_ref()
            .expect("child endpoint")
            .try_clone()
            .expect("clone child endpoint");
        empty_child
            .set_nonblocking(true)
            .expect("nonblocking child inspection");
        let mut pre_projection = [0u8; 1];
        assert_eq!(
            empty_child
                .read(&mut pre_projection)
                .expect_err("new child endpoint must be empty")
                .kind(),
            io::ErrorKind::WouldBlock
        );
        drop(empty_child);
        let mut arguments = Vec::new();
        plan.append_qemu_args(&mut arguments)
            .expect("append arguments");
        let mut command = exact_test_command(&arguments, "exit 0");
        let _session = plan
            .bind_to_command(&mut command)
            .expect("bind exact target");

        let (replacement, _replacement_peer) = UnixStream::pair().expect("replacement pair");
        assert_eq!(
            unsafe { libc::dup2(replacement.as_raw_fd(), EXACT_PRIMARY_SERIAL_CHILD_FD_V1) },
            EXACT_PRIMARY_SERIAL_CHILD_FD_V1
        );
        let error = command
            .spawn()
            .expect_err("pre_exec must reject target identity drift");
        assert_eq!(error.raw_os_error(), Some(libc::ESTALE));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn child_inherits_only_exact_target_and_host_retains_peer() {
        let _guard = EXACT_SERIAL_TEST_LOCK_V1.lock().expect("test lock");
        assert_target_available();
        let mut plan = ExactPrimarySerialChardevPlanV1::new().expect("exact serial plan");
        let child_identity = plan.child_identity;
        let host_peer_identity = plan.host_peer_identity;
        let mut arguments = Vec::new();
        plan.append_qemu_args(&mut arguments)
            .expect("append arguments");

        let child_test_name = exact_child_test_filter_v1("exact_serial_child_probe");
        let current_executable = std::env::current_exe().expect("current test executable");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "exec \"$0\" --exact \"$KAGIROI_EXACT_SERIAL_CHILD_TEST\" --nocapture",
            ])
            .arg(current_executable)
            .args(&arguments)
            .env("KAGIROI_EXACT_SERIAL_CHILD_TEST", child_test_name)
            .env(
                "KAGIROI_EXACT_SERIAL_CHILD_DEVICE",
                child_identity.device.to_string(),
            )
            .env(
                "KAGIROI_EXACT_SERIAL_CHILD_INODE",
                child_identity.inode.to_string(),
            )
            .env(
                "KAGIROI_EXACT_SERIAL_HOST_DEVICE",
                host_peer_identity.device.to_string(),
            )
            .env(
                "KAGIROI_EXACT_SERIAL_HOST_INODE",
                host_peer_identity.inode.to_string(),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let session = plan
            .bind_to_command(&mut command)
            .expect("bind exact target");
        let mut reader = session.try_clone_reader().expect("clone exact host reader");
        reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("reader timeout");
        let mut child = command.spawn().expect("spawn descriptor probe");
        drop(command);
        let mut marker = [0u8; 4];
        reader.read_exact(&mut marker).expect("read child marker");
        assert_eq!(&marker, b"seen");
        assert!(child.wait().expect("wait child probe").success());
        session
            .write_serial_bounded(b"parent-retains-peer", Duration::from_secs(1))
            .expect_err("closed child endpoint must reject later writes");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn exact_serial_child_probe() {
        let Ok(child_device) = std::env::var("KAGIROI_EXACT_SERIAL_CHILD_DEVICE") else {
            return;
        };
        let child_identity = ExactSerialEndpointObjectIdentityV1 {
            device: child_device.parse().expect("child device"),
            inode: std::env::var("KAGIROI_EXACT_SERIAL_CHILD_INODE")
                .expect("child inode")
                .parse()
                .expect("child inode integer"),
            socket_type: libc::S_IFSOCK as u64,
        };
        let host_identity = ExactSerialEndpointObjectIdentityV1 {
            device: std::env::var("KAGIROI_EXACT_SERIAL_HOST_DEVICE")
                .expect("host device")
                .parse()
                .expect("host device integer"),
            inode: std::env::var("KAGIROI_EXACT_SERIAL_HOST_INODE")
                .expect("host inode")
                .parse()
                .expect("host inode integer"),
            socket_type: libc::S_IFSOCK as u64,
        };
        assert_eq!(
            endpoint_object_identity_v1(EXACT_PRIMARY_SERIAL_CHILD_FD_V1)
                .expect("exact inherited child endpoint"),
            child_identity
        );
        let target_flags = unsafe { libc::fcntl(EXACT_PRIMARY_SERIAL_CHILD_FD_V1, libc::F_GETFD) };
        assert!(target_flags >= 0);
        assert_eq!(target_flags & libc::FD_CLOEXEC, 0);

        for descriptor in 0..=255 {
            let Ok(identity) = endpoint_object_identity_v1(descriptor) else {
                continue;
            };
            assert_ne!(
                identity, host_identity,
                "host peer leaked at fd {descriptor}"
            );
            if identity == child_identity {
                assert_eq!(descriptor, EXACT_PRIMARY_SERIAL_CHILD_FD_V1);
            }
        }
        let marker = b"seen";
        let mut written = 0usize;
        while written < marker.len() {
            let count = unsafe {
                libc::write(
                    EXACT_PRIMARY_SERIAL_CHILD_FD_V1,
                    marker[written..].as_ptr().cast(),
                    marker.len() - written,
                )
            };
            assert!(count > 0, "child marker write failed after {written} bytes");
            written += count as usize;
        }
    }

    #[derive(Default)]
    struct PartialWriterV1 {
        bytes: Vec<u8>,
        maximum_chunk: usize,
    }

    impl io::Write for PartialWriterV1 {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            let count = buffer.len().min(self.maximum_chunk);
            self.bytes.extend_from_slice(&buffer[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn partial_writer_receives_exact_payload_without_trailing_bytes() {
        let payload = b"binary\0auth\xffordinary-serial";
        let mut writer = PartialWriterV1 {
            bytes: Vec::new(),
            maximum_chunk: 3,
        };
        write_all_until_v1(
            &mut writer,
            payload,
            Instant::now() + Duration::from_secs(1),
            |_writer, _remaining| Ok(()),
        )
        .expect("complete partial writes");
        assert_eq!(writer.bytes, payload);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn serialized_writes_do_not_interleave_and_limits_fail_closed() {
        use std::sync::Arc;

        let _guard = EXACT_SERIAL_TEST_LOCK_V1.lock().expect("test lock");
        assert_target_available();
        let mut plan = ExactPrimarySerialChardevPlanV1::new().expect("exact serial plan");
        let mut arguments = Vec::new();
        plan.append_qemu_args(&mut arguments)
            .expect("append arguments");
        let child_test_name = exact_child_test_filter_v1("exact_serial_echo_child_probe");
        let current_executable = std::env::current_exe().expect("current test executable");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "exec \"$0\" --exact \"$KAGIROI_EXACT_SERIAL_CHILD_TEST\" --nocapture",
            ])
            .arg(current_executable)
            .args(&arguments)
            .env("KAGIROI_EXACT_SERIAL_CHILD_TEST", child_test_name)
            .env("KAGIROI_EXACT_SERIAL_ECHO_BYTES", "8192")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let session = Arc::new(
            plan.bind_to_command(&mut command)
                .expect("bind exact target"),
        );
        let mut reader = session.try_clone_reader().expect("clone reader");
        reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("reader timeout");
        let mut child = command.spawn().expect("spawn endpoint holder");

        let first = vec![b'A'; 4096];
        let second = vec![b'B'; 4096];
        let first_session = Arc::clone(&session);
        let first_payload = first.clone();
        let first_writer = std::thread::spawn(move || {
            first_session
                .write_serial_bounded(&first_payload, Duration::from_secs(1))
                .expect("first serialized write");
        });
        let second_session = Arc::clone(&session);
        let second_payload = second.clone();
        let second_writer = std::thread::spawn(move || {
            second_session
                .write_serial_bounded(&second_payload, Duration::from_secs(1))
                .expect("second serialized write");
        });
        let mut observed = vec![0u8; first.len() + second.len()];
        reader
            .read_exact(&mut observed)
            .expect("read serialized writes");
        first_writer.join().expect("first writer join");
        second_writer.join().expect("second writer join");
        assert!(
            observed == [first.clone(), second.clone()].concat()
                || observed == [second, first].concat()
        );
        assert!(matches!(
            session.write_serial_bounded(
                &vec![0u8; MAX_SERIAL_WRITE_BYTES_V1 + 1],
                Duration::from_secs(1)
            ),
            Err(ExactPrimarySerialChardevErrorV1::WritePayloadTooLarge { .. })
        ));
        assert!(matches!(
            session.write_serial_bounded(b"x", Duration::ZERO),
            Err(ExactPrimarySerialChardevErrorV1::WriteTimeoutOutOfRange)
        ));
        assert!(child.wait().expect("wait echo child").success());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn started_runtime_delivers_ordinary_command_without_pipe_or_qmp() {
        let _guard = EXACT_SERIAL_TEST_LOCK_V1.lock().expect("test lock");
        assert_target_available();
        let mut plan = ExactPrimarySerialChardevPlanV1::new().expect("exact serial plan");
        let mut arguments = Vec::new();
        plan.append_qemu_args(&mut arguments)
            .expect("append arguments");
        let child_test_name = exact_child_test_filter_v1("exact_serial_echo_child_probe");
        let current_executable = std::env::current_exe().expect("current test executable");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "exec \"$0\" --exact \"$KAGIROI_EXACT_SERIAL_CHILD_TEST\" --nocapture",
            ])
            .arg(current_executable)
            .args(&arguments)
            .env("KAGIROI_EXACT_SERIAL_CHILD_TEST", child_test_name)
            .env("KAGIROI_EXACT_SERIAL_ECHO_BYTES", "9")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let session = plan
            .bind_to_command(&mut command)
            .expect("bind exact target");
        let mut reader = session.try_clone_reader().expect("clone reader");
        reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("reader timeout");
        let mut child = command.spawn().expect("spawn exact endpoint consumer");
        let runtime = ExactPrimarySerialRuntimeV1::new();
        let installed_epoch = runtime
            .install_started(session, child.id(), "test-process-start-v1", true, None)
            .expect("install started runtime");
        let running = AtomicBool::new(false);
        let started = runtime
            .wait_started(Instant::now() + Duration::from_secs(1), &running)
            .expect("observe started runtime");
        assert_eq!(started.execution_epoch(), installed_epoch);
        started
            .write_serial_bounded(b"route 0\r\n", Duration::from_secs(1))
            .expect("write ordinary serial command");
        let mut echoed = [0u8; 9];
        reader.read_exact(&mut echoed).expect("read echoed command");
        assert_eq!(&echoed, b"route 0\r\n");
        assert!(
            child
                .wait()
                .expect("wait exact endpoint consumer")
                .success()
        );
        runtime.mark_stopped();
        assert!(matches!(
            started.write_serial_bounded(b"late", Duration::from_secs(1)),
            Err(ExactPrimarySerialChardevErrorV1::RuntimeStopped)
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn host_to_guest_bytes_are_not_locally_echoed_into_capture() {
        let _guard = EXACT_SERIAL_TEST_LOCK_V1.lock().expect("test lock");
        assert_target_available();
        let mut plan = ExactPrimarySerialChardevPlanV1::new().expect("exact serial plan");
        let mut arguments = Vec::new();
        plan.append_qemu_args(&mut arguments)
            .expect("append arguments");
        let mut command = exact_test_command(&arguments, "exit 0");
        let session = plan
            .bind_to_command(&mut command)
            .expect("bind exact target");
        let mut capture_reader = session.try_clone_reader().expect("clone capture reader");
        capture_reader
            .set_read_timeout(Some(Duration::from_millis(50)))
            .expect("capture timeout");

        session
            .write_serial_bounded(b"opaque-private-frame", Duration::from_secs(1))
            .expect("host-to-guest write");
        let mut observed = [0u8; 32];
        let error = capture_reader
            .read(&mut observed)
            .expect_err("host-side capture must not observe its own writes");
        assert!(matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
    }

    #[test]
    fn cancellation_and_runner_exit_before_start_wake_waiters_fail_closed() {
        let runtime = ExactPrimarySerialRuntimeV1::new();
        let cancelled = AtomicBool::new(true);
        assert!(matches!(
            runtime.wait_started(Instant::now() + Duration::from_secs(1), &cancelled),
            Err(ExactPrimarySerialChardevErrorV1::RuntimeStopped)
        ));

        let runtime = ExactPrimarySerialRuntimeV1::new();
        drop(ExactPrimarySerialRuntimeRunGuardV1::new(Arc::clone(
            &runtime,
        )));
        let running = AtomicBool::new(false);
        assert!(matches!(
            runtime.wait_started(Instant::now() + Duration::from_secs(1), &running),
            Err(ExactPrimarySerialChardevErrorV1::RuntimeStopped)
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn exact_serial_echo_child_probe() {
        let Ok(expected_len) = std::env::var("KAGIROI_EXACT_SERIAL_ECHO_BYTES") else {
            return;
        };
        let expected_len = expected_len.parse::<usize>().expect("echo byte count");
        let mut payload = vec![0u8; expected_len];
        let mut read = 0usize;
        while read < payload.len() {
            let count = unsafe {
                libc::read(
                    EXACT_PRIMARY_SERIAL_CHILD_FD_V1,
                    payload[read..].as_mut_ptr().cast(),
                    payload.len() - read,
                )
            };
            assert!(count > 0, "echo child read failed after {read} bytes");
            read += count as usize;
        }
        let mut written = 0usize;
        while written < payload.len() {
            let count = unsafe {
                libc::write(
                    EXACT_PRIMARY_SERIAL_CHILD_FD_V1,
                    payload[written..].as_ptr().cast(),
                    payload.len() - written,
                )
            };
            assert!(count > 0, "echo child write failed after {written} bytes");
            written += count as usize;
        }
    }

    #[test]
    fn managed_argument_collisions_are_rejected() {
        for collision in [
            "-serial",
            "--serial=stdio",
            "socket,id=kagiroi-serial-ring,fd=55",
            "chardev:kagiroi-serial-ring",
            "fd=196,set=9",
        ] {
            assert!(matches!(
                validate_no_managed_argument_collision_v1(&[collision.to_string()]),
                Err(ExactPrimarySerialChardevErrorV1::ManagedArgumentCollision { index: 0 })
            ));
        }
    }

}
