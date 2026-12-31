//! Executes the production GPU queue methods against the existing in-memory
//! ring fixtures. This is a host contract test, never GPU/DMA/live authority.
//! GPU singleton health/counters are shared by these production fixtures;
//! run this harness with `--test-threads=1`, including its waiting regressions.
#![allow(dead_code, unused_imports, unused_variables)]
extern crate alloc;

#[macro_export]
macro_rules! serial_println {
    ($($args:tt)*) => { let _ = format_args!($($args)*); };
}

mod syscall {
    pub fn sys_exo_map_caps(_: usize, _: usize, _: usize, _: libos_common::cap::Perm) -> isize {
        -abi::errno::ENOSYS
    }
}
// This fixture has no guest KLog2 ring, just like its frame-digest hook below.
mod trace {
    pub mod klog2 {
        pub(crate) fn emit_app_effect_observed(_: u64, _: u32, _: u32, _: u32, _: u32) {}
        pub(crate) fn emit_dawn_shared_page(_: &abi::klog2::DawnSharedPageScanout) -> bool {
            true
        }
        pub(crate) fn emit_dawn_surface_scanout(_: &abi::klog2::KlogDawnSurfaceScanoutV1) -> bool {
            true
        }
        pub(crate) fn emit_dawn_submission(_: &abi::klog2::KlogDawnFrameSubmissionV1) {}
        pub(crate) fn emit_dawn_gpu_frame(_: &abi::klog2::KlogDawnGpuFrameV1, _: bool) {}
        pub(crate) fn emit_dawn_pixel_comparison(
            _: abi::klog2::KlogEventId,
            _: &abi::klog2::KlogDawnPixelComparisonV1,
        ) {
        }
        pub(crate) fn emit_dawn_composite_frame(
            _: u64,
            _: &crate::virgl_composition::FrameFacts,
            _: [u8; 32],
        ) {
        }
    }
}
mod orchestrator {
    pub fn monotonic_ms() -> u64 {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_millis() as u64
    }
}
mod ui {
    pub mod runtime {
        pub struct RenderRequest;
        impl RenderRequest {
            pub fn dirty(_: &'static str) -> Self {
                Self
            }
        }
        pub fn request_render(_: RenderRequest) {}
        pub fn last_input_ms_any() -> u64 {
            0
        }
        pub fn rdtsc() -> u64 {
            static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            START
                .get_or_init(std::time::Instant::now)
                .elapsed()
                .as_nanos() as u64
        }
    }
}
mod drivers {
    pub mod framebuffer {
        pub struct ClipRect {
            pub x: i32,
            pub y: i32,
            pub w: i32,
            pub h: i32,
        }
        pub fn fb_info() -> Option<libos_common::bootinfo::BootFbInfo> {
            None
        }
        pub fn set_display_mode(_: u32, _: u32) -> bool {
            false
        }
        pub fn fb_base_uva() -> Option<usize> {
            None
        }
        pub fn hud_tsc_hz() -> u64 {
            1_000_000_000
        }
    }
    pub mod input {
        pub mod virtio_input {
            pub(crate) fn graphics_display_events() -> u32 {
                0
            }
            pub(crate) fn borrow_graphics_irq(
                _: u32,
                _: u32,
                _: usize,
                _: usize,
                _: u16,
            ) -> Result<(abi::pci_irq::Entry, abi::pci_irq::LineObservation), &'static str>
            {
                Err("host_fixture_has_no_irq_authority")
            }
            pub(crate) fn observe_graphics_irq(
                _: bool,
            ) -> Result<abi::pci_irq::LineObservation, &'static str> {
                Err("host_fixture_has_no_irq_authority")
            }
            pub(crate) fn observe_graphics_frame_irq() -> Result<
                (
                    abi::pci_irq::LineObservation,
                    Option<libos_common::mac_graphics_frame::DisplayConfigurationReceiptV1>,
                ),
                &'static str,
            > {
                Err("host_fixture_has_no_irq_authority")
            }
            pub(crate) fn configure_graphics_display(
                _: abi::graphics_bootinfo::GraphicsTransportEntryV1,
                _: u32,
                _: u32,
                _: u32,
            ) -> Result<(), &'static str> {
                Err("host_fixture_has_no_irq_authority")
            }
            pub(crate) fn release_graphics_irq_after_off(
                _: abi::pci_irq::Entry,
            ) -> Result<(), &'static str> {
                Err("host_fixture_has_no_irq_authority")
            }
        }
    }
    pub mod virtio {
        pub use libos_common::virtio::mmio::VirtioMmioRegs;
        std::thread_local! {
            static IRQ_HOOK: std::cell::RefCell<Option<(u32, Box<dyn FnOnce()>)>> =
                const { std::cell::RefCell::new(None) };
        }
        pub fn with_irq_hook<T>(
            calls: u32,
            hook: impl FnOnce() + 'static,
            run: impl FnOnce() -> T,
        ) -> T {
            assert!(calls != 0);
            IRQ_HOOK.with(|slot| {
                assert!(slot.borrow().is_none());
                *slot.borrow_mut() = Some((calls, Box::new(hook)));
            });
            struct Clear;
            impl Drop for Clear {
                fn drop(&mut self) {
                    IRQ_HOOK.with(|slot| *slot.borrow_mut() = None);
                }
            }
            let _clear = Clear;
            run()
        }
        pub fn poll_irq() {
            let hook = IRQ_HOOK.with(|slot| {
                let mut slot = slot.borrow_mut();
                let pending = slot.as_mut()?;
                pending.0 -= 1;
                (pending.0 == 0).then(|| slot.take().unwrap().1)
            });
            if let Some(hook) = hook {
                hook();
            }
        }
    }
}

// The queue and composition fixtures share the same production module.
#[path = "support/gpu_virgl_composition_contract.rs"]
mod gpu_virgl_composition_contract;
#[path = "../src/drivers/virtio/gpu/present_trace.rs"]
mod present_trace;
#[path = "../src/drivers/virtio/transport/mod.rs"]
mod transport;
#[path = "../src/drivers/virtio/gpu/virgl.rs"]
mod virgl;
#[path = "../src/drivers/virtio/gpu/virgl_composition.rs"]
mod virgl_composition;
mod gpu {
    use super::present_trace;
    use super::virgl;
    use super::virgl_composition;
    include!("../src/drivers/virtio/gpu/prelude_types.rs");
    include!("../src/drivers/virtio/gpu/local_close.rs");
    include!("../src/drivers/virtio/gpu/backing.rs");
    include!("../src/drivers/virtio/gpu/queue_runtime.rs");
    include!("../src/drivers/virtio/gpu/display_mode.rs");
    include!("../src/drivers/virtio/gpu/virgl_runtime.rs");
    include!("../src/drivers/virtio/gpu/composition_runtime.rs");
    // The production lifecycle tests use local scripted register memory; native
    // IRQ/DMA/mapping operations are never supplied by this host harness.
    include!("../src/drivers/virtio/gpu/init_path.rs");
    // Compile the public adapter hooks against this fixture's same singleton;
    // this provides no native mapping, DMA registration or IRQ authority.
    struct FixtureRuntimeGuard(spin::MutexGuard<'static, GpuLifecycleSlotV1>);
    impl core::ops::Deref for FixtureRuntimeGuard {
        type Target = GpuRuntime;
        fn deref(&self) -> &GpuRuntime {
            match &*self.0 {
                GpuLifecycleSlotV1::Active { runtime, .. } => runtime,
                _ => panic!("fixture active runtime"),
            }
        }
    }
    impl core::ops::DerefMut for FixtureRuntimeGuard {
        fn deref_mut(&mut self) -> &mut GpuRuntime {
            match &mut *self.0 {
                GpuLifecycleSlotV1::Active { runtime, .. } => runtime,
                _ => panic!("fixture active runtime"),
            }
        }
    }
    fn try_lock_runtime(_: &str) -> Option<FixtureRuntimeGuard> {
        let guard = GPU_LIFECYCLE.try_lock()?;
        matches!(&*guard, GpuLifecycleSlotV1::Active { .. }).then_some(FixtureRuntimeGuard(guard))
    }
    static FB_FULL_BYTES: AtomicU64 = AtomicU64::new(0);
    static PRESENT_BYTES_ACCUM: AtomicU64 = AtomicU64::new(0);
    static PRESENT_RECTS_ACCUM: AtomicU64 = AtomicU64::new(0);
    static PRESENT_CALLS_ACCUM: AtomicU64 = AtomicU64::new(0);
    const GUEST_FRAME_DIGEST_SOURCE_FRAMEBUFFER_PRESENT_DAMAGE: u32 = 2;
    static INIT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
    static PRESENT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
    // Per test thread, like the async completion poll count (prelude_types).
    std::thread_local! {
        static GPU_HEALTHY_PER_TEST: AtomicBool = const { AtomicBool::new(true) };
    }
    static GPU_HEALTHY: PerTestAtomicBool = PerTestAtomicBool(&GPU_HEALTHY_PER_TEST);
    fn mark_unhealthy(_: &str) {
        GPU_HEALTHY.store(false, Ordering::Release);
    }
    fn reset_health() {
        GPU_HEALTHY.store(true, Ordering::Release);
        PRESENT_ASYNC_COMPLETION_POLLS.store(0, Ordering::Relaxed);
    }
    fn emit_guest_frame_digest_event(_: u64, _: GuestFrameDigestPending) {}

    #[test]
    fn large_clients_avoid_serial_loans_but_shared_verification_and_cursors_keep_them() {
        assert!(use_shared_upload(0, 4096, 31, false));
        assert!(!use_shared_upload(0, 4096, 32, false));
        assert!(!use_shared_upload(5, 1720 * 4, 1200, false));
        assert!(use_shared_upload(5, 1720 * 4, 1200, true));
        assert!(use_shared_upload(MAX_WINDOW_QUADS, 4096, 64, false));
        assert!(!use_shared_upload(1, u32::MAX, 2, false));
    }

    #[test]
    fn a_shared_cursor_never_lifts_fading_windows_or_terminal_cells_above_the_scene() {
        use WindowCheck::{None, Windows};
        let mut marks = WindowComparisons::default();
        assert_eq!(marks.select(1, 1, 0, true, true), None);
        assert_eq!(marks.select(2, 0, 1, true, true), None);
        assert_eq!(marks.select(3, 0, 0, true, true), Windows);
        assert_eq!(marks.select(4, 1, 0, true, false), Windows);
    }

    #[cfg(feature = "dawn-virgl-motion")]
    #[test]
    fn an_earlier_comparison_does_not_consume_a_later_periodic_request() {
        use WindowCheck::Windows;
        let mut marks = WindowComparisons::default();
        assert_eq!(marks.select(511, 2, 0, true, false), Windows);
        let first = marks.due(2);
        assert_eq!(first, None);
        assert_eq!(marks.select(512, 1, 0, false, false), Windows);
        marks.compared(Windows, 2, 0, first);
        assert_eq!(marks.periodic, [1, 0]);
        let one = marks.due(2);
        assert_eq!(one, Some(0));
        assert_eq!(marks.select(1024, 2, 0, false, false), Windows);
        marks.compared(Windows, 2, 0, one);
        assert_eq!(marks.periodic, [0, 1]);
        assert_eq!(marks.select(1025, 2, 0, false, false), Windows);
        marks.compared(Windows, 2, 0, marks.due(2));
        assert_eq!(marks.periodic, [0, 0]);
    }

    #[cfg(feature = "dawn-virgl-motion")]
    #[test]
    fn reversing_a_passage_preserves_periodic_and_first_window_comparisons() {
        use WindowCheck::{Cells, None, Windows};
        let mut marks = WindowComparisons::default();
        assert_eq!(marks.select(1, 1, 1, false, true), None);
        assert_eq!(marks.select(2, 1, 1, false, false), Windows);
        marks.compared(Windows, 1, 1, marks.due(1));
        assert_eq!(marks.select(3, 1, 1, false, false), Cells);
        marks.compared(Cells, 1, 1, marks.due(1));
        assert_eq!(marks.select(4, 2, 1, false, false), Windows);
        marks.compared(Windows, 2, 1, marks.due(2));
        assert_eq!(marks.select(512, 2, 1, false, true), None);
        assert_eq!(marks.select(1024, 1, 1, false, true), None);
        assert_eq!(marks.select(1025, 0, 0, false, false), None);
        assert_eq!(marks.select(1026, 1, 1, false, false), Windows);
        marks.compared(Windows, 1, 1, marks.due(1));
        assert_eq!(marks.select(1027, 1, 1, false, false), None);
        assert_eq!(marks.select(1028, 2, 1, false, false), Windows);
        // No comparison succeeded yet.
        assert_eq!(marks.select(1029, 2, 1, false, false), Windows);
        marks.compared(Windows, 2, 1, marks.due(2));
        assert_eq!(marks.select(1030, 2, 1, false, false), None);
        assert_eq!(
            marks
                .select(1536, 2, 1, false, false)
                .when_ready(true, true),
            None
        );
        assert_eq!(
            marks
                .select(1537, 2, 1, false, false)
                .when_ready(false, false),
            None
        );
        assert!(CURSOR_REFERENCE_REQUESTED.swap(false, Ordering::AcqRel));
        assert_eq!(
            marks
                .select(1538, 2, 1, false, false)
                .when_ready(false, true),
            Windows
        );
        marks.compared(Windows, 2, 1, marks.due(2));
        assert_eq!(marks.select(1539, 2, 1, false, false), None);
        assert_eq!(
            marks
                .select(1540, 2, 2, false, false)
                .when_ready(false, false),
            None
        );
        assert!(CURSOR_REFERENCE_REQUESTED.swap(false, Ordering::AcqRel));
        assert_eq!(marks.select(1541, 2, 2, false, false), Cells);
    }

    #[test]
    fn only_a_finished_day_frame_retains_the_uploaded_sky_and_actor_uniforms() {
        let mut d = virgl_composition::GrainDraw {
            count: 12,
            uniforms: [0; 20],
        };
        let p = Some((4, [7.0_f32.to_bits(), 0, 0]));
        assert!(SkyProjection::selected(p, Some(d)).is_none());
        d.uniforms[16..20].copy_from_slice(&[1. / 1280., 1. / 400., -960., 37.].map(f32::to_bits));
        assert!(SkyProjection::selected(None, Some(d)).is_none());
        assert!(SkyProjection::selected(Some((1, [0; 3])), Some(d)).is_none());
        let sky = SkyProjection::selected(p, Some(d));
        let frame = CompletedDawnFrame {
            work: abi::klog2::KlogDawnFrameSubmissionV1 {
                generation: 7,
                ordinal: 12,
                counter_hz: 24_000_000,
                fence: 638,
                first_submit: 100,
                completed: 101,
                ..Default::default()
            },
        };
        let mut slot = SkyReceipt([0; 16]);
        for i in 0..4 {
            slot.set(frame, 7, 7, sky);
            assert_eq!(slot.0[0], u64::from_le_bytes(*b"KGCLOUD1"));
            assert_eq!(&slot.0[1..8], &[7, 12, 638, 100, 101, 24_000_000, 4]);
            assert_eq!(
                &slot.0[8..12],
                &d.uniforms[16..20]
                    .iter()
                    .copied()
                    .map(u64::from)
                    .collect::<Vec<_>>()
            );
            assert_eq!(slot.0[12], u64::from(7.0_f32.to_bits()));
            let mut next = frame;
            if i == 0 {
                next.work.completed = 99;
            }
            if i == 1 {
                next.work.fence = 0;
            }
            slot.set(
                next,
                7,
                if i == 2 { 8 } else { 7 },
                if i == 3 { None } else { sky },
            );
            assert_eq!(slot.0, [0; 16]);
        }
    }

    #[test]
    fn first_flight_counts_zero_before_projection_and_clears_stale_samples() {
        let frame = CompletedDawnFrame {
            work: abi::klog2::KlogDawnFrameSubmissionV1 {
                generation: 3,
                ordinal: 61,
                counter_hz: 24_000_000,
                fence: 360,
                first_submit: 120,
                completed: 127,
                ..Default::default()
            },
        };
        let mut slot = SkyReceipt([0; 16]);
        let bytes = 29_360_128;
        for count in [0, 1, 61] {
            slot.first_flight(frame, 3, 3, count, bytes);
            assert_eq!(slot.0[0], u64::from_le_bytes(*b"KGFIRST1"));
            assert_eq!(
                &slot.0[1..9],
                &[3, 61, 360, 120, 127, 24_000_000, u64::from(count), bytes]
            );
            assert_eq!(&slot.0[9..15], &[0; 6]);
            assert_eq!(
                slot.0[15],
                slot.0[..15].iter().fold(0u64, |v, x| v.rotate_left(7) ^ x)
            );
        }
        for (owner, ready, count, reservation) in [
            (2, 2, 0, bytes),
            (3, 4, 0, bytes),
            (3, 3, 62, bytes),
            (3, 3, 0, bytes - 1),
            (3, 3, 0, 0),
        ] {
            slot.first_flight(frame, 3, 3, 1, bytes);
            assert_ne!(slot.0[0], 0);
            slot.first_flight(frame, owner, ready, count, reservation);
            assert_eq!(slot.0, [0; 16]);
        }
    }

    #[test]
    fn a_completed_frame_requires_a_complete_flush_of_the_current_owner() {
        let frame = CompletedDawnFrame {
            work: abi::klog2::KlogDawnFrameSubmissionV1 {
                generation: 7,
                ordinal: 12,
                counter_hz: 24_000_000,
                fence: 638,
                first_submit: 100,
                completed: 101,
                ..Default::default()
            },
        };
        assert!(frame.valid(7, 7));
        for (owner, ready) in [(0, 0), (6, 6), (7, 0), (7, 8), (8, 7)] {
            assert!(!frame.valid(owner, ready));
        }
        for i in 0..7 {
            let mut bad = frame;
            match i {
                0 => bad.work.generation = 0,
                1 => bad.work.ordinal = 0,
                2 => bad.work.counter_hz = 0,
                3 => bad.work.fence = 0,
                4 => bad.work.first_submit = 0,
                5 => bad.work.completed = 99,
                _ => bad.work.generation = 8,
            }
            assert!(!bad.valid(7, 7));
        }
    }

    #[test]
    fn a_reused_gpu_owner_never_carries_an_ink_witness_across_display_size_changes() {
        for (w, h) in [(1280u64, 720u64), (3840, 2160), (1280, 720)] {
            DAWN_READY_OWNER.store(7, Ordering::Release);
            BOOT_CAPACITY.store((w << 32) | h, Ordering::Release);
            assert_eq!(INK_AUDITED.load(Ordering::Acquire), 0);
            assert_eq!(ink_needs_reference(), cfg!(feature = "dawn-virgl-motion"));
            INK_AUDITED.store(7, Ordering::Release);
            assert!(!ink_needs_reference());
            let entry = SubmittedDraw {
                id: (7, 4),
                projection: Some((4, [1, 2, 3])),
            };
            *DRAW_SUBMISSION.lock() = Some(entry);
            *LAST_SUBMISSION.lock() = Some(CompletedDawnFrame {
                work: Default::default(),
            });
            assert_eq!(submitted_dawn_draw(), Some(entry));
            forget_dawn_session();
            assert_eq!(submitted_dawn_draw(), None);
            assert!(LAST_SUBMISSION.lock().is_none());
            assert!(latest_dawn_submission().is_none());
            assert_eq!(BOOT_CAPACITY.load(Ordering::Acquire), 0);
            assert_eq!(INK_AUDITED.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn explicit_wait_reaches_ninth_irq_observation_without_consuming_scheduled_budget() {
        reset_health();
        let mut fake = controlq_fsm_tests::FakeGpuQueueV1::new();
        assert!(fake.runtime.cmd_resource_flush_async(
            1,
            VirtioGpuRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1
            },
            None,
        ));
        let submission = fake.runtime.controlq_state.submission().unwrap();
        let fence_id = submission.fence_id;
        let used_idx = submission.expected_used_idx;
        let resp = fake.resp.as_mut_ptr().cast::<VirtioGpuCtrlHdr>();
        let used = &mut *fake.used as *mut VirtqUsed;
        let completed = std::rc::Rc::new(std::cell::Cell::new(false));
        let observed = completed.clone();
        let accepted = crate::drivers::virtio::with_irq_hook(
            9,
            move || {
                // Scripted device completion on the same thread, only after the
                // production wait has made more than 128 pending observations.
                unsafe {
                    ptr::write_volatile(
                        resp,
                        VirtioGpuCtrlHdr {
                            type_: VIRTIO_GPU_RESP_OK_NODATA,
                            flags: VIRTIO_GPU_FLAG_FENCE,
                            fence_id,
                            ..VirtioGpuCtrlHdr::default()
                        },
                    );
                    let ring = addr_of_mut!((*used).ring).cast::<VirtqUsedElem>();
                    ptr::write_volatile(ring, VirtqUsedElem { id: 0, len: 24 });
                    fence(Ordering::Release);
                    ptr::write_volatile(addr_of_mut!((*used).idx), used_idx);
                }
                observed.set(true);
            },
            || {
                fake.runtime
                    .wait_present_async_completion(SUBMIT_TIME_BUDGET_MS)
            },
        );
        assert!(accepted && completed.get());
        assert_eq!(fake.runtime.last_used_idx, used_idx);
        assert_eq!(PRESENT_ASYNC_COMPLETION_POLLS.load(Ordering::Relaxed), 0);
        assert_eq!(
            fake.runtime.controlq_state.observation(),
            GpuControlqObservationV1::Idle
        );
        assert!(fake.runtime.controlq_state.descriptor_reuse_permitted());
    }

    #[test]
    fn scheduled_async_observations_still_stop_at_128_without_reuse() {
        reset_health();
        let mut fake = controlq_fsm_tests::FakeGpuQueueV1::new();
        assert!(fake.runtime.cmd_resource_flush_async(
            1,
            VirtioGpuRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1
            },
            None,
        ));
        let request = *fake.req;
        let response = *fake.resp;
        for _ in 1..RESP_POLL_LIMIT {
            assert_eq!(
                fake.runtime.poll_present_async_completion(),
                PresentAsyncStateV1::InFlight
            );
        }
        assert_eq!(
            fake.runtime.poll_present_async_completion(),
            PresentAsyncStateV1::Invalidated(
                GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed
            )
        );
        assert!(!fake.runtime.controlq_state.descriptor_reuse_permitted());
        assert!(!fake.runtime.cmd_resource_flush_async(
            1,
            VirtioGpuRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1
            },
            None,
        ));
        assert_eq!(*fake.req, request);
        assert_eq!(*fake.resp, response);
        reset_health();
    }

    #[test]
    fn explicit_wait_deadline_still_invalidates_and_keeps_owned_buffers() {
        reset_health();
        let mut fake = controlq_fsm_tests::FakeGpuQueueV1::new();
        assert!(fake.runtime.cmd_resource_flush_async(
            1,
            VirtioGpuRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1
            },
            None,
        ));
        let request = *fake.req;
        let response = *fake.resp;
        assert!(!fake.runtime.wait_present_async_completion(1));
        assert_eq!(
            fake.runtime.controlq_state.observation(),
            GpuControlqObservationV1::Indeterminate(
                GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed
            )
        );
        assert!(!fake.runtime.controlq_state.descriptor_reuse_permitted());
        assert!(!fake.runtime.cmd_resource_flush_async(
            1,
            VirtioGpuRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1
            },
            None,
        ));
        assert_eq!(*fake.req, request);
        assert_eq!(*fake.resp, response);
        reset_health();
    }
}

// Executes the same pure frontend used by the guest, not a model copy.
#[path = "../src/orchestrator/gpu_observation_channel.rs"]
mod gpu_observation_channel;
#[path = "../src/runtime/tasks/gpu_probe.rs"]
mod gpu_probe_frontend;
