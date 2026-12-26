//! Read Root's immutable completion only after its stage-8 publication. Relay
//! the unmodified record on the observer page already granted to Diagnostics.
use abi::{capability::CapToken, proof::Digest256};
use libos_common::{
    cap::Perm, input_bootstrap_export as bootstrap, root_graphics_observation as wire,
};

pub(super) struct Relay {
    generation: u64,
    identity: Digest256,
    target: Option<CapToken>,
}

impl Relay {
    pub(super) fn new(generation: u64, identity: Digest256, target: Option<CapToken>) -> Self {
        Self {
            generation,
            identity,
            target,
        }
    }

    pub(super) fn observe(&mut self) {
        if self.target.is_none() {
            return;
        }
        // Both source pages were mapped read-only by this receiver's start.
        let Some(record) = (unsafe { wire::read(bootstrap::RECEIVER_IO_BASE) }) else {
            return;
        };
        let Some(witness) = (unsafe { bootstrap::read_mailbox_witness(bootstrap::MAILBOX_BASE) })
        else {
            return;
        };
        let Some(cap) = self.target.take() else {
            return;
        };
        if witness.stage != 8
            || witness.status != 0
            || witness.export_generation != self.generation
            || witness.export_identity != self.identity
            || record.generation != self.generation
            || record.identity != self.identity
            || record.nonce != witness.nonce
            || record.backend_incarnation != witness.backend
            || witness.cohort_members[2].endpoint != record.endpoint
            || record.activation_commit_digest != witness.activation_commit_digest
            || witness.normal_dma_digest.is_zero()
        {
            return;
        }
        // Other profiles have their own target-page writer and never construct this relay.
        let page = libos_common::input_target_window::BASE + 4096;
        if kagiroi_compat_rt::exo_page_map_rootless(&cap, page, Perm::R | Perm::W).is_ok() {
            // This process is the sole writer; the process retains the page for its run.
            unsafe { wire::publish(page, record) };
        }
    }
}
