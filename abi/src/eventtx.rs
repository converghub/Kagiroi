pub const STATS_VERSION_V1: u32 = 1;

pub const OBSERVE_VERSION_V1: u16 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventTxObserveRequestV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub capability: crate::capability::CapToken,
}

impl EventTxObserveRequestV1 {
    pub fn new(capability: crate::capability::CapToken) -> Self {
        Self {
            version: OBSERVE_VERSION_V1,
            size: core::mem::size_of::<Self>() as u16,
            flags: 0,
            capability,
        }
    }

    pub fn canonical(&self) -> bool {
        use crate::capability::Rights;
        self.version == OBSERVE_VERSION_V1
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.capability.res_id >> 28
                == u32::from(crate::capability::EVENT_TX_RESOURCE_TYPE_V1)
            && self.capability.mac != 0
            && (self.capability.rights == Rights::R.bits()
                || self.capability.rights == (Rights::R | Rights::W | Rights::D | Rights::S).bits())
    }
}

/// Kernel-observed identity/counters. These bytes grant no completion policy.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventTxObserveReplyV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub capability: crate::capability::CapToken,
    pub resource_incarnation: u64,
    pub publication_epoch: u64,
    pub stats: EventTxStatsV1,
}

impl EventTxObserveReplyV1 {
    /// Encode fields into zeroed storage; never expose repr(C) padding.
    pub fn encode(&self) -> [u8; 112] {
        let mut out = [0u8; 112];
        out[0..2].copy_from_slice(&self.version.to_le_bytes());
        out[2..4].copy_from_slice(&self.size.to_le_bytes());
        out[4..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..12].copy_from_slice(&self.capability.res_id.to_le_bytes());
        out[12..16].copy_from_slice(&self.capability.rights.to_le_bytes());
        out[16..24].copy_from_slice(&self.capability.mac.to_le_bytes());
        out[24..32].copy_from_slice(&self.resource_incarnation.to_le_bytes());
        out[32..40].copy_from_slice(&self.publication_epoch.to_le_bytes());
        for (i, value) in [
            self.stats.version,
            self.stats.flags,
            self.stats.event_id,
            self.stats.owner_pid,
            self.stats.target_pid,
            self.stats.rate,
            self.stats.burst,
            self.stats.tokens,
            self.stats.pending,
            self.stats.active_events,
            self.stats.reserved0,
        ]
        .into_iter()
        .enumerate()
        {
            out[40 + i * 4..44 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        out[88..96].copy_from_slice(&self.stats.signals_total.to_le_bytes());
        out[96..104].copy_from_slice(&self.stats.signals_suppressed.to_le_bytes());
        out[104..112].copy_from_slice(&self.stats.signals_coalesced.to_le_bytes());
        out
    }

    pub fn canonical_for(&self, request: &EventTxObserveRequestV1) -> bool {
        request.canonical()
            && self.version == OBSERVE_VERSION_V1
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.capability == request.capability
            && self.resource_incarnation != 0
            && self.publication_epoch != 0
            && self.stats.version == STATS_VERSION_V1
            && self.stats.flags == 0
            && self.stats.reserved0 == 0
            && self.stats.event_id == request.capability.res_id & 0x0fff_ffff
            && self.stats.owner_pid != 0
            && self.stats.target_pid == self.stats.owner_pid
            && self.stats.active_events == 1
            && self.stats.pending <= 1
            && self.stats.rate != 0
            && self.stats.burst != 0
            && self.stats.tokens <= self.stats.burst
    }
}
const _: () = assert!(core::mem::size_of::<EventTxObserveRequestV1>() == 24);
const _: () = assert!(core::mem::size_of::<EventTxObserveReplyV1>() == 112);

#[cfg(test)]
mod observe_tests {
    use super::*;
    use crate::capability::{CapToken, Rights};
    fn request() -> EventTxObserveRequestV1 {
        EventTxObserveRequestV1::new(CapToken {
            res_id: 0xd0000011,
            rights: Rights::R.bits(),
            mac: 7,
        })
    }
    fn reply() -> EventTxObserveReplyV1 {
        EventTxObserveReplyV1 {
            version: 1,
            size: 112,
            capability: request().capability,
            resource_incarnation: 9,
            publication_epoch: 11,
            stats: EventTxStatsV1 {
                version: 1,
                event_id: 0x11,
                owner_pid: 3,
                target_pid: 3,
                rate: 1,
                burst: 1,
                tokens: 1,
                active_events: 1,
                signals_total: 13,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    #[test]
    fn observe_rejects_non_read_and_protected_split_tokens_and_bad_headers() {
        let good = request();
        assert!(good.canonical());
        for rights in [
            0,
            Rights::W.bits(),
            (Rights::R | Rights::S).bits(),
            u32::MAX,
        ] {
            assert!(
                !EventTxObserveRequestV1::new(CapToken {
                    rights,
                    ..good.capability
                })
                .canonical()
            );
        }
        for bad in [
            EventTxObserveRequestV1 { version: 2, ..good },
            EventTxObserveRequestV1 { size: 23, ..good },
            EventTxObserveRequestV1 { flags: 1, ..good },
            EventTxObserveRequestV1::new(CapToken {
                mac: 0,
                ..good.capability
            }),
        ] {
            assert!(!bad.canonical());
        }
        let full = EventTxObserveRequestV1::new(CapToken {
            rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
            ..good.capability
        });
        assert!(full.canonical());
    }
    #[test]
    fn observe_reply_requires_exact_token_incarnation_epoch_and_active_self_target() {
        let good = reply();
        assert!(good.canonical_for(&request()));
        for bad in [
            EventTxObserveReplyV1 {
                resource_incarnation: 0,
                ..good
            },
            EventTxObserveReplyV1 {
                publication_epoch: 0,
                ..good
            },
            EventTxObserveReplyV1 { flags: 1, ..good },
            EventTxObserveReplyV1 {
                capability: CapToken {
                    mac: 8,
                    ..good.capability
                },
                ..good
            },
            EventTxObserveReplyV1 {
                stats: EventTxStatsV1 {
                    target_pid: 4,
                    ..good.stats
                },
                ..good
            },
            EventTxObserveReplyV1 {
                stats: EventTxStatsV1 {
                    active_events: 0,
                    ..good.stats
                },
                ..good
            },
        ] {
            assert!(!bad.canonical_for(&request()));
        }
    }
}

/// Reduced EventTx projection intent. Bytes do not confer holder authority.
pub const PROJECTION_VERSION_V1: u16 = 1;
pub const PROJECTION_PREVIEW_V1: u16 = 1;
pub const PROJECTION_PUBLISH_V1: u16 = 2;
pub const PROJECTION_WITHDRAW_V1: u16 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventTxProjectionRequestV1 {
    pub version: u16,
    pub size: u16,
    pub operation: u16,
    pub reserved0: u16,
    pub rights: u32,
    pub reserved1: u32,
    pub source: crate::capability::CapToken,
    pub target_root: crate::capability::CapToken,
    pub publication_epoch: u64,
}

impl EventTxProjectionRequestV1 {
    pub fn canonical(&self) -> bool {
        self.version == PROJECTION_VERSION_V1
            && self.size as usize == core::mem::size_of::<Self>()
            && self.reserved0 == 0
            && self.reserved1 == 0
            && matches!(self.rights, 1 | 2)
            && self.source.res_id >> 28 == u32::from(crate::capability::EVENT_TX_RESOURCE_TYPE_V1)
            && self.source.rights
                == (crate::capability::Rights::R.bits()
                    | crate::capability::Rights::W.bits()
                    | crate::capability::Rights::D.bits()
                    | crate::capability::Rights::S.bits())
            && self.source.mac != 0
            && match self.operation {
                PROJECTION_PREVIEW_V1 => {
                    self.target_root == crate::capability::CapToken::default()
                        && self.publication_epoch == 0
                }
                PROJECTION_PUBLISH_V1 | PROJECTION_WITHDRAW_V1 => {
                    self.target_root.res_id >> 28 == u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE)
                        && self.target_root.rights == crate::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
                        && self.target_root.mac != 0
                        && (self.operation == PROJECTION_WITHDRAW_V1)
                            == (self.publication_epoch != 0)
                }
                _ => false,
            }
    }
}

const _: () = assert!(core::mem::size_of::<EventTxProjectionRequestV1>() == 56);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventTxProjectionReplyV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub capability: crate::capability::CapToken,
    pub publication_epoch: u64,
}
impl EventTxProjectionReplyV1 {
    /// Shape/correlation only; Preview bytes do not confer holder authority.
    pub fn canonical_for(&self, request: &EventTxProjectionRequestV1) -> bool {
        request.canonical()
            && request.operation != PROJECTION_WITHDRAW_V1
            && self.version == PROJECTION_VERSION_V1
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.capability.res_id == request.source.res_id
            && self.capability.rights == request.rights
            && self.capability.mac != 0
            && (request.operation == PROJECTION_PUBLISH_V1) == (self.publication_epoch != 0)
    }
}
const _: () = assert!(core::mem::size_of::<EventTxProjectionReplyV1>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventTxStatsV1 {
    pub version: u32,
    pub flags: u32,
    pub event_id: u32,
    pub owner_pid: u32,
    pub target_pid: u32,
    pub rate: u32,
    pub burst: u32,
    pub tokens: u32,
    pub pending: u32,
    pub active_events: u32,
    pub reserved0: u32,
    pub signals_total: u64,
    pub signals_suppressed: u64,
    pub signals_coalesced: u64,
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use crate::capability::{CapToken, Rights};

    fn preview() -> EventTxProjectionRequestV1 {
        EventTxProjectionRequestV1 {
            version: PROJECTION_VERSION_V1,
            size: 56,
            operation: PROJECTION_PREVIEW_V1,
            rights: Rights::R.bits(),
            source: CapToken {
                res_id: crate::capability::ResId::make(
                    crate::capability::EVENT_TX_RESOURCE_TYPE_V1,
                    0x11,
                )
                .0,
                rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
                mac: 7,
            },
            ..Default::default()
        }
    }

    #[test]
    fn reduced_projection_preview_requires_no_target_and_one_access_right() {
        let request = preview();
        assert!(request.canonical());
        assert!(
            EventTxProjectionRequestV1 {
                rights: Rights::W.bits(),
                ..request
            }
            .canonical()
        );
        for rights in [
            0,
            3,
            Rights::D.bits(),
            Rights::S.bits(),
            Rights::T.bits(),
            u32::MAX,
        ] {
            assert!(!EventTxProjectionRequestV1 { rights, ..request }.canonical());
        }
        assert!(
            !EventTxProjectionRequestV1 {
                target_root: request.source,
                ..request
            }
            .canonical()
        );
    }

    #[test]
    fn only_complete_source_and_env_root_shapes_allow_publication_or_withdrawal() {
        let request = preview();
        let root = CapToken {
            res_id: crate::capability::ResId::make(crate::proc::ENV_ROOT_RESOURCE_TYPE, 0x1003).0,
            rights: crate::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 11,
        };
        for operation in [PROJECTION_PUBLISH_V1, PROJECTION_WITHDRAW_V1] {
            let good = EventTxProjectionRequestV1 {
                operation,
                publication_epoch: if operation == PROJECTION_WITHDRAW_V1 {
                    1
                } else {
                    0
                },
                target_root: root,
                ..request
            };
            assert!(good.canonical());
            assert!(
                !EventTxProjectionRequestV1 {
                    target_root: CapToken::default(),
                    ..good
                }
                .canonical()
            );
            assert!(
                !EventTxProjectionRequestV1 {
                    target_root: CapToken {
                        rights: Rights::R.bits(),
                        ..root
                    },
                    ..good
                }
                .canonical()
            );
        }
        for cap in [
            CapToken::default(),
            CapToken {
                mac: 0,
                ..request.source
            },
            CapToken {
                rights: Rights::R.bits(),
                ..request.source
            },
            CapToken {
                res_id: 0xf000_0011,
                ..request.source
            },
        ] {
            assert!(
                !EventTxProjectionRequestV1 {
                    source: cap,
                    ..request
                }
                .canonical()
            );
        }
    }

    #[test]
    fn unknown_operation_version_size_and_reserved_data_are_rejected() {
        let request = preview();
        for bad in [
            EventTxProjectionRequestV1 {
                operation: 0,
                ..request
            },
            EventTxProjectionRequestV1 {
                operation: 4,
                ..request
            },
            EventTxProjectionRequestV1 {
                version: 2,
                ..request
            },
            EventTxProjectionRequestV1 {
                size: 55,
                ..request
            },
            EventTxProjectionRequestV1 {
                reserved0: 1,
                ..request
            },
            EventTxProjectionRequestV1 {
                reserved1: 1,
                ..request
            },
        ] {
            assert!(!bad.canonical());
        }
        assert_eq!(core::mem::size_of::<EventTxProjectionRequestV1>(), 56);
    }
}
