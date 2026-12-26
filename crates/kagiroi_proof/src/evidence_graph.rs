use abi::klog2::{ActorId, KlogEventId, ReasonCode};
use std::collections::{BTreeMap, BTreeSet};

use crate::contract_vm::{ContractVerdict, EvidenceContract};
use crate::presentable_surface::{
    PRESENTABLE_SURFACE_CONTRACT_ID, PRESENTABLE_SURFACE_CONTRACT_NAME, PresentableSurfaceContract,
    PresentableSurfaceEvent, PresentableSurfaceInterface, PresentableSurfaceState,
};

#[derive(Debug, Clone)]
pub struct EvidenceEvent {
    pub event_id: u32,
    pub actor_id: u32,
    pub entity_id: u32,
    pub correlation_id: u64,
    pub timestamp_delta: u64,
    pub order_key: u64,
    pub producer_id: u32,
    pub chunk_seq: u64,
    pub file_offset: u64,
    pub aux: u64,
    pub event_class: u8,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct EvidenceEventInput {
    pub event_id: u32,
    pub actor_id: u32,
    pub entity_id: u32,
    pub correlation_id: u64,
    pub timestamp_delta: u64,
    pub order_key: u64,
    pub aux: u64,
    pub event_class: u8,
    pub payload: Vec<u8>,
}

impl EvidenceEvent {
    pub fn new(input: EvidenceEventInput) -> Self {
        let EvidenceEventInput {
            event_id,
            actor_id,
            entity_id,
            correlation_id,
            timestamp_delta,
            order_key,
            aux,
            event_class,
            payload,
        } = input;
        Self {
            event_id,
            actor_id,
            entity_id,
            correlation_id,
            timestamp_delta,
            order_key,
            producer_id: 0,
            chunk_seq: 0,
            file_offset: 0,
            aux,
            event_class,
            payload,
        }
    }

    pub fn with_source_order(mut self, producer_id: u32, chunk_seq: u64, file_offset: u64) -> Self {
        self.producer_id = producer_id;
        self.chunk_seq = chunk_seq;
        self.file_offset = file_offset;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceVerdict {
    Pass,
    Fail,
    Invalid,
}

impl EvidenceVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Invalid => "invalid",
        }
    }
}

#[derive(Debug, Clone)]
pub struct EvidenceContractReport {
    pub contract_id: &'static str,
    pub contract_name: &'static str,
    pub state: &'static str,
    pub verdict: EvidenceVerdict,
    pub primary_blocker: String,
    pub blockers: Vec<String>,
    pub trace_loss_count: usize,
    pub observed_edges: Vec<&'static str>,
    pub observed_edge_provenance: Vec<ObservedEdge>,
    pub missing_edges: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedEdge {
    pub name: &'static str,
    pub provenance: EdgeProvenance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EdgeProvenance {
    Direct,
    InheritedFromBaseLane,
    GlobalTraceLossBroadcast,
}

impl EdgeProvenance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::InheritedFromBaseLane => "inherited_from_base_lane",
            Self::GlobalTraceLossBroadcast => "global_trace_loss_broadcast",
        }
    }
}

pub struct EvidenceGraph {
    events: Vec<EvidenceEvent>,
}

impl EvidenceGraph {
    pub fn from_events(events: Vec<EvidenceEvent>) -> Self {
        Self { events }
    }

    pub fn events(&self) -> &[EvidenceEvent] {
        &self.events
    }

    pub fn evaluate_presentable_surface(&self) -> EvidenceContractReport {
        evaluate_presentable_surface_contract_events(&self.events)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct PresentableSurfaceLaneKey {
    session_id: u64,
    client_tag: u64,
    endpoint_id: u64,
    surface_id: u32,
}

const PRESENTABLE_SURFACE_ENDPOINT_ANY: u64 = u64::MAX;

#[derive(Clone, Debug)]
struct PresentableSurfaceLaneSlot {
    contract: PresentableSurfaceContract,
    observed_edges: Vec<ObservedEdge>,
    trace_loss_count: usize,
}

impl PresentableSurfaceLaneSlot {
    fn new() -> Self {
        Self {
            contract: PresentableSurfaceContract::new(),
            observed_edges: Vec::new(),
            trace_loss_count: 0,
        }
    }
}

struct PresentableSurfaceContractRuntime {
    lanes: BTreeMap<PresentableSurfaceLaneKey, PresentableSurfaceLaneSlot>,
    global_trace_loss_count: usize,
}

impl PresentableSurfaceContractRuntime {
    fn new() -> Self {
        Self {
            lanes: BTreeMap::new(),
            global_trace_loss_count: 0,
        }
    }

    fn observe_evidence_event(&mut self, event: &EvidenceEvent) {
        for (edge_name, presentable_surface_event) in
            evidence_event_to_presentable_surface_events(event)
        {
            if matches!(
                presentable_surface_event,
                PresentableSurfaceEvent::TraceLoss { .. }
            ) {
                self.global_trace_loss_count = self.global_trace_loss_count.saturating_add(1);
                if self.lanes.is_empty() {
                    let _ = self
                        .lanes
                        .entry(PresentableSurfaceLaneKey::default())
                        .or_insert_with(PresentableSurfaceLaneSlot::new);
                }
                for slot in self.lanes.values_mut() {
                    slot.trace_loss_count = slot.trace_loss_count.saturating_add(1);
                    slot.observed_edges.push(ObservedEdge {
                        name: edge_name,
                        provenance: EdgeProvenance::GlobalTraceLossBroadcast,
                    });
                    let _ = slot.contract.observe(presentable_surface_event);
                }
                continue;
            }

            let key = presentable_surface_lane_key_from_event(event);
            for (target_key, provenance) in self.target_keys(key) {
                let slot = self
                    .lanes
                    .get_mut(&target_key)
                    .expect("target_keys inserts presentable-surface lane slot");
                slot.observed_edges.push(ObservedEdge {
                    name: edge_name,
                    provenance,
                });
                let _ = slot.contract.observe(presentable_surface_event);
            }
        }
    }

    fn target_keys(
        &mut self,
        key: PresentableSurfaceLaneKey,
    ) -> Vec<(PresentableSurfaceLaneKey, EdgeProvenance)> {
        if key.endpoint_id == PRESENTABLE_SURFACE_ENDPOINT_ANY {
            return self.target_endpointless_wayland_keys(key);
        }

        if key.surface_id == 0 {
            let mut targets = Vec::new();
            if self.lanes.contains_key(&key) {
                targets.push((key, EdgeProvenance::Direct));
            } else {
                let slot = if endpoint_is_known(key.endpoint_id) {
                    self.base_slot_for_endpointless_wayland(key)
                        .unwrap_or_else(PresentableSurfaceLaneSlot::new)
                } else {
                    PresentableSurfaceLaneSlot::new()
                };
                self.lanes.insert(key, slot);
                targets.push((key, EdgeProvenance::Direct));
            }

            let surface_matches = self
                .lanes
                .keys()
                .copied()
                .filter(|existing| {
                    existing.surface_id != 0
                        && existing.session_id == key.session_id
                        && existing.client_tag == key.client_tag
                        && existing.endpoint_id == key.endpoint_id
                })
                .collect::<Vec<_>>();
            targets.extend(
                surface_matches
                    .into_iter()
                    .map(|key| (key, EdgeProvenance::InheritedFromBaseLane)),
            );
            return targets;
        }

        if !self.lanes.contains_key(&key) {
            let slot = self
                .base_slot_for(key)
                .unwrap_or_else(PresentableSurfaceLaneSlot::new);
            self.lanes.insert(key, slot);
        }
        vec![(key, EdgeProvenance::Direct)]
    }

    fn target_endpointless_wayland_keys(
        &mut self,
        key: PresentableSurfaceLaneKey,
    ) -> Vec<(PresentableSurfaceLaneKey, EdgeProvenance)> {
        if key.surface_id == 0 {
            let matching = self
                .lanes
                .keys()
                .copied()
                .filter(|existing| same_presentable_surface_session_client(*existing, key))
                .collect::<Vec<_>>();
            if !matching.is_empty() {
                return matching
                    .into_iter()
                    .map(|target| {
                        let provenance = if target == key {
                            EdgeProvenance::Direct
                        } else {
                            EdgeProvenance::InheritedFromBaseLane
                        };
                        (target, provenance)
                    })
                    .collect();
            }
            self.lanes
                .entry(key)
                .or_insert_with(PresentableSurfaceLaneSlot::new);
            return vec![(key, EdgeProvenance::Direct)];
        }

        let surface_matches = self
            .lanes
            .keys()
            .copied()
            .filter(|existing| {
                same_presentable_surface_session_client(*existing, key)
                    && existing.surface_id == key.surface_id
            })
            .collect::<Vec<_>>();
        let base_matches = self
            .lanes
            .keys()
            .copied()
            .filter(|existing| {
                same_presentable_surface_session_client(*existing, key) && existing.surface_id == 0
            })
            .collect::<Vec<_>>();
        if !surface_matches.is_empty() {
            let mut targets = surface_matches
                .into_iter()
                .map(|target| {
                    let provenance = if target == key {
                        EdgeProvenance::Direct
                    } else {
                        EdgeProvenance::InheritedFromBaseLane
                    };
                    (target, provenance)
                })
                .collect::<Vec<_>>();
            for base in base_matches {
                let surface_key = PresentableSurfaceLaneKey {
                    surface_id: key.surface_id,
                    ..base
                };
                if self.lanes.contains_key(&surface_key) {
                    continue;
                }
                let slot = self
                    .lanes
                    .get(&base)
                    .cloned()
                    .unwrap_or_else(PresentableSurfaceLaneSlot::new);
                self.lanes.insert(surface_key, slot);
                targets.push((surface_key, EdgeProvenance::InheritedFromBaseLane));
            }
            return targets;
        }

        if !base_matches.is_empty() {
            let mut targets = Vec::new();
            for base in base_matches {
                let surface_key = PresentableSurfaceLaneKey {
                    surface_id: key.surface_id,
                    ..base
                };
                if !self.lanes.contains_key(&surface_key) {
                    let slot = self
                        .lanes
                        .get(&base)
                        .cloned()
                        .unwrap_or_else(PresentableSurfaceLaneSlot::new);
                    self.lanes.insert(surface_key, slot);
                }
                let provenance = if surface_key.endpoint_id == PRESENTABLE_SURFACE_ENDPOINT_ANY {
                    EdgeProvenance::Direct
                } else {
                    EdgeProvenance::InheritedFromBaseLane
                };
                targets.push((surface_key, provenance));
            }
            return targets;
        }

        self.lanes
            .entry(key)
            .or_insert_with(PresentableSurfaceLaneSlot::new);
        vec![(key, EdgeProvenance::Direct)]
    }

    fn base_slot_for(&self, key: PresentableSurfaceLaneKey) -> Option<PresentableSurfaceLaneSlot> {
        let base_key = PresentableSurfaceLaneKey {
            surface_id: 0,
            ..key
        };
        let mut slot = self.lanes.get(&base_key).cloned()?;
        for observed in &mut slot.observed_edges {
            if observed.provenance == EdgeProvenance::Direct {
                observed.provenance = EdgeProvenance::InheritedFromBaseLane;
            }
        }
        Some(slot)
    }

    fn base_slot_for_endpointless_wayland(
        &self,
        key: PresentableSurfaceLaneKey,
    ) -> Option<PresentableSurfaceLaneSlot> {
        let base_key = PresentableSurfaceLaneKey {
            endpoint_id: PRESENTABLE_SURFACE_ENDPOINT_ANY,
            surface_id: 0,
            ..key
        };
        let mut slot = self.lanes.get(&base_key).cloned()?;
        for observed in &mut slot.observed_edges {
            if observed.provenance == EdgeProvenance::Direct {
                observed.provenance = EdgeProvenance::InheritedFromBaseLane;
            }
        }
        Some(slot)
    }

    fn report(self, sequence_gap_count: usize) -> EvidenceContractReport {
        if sequence_gap_count > 0 {
            return EvidenceContractReport {
                contract_id: PRESENTABLE_SURFACE_CONTRACT_ID,
                contract_name: PRESENTABLE_SURFACE_CONTRACT_NAME,
                state: "Invalid",
                verdict: EvidenceVerdict::Invalid,
                primary_blocker: "PRESENTABLE_SURFACE_INVALID_TRACE_INCOMPLETE".to_string(),
                blockers: vec!["PRESENTABLE_SURFACE_INVALID_TRACE_INCOMPLETE".to_string()],
                trace_loss_count: self.global_trace_loss_count + sequence_gap_count,
                observed_edges: Vec::new(),
                observed_edge_provenance: Vec::new(),
                missing_edges: vec!["TraceLoss"],
            };
        }

        let Some((_key, slot)) = self.best_slot() else {
            return EvidenceContractReport {
                contract_id: PRESENTABLE_SURFACE_CONTRACT_ID,
                contract_name: PRESENTABLE_SURFACE_CONTRACT_NAME,
                state: "Empty",
                verdict: EvidenceVerdict::Fail,
                primary_blocker: "PRESENTABLE_SURFACE_RUNTIME_MISSING".to_string(),
                blockers: vec!["PRESENTABLE_SURFACE_RUNTIME_MISSING".to_string()],
                trace_loss_count: self.global_trace_loss_count,
                observed_edges: Vec::new(),
                observed_edge_provenance: Vec::new(),
                missing_edges: vec!["RuntimeObserved"],
            };
        };

        let explanation = slot.contract.explain();
        let (verdict, primary_blocker) = match explanation.verdict {
            ContractVerdict::Pass => (EvidenceVerdict::Pass, "not_applicable".to_string()),
            ContractVerdict::Fail(reason) => (EvidenceVerdict::Fail, reason.code().to_string()),
            ContractVerdict::Invalid(reason) => {
                (EvidenceVerdict::Invalid, reason.code().to_string())
            }
        };
        let missing_edges = if verdict == EvidenceVerdict::Pass {
            Vec::new()
        } else {
            vec![presentable_surface_missing_edge_for_state(
                slot.contract.state(),
            )]
        };
        let blockers = if primary_blocker == "not_applicable" {
            Vec::new()
        } else {
            vec![primary_blocker.clone()]
        };

        EvidenceContractReport {
            contract_id: PRESENTABLE_SURFACE_CONTRACT_ID,
            contract_name: PRESENTABLE_SURFACE_CONTRACT_NAME,
            state: explanation.state,
            verdict,
            primary_blocker,
            blockers,
            trace_loss_count: self.global_trace_loss_count.max(slot.trace_loss_count),
            observed_edges: dedup_presentable_surface_edges(&slot.observed_edges),
            observed_edge_provenance: dedup_presentable_surface_observed_edges(
                &slot.observed_edges,
            ),
            missing_edges,
        }
    }

    fn best_slot(&self) -> Option<(PresentableSurfaceLaneKey, &PresentableSurfaceLaneSlot)> {
        if let Some((key, slot)) = self
            .lanes
            .iter()
            .find(|(_, slot)| matches!(slot.contract.verdict(), ContractVerdict::Pass))
        {
            return Some((*key, slot));
        }
        if let Some((key, slot)) = self
            .lanes
            .iter()
            .find(|(_, slot)| matches!(slot.contract.verdict(), ContractVerdict::Invalid(_)))
        {
            return Some((*key, slot));
        }
        self.lanes
            .iter()
            .max_by_key(|(key, slot)| (slot.contract.state(), key.surface_id != 0))
            .map(|(key, slot)| (*key, slot))
    }
}

fn same_presentable_surface_session_client(
    left: PresentableSurfaceLaneKey,
    right: PresentableSurfaceLaneKey,
) -> bool {
    left.session_id == right.session_id && left.client_tag == right.client_tag
}

fn endpoint_is_known(endpoint_id: u64) -> bool {
    endpoint_id != 0 && endpoint_id != PRESENTABLE_SURFACE_ENDPOINT_ANY
}

fn evaluate_presentable_surface_contract_events(
    events: &[EvidenceEvent],
) -> EvidenceContractReport {
    let mut ordered = events.to_vec();
    ordered.sort_by_key(presentable_surface_event_order_key);
    let sequence_gap_count = presentable_surface_sequence_gap_count(&ordered);
    let mut runtime = PresentableSurfaceContractRuntime::new();

    for event in &ordered {
        runtime.observe_evidence_event(event);
    }

    runtime.report(sequence_gap_count)
}

fn evidence_event_to_presentable_surface_events(
    event: &EvidenceEvent,
) -> Vec<(&'static str, PresentableSurfaceEvent)> {
    let seq = event.order_key.max(event.timestamp_delta);
    if is_proof_critical_loss_event(event) {
        return vec![(
            proof_critical_loss_edge_name(event),
            PresentableSurfaceEvent::TraceLoss {
                lost_events: 1,
                seq,
            },
        )];
    }

    match event.event_id {
        x if x == KlogEventId::WaylandRuntimeObserved as u32 => vec![("RuntimeObserved", {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            PresentableSurfaceEvent::RuntimeObserved {
                tgid: process.tgid,
                seq,
            }
        })],
        x if x == KlogEventId::WaylandClientAttached as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "WaylandClientAttached",
                PresentableSurfaceEvent::WaylandClientAttached {
                    client_tag: process.client_id as u64,
                    tgid: process.tgid,
                    pid_hint: process.tid,
                    endpoint: process.endpoint_hash_lo,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WaylandRegistrySeen as u32 => {
            let edge = wayland_edge_payload(event);
            vec![(
                "RegistrySeen",
                PresentableSurfaceEvent::RegistrySeen {
                    client_tag: edge
                        .map(|edge| edge.client_id as u64)
                        .unwrap_or(event.entity_id as u64),
                    registry_id: edge.map(|edge| edge.object_id).unwrap_or(event.entity_id),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WlCompositorAdvertised as u32 => {
            let edge = wayland_edge_payload(event);
            vec![(
                "WlCompositorAdvertised",
                PresentableSurfaceEvent::WlCompositorAdvertised {
                    client_tag: edge
                        .map(|edge| edge.client_id as u64)
                        .unwrap_or(event.entity_id as u64),
                    global_name: edge.map(|edge| edge.object_id).unwrap_or(event.entity_id),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WlCompositorBound as u32 => {
            let edge = wayland_edge_payload(event);
            vec![(
                "WlCompositorBound",
                PresentableSurfaceEvent::WlCompositorBound {
                    client_tag: edge
                        .map(|edge| edge.client_id as u64)
                        .unwrap_or(event.entity_id as u64),
                    compositor_id: edge.map(|edge| edge.object_id).unwrap_or(event.entity_id),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WlSurfaceCreated as u32 => {
            let edge = wayland_edge_payload(event);
            vec![(
                "WlSurfaceCreated",
                PresentableSurfaceEvent::WlSurfaceCreated {
                    client_tag: edge
                        .map(|edge| edge.client_id as u64)
                        .unwrap_or(event.entity_id as u64),
                    wl_surface_id: edge.map(|edge| edge.surface_id).unwrap_or(event.entity_id),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WaylandGlobalAdvertised as u32
            || x == KlogEventId::XdgWmBaseAdvertised as u32 =>
        {
            let edge = wayland_edge_payload(event);
            vec![(
                "XdgWmBaseAdvertised",
                PresentableSurfaceEvent::XdgWmBaseAdvertised {
                    client_tag: edge
                        .map(|edge| edge.client_id as u64)
                        .unwrap_or(event.entity_id as u64),
                    global_name: edge.map(|edge| edge.object_id).unwrap_or(event.entity_id),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::XdgGlobalQueued as u32 => {
            let edge = wayland_edge_payload(event);
            vec![(
                "XdgGlobalQueued",
                PresentableSurfaceEvent::XdgGlobalQueued {
                    client_tag: edge
                        .map(|edge| edge.client_id as u64)
                        .unwrap_or(event.entity_id as u64),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::XdgGlobalFlushed as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "XdgGlobalFlushed",
                PresentableSurfaceEvent::XdgGlobalFlushed {
                    client_tag: process.client_id as u64,
                    endpoint: process.endpoint_hash_lo,
                    wrote: process.aux.max(1) as usize,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::ClientReadAfterXdgGlobal as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "ClientReadAfterXdgGlobal",
                PresentableSurfaceEvent::ClientReadAfterXdgGlobal {
                    tgid: process.tgid,
                    tid: process.tid,
                    endpoint: process.endpoint_hash_lo,
                    read_bytes: process.aux.max(1) as usize,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::XdgRegistryBindIntentObserved as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "XdgRegistryBindIntentObserved",
                PresentableSurfaceEvent::XdgRegistryBindIntentObserved {
                    tgid: process.tgid,
                    tid: process.tid,
                    new_id: process.resource_id as u32,
                    interface: PresentableSurfaceInterface::XdgWmBase,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::KernelWriteAfterXdgBindIntent as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "KernelWriteAfterXdgBindIntent",
                PresentableSurfaceEvent::KernelWriteAfterXdgBindIntent {
                    tgid: process.tgid,
                    tid: process.tid,
                    endpoint: process.endpoint_hash_lo,
                    wrote: process.aux.max(1) as usize,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WaylandFdPolloutReady as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "WaylandFdPolloutReady",
                PresentableSurfaceEvent::WaylandFdPolloutReady {
                    tgid: process.tgid,
                    tid: process.tid,
                    fd: process.fd,
                    endpoint: process.endpoint_hash_lo,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WaylandFdOmittedFromPpoll as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "WaylandFdOmittedFromPpoll",
                PresentableSurfaceEvent::WaylandFdOmittedFromPpoll {
                    tgid: process.tgid,
                    tid: process.tid,
                    fd: process.fd,
                    endpoint: process.endpoint_hash_lo,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::KernelReventsMissingForRequestedPollout as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "KernelReventsMissingForRequestedPollout",
                PresentableSurfaceEvent::KernelReventsMissingForRequestedPollout {
                    tgid: process.tgid,
                    tid: process.tid,
                    fd: process.fd,
                    endpoint: process.endpoint_hash_lo,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::FdIdentityMismatch as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "FdIdentity",
                PresentableSurfaceEvent::FdIdentity {
                    tgid: process.tgid,
                    tid: process.tid,
                    fd: process.fd,
                    endpoint: process.endpoint_hash_lo,
                    resource: process.resource_id,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WriterCandidateSelected as u32 => {
            if let Some(decision) = presentable_surface_scheduler_decision_payload(event) {
                return vec![(
                    "WriterCandidateSelected",
                    PresentableSurfaceEvent::WriterCandidateSelected {
                        tgid: decision.target_pid,
                        tid: decision.selected_tid,
                        seq,
                    },
                )];
            }
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "WriterCandidateSelected",
                PresentableSurfaceEvent::WriterCandidateSelected {
                    tgid: process.tgid,
                    tid: process.tid,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WriterCandidateStarved as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "WriterCandidateStarved",
                PresentableSurfaceEvent::WriterCandidateStarved {
                    tgid: process.tgid,
                    tid: process.tid,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WriterCandidateBlockedOnFutex as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "WriterCandidateBlockedOnFutex",
                PresentableSurfaceEvent::WriterCandidateBlockedOnFutex {
                    tgid: process.tgid,
                    tid: process.tid,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::WaylandRegistryBind as u32 => {
            let edge = wayland_edge_payload(event);
            let client_tag = edge.map(|edge| edge.client_id as u64).unwrap_or(1);
            vec![(
                "ServerDecodedXdgWmBaseBind",
                PresentableSurfaceEvent::ServerDecodedXdgWmBaseBind {
                    client_tag,
                    xdg_wm_base_id: edge.map(|edge| edge.object_id).unwrap_or(event.entity_id),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::XdgBound as u32 => {
            let edge = wayland_edge_payload(event);
            let client_tag = edge.map(|edge| edge.client_id as u64).unwrap_or(1);
            vec![(
                "ServerDecodedXdgWmBaseBind",
                PresentableSurfaceEvent::ServerDecodedXdgWmBaseBind {
                    client_tag,
                    xdg_wm_base_id: edge.map(|edge| edge.object_id).unwrap_or(event.entity_id),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::GetXdgSurfaceIntentObserved as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            let wl_surface_id = process.resource_id as u32;
            vec![(
                "GetXdgSurfaceIntentObserved",
                PresentableSurfaceEvent::GetXdgSurfaceIntentObserved {
                    tgid: process.tgid,
                    tid: process.tid,
                    wl_surface_id,
                    xdg_surface_id: process.aux as u32,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::KernelWriteGetXdgSurface as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "KernelWriteGetXdgSurface",
                PresentableSurfaceEvent::KernelWriteGetXdgSurface {
                    tgid: process.tgid,
                    tid: process.tid,
                    endpoint: process.endpoint_hash_lo,
                    wrote: process.aux.max(1) as usize,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::GetXdgSurface as u32 => {
            let edge = wayland_edge_payload(event);
            let client_tag = edge.map(|edge| edge.client_id as u64).unwrap_or(1);
            let wl_surface_id = edge.map(|edge| edge.surface_id).unwrap_or(event.entity_id);
            let xdg_surface_id = edge.map(|edge| edge.object_id).unwrap_or(wl_surface_id);
            vec![(
                "ServerDecodedGetXdgSurface",
                PresentableSurfaceEvent::ServerDecodedGetXdgSurface {
                    client_tag,
                    wl_surface_id,
                    xdg_surface_id,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::XdgSurfaceCreated as u32 => {
            let edge = wayland_edge_payload(event);
            vec![(
                "XdgSurfaceCreated",
                PresentableSurfaceEvent::XdgSurfaceCreated {
                    client_tag: edge
                        .map(|edge| edge.client_id as u64)
                        .unwrap_or(event.entity_id as u64),
                    xdg_surface_id: edge.map(|edge| edge.object_id).unwrap_or(event.entity_id),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::GetToplevelIntentObserved as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "GetToplevelIntentObserved",
                PresentableSurfaceEvent::GetToplevelIntentObserved {
                    tgid: process.tgid,
                    tid: process.tid,
                    xdg_surface_id: process.resource_id as u32,
                    xdg_toplevel_id: process.aux as u32,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::KernelWriteGetToplevel as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "KernelWriteGetToplevel",
                PresentableSurfaceEvent::KernelWriteGetToplevel {
                    tgid: process.tgid,
                    tid: process.tid,
                    endpoint: process.endpoint_hash_lo,
                    wrote: process.aux.max(1) as usize,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::GetToplevel as u32 => {
            let edge = wayland_edge_payload(event);
            let client_tag = edge.map(|edge| edge.client_id as u64).unwrap_or(1);
            let xdg_surface_id = edge
                .map(|edge| {
                    if edge.serial != 0 {
                        edge.serial
                    } else {
                        edge.surface_id
                    }
                })
                .unwrap_or(event.entity_id);
            let xdg_toplevel_id = edge.map(|edge| edge.object_id).unwrap_or(event.entity_id);
            vec![(
                "ServerDecodedGetToplevel",
                PresentableSurfaceEvent::ServerDecodedGetToplevel {
                    client_tag,
                    xdg_surface_id,
                    xdg_toplevel_id,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::XdgToplevelCreated as u32 => {
            let edge = wayland_edge_payload(event);
            vec![(
                "XdgToplevelCreated",
                PresentableSurfaceEvent::XdgToplevelCreated {
                    client_tag: edge
                        .map(|edge| edge.client_id as u64)
                        .unwrap_or(event.entity_id as u64),
                    xdg_toplevel_id: edge.map(|edge| edge.object_id).unwrap_or(event.entity_id),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::ConfigureSent as u32 => {
            let edge = wayland_edge_payload(event);
            let client_tag = edge.map(|edge| edge.client_id as u64).unwrap_or(1);
            vec![(
                "ConfigureSent",
                PresentableSurfaceEvent::ConfigureSent {
                    client_tag,
                    xdg_surface_id: edge
                        .map(xdg_surface_id_from_edge)
                        .unwrap_or(event.entity_id),
                    serial: edge.map(|edge| edge.serial).unwrap_or(event.aux as u32),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::ConfigureReadObserved as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "ConfigureReadObserved",
                PresentableSurfaceEvent::ConfigureReadObserved {
                    tgid: process.tgid,
                    tid: process.tid,
                    endpoint: process.endpoint_hash_lo,
                    xdg_surface_id: process.resource_id as u32,
                    serial: process.aux as u32,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::ConfigureDispatchObserved as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "ConfigureDispatchObserved",
                PresentableSurfaceEvent::ConfigureDispatchObserved {
                    tgid: process.tgid,
                    tid: process.tid,
                    xdg_surface_id: process.resource_id as u32,
                    serial: process.aux as u32,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::AckConfigureIntentObserved as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "AckConfigureIntentObserved",
                PresentableSurfaceEvent::AckConfigureIntentObserved {
                    tgid: process.tgid,
                    tid: process.tid,
                    xdg_surface_id: process.resource_id as u32,
                    serial: process.aux as u32,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::AckConfigureOutboundQueued as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "AckConfigureOutboundQueued",
                PresentableSurfaceEvent::AckConfigureOutboundQueued {
                    tgid: process.tgid,
                    tid: process.tid,
                    xdg_surface_id: process.resource_id as u32,
                    serial: process.aux as u32,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::AckConfigureFlushIntent as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "AckConfigureFlushIntent",
                PresentableSurfaceEvent::AckConfigureFlushIntent {
                    tgid: process.tgid,
                    tid: process.tid,
                    endpoint: process.endpoint_hash_lo,
                    xdg_surface_id: process.resource_id as u32,
                    serial: process.aux as u32,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::KernelWriteAckConfigure as u32 => {
            let Some(process) = presentable_surface_process_payload(event) else {
                return Vec::new();
            };
            vec![(
                "KernelWriteAckConfigure",
                PresentableSurfaceEvent::KernelWriteAckConfigure {
                    tgid: process.tgid,
                    tid: process.tid,
                    endpoint: process.endpoint_hash_lo,
                    wrote: 1,
                    xdg_surface_id: process.resource_id as u32,
                    serial: process.aux as u32,
                    seq,
                },
            )]
        }
        x if x == KlogEventId::ServerDecodedAckConfigure as u32 => {
            let edge = wayland_edge_payload(event);
            let client_tag = edge.map(|edge| edge.client_id as u64).unwrap_or(1);
            vec![(
                "ServerDecodedAckConfigure",
                PresentableSurfaceEvent::ServerDecodedAckConfigure {
                    client_tag,
                    xdg_surface_id: edge
                        .map(xdg_surface_id_from_edge)
                        .unwrap_or(event.entity_id),
                    serial: edge.map(|edge| edge.serial).unwrap_or(event.aux as u32),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::AckConfigureSeen as u32 => {
            let edge = wayland_edge_payload(event);
            let client_tag = edge.map(|edge| edge.client_id as u64).unwrap_or(1);
            vec![(
                "AckConfigureSeen",
                PresentableSurfaceEvent::AckConfigureSeen {
                    client_tag,
                    xdg_surface_id: edge
                        .map(xdg_surface_id_from_edge)
                        .unwrap_or(event.entity_id),
                    serial: edge.map(|edge| edge.serial).unwrap_or(event.aux as u32),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::CommitAfterAckSeen as u32 => {
            let edge = wayland_edge_payload(event);
            let client_tag = edge.map(|edge| edge.client_id as u64).unwrap_or(1);
            vec![(
                "CommitAfterAckSeen",
                PresentableSurfaceEvent::CommitAfterAckSeen {
                    client_tag,
                    wl_surface_id: edge.map(|edge| edge.surface_id).unwrap_or(event.entity_id),
                    serial: edge.map(|edge| edge.serial).unwrap_or(event.aux as u32),
                    seq,
                },
            )]
        }
        x if x == KlogEventId::PresentableSurfaceReady as u32 => {
            let ready = presentable_surface_payload(event);
            let client_tag = ready.map(|ready| ready.client_id as u64).unwrap_or(1);
            let wl_surface_id = ready
                .map(|ready| ready.surface_id)
                .unwrap_or(event.entity_id);
            vec![(
                "PresentableSurfaceReady",
                PresentableSurfaceEvent::PresentableSurfaceReady {
                    client_tag,
                    wl_surface_id,
                    xdg_surface_id: ready.map(|ready| ready.xdg_surface_id).unwrap_or(0),
                    xdg_toplevel_id: ready.map(|ready| ready.xdg_toplevel_id).unwrap_or(0),
                    serial: ready
                        .map(|ready| ready.configure_serial)
                        .unwrap_or(event.aux as u32),
                    seq,
                },
            )]
        }
        _ => Vec::new(),
    }
}

fn presentable_surface_event_order_key(event: &EvidenceEvent) -> (u32, u64, u64, u64, u64) {
    (
        event.producer_id,
        event.chunk_seq,
        event.order_key,
        event.timestamp_delta,
        event.file_offset,
    )
}

fn presentable_surface_sequence_gap_count(events: &[EvidenceEvent]) -> usize {
    let mut chunks_by_producer = BTreeMap::<u32, BTreeSet<u64>>::new();
    for event in events {
        if event.producer_id == 0 && event.chunk_seq == 0 {
            continue;
        }
        chunks_by_producer
            .entry(event.producer_id)
            .or_default()
            .insert(event.chunk_seq);
    }

    chunks_by_producer
        .values()
        .map(|chunks| {
            chunks
                .iter()
                .copied()
                .scan(None, |prev, chunk| {
                    let gap = prev.map(|prev| usize::from(chunk > prev + 1)).unwrap_or(0);
                    *prev = Some(chunk);
                    Some(gap)
                })
                .sum::<usize>()
        })
        .sum()
}

fn dedup_presentable_surface_edges(edges: &[ObservedEdge]) -> Vec<&'static str> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for edge in edges {
        if seen.insert(edge.name) {
            out.push(edge.name);
        }
    }
    out
}

fn dedup_presentable_surface_observed_edges(edges: &[ObservedEdge]) -> Vec<ObservedEdge> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for edge in edges {
        if seen.insert((edge.name, edge.provenance)) {
            out.push(*edge);
        }
    }
    out
}

fn presentable_surface_lane_key_from_event(event: &EvidenceEvent) -> PresentableSurfaceLaneKey {
    if let Some(process) = presentable_surface_process_payload(event) {
        return PresentableSurfaceLaneKey {
            session_id: process.session_id as u64,
            client_tag: process.client_id as u64,
            endpoint_id: process.endpoint_hash_lo,
            surface_id: presentable_surface_process_surface_id(event.event_id, &process),
        };
    }
    if let Some(ready) = presentable_surface_payload(event) {
        return PresentableSurfaceLaneKey {
            session_id: ready.session_id as u64,
            client_tag: ready.client_id as u64,
            endpoint_id: PRESENTABLE_SURFACE_ENDPOINT_ANY,
            surface_id: ready.surface_id,
        };
    }
    if let Some(edge) = wayland_edge_payload(event) {
        return PresentableSurfaceLaneKey {
            session_id: edge.session_id as u64,
            client_tag: edge.client_id as u64,
            endpoint_id: PRESENTABLE_SURFACE_ENDPOINT_ANY,
            surface_id: edge.surface_id,
        };
    }
    PresentableSurfaceLaneKey {
        session_id: event.correlation_id,
        client_tag: event.entity_id as u64,
        endpoint_id: event.correlation_id,
        surface_id: surface_id(event),
    }
}

fn presentable_surface_process_surface_id(
    event_id: u32,
    process: &KlogPresentableSurfaceProcessPayload,
) -> u32 {
    match event_id {
        x if x == KlogEventId::GetXdgSurfaceIntentObserved as u32 => process.resource_id as u32,
        _ => 0,
    }
}

#[derive(Clone, Copy)]
struct KlogWaylandEdgePayload {
    session_id: u32,
    client_id: u32,
    surface_id: u32,
    object_id: u32,
    serial: u32,
}

#[derive(Clone, Copy)]
struct KlogPresentableSurfacePayload {
    session_id: u32,
    client_id: u32,
    surface_id: u32,
    xdg_surface_id: u32,
    xdg_toplevel_id: u32,
    configure_serial: u32,
}

#[derive(Clone, Copy)]
struct KlogPresentableSurfaceProcessPayload {
    session_id: u32,
    client_id: u32,
    tgid: u32,
    tid: u32,
    fd: i32,
    endpoint_hash_lo: u64,
    resource_id: u64,
    aux: u64,
}

#[derive(Clone, Copy)]
struct KlogPresentableSurfaceSchedulerDecisionPayload {
    target_pid: u32,
    selected_tid: u32,
}

fn presentable_surface_process_payload(
    event: &EvidenceEvent,
) -> Option<KlogPresentableSurfaceProcessPayload> {
    if event.payload.len() < 48 {
        return None;
    }
    if !presentable_surface_process_actor_authority_valid(event.actor_id) {
        return None;
    }
    Some(KlogPresentableSurfaceProcessPayload {
        session_id: read_u32_le(&event.payload, 0),
        client_id: read_u32_le(&event.payload, 4),
        tgid: read_u32_le(&event.payload, 8),
        tid: read_u32_le(&event.payload, 12),
        fd: read_u32_le(&event.payload, 16) as i32,
        endpoint_hash_lo: read_u64_le(&event.payload, 24),
        resource_id: read_u64_le(&event.payload, 32),
        aux: read_u64_le(&event.payload, 40),
    })
}

fn presentable_surface_scheduler_decision_payload(
    event: &EvidenceEvent,
) -> Option<KlogPresentableSurfaceSchedulerDecisionPayload> {
    if event.payload.len() != 40 {
        return None;
    }
    if event.actor_id != ActorId::DisplayOS as u32 {
        return None;
    }
    Some(KlogPresentableSurfaceSchedulerDecisionPayload {
        target_pid: read_u32_le(&event.payload, 20),
        selected_tid: read_u32_le(&event.payload, 24),
    })
}

fn presentable_surface_process_actor_authority_valid(actor_id: u32) -> bool {
    actor_id == ActorId::Kernel as u32 || actor_id == ActorId::DisplayOS as u32
}

fn wayland_edge_payload(event: &EvidenceEvent) -> Option<KlogWaylandEdgePayload> {
    if event.payload.len() < 20 {
        return None;
    }
    Some(KlogWaylandEdgePayload {
        session_id: read_u32_le(&event.payload, 0),
        client_id: read_u32_le(&event.payload, 4),
        surface_id: read_u32_le(&event.payload, 8),
        object_id: read_u32_le(&event.payload, 12),
        serial: read_u32_le(&event.payload, 16),
    })
}

fn xdg_surface_id_from_edge(edge: KlogWaylandEdgePayload) -> u32 {
    if edge.object_id != 0 {
        edge.object_id
    } else {
        edge.surface_id
    }
}

fn presentable_surface_payload(event: &EvidenceEvent) -> Option<KlogPresentableSurfacePayload> {
    if event.event_id != KlogEventId::PresentableSurfaceReady as u32 || event.payload.len() < 24 {
        return None;
    }
    Some(KlogPresentableSurfacePayload {
        session_id: read_u32_le(&event.payload, 0),
        client_id: read_u32_le(&event.payload, 4),
        surface_id: read_u32_le(&event.payload, 8),
        xdg_surface_id: read_u32_le(&event.payload, 12),
        xdg_toplevel_id: read_u32_le(&event.payload, 16),
        configure_serial: read_u32_le(&event.payload, 20),
    })
}

fn presentable_surface_missing_edge_for_state(state: PresentableSurfaceState) -> &'static str {
    match state {
        PresentableSurfaceState::Empty => "RuntimeObserved",
        PresentableSurfaceState::RuntimeObserved => "WaylandClientAttached",
        PresentableSurfaceState::WaylandClientAttached => "RegistrySeen",
        PresentableSurfaceState::RegistrySeen => "WlCompositorAdvertised",
        PresentableSurfaceState::WlCompositorAdvertised => "WlCompositorBound",
        PresentableSurfaceState::WlCompositorBound => "WlSurfaceCreated",
        PresentableSurfaceState::WlSurfaceCreated => "XdgWmBaseAdvertised",
        PresentableSurfaceState::XdgWmBaseAdvertised => "XdgGlobalQueued",
        PresentableSurfaceState::XdgGlobalQueued => "XdgGlobalFlushed",
        PresentableSurfaceState::XdgGlobalFlushed => "ClientReadAfterXdgGlobal",
        PresentableSurfaceState::ClientReadAfterXdgGlobal => "XdgRegistryBindIntentObserved",
        PresentableSurfaceState::XdgRegistryBindIntentObserved => "KernelWriteAfterXdgBindIntent",
        PresentableSurfaceState::KernelWriteAfterXdgBindIntent => "ServerDecodedXdgWmBaseBind",
        PresentableSurfaceState::ServerDecodedXdgWmBaseBind => "XdgWmBaseBound",
        PresentableSurfaceState::XdgWmBaseBound => "GetXdgSurfaceIntentObserved",
        PresentableSurfaceState::GetXdgSurfaceIntentObserved => "KernelWriteGetXdgSurface",
        PresentableSurfaceState::KernelWriteGetXdgSurface => "ServerDecodedGetXdgSurface",
        PresentableSurfaceState::ServerDecodedGetXdgSurface => "XdgSurfaceCreated",
        PresentableSurfaceState::XdgSurfaceCreated => "GetToplevelIntentObserved",
        PresentableSurfaceState::GetToplevelIntentObserved => "KernelWriteGetToplevel",
        PresentableSurfaceState::KernelWriteGetToplevel => "ServerDecodedGetToplevel",
        PresentableSurfaceState::ServerDecodedGetToplevel => "XdgToplevelCreated",
        PresentableSurfaceState::XdgToplevelCreated => "ConfigureSent",
        PresentableSurfaceState::ConfigureSent => "ConfigureReadObserved",
        PresentableSurfaceState::ConfigureReadObserved => "ConfigureDispatchObserved",
        PresentableSurfaceState::ConfigureDispatchObserved => "AckConfigureIntentObserved",
        PresentableSurfaceState::AckConfigureIntentObserved => "AckConfigureOutboundQueued",
        PresentableSurfaceState::AckConfigureOutboundQueued => "AckConfigureFlushIntent",
        PresentableSurfaceState::AckConfigureFlushIntent => "KernelWriteAckConfigure",
        PresentableSurfaceState::KernelWriteAckConfigure => "ServerDecodedAckConfigure",
        PresentableSurfaceState::ServerDecodedAckConfigure => "AckConfigureSeen",
        PresentableSurfaceState::AckConfigureSeen => "CommitAfterAckSeen",
        PresentableSurfaceState::CommitAfterAckSeen => "PresentableSurfaceReady",
        PresentableSurfaceState::PresentableSurfaceReady | PresentableSurfaceState::Pass => {
            "not_applicable"
        }
        PresentableSurfaceState::Fail | PresentableSurfaceState::Invalid => "TraceLoss",
    }
}

fn is_presentable_surface_ready_event_id(event_id: u32) -> bool {
    event_id == KlogEventId::PresentableSurfaceReady as u32
        || event_id == KlogEventId::WindowReady as u32
}

fn surface_id(event: &EvidenceEvent) -> u32 {
    if is_presentable_surface_ready_event_id(event.event_id) && event.payload.len() >= 12 {
        return read_u32(&event.payload, 8);
    }
    if event.payload.len() >= 12 {
        let surface = read_u32(&event.payload, 8);
        if surface != 0 {
            return surface;
        }
    }
    event.entity_id
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn is_rotation_loss_event(event: &EvidenceEvent) -> bool {
    if event.event_id != KlogEventId::RingSnapshotBoundary as u32 {
        return false;
    }
    if event.payload.len() < 40 {
        return true;
    }
    let lost_bytes = read_u32_le(&event.payload, 24);
    let reason = read_u32_le(&event.payload, 32);
    lost_bytes > 0 || reason == ReasonCode::ChunkRotationLoss as u32
}

fn is_artifact_transport_invalidation_event(event: &EvidenceEvent) -> bool {
    matches!(
        event.event_id,
        x if x == KlogEventId::ArtifactStreamInvalidated as u32
            || x == KlogEventId::ArtifactAckRejected as u32
            || x == KlogEventId::NetworkTransportLossObserved as u32
            || x == KlogEventId::NetworkSocketRxQueueOverflow as u32
            || x == KlogEventId::NetworkSocketDatagramDropped as u32
    )
}

fn is_proof_critical_loss_event(event: &EvidenceEvent) -> bool {
    event.event_id == KlogEventId::TraceLoss as u32
        || is_rotation_loss_event(event)
        || is_artifact_transport_invalidation_event(event)
}

fn proof_critical_loss_edge_name(event: &EvidenceEvent) -> &'static str {
    match event.event_id {
        x if x == KlogEventId::ArtifactStreamInvalidated as u32 => "ArtifactStreamInvalidated",
        x if x == KlogEventId::ArtifactAckRejected as u32 => "ArtifactAckRejected",
        x if x == KlogEventId::NetworkTransportLossObserved as u32 => {
            "NetworkTransportLossObserved"
        }
        x if x == KlogEventId::NetworkSocketRxQueueOverflow as u32 => {
            "NetworkSocketRxQueueOverflow"
        }
        x if x == KlogEventId::NetworkSocketDatagramDropped as u32 => {
            "NetworkSocketDatagramDropped"
        }
        x if x == KlogEventId::RingSnapshotBoundary as u32 => "RingSnapshotBoundary",
        _ => "TraceLoss",
    }
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    let mut arr = [0u8; 4];
    arr.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(arr)
}

fn read_u64_le(bytes: &[u8], offset: usize) -> u64 {
    let mut arr = [0u8; 8];
    arr.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(arr)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Events that carry the process payload.
    fn has_process_payload(event_id: KlogEventId) -> bool {
        use KlogEventId::*;
        matches!(
            event_id,
            WaylandRuntimeObserved
                | WaylandClientAttached
                | XdgGlobalFlushed
                | ClientReadAfterXdgGlobal
                | XdgRegistryBindIntentObserved
                | KernelWriteAfterXdgBindIntent
                | GetXdgSurfaceIntentObserved
                | KernelWriteGetXdgSurface
                | GetToplevelIntentObserved
                | KernelWriteGetToplevel
                | ConfigureReadObserved
                | ConfigureDispatchObserved
                | AckConfigureIntentObserved
                | AckConfigureOutboundQueued
                | AckConfigureFlushIntent
                | KernelWriteAckConfigure
        )
    }

    fn event(
        event_id: KlogEventId,
        correlation_id: u64,
        timestamp: u64,
        order_key: u64,
    ) -> EvidenceEvent {
        EvidenceEvent::new(EvidenceEventInput {
            event_id: event_id as u32,
            actor_id: 1,
            entity_id: 1,
            correlation_id,
            timestamp_delta: timestamp,
            order_key,
            aux: 0,
            event_class: 0,
            payload: vec![
                0;
                if has_process_payload(event_id) {
                    48
                } else {
                    32
                }
            ],
        })
    }

    fn presentable_surface_wayland_event(
        event_id: KlogEventId,
        correlation_id: u64,
        timestamp: u64,
        order_key: u64,
        surface_id: u32,
        object_id: u32,
        serial: u32,
    ) -> EvidenceEvent {
        let mut event = event(event_id, correlation_id, timestamp, order_key);
        if has_process_payload(event_id) {
            event.actor_id = ActorId::DisplayOS as u32;
            event.entity_id = 4102;
            event.payload.resize(48, 0);
            event.payload[0..4].copy_from_slice(&(correlation_id as u32).to_le_bytes());
            event.payload[4..8].copy_from_slice(&7u32.to_le_bytes());
            event.payload[8..12].copy_from_slice(&4102u32.to_le_bytes());
            event.payload[12..16].copy_from_slice(&4102u32.to_le_bytes());
            event.payload[16..20].copy_from_slice(&0u32.to_le_bytes());
            event.payload[24..32].copy_from_slice(&correlation_id.to_le_bytes());
            let (resource_id, aux) = match event_id {
                KlogEventId::GetXdgSurfaceIntentObserved
                | KlogEventId::GetToplevelIntentObserved => (surface_id as u64, object_id as u64),
                KlogEventId::KernelWriteGetToplevel => (surface_id as u64, serial as u64),
                KlogEventId::KernelWriteAfterXdgBindIntent
                | KlogEventId::KernelWriteGetXdgSurface => (object_id as u64, serial as u64),
                _ => (object_id as u64, serial as u64),
            };
            event.payload[32..40].copy_from_slice(&resource_id.to_le_bytes());
            event.payload[40..48].copy_from_slice(&aux.to_le_bytes());
        } else {
            event.actor_id = ActorId::DisplayOS as u32;
            event.entity_id = surface_id;
            event.payload.resize(24, 0);
            event.payload[0..4].copy_from_slice(&(correlation_id as u32).to_le_bytes());
            event.payload[4..8].copy_from_slice(&7u32.to_le_bytes());
            event.payload[8..12].copy_from_slice(&surface_id.to_le_bytes());
            event.payload[12..16].copy_from_slice(&object_id.to_le_bytes());
            event.payload[16..20].copy_from_slice(&serial.to_le_bytes());
        }
        event
    }

    struct PresentableSurfaceEventInput {
        event_id: KlogEventId,
        correlation_id: u64,
        timestamp: u64,
        order_key: u64,
        surface_id: u32,
        xdg_surface_id: u32,
        xdg_toplevel_id: u32,
        serial: u32,
    }

    fn presentable_surface_event(input: PresentableSurfaceEventInput) -> EvidenceEvent {
        let PresentableSurfaceEventInput {
            event_id,
            correlation_id,
            timestamp,
            order_key,
            surface_id,
            xdg_surface_id,
            xdg_toplevel_id,
            serial,
        } = input;
        let mut event = event(event_id, correlation_id, timestamp, order_key);
        event.actor_id = 4102;
        event.entity_id = surface_id;
        event.aux = serial as u64;
        event.payload.resize(32, 0);
        event.payload[0..4].copy_from_slice(&(correlation_id as u32).to_le_bytes());
        event.payload[4..8].copy_from_slice(&7u32.to_le_bytes());
        event.payload[8..12].copy_from_slice(&surface_id.to_le_bytes());
        event.payload[12..16].copy_from_slice(&xdg_surface_id.to_le_bytes());
        event.payload[16..20].copy_from_slice(&xdg_toplevel_id.to_le_bytes());
        event.payload[20..24].copy_from_slice(&serial.to_le_bytes());
        event
    }

    fn complete_presentable_surface_events(terminal: KlogEventId) -> Vec<EvidenceEvent> {
        vec![
            presentable_surface_wayland_event(
                KlogEventId::WaylandRuntimeObserved,
                77,
                1,
                1,
                0,
                0,
                0,
            ),
            presentable_surface_wayland_event(
                KlogEventId::WaylandClientAttached,
                77,
                2,
                2,
                0,
                0,
                0,
            ),
            presentable_surface_wayland_event(KlogEventId::WaylandRegistrySeen, 77, 3, 3, 0, 1, 0),
            presentable_surface_wayland_event(
                KlogEventId::WlCompositorAdvertised,
                77,
                4,
                4,
                0,
                1,
                0,
            ),
            presentable_surface_wayland_event(KlogEventId::WlCompositorBound, 77, 5, 5, 0, 2, 0),
            presentable_surface_wayland_event(KlogEventId::WlSurfaceCreated, 77, 6, 6, 12, 12, 0),
            presentable_surface_wayland_event(KlogEventId::XdgWmBaseAdvertised, 77, 7, 7, 0, 3, 0),
            presentable_surface_wayland_event(KlogEventId::XdgGlobalQueued, 77, 8, 8, 0, 3, 0),
            presentable_surface_wayland_event(KlogEventId::XdgGlobalFlushed, 77, 9, 9, 0, 3, 8),
            presentable_surface_wayland_event(
                KlogEventId::ClientReadAfterXdgGlobal,
                77,
                10,
                10,
                0,
                0,
                8,
            ),
            presentable_surface_wayland_event(
                KlogEventId::XdgRegistryBindIntentObserved,
                77,
                11,
                11,
                0,
                31,
                0,
            ),
            presentable_surface_wayland_event(
                KlogEventId::KernelWriteAfterXdgBindIntent,
                77,
                12,
                12,
                0,
                31,
                8,
            ),
            presentable_surface_wayland_event(
                KlogEventId::WaylandRegistryBind,
                77,
                13,
                13,
                0,
                31,
                0,
            ),
            presentable_surface_wayland_event(
                KlogEventId::GetXdgSurfaceIntentObserved,
                77,
                14,
                14,
                12,
                15,
                0,
            ),
            presentable_surface_wayland_event(
                KlogEventId::KernelWriteGetXdgSurface,
                77,
                15,
                15,
                12,
                15,
                8,
            ),
            presentable_surface_wayland_event(KlogEventId::GetXdgSurface, 77, 16, 16, 12, 15, 0),
            presentable_surface_wayland_event(
                KlogEventId::XdgSurfaceCreated,
                77,
                17,
                17,
                12,
                15,
                0,
            ),
            presentable_surface_wayland_event(
                KlogEventId::GetToplevelIntentObserved,
                77,
                18,
                18,
                15,
                33,
                0,
            ),
            presentable_surface_wayland_event(
                KlogEventId::KernelWriteGetToplevel,
                77,
                19,
                19,
                15,
                33,
                8,
            ),
            presentable_surface_wayland_event(KlogEventId::GetToplevel, 77, 20, 20, 12, 33, 15),
            presentable_surface_wayland_event(
                KlogEventId::XdgToplevelCreated,
                77,
                21,
                21,
                12,
                33,
                15,
            ),
            presentable_surface_wayland_event(KlogEventId::ConfigureSent, 77, 22, 22, 12, 15, 9),
            presentable_surface_wayland_event(
                KlogEventId::ConfigureReadObserved,
                77,
                23,
                23,
                12,
                15,
                9,
            ),
            presentable_surface_wayland_event(
                KlogEventId::ConfigureDispatchObserved,
                77,
                24,
                24,
                12,
                15,
                9,
            ),
            presentable_surface_wayland_event(
                KlogEventId::AckConfigureIntentObserved,
                77,
                25,
                25,
                12,
                15,
                9,
            ),
            presentable_surface_wayland_event(
                KlogEventId::AckConfigureOutboundQueued,
                77,
                26,
                26,
                12,
                15,
                9,
            ),
            presentable_surface_wayland_event(
                KlogEventId::AckConfigureFlushIntent,
                77,
                27,
                27,
                12,
                15,
                9,
            ),
            presentable_surface_wayland_event(
                KlogEventId::KernelWriteAckConfigure,
                77,
                28,
                28,
                12,
                15,
                9,
            ),
            presentable_surface_wayland_event(
                KlogEventId::ServerDecodedAckConfigure,
                77,
                29,
                29,
                12,
                15,
                9,
            ),
            presentable_surface_wayland_event(KlogEventId::AckConfigureSeen, 77, 30, 30, 12, 15, 9),
            presentable_surface_wayland_event(
                KlogEventId::CommitAfterAckSeen,
                77,
                31,
                31,
                12,
                15,
                9,
            ),
            presentable_surface_event(PresentableSurfaceEventInput {
                event_id: terminal,
                correlation_id: 77,
                timestamp: 32,
                order_key: 32,
                surface_id: 12,
                xdg_surface_id: 15,
                xdg_toplevel_id: 33,
                serial: 9,
            }),
        ]
    }

    fn presentable_surface_prefix_to_xdg_bind_intent() -> Vec<EvidenceEvent> {
        complete_presentable_surface_events(KlogEventId::PresentableSurfaceReady)
            .into_iter()
            .take_while(|event| event.event_id != KlogEventId::KernelWriteAfterXdgBindIntent as u32)
            .collect()
    }

    fn set_presentable_surface_process_endpoint(event: &mut EvidenceEvent, endpoint_hash_lo: u64) {
        assert!(event.payload.len() >= 32);
        event.payload[24..32].copy_from_slice(&endpoint_hash_lo.to_le_bytes());
    }

    #[test]
    fn presentable_surface_contract_report_uses_presentable_surface_fsm_for_pass() {
        let graph = EvidenceGraph::from_events(complete_presentable_surface_events(
            KlogEventId::PresentableSurfaceReady,
        ));

        let report = graph.evaluate_presentable_surface();

        assert_eq!(report.contract_id, PRESENTABLE_SURFACE_CONTRACT_ID);
        assert_eq!(report.state, "PresentableSurfaceReady");
        assert_eq!(report.verdict, EvidenceVerdict::Pass);
        assert_eq!(report.primary_blocker, "not_applicable");
    }

    #[test]
    fn presentable_surface_strict_does_not_synthesize_kernel_write_from_wayland_registry_bind() {
        let mut events = presentable_surface_prefix_to_xdg_bind_intent();
        events.push(presentable_surface_wayland_event(
            KlogEventId::WaylandRegistryBind,
            77,
            12,
            12,
            0,
            31,
            0,
        ));

        let report = EvidenceGraph::from_events(events).evaluate_presentable_surface();

        assert_eq!(report.state, "XdgRegistryBindIntentObserved");
        assert!(
            !report
                .observed_edges
                .contains(&"KernelWriteAfterXdgBindIntent")
        );
        assert_eq!(
            report.primary_blocker,
            "PRESENTABLE_SURFACE_XDG_BIND_INTENT_NO_KERNEL_WRITE"
        );
        assert_eq!(report.missing_edges, vec!["KernelWriteAfterXdgBindIntent"]);
    }

    #[test]
    fn presentable_surface_strict_does_not_join_unknown_endpoint_kernel_write() {
        let mut events = complete_presentable_surface_events(KlogEventId::PresentableSurfaceReady);
        let write = events
            .iter_mut()
            .find(|event| event.event_id == KlogEventId::KernelWriteAfterXdgBindIntent as u32)
            .expect("kernel write event");
        set_presentable_surface_process_endpoint(write, 0);

        let report = EvidenceGraph::from_events(events).evaluate_presentable_surface();

        assert_eq!(report.state, "XdgRegistryBindIntentObserved");
        assert_eq!(
            report.primary_blocker,
            "PRESENTABLE_SURFACE_XDG_BIND_INTENT_NO_KERNEL_WRITE"
        );
        assert_eq!(report.missing_edges, vec!["KernelWriteAfterXdgBindIntent"]);
    }

    #[test]
    fn presentable_surface_strict_does_not_accept_legacy_window_ready() {
        let graph = EvidenceGraph::from_events(complete_presentable_surface_events(
            KlogEventId::WindowReady,
        ));

        let report = graph.evaluate_presentable_surface();

        assert_ne!(report.verdict, EvidenceVerdict::Pass);
        assert_eq!(report.state, "CommitAfterAckSeen");
        assert!(report.missing_edges.contains(&"PresentableSurfaceReady"));
    }

    #[test]
    fn presentable_surface_does_not_mix_edges_from_different_clients() {
        let mut events = complete_presentable_surface_events(KlogEventId::PresentableSurfaceReady);
        let ready = events.last_mut().expect("ready");
        ready.payload[4..8].copy_from_slice(&8u32.to_le_bytes());

        let report = EvidenceGraph::from_events(events).evaluate_presentable_surface();

        assert_ne!(report.verdict, EvidenceVerdict::Pass);
        assert_eq!(report.state, "CommitAfterAckSeen");
        assert!(report.missing_edges.contains(&"PresentableSurfaceReady"));
    }

    #[test]
    fn presentable_surface_strict_rejects_presentable_ready_with_zero_xdg_toplevel() {
        let mut events = complete_presentable_surface_events(KlogEventId::PresentableSurfaceReady);
        let ready = events.last_mut().expect("ready");
        ready.payload[16..20].copy_from_slice(&0u32.to_le_bytes());

        let report = EvidenceGraph::from_events(events).evaluate_presentable_surface();

        assert_ne!(report.verdict, EvidenceVerdict::Pass);
        assert_eq!(report.state, "CommitAfterAckSeen");
        assert!(report.missing_edges.contains(&"PresentableSurfaceReady"));
    }

    #[test]
    fn presentable_surface_sequence_gap_invalidates_contract() {
        let events = complete_presentable_surface_events(KlogEventId::PresentableSurfaceReady)
            .into_iter()
            .enumerate()
            .map(|(idx, event)| {
                let chunk_seq = if idx < 8 { 1 } else { 3 };
                event.with_source_order(1, chunk_seq, idx as u64)
            })
            .collect::<Vec<_>>();

        let report = EvidenceGraph::from_events(events).evaluate_presentable_surface();

        assert_eq!(report.verdict, EvidenceVerdict::Invalid);
        assert_eq!(
            report.primary_blocker,
            "PRESENTABLE_SURFACE_INVALID_TRACE_INCOMPLETE"
        );
        assert_eq!(report.trace_loss_count, 1);
    }

    #[test]
    fn artifact_stream_invalidation_invalidates_presentable_surface_contract() {
        let mut events = complete_presentable_surface_events(KlogEventId::PresentableSurfaceReady);
        events.push(event(KlogEventId::ArtifactStreamInvalidated, 77, 99, 99));

        let report = EvidenceGraph::from_events(events).evaluate_presentable_surface();

        assert_eq!(report.verdict, EvidenceVerdict::Invalid);
        assert_eq!(
            report.primary_blocker,
            "PRESENTABLE_SURFACE_INVALID_TRACE_INCOMPLETE"
        );
        assert_eq!(report.trace_loss_count, 1);
        assert!(
            report
                .observed_edge_provenance
                .iter()
                .any(|edge| edge.name == "ArtifactStreamInvalidated")
        );
    }
}
