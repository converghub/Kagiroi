use crate::StorageOs;
use crate::storage_core::completion::{CompletionReason, CompletionStatus};
use crate::storage_core::file_store::{self, FileStoreError};
use crate::storage_core::request::{FileOp, StorageRequest};
use crate::storage_core::{authority, evidence, journal, swap};
use abi::storage::file_record::{
    AUTHORITY_SNAPSHOT_START_LBA, FILE_DATA_BLOCKS, FILE_DATA_START_LBA,
};
use abi::storage::{
    STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE, STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
    STORAGE_COMMIT_WITNESS_VERSION_V1, STORAGE_COMPLETION_STATUS_OK,
    STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION, STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT,
    STORAGE_JOURNAL_RECORD_COMMIT_WITNESS, STORAGE_JOURNAL_RECORD_CORRUPTION_REPORT,
    STORAGE_JOURNAL_RECORD_DEVICE_COMPLETE, STORAGE_JOURNAL_RECORD_DEVICE_SUBMIT,
    STORAGE_JOURNAL_RECORD_FLUSH_REQUESTED, STORAGE_JOURNAL_RECORD_FLUSH_SEALED,
    STORAGE_JOURNAL_RECORD_NAMESPACE_DESCRIPTOR, STORAGE_JOURNAL_RECORD_WRITE_INTENT,
    StorageCommitWitnessV1,
};
use alloc::vec::Vec;
use core::fmt::Write;
use heapless::String;
use libos_common::{Error, Result};

/// The persistent namespace served by the first virtio-blk runtime. Without a
/// runtime it is reported as `device_unavailable` instead of an authority
/// rejection, so a missing device is never confused with a policy decision.
pub const PRIMARY_PERSISTENT_NAMESPACE_ID: u32 =
    abi::storage_channel::STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1;

/// The most journal records one write or flush can append: descriptor,
/// decision, intent, submit, completion, witness, receipt and quarantine mark.
const JOURNAL_RECORDS_PER_REQUEST: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageBackendRoute {
    Swap,
    Runtime { index: usize },
}

/// The two snapshot planes and the file data that follows them belong to
/// StorageOS on the primary disk. Only its internal block I/O uses that range.
fn request_fits_namespace_layout(work: &StorageRequest) -> bool {
    use abi::storage::StorageOpcode::{Read, Write};
    let primary = work.namespace_id == PRIMARY_PERSISTENT_NAMESPACE_ID;
    match (work.file, work.opcode) {
        (Some(_), _) => primary,
        (None, Read | Write) if primary => {
            work.block_count != 0
                && work
                    .lba
                    .checked_add(u64::from(work.block_count))
                    .is_some_and(|end| {
                        end <= AUTHORITY_SNAPSHOT_START_LBA
                            || work.lba >= FILE_DATA_START_LBA + FILE_DATA_BLOCKS
                    })
        }
        _ => true,
    }
}

impl StorageOs {
    fn resolve_backend(
        &self,
        namespace_id: u32,
    ) -> core::result::Result<StorageBackendRoute, CompletionStatus> {
        if namespace_id == swap::namespace_id() {
            return Ok(StorageBackendRoute::Swap);
        }
        if self.virtio_runtimes.is_empty() {
            let mut msg: String<192> = String::new();
            let _ = write!(
                msg,
                "[STORAGEOS] resolve_backend unavailable ns={} runtimes=0 contexts={} devices={} snapshot(devs={},cfgs={})",
                namespace_id,
                self.virtio_contexts.len(),
                self.devices.len(),
                self.virtio.devices.len(),
                self.virtio.configs.len()
            );
            crate::log_str(msg.as_str());
            return Err(CompletionStatus::typed(
                Error::NotFound,
                CompletionReason::BackendNotFound,
            ));
        }
        let idx = namespace_id as usize;
        if idx < self.virtio_runtimes.len() {
            return Ok(StorageBackendRoute::Runtime { index: idx });
        }
        let mut msg: String<120> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] namespace {} rejected: unknown primary namespace (runtimes={})",
            namespace_id,
            self.virtio_runtimes.len()
        );
        crate::log_str(msg.as_str());
        Err(CompletionStatus::typed(
            Error::NotFound,
            CompletionReason::BackendNotFound,
        ))
    }

    /// Dispatch one bounce-copied channel request. Returns read data for
    /// read/identify and an empty buffer otherwise.
    pub(crate) fn dispatch_request(
        &mut self,
        work: &StorageRequest,
    ) -> core::result::Result<Vec<u8>, CompletionStatus> {
        if !request_fits_namespace_layout(work) {
            return Err(CompletionStatus::typed(
                Error::InvalidArgument,
                CompletionReason::ChannelRequestInvalid,
            ));
        }
        if work.namespace_id == PRIMARY_PERSISTENT_NAMESPACE_ID && self.virtio_runtimes.is_empty() {
            // No block runtime exists, so no persistent namespace is served.
            // This is a typed device-unavailable completion, never a save.
            log_device_unavailable(work);
            return Err(CompletionStatus::typed(
                Error::NotFound,
                CompletionReason::DeviceUnavailable,
            ));
        }
        // The package store image on the desktop disk has one writer: these
        // rules, before anything is journalled or reaches the device.
        #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
        let pkg_store_update = self.check_pkg_store_request(work)?;
        let descriptor = match authority::descriptor_for_namespace(
            work.namespace_id,
            self.virtio_runtimes.len(),
        ) {
            Ok(descriptor) => descriptor,
            Err(err) => {
                self.reserve_journal(work.namespace_id, 0)?;
                let decision = authority::reject_unknown_namespace_decision(
                    work.namespace_id,
                    work.opcode,
                    work.seq_no,
                    work.user_token,
                );
                self.authority_journal.append(
                    work.namespace_id,
                    0,
                    STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
                    work.seq_no,
                    work.user_token,
                    authority::digest_authority_decision(&decision),
                );
                self.persist_authority_snapshot_to_device_best_effort(work.namespace_id);
                log_authority_reject(work, err);
                return Err(authority_completion_status(err));
            }
        };
        let decision =
            authority::authorize_request(&descriptor, work.opcode, work.seq_no, work.user_token)
                .map_err(|err| {
                    log_authority_reject(work, err);
                    authority_completion_status(err)
                })?;
        if let Some(file_op) = work.file {
            if matches!(
                file_op,
                FileOp::ReaderControl | FileOp::ReaderModule | FileOp::ReaderSelection
            ) {
                use abi::storage::StorageOpcode;
                // Both volatile and durable changes require write authority
                // for the operation and read authority for its comparison.
                if work.opcode != StorageOpcode::Write || self.snapshot_state.quarantined {
                    return Err(CompletionStatus::typed(
                        Error::InvalidArgument,
                        CompletionReason::ChannelRequestInvalid,
                    ));
                }
                authority::authorize_request(
                    &descriptor,
                    StorageOpcode::Read,
                    work.seq_no,
                    work.user_token,
                )
                .map_err(authority_completion_status)?;
            }
            // Named-file effects carry their own journal record and snapshot
            // commit; the block write grammar below does not apply.
            return self.dispatch_file_request(work, file_op, descriptor.journal_epoch);
        }
        let decision_digest = authority::digest_authority_decision(&decision);
        let journal_success_decision = should_journal_successful_authority_decision(work.opcode);
        if journal_success_decision {
            // Before the first record: a mutation that cannot be journalled to
            // its end must not reach the device.
            self.reserve_journal(work.namespace_id, descriptor.journal_epoch)?;
            self.authority_journal.append(
                work.namespace_id,
                descriptor.journal_epoch,
                STORAGE_JOURNAL_RECORD_NAMESPACE_DESCRIPTOR,
                work.seq_no,
                work.user_token,
                authority::digest_namespace_descriptor(&descriptor),
            );
            self.authority_journal.append(
                work.namespace_id,
                descriptor.journal_epoch,
                STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
                work.seq_no,
                work.user_token,
                decision_digest,
            );
        }

        let write_payload = if matches!(work.opcode, abi::storage::StorageOpcode::Write) {
            let payload = self.capture_write_payload_evidence(work)?;
            self.authority_journal.append(
                work.namespace_id,
                descriptor.journal_epoch,
                STORAGE_JOURNAL_RECORD_WRITE_INTENT,
                work.seq_no,
                work.user_token,
                payload.digest,
            );
            Some(payload)
        } else {
            None
        };
        if matches!(work.opcode, abi::storage::StorageOpcode::Flush) {
            self.authority_journal.append(
                work.namespace_id,
                descriptor.journal_epoch,
                STORAGE_JOURNAL_RECORD_FLUSH_REQUESTED,
                work.seq_no,
                work.user_token,
                decision_digest,
            );
        }

        let route = match self.resolve_backend(work.namespace_id) {
            Ok(route) => route,
            Err(status) => {
                self.persist_authority_snapshot_to_device_best_effort(work.namespace_id);
                return Err(status);
            }
        };
        if let Some(payload) = write_payload {
            self.record_write_device_submit(work, descriptor.journal_epoch, payload);
        }
        let dispatch_result = match route {
            StorageBackendRoute::Swap => {
                journal::log_backend_route(
                    "backend_route",
                    work.namespace_id,
                    work.seq_no,
                    work.user_token,
                    "swap",
                );
                self.swap_store
                    .handle_request(work)
                    .map_err(backend_completion_status)
            }
            StorageBackendRoute::Runtime { index } => {
                let runtime = self.virtio_runtimes.get_mut(index).ok_or_else(|| {
                    CompletionStatus::typed(Error::NotFound, CompletionReason::BackendNotFound)
                })?;
                Self::process_request(runtime, work).map_err(backend_completion_status)
            }
        };

        let data = match dispatch_result {
            Ok(data) => data,
            Err(status) => {
                self.persist_authority_snapshot_to_device_best_effort(work.namespace_id);
                return Err(status);
            }
        };

        if let Some(payload) = write_payload {
            if let Err(status) = self.record_write_commit_or_quarantine_with_reason(
                work,
                descriptor.journal_epoch,
                payload,
            ) {
                self.persist_authority_snapshot_to_device_best_effort(work.namespace_id);
                return Err(status);
            }
        }
        if matches!(work.opcode, abi::storage::StorageOpcode::Flush) {
            if let Err(err) = self.record_flush_seal(work, descriptor.journal_epoch) {
                self.persist_authority_snapshot_to_device_best_effort(work.namespace_id);
                return Err(backend_completion_status(err));
            }
        }
        if journal_success_decision {
            self.persist_authority_snapshot_to_device_best_effort(work.namespace_id);
        }
        #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
        if self.pkg_store.committed(pkg_store_update) {
            self.store_window.switched();
        }
        Ok(data)
    }

    /// Block reads and writes of the primary namespace: on the device at all,
    /// and within the package store image's writer rules (`pkg_store_writer`).
    /// A range past the end is refused here, because a device that answers it
    /// with an error is taken out of service (`expected_used_len_for_status`).
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    fn check_pkg_store_request(
        &mut self,
        work: &StorageRequest,
    ) -> core::result::Result<
        Option<crate::storage_core::pkg_store_writer::SlotUpdate>,
        CompletionStatus,
    > {
        use abi::storage::StorageOpcode::{Read, Write};
        if work.file.is_some() || work.namespace_id != PRIMARY_PERSISTENT_NAMESPACE_ID {
            return Ok(None);
        }
        let Some(io) = self.virtio_runtimes.first_mut() else {
            return Ok(None);
        };
        if matches!(work.opcode, Read | Write)
            && !super::block_io::on_device(io, work.lba, work.block_count)
        {
            return Err(CompletionStatus::typed(
                Error::InvalidArgument,
                CompletionReason::ChannelRequestInvalid,
            ));
        }
        match work.opcode {
            Read => {
                self.pkg_store.observe_read(io, work.lba, work.block_count);
                Ok(None)
            }
            Write => self
                .pkg_store
                .check_write(io, work.lba, work.block_count, &work.payload)
                .map_err(|why| {
                    let mut msg: String<192> = String::new();
                    let _ = write!(
                        msg,
                        "[STORAGEOS][PKG_STORE] write refused lba={} blocks={} why={}",
                        work.lba, work.block_count, why
                    );
                    crate::log_str(msg.as_str());
                    CompletionStatus::typed(
                        Error::PermissionDenied,
                        CompletionReason::ChannelRequestInvalid,
                    )
                }),
            _ => Ok(None),
        }
    }

    fn reserve_journal(
        &mut self,
        namespace_id: u32,
        journal_epoch: u64,
    ) -> core::result::Result<(), CompletionStatus> {
        self.authority_journal
            .try_reserve(namespace_id, journal_epoch, JOURNAL_RECORDS_PER_REQUEST)
            .map_err(|_| OUT_OF_MEMORY)
    }

    fn capture_write_payload_evidence(
        &self,
        work: &StorageRequest,
    ) -> Result<abi::storage::StorageEvidenceObjectV1> {
        let expected_bytes = (work.block_count as usize).saturating_mul(crate::STORAGE_BLOCK_BYTES);
        if expected_bytes == 0 || work.payload.len() != expected_bytes {
            return Err(Error::InvalidArgument);
        }
        Ok(evidence::build_payload_evidence(
            work.namespace_id,
            work.seq_no,
            work.user_token,
            &work.payload,
        ))
    }

    fn record_write_device_submit(
        &mut self,
        work: &StorageRequest,
        journal_epoch: u64,
        payload: abi::storage::StorageEvidenceObjectV1,
    ) -> abi::storage::StorageJournalRecordV1 {
        self.authority_journal.append(
            work.namespace_id,
            journal_epoch,
            STORAGE_JOURNAL_RECORD_DEVICE_SUBMIT,
            work.seq_no,
            work.user_token,
            payload.digest,
        )
    }

    fn record_write_commit(
        &mut self,
        work: &StorageRequest,
        journal_epoch: u64,
        payload: abi::storage::StorageEvidenceObjectV1,
    ) -> Result<()> {
        self.last_commit_witness = None;
        self.last_commit_receipt = None;
        let device_record = self.authority_journal.append(
            work.namespace_id,
            journal_epoch,
            STORAGE_JOURNAL_RECORD_DEVICE_COMPLETE,
            work.seq_no,
            work.user_token,
            payload.digest,
        );
        let journal_evidence = evidence::build_journal_evidence(
            work.namespace_id,
            work.seq_no + 1,
            work.user_token,
            &device_record,
        );
        let evidence_objects = [payload, journal_evidence];
        let precondition = evidence::build_recoverability_precondition(
            work.namespace_id,
            work.seq_no + 1,
            0,
            0,
            &evidence_objects,
        )
        .map_err(|_| Error::IOError)?;
        let witness = StorageCommitWitnessV1 {
            version: STORAGE_COMMIT_WITNESS_VERSION_V1,
            flags: STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE
                | STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
            namespace_id: work.namespace_id,
            opcode: work.opcode as u32,
            seq_no: work.seq_no,
            token: work.user_token,
            lba: work.lba,
            block_count: work.block_count,
            evidence_count: evidence_objects.len() as u32,
            precondition_digest: evidence::digest_precondition(&precondition),
            payload_digest: payload.digest,
        };
        evidence::validate_storage_commit_witness(&witness, &precondition, &evidence_objects)
            .map_err(|_| Error::IOError)?;
        let receipt =
            evidence::build_commit_receipt(&witness, STORAGE_COMPLETION_STATUS_OK, payload.digest);
        evidence::validate_commit_receipt(&receipt, &witness).map_err(|_| Error::IOError)?;
        self.last_commit_witness = Some(witness);
        self.last_commit_receipt = Some(receipt);
        self.authority_journal.append(
            work.namespace_id,
            journal_epoch,
            STORAGE_JOURNAL_RECORD_COMMIT_WITNESS,
            work.seq_no,
            work.user_token,
            evidence::digest_witness(&witness),
        );
        self.authority_journal.append(
            work.namespace_id,
            journal_epoch,
            STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT,
            work.seq_no,
            work.user_token,
            evidence::digest_commit_receipt(&receipt),
        );
        journal::log_backend_route(
            "commit_receipt",
            work.namespace_id,
            work.seq_no,
            work.user_token,
            "digest_bound",
        );
        Ok(())
    }

    #[cfg(test)]
    fn record_write_commit_or_quarantine(
        &mut self,
        work: &StorageRequest,
        journal_epoch: u64,
        payload: abi::storage::StorageEvidenceObjectV1,
    ) -> Result<()> {
        self.record_write_commit_or_quarantine_with_reason(work, journal_epoch, payload)
            .map_err(|status| status.error().unwrap_or(Error::IOError))
    }

    fn record_write_commit_or_quarantine_with_reason(
        &mut self,
        work: &StorageRequest,
        journal_epoch: u64,
        payload: abi::storage::StorageEvidenceObjectV1,
    ) -> core::result::Result<(), CompletionStatus> {
        match self.record_write_commit(work, journal_epoch, payload) {
            Ok(()) => Ok(()),
            Err(err) => {
                self.record_write_quarantine_marker(work, journal_epoch, payload, err);
                Err(CompletionStatus::typed(
                    err,
                    CompletionReason::CorruptionQuarantineRequired,
                ))
            }
        }
    }

    fn record_write_quarantine_marker(
        &mut self,
        work: &StorageRequest,
        journal_epoch: u64,
        payload: abi::storage::StorageEvidenceObjectV1,
        err: Error,
    ) -> abi::storage::StorageCorruptionReportV1 {
        let report = evidence::build_uncommitted_device_mutation_report(
            work.namespace_id,
            journal_epoch,
            work.seq_no,
            work.user_token,
            payload.digest,
        );
        let report_digest = evidence::digest_corruption_report(&report);
        self.authority_journal.append(
            work.namespace_id,
            journal_epoch,
            STORAGE_JOURNAL_RECORD_CORRUPTION_REPORT,
            work.seq_no,
            work.user_token,
            report_digest,
        );
        self.last_write_quarantine_report = Some(report);

        let mut msg: String<192> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] write quarantine ns={} seq={} token=0x{:x} epoch={} err={:?} completion_reason={} completion_reason_code={} recovery_required=true",
            work.namespace_id,
            work.seq_no,
            work.user_token,
            journal_epoch,
            err,
            CompletionReason::CorruptionQuarantineRequired.label(),
            CompletionReason::CorruptionQuarantineRequired.code()
        );
        crate::log_str(msg.as_str());
        journal::log_backend_route(
            "write_quarantine",
            work.namespace_id,
            work.seq_no,
            work.user_token,
            "recovery_required",
        );
        self.last_commit_witness = None;
        self.last_commit_receipt = None;
        report
    }

    fn record_flush_seal(&mut self, work: &StorageRequest, journal_epoch: u64) -> Result<()> {
        let seal = self
            .authority_journal
            .seal_flush(work.namespace_id, journal_epoch, work.seq_no)
            .map_err(|_| Error::IOError)?;
        self.authority_journal.append(
            work.namespace_id,
            journal_epoch,
            STORAGE_JOURNAL_RECORD_FLUSH_SEALED,
            work.seq_no,
            work.user_token,
            journal::digest_flush_seal(&seal),
        );
        journal::log_backend_route(
            "flush_seal",
            work.namespace_id,
            work.seq_no,
            work.user_token,
            "sealed",
        );
        Ok(())
    }
}

fn log_device_unavailable(work: &StorageRequest) {
    let mut msg: String<160> = String::new();
    let _ = write!(
        msg,
        "[STORAGEOS][BLOCKED] blocking_reason=device_unavailable ns={} seq={} acceptance_eligible=false",
        work.namespace_id, work.seq_no
    );
    crate::log_str(msg.as_str());
}

fn log_authority_reject(work: &StorageRequest, err: authority::StorageAuthorityError) {
    let mut msg: String<160> = String::new();
    let _ = write!(
        msg,
        "[STORAGEOS] authority reject ns={} seq={} token=0x{:x} err={:?}",
        work.namespace_id, work.seq_no, work.user_token, err
    );
    crate::log_str(msg.as_str());
}

fn authority_completion_status(err: authority::StorageAuthorityError) -> CompletionStatus {
    match err {
        authority::StorageAuthorityError::UnknownNamespace => {
            CompletionStatus::typed(Error::NotFound, CompletionReason::AuthorityUnknownNamespace)
        }
        authority::StorageAuthorityError::MissingCapability => CompletionStatus::typed(
            Error::PermissionDenied,
            CompletionReason::AuthorityMissingCapability,
        ),
        authority::StorageAuthorityError::PolicyDenied => CompletionStatus::typed(
            Error::PermissionDenied,
            CompletionReason::AuthorityPolicyDenied,
        ),
        authority::StorageAuthorityError::DecisionRejected
        | authority::StorageAuthorityError::InvalidVersion
        | authority::StorageAuthorityError::LeaseRevoked
        | authority::StorageAuthorityError::DigestMismatch => {
            CompletionStatus::typed(Error::PermissionDenied, CompletionReason::AuthorityRejected)
        }
    }
}

impl StorageOs {
    fn dispatch_file_request(
        &mut self,
        work: &StorageRequest,
        op: FileOp,
        journal_epoch: u64,
    ) -> core::result::Result<Vec<u8>, CompletionStatus> {
        let invalid = CompletionStatus::typed(
            Error::InvalidArgument,
            CompletionReason::ChannelRequestInvalid,
        );
        let (name, content) =
            abi::storage_channel::storage_channel_file_payload_split_v1(&work.payload)
                .ok_or(invalid)?;
        let private = matches!(op, FileOp::OwnerSave | FileOp::OwnerLoad);
        if !abi::storage::owner_file::permitted_name(private, name)
            || (cfg!(feature = "reader-restart") && name == abi::storage::reader::selection::NAME)
        {
            return Err(invalid);
        }
        // The answer of a save is allocated before its device effects: after
        // the commit there is no error left that would be true.
        let mut out = Vec::new();
        if matches!(op, FileOp::Save | FileOp::BuildCopy | FileOp::OwnerSave) {
            out.try_reserve_exact(
                abi::storage_channel::STORAGE_CHANNEL_FILE_SAVE_COMPLETION_BYTES_V1,
            )
            .map_err(|_| OUT_OF_MEMORY)?;
        }
        let carry = self.snapshot_carry(work.namespace_id, journal_epoch);
        let runtime = self.virtio_runtimes.first_mut().ok_or_else(|| {
            CompletionStatus::typed(Error::NotFound, CompletionReason::DeviceUnavailable)
        })?;
        match op {
            #[cfg(all(feature = "reader-restart", debug_assertions))]
            FileOp::ReaderSelection => {
                if !content.is_empty() || work.namespace_id != PRIMARY_PERSISTENT_NAMESPACE_ID {
                    return Err(invalid);
                }
                let staged = self
                    .reader
                    .prepare_selection(runtime, &self.file_table, name, work.seq_no)
                    .map_err(file_completion_status)?;
                let saved = file_store::save_file(
                    runtime,
                    &mut self.authority_journal,
                    &mut self.file_table,
                    &mut self.fallback_file_table,
                    &mut self.snapshot_state,
                    carry,
                    work.namespace_id,
                    journal_epoch,
                    work.seq_no,
                    work.user_token,
                    abi::storage::reader::selection::NAME,
                    &staged.bytes,
                );
                let receipt = saved.map_err(|fault| {
                    self.reader.selection_commit_failed();
                    file_completion_status(fault)
                })?;
                if receipt.compacted {
                    self.forget_compacted_evidence(work.namespace_id, journal_epoch);
                }
                Ok(staged.commit(&mut self.reader))
            }
            #[cfg(not(all(feature = "reader-restart", debug_assertions)))]
            FileOp::ReaderSelection => Err(invalid),
            FileOp::ReaderControl | FileOp::ReaderModule => {
                let module = op == FileOp::ReaderModule;
                let native = cfg!(all(debug_assertions, feature = "reader-page"))
                    && name.starts_with(b"native ");
                if module == content.is_empty()
                    || module != (name.starts_with(b"wasm ") || native)
                    || content.len() > abi::storage::reader::MAX_MODULE_BYTES
                    || (native && work.namespace_id != PRIMARY_PERSISTENT_NAMESPACE_ID)
                {
                    return Err(invalid);
                }
                self.reader
                    .control_with_module(
                        runtime,
                        &self.file_table,
                        work.namespace_id,
                        name,
                        module.then_some(content),
                    )
                    .map_err(file_completion_status)
            }
            FileOp::WorkspaceAttach => {
                if name != b"workspace" || self.snapshot_state.quarantined {
                    return Err(invalid);
                }
                self.workspace_device
                    .attach(runtime, content)
                    .map_err(|e| file_completion_status(FileStoreError::Device(e)))?;
                Ok(Vec::new())
            }
            FileOp::Save | FileOp::BuildCopy | FileOp::OwnerSave => {
                if op == FileOp::BuildCopy {
                    if self.snapshot_state.quarantined
                        || file_store::find_file(&self.file_table, work.namespace_id, name)
                            .is_some()
                    {
                        return Err(file_completion_status(FileStoreError::SnapshotQuarantined));
                    }
                    super::build_volume::transfer(runtime, name, content, true)
                        .map_err(file_completion_status)?;
                }
                let receipt = file_store::save_file(
                    runtime,
                    &mut self.authority_journal,
                    &mut self.file_table,
                    &mut self.fallback_file_table,
                    &mut self.snapshot_state,
                    carry,
                    work.namespace_id,
                    journal_epoch,
                    work.seq_no,
                    work.user_token,
                    name,
                    content,
                )
                .map_err(file_completion_status)?;
                #[cfg(all(feature = "reader-restart", debug_assertions))]
                self.reader.file_committed(&receipt.record);
                if receipt.compacted {
                    // Evidence bound to the discarded journal records is gone.
                    self.forget_compacted_evidence(work.namespace_id, journal_epoch);
                }
                // Only this branch holds a successful receipt for both
                // barriers. BuildCopy has a separate effect outside this disk.
                if matches!(op, FileOp::Save | FileOp::OwnerSave)
                    && let Some(job) = self.inflight.as_mut()
                    && let Some(peer) = self
                        .channel
                        .as_ref()
                        .and_then(|channel| channel.bound_peer(&job.request))
                {
                    job.stamp =
                        super::receipt::Stamp::committed(peer, work, self.snapshot_state, &receipt);
                }
                if !private {
                    log_file_event("file_saved", work, &receipt.record.payload_digest);
                }
                out.extend_from_slice(&receipt.record.payload_digest);
                out.extend_from_slice(&receipt.receipt_digest);
                Ok(out)
            }
            FileOp::Load | FileOp::BuildVerify | FileOp::OwnerLoad => {
                if !content.is_empty() {
                    return Err(invalid);
                }
                let content = if op == FileOp::Load {
                    self.reader
                        .load(runtime, &self.file_table, work.namespace_id, name)
                } else {
                    // Keep private records and build verification on the original path.
                    file_store::load_file(runtime, &self.file_table, work.namespace_id, name)
                }
                .map_err(file_completion_status)?;
                if op == FileOp::BuildVerify {
                    super::build_volume::transfer(runtime, name, &content, false)
                        .map_err(file_completion_status)?;
                }
                if !private {
                    log_file_event(
                        "file_loaded",
                        work,
                        &file_store::file_payload_digest(&content),
                    );
                }
                Ok(content)
            }
        }
    }
}

fn log_file_event(event: &str, work: &StorageRequest, digest: &[u8; 32]) {
    let mut msg: String<192> = String::new();
    let _ = write!(
        msg,
        "[STORAGEOS][CHANNEL] event={} ns={} seq={} payload_digest={:02x}{:02x}{:02x}{:02x} acceptance_eligible=false",
        event, work.namespace_id, work.seq_no, digest[0], digest[1], digest[2], digest[3]
    );
    crate::log_str(msg.as_str());
}

/// The heap could not hold what the request needs and nothing was written. The
/// channel answers the same way when it cannot copy a payload. It is not
/// `CapacityExhausted`: the disk has room, and a later try may succeed.
const OUT_OF_MEMORY: CompletionStatus = CompletionStatus::TypedErr {
    error: Error::IOError,
    reason: CompletionReason::IOError,
};

/// Map file-store outcomes to typed completions. Nothing short of a full
/// durability chain maps to `Ok`.
fn file_completion_status(err: FileStoreError) -> CompletionStatus {
    match err {
        FileStoreError::ReaderInvalidProgram => CompletionStatus::typed(
            Error::InvalidArgument,
            CompletionReason::ReaderInvalidProgram,
        ),
        #[cfg(any(test, feature = "reader-restart"))]
        FileStoreError::ReaderNotReady => {
            CompletionStatus::typed(Error::InvalidArgument, CompletionReason::ReaderNotReady)
        }
        FileStoreError::ReaderStaleGeneration => CompletionStatus::typed(
            Error::InvalidArgument,
            CompletionReason::ReaderStaleGeneration,
        ),
        FileStoreError::InvalidName | FileStoreError::ContentTooLarge => CompletionStatus::typed(
            Error::InvalidArgument,
            CompletionReason::ChannelRequestInvalid,
        ),
        FileStoreError::CapacityExhausted => {
            CompletionStatus::typed(Error::IOError, CompletionReason::CapacityExhausted)
        }
        FileStoreError::OutOfMemory => OUT_OF_MEMORY,
        FileStoreError::NotCommitted(_) => {
            CompletionStatus::typed(Error::IOError, CompletionReason::FileNotCommitted)
        }
        FileStoreError::NotFound => {
            CompletionStatus::typed(Error::NotFound, CompletionReason::FileNotFound)
        }
        FileStoreError::CorruptionDigestMismatch => {
            CompletionStatus::typed(Error::IOError, CompletionReason::CorruptionDigestMismatch)
        }
        FileStoreError::SnapshotQuarantined => CompletionStatus::typed(
            Error::PermissionDenied,
            CompletionReason::SnapshotQuarantined,
        ),
        FileStoreError::Device(err) => backend_completion_status(err),
    }
}

fn backend_completion_status(err: Error) -> CompletionStatus {
    match err {
        Error::NotFound => CompletionStatus::typed(err, CompletionReason::BackendNotFound),
        Error::IOError => CompletionStatus::typed(err, CompletionReason::BackendIo),
        _ => CompletionStatus::Err(err),
    }
}

fn should_journal_successful_authority_decision(opcode: abi::storage::StorageOpcode) -> bool {
    matches!(
        opcode,
        abi::storage::StorageOpcode::Write | abi::storage::StorageOpcode::Flush
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::storage::{
        STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT, STORAGE_JOURNAL_RECORD_COMMIT_WITNESS,
        STORAGE_JOURNAL_RECORD_CORRUPTION_REPORT, STORAGE_JOURNAL_RECORD_DEVICE_COMPLETE,
        STORAGE_JOURNAL_RECORD_DEVICE_SUBMIT, StorageOpcode,
    };
    fn write_work(seq_no: u64, token: u64) -> StorageRequest {
        StorageRequest {
            slot: 0,
            opcode: StorageOpcode::Write,
            namespace_id: 7,
            lba: 4,
            block_count: 1,
            user_token: token,
            seq_no,
            file: None,
            payload: alloc::vec![0u8; 512],
        }
    }

    #[test]
    fn file_save_without_a_device_is_typed_unavailable_never_a_save() {
        let mut storage = StorageOs::default();
        let mut work = write_work(1, 2);
        work.namespace_id = PRIMARY_PERSISTENT_NAMESPACE_ID;
        work.file = Some(FileOp::Save);
        work.payload = crate::channel::tests::file_payload(b"memo.txt", b"body");
        let status = storage.dispatch_request(&work).expect_err("no device");
        assert_eq!(status.reason(), CompletionReason::DeviceUnavailable);
        assert!(storage.file_table.is_empty());
        assert!(storage.authority_journal.records().is_empty());
    }

    #[test]
    fn primary_block_requests_respect_the_snapshot_and_file_extent() {
        let start = AUTHORITY_SNAPSHOT_START_LBA;
        let end = FILE_DATA_START_LBA + FILE_DATA_BLOCKS;
        let mut storage = StorageOs::default();
        let snapshot = storage.snapshot_state;
        for opcode in [StorageOpcode::Read, StorageOpcode::Write] {
            for (lba, count, reserved_or_invalid) in [
                (start - 2, 2, false),
                (start - 1, 2, true),
                (start, 1, true),
                (FILE_DATA_START_LBA - 1, 2, true),
                (FILE_DATA_START_LBA, 1, true),
                (end - 1, 2, true),
                (end, 1, false),
                (u64::MAX, 2, true),
            ] {
                let mut work = write_work(1, 2);
                work.namespace_id = PRIMARY_PERSISTENT_NAMESPACE_ID;
                work.opcode = opcode;
                work.lba = lba;
                work.block_count = count;
                work.payload = match opcode {
                    StorageOpcode::Write => {
                        alloc::vec![0; count as usize * crate::STORAGE_BLOCK_BYTES]
                    }
                    _ => Vec::new(),
                };
                // On an empty test backend, only a valid range reaches device resolution.
                let reason = if reserved_or_invalid {
                    CompletionReason::ChannelRequestInvalid
                } else {
                    CompletionReason::DeviceUnavailable
                };
                assert_eq!(
                    storage.dispatch_request(&work).unwrap_err().reason(),
                    reason
                );
                assert!(storage.authority_journal.records().is_empty());
                assert!(storage.last_commit_receipt.is_none());
                assert_eq!(storage.snapshot_state, snapshot);
            }
        }

        let mut work = write_work(1, 2);
        work.lba = FILE_DATA_START_LBA;
        for namespace in [1, swap::namespace_id()] {
            work.namespace_id = namespace;
            assert!(request_fits_namespace_layout(&work));
        }
        work.namespace_id = PRIMARY_PERSISTENT_NAMESPACE_ID;
        work.block_count = 0;
        for opcode in [StorageOpcode::Identify, StorageOpcode::Flush] {
            work.opcode = opcode;
            assert!(request_fits_namespace_layout(&work));
        }
    }

    #[test]
    fn named_file_requests_reject_non_primary_namespaces_before_any_effect() {
        let mut storage = StorageOs::default();
        let snapshot = storage.snapshot_state;
        for namespace_id in [1, swap::namespace_id()] {
            for (op, opcode, content) in [
                (FileOp::Save, StorageOpcode::Write, &b"body"[..]),
                (FileOp::Load, StorageOpcode::Read, &b""[..]),
            ] {
                let mut work = write_work(1, 2);
                work.namespace_id = namespace_id;
                work.opcode = opcode;
                work.file = Some(op);
                work.lba = 0;
                work.block_count = 0;
                work.payload = crate::channel::tests::file_payload(b"memo.txt", content);
                assert_eq!(
                    storage.dispatch_request(&work),
                    Err(CompletionStatus::typed(
                        Error::InvalidArgument,
                        CompletionReason::ChannelRequestInvalid,
                    )),
                );
                assert!(storage.file_table.is_empty());
                assert!(storage.authority_journal.records().is_empty());
                assert_eq!(storage.snapshot_state, snapshot);
            }
        }
    }

    #[test]
    fn file_outcomes_map_to_typed_non_success_completions() {
        for (err, reason) in [
            (
                FileStoreError::CapacityExhausted,
                CompletionReason::CapacityExhausted,
            ),
            (
                FileStoreError::NotCommitted(Error::IOError),
                CompletionReason::FileNotCommitted,
            ),
            (FileStoreError::NotFound, CompletionReason::FileNotFound),
            (
                FileStoreError::CorruptionDigestMismatch,
                CompletionReason::CorruptionDigestMismatch,
            ),
            (
                FileStoreError::InvalidName,
                CompletionReason::ChannelRequestInvalid,
            ),
        ] {
            let status = file_completion_status(err);
            assert_eq!(status.reason(), reason);
            assert_ne!(status.as_flag(), 0, "{err:?} must not complete as success");
        }
    }

    #[test]
    fn a_request_the_heap_cannot_journal_is_refused_before_its_first_record() {
        use crate::storage_core::runtime::test_heap;
        test_heap::install(0);
        let work = StorageRequest {
            namespace_id: 42,
            ..write_work(1, 2)
        };
        let mut storage = StorageOs::default();
        let mut refused = 0;
        loop {
            let (reached, result) =
                test_heap::refusing(refused + 1, || storage.dispatch_request(&work).unwrap_err());
            if !reached {
                assert_eq!(result.reason(), CompletionReason::AuthorityUnknownNamespace);
                assert_eq!(storage.authority_journal.records().len(), 1);
                break;
            }
            refused += 1;
            assert_eq!(result, OUT_OF_MEMORY, "allocation {refused}");
            assert!(storage.authority_journal.records().is_empty());
        }
        assert!(refused >= 1);
        assert_eq!(
            file_completion_status(FileStoreError::OutOfMemory),
            OUT_OF_MEMORY
        );
        assert_eq!(
            (OUT_OF_MEMORY.as_flag(), OUT_OF_MEMORY.reason_code()),
            (4, 4)
        );
    }

    #[test]
    fn primary_namespace_without_a_device_is_typed_unavailable_and_journals_nothing() {
        let mut storage = StorageOs::default();
        for opcode in [
            StorageOpcode::Write,
            StorageOpcode::Flush,
            StorageOpcode::Read,
        ] {
            let mut work = write_work(1, 2);
            work.namespace_id = PRIMARY_PERSISTENT_NAMESPACE_ID;
            work.opcode = opcode;
            let status = storage
                .dispatch_request(&work)
                .expect_err("no device must never complete as a save");
            assert_eq!(status.reason(), CompletionReason::DeviceUnavailable);
            assert_eq!(status.reason_label(), "device_unavailable");
            assert_eq!(status.reason_code(), 403);
            assert_ne!(status.as_flag(), 0);
        }
        assert!(storage.authority_journal.records().is_empty());
        assert!(storage.last_commit_receipt.is_none());
    }

    #[test]
    fn successful_authority_snapshot_journal_is_persistent_mutation_scoped() {
        assert!(should_journal_successful_authority_decision(
            StorageOpcode::Write
        ));
        assert!(should_journal_successful_authority_decision(
            StorageOpcode::Flush
        ));
        assert!(!should_journal_successful_authority_decision(
            StorageOpcode::Read
        ));
        assert!(!should_journal_successful_authority_decision(
            StorageOpcode::Identify
        ));
    }

    #[test]
    fn write_event_grammar_records_submit_witness_receipt_ordering_and_digest_binding() {
        let mut storage = StorageOs::default();
        let work = write_work(11, 99);
        let payload = evidence::build_payload_evidence(7, 11, 99, &[1, 2, 3, 4]);

        storage.record_write_device_submit(&work, 5, payload);
        assert_eq!(
            storage.record_write_commit_or_quarantine(&work, 5, payload),
            Ok(())
        );

        let records = storage.authority_journal.records();
        assert_eq!(records.len(), 4);
        assert_eq!(records[0].record_type, STORAGE_JOURNAL_RECORD_DEVICE_SUBMIT);
        assert_eq!(
            records[1].record_type,
            STORAGE_JOURNAL_RECORD_DEVICE_COMPLETE
        );
        assert_eq!(
            records[2].record_type,
            STORAGE_JOURNAL_RECORD_COMMIT_WITNESS
        );
        assert_eq!(
            records[3].record_type,
            STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT
        );
        assert_eq!(records[0].payload_digest, payload.digest);
        assert_eq!(records[1].payload_digest, payload.digest);

        let journal_evidence = evidence::build_journal_evidence(
            work.namespace_id,
            work.seq_no + 1,
            work.user_token,
            &records[1],
        );
        let evidence_objects = [payload, journal_evidence];
        let precondition = evidence::build_recoverability_precondition(
            work.namespace_id,
            work.seq_no + 1,
            0,
            0,
            &evidence_objects,
        )
        .expect("precondition");
        let witness = StorageCommitWitnessV1 {
            version: STORAGE_COMMIT_WITNESS_VERSION_V1,
            flags: STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE
                | STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
            namespace_id: work.namespace_id,
            opcode: work.opcode as u32,
            seq_no: work.seq_no,
            token: work.user_token,
            lba: work.lba,
            block_count: work.block_count,
            evidence_count: evidence_objects.len() as u32,
            precondition_digest: evidence::digest_precondition(&precondition),
            payload_digest: payload.digest,
        };
        let receipt =
            evidence::build_commit_receipt(&witness, STORAGE_COMPLETION_STATUS_OK, payload.digest);
        assert_eq!(storage.last_commit_witness, Some(witness));
        assert_eq!(storage.last_commit_receipt, Some(receipt));
        assert_eq!(
            records[2].payload_digest,
            evidence::digest_witness(&witness)
        );
        assert_eq!(
            records[3].payload_digest,
            evidence::digest_commit_receipt(&receipt)
        );
        assert!(journal::validate_journal_chain(records).is_ok());
        assert!(storage.last_write_quarantine_report.is_none());
    }

    #[test]
    fn write_commit_failure_records_journal_bound_quarantine_marker() {
        let mut storage = StorageOs::default();
        let work = write_work(11, 99);
        let payload = evidence::build_payload_evidence(7, 9, 99, &[1, 2, 3, 4]);

        assert_eq!(
            storage.record_write_commit_or_quarantine(&work, 5, payload),
            Err(Error::IOError)
        );

        let report = storage
            .last_write_quarantine_report
            .expect("quarantine report");
        assert_eq!(report.namespace_id, work.namespace_id);
        assert_eq!(report.journal_epoch, 5);
        assert_eq!(report.seq_no, work.seq_no);
        assert_eq!(report.token, work.user_token);
        assert_eq!(report.expected_digest, payload.digest);
        assert_ne!(report.observed_digest, [0; 32]);

        let records = storage.authority_journal.records();
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0].record_type,
            STORAGE_JOURNAL_RECORD_DEVICE_COMPLETE
        );
        assert_eq!(records[0].payload_digest, payload.digest);
        assert_eq!(
            records[1].record_type,
            STORAGE_JOURNAL_RECORD_CORRUPTION_REPORT
        );
        assert_eq!(
            records[1].payload_digest,
            evidence::digest_corruption_report(&report)
        );
        assert_eq!(records[1].namespace_id, work.namespace_id);
        assert_eq!(records[1].journal_epoch, 5);
        assert_eq!(records[1].storage_seq_no, work.seq_no);
        assert_eq!(records[1].token, work.user_token);
        assert_ne!(records[1].payload_digest, [0; 32]);
        assert!(journal::validate_journal_chain(records).is_ok());
        assert!(storage.last_commit_witness.is_none());
        assert!(storage.last_commit_receipt.is_none());
        assert!(
            !records
                .iter()
                .any(|record| record.record_type == STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT)
        );
    }

    #[test]
    fn write_commit_failure_clears_retained_success_artifacts() {
        let mut storage = StorageOs::default();
        let work = write_work(11, 99);
        let good_payload = evidence::build_payload_evidence(7, 11, 99, &[1, 2, 3, 4]);

        assert_eq!(
            storage.record_write_commit_or_quarantine(&work, 5, good_payload),
            Ok(())
        );
        assert!(storage.last_commit_witness.is_some());
        assert!(storage.last_commit_receipt.is_some());

        let bad_payload = evidence::build_payload_evidence(7, 9, 99, &[1, 2, 3, 4]);
        assert_eq!(
            storage.record_write_commit_or_quarantine(&work, 5, bad_payload),
            Err(Error::IOError)
        );

        assert!(storage.last_write_quarantine_report.is_some());
        assert!(storage.last_commit_witness.is_none());
        assert!(storage.last_commit_receipt.is_none());
    }

    #[test]
    fn unknown_namespace_dispatch_keeps_typed_authority_reason_with_compatible_flag() {
        let mut storage = StorageOs::default();
        let mut work = write_work(12, 100);
        work.opcode = StorageOpcode::Read;
        work.namespace_id = 99;

        let status = storage
            .dispatch_request(&work)
            .expect_err("unknown namespace must fail");

        assert_eq!(status.error(), Some(Error::NotFound));
        assert_eq!(
            status.as_flag(),
            CompletionStatus::Err(Error::NotFound).as_flag()
        );
        assert_eq!(status.reason(), CompletionReason::AuthorityUnknownNamespace);
        assert_eq!(status.reason_label(), "authority_unknown_namespace");
        assert_eq!(status.reason_code(), 101);
    }

    #[test]
    fn write_quarantine_completion_keeps_typed_corruption_reason() {
        let mut storage = StorageOs::default();
        let work = write_work(11, 99);
        let payload = evidence::build_payload_evidence(7, 9, 99, &[1, 2, 3, 4]);

        let status = storage
            .record_write_commit_or_quarantine_with_reason(&work, 5, payload)
            .expect_err("quarantine must fail closed");

        assert_eq!(status.error(), Some(Error::IOError));
        assert_eq!(
            status.as_flag(),
            CompletionStatus::Err(Error::IOError).as_flag()
        );
        assert_eq!(
            status.reason(),
            CompletionReason::CorruptionQuarantineRequired
        );
        assert_eq!(status.reason_label(), "corruption_quarantine_required");
        assert!(storage.last_write_quarantine_report.is_some());
    }
}
