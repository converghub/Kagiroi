// The PCI window, IRQ responses, and both rings are local memory. No
// DMA registration, real IRQ, queue reset authority or screen is supplied.
use alloc::boxed::Box;
use controlq_fsm_tests::FakeGpuQueueV1;
const OWNER: u64 = 7;
const PIXEL: VirtioGpuRect = VirtioGpuRect {
    x: 0,
    y: 0,
    width: 1,
    height: 1,
};

fn fixture(never_zero: bool, test: impl FnOnce(&mut GpuRuntime, &mut GpuLifecycleCustodyV1)) {
    reset_health();
    let mut regs = Box::new(GpuScriptedPciResetRegistersV1::new(2, never_zero));
    let registers = &mut *regs as *mut GpuScriptedPciResetRegistersV1;
    let mut notify = u16::MAX;
    let mut fake = FakeGpuQueueV1::new();
    let rt = &mut fake.runtime;
    // The general control-queue fixture has no framebuffer. A present
    // would fail the offset check before even publishing a descriptor.
    let mut pixel = 0x0055_AA33_u32;
    rt.fb_base_uva = addr_of_mut!(pixel) as usize;
    rt.fb_base_phys = 0x3000; // local test token, never mapped
    rt.fb_bytes = core::mem::size_of_val(&pixel) as u32;
    assert!(scanout_extent_fits(
        rt.fb_w,
        rt.fb_h,
        rt.fb_pitch,
        rt.fb_bytes
    ));
    rt.use_mmio_notify = false;
    // SAFETY: the boxed register fixture and notify storage live through
    // the synchronous closure. Fake queues never hold real DMA grants.
    rt.common = unsafe { addr_of_mut!((*registers).common) };
    rt.notify_base = addr_of_mut!(notify).cast();
    rt.notify_len = 2;
    let mut c = GpuLifecycleCustodyV1::new();
    c.device = GpuDevicePointerCustodyV1::ScriptedPci {
        registers: registers as usize,
    };
    c.device_mutated = true;
    c.mark_queue_configured();
    rt.controlq_state = c.hand_controlq_to_runtime().unwrap();
    test(rt, &mut c);
    assert_eq!(pixel, 0x0055_AA33);
    reset_health();
}

fn interrupt(rt: &mut GpuRuntime, kind: usize) -> Boundary {
    match kind {
        0 => assert!(!rt.cmd_transfer_to_host_rect_with_budget(PIXEL, 1)),
        1 => assert!(!rt.cmd_resource_flush_with_budget(rt.resource_id, PIXEL, 1)),
        2 => {
            let pending = AsyncPresentFrameDigestPendingV1 {
                present_count: 3,
                frame: GuestFrameDigestPending {
                    win_id: 1,
                    frame_id: 3,
                    width: 1,
                    height: 1,
                    stride_bytes: 4,
                    damage_rect_count: 1,
                    damage_bytes: 4,
                    source: 2,
                    digest: [37; 32],
                },
            };
            assert!(rt.cmd_resource_flush_async(rt.resource_id, PIXEL, Some(pending)));
            assert!(Boundary::capture(rt, OWNER).is_some());
            for _ in 1..RESP_POLL_LIMIT {
                assert_eq!(
                    rt.poll_present_async_completion(),
                    PresentAsyncStateV1::InFlight
                );
            }
            assert_eq!(
                rt.poll_present_async_completion(),
                PresentAsyncStateV1::Invalidated(
                    GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed
                )
            );
        }
        _ => unreachable!(),
    }
    assert!(timeout(&rt.controlq_state));
    assert!(!rt.controlq_state.descriptor_reuse_permitted());
    assert!(
        rt.controlq_state
            .take_completed_async_frame_digest()
            .is_none()
    );
    assert!(!rt.staging_terminal_quiescent());
    assert!(Boundary::capture(rt, OWNER + 1).is_none());
    Boundary::capture(rt, OWNER).expect("specific bound deadline")
}

fn surrender(rt: &mut GpuRuntime, c: &mut GpuLifecycleCustodyV1) {
    let old = core::mem::replace(
        &mut rt.controlq_state,
        GpuControlqStateV1::Invalidated {
            transaction: None,
            reason: GpuControlqFailureV1::HandedToCloseCustody,
        },
    );
    c.return_controlq_from_runtime(old).unwrap();
    c.stop_queue_exact().unwrap();
}

fn restart(rt: &mut GpuRuntime, c: &mut GpuLifecycleCustodyV1, before: Boundary) -> Replay {
    surrender(rt, c);
    assert!(!before.confirmed(c));
    c.reset_device_exact().unwrap();
    assert!(before.confirmed(c));
    let receipt = c.queue_stop_receipt.take();
    assert!(!before.confirmed(c));
    c.queue_stop_receipt = receipt;
    // SAFETY: only the fake queue's initialized arrays. The scripted
    // reset just stopped its queue. No borrowed memory is released.
    unsafe {
        ptr::write_volatile(rt.used_uva, VirtqUsed::default());
        ptr::write_volatile(rt.avail_uva, VirtqAvail::default());
    }
    rt.driver_avail_idx = 0;
    rt.last_used_idx = 0;
    rt.scanout_set = false;
    let replay = before.stopped(rt, c).unwrap();
    script(rt, c, false);
    c.mark_queue_configured();
    rt.controlq_state = c.hand_controlq_to_runtime().unwrap();
    replay
}

// Feed the real submit / poll / terminal path. The script only emulates
// queue responses. It does not issue any capability or display any pixels.
fn command(rt: &mut GpuRuntime, op: u32, stale: Option<u64>) -> bool {
    let request = rt.req_uva.cast::<VirtioGpuCtrlHdr>();
    let response = rt.resp_uva.cast::<VirtioGpuCtrlHdr>();
    let used = rt.used_uva;
    let pos = rt.last_used_idx;
    crate::drivers::virtio::with_irq_hook(
        1,
        move || {
            // SAFETY: first IRQ observation on this thread in this call.
            // The command cannot release any of the fake queue's allocations.
            unsafe {
                let sent = ptr::read_volatile(request);
                assert_eq!(sent.type_, op);
                let class = GpuRuntime::expected_response_class(op).unwrap();
                let reply = class.success_type();
                let len = class.exact_used_len(reply).unwrap();
                ptr::write_volatile(
                    response,
                    VirtioGpuCtrlHdr {
                        type_: reply,
                        flags: VIRTIO_GPU_FLAG_FENCE,
                        fence_id: stale.unwrap_or(sent.fence_id),
                        ..VirtioGpuCtrlHdr::default()
                    },
                );
                let ring = addr_of_mut!((*used).ring).cast::<VirtqUsedElem>();
                ptr::write_volatile(
                    ring.add(usize::from(pos % GPU_QUEUE_SIZE)),
                    VirtqUsedElem { id: 0, len },
                );
                fence(Ordering::Release);
                ptr::write_volatile(addr_of_mut!((*used).idx), pos.wrapping_add(1));
            }
        },
        || match op {
            VIRTIO_GPU_CMD_GET_DISPLAY_INFO => rt.display_info_mode().is_some(),
            VIRTIO_GPU_CMD_RESOURCE_CREATE_2D => rt.cmd_resource_create_2d(),
            VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING => rt.cmd_resource_attach_backing_1(),
            VIRTIO_GPU_CMD_SET_SCANOUT => rt.cmd_set_scanout(),
            VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D => {
                rt.cmd_transfer_to_host_rect_with_budget(PIXEL, 1000)
            }
            VIRTIO_GPU_CMD_RESOURCE_FLUSH => {
                rt.cmd_resource_flush_with_budget(rt.resource_id, PIXEL, 1000)
            }
            _ => unreachable!(),
        },
    )
}

#[test]
fn animation_without_new_damage_drains_or_reaches_the_same_boundary() {
    for last_response in [false, true] {
        fixture(false, |rt, c| {
            assert!(rt.cmd_resource_flush_async(1, PIXEL, None));
            for i in 1..RESP_POLL_LIMIT {
                assert_eq!(animation(rt), PresentAsyncStateV1::InFlight);
                assert!(!rt.controlq_state.descriptor_reuse_permitted());
                // These probes are not additional animation opportunities.
                for _ in 0..4 {
                    assert_eq!(
                        rt.observe_present_async_terminal_once(),
                        PresentAsyncStateV1::InFlight
                    );
                }
                assert_eq!(PRESENT_ASYNC_COMPLETION_POLLS.load(Ordering::Relaxed), i);
            }
            if last_response {
                // SAFETY: The test owns the initialized response and used ring.
                unsafe {
                    ptr::write_volatile(
                        rt.resp_uva.cast::<VirtioGpuCtrlHdr>(),
                        VirtioGpuCtrlHdr {
                            type_: VIRTIO_GPU_RESP_OK_NODATA,
                            flags: VIRTIO_GPU_FLAG_FENCE,
                            fence_id: rt.controlq_last_owned_fence_id,
                            ..VirtioGpuCtrlHdr::default()
                        },
                    );
                    let ring = addr_of_mut!((*rt.used_uva).ring).cast::<VirtqUsedElem>();
                    ptr::write_volatile(
                        ring,
                        VirtqUsedElem {
                            id: 0,
                            len: core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
                        },
                    );
                    fence(Ordering::Release);
                    ptr::write_volatile(addr_of_mut!((*rt.used_uva).idx), 1);
                }
                assert_eq!(animation(rt), PresentAsyncStateV1::Completed);
                assert!(!timeout(&rt.controlq_state));
                assert!(rt.retire_completed_async_present());
            } else {
                assert_eq!(
                    animation(rt),
                    PresentAsyncStateV1::Invalidated(
                        GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed
                    )
                );
                assert!(timeout(&rt.controlq_state));
                let before = Boundary::capture(rt, OWNER).unwrap();
                let mut replay = restart(rt, c, before);
                for op in COMMANDS {
                    assert!(command(rt, op, None));
                    replay = replay.accept(rt).unwrap();
                }
                assert!(replay.complete());
            }
            assert_eq!(PRESENT_ASYNC_COMPLETION_POLLS.load(Ordering::Relaxed), 0);
        });
    }
}

#[test]
fn three_interrupted_commands_survive_ring_wrap_only_after_the_entire_fresh_prefix() {
    for kind in 0..3 {
        for start in [0, u16::MAX] {
            for n in 0..=COMMANDS.len() {
                fixture(false, |rt, c| {
                    // SAFETY: only the two local fixture cursors, before any use.
                    unsafe {
                        ptr::write_volatile(addr_of_mut!((*rt.avail_uva).idx), start);
                        ptr::write_volatile(addr_of_mut!((*rt.used_uva).idx), start);
                    }
                    rt.driver_avail_idx = start;
                    rt.last_used_idx = start;
                    let before = interrupt(rt, kind);
                    assert_eq!(rt.driver_avail_idx, start.wrapping_add(1));
                    let prior = before.prior;
                    let mut replay = restart(rt, c, before);
                    for &op in &COMMANDS[..n] {
                        assert!(command(rt, op, None));
                        assert!(
                            rt.controlq_state
                                .take_completed_async_frame_digest()
                                .is_none()
                        );
                        replay = replay.accept(rt).unwrap();
                    }
                    assert_eq!(replay.complete(), n == COMMANDS.len());
                    assert_eq!(rt.controlq_last_owned_fence_id, prior + n as u64);
                });
            }
        }
    }
}

#[test]
fn stale_fence_and_wrong_order_fail_at_each_of_the_six_replay_steps() {
    for bad in 0..COMMANDS.len() {
        for fault in 0..3 {
            fixture(false, |rt, c| {
                let before = interrupt(rt, 2);
                let prior = before.prior;
                let mut replay = restart(rt, c, before);
                for &op in &COMMANDS[..bad] {
                    assert!(command(rt, op, None));
                    replay = replay.accept(rt).unwrap();
                }
                match fault {
                    0 => {
                        assert!(!command(rt, COMMANDS[bad], Some(prior)));
                        assert!(matches!(
                            rt.controlq_state.observation(),
                            GpuControlqObservationV1::Invalidated(
                                GpuControlqFailureV1::TerminalResponseWrongFence
                            )
                        ));
                    }
                    1 => assert!(command(rt, COMMANDS[(bad + 1) % COMMANDS.len()], None)),
                    _ => {
                        assert!(command(rt, COMMANDS[bad], None));
                        rt.lifecycle_generation += 1;
                    }
                }
                assert!(replay.accept(rt).is_none());
            });
        }
    }
}

#[test]
fn a_deadline_without_a_pci_stop_never_permits_reuse() {
    fixture(true, |rt, c| {
        let before = interrupt(rt, 0);
        surrender(rt, c);
        assert_eq!(
            c.reset_device_exact(),
            Err(GpuRollbackStepV1::DeviceResetReadback)
        );
        assert!(!before.confirmed(c));
        assert!(before.stopped(rt, c).is_none());
        assert!(!rt.controlq_state.descriptor_reuse_permitted());
        assert!(matches!(
            &c.controlq,
            GpuControlqCloseCustodyV1::Owned(GpuControlqStateV1::Indeterminate {
                transaction: Some(_),
                ..
            })
        ));
    });
}

#[test]
fn timeout_cannot_cover_wrong_identity_nonpresent_commands_or_missing_notification() {
    for bad in 0..20 {
        fixture(false, |rt, _| {
            let _ = interrupt(rt, 0);
            let GpuControlqStateV1::Indeterminate {
                transaction: Some(tx),
                reason,
            } = &mut rt.controlq_state
            else {
                unreachable!()
            };
            let s = &mut tx.submission;
            match bad {
                0 => rt.controlq_next_fence_id += 1,
                1 => rt.controlq_last_owned_fence_id += 1,
                2 => s.fence_id += 1,
                3 => s.lifecycle_generation += 1,
                4 => rt.driver_avail_idx += 1,
                5 => rt.last_used_idx += 1,
                6 => s.avail_idx += 1,
                7 => s.expected_used_idx += 1,
                8 => s.expected_head_id = 4,
                9 => tx.notify_receipt = None,
                10 => tx.notify_receipt.as_mut().unwrap().queue_index = 2,
                11 => {
                    tx.notify_receipt.as_mut().unwrap().transport =
                        GpuQueueNotifyTransportV1::MmioModern
                }
                12 => s.request_type = VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING,
                13 => s.expected_response_type = VIRTIO_GPU_RESP_OK_DISPLAY_INFO,
                14 => s.completion_mode = GpuControlqCompletionModeV1::AsyncPresent,
                15 => *reason = GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed,
                16 => *reason = GpuControlqFailureV1::NotifyTransitionRejected,
                17 => rt.render_path = GpuRenderPathV1::DawnBackdrop,
                18 => {
                    s.fence_id = u64::MAX - 6;
                    rt.controlq_last_owned_fence_id = s.fence_id;
                    rt.controlq_next_fence_id = s.fence_id;
                }
                19 => {
                    tx.used_receipt = Some(GpuControlqUsedReceiptV1 {
                        lifecycle_generation: OWNER,
                        used_idx: 1,
                        head_id: 0,
                        len: 24,
                        fence_id: s.fence_id,
                        response_type: VIRTIO_GPU_RESP_OK_NODATA,
                    })
                }
                _ => unreachable!(),
            }
            assert!(Boundary::capture(rt, OWNER).is_none(), "mutation {bad}");
        });
    }
}

#[test]
fn a_late_matching_wire_reply_cannot_revive_a_timed_out_presentation() {
    for kind in 0..3 {
        fixture(false, |rt, c| {
            let before = interrupt(rt, kind);
            assert_eq!((rt.last_used_idx, rt.driver_avail_idx), (0, 1));
            // SAFETY: local initialized fake buffers, with no device. Finish
            // the old wire command between the deadline and the next poll.
            unsafe {
                ptr::write_volatile(
                    rt.resp_uva.cast::<VirtioGpuCtrlHdr>(),
                    VirtioGpuCtrlHdr {
                        type_: VIRTIO_GPU_RESP_OK_NODATA,
                        flags: VIRTIO_GPU_FLAG_FENCE,
                        fence_id: before.prior,
                        ..VirtioGpuCtrlHdr::default()
                    },
                );
                let ring = addr_of_mut!((*rt.used_uva).ring).cast::<VirtqUsedElem>();
                ptr::write_volatile(ring, VirtqUsedElem { id: 0, len: 24 });
                fence(Ordering::Release);
                ptr::write_volatile(addr_of_mut!((*rt.used_uva).idx), 1);
            }
            let reason = if kind == 2 {
                GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed
            } else {
                GpuControlqFailureV1::TerminalCompletionUnconfirmed
            };
            assert_eq!(
                rt.poll_present_async_completion(),
                PresentAsyncStateV1::Invalidated(reason)
            );
            assert_eq!(rt.last_used_idx, 0);
            assert!(timeout(&rt.controlq_state));
            assert!(!rt.controlq_state.descriptor_reuse_permitted());
            assert!(
                rt.controlq_state
                    .take_completed_async_frame_digest()
                    .is_none()
            );
            assert!(Boundary::capture(rt, OWNER).is_some());
            assert!(!restart(rt, c, before).complete());
        });
    }
}

fn script(rt: &mut GpuRuntime, c: &mut GpuLifecycleCustodyV1, never: bool) {
    let GpuDevicePointerCustodyV1::ScriptedPci { registers } = c.device else {
        panic!()
    };
    // SAFETY: unique local register fixture, the reset finished, and the
    // synchronous tests never execute real IRQ handlers or start DMA.
    let regs = unsafe { &mut *(registers as *mut GpuScriptedPciResetRegistersV1) };
    *regs = GpuScriptedPciResetRegistersV1::new(2, never);
    regs.common.device_status = READY_DEVICE;
    assert_eq!(rt.common, addr_of_mut!(regs.common));
    c.device_reset_receipt = None;
    c.device_reset_observation = None;
    c.device_mutated = true;
}

#[test]
fn unused_new_queue_can_be_stopped_again_once_without_publishing_or_changing_fences() {
    for kind in 0..3 {
        for length in 0..=COMMANDS.len() {
            fixture(false, |rt, c| {
                let b = interrupt(rt, kind);
                let old = b.prior;
                let initial = COMPLETED_SCANOUT_FLUSHES.load(Ordering::Acquire);
                let first = restart(rt, c, b);
                let again = first.stop_again(rt, c).unwrap();
                assert!(again.renewed && !again.occupied);
                assert!(!again.confirmed(c));
                let mut second = restart(rt, c, again);
                if length == 0 {
                    assert!(second.stop_again(rt, c).is_none());
                    return;
                }
                for &op in &COMMANDS[..length] {
                    assert!(command(rt, op, None));
                    second = second.accept(rt).unwrap();
                }
                assert_eq!(second.complete(), length == COMMANDS.len());
                assert_eq!(rt.controlq_last_owned_fence_id, old + length as u64);
                // Only completed_cpu_frame in the caller can publish.
                assert_eq!(COMPLETED_SCANOUT_FLUSHES.load(Ordering::Acquire), initial);
            });
        }
    }
}

#[test]
fn stale_reset_receipts_or_an_intervening_command_forbid_reentry() {
    for fault in 0..14 {
        fixture(false, |rt, c| {
            let b = interrupt(rt, 0);
            let mut first = restart(rt, c, b);
            match fault {
                0 => rt.lifecycle_generation += 1,
                1 => rt.driver_avail_idx = 1,
                2 => rt.last_used_idx = 1,
                3 => rt.controlq_next_fence_id += 1,
                4 => rt.controlq_last_owned_fence_id += 1,
                5 => c.device_reset_receipt = Some(GpuDeviceResetReceiptV1::PciResetReadbackZero),
                6 => {
                    c.queue_stop_receipt =
                        Some(GpuQueueStopReceiptV1::PciDisabledAfterDeviceResetReadbackZero)
                }
                7 => rt.scanout_set = true,
                8 => rt.base_phys += 4096,
                9 => rt.fb_base_phys += 4096,
                10 => rt.negotiated_features ^= 1,
                11 => c.device_mutated = false,
                12 => {
                    c.device_reset_observation = Some(GpuResetZeroObservationV1::ObservedZero {
                        transport: GpuResetZeroTransportV1::PciModern,
                        polls: 1,
                    })
                }
                13 => {
                    assert!(command(rt, COMMANDS[0], None));
                    first = first.accept(rt).unwrap();
                }
                _ => unreachable!(),
            }
            assert!(first.stop_again(rt, c).is_none());
        });
    }
}

#[test]
fn only_the_second_reset_fails_to_reach_zero() {
    fixture(false, |rt, c| {
        let b = interrupt(rt, 2);
        let first = restart(rt, c, b);
        script(rt, c, true);
        let again = first.stop_again(rt, c).unwrap();
        surrender(rt, c);
        assert_eq!(
            c.reset_device_exact(),
            Err(GpuRollbackStepV1::DeviceResetReadback)
        );
        assert!(!again.confirmed(c));
        assert!(again.stopped(rt, c).is_none());
        assert!(!rt.controlq_state.descriptor_reuse_permitted());
    });
}

#[test]
fn pending_display_change_cannot_consume_the_old_async_reply_during_reset() {
    for s in [0, RESET_NEEDED, READY_DEVICE | RESET_NEEDED] {
        fixture(false, |rt, _| {
            assert!(rt.cmd_resource_flush_async(1, PIXEL, None));
            let before = COMPLETED_SCANOUT_FLUSHES.load(Ordering::Acquire);
            // SAFETY: the fixture owns the configuration, response and ring.
            unsafe {
                ptr::write_volatile(
                    rt.resp_uva.cast::<VirtioGpuCtrlHdr>(),
                    VirtioGpuCtrlHdr {
                        type_: VIRTIO_GPU_RESP_OK_NODATA,
                        flags: VIRTIO_GPU_FLAG_FENCE,
                        fence_id: rt.controlq_last_owned_fence_id,
                        ..VirtioGpuCtrlHdr::default()
                    },
                );
                ptr::write_volatile(
                    addr_of_mut!((*rt.used_uva).ring).cast::<VirtqUsedElem>(),
                    VirtqUsedElem {
                        id: 0,
                        len: core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
                    },
                );
                fence(Ordering::Release);
                ptr::write_volatile(addr_of_mut!((*rt.used_uva).idx), 1);
                ptr::write_volatile(addr_of_mut!((*rt.common).device_status), s);
            }
            assert!(reset_pending(rt));
            assert!(!rt.display_mode_queue_ready());
            assert_eq!(
                rt.observe_present_async_terminal_once(),
                PresentAsyncStateV1::InFlight
            );
            assert_eq!(rt.last_used_idx, 0);
            assert_eq!(rt.driver_avail_idx, 1);
            assert_eq!(COMPLETED_SCANOUT_FLUSHES.load(Ordering::Acquire), before);
            assert!(Boundary::capture(rt, OWNER).is_some());
        })
    }
}

#[test]
fn a_reset_seen_at_driver_ok_is_not_lost_on_the_next_read() {
    for a in 0..=u8::MAX {
        for b in 0..=u8::MAX {
            let wanted = if a == 15 && b == 15 {
                Some(false)
            } else if [0, 15, 64, 79].contains(&a) && [0, 15, 64, 79].contains(&b) {
                Some(true)
            } else {
                None
            };
            assert_eq!(recheck(a, b), wanted);
        }
    }
}

fn consume_first(rt: &mut GpuRuntime, mut replay: Replay, length: usize) -> Replay {
    for &op in &COMMANDS[..length] {
        assert!(command(rt, op, None));
        replay = replay.accept(rt).unwrap();
    }
    replay
}

#[test]
fn timeout_at_transfer_or_flush_restarts_from_the_first_response_with_fresh_fences() {
    for kind in 0..3 {
        for length in [4, 5] {
            for end in 0..=6 {
                fixture(false, |rt, c| {
                    let b = interrupt(rt, kind);
                    let old = b.prior;
                    let publications = COMPLETED_SCANOUT_FLUSHES.load(Ordering::Acquire);
                    let first = restart(rt, c, b);
                    let started = consume_first(rt, first, length);
                    let _ = interrupt(rt, length - 4);
                    let again = started.stop_outstanding(rt, c).unwrap();
                    assert!(again.renewed && again.occupied && !again.confirmed(c));
                    assert_eq!(again.prior, old + length as u64 + 1);
                    let replay = restart(rt, c, again);
                    let finish = consume_first(rt, replay, end);
                    assert_eq!(
                        rt.controlq_last_owned_fence_id,
                        old + length as u64 + 1 + end as u64
                    );
                    assert_eq!(finish.complete(), end == 6);
                    assert_eq!(
                        COMPLETED_SCANOUT_FLUSHES.load(Ordering::Acquire),
                        publications
                    );
                });
            }
        }
    }
}

#[test]
fn exact_prefix_notification_and_single_retry_are_mandatory() {
    for length in [4, 5] {
        for fault in 0..21 {
            fixture(false, |rt, c| {
                let old = interrupt(rt, 0);
                let first = restart(rt, c, old);
                let mut prefix = consume_first(rt, first, length);
                let _ = interrupt(rt, length - 4);
                let GpuControlqStateV1::Indeterminate {
                    transaction: Some(tx),
                    reason,
                } = &mut rt.controlq_state
                else {
                    unreachable!()
                };
                match fault {
                    0 => prefix.matched -= 1,
                    1 => prefix.matched += 1,
                    2 => prefix.before.prior += 1,
                    3 => prefix.before.renewed = true,
                    4 => prefix.before.owner += 1,
                    5 => rt.base_phys += 4096,
                    6 => rt.fb_base_phys += 4096,
                    7 => rt.negotiated_features ^= 1,
                    8 => c.device_mutated = false,
                    9 => c.queue_configured = false,
                    10 => {
                        c.device_reset_receipt = Some(GpuDeviceResetReceiptV1::PciResetReadbackZero)
                    }
                    11 => {
                        c.queue_stop_receipt =
                            Some(GpuQueueStopReceiptV1::PciDisabledAfterDeviceResetReadbackZero)
                    }
                    12 => {
                        c.device_reset_observation = Some(GpuResetZeroObservationV1::ObservedZero {
                            transport: GpuResetZeroTransportV1::PciModern,
                            polls: 1,
                        })
                    }
                    13 => tx.notify_receipt = None,
                    14 => tx.submission.request_type = COMMANDS[9 - length],
                    15 => tx.submission.completion_mode = GpuControlqCompletionModeV1::AsyncPresent,
                    16 => *reason = GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed,
                    17 => rt.scanout_set = false,
                    18 => tx.submission.fence_id += 1,
                    19 => rt.last_used_idx += 1,
                    20 => rt.driver_avail_idx += 1,
                    _ => unreachable!(),
                }
                assert!(prefix.stop_outstanding(rt, c).is_none(), "fault {fault}");
            });
        }
    }
}

#[test]
fn no_stale_or_second_ambiguous_completion_during_a_reconstruction() {
    for length in [4, 5] {
        for stop in 0..=6 {
            fixture(false, |rt, c| {
                let b = interrupt(rt, 0);
                let old = b.prior;
                let first = restart(rt, c, b);
                let prefix = consume_first(rt, first, length);
                let _ = interrupt(rt, length - 4);
                let second = prefix.stop_outstanding(rt, c).unwrap();
                let second = restart(rt, c, second);
                if stop == 6 {
                    let second = consume_first(rt, second, length);
                    let _ = interrupt(rt, length - 4);
                    assert!(second.stop_outstanding(rt, c).is_none());
                    return;
                }
                let second = consume_first(rt, second, stop);
                assert!(!command(rt, COMMANDS[stop], Some(old + stop as u64 + 1)));
                assert!(second.accept(rt).is_none());
            });
        }
    }
}

#[test]
fn completed_or_unretired_replay_cannot_issue_a_third_queue() {
    for length in [4, 5] {
        fixture(false, |rt, c| {
            let b = interrupt(rt, 0);
            let first = restart(rt, c, b);
            let prefix = consume_first(rt, first, length);
            assert!(command(rt, COMMANDS[length], None));
            assert!(prefix.stop_outstanding(rt, c).is_none());
        });
        fixture(false, |rt, c| {
            let b = interrupt(rt, 0);
            let first = restart(rt, c, b);
            let prefix = consume_first(rt, first, length);
            let _ = interrupt(rt, length - 4);
            let second = prefix.stop_outstanding(rt, c).unwrap();
            script(rt, c, true);
            surrender(rt, c);
            assert!(c.reset_device_exact().is_err());
            assert!(!second.confirmed(c));
            assert!(second.stopped(rt, c).is_none());
        });
    }
}

#[test]
fn diagnostic_reserves_every_fence_and_unknown_status_never_permits_a_retry() {
    for (outer, extra) in [(None, 8), (Some(1), 13), (Some(2), 14)] {
        assert!(can_inject(u64::MAX - extra, outer));
        assert!(!can_inject(u64::MAX - extra + 1, outer));
        assert!(!can_inject(0, outer));
    }
    assert!(!can_inject(100, Some(0)) && !can_inject(100, Some(3)));
    for length in [4, 5] {
        for status in [0u8, 1, 3, 7, 15, 16, 64, 79, 128, 143, 192, 255] {
            fixture(false, |rt, c| {
                let old = interrupt(rt, 1);
                let replay = restart(rt, c, old);
                let prefix = consume_first(rt, replay, length);
                let _ = interrupt(rt, length - 4);
                // SAFETY: the fixture owns this private scripted register.
                unsafe { ptr::write_volatile(addr_of_mut!((*rt.common).device_status), status) };
                assert_eq!(
                    prefix.stop_outstanding(rt, c).is_some(),
                    [0, 15, 64, 79].contains(&status)
                );
            });
        }
    }
}
