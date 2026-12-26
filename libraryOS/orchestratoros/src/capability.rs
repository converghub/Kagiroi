use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::capability::{
    CAPABILITY_LIFECYCLE_RECEIPT_VERSION_V1, CAPABILITY_RECEIPT_FLAG_ACTIVE,
    CAPABILITY_RECEIPT_FLAG_BULK, CapabilityLifecycleActionV1, CapabilityLifecycleReceiptV1,
};

use crate::Topology;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityLease {
    pub lease_id: u32,
    pub cap: String,
    pub provider: String,
    pub consumer: String,
    pub active: bool,
    pub grant_epoch: u64,
    pub revoke_epoch: Option<u64>,
    pub key_id: u8,
    pub expiry_tick: u64,
    pub last_rotate_epoch: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityReceipt {
    pub header: CapabilityLifecycleReceiptV1,
    pub provider: String,
    pub consumer: String,
    pub cap: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseRetentionPolicy {
    pub max_inactive: usize,
}

impl Default for LeaseRetentionPolicy {
    fn default() -> Self {
        Self {
            max_inactive: DEFAULT_MAX_INACTIVE_LEASES,
        }
    }
}

const DEFAULT_MAX_INACTIVE_LEASES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityError {
    UnknownProvider {
        name: String,
    },
    UnknownConsumer {
        name: String,
    },
    ProviderMissingCapability {
        provider: String,
        cap: String,
    },
    ConsumerDoesNotRequire {
        consumer: String,
        cap: String,
    },
    DuplicateGrant {
        provider: String,
        consumer: String,
        cap: String,
    },
    LeaseNotFound {
        provider: String,
        consumer: String,
        cap: String,
    },
}

#[derive(Debug, Clone)]
struct NodeCaps {
    name: String,
    provide: Vec<String>,
    require: Vec<String>,
}

#[derive(Debug)]
pub struct CapabilityManager {
    nodes: Vec<NodeCaps>,
    leases: Vec<CapabilityLease>,
    receipts: Vec<CapabilityReceipt>,
    cap_epoch: u64,
    next_lease_id: u32,
    retention: LeaseRetentionPolicy,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CapabilityReconfigureStats {
    pub kept_leases: usize,
    pub dropped_leases: usize,
    pub revoked_leases: Vec<CapabilityLease>,
    pub trimmed_inactive_leases: usize,
}

impl CapabilityManager {
    pub fn from_topology(topo: &Topology) -> Self {
        let nodes = topo
            .nodes()
            .iter()
            .map(|n| NodeCaps {
                name: n.name.clone(),
                provide: n.caps.provide.clone(),
                require: n.caps.require.clone(),
            })
            .collect();
        Self {
            nodes,
            leases: Vec::new(),
            receipts: Vec::new(),
            cap_epoch: 0,
            next_lease_id: 1,
            retention: LeaseRetentionPolicy::default(),
        }
    }

    pub fn cap_epoch(&self) -> u64 {
        self.cap_epoch
    }

    fn bump_epoch(&mut self) -> u64 {
        self.cap_epoch = self.cap_epoch.saturating_add(1);
        self.cap_epoch
    }

    pub fn leases(&self) -> &[CapabilityLease] {
        &self.leases
    }

    pub fn receipts(&self) -> &[CapabilityReceipt] {
        &self.receipts
    }

    pub fn active_leases(&self) -> impl Iterator<Item = &CapabilityLease> {
        self.leases.iter().filter(|l| l.active)
    }

    pub fn deactivate_all(&mut self) {
        if !self.leases.iter().any(|l| l.active) {
            return;
        }
        let epoch = self.bump_epoch();
        let mut receipts = Vec::new();
        for lease in &mut self.leases {
            if lease.active {
                lease.active = false;
                lease.revoke_epoch = Some(epoch);
                receipts.push(Self::receipt_for(
                    CapabilityLifecycleActionV1::Revoke,
                    lease,
                    epoch,
                    CAPABILITY_RECEIPT_FLAG_BULK,
                ));
            }
        }
        self.receipts.extend(receipts);
        self.trim_inactive_leases();
    }

    pub fn grant(
        &mut self,
        provider: &str,
        consumer: &str,
        cap: &str,
    ) -> Result<(), CapabilityError> {
        let provider_caps = self
            .nodes
            .iter()
            .find(|n| n.name == provider)
            .ok_or_else(|| CapabilityError::UnknownProvider {
                name: provider.to_string(),
            })?;
        let consumer_caps = self
            .nodes
            .iter()
            .find(|n| n.name == consumer)
            .ok_or_else(|| CapabilityError::UnknownConsumer {
                name: consumer.to_string(),
            })?;
        if !provider_caps.provide.iter().any(|c| c == cap) {
            return Err(CapabilityError::ProviderMissingCapability {
                provider: provider.to_string(),
                cap: cap.to_string(),
            });
        }
        if !consumer_caps.require.iter().any(|c| c == cap) {
            return Err(CapabilityError::ConsumerDoesNotRequire {
                consumer: consumer.to_string(),
                cap: cap.to_string(),
            });
        }
        if self
            .leases
            .iter()
            .any(|l| l.active && l.cap == cap && l.provider == provider && l.consumer == consumer)
        {
            return Err(CapabilityError::DuplicateGrant {
                provider: provider.to_string(),
                consumer: consumer.to_string(),
                cap: cap.to_string(),
            });
        }
        let epoch = self.bump_epoch();
        let lease = CapabilityLease {
            lease_id: self.alloc_lease_id(),
            cap: cap.to_string(),
            provider: provider.to_string(),
            consumer: consumer.to_string(),
            active: true,
            grant_epoch: epoch,
            revoke_epoch: None,
            key_id: 0,
            expiry_tick: 0,
            last_rotate_epoch: None,
        };
        Self::push_receipt(
            &mut self.receipts,
            CapabilityLifecycleActionV1::Grant,
            &lease,
            epoch,
            0,
        );
        self.leases.push(lease);
        Ok(())
    }

    pub fn revoke(
        &mut self,
        provider: &str,
        consumer: &str,
        cap: &str,
    ) -> Result<(), CapabilityError> {
        let idx = self
            .leases
            .iter()
            .position(|l| {
                l.cap == cap && l.provider == provider && l.consumer == consumer && l.active
            })
            .ok_or_else(|| CapabilityError::LeaseNotFound {
                provider: provider.to_string(),
                consumer: consumer.to_string(),
                cap: cap.to_string(),
            })?;
        let epoch = self.bump_epoch();
        let lease = &mut self.leases[idx];
        lease.active = false;
        lease.revoke_epoch = Some(epoch);
        let receipt = Self::receipt_for(CapabilityLifecycleActionV1::Revoke, lease, epoch, 0);
        let _ = lease;
        self.receipts.push(receipt);
        self.trim_inactive_leases();
        Ok(())
    }

    pub fn rotate(
        &mut self,
        provider: &str,
        consumer: &str,
        cap: &str,
        key_id: u8,
        expiry_tick: u64,
    ) -> Result<(), CapabilityError> {
        let idx = self
            .leases
            .iter()
            .position(|l| {
                l.cap == cap && l.provider == provider && l.consumer == consumer && l.active
            })
            .ok_or_else(|| CapabilityError::LeaseNotFound {
                provider: provider.to_string(),
                consumer: consumer.to_string(),
                cap: cap.to_string(),
            })?;
        let epoch = self.bump_epoch();
        let lease = &mut self.leases[idx];
        lease.key_id = key_id;
        lease.expiry_tick = expiry_tick;
        lease.last_rotate_epoch = Some(epoch);
        let receipt = Self::receipt_for(CapabilityLifecycleActionV1::Rotate, lease, epoch, 0);
        let _ = lease;
        self.receipts.push(receipt);
        Ok(())
    }

    /// consumer が require する cap をすべて満たしているか。
    pub fn consumer_requirements_met(&self, consumer: &str) -> bool {
        let requires = self
            .nodes
            .iter()
            .find(|n| n.name == consumer)
            .map(|n| n.require.as_slice());
        let Some(reqs) = requires else {
            return false;
        };
        if reqs.is_empty() {
            return true;
        }
        reqs.iter().all(|cap| {
            self.leases
                .iter()
                .any(|l| l.consumer == consumer && l.cap == *cap && l.active)
        })
    }

    pub fn reconfigure(&mut self, topo: &Topology) -> CapabilityReconfigureStats {
        let nodes: Vec<NodeCaps> = topo
            .nodes()
            .iter()
            .map(|n| NodeCaps {
                name: n.name.clone(),
                provide: n.caps.provide.clone(),
                require: n.caps.require.clone(),
            })
            .collect();
        let mut stats = CapabilityReconfigureStats::default();
        let old_leases = core::mem::take(&mut self.leases);
        self.nodes = nodes;
        let epoch = self.bump_epoch();
        let mut seen = alloc::collections::BTreeSet::new();
        for mut lease in old_leases {
            if !lease.active {
                // keep inactive leases as audit trail
                self.leases.push(lease);
                continue;
            }
            let provider_caps = self.nodes.iter().find(|n| n.name == lease.provider);
            let consumer_caps = self.nodes.iter().find(|n| n.name == lease.consumer);
            let Some(provider_caps) = provider_caps else {
                lease.active = false;
                lease.revoke_epoch = Some(epoch);
                stats.dropped_leases = stats.dropped_leases.saturating_add(1);
                stats.revoked_leases.push(lease.clone());
                Self::push_receipt(
                    &mut self.receipts,
                    CapabilityLifecycleActionV1::Revoke,
                    &lease,
                    epoch,
                    CAPABILITY_RECEIPT_FLAG_BULK,
                );
                self.leases.push(lease);
                continue;
            };
            let Some(consumer_caps) = consumer_caps else {
                lease.active = false;
                lease.revoke_epoch = Some(epoch);
                stats.dropped_leases = stats.dropped_leases.saturating_add(1);
                stats.revoked_leases.push(lease.clone());
                Self::push_receipt(
                    &mut self.receipts,
                    CapabilityLifecycleActionV1::Revoke,
                    &lease,
                    epoch,
                    CAPABILITY_RECEIPT_FLAG_BULK,
                );
                self.leases.push(lease);
                continue;
            };
            if !provider_caps.provide.iter().any(|c| c == &lease.cap) {
                lease.active = false;
                lease.revoke_epoch = Some(epoch);
                stats.dropped_leases = stats.dropped_leases.saturating_add(1);
                stats.revoked_leases.push(lease.clone());
                Self::push_receipt(
                    &mut self.receipts,
                    CapabilityLifecycleActionV1::Revoke,
                    &lease,
                    epoch,
                    CAPABILITY_RECEIPT_FLAG_BULK,
                );
                self.leases.push(lease);
                continue;
            }
            if !consumer_caps.require.iter().any(|c| c == &lease.cap) {
                lease.active = false;
                lease.revoke_epoch = Some(epoch);
                stats.dropped_leases = stats.dropped_leases.saturating_add(1);
                stats.revoked_leases.push(lease.clone());
                Self::push_receipt(
                    &mut self.receipts,
                    CapabilityLifecycleActionV1::Revoke,
                    &lease,
                    epoch,
                    CAPABILITY_RECEIPT_FLAG_BULK,
                );
                self.leases.push(lease);
                continue;
            }
            let key = (
                lease.cap.clone(),
                lease.provider.clone(),
                lease.consumer.clone(),
            );
            if !seen.insert(key) {
                lease.active = false;
                lease.revoke_epoch = Some(epoch);
                stats.dropped_leases = stats.dropped_leases.saturating_add(1);
                stats.revoked_leases.push(lease.clone());
                Self::push_receipt(
                    &mut self.receipts,
                    CapabilityLifecycleActionV1::Revoke,
                    &lease,
                    epoch,
                    CAPABILITY_RECEIPT_FLAG_BULK,
                );
                self.leases.push(lease);
                continue;
            }
            stats.kept_leases = stats.kept_leases.saturating_add(1);
            self.leases.push(lease);
        }
        stats.trimmed_inactive_leases = self.trim_inactive_leases();
        stats
    }

    fn trim_inactive_leases(&mut self) -> usize {
        let max_inactive = self.retention.max_inactive;
        if max_inactive == 0 {
            return 0;
        }
        let inactive_count = self.leases.iter().filter(|lease| !lease.active).count();
        if inactive_count <= max_inactive {
            return 0;
        }
        let mut active = Vec::new();
        let mut inactive = Vec::new();
        for lease in self.leases.drain(..) {
            if lease.active {
                active.push(lease);
            } else {
                inactive.push(lease);
            }
        }
        inactive.sort_by_key(|lease| lease.revoke_epoch.unwrap_or(lease.grant_epoch));
        let drop_count = inactive.len().saturating_sub(max_inactive);
        if drop_count > 0 {
            inactive.drain(0..drop_count);
        }
        self.leases = active;
        self.leases.extend(inactive);
        drop_count
    }

    fn alloc_lease_id(&mut self) -> u32 {
        let lease_id = self.next_lease_id.max(1);
        self.next_lease_id = self.next_lease_id.wrapping_add(1).max(1);
        lease_id
    }

    fn push_receipt(
        receipts: &mut Vec<CapabilityReceipt>,
        action: CapabilityLifecycleActionV1,
        lease: &CapabilityLease,
        epoch: u64,
        extra_flags: u32,
    ) {
        receipts.push(Self::receipt_for(action, lease, epoch, extra_flags));
    }

    fn receipt_for(
        action: CapabilityLifecycleActionV1,
        lease: &CapabilityLease,
        epoch: u64,
        extra_flags: u32,
    ) -> CapabilityReceipt {
        let mut flags = extra_flags;
        if lease.active {
            flags |= CAPABILITY_RECEIPT_FLAG_ACTIVE;
        }
        CapabilityReceipt {
            header: CapabilityLifecycleReceiptV1 {
                version: CAPABILITY_LIFECYCLE_RECEIPT_VERSION_V1,
                action: action as u16,
                lease_id: lease.lease_id,
                flags,
                epoch,
                key_id: lease.key_id,
                reserved0: [0; 7],
                expiry_tick: lease.expiry_tick,
            },
            provider: lease.provider.clone(),
            consumer: lease.consumer.clone(),
            cap: lease.cap.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::sample_topology;

    #[test]
    fn grant_and_revoke_success() {
        let topo = sample_topology();
        let mut mgr = CapabilityManager::from_topology(&topo);
        assert_eq!(mgr.cap_epoch(), 0);
        mgr.grant("display.core", "display.interactive", "display.frame")
            .expect("grant ok");
        assert_eq!(mgr.leases.len(), 1);
        assert!(mgr.leases[0].active);
        assert_eq!(mgr.cap_epoch(), 1);
        assert_eq!(mgr.leases[0].lease_id, 1);
        assert_eq!(mgr.leases[0].grant_epoch, 1);
        assert!(mgr.leases[0].revoke_epoch.is_none());
        assert_eq!(mgr.leases[0].key_id, 0);
        assert_eq!(mgr.leases[0].expiry_tick, 0);
        assert_eq!(mgr.receipts().len(), 1);
        assert_eq!(
            mgr.receipts()[0].header.action,
            CapabilityLifecycleActionV1::Grant as u16
        );

        mgr.revoke("display.core", "display.interactive", "display.frame")
            .expect("revoke ok");
        assert!(!mgr.leases[0].active);
        assert_eq!(mgr.cap_epoch(), 2);
        assert_eq!(mgr.leases[0].revoke_epoch, Some(2));
        assert_eq!(mgr.receipts().len(), 2);
        assert_eq!(
            mgr.receipts()[1].header.action,
            CapabilityLifecycleActionV1::Revoke as u16
        );
    }

    #[test]
    fn duplicate_grant_is_rejected() {
        let topo = sample_topology();
        let mut mgr = CapabilityManager::from_topology(&topo);
        mgr.grant("display.core", "display.interactive", "display.frame")
            .expect("first grant ok");
        let err = mgr
            .grant("display.core", "display.interactive", "display.frame")
            .unwrap_err();
        assert!(matches!(
            err,
            CapabilityError::DuplicateGrant { provider, consumer, cap }
            if provider == "display.core"
                && consumer == "display.interactive"
                && cap == "display.frame"
        ));
    }

    #[test]
    fn provider_missing_capability() {
        let topo = sample_topology();
        let mut mgr = CapabilityManager::from_topology(&topo);
        let err = mgr
            .grant("display.interactive", "network", "storage.queue")
            .unwrap_err();
        assert!(matches!(
            err,
            CapabilityError::ProviderMissingCapability { provider, cap }
            if provider == "display.interactive" && cap == "storage.queue"
        ));
    }

    #[test]
    fn consumer_not_require_capability() {
        let topo = sample_topology();
        let mut mgr = CapabilityManager::from_topology(&topo);
        let err = mgr
            .grant("storage", "display.interactive", "storage.namespace")
            .unwrap_err();
        assert!(matches!(
            err,
            CapabilityError::ConsumerDoesNotRequire { consumer, cap }
            if consumer == "display.interactive" && cap == "storage.namespace"
        ));
    }

    #[test]
    fn revoke_missing_lease_fails() {
        let topo = sample_topology();
        let mut mgr = CapabilityManager::from_topology(&topo);
        let err = mgr
            .revoke("display.core", "display.interactive", "display.frame")
            .unwrap_err();
        assert!(matches!(
            err,
            CapabilityError::LeaseNotFound { provider, consumer, cap }
            if provider == "display.core"
                && consumer == "display.interactive"
                && cap == "display.frame"
        ));
    }

    #[test]
    fn deactivate_allows_regrant() {
        let topo = sample_topology();
        let mut mgr = CapabilityManager::from_topology(&topo);
        mgr.grant("display.core", "display.interactive", "display.frame")
            .expect("grant ok");
        assert_eq!(mgr.active_leases().count(), 1);
        mgr.deactivate_all();
        assert!(mgr.active_leases().next().is_none());
        // grant again after deactivate should succeed
        mgr.grant("display.core", "display.interactive", "display.frame")
            .expect("grant after deactivate ok");
        assert_eq!(mgr.active_leases().count(), 1);
    }

    #[test]
    fn consumer_requirements_met_checks_active_leases() {
        let topo = sample_topology();
        let mut mgr = CapabilityManager::from_topology(&topo);
        assert!(!mgr.consumer_requirements_met("display.interactive"));
        mgr.grant("display.core", "display.interactive", "display.frame")
            .expect("grant ok");
        assert!(mgr.consumer_requirements_met("display.interactive"));
        mgr.revoke("display.core", "display.interactive", "display.frame")
            .expect("revoke ok");
        assert!(!mgr.consumer_requirements_met("display.interactive"));
    }
}
