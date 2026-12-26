use crate::channel::{AttachedChannel, ChannelRegion, QueueAttachBlockReasonV1};
use crate::{QueueAttachOutcome, StorageOs, VIRTIO_BLK_DEVICE_IDS, log_runtime_failure};
use alloc::format;
use alloc::vec::Vec;
use core::fmt::Write;
use heapless::String;
use libos_common::bootinfo::{BootInfo, bootinfo_base};
use libos_common::cap::Capability;
use libos_common::resid::ResId;
use libos_common::{Error, Result};

fn teardown_runtime_set_exact(
    runtimes: &mut Vec<crate::virtio_device::VirtioRuntime>,
) -> Result<()> {
    let mut first_error = None;
    runtimes.retain_mut(|runtime| match runtime.teardown() {
        Ok(()) => false,
        Err(error) => {
            if first_error.is_none() {
                first_error = Some(error);
            }
            true
        }
    });
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

impl StorageOs {
    pub(crate) fn collect_resources(&mut self) -> Result<()> {
        crate::log_str("[STORAGEOS][TRACE] collect_resources begin");
        let bootinfo_ptr =
            unsafe { BootInfo::from_ptr(bootinfo_base() as *const u8) }.ok_or(Error::NotFound)?;
        let caps = unsafe { bootinfo_ptr.cap_array() };
        let header = unsafe { bootinfo_ptr.virtio_header() };
        let mut msg: String<112> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] bootinfo virtio devs={} cfgs={} caps={} cap_count={}",
            header.device_count,
            header.config_count,
            caps.len(),
            bootinfo_ptr.cap_count()
        );
        crate::log_str(msg.as_str());
        let snapshot_dev_len = self.virtio.devices.len();
        let snapshot_cfg_len = self.virtio.configs.len();
        let mut snap_msg: String<96> = String::new();
        let _ = write!(
            snap_msg,
            "[STORAGEOS] virtio snapshot devices={} configs={}",
            snapshot_dev_len, snapshot_cfg_len
        );
        crate::log_str(snap_msg.as_str());
        for (idx, dev) in self.virtio.devices.iter().enumerate() {
            let mut dev_msg: String<128> = String::new();
            let _ = write!(
                dev_msg,
                "[STORAGEOS] virtio device idx={} did=0x{:04x} vid=0x{:04x} cfg_base={} cfg_count={}",
                idx, dev.device_id, dev.vendor_id, dev.config_index_base, dev.config_count
            );
            crate::log_str(dev_msg.as_str());
        }
        for (idx, cfg) in self.virtio.configs.iter().enumerate() {
            let mut cfg_msg: String<128> = String::new();
            let _ = write!(
                cfg_msg,
                "[STORAGEOS] virtio cfg idx={} bar={} offset=0x{:x} length=0x{:x}",
                idx, cfg.bar, cfg.offset, cfg.length
            );
            crate::log_str(cfg_msg.as_str());
        }
        self.log_cap_snapshot();
        // Device discovery consumes MMIO/IRQ/PIO resources only. DMA page
        // authority is leased separately by the StorageOS runtime.
        let caps_for_devices: Vec<Capability> = caps
            .iter()
            .copied()
            .filter(|cap| ResId(cap.res_id).ty() != 0x0)
            .collect();
        let resources = crate::storage_core::resources::collect_device_resources(
            &self.virtio.devices,
            &self.virtio.configs,
            &caps_for_devices,
        );
        self.devices = resources;
        let mut type_logged = [false; 16];
        for (idx, cap) in caps.iter().enumerate() {
            let res = ResId(cap.res_id);
            let ty = res.ty() as usize;
            if ty < type_logged.len() && !type_logged[ty] {
                type_logged[ty] = true;
                let rights = cap.rights;
                let mut msg: heapless::String<112> = heapless::String::new();
                let _ = core::fmt::write(
                    &mut msg,
                    format_args!(
                        "[STORAGEOS] boot cap ty=0x{:x} idx={} payload=0x{:x} rights=0x{:x}",
                        ty,
                        idx,
                        res.payload(),
                        rights
                    ),
                );
                crate::log_str(msg.as_str());
            }
        }
        let mut device_msg: String<112> = String::new();
        let dma_ready = self
            .devices
            .iter()
            .filter(|dev| !dev.dma_caps.is_empty())
            .count();
        let _ = write!(
            device_msg,
            "[STORAGEOS] collected devices={} dma_ready={}",
            self.devices.len(),
            dma_ready
        );
        crate::log_str(device_msg.as_str());
        for (dev_idx, dev) in self.devices.iter().enumerate() {
            for (dma_idx, cap) in dev.dma_caps.iter().enumerate() {
                let res = ResId(cap.res_id);
                let rights = cap.rights;
                let mut msg: heapless::String<112> = heapless::String::new();
                let _ = core::fmt::write(
                    &mut msg,
                    format_args!(
                        "[STORAGEOS] dma cap dev={} idx={} res=0x{:08x} pfn=0x{:x} rights=0x{:x}",
                        dev_idx,
                        dma_idx,
                        res.0,
                        res.payload(),
                        rights
                    ),
                );
                crate::log_str(msg.as_str());
            }
        }
        crate::log_str("[STORAGEOS][TRACE] collect_resources before build_device_contexts");
        if let Some(ctx) =
            crate::virtio_device::VirtioBlkDeviceCtx::from_projected_bootinfo(bootinfo_ptr)?
        {
            if !self.devices.is_empty() {
                return Err(Error::PermissionDenied);
            }
            ctx.log_layout();
            self.virtio_contexts = alloc::vec![ctx];
        } else {
            self.build_device_contexts()?;
        }
        crate::log_str("[STORAGEOS][TRACE] collect_resources before initialise_virtio_runtimes");
        self.initialise_virtio_runtimes()?;
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if let Some(io) = self.virtio_runtimes.first_mut() {
            let record = unsafe { bootinfo_ptr.home_page_caps() };
            let (home_caps, store_caps) = abi::storage::store_pages::split_home_record(record);
            if !home_caps.is_empty() {
                match self.persistent_home.attach(home_caps, io) {
                    Ok(()) => crate::log_str("[STORAGEOS][HOME] page extent ready"),
                    Err(_) => crate::log_str("[STORAGEOS][HOME] no admitted page extent"),
                }
            }
            if let Some(store_caps) = store_caps {
                match self.store_window.attach(store_caps, io) {
                    Ok(()) => {
                        crate::log_str("[STORAGEOS][STORE_WINDOW] package store window ready")
                    }
                    Err(_) => crate::log_str("[STORAGEOS][STORE_WINDOW] window not admitted"),
                }
            }
        }
        crate::log_str("[STORAGEOS][AUTHORITY_SNAPSHOT] event=restore_after_runtime_init_begin");
        self.restore_authority_snapshot_from_device_best_effort();
        #[cfg(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "reader-restart",
            debug_assertions
        ))]
        if !self.snapshot_state.quarantined
            && let Some(images) = crate::resident::initial_images()
            && let Some(io) = self.virtio_runtimes.first_mut()
        {
            // Failure leaves a fresh primary in place. The disk is never
            // repaired, consumed or overwritten during this verification.
            let _ = self.reader.restore_selection(io, &self.file_table, images);
        }
        crate::log_str("[STORAGEOS][AUTHORITY_SNAPSHOT] event=restore_after_runtime_init_end");
        crate::log_str("[STORAGEOS][TRACE] collect_resources end");
        Ok(())
    }

    pub(crate) fn build_device_contexts(&mut self) -> Result<()> {
        let msg = format!(
            "[STORAGEOS][TRACE] build_device_contexts begin devices={}",
            self.devices.len()
        );
        crate::log_str(msg.as_str());
        let mut contexts = Vec::new();
        for dev in &self.devices {
            if !VIRTIO_BLK_DEVICE_IDS.contains(&dev.device.device_id) {
                let mut msg: heapless::String<96> = heapless::String::new();
                let _ = core::fmt::write(
                    &mut msg,
                    format_args!(
                        "[STORAGEOS] skip virtio did=0x{:04x} (non-block device)",
                        dev.device.device_id
                    ),
                );
                crate::log_str(msg.as_str());
                continue;
            }
            match crate::virtio_device::VirtioBlkDeviceCtx::from_resources(dev) {
                Ok(ctx) => {
                    ctx.log_layout();
                    contexts.push(ctx);
                }
                Err(err) => {
                    let mut msg: heapless::String<96> = heapless::String::new();
                    let _ = core::fmt::write(
                        &mut msg,
                        format_args!(
                            "[STORAGEOS] failed to build virtio context did=0x{:04x} err={:?}",
                            dev.device.device_id, err
                        ),
                    );
                    crate::log_str(msg.as_str());
                }
            }
        }
        let msg = format!(
            "[STORAGEOS][TRACE] build_device_contexts end contexts={}",
            contexts.len()
        );
        crate::log_str(msg.as_str());
        self.virtio_contexts = contexts;
        Ok(())
    }

    pub(crate) fn initialise_virtio_runtimes(&mut self) -> Result<()> {
        let msg = format!(
            "[STORAGEOS][TRACE] initialise_virtio_runtimes begin contexts={}",
            self.virtio_contexts.len()
        );
        crate::log_str(msg.as_str());
        let mut previous = core::mem::take(&mut self.virtio_runtimes);
        if let Err(error) = teardown_runtime_set_exact(&mut previous) {
            // Only runtimes whose close transition failed remain in `previous`;
            // preserving them retains the sole region-id authority for retry.
            self.virtio_runtimes = previous;
            return Err(error);
        }
        let mut next_runtimes: Vec<crate::virtio_device::VirtioRuntime> = Vec::new();
        if self.virtio_contexts.is_empty() {
            crate::log_str("[STORAGEOS][TRACE] initialise_virtio_runtimes no contexts");
            return Ok(());
        }
        let bootinfo_ptr = unsafe { BootInfo::from_ptr(bootinfo_base() as *const u8) };
        let bootinfo = match bootinfo_ptr {
            Some(ptr) => ptr,
            None => {
                crate::log_str("[STORAGEOS] runtime init failed: BootInfo missing");
                return Err(Error::NotFound);
            }
        };
        let caps = unsafe { bootinfo.cap_array() };

        for ctx in &self.virtio_contexts {
            let msg = format!(
                "[STORAGEOS][TRACE] runtime init begin did=0x{:04x}",
                ctx.device_id
            );
            crate::log_str(msg.as_str());
            match ctx.initialise_runtime(caps) {
                Ok(runtime) => {
                    crate::log_str(
                        "[STORAGEOS][RUNTIME] event=constructor_committed self_test_state=not_executed acceptance_eligible=false",
                    );
                    next_runtimes.push(runtime);
                    let msg = format!(
                        "[STORAGEOS][TRACE] runtime init ok did=0x{:04x}",
                        ctx.device_id
                    );
                    crate::log_str(msg.as_str());
                }
                Err(err) => {
                    log_runtime_failure(ctx.device_id, err);
                    let msg = format!(
                        "[STORAGEOS][TRACE] runtime init err did=0x{:04x} err={:?}",
                        ctx.device_id, err
                    );
                    crate::log_str(msg.as_str());
                    let cleanup_error = teardown_runtime_set_exact(&mut next_runtimes).err();
                    // A failed close retains its runtime and region-id authority;
                    // no partial or previous set is promoted to a successful init.
                    self.virtio_runtimes = next_runtimes;
                    return Err(cleanup_error.unwrap_or(err));
                }
            }
        }
        self.virtio_runtimes = next_runtimes;
        crate::log_str("[STORAGEOS][TRACE] initialise_virtio_runtimes end");
        Ok(())
    }

    /// Attach `storage.request_channel.v1` from the exact BootInfo projection.
    /// Any missing or malformed input leaves the channel unattached with a
    /// typed reason; there is no retry, repair or legacy queue fallback.
    pub(crate) fn attach_request_channel(&mut self) -> QueueAttachOutcome {
        if self.channel.is_some() {
            return QueueAttachOutcome::Attached;
        }
        let Some(bootinfo) = (unsafe { BootInfo::from_ptr(bootinfo_base() as *const u8) }) else {
            return QueueAttachOutcome::NotMapped(QueueAttachBlockReasonV1::RangeAbsent);
        };
        let caps = unsafe { bootinfo.storage_caps() };
        let pages = match crate::channel::validate_channel_caps(caps) {
            Ok(pages) => pages,
            Err(reason) => return QueueAttachOutcome::NotMapped(reason),
        };
        let Some(base) = crate::arch::REQUEST_CHANNEL_UVA_BASE else {
            return QueueAttachOutcome::NotMapped(QueueAttachBlockReasonV1::RangeAbsent);
        };
        if host_map_channel(caps, base).is_err() {
            return QueueAttachOutcome::NotMapped(QueueAttachBlockReasonV1::MapFailed);
        }
        // The projected range was validated and every page mapped above.
        let region = unsafe { ChannelRegion::from_raw(base as *mut u8) };
        // The primary namespace uses the first runtime (check_pkg_store_request).
        // A missing size must not prevent attaching the channel.
        #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
        let primary_sectors = self
            .virtio_runtimes
            .first()
            .and_then(|io| io.capacity_sectors().ok());
        #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
        let primary_sectors = None;
        match AttachedChannel::attach(region, pages, base as u64, primary_sectors) {
            Ok((channel, recovered)) => {
                let receipt = *channel.receipt();
                if !receipt.verify() {
                    channel.detach();
                    return QueueAttachOutcome::NotMapped(QueueAttachBlockReasonV1::HeaderInvalid);
                }
                for slot in &recovered {
                    // Work accepted by a previous incarnation is never replayed
                    // without journal precondition evidence.
                    let replay = crate::storage_core::recovery::fail_closed_replay_receipt(
                        Some((slot.namespace_id, slot.seq, slot.user_token)),
                        abi::storage::STORAGE_REPLAY_STATUS_REJECTED_MISSING_PRECONDITION,
                    );
                    crate::storage_core::journal::log_recovery(
                        "recovery_fail_closed",
                        slot.namespace_id,
                        slot.seq,
                        slot.user_token,
                        "previous_incarnation_inflight",
                    );
                    serial_println!(
                        "[STORAGEOS][CHANNEL] event=recovered_fail_closed seq={} replay_status={} evidence={:02x}{:02x}{:02x}{:02x} acceptance_eligible=false",
                        slot.seq,
                        replay.status,
                        replay.evidence_digest[0],
                        replay.evidence_digest[1],
                        replay.evidence_digest[2],
                        replay.evidence_digest[3]
                    );
                }
                serial_println!(
                    "[STORAGEOS][CHANNEL] event=attached generation={} reattached={} recovered_slots={} receipt_digest={:02x}{:02x}{:02x}{:02x} acceptance_eligible=false",
                    receipt.generation,
                    receipt.reattached,
                    receipt.recovered_slots,
                    receipt.digest[0],
                    receipt.digest[1],
                    receipt.digest[2],
                    receipt.digest[3]
                );
                crate::channel::STOP_ANSWER.attached(&channel);
                self.channel = Some(channel);
                QueueAttachOutcome::Attached
            }
            Err(reason) => QueueAttachOutcome::NotMapped(reason),
        }
    }

    pub(crate) fn record_attach_outcome(&mut self, outcome: QueueAttachOutcome) {
        if self.last_attach_outcome == Some(outcome) {
            return;
        }
        self.last_attach_outcome = Some(outcome);
        if let QueueAttachOutcome::NotMapped(reason) = outcome {
            serial_println!(
                "[STORAGEOS][BLOCKED] blocking_reason={} acceptance_eligible=false",
                reason.label()
            );
        }
    }
}

#[cfg(not(test))]
fn host_map_channel(caps: &[Capability], uva: usize) -> Result<()> {
    use libos_common::cap::Perm;
    kagiroi_compat_rt::map_caps_slice(caps, uva, Perm::R | Perm::W)
}

#[cfg(test)]
fn host_map_channel(_caps: &[Capability], _uva: usize) -> Result<()> {
    Err(Error::PermissionDenied)
}
