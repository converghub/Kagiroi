//! Fixed interaction12 qualification actor. No effect replay, scheduling policy
//! or sampled/polled owned-publication timestamps. Only the requested complete
//! search raster can finish a cycle; other valid commits keep normal processing.
use abi::proof::Digest256;
use libos_common::mac_graphics_interaction_progress::commit_history as history;
use libos_common::{
    input_target_window::{InputEvent, Ready},
    mac_graphics_gtk_surface::GtkSurfaceV1,
    mac_graphics_interaction::{
        self as wire, FocusV1, InputCycleV1, SeatBindingV1, SeatCycleV1, TimingV3,
    },
};

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[used]
#[unsafe(no_mangle)]
static KAGIROI_GTK_INTERACTION_PROGRESS_V1:
    libos_common::mac_graphics_interaction_progress::Memory =
    libos_common::mac_graphics_interaction_progress::Memory::new();

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[used]
#[unsafe(no_mangle)]
static KAGIROI_GTK_COMMIT_HISTORY_V1: history::Memory = history::Memory::new();

/// Additive cycle 1/2 diagnostic history; V1 above keeps cycles 2/3 unchanged.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[used]
#[unsafe(no_mangle)]
static KAGIROI_GTK_COMMIT_HISTORY_CYCLE1_V1: history::Memory = history::Memory::new_cycle1();

/// Latest owned GTK raster for paused failure evidence. Zero-initialised;
/// copied at the owned-publication point and bound to that commit's receipt.
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "mac-graphics-interaction12"
))]
#[used]
#[unsafe(no_mangle)]
static KAGIROI_GTK_OWNED_RASTER_V2: libos_common::mac_graphics_owned_raster::Memory =
    libos_common::mac_graphics_owned_raster::Memory::new();

/// Copies one complete owned raster with the digest computed for exactly
/// these pixels. Diagnostic only: no decision reads it.
#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) fn stage_owned_raster(
    pixels: &[u32],
    width: u32,
    height: u32,
    shm_stride: u32,
    format: u32,
    digest: [u8; 32],
) -> Option<libos_common::mac_graphics_owned_raster::StageToken> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        KAGIROI_GTK_OWNED_RASTER_V2.stage(pixels, width, height, shm_stride, format, digest)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (pixels, width, height, shm_stride, format, digest);
        None
    }
}

/// Binds the staged copy to the canonical receipt of the same commit.
#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) fn bind_owned_raster(
    token: &libos_common::mac_graphics_owned_raster::StageToken,
    receipt: &GtkSurfaceV1,
    cycle: u32,
) -> bool {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        KAGIROI_GTK_OWNED_RASTER_V2.bind(token, receipt, cycle)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (token, receipt, cycle);
        false
    }
}

/// Both history objects, in observation-slot order.
const HISTORY_PROFILES: [history::Profile; 2] = [history::Profile::Warm, history::Profile::Cycle1];

struct CommitObservation {
    token: history::Token,
    row: history::Record,
    owned: Option<GtkSurfaceV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Binding,
    Input,
    Order,
    Frontier,
    Delivery,
    Publication,
    Loss,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QueueV1 {
    pub first_key_start: u64,
    pub first_key_end: u64,
    pub release_end: u64,
    pub motion_end: Option<u64>,
    pub native_wire_digest: Digest256,
}
impl QueueV1 {
    fn valid(self, route: u32) -> bool {
        !self.native_wire_digest.is_zero()
            && wire::native_ranges_valid(
                route,
                self.first_key_start,
                self.first_key_end,
                self.release_end,
                self.motion_end,
            )
    }
    pub fn final_end(self) -> u64 {
        self.motion_end.unwrap_or(self.release_end)
    }
}

struct Cycle {
    input: InputCycleV1,
    before: GtkSurfaceV1,
    queue: Option<QueueV1>,
    delivered: u32,
    first_key_written_end: Option<u64>,
    after: Option<GtkSurfaceV1>,
    first_owned_candidate: Option<wire::FirstOwnedCandidateV1>,
    samples: [Option<u64>; 4],
    loss: u32,
    progress_input_digest: [u8; 32],
    flushed: Option<(Digest256, Digest256)>,
}
pub(crate) struct Run {
    ready: Ready,
    binding: SeatBindingV1,
    current: GtkSurfaceV1,
    publication_watermark: GtkSurfaceV1,
    observation_loss: u32,
    prior_frame_digest: Digest256,
    prior_input_prefix: Digest256,
    prior_irqs: [u64; 2],
    frontier: u64,
    next_cycle: u32,
    active: Option<Cycle>,
    receipts: [Option<SeatCycleV1>; wire::CYCLES as usize],
    timings: [Option<TimingV3>; wire::CYCLES as usize],
    failure: Option<Error>,
    startup: Option<wire::StartupMilestonesV2>,
    startup_set: bool,
    progress_scope: [u8; 32],
    progress_raster_class: u32,
    history_binding: history::Binding,
    /// One in-flight observation per history profile (see `HISTORY_PROFILES`).
    commit_observations: [Option<CommitObservation>; 2],
    #[cfg(test)]
    history: history::Memory,
    #[cfg(test)]
    history_cycle1: history::Memory,
    #[cfg(test)]
    progress_published:
        core::cell::Cell<Option<libos_common::mac_graphics_interaction_progress::Progress>>,
}
impl Run {
    /// Caller has acknowledged the exact initial GPU-frame record. This pure
    /// candidate only binds the retained digest; the GPU/ACK validator remains
    /// responsible for producing that fact.
    pub fn arm(
        ready: Ready,
        binding: SeatBindingV1,
        baseline: GtkSurfaceV1,
        baseline_frame_digest: Digest256,
    ) -> Result<Self, Error> {
        if !ready.valid()
            || !binding.valid()
            || !binding.focus.matches_surface(&baseline)
            || baseline_frame_digest.is_zero()
            || binding.request.run_scope_digest != sha2_digest(&ready.scope.encode()).0
        {
            return Err(Error::Binding);
        }
        let value = Self {
            ready,
            binding,
            current: baseline,
            publication_watermark: baseline,
            observation_loss: 0,
            startup: None,
            startup_set: false,
            progress_scope: libos_common::control_retirement_transport::challenge_digest(
                ready.scope,
            )
            .0,
            progress_raster_class: 0,
            history_binding: history::Binding {
                scope: libos_common::control_retirement_transport::challenge_digest(ready.scope).0,
                run_scope: binding.request.run_scope_digest,
                source: baseline,
            },
            commit_observations: [None, None],
            #[cfg(test)]
            history: history::Memory::new(),
            #[cfg(test)]
            history_cycle1: history::Memory::new_cycle1(),
            #[cfg(test)]
            progress_published: core::cell::Cell::new(None),
            prior_frame_digest: baseline_frame_digest,
            prior_input_prefix: Digest256::zero(),
            prior_irqs: ready.devices.map(|d| d.irq.delivered),
            frontier: binding.focus_written_end,
            next_cycle: 1,
            active: None,
            receipts: [None; wire::CYCLES as usize],
            timings: [None; wire::CYCLES as usize],
            failure: None,
        };
        value.publish_checkpoint();
        for profile in HISTORY_PROFILES {
            if let Some(memory) = value.history_memory(profile) {
                let _ = memory.bind(value.history_binding);
            }
        }
        Ok(value)
    }
    fn history_memory(&self, profile: history::Profile) -> Option<&history::Memory> {
        #[cfg(test)]
        {
            Some(match profile {
                history::Profile::Warm => &self.history,
                history::Profile::Cycle1 => &self.history_cycle1,
            })
        }
        #[cfg(all(not(test), target_arch = "aarch64", target_os = "none"))]
        {
            Some(match profile {
                history::Profile::Warm => &KAGIROI_GTK_COMMIT_HISTORY_V1,
                history::Profile::Cycle1 => &KAGIROI_GTK_COMMIT_HISTORY_CYCLE1_V1,
            })
        }
        #[cfg(all(not(test), not(all(target_arch = "aarch64", target_os = "none"))))]
        {
            let _ = profile;
            None
        }
    }
    /// Copies the held target/cycle binding. No peer resolution or clock query
    /// for other surfaces, unarmed input, or cycles outside the declared scope.
    pub fn commit_started(
        &mut self,
        client_tag: u32,
        surface_id: u32,
        service_now_ms: u64,
        clock: impl FnOnce() -> Option<u64>,
    ) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        if active.first_key_written_end.is_none()
            || active.after.is_some()
            || active.flushed.is_some()
            || client_tag != self.history_binding.source.client_tag
            || surface_id != self.history_binding.source.surface_id
        {
            return;
        }
        let cycle = active.input.cycle;
        let input = active.progress_input_digest;
        let prior_commit = self.publication_watermark.commit_sequence;
        // A single clock sample is shared by every profile that records this
        // commit; no profile adds a clock query of its own.
        let mut entry_ms = None;
        let mut sampled = false;
        let mut clock = Some(clock);
        for (slot, profile) in HISTORY_PROFILES.into_iter().enumerate() {
            if !profile.cycles().contains(&cycle) {
                continue;
            }
            let Some(memory) = self.history_memory(profile) else {
                continue;
            };
            if self.commit_observations[slot].is_some() {
                memory.note_loss();
                continue;
            }
            if !sampled {
                entry_ms = clock.take().and_then(|clock| clock());
                sampled = true;
            }
            let token = memory.begin(
                self.history_binding,
                input,
                cycle,
                prior_commit,
                entry_ms,
                service_now_ms,
            );
            if let Some(token) = token {
                self.commit_observations[slot] = Some(CommitObservation {
                    row: token.initial(),
                    token,
                    owned: None,
                });
            }
        }
    }
    /// At the original canonical owned-publication return, before qualification.
    pub fn commit_owned(&mut self, source: GtkSurfaceV1, clock: impl FnOnce() -> Option<u64>) {
        let mut lost = [false; 2];
        let mut admitted = [false; 2];
        for (slot, observation) in self.commit_observations.iter().enumerate() {
            let Some(observation) = observation.as_ref() else {
                continue;
            };
            if observation.owned.is_some() || !source.valid() || !observation.token.matches(&source)
            {
                lost[slot] = true;
            } else {
                admitted[slot] = true;
            }
        }
        // A rejected source takes no clock sample; admitted rows share one.
        let sample = if admitted.iter().any(|v| *v) {
            clock()
        } else {
            None
        };
        for (slot, observation) in self.commit_observations.iter_mut().enumerate() {
            let Some(observation) = observation.as_mut() else {
                continue;
            };
            if !admitted[slot] {
                continue;
            }
            observation.row.flags |= history::OWNED
                | if sample.is_some() {
                    history::OWNED_CLOCK
                } else {
                    0
                };
            observation.row.owned_ms = sample.unwrap_or(0);
            observation.row.commit = source.commit_sequence;
            observation.row.revision = source.owned_revision;
            observation.row.buffer = source.buffer_id;
            observation.row.pixels = source.pixels_bgra_digest;
            observation.owned = Some(source);
        }
        for (slot, profile) in HISTORY_PROFILES.into_iter().enumerate() {
            if lost[slot] {
                if let Some(memory) = self.history_memory(profile) {
                    memory.note_loss();
                }
            }
        }
    }
    /// Called once after the original surface_commit body, including no-owned
    /// paths. An entry-only paused slot does not prove later effects absent.
    pub fn commit_returned(&mut self, clock: impl FnOnce() -> Option<u64>) {
        if self.commit_observations.iter().all(Option::is_none) {
            return;
        }
        let sample = clock();
        for (slot, profile) in HISTORY_PROFILES.into_iter().enumerate() {
            let Some(mut observation) = self.commit_observations[slot].take() else {
                continue;
            };
            observation.row.flags |= history::RETURNED
                | if sample.is_some() {
                    history::RETURN_CLOCK
                } else {
                    0
                };
            observation.row.returned_ms = sample.unwrap_or(0);
            if let Some(memory) = self.history_memory(profile) {
                let _ = memory.finish(observation.token, observation.row, observation.owned);
            }
        }
    }
    #[cfg(test)]
    pub fn commit_history(&self) -> Option<history::Observation> {
        history::decode(&self.history.snapshot()?).map(|(_, value)| value)
    }
    #[cfg(test)]
    pub fn commit_history_cycle1(&self) -> Option<history::Observation> {
        history::decode(&self.history_cycle1.snapshot()?).map(|(_, value)| value)
    }
    pub fn failure(&self) -> Option<Error> {
        self.failure
    }
    /// Active input cycle, 0 when none is armed (diagnostic labelling only).
    pub fn active_cycle(&self) -> u32 {
        self.active.as_ref().map_or(0, |active| active.input.cycle)
    }
    pub fn invalidate(&mut self, error: Error) {
        self.failure.get_or_insert(error);
        self.publish_checkpoint();
    }
    fn publish_checkpoint(&self) {
        #[cfg(test)]
        self.progress_published.set(Some(self.checkpoint()));
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            let _ = KAGIROI_GTK_INTERACTION_PROGRESS_V1.publish(&self.checkpoint());
        }
    }
    #[cfg(test)]
    pub fn published_checkpoint(
        &self,
    ) -> Option<libos_common::mac_graphics_interaction_progress::Progress> {
        self.progress_published.get()
    }
    /// Copies already-owned state. No clock, authority query or new lock.
    pub fn checkpoint(&self) -> libos_common::mac_graphics_interaction_progress::Progress {
        use libos_common::mac_graphics_interaction_progress as p;
        let a = self.active.as_ref();
        let q = a.and_then(|a| a.queue);
        let candidate = a.and_then(|a| a.first_owned_candidate);
        let after = a.and_then(|a| a.after);
        let before = a.map_or(self.current, |a| a.before);
        let delivered = a.map_or(0, |a| a.delivered);
        let expected = if self.binding.pointer_route == 2 {
            3
        } else {
            2
        };
        let waiting = if self.failure.is_some() {
            p::Waiting::Failed
        } else if self.complete() {
            p::Waiting::Complete
        } else if a.is_none() {
            p::Waiting::Input
        } else if q.is_none() {
            p::Waiting::Queue
        } else if a.unwrap().first_key_written_end.is_none() {
            p::Waiting::KeyWrite
        } else if after.is_none() {
            if self.publication_watermark.pixels_bgra_digest == before.pixels_bgra_digest
                || self.publication_watermark.pixels_bgra_digest == self.current.pixels_bgra_digest
            {
                p::Waiting::ChangedPixels
            } else {
                p::Waiting::SemanticRaster
            }
        } else if delivered != expected {
            p::Waiting::Delivery
        } else if a.unwrap().flushed.is_none() {
            p::Waiting::ReadinessUnobserved
        } else {
            p::Waiting::Ack
        };
        p::Progress {
            cycle: a.map_or(self.next_cycle, |a| a.input.cycle),
            delivered,
            waiting,
            failure: self.failure.map_or(0, |e| e as u32 + 1),
            flags: (if a.is_some() { p::ACTIVE } else { 0 })
                | (if q.is_some() { p::QUEUED } else { 0 })
                | (if a.is_some_and(|a| a.first_key_written_end.is_some()) {
                    p::KEY_WRITTEN
                } else {
                    0
                })
                | (if candidate.is_some() { p::CANDIDATE } else { 0 })
                | (if after.is_some() { p::AFTER } else { 0 })
                | (if a.is_some_and(|a| a.flushed.is_some()) {
                    p::FLUSHED
                } else {
                    0
                })
                | (if self.complete() { p::COMPLETE } else { 0 })
                | (if self.observation_loss != 0 {
                    p::LOSS
                } else {
                    0
                }),
            first_key_start: q.map_or(0, |q| q.first_key_start),
            first_key_end: q.map_or(0, |q| q.first_key_end),
            first_key_written_end: a.and_then(|a| a.first_key_written_end).unwrap_or(0),
            final_end: q.map_or(0, |q| q.final_end()),
            input_digest: a.map_or([0; 32], |a| a.progress_input_digest),
            scope: self.progress_scope,
            latest: self.publication_watermark,
            raster_class: self.progress_raster_class,
            before_commit: before.commit_sequence,
            before_revision: before.owned_revision,
            before_pixels: before.pixels_bgra_digest,
            candidate_commit: candidate.map_or(0, |c| c.commit),
            candidate_revision: candidate.map_or(0, |c| c.revision),
            candidate_surface_digest: candidate.map_or([0; 32], |c| c.surface_digest.0),
            after_commit: after.map_or(0, |a| a.commit_sequence),
            after_revision: after.map_or(0, |a| a.owned_revision),
        }
    }
    pub fn qualified_complete(&self) -> bool {
        self.complete()
            && self
                .timings
                .iter()
                .all(|value| value.is_some_and(|value| value.complete()))
    }
    fn fail<T>(&mut self, error: Error) -> Result<T, Error> {
        self.failure.get_or_insert(error);
        self.publish_checkpoint();
        Err(error)
    }
    pub fn complete(&self) -> bool {
        self.failure.is_none()
            && self.active.is_none()
            && self.next_cycle == wire::CYCLES + 1
            && self.receipts.iter().all(Option::is_some)
    }
    pub fn receipt(&self, cycle: u32) -> Option<SeatCycleV1> {
        self.receipts
            .get(cycle.checked_sub(1)? as usize)
            .copied()
            .flatten()
    }
    pub fn timing(&self, cycle: u32) -> Option<TimingV3> {
        self.timings
            .get(cycle.checked_sub(1)? as usize)
            .copied()
            .flatten()
    }
    pub fn current_surface(&self) -> GtkSurfaceV1 {
        self.current
    }
    pub fn prior_frame_digest(&self) -> Digest256 {
        self.prior_frame_digest
    }
    pub fn prior_input_prefix(&self) -> Digest256 {
        self.prior_input_prefix
    }
    pub fn begin(
        &mut self,
        input: InputCycleV1,
        current_focus: FocusV1,
        current_keymap: SeatBindingV1,
    ) -> Result<(), Error> {
        let result = self.begin_inner(input, current_focus, current_keymap);
        self.publish_checkpoint();
        result
    }
    fn begin_inner(
        &mut self,
        input: InputCycleV1,
        current_focus: FocusV1,
        current_keymap: SeatBindingV1,
    ) -> Result<(), Error> {
        if self.failure.is_some() || self.active.is_some() || self.next_cycle > wire::CYCLES {
            return self.fail(Error::Order);
        }
        if current_focus != self.binding.focus
            || current_keymap != self.binding
            || !current_focus.matches_surface(&self.current)
        {
            return self.fail(Error::Binding);
        }
        if !input.matches(
            &self.ready,
            self.next_cycle,
            self.prior_frame_digest,
            self.prior_input_prefix,
        ) || (0..2).any(|slot| input.events_for_slot_min_irq(slot) < self.prior_irqs[slot])
        {
            return self.fail(Error::Input);
        }
        // Consume the action before the first queue effect. Neither failure
        // nor a second begin can reuse it, even when no packet was written.
        self.active = Some(Cycle {
            input,
            before: self.publication_watermark,
            queue: None,
            delivered: 0,
            first_key_written_end: None,
            after: None,
            first_owned_candidate: None,
            samples: [None; 4],
            loss: self.observation_loss,
            progress_input_digest: input.prefix_digest().0,
            flushed: None,
        });
        Ok(())
    }
    /// Frozen launch diagnostics only; absence does not change semantic work.
    pub fn set_startup_milestones(
        &mut self,
        value: Option<wire::StartupMilestonesV2>,
    ) -> Result<(), Error> {
        if self.startup_set
            || self.next_cycle != 1
            || self.active.is_some()
            || value.is_some_and(|v| !v.valid())
        {
            return self.fail(Error::Order);
        }
        self.startup = value;
        self.startup_set = true;
        Ok(())
    }
    /// Actual queue insertion boundary, not host INPUT ACK receipt or poll time.
    pub fn queued(&mut self, queue: QueueV1, actual_clock_ms: Option<u64>) -> Result<(), Error> {
        let result = self.queued_inner(queue, actual_clock_ms);
        self.publish_checkpoint();
        result
    }
    fn queued_inner(&mut self, queue: QueueV1, actual_clock_ms: Option<u64>) -> Result<(), Error> {
        if self.failure.is_some() {
            return Err(Error::Order);
        }
        let Some(active) = self.active.as_mut() else {
            return self.fail(Error::Order);
        };
        if active.queue.is_some()
            || !queue.valid(self.binding.pointer_route)
            || queue.first_key_start < self.frontier
        {
            return self.fail(Error::Frontier);
        }
        active.queue = Some(queue);
        active.samples[0] = actual_clock_ms;
        Ok(())
    }
    /// Only an actual positive Outbox write that completed this exact packet
    /// calls this method. Partial writes never manufacture a delivered event.
    pub fn delivered(
        &mut self,
        event: InputEvent,
        start: u64,
        end: u64,
        actual_end: u64,
        current_focus: FocusV1,
        actual_clock_ms: Option<u64>,
    ) -> Result<(), Error> {
        let result = self.delivered_inner(
            event,
            start,
            end,
            actual_end,
            current_focus,
            actual_clock_ms,
        );
        self.publish_checkpoint();
        result
    }
    fn delivered_inner(
        &mut self,
        event: InputEvent,
        start: u64,
        end: u64,
        actual_end: u64,
        current_focus: FocusV1,
        actual_clock_ms: Option<u64>,
    ) -> Result<(), Error> {
        if self.failure.is_some() {
            return Err(Error::Order);
        }
        if current_focus != self.binding.focus {
            return self.fail(Error::Binding);
        }
        let Some(active) = self.active.as_mut() else {
            return self.fail(Error::Order);
        };
        let Some(queue) = active.queue else {
            return self.fail(Error::Order);
        };
        let expected = match active.delivered {
            0 => (0, queue.first_key_start, queue.first_key_end),
            1 => (1, queue.first_key_end, queue.release_end),
            2 if self.binding.pointer_route == 2 => (5, queue.release_end, queue.final_end()),
            _ => return self.fail(Error::Delivery),
        };
        if event != active.input.input.events[expected.0]
            || start != expected.1
            || end != expected.2
            || actual_end != end
        {
            return self.fail(Error::Delivery);
        }
        if active.delivered == 0 {
            active.first_key_written_end = Some(actual_end);
            active.samples[1] = actual_clock_ms;
        }
        active.delivered += 1;
        Ok(())
    }
    /// Called with a new owned GTK publication at its actual publication site.
    /// The caller must retain its corresponding owned pixel copy until capture.
    /// Commits before the first key write are not causally qualified. After it,
    /// the complete fixed search raster must match this cycle's requested state.
    /// Other valid commits advance the watermark and ordinary Wayland handling,
    /// without holding a candidate buffer or failing the cycle. Only the first
    /// fresh changed candidate may take one additional diagnostic clock sample.
    pub fn owned_publication(
        &mut self,
        surface: GtkSurfaceV1,
        current_focus: FocusV1,
        actual_clock_ms: Option<u64>,
    ) -> Result<bool, Error> {
        self.owned_publication_with_clock(surface, current_focus, || actual_clock_ms)
    }
    /// At most one first fresh changed candidate plus the accepted semantic
    /// raster. A same-commit candidate/semantic shares exactly one clock sample.
    pub fn owned_publication_with_clock(
        &mut self,
        surface: GtkSurfaceV1,
        current_focus: FocusV1,
        actual_clock_ms: impl FnOnce() -> Option<u64>,
    ) -> Result<bool, Error> {
        let result =
            self.owned_publication_with_clock_inner(surface, current_focus, actual_clock_ms);
        if let Err(error) = &result {
            let code = match error {
                Error::Binding => 1,
                Error::Input => 2,
                Error::Order => 3,
                Error::Frontier => 4,
                Error::Delivery => 5,
                Error::Publication => 6,
                Error::Loss => 7,
            };
            for observation in self.commit_observations.iter_mut().flatten() {
                observation.row.error = code;
            }
        }
        self.publish_checkpoint();
        result
    }
    fn owned_publication_with_clock_inner(
        &mut self,
        surface: GtkSurfaceV1,
        current_focus: FocusV1,
        actual_clock_ms: impl FnOnce() -> Option<u64>,
    ) -> Result<bool, Error> {
        if self.failure.is_some() {
            return Err(Error::Order);
        }
        if current_focus != self.binding.focus {
            return self.fail(Error::Binding);
        }
        let previous = self.publication_watermark;
        match wire::publication_advance(&previous, &surface) {
            Some(false) => return Ok(false),
            None => return self.fail(Error::Publication),
            Some(true) => {}
        }
        // An actual pre-key publication advances the same watermark. Repeating
        // it after key delivery cannot create a new causal input response.
        self.publication_watermark = surface;
        self.progress_raster_class = 0;
        let Some(active) = self.active.as_mut() else {
            return Ok(false);
        };
        if active.first_key_written_end.is_none() {
            active.before = surface;
            return Ok(false);
        }
        if active.after.is_some()
            || active.flushed.is_some()
            || surface.commit_sequence <= active.before.commit_sequence
            || surface.owned_revision <= active.before.owned_revision
            || surface.pixels_bgra_digest == active.before.pixels_bgra_digest
            || surface.pixels_bgra_digest == self.current.pixels_bgra_digest
        {
            return Ok(false);
        }
        let first = active.first_owned_candidate.is_none();
        use libos_common::mac_graphics_gtk_search_state::{self as search, StateV1};
        let classification = search::classify(&surface);
        self.progress_raster_class = match classification {
            Some(StateV1::SearchA) => 1,
            Some(StateV1::Empty) => 2,
            None => 3,
        };
        let semantic = search::expected(active.input.cycle)
            .is_some_and(|expected| classification == Some(expected));
        for observation in self.commit_observations.iter_mut().flatten() {
            if observation.owned == Some(surface) {
                observation.row.flags |= history::CLASSIFIED;
                observation.row.raster_class = self.progress_raster_class;
                observation.row.decision = if semantic { 2 } else { 1 };
            }
        }
        if !first && !semantic {
            return Ok(false);
        }
        let clock = actual_clock_ms();
        if first {
            active.first_owned_candidate =
                Some(wire::FirstOwnedCandidateV1::from_surface(&surface, clock));
        }
        if !semantic {
            return Ok(false);
        }
        active.after = Some(surface);
        active.samples[2] = clock;
        Ok(true)
    }
    pub fn observation_lost(&mut self) {
        self.observation_loss = self.observation_loss.saturating_add(1);
        if let Some(active) = self.active.as_mut() {
            active.loss = self.observation_loss;
        }
        self.publish_checkpoint();
    }
    pub fn ready(&self) -> Option<(u32, GtkSurfaceV1, SeatCycleV1)> {
        if self.failure.is_some() {
            return None;
        }
        let active = self.active.as_ref()?;
        let queue = active.queue?;
        let after = active.after?;
        if active.delivered
            != if self.binding.pointer_route == 2 {
                3
            } else {
                2
            }
        {
            return None;
        }
        let receipt = SeatCycleV1 {
            cycle: active.input.cycle,
            action: active.input.action,
            binding_digest: self.binding.digest(),
            input_prefix_digest: active.input.prefix_digest(),
            before_owned: active.before,
            after_surface_digest: wire::surface_digest(&after),
            after_pixels_digest: Digest256(after.pixels_bgra_digest),
            native_wire_digest: queue.native_wire_digest,
            after_commit: after.commit_sequence,
            after_revision: after.owned_revision,
            first_key_start: queue.first_key_start,
            first_key_end: queue.first_key_end,
            first_key_written_end: active.first_key_written_end?,
            final_written_end: queue.final_end(),
            pointer_route: self.binding.pointer_route,
        };
        receipt
            .matches(&self.binding, &self.current, &after)
            .then_some((active.input.cycle + 1, after, receipt))
    }
    /// Actual accepted GPU flush boundary, before host presentation/ACK delay.
    pub fn flushed(
        &mut self,
        ordinal: u32,
        frame_digest: Digest256,
        flush_digest: Digest256,
        actual_clock_ms: Option<u64>,
    ) -> Result<(), Error> {
        let result = self.flushed_inner(ordinal, frame_digest, flush_digest, actual_clock_ms);
        self.publish_checkpoint();
        result
    }
    fn flushed_inner(
        &mut self,
        ordinal: u32,
        frame_digest: Digest256,
        flush_digest: Digest256,
        actual_clock_ms: Option<u64>,
    ) -> Result<(), Error> {
        if self.failure.is_some()
            || frame_digest.is_zero()
            || flush_digest.is_zero()
            || self
                .ready()
                .is_none_or(|(expected, _, _)| expected != ordinal)
        {
            return self.fail(Error::Order);
        }
        let active = self.active.as_mut().unwrap();
        if active.flushed.is_some() {
            return self.fail(Error::Order);
        }
        active.flushed = Some((frame_digest, flush_digest));
        active.samples[3] = actual_clock_ms;
        Ok(())
    }
    pub fn acknowledge(&mut self, ordinal: u32, digest: Digest256) -> Result<(), Error> {
        let result = self.acknowledge_inner(ordinal, digest);
        self.publish_checkpoint();
        result
    }
    fn acknowledge_inner(&mut self, ordinal: u32, digest: Digest256) -> Result<(), Error> {
        let Some((expected_ordinal, after, receipt)) = self.ready() else {
            return self.fail(Error::Order);
        };
        let active = self.active.as_ref().unwrap();
        let Some((frame_digest, flush_digest)) = active.flushed else {
            return self.fail(Error::Order);
        };
        if ordinal != expected_ordinal || digest != frame_digest {
            return self.fail(Error::Order);
        }
        let mut timing = TimingV3 {
            cycle: receipt.cycle,
            scope_digest: sha2_digest(&self.ready.scope.encode()),
            input_prefix_digest: receipt.input_prefix_digest,
            seat_digest: wire::digest(
                b"Kagiroi.MacGraphics.Interaction12.SeatCycle.V1\0",
                &receipt.encode(),
            ),
            frame_digest,
            flush_digest,
            samples_ms: active.samples,
            loss: active.loss,
            backward_mask: 0,
            first_owned_candidate: active.first_owned_candidate,
            startup: self.startup,
        };
        timing.backward_mask = timing.expected_backward_mask();
        let index = (receipt.cycle - 1) as usize;
        if self.receipts[index].is_some() || self.timings[index].is_some() {
            return self.fail(Error::Order);
        }
        self.prior_irqs = active.input.input.irqs.map(|irq| irq.delivered);
        self.frontier = receipt.final_written_end;
        self.receipts[index] = Some(receipt);
        self.timings[index] = Some(timing);
        self.current = after;
        self.prior_frame_digest = digest;
        self.prior_input_prefix = receipt.input_prefix_digest;
        self.active = None;
        self.next_cycle += 1;
        Ok(())
    }
}
fn sha2_digest(bytes: &[u8]) -> Digest256 {
    use sha2::{Digest, Sha256};
    Digest256(Sha256::digest(bytes).into())
}

trait SlotIrq {
    fn events_for_slot_min_irq(&self, slot: usize) -> u64;
}
impl SlotIrq for InputCycleV1 {
    fn events_for_slot_min_irq(&self, slot: usize) -> u64 {
        self.input.events[..6]
            .iter()
            .filter(|event| event.slot as usize == slot)
            .map(|event| event.irq_delivery)
            .min()
            .unwrap_or(0)
    }
}
