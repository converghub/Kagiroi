//! The single physical byte frontier used by the fixed Mac seat adapter.
//! FD ownership and native delivery are bounded; queueing grants no delivery.
extern crate alloc;
use super::seat_input::{self as wire, *};
use alloc::collections::VecDeque;
use libos_common::input_target_window::InputEvent;
use libos_common::mac_graphics_keymap::RequestV1;

const MAX_PENDING: usize = 16;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KeymapWritten {
    pub request: RequestV1,
    pub start: u64,
    pub end: u64,
    pub actual_end: u64,
}
struct KeymapRegion {
    start: u64,
    end: u64,
    packet: Packet,
    request: RequestV1,
    sent: bool,
}
struct Queued {
    focus: Focus,
    cause: MacCause,
    floor: u32,
    packet: Packet,
    start: u64,
}
#[derive(Clone, Copy)]
struct InteractionCycle {
    cycle: u32,
    focus: Focus,
    keymap: RequestV1,
    pointer_inside: bool,
    queued: u32,
    delivered: u32,
    acknowledged: bool,
}
impl InteractionCycle {
    fn packets(self) -> u32 {
        if self.pointer_inside { 3 } else { 2 }
    }
    fn sequence(index: u32) -> Option<u32> {
        match index {
            0 => Some(1),
            1 => Some(2),
            2 => Some(6),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SendPlan {
    attempt: u64,
    pub before: u64,
    pub count: usize,
    pub keymap: Option<RequestV1>,
    tracked: Option<WritePlan>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SendObserved {
    pub keymap_completed: bool,
    pub delivered: Option<MacDelivered>,
}
pub(crate) struct Outbox {
    frontier: u64,
    fds: VecDeque<KeymapRegion>,
    queued: VecDeque<Queued>,
    active: Option<MacDelivery>,
    pending: Option<SendPlan>,
    attempt: u64,
    error: Option<Error>,
    keymap: Option<KeymapWritten>,
    interaction: Option<InteractionCycle>,
}
impl Outbox {
    pub fn new() -> Self {
        Self {
            frontier: 0,
            fds: VecDeque::new(),
            queued: VecDeque::new(),
            active: None,
            pending: None,
            attempt: 0,
            error: None,
            keymap: None,
            interaction: None,
        }
    }
    pub fn frontier(&self) -> u64 {
        self.frontier
    }
    pub fn keymap(&self) -> Option<KeymapWritten> {
        self.keymap
    }
    pub fn error(&self) -> Option<Error> {
        self.error
    }
    pub fn invalidate(&mut self, error: Error) {
        self.error.get_or_insert(error);
        if let Some(active) = &mut self.active {
            active.invalidate(error);
        }
    }
    pub fn queue_keymap(
        &mut self,
        start: u64,
        packet: Packet,
        request: RequestV1,
    ) -> Result<(), Error> {
        if self.error.is_some()
            || self.fds.len() >= MAX_PENDING
            || self.keymap.is_some()
            || !self.fds.is_empty()
            || start < self.frontier
            || packet.keymap_size() != Some(request.keymap_len)
            || !request.valid()
            || request.start != start
            || request.packet().is_none_or(|p| packet.bytes() != p)
        {
            return Err(Error::Fd);
        }
        let end = start
            .checked_add(packet.bytes().len() as u64)
            .ok_or(Error::Frontier)?;
        self.fds.push_back(KeymapRegion {
            start,
            end,
            packet,
            request,
            sent: false,
        });
        Ok(())
    }
    pub fn queue_delivery(
        &mut self,
        focus: Focus,
        cause: MacCause,
        floor: u32,
        packet: Packet,
        start: u64,
    ) -> Result<(), Error> {
        if self.interaction.is_some() {
            self.invalidate(Error::Order);
            return Err(Error::Order);
        }
        self.queue_delivery_inner(focus, cause, floor, packet, start)
    }
    fn queue_delivery_inner(
        &mut self,
        focus: Focus,
        cause: MacCause,
        floor: u32,
        packet: Packet,
        start: u64,
    ) -> Result<(), Error> {
        if self.error.is_some() || self.queued.len() >= MAX_PENDING || start < self.frontier {
            return Err(Error::Loss);
        }
        // Validate cause/focus before insertion. The tracker starts at the
        // actual physical frontier when it reaches the front of the queue.
        MacDelivery::queued(focus, cause, floor, packet, start, self.frontier)?;
        if self
            .queued
            .back()
            .is_some_and(|last| last.start + last.packet.bytes().len() as u64 > start)
        {
            return Err(Error::Order);
        }
        self.queued.push_back(Queued {
            focus,
            cause,
            floor,
            packet,
            start,
        });
        Ok(())
    }
    /// Called after first-cycle Enter/Modifiers and the original keymap have
    /// actually finished writing. This does not change focus or send a packet.
    /// The actor must separately acknowledge the matching GPU frame before
    /// calling acknowledge_interaction_cycle; this primitive grants no ACK.
    pub fn begin_interaction_cycle(
        &mut self,
        cycle: u32,
        focus: Focus,
        keymap: RequestV1,
        pointer_inside: bool,
    ) -> Result<(), Error> {
        let valid = self.error.is_none()
            && self.pending.is_none()
            && self.active.is_none()
            && self.queued.is_empty()
            && self.fds.is_empty()
            && (1..=11).contains(&cycle)
            && keymap.gtk_pid == focus.peer_pid
            && u64::from(keymap.client_tag) == focus.client_id
            && focus.window_id != 0
            && focus.surface_id != 0
            && focus.epoch != 0
            && self.keymap.is_some_and(|written| {
                written.request == keymap
                    && written.actual_end <= self.frontier
                    && written.end == keymap.end
            })
            && match self.interaction {
                None => cycle == 1,
                Some(prior) => {
                    prior.acknowledged
                        && prior.delivered == prior.packets()
                        && prior.queued == prior.packets()
                        && prior.cycle + 1 == cycle
                        && prior.focus == focus
                        && prior.keymap == keymap
                        && prior.pointer_inside == pointer_inside
                }
            };
        if !valid {
            self.invalidate(Error::Order);
            return Err(Error::Order);
        }
        self.interaction = Some(InteractionCycle {
            cycle,
            focus,
            keymap,
            pointer_inside,
            queued: 0,
            delivered: 0,
            acknowledged: false,
        });
        Ok(())
    }
    /// The caller first validates all six InputCycleV1 events and their physical
    /// used/IRQ witnesses. These local sequence numbers never reset Outbox's
    /// physical byte frontier or the input driver's cumulative used cursor.
    pub fn queue_interaction_delivery(
        &mut self,
        focus: Focus,
        event: InputEvent,
        packet: Packet,
        start: u64,
    ) -> Result<(), Error> {
        let result = self.queue_interaction_inner(focus, event, packet, start);
        if let Err(error) = result {
            self.invalidate(error);
        }
        result
    }
    fn queue_interaction_inner(
        &mut self,
        focus: Focus,
        event: InputEvent,
        packet: Packet,
        start: u64,
    ) -> Result<(), Error> {
        let cycle = self.interaction.ok_or(Error::Order)?;
        if cycle.focus != focus
            || cycle.acknowledged
            || cycle.queued >= cycle.packets()
            || InteractionCycle::sequence(cycle.queued) != Some(event.sequence)
        {
            return Err(Error::Binding);
        }
        let key = if cycle.cycle % 2 == 1 { 30 } else { 14 };
        if !match cycle.queued {
            0 | 1 => {
                event.slot == 0
                    && event.kind == 1
                    && event.code == key
                    && event.value == if cycle.queued == 0 { 1 } else { 0 }
            }
            2 => event.slot == 1 && event.kind == 0 && event.code == 0 && event.value == 0,
            _ => false,
        } {
            return Err(Error::Cause);
        }
        let floor = if cycle.queued == 0 {
            0
        } else {
            InteractionCycle::sequence(cycle.queued - 1).ok_or(Error::Order)?
        };
        self.queue_delivery_inner(focus, MacCause::Native(event), floor, packet, start)?;
        self.interaction.as_mut().unwrap().queued += 1;
        Ok(())
    }
    pub fn interaction_cycle(&self) -> Option<u32> {
        self.interaction.map(|cycle| cycle.cycle)
    }
    pub fn acknowledge_interaction_cycle(&mut self, cycle: u32) -> Result<(), Error> {
        if self.error.is_some()
            || self.pending.is_some()
            || self.active.is_some()
            || !self.queued.is_empty()
            || self.interaction.is_none_or(|current| {
                current.cycle != cycle
                    || current.acknowledged
                    || current.delivered != current.packets()
            })
        {
            self.invalidate(Error::Order);
            return Err(Error::Order);
        }
        self.interaction.as_mut().unwrap().acknowledged = true;
        Ok(())
    }
    pub fn prepare(&mut self, bytes: &[u8], focus: Option<Focus>) -> Result<SendPlan, Error> {
        if self.error.is_some() || self.pending.is_some() || bytes.is_empty() {
            return Err(Error::Order);
        }
        let result = self.prepare_inner(bytes, focus);
        if let Err(error) = result {
            self.invalidate(error);
        }
        result
    }
    fn prepare_inner(&mut self, bytes: &[u8], focus: Option<Focus>) -> Result<SendPlan, Error> {
        let mut count = bytes.len().min(wire::MAX_WRITE);
        let mut keymap = None;
        if let Some(region) = self.fds.front() {
            if !region.sent {
                if self.frontier < region.start {
                    count = count.min((region.start - self.frontier) as usize);
                } else if self.frontier == region.start {
                    keymap = Some(region.request);
                    count = count.min((region.end - self.frontier) as usize);
                } else {
                    return Err(Error::Fd);
                }
            }
            let overlap_start = self.frontier.max(region.start);
            let overlap_end = self
                .frontier
                .checked_add(count as u64)
                .ok_or(Error::Frontier)?
                .min(region.end);
            if overlap_start < overlap_end {
                let off = (overlap_start - self.frontier) as usize;
                let packet_off = (overlap_start - region.start) as usize;
                let n = (overlap_end - overlap_start) as usize;
                if bytes[off..off + n] != region.packet.bytes()[packet_off..packet_off + n] {
                    return Err(Error::Frontier);
                }
            }
            count = count.min(
                (region.end - self.frontier)
                    .try_into()
                    .map_err(|_| Error::Frontier)?,
            );
        }
        if let Some(queued) = self.queued.front() {
            if self.frontier < queued.start {
                count = count.min((queued.start - self.frontier) as usize);
            } else if self.frontier == queued.start && self.active.is_none() {
                self.active = Some(MacDelivery::queued(
                    queued.focus,
                    queued.cause,
                    queued.floor,
                    queued.packet,
                    queued.start,
                    self.frontier,
                )?);
            } else if self.active.is_none() {
                return Err(Error::Frontier);
            }
        }
        let tracked = if let Some(active) = &mut self.active {
            if keymap.is_some() {
                return Err(Error::Fd);
            }
            let current = focus.ok_or(Error::Binding)?;
            count = count.min((active.queue_range().1 - self.frontier) as usize);
            Some(active.prepare_write(current, self.frontier, &bytes[..count])?)
        } else {
            None
        };
        if count == 0 || self.frontier.checked_add(count as u64).is_none() {
            return Err(Error::Frontier);
        }
        self.attempt = self.attempt.checked_add(1).ok_or(Error::Order)?;
        let plan = SendPlan {
            attempt: self.attempt,
            before: self.frontier,
            count,
            keymap,
            tracked,
        };
        self.pending = Some(plan);
        Ok(plan)
    }
    pub fn observe(
        &mut self,
        plan: SendPlan,
        outcome: WriteOutcome,
        focus: Option<Focus>,
    ) -> Result<SendObserved, Error> {
        let result = self.observe_inner(plan, outcome, focus);
        if let Err(error) = result {
            self.invalidate(error);
        }
        result
    }
    fn observe_inner(
        &mut self,
        plan: SendPlan,
        outcome: WriteOutcome,
        focus: Option<Focus>,
    ) -> Result<SendObserved, Error> {
        if self.error.is_some() || self.pending != Some(plan) || plan.before != self.frontier {
            return Err(Error::Order);
        }
        let mut delivered = None;
        if let Some(tracked) = plan.tracked {
            delivered = self
                .active
                .as_mut()
                .ok_or(Error::Order)?
                .observe_write(focus.ok_or(Error::Binding)?, tracked, outcome)?
                .delivered;
        }
        match outcome {
            WriteOutcome::Unknown => return Err(Error::WriteUnknown),
            WriteOutcome::WouldBlock => {
                self.pending = None;
                return Ok(SendObserved {
                    keymap_completed: false,
                    delivered: None,
                });
            }
            WriteOutcome::Written { bytes, fd_sent } => {
                if bytes == 0
                    || bytes > plan.count
                    || fd_sent != plan.keymap.is_some()
                    || (plan.keymap.is_some() && bytes != plan.count)
                {
                    return Err(Error::Fd);
                }
                self.frontier = self
                    .frontier
                    .checked_add(bytes as u64)
                    .ok_or(Error::Frontier)?;
                if fd_sent {
                    self.fds.front_mut().ok_or(Error::Fd)?.sent = true;
                }
            }
        }
        if self
            .fds
            .front()
            .is_some_and(|region| self.frontier >= region.end)
        {
            let region = self.fds.pop_front().ok_or(Error::Fd)?;
            if !region.sent {
                return Err(Error::Fd);
            }
            self.keymap = Some(KeymapWritten {
                request: region.request,
                start: region.start,
                end: region.end,
                actual_end: self.frontier,
            });
        }
        if delivered.is_some() {
            if let Some(cycle) = self.interaction.as_mut() {
                let delivery = delivered.unwrap();
                let MacCause::Native(event) = delivery.cause else {
                    return Err(Error::Cause);
                };
                if delivery.focus != cycle.focus
                    || InteractionCycle::sequence(cycle.delivered) != Some(event.sequence)
                    || cycle.delivered >= cycle.queued
                {
                    return Err(Error::Order);
                }
                cycle.delivered += 1;
            }
            self.active = None;
            self.queued.pop_front().ok_or(Error::Order)?;
        }
        self.pending = None;
        Ok(SendObserved {
            keymap_completed: plan.keymap.is_some(),
            delivered,
        })
    }
}
