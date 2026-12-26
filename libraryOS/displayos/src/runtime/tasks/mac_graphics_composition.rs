//! Fixed Mac scene policy and immutable-source custody. GPU driver owns only
//! its mechanism/session. No CPU framebuffer composition supplies these pixels.
use super::mac_graphics_composition_contract::{Binding, Identity};
use super::mac_graphics_pixels::{self as pixels, Geometry};
use crate::drivers::virtio::gpu;
use crate::util::sync::Mutex;
use abi::proof::Digest256;
use alloc::vec::Vec;
use libos_common::{
    input_target_window as w, mac_graphics_frame::CompositionFailureV1 as CaptureFailure,
    mac_graphics_gpu as wire,
};
#[cfg(not(feature = "mac-graphics-interaction12"))]
type ActiveFrame = wire::GpuFrameV1;
#[cfg(feature = "mac-graphics-interaction12")]
type ActiveFrame = libos_common::mac_graphics_interaction_gpu::InteractionGpuFrameV1;
#[cfg(not(feature = "mac-graphics-interaction12"))]
type ActiveInput = w::Input;
#[cfg(feature = "mac-graphics-interaction12")]
type ActiveInput = libos_common::mac_graphics_interaction::InputCycleV1;
#[cfg(not(feature = "mac-graphics-interaction12"))]
type ActiveSeat = libos_common::mac_graphics_seat::GtkSeatV1;
#[cfg(feature = "mac-graphics-interaction12")]
type ActiveSeat = libos_common::mac_graphics_interaction::SeatCycleV1;
const FRAME_LIMIT: u32 = if cfg!(feature = "mac-graphics-interaction12") {
    12
} else {
    3
};
fn evidence(frame: &ActiveFrame) -> wire::FrameEvidenceV1 {
    #[cfg(feature = "mac-graphics-interaction12")]
    {
        frame.evidence
    }
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    {
        frame.evidence()
    }
}
fn sequence(ordinal: u32) -> Option<u64> {
    #[cfg(feature = "mac-graphics-interaction12")]
    {
        libos_common::mac_graphics_interaction_transport::frame_sequence(ordinal)
    }
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    {
        w::FRAME_SEQUENCES
            .get(ordinal.checked_sub(1)? as usize)
            .copied()
    }
}
fn record_digest(ordinal: u32, bytes: &[u8]) -> Option<Digest256> {
    let sequence = sequence(ordinal)?;
    #[cfg(feature = "mac-graphics-interaction12")]
    {
        Some(
            libos_common::mac_graphics_interaction_transport::record_digest(
                sequence,
                w::FRAME,
                bytes,
            ),
        )
    }
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    {
        Some(w::record_digest(sequence, w::FRAME, bytes))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Empty,
    Staging,
    Held,
    Bound,
    Acked,
    Closing,
    Closed,
    Unknown,
}
struct OwnedSources {
    background: Vec<u32>,
    gtk: super::mac_graphics_gtk::OwnedGtkSnapshot,
    descriptors: [wire::SourceV1; 2],
}
struct State {
    phase: Phase,
    generation: Option<u64>,
    sources: Option<OwnedSources>,
    held: Option<gpu::CompositionHeldReceiptV1>,
    frame: Option<ActiveFrame>,
    digest: Option<Digest256>,
    closed: Option<gpu::CompositionPhysicalClosedReceiptV1>,
    binding: Binding,
    begin_failure: Option<libos_common::mac_graphics_begin_observation::BeginObservationV1>,
}
static STATE: Mutex<State> = Mutex::new(State {
    phase: Phase::Empty,
    generation: None,
    sources: None,
    held: None,
    frame: None,
    digest: None,
    closed: None,
    binding: {
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            Binding::new_interaction12()
        }
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        {
            Binding::new()
        }
    },
    begin_failure: None,
});
pub(crate) fn begin_failure_observation()
-> Option<libos_common::mac_graphics_begin_observation::BeginObservationV1> {
    STATE.lock().begin_failure
}
fn identity(frame: &ActiveFrame) -> Identity {
    let frame = evidence(frame);
    Identity {
        generation: frame.lifecycle_generation,
        ordinal: frame.ordinal,
        frame_id: frame.frame_id,
    }
}

fn bytes(pixels: &[u32]) -> &[u8] {
    // aarch64/x86_64 guest pixels are little-endian. The immutable owned slice
    // stays alive through every actual upload, held frame and exact ACK.
    unsafe { core::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len() * 4) }
}
#[cfg(not(feature = "mac-graphics-interaction12"))]
fn move_continuous_gtk(window: u16, width: u32, height: u32) -> Result<(), ()> {
    let mut position = None;
    crate::ui::compositor::with_window_mut(window, |win| {
        let r = win.client_rect();
        if win.visible
            && !win.retired
            && win.ext.is_none()
            && r.y >= 0
            && r.y + r.h <= height as i32
        {
            let delta = if r.x + r.w + 32 <= width as i32 {
                32
            } else if r.x >= 32 {
                -32
            } else {
                0
            };
            if delta != 0 {
                position = Some((win.rect.x + delta, win.rect.y));
            }
        }
        false
    });
    let (x, y) = position.ok_or(())?;
    crate::ui::compositor::set_window_pos(window, x, y)
        .then_some(())
        .ok_or(())
}
fn snapshots(
    ordinal: u32,
    owner: u32,
    #[cfg(feature = "mac-graphics-interaction12")] retained: Option<
        super::mac_graphics_gtk::OwnedGtkSnapshot,
    >,
) -> Result<OwnedSources, ()> {
    let (width, height) = crate::drivers::framebuffer::fb_size().ok_or(())?;
    let output = Geometry {
        width: u32::try_from(width).map_err(|_| ())?,
        height: u32::try_from(height).map_err(|_| ())?,
    };
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    if ordinal == 3 {
        let receipt = super::mac_graphics_gtk::surface_receipt()
            .map_err(|_| ())?
            .ok_or(())?;
        move_continuous_gtk(receipt.window_id as u16, output.width, output.height)?;
    }
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    let gtk = super::mac_graphics_gtk::owned_snapshot()
        .map_err(|_| ())?
        .ok_or(())?;
    #[cfg(feature = "mac-graphics-interaction12")]
    let gtk = if ordinal == 1 {
        if retained.is_some() {
            return Err(());
        }
        super::mac_graphics_gtk::owned_snapshot()
            .map_err(|_| ())?
            .ok_or(())?
    } else {
        retained.ok_or(())?
    };
    let mut background = None;
    crate::ui::compositor::with_window_mut(6, |win| {
        let rect = win.client_rect();
        if win.title == "Dawn Reactor"
            && win.visible
            && !win.retired
            && win.owner.is_none()
            && win.ext.is_none()
            && rect.x == 0
            && rect.y == 0
            && rect.w == width as i32
            && rect.h == height as i32
            && win.surf_w == rect.w
            && win.surf_h == rect.h
            && win.owned_alpha == crate::ui::window::owned_alpha::OwnedSurfaceAlpha::Opaque
        {
            if let Some(source) =
                crate::ui::window::surf_slice(win.surf_off, win.surf_w, win.surf_h)
            {
                background = Some(
                    source
                        .iter()
                        .map(|p| win.owned_alpha.normalize(*p))
                        .collect::<Vec<_>>(),
                );
            }
        }
        false
    });
    let background = background.ok_or(())?;
    let background_hash = pixels::hashes(&background, output).ok_or(())?;
    let r = gtk.rect;
    let descriptors = [
        wire::SourceV1 {
            resource_id: 3,
            width: output.width,
            height: output.height,
            stride_bytes: output.width.checked_mul(4).ok_or(())?,
            x: 0,
            y: 0,
            owner_id: u64::from(owner),
            window_id: 6,
            surface_id: 6,
            revision: u64::from(ordinal),
            bgra_digest: Digest256(background_hash.bgra),
        },
        wire::SourceV1 {
            resource_id: 4,
            width: gtk.receipt.span.width,
            height: gtk.receipt.span.height,
            stride_bytes: gtk.receipt.span.width.checked_mul(4).ok_or(())?,
            x: u32::try_from(r.x).map_err(|_| ())?,
            y: u32::try_from(r.y).map_err(|_| ())?,
            owner_id: u64::from(gtk.receipt.pid),
            window_id: u64::from(gtk.receipt.window_id),
            surface_id: u64::from(gtk.receipt.surface_id),
            revision: gtk.receipt.owned_revision,
            bgra_digest: Digest256(gtk.receipt.pixels_bgra_digest),
        },
    ];
    Ok(OwnedSources {
        background,
        gtk,
        descriptors,
    })
}
pub(crate) fn invalidate() {
    let generation = {
        let mut s = STATE.lock();
        s.phase = Phase::Unknown;
        s.binding.invalidate();
        s.generation
    };
    if let Some(generation) = generation {
        let _ = gpu::invalidate_virgl_composition(generation);
    }
}
pub(crate) fn capture(
    ordinal: u32,
    ready: &w::Ready,
    ready_digest: Digest256,
    input: Option<(&ActiveInput, Digest256)>,
    seat: Option<ActiveSeat>,
    #[cfg(feature = "mac-graphics-interaction12")] binding: Option<
        &libos_common::mac_graphics_interaction::SeatBindingV1,
    >,
    #[cfg(feature = "mac-graphics-interaction12")] previous_input: Option<(
        &ActiveInput,
        Digest256,
    )>,
    #[cfg(feature = "mac-graphics-interaction12")] retained: Option<
        super::mac_graphics_gtk::OwnedGtkSnapshot,
    >,
) -> Result<ActiveFrame, CaptureFailure> {
    let (generation, prior) = {
        let mut s = STATE.lock();
        let valid = if ordinal == 1 {
            s.phase == Phase::Empty
        } else {
            s.phase == Phase::Acked && s.frame.is_some_and(|f| evidence(&f).ordinal + 1 == ordinal)
        };
        if !valid {
            drop(s);
            invalidate();
            return Err(CaptureFailure::ReceiptState);
        }
        let prior = s.frame.zip(s.digest);
        s.phase = Phase::Staging;
        (s.generation, prior)
    };
    let sources = match snapshots(
        ordinal,
        ready.scope.target_pid,
        #[cfg(feature = "mac-graphics-interaction12")]
        retained,
    ) {
        Ok(s) => s,
        Err(()) => {
            invalidate();
            return Err(CaptureFailure::SourceSnapshot);
        }
    };
    let d = sources.descriptors;
    let output = Geometry {
        width: d[0].width,
        height: d[0].height,
    };
    let expected = match pixels::expected(
        &sources.background,
        output,
        &sources.gtk.pixels,
        Geometry {
            width: d[1].width,
            height: d[1].height,
        },
        d[1].x,
        d[1].y,
    ) {
        Some(v) => v,
        None => {
            STATE.lock().sources = Some(sources);
            invalidate();
            return Err(CaptureFailure::PixelOracle);
        }
    };
    let clear = match gpu::virgl_clear_receipt() {
        Some(c) => libos_common::mac_graphics_frame::ClearReadbackV1 {
            lifecycle_generation: c.lifecycle_generation,
            context_id: c.context_id,
            resource_id: c.resource_id,
            clear_fence: c.clear_fence,
            clear_used_idx: c.clear_used_idx,
            readback_fence: c.readback_fence,
            readback_used_idx: c.readback_used_idx,
            pixel_bgra_digest: c.pixel_bgra_digest,
        },
        None => {
            STATE.lock().sources = Some(sources);
            invalidate();
            return Err(CaptureFailure::ClearReceipt);
        }
    };
    let geometries = d.map(|source| gpu::CompositionGeometryV1 {
        width: source.width,
        height: source.height,
        stride: source.stride_bytes,
    });
    let generation = match generation {
        Some(v) => v,
        None => match gpu::begin_virgl_composition(geometries) {
            Ok(v) => {
                STATE.lock().generation = Some(v);
                v
            }
            Err(observation) => {
                {
                    let mut state = STATE.lock();
                    state.sources = Some(sources);
                    state.begin_failure = Some(observation);
                }
                invalidate();
                return Err(CaptureFailure::BeginSession);
            }
        },
    };
    #[cfg(feature = "gtk-cold-search119")]
    let mut startup_accepted_ms = None;
    let outcome = (|| {
        let source_data = [bytes(&sources.background), bytes(&sources.gtk.pixels)];
        let inputs = core::array::from_fn(|i| gpu::CompositionSourceV1 {
            pixels: source_data[i],
            geometry: geometries[i],
            identity: gpu::CompositionIdentityV1 {
                owner_id: d[i].owner_id,
                window_id: d[i].window_id,
                surface_id: d[i].surface_id,
                revision: d[i].revision,
                bgra_digest: Some(d[i].bgra_digest.0),
            },
            x: d[i].x,
            y: d[i].y,
        });
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        let held = gpu::compose_frame_held(generation, ordinal, inputs)
            .map_err(|_| CaptureFailure::FrameSubmission)?;
        #[cfg(feature = "mac-graphics-interaction12")]
        let held = gpu::compose_frame_held_interaction(
            generation,
            ordinal,
            inputs,
            super::mac_graphics_interaction_clock::sample_ms,
        )
        .map_err(|_| CaptureFailure::FrameSubmission)?;
        #[cfg(feature = "gtk-cold-search119")]
        {
            startup_accepted_ms = held.accepted_flush_clock_ms;
        }
        STATE.lock().held = Some(held);
        let domain = gpu::composition_frame_domain(held, &ready.scope)
            .map_err(|_| CaptureFailure::FrameDomain)?;
        // The callback holds the GPU lifecycle lock. It reads only the frozen
        // actual output and returns tiny owned hashes; no reentry/UI/serial.
        let actual =
            gpu::with_composition_held_pixels(held, |raw| pixels::hashes_bytes(raw, output))
                .map_err(|_| CaptureFailure::HeldReadback)?
                .ok_or(CaptureFailure::HeldReadback)?;
        if actual != expected
            || held
                .facts
                .pixels
                .is_none_or(|p| p.bgra != actual.bgra || p.rgb != actual.rgb)
        {
            return Err(CaptureFailure::PixelMismatch);
        }
        let commands = held
            .commands
            .map(|v| {
                v.map(|v| wire::CommandV1 {
                    queue: v.queue,
                    context_id: v.context_id,
                    request_bytes: v.request_bytes,
                })
            })
            .map(|v| v.ok_or(()));
        let mut exact = [wire::CommandV1 {
            queue: w::FrameCompletionV1::default(),
            context_id: 0,
            request_bytes: 0,
        }; 13];
        for (i, value) in commands.into_iter().enumerate() {
            exact[i] = value.map_err(|_| CaptureFailure::CommandReceipt)?;
        }
        let mut e = wire::FrameEvidenceV1 {
            scope: ready.scope,
            ordinal,
            frame_id: exact[12].queue.fence_id,
            lifecycle_generation: generation,
            framebuffer_pfn: domain.framebuffer_pfn,
            arena_pages: domain.arena_pages,
            backing_iova: held.backing_iova,
            width: held.width,
            height: held.height,
            stride_bytes: held.stride_bytes,
            context_id: held.context_id,
            output_resource: held.output_resource,
            vertex_resource: held.vertex_resource,
            scanout_id: domain.scanout_id,
            actual_hardware_domain: domain.actual_hardware_domain,
            ready_digest,
            input_digest: input.map_or(Digest256::zero(), |v| v.1),
            previous_frame_digest: prior.map_or(Digest256::zero(), |v| v.1),
            rgb_digest: Digest256(actual.rgb),
            bgra_digest: Digest256(actual.bgra),
            expected_rgb_digest: Digest256(expected.rgb),
            expected_bgra_digest: Digest256(expected.bgra),
            oracle_binding_digest: Digest256::zero(),
            ordered_requests_digest: Digest256(held.ordered_requests_digest),
            sources: d,
            dma: domain.dma,
            irq: domain.irq,
            clear,
            configuration: domain.configuration,
            gtk: sources.gtk.receipt,
            commands: exact,
            startup: super::mac_graphics_gtk::startup_observation(),
        };
        e.oracle_binding_digest = e.pixel_oracle_binding();
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        let frame = wire::GpuFrameV1::from_evidence(e, seat);
        #[cfg(feature = "mac-graphics-interaction12")]
        let frame = ActiveFrame { evidence: e, seat };
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        if !frame.matches(
            ready,
            ready_digest,
            input,
            prior.as_ref().map(|(f, d)| (f, *d)),
        ) {
            return Err(CaptureFailure::FrameBinding);
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        if !frame.matches(
            ready,
            ready_digest,
            binding,
            input,
            previous_input,
            prior.as_ref().map(|(f, d)| (f, *d)),
        ) {
            return Err(CaptureFailure::FrameBinding);
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        if ordinal > 1 {
            let digest =
                record_digest(ordinal, &frame.encode()).ok_or(CaptureFailure::FrameBinding)?;
            crate::runtime::tasks::mac_gtk_interaction_flushed(
                ordinal,
                digest,
                libos_common::mac_graphics_interaction_window::flush_digest(&frame),
                held.accepted_flush_clock_ms,
            )
            .map_err(|_| CaptureFailure::FrameBinding)?;
        }
        Ok(frame)
    })();
    let mut state = STATE.lock();
    state.sources = Some(sources);
    match outcome {
        Ok(frame) => {
            let digest =
                record_digest(ordinal, &frame.encode()).ok_or(CaptureFailure::FrameBinding)?;
            if state.binding.held(identity(&frame), digest).is_err() {
                drop(state);
                invalidate();
                return Err(CaptureFailure::ActorBinding);
            }
            state.frame = Some(frame);
            state.digest = None;
            state.phase = Phase::Held;
            drop(state);
            #[cfg(feature = "gtk-cold-search119")]
            if ordinal == 1 {
                let gtk = frame.evidence.gtk;
                super::gtk_cold_search119::startup_gpu(
                    gtk.pid,
                    gtk.request_seq,
                    gtk.request_trace,
                    digest.0,
                    libos_common::mac_graphics_interaction_window::flush_digest(&frame).0,
                    startup_accepted_ms,
                );
            }
            // ActiveFrame::matches above validates the selected mode, seat and
            // cap. Scene accounting is just a counter, not another validator.
            crate::ui::compositor::note_mac_actor_presented();
            Ok(frame)
        }
        Err(failure) => {
            drop(state);
            invalidate();
            Err(failure)
        }
    }
}
pub(crate) fn bind(frame: &ActiveFrame, digest: Digest256) -> Result<(), ()> {
    let outcome = (|| {
        let held = {
            let mut s = STATE.lock();
            if s.phase != Phase::Held || s.frame.as_ref() != Some(frame) || s.digest.is_some() {
                return Err(());
            }
            s.binding.bind(identity(frame), digest)?;
            s.held.ok_or(())?
        };
        gpu::bind_composition_record(held, digest).map_err(|_| ())?;
        let mut s = STATE.lock();
        if s.phase != Phase::Held {
            return Err(());
        }
        s.digest = Some(digest);
        s.phase = Phase::Bound;
        Ok(())
    })();
    if outcome.is_err() {
        invalidate();
    }
    outcome
}
pub(crate) fn acknowledge(
    frame: &ActiveFrame,
    digest: Digest256,
) -> Result<(), libos_common::mac_graphics_frame::CloseFailureV1> {
    use libos_common::mac_graphics_frame::CloseFailureV1 as Failure;
    let outcome = (|| {
        let held = {
            let mut s = STATE.lock();
            if s.phase != Phase::Bound
                || s.frame.as_ref() != Some(frame)
                || s.digest != Some(digest)
            {
                return Err(Failure::new(9, 220));
            }
            s.binding
                .acknowledge(identity(frame), digest)
                .map_err(|_| Failure::new(9, 220))?;
            s.held.ok_or(Failure::new(9, 220))?
        };
        gpu::acknowledge_composition_frame(held, digest)
            .map_err(|error| gpu::composition_close_failure(9, error))?;
        let mut s = STATE.lock();
        if s.phase != Phase::Bound {
            return Err(Failure::new(9, 220));
        }
        s.phase = Phase::Acked;
        Ok(())
    })();
    if outcome.is_err() {
        invalidate();
    }
    outcome
}
pub(crate) fn shutdown(
    stamp: impl FnMut(u32),
) -> Result<gpu::CompositionPhysicalClosedReceiptV1, libos_common::mac_graphics_frame::CloseFailureV1>
{
    let outcome = (|| {
        let closed = super::mac_graphics_composition_contract::close_sequence(
            stamp,
            || {
                let mut s = STATE.lock();
                if s.phase != Phase::Acked
                    || !s.frame.is_some_and(|f| evidence(&f).ordinal == FRAME_LIMIT)
                {
                    return Err(221);
                }
                s.phase = Phase::Closing;
                s.generation.ok_or(221)
            },
            |generation| {
                gpu::close_virgl_composition(generation)
                    .map(|_| ())
                    .map_err(|error| gpu::composition_close_failure(10, error))
            },
            gpu::shutdown_exact_observed,
            gpu::closed_composition_evidence,
        )?;
        let mut s = STATE.lock();
        s.closed = Some(closed);
        s.phase = Phase::Closed;
        s.sources = None;
        Ok(closed)
    })();
    if outcome.is_err() {
        invalidate();
    }
    outcome
}
