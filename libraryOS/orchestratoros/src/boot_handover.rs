//! The boot hand-over as OrchestratorOS takes it, and the record of a boot.
//!
//! The kernel issues one execution unit before anything else runs and hands
//! it the root capability of its own environment. OrchestratorOS is that
//! unit. It accepts the hand-over only in that exact form, then asks for the
//! units of the services: the next one is the first in the topology's start
//! order (`Topology::spawn_order`, the order the native bootstrap walks)
//! that the planner says is ready now. Each unit that started is entered in
//! the same service registry the native spawn authority keeps.
//!
//! Nothing here creates a unit or checks a capability; that is the kernel's.
//! This module decides what to ask for and remembers what was answered.
use crate::OrchestratorSystem;
use crate::client::ClientNode;
use abi::capability::{CapToken, ResId};
use abi::proc::{ENV_ROOT_CAPABILITY_RIGHTS_V1, ENV_ROOT_RESOURCE_TYPE};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

/// The PID of the first unit: the reserved OrchestratorOS identity.
pub const FIRST_UNIT_PID: u32 = 1;
// Where the native spawn policy is part of the build it names the same PID.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
const _: () = assert!(FIRST_UNIT_PID == libos_common::spawn_policy::ORCHESTRATOROS_PID);

/// The first unit and the capability it was handed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstUnitV1 {
    pub pid: u32,
    pub root: CapToken,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoverRefusalV1 {
    /// The unit is not the reserved OrchestratorOS identity.
    NotTheFirstUnit,
    /// The capability is not the root of that unit's own environment.
    NotItsRoot,
    /// Nothing was handed over (taken before, or never issued).
    Empty,
}

/// Accepts what the kernel handed over, or refuses it whole.
pub fn accept_first_unit(pid: u32, root: CapToken) -> Result<FirstUnitV1, HandoverRefusalV1> {
    if pid != FIRST_UNIT_PID || !abi::proc::exact_pid_identity_is_valid_v1(pid) {
        return Err(HandoverRefusalV1::NotTheFirstUnit);
    }
    if ResId::try_make(ENV_ROOT_RESOURCE_TYPE, pid).map(|resource| resource.0) != Some(root.res_id)
        || root.rights != ENV_ROOT_CAPABILITY_RIGHTS_V1
    {
        return Err(HandoverRefusalV1::NotItsRoot);
    }
    if root.mac == 0 {
        return Err(HandoverRefusalV1::Empty);
    }
    Ok(FirstUnitV1 { pid, root })
}

/// The least set containing every failed unit and closed under the given
/// implications, returned in the caller's validated startup order.
///
/// `(&[a, b], c)` adds c only if *both* a and b are being replaced.
/// Reconnectable startup dependencies are not restart implications. Cycles
/// in the latter are fine. A rule adds its target only once, and only when
/// every closed superset of the failures must also contain it.
/// Reject an ambiguous inventory or an unknown name even in a dormant rule.
pub fn restart_order<T: Eq + Copy>(
    startup: &[T],
    failed: &[T],
    rules: &[(&[T], T)],
) -> Option<Vec<T>> {
    if startup
        .iter()
        .enumerate()
        .any(|(i, n)| startup[..i].contains(n))
        || failed.iter().any(|n| !startup.contains(n))
        || rules.iter().any(|(sources, target)| {
            !startup.contains(target) || sources.iter().any(|n| !startup.contains(n))
        })
    {
        return None;
    }
    let mut cut: Vec<_> = startup
        .iter()
        .copied()
        .filter(|n| failed.contains(n))
        .collect();
    loop {
        let size = cut.len();
        for &(sources, target) in rules {
            if !cut.contains(&target) && sources.iter().all(|n| cut.contains(n)) {
                cut.push(target);
            }
        }
        if size == cut.len() {
            return Some(
                startup
                    .iter()
                    .copied()
                    .filter(|n| cut.contains(n))
                    .collect(),
            );
        }
    }
}

/// The service to ask for next: the first in the topology's start order that
/// is ready to start now. `None` when nothing can start now.
pub fn next_service(system: &OrchestratorSystem) -> Option<ClientNode> {
    let (ready, _) = system.client_ready_to_spawn();
    let topology = system.topology_clone();
    topology
        .spawn_order()
        .ok()?
        .into_iter()
        .filter_map(|node| ClientNode::from_name(node.name.as_str()))
        .find(|node| ready.contains(node))
}

/// Whether every service of the topology has started.
pub fn every_service_started(system: &OrchestratorSystem) -> bool {
    system
        .topology_clone()
        .nodes()
        .iter()
        .all(|node| system.is_spawned(node.name.as_str()))
}

/// Where a boot stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootStageV1 {
    /// The service did not start.
    Service(ClientNode),
    /// The session started, and its first client did not complete its
    /// window: the window was not mapped, or the client did not end cleanly.
    SessionFirstWindow,
}

impl BootStageV1 {
    pub const SESSION_FIRST_WINDOW: &'static str = "wayland.session.first_window";

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Service(service) => service.as_str(),
            Self::SessionFirstWindow => Self::SESSION_FIRST_WINDOW,
        }
    }
}

/// The milestone a session reports when its first window was mapped.
pub const WINDOW_MAPPED: &str = "wayland_window_mapped";

/// One step of a boot, in the order it happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootStepV1 {
    /// The kernel's hand-over was accepted.
    Handover {
        first_unit: u32,
        root_resource: u32,
        root_rights: u32,
    },
    /// OrchestratorOS asked for a service and the kernel issued its unit.
    Requested {
        service: ClientNode,
        unit: u32,
        rights: u32,
    },
    /// The service answered its start.
    Started {
        service: ClientNode,
        unit: u32,
    },
    /// The service did not start.
    Failed {
        service: ClientNode,
        unit: u32,
    },
    /// A milestone a started service reported.
    Milestone {
        name: &'static str,
    },
    /// The session's first client, spawned while the boot was going. The
    /// session's start is complete when this client's window was mapped and
    /// the client ended cleanly; what depends on the session waits for that.
    SessionClient {
        name: String,
        unit: u32,
        rights: u32,
    },
    SessionClientEnded {
        unit: u32,
        outcome: u32,
    },
    /// The session had started and its first window did not complete.
    SessionWindowFailed {
        unit: u32,
        mapped: bool,
        outcome: u32,
    },
    /// The first app asked for after every service had started.
    FirstApp {
        name: String,
        unit: u32,
        rights: u32,
    },
    FirstAppEnded {
        unit: u32,
        outcome: u32,
    },
}

/// The record of one boot: the hand-over, each service's request and its
/// actual answer, and the first app. Names, PIDs and right bits only: no
/// capability MAC and no key is ever entered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BootRecordV1 {
    steps: Vec<BootStepV1>,
}

impl BootRecordV1 {
    pub const SCHEMA: &'static str = "kagiroi.boot_record.v1";
    /// A boot never needs more; a record that would grow past this is a
    /// defect and stops growing rather than taking memory.
    const MAX_STEPS: usize = 64;

    pub const fn new() -> Self {
        Self { steps: Vec::new() }
    }

    pub fn push(&mut self, step: BootStepV1) {
        if self.steps.len() < Self::MAX_STEPS {
            self.steps.push(step);
        }
    }

    pub fn steps(&self) -> &[BootStepV1] {
        &self.steps
    }

    pub fn failed_stage(&self) -> Option<BootStageV1> {
        self.steps.iter().find_map(|step| match step {
            BootStepV1::Failed { service, .. } => Some(BootStageV1::Service(*service)),
            BootStepV1::SessionWindowFailed { .. } => Some(BootStageV1::SessionFirstWindow),
            _ => None,
        })
    }

    pub fn has_milestone(&self, milestone: &str) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, BootStepV1::Milestone { name } if *name == milestone))
    }

    pub fn session_client(&self) -> Option<u32> {
        self.steps.iter().find_map(|step| match step {
            BootStepV1::SessionClient { unit, .. } => Some(*unit),
            _ => None,
        })
    }

    /// The outcome the session's first client ended with, once it has ended.
    pub fn session_client_outcome(&self) -> Option<u32> {
        self.steps.iter().find_map(|step| match step {
            BootStepV1::SessionClientEnded { outcome, .. } => Some(*outcome),
            _ => None,
        })
    }

    /// Whether the session's first window is complete: it was mapped, and
    /// its client ended with outcome zero.
    pub fn session_window_done(&self) -> bool {
        self.has_milestone(WINDOW_MAPPED) && self.session_client_outcome() == Some(0)
    }

    /// Looks at the session's first window once the session has answered its
    /// start and its first client has ended: when the window is not complete
    /// the stage is recorded as failed, once. Until both have happened there
    /// is nothing to judge, and a boot that already failed keeps its stage.
    pub fn settle_session_window(&mut self, session_started: bool) {
        if !session_started || self.failed_stage().is_some() {
            return;
        }
        let (Some(unit), Some(outcome)) = (self.session_client(), self.session_client_outcome())
        else {
            return;
        };
        let mapped = self.has_milestone(WINDOW_MAPPED);
        if !mapped || outcome != 0 {
            self.push(BootStepV1::SessionWindowFailed {
                unit,
                mapped,
                outcome,
            });
        }
    }

    pub fn first_app(&self) -> Option<u32> {
        self.steps.iter().find_map(|step| match step {
            BootStepV1::FirstApp { unit, .. } => Some(*unit),
            _ => None,
        })
    }

    pub fn first_app_ended(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, BootStepV1::FirstAppEnded { .. }))
    }

    /// The record as JSON. `operable` and the two counts are the caller's
    /// observations at the time of writing.
    pub fn to_json(&self, operable: bool, units_live: u32, replies_pending: u32) -> String {
        let mut out = String::new();
        let _ = write!(
            out,
            "{{\"schema\":\"{}\",\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false,\"steps\":[",
            Self::SCHEMA
        );
        for (index, step) in self.steps.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"seq\":{},", index + 1);
            let _ = match step {
                BootStepV1::Handover {
                    first_unit,
                    root_resource,
                    root_rights,
                } => write!(
                    out,
                    "\"step\":\"handover\",\"first_unit\":{first_unit},\"root_resource\":\"{root_resource:#010x}\",\"root_rights\":{root_rights}"
                ),
                BootStepV1::Requested {
                    service,
                    unit,
                    rights,
                } => write!(
                    out,
                    "\"step\":\"requested\",\"service\":\"{}\",\"unit\":{unit},\"rights\":{rights}",
                    service.as_str()
                ),
                BootStepV1::Started { service, unit } => write!(
                    out,
                    "\"step\":\"started\",\"service\":\"{}\",\"unit\":{unit}",
                    service.as_str()
                ),
                BootStepV1::Failed { service, unit } => write!(
                    out,
                    "\"step\":\"failed\",\"service\":\"{}\",\"unit\":{unit}",
                    service.as_str()
                ),
                BootStepV1::Milestone { name } => {
                    write!(out, "\"step\":\"milestone\",\"name\":\"{name}\"")
                }
                BootStepV1::SessionClientEnded { unit, outcome } => write!(
                    out,
                    "\"step\":\"session_client_ended\",\"unit\":{unit},\"outcome\":{outcome}"
                ),
                BootStepV1::SessionWindowFailed {
                    unit,
                    mapped,
                    outcome,
                } => write!(
                    out,
                    "\"step\":\"failed\",\"stage\":\"{}\",\"unit\":{unit},\"window_mapped\":{mapped},\"outcome\":{outcome}",
                    BootStageV1::SESSION_FIRST_WINDOW
                ),
                BootStepV1::SessionClient { name, unit, rights }
                | BootStepV1::FirstApp { name, unit, rights } => {
                    let _ = out.write_str(if matches!(step, BootStepV1::FirstApp { .. }) {
                        "\"step\":\"first_app\",\"app\":\""
                    } else {
                        "\"step\":\"session_client\",\"app\":\""
                    });
                    // App names are checked identifiers; anything else is dropped.
                    out.extend(
                        name.chars()
                            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')),
                    );
                    write!(out, "\",\"unit\":{unit},\"rights\":{rights}")
                }
                BootStepV1::FirstAppEnded { unit, outcome } => write!(
                    out,
                    "\"step\":\"first_app_ended\",\"unit\":{unit},\"outcome\":{outcome}"
                ),
            };
            out.push('}');
        }
        let _ = out.write_str("],\"failed_stage\":");
        match self.failed_stage() {
            Some(stage) => {
                let _ = write!(out, "\"{}\"", stage.as_str());
            }
            None => out.push_str("null"),
        }
        let _ = write!(
            out,
            ",\"operable\":{operable},\"units_live\":{units_live},\"replies_pending\":{replies_pending}}}"
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_order_rejects_ambiguous_or_incomplete_inventories() {
        assert_eq!(restart_order(&[1, 1], &[1], &[]), None);
        assert_eq!(restart_order(&[1], &[2], &[]), None);
        assert_eq!(restart_order(&[1], &[], &[(&[2], 1)]), None);
        assert_eq!(restart_order(&[1], &[], &[(&[1], 2)]), None);
        let startup: Vec<_> = (0..129).rev().collect();
        assert_eq!(
            restart_order(&startup, &[0, 0], &[(&[64], 128), (&[0], 64)]).unwrap(),
            [128, 64, 0]
        );
    }

    #[test]
    fn restart_order_is_least_even_with_cycles_and_multiple_replicas() {
        // Exhaust all 512 subfamilies of these rules and all 16 initial
        // failure sets. Independent oracle: intersect every valid superset.
        let all: &[(&[u8], u8)] = &[
            (&[0, 1], 2),
            (&[0, 2], 3),
            (&[3], 1),
            (&[2], 0),
            (&[1], 3),
            (&[0], 1),
            (&[1], 0),
            (&[2, 3], 1),
            (&[], 3),
        ];
        let startup = [3, 1, 0, 2];
        let subset = |mask: u16| {
            startup
                .into_iter()
                .filter(|n| mask & (1 << n) != 0)
                .collect::<Vec<_>>()
        };
        for family in 0u16..(1 << all.len()) {
            let rules: Vec<_> = all
                .iter()
                .copied()
                .enumerate()
                .filter_map(|(i, r)| (family & (1 << i) != 0).then_some(r))
                .collect();
            for failed in 0u16..16 {
                let intersection = (0u16..16)
                    .filter(|&s| {
                        s & failed == failed
                            && rules.iter().all(|&(sources, target)| {
                                s & (1 << target) != 0 || sources.iter().any(|n| s & (1 << n) == 0)
                            })
                    })
                    .fold(15, |x, y| x & y);
                let actual = restart_order(&startup, &subset(failed), &rules).unwrap();
                assert_eq!(actual, subset(intersection));
            }
        }
    }

    fn root(pid: u32) -> CapToken {
        CapToken {
            res_id: ResId::try_make(ENV_ROOT_RESOURCE_TYPE, pid).unwrap().0,
            rights: ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 7,
        }
    }

    #[test]
    fn only_the_reserved_first_unit_with_the_root_of_its_own_environment_is_accepted() {
        assert_eq!(
            accept_first_unit(1, root(1)),
            Ok(FirstUnitV1 {
                pid: 1,
                root: root(1)
            })
        );
        // Another reserved service, a dynamic unit, and no unit at all.
        for pid in [2, (1 << abi::proc::PID_INDEX_BITS_V1) | 7, 0] {
            assert_eq!(
                accept_first_unit(pid, root(1)),
                Err(HandoverRefusalV1::NotTheFirstUnit)
            );
        }
        // The root of another environment, fewer rights, another resource type.
        let mut fewer = root(1);
        fewer.rights &= !1;
        let mut other_type = root(1);
        other_type.res_id ^= 1 << 28;
        for bad in [root(2), fewer, other_type] {
            assert_eq!(
                accept_first_unit(1, bad),
                Err(HandoverRefusalV1::NotItsRoot)
            );
        }
        let mut empty = root(1);
        empty.mac = 0;
        assert_eq!(accept_first_unit(1, empty), Err(HandoverRefusalV1::Empty));
    }

    #[test]
    fn the_record_names_the_failed_stage_and_carries_no_capability() {
        let mut record = BootRecordV1::new();
        record.push(BootStepV1::Handover {
            first_unit: 1,
            root_resource: root(1).res_id,
            root_rights: root(1).rights,
        });
        record.push(BootStepV1::Requested {
            service: ClientNode::Storage,
            unit: 4102,
            rights: 2,
        });
        record.push(BootStepV1::Started {
            service: ClientNode::Storage,
            unit: 4102,
        });
        record.push(BootStepV1::Requested {
            service: ClientNode::DisplayCore,
            unit: 4103,
            rights: 2,
        });
        assert_eq!(record.failed_stage(), None);
        record.push(BootStepV1::Failed {
            service: ClientNode::DisplayCore,
            unit: 4103,
        });
        assert_eq!(
            record.failed_stage(),
            Some(BootStageV1::Service(ClientNode::DisplayCore))
        );
        let json = record.to_json(false, 0, 0);
        assert!(json.starts_with("{\"schema\":\"kagiroi.boot_record.v1\""));
        assert!(
            json.contains(
                "\"step\":\"handover\",\"first_unit\":1,\"root_resource\":\"0xe0000001\""
            )
        );
        assert!(json.contains(
            "{\"seq\":5,\"step\":\"failed\",\"service\":\"display.core\",\"unit\":4103}"
        ));
        assert!(json.ends_with(
            "\"failed_stage\":\"display.core\",\"operable\":false,\"units_live\":0,\"replies_pending\":0}"
        ));
        assert!(!json.contains("mac"));

        let mut record = BootRecordV1::new();
        record.push(BootStepV1::FirstApp {
            name: "hello\"world".into(),
            unit: 9,
            rights: 1,
        });
        record.push(BootStepV1::FirstAppEnded {
            unit: 9,
            outcome: 0,
        });
        assert_eq!(record.first_app(), Some(9));
        assert!(record.first_app_ended());
        assert!(
            record
                .to_json(true, 3, 0)
                .contains("\"app\":\"helloworld\",\"unit\":9,\"rights\":1")
        );
        for _ in 0..200 {
            record.push(BootStepV1::Milestone {
                name: "storage_mounted",
            });
        }
        assert_eq!(record.steps().len(), 64);
    }

    fn session_started_with_client() -> BootRecordV1 {
        let mut record = BootRecordV1::new();
        record.push(BootStepV1::Requested {
            service: ClientNode::WaylandSession,
            unit: 4105,
            rights: 2,
        });
        record.push(BootStepV1::SessionClient {
            name: "wayland_probe_xdg_toplevel".into(),
            unit: 4106,
            rights: 1,
        });
        record.push(BootStepV1::Started {
            service: ClientNode::WaylandSession,
            unit: 4105,
        });
        record
    }

    #[test]
    fn a_session_whose_first_window_does_not_complete_is_the_failed_stage() {
        // Mapped, and the client ended cleanly: complete, nothing failed.
        let mut record = session_started_with_client();
        record.settle_session_window(true);
        assert!(!record.session_window_done());
        assert_eq!(record.failed_stage(), None);
        record.push(BootStepV1::Milestone {
            name: WINDOW_MAPPED,
        });
        record.push(BootStepV1::SessionClientEnded {
            unit: 4106,
            outcome: 0,
        });
        record.settle_session_window(true);
        assert!(record.session_window_done());
        assert_eq!(record.failed_stage(), None);

        // The socket was opened and the session answered its start, then the
        // client ended without a window: the stage is named, with what was seen.
        let mut record = session_started_with_client();
        record.push(BootStepV1::SessionClientEnded {
            unit: 4106,
            outcome: 256,
        });
        record.settle_session_window(true);
        record.settle_session_window(true);
        assert!(!record.session_window_done());
        assert_eq!(record.failed_stage(), Some(BootStageV1::SessionFirstWindow));
        let json = record.to_json(false, 0, 0);
        assert!(json.contains(
            "{\"seq\":2,\"step\":\"session_client\",\"app\":\"wayland_probe_xdg_toplevel\",\"unit\":4106,\"rights\":1}"
        ));
        assert!(json.contains(
            "{\"seq\":4,\"step\":\"session_client_ended\",\"unit\":4106,\"outcome\":256}"
        ));
        assert!(json.contains(
            "{\"seq\":5,\"step\":\"failed\",\"stage\":\"wayland.session.first_window\",\"unit\":4106,\"window_mapped\":false,\"outcome\":256}"
        ));
        assert!(
            json.contains("\"failed_stage\":\"wayland.session.first_window\",\"operable\":false")
        );
        // Recorded once.
        assert_eq!(record.steps().len(), 5);

        // The window was mapped, and the client did not end cleanly.
        let mut record = session_started_with_client();
        record.push(BootStepV1::Milestone {
            name: WINDOW_MAPPED,
        });
        record.push(BootStepV1::SessionClientEnded {
            unit: 4106,
            outcome: 1,
        });
        record.settle_session_window(true);
        assert_eq!(record.failed_stage(), Some(BootStageV1::SessionFirstWindow));
        assert!(matches!(
            record.steps().last(),
            Some(BootStepV1::SessionWindowFailed {
                mapped: true,
                outcome: 1,
                ..
            })
        ));

        // The client ended before the session answered its start: that is
        // the service's own failure to report, not the window's.
        let mut record = BootRecordV1::new();
        record.push(BootStepV1::SessionClient {
            name: "wayland_probe_xdg_toplevel".into(),
            unit: 4106,
            rights: 1,
        });
        record.push(BootStepV1::SessionClientEnded {
            unit: 4106,
            outcome: 256,
        });
        record.settle_session_window(false);
        assert_eq!(record.failed_stage(), None);
        record.push(BootStepV1::Failed {
            service: ClientNode::WaylandSession,
            unit: 4105,
        });
        record.settle_session_window(true);
        assert_eq!(
            record.failed_stage(),
            Some(BootStageV1::Service(ClientNode::WaylandSession))
        );
        assert_eq!(record.steps().len(), 3);
    }
}
