//! Shared physical protection owner. Memory paths never acquire IOMMU Runtime.
use super::physical_access_core::{
    CpuWriteSealToken, Error, ExecReserveError, ExecToken, FenceToken, PublicationKey, Registry,
    RootRetirementToken, Span, WriterReservation,
};
use crate::sync::{Mutex, MutexGuard};

static REGISTRY: Mutex<Registry> = Mutex::new(Registry::new());

/// Still private to memory preparation: no hardware arm can occur in this
/// phase. Its aggregate owner must explicitly cancel before releasing pins.
#[allow(dead_code, reason = "actual Frame scan owner is being connected")]
pub(crate) struct PendingPhysicalFence {
    token: Option<FenceToken>,
}
#[allow(dead_code, reason = "actual Frame scan owner is being connected")]
impl PendingPhysicalFence {
    pub(crate) fn prepare(spans: alloc::vec::Vec<Span>) -> Result<Self, Error> {
        Ok(Self {
            token: Some(REGISTRY.lock().reserve_fence(spans)?),
        })
    }
    pub(crate) fn activate_after_memory_scan(
        mut self,
    ) -> Result<ActivePhysicalFence, (Error, Self)> {
        let token = self.token.as_ref().expect("Pending fence owner");
        let result = REGISTRY.lock().activate_fence_after_actual_scan(token);
        if let Err(error) = result {
            return Err((error, self));
        }
        Ok(ActivePhysicalFence {
            token: Some(self.token.take().expect("Pending fence handoff")),
            cpu_write: None,
        })
    }
    pub(crate) fn cancel_before_arm(mut self) -> Result<(), Self> {
        let token = self.token.take().expect("Pending cancel owner");
        let result = REGISTRY.lock().cancel_pending_fence_before_arm(token);
        match result {
            Ok(()) => Ok(()),
            Err((_error, token)) => {
                self.token = Some(token);
                Err(self)
            }
        }
    }
}
impl Drop for PendingPhysicalFence {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            // Forgotten aggregate or custody loss never unmasks this span.
            let result = REGISTRY.lock().quarantine_fence(&token);
            core::mem::forget(token);
            result.unwrap_or_else(|_| panic!("Pending physical fence custody lost"));
        }
    }
}

/// An Active owner has no automatic retire operation. Its enclosing resource
/// owner must retain Frame/root pins on Drop until a hardware terminal exists.
#[allow(dead_code, reason = "actual Frame scan owner is being connected")]
pub(crate) struct ActivePhysicalFence {
    token: Option<FenceToken>,
    cpu_write: Option<CpuWriteSealToken>,
}
#[cfg(target_arch = "aarch64")]
impl ActivePhysicalFence {
    pub(super) fn reserve_cpu_write_exclusion(&mut self) -> Result<(), Error> {
        if self.cpu_write.is_some() {
            return Err(Error::Stale);
        }
        let token = REGISTRY
            .lock()
            .reserve_cpu_write_seal(self.token.as_ref().ok_or(Error::Stale)?)?;
        self.cpu_write = Some(token);
        Ok(())
    }
    pub(super) fn activate_cpu_write_exclusion_after_actual_scan(&mut self) -> Result<(), Error> {
        REGISTRY
            .lock()
            .activate_cpu_write_seal_after_actual_scan(self.cpu_write.as_ref().ok_or(Error::Stale)?)
    }
    pub(super) fn quarantine_cpu_write_exclusion(&mut self) {
        if let Some(token) = self.cpu_write.as_ref() {
            REGISTRY
                .lock()
                .quarantine_cpu_write_seal(token)
                .unwrap_or_else(|_| panic!("CPU write seal custody lost"));
        }
    }
    pub(super) fn cpu_write_exclusion_is_current(&self) -> bool {
        self.cpu_write
            .as_ref()
            .is_some_and(|t| REGISTRY.lock().cpu_write_seal_is_current(t))
    }
    pub(crate) fn is_current(&self) -> bool {
        self.token
            .as_ref()
            .is_some_and(|token| REGISTRY.lock().active_fence_is_current(token))
    }
    pub(super) fn retire_after_hardware_terminal(mut self) -> Result<(), Self> {
        let token = self.token.take().expect("actual Active fence");
        let result = REGISTRY
            .lock()
            .retire_active_fence_after_hardware_terminal(token);
        match result {
            Ok(()) => Ok(()),
            Err((_error, token)) => {
                self.token = Some(token);
                Err(self)
            }
        }
    }
}
impl Drop for ActivePhysicalFence {
    fn drop(&mut self) {
        if let Some(token) = self.token.as_ref() {
            REGISTRY
                .lock()
                .quarantine_fence(token)
                .unwrap_or_else(|_| panic!("Active physical fence custody lost"));
        }
    }
}

/// Keeps the physical fence stable through a Kernel cache descriptor/TLBI
/// update. The existing unsafe Kernel caller retains its own authority.
pub(crate) struct KernelAliasCacheMutationGuard {
    _registry: MutexGuard<'static, Registry>,
}
impl KernelAliasCacheMutationGuard {
    pub(crate) fn prepare(span: Span) -> Result<Self, Error> {
        let registry = REGISTRY.lock();
        registry.validate_kernel_cache_mutation(span)?;
        Ok(Self {
            _registry: registry,
        })
    }
}

pub(crate) struct ExecPublicationPermit {
    token: Option<ExecToken>,
}
impl ExecPublicationPermit {
    pub(crate) fn for_descriptor(
        key: PublicationKey,
        descriptor: u64,
        physical_mask: u64,
    ) -> Result<Option<Self>, ExecReserveError> {
        const EXECUTE_NEVER: u64 = (1 << 53) | (1 << 54);
        if descriptor == 0 || descriptor & EXECUTE_NEVER == EXECUTE_NEVER {
            return Ok(None);
        }
        let span =
            Span::checked(descriptor & physical_mask, key.len).ok_or(ExecReserveError::Invalid)?;
        let (token, (published, staged)) = {
            let mut registry = REGISTRY.lock();
            (
                registry.reserve_exec(key, span)?,
                registry.exec_row_counts(),
            )
        };
        const INTERVAL: usize = 4096;
        static REPORTED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
        if published >= INTERVAL
            && published % INTERVAL == 1
            && REPORTED.fetch_max(published, core::sync::atomic::Ordering::Relaxed) < published
        {
            crate::serial_println!(
                "[EXEC_PUBLICATION] published={} staged={} root=0x{:x} generation={} va=0x{:x} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                published,
                staged,
                key.root,
                key.root_generation,
                key.va
            );
        }
        Ok(Some(Self { token: Some(token) }))
    }
}
impl Drop for ExecPublicationPermit {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            // Transaction Drop executes exact rollback before this field is
            // dropped. A committed descriptor has a separate persistent row.
            REGISTRY
                .lock()
                .abort_exec_known(token)
                .unwrap_or_else(|_| panic!("physical exec publication reservation lost"));
        }
    }
}

pub(crate) struct ExactWriterGuard {
    registry: MutexGuard<'static, Registry>,
    reservation: Option<WriterReservation>,
}
impl ExactWriterGuard {
    pub(crate) fn prepare(
        key: PublicationKey,
        after: Option<Span>,
        writable_after: Option<Span>,
    ) -> Result<Self, Error> {
        let mut registry = REGISTRY.lock();
        registry.validate_cpu_write_publication(key, writable_after)?;
        let reservation = registry.prepare_writer(key, after)?;
        Ok(Self {
            registry,
            reservation: Some(reservation),
        })
    }
    pub(crate) fn complete_known(mut self) {
        self.registry
            .complete_writer_known(self.reservation.take().expect("physical writer owner"));
    }
    pub(crate) fn reject_mutation_zero(mut self) {
        self.registry
            .cancel_writer_known(self.reservation.take().expect("physical writer owner"))
            .unwrap_or_else(|_| panic!("physical mutation-zero reservation lost"));
    }
    // Drop unlocks only. An ambiguous writer retains its staged reservation
    // and previous published row. It never grants fence admission or replay.
}

/// Keep physical-fence admission and executable publication serialized with
/// every descriptor change in this NX-only batch, including a possible rollback.
/// The selected writable span is checked before any descriptor changes.
#[cfg(target_arch = "aarch64")]
pub(crate) fn with_data_leaf_writers(
    keys: impl ExactSizeIterator<Item = (PublicationKey, Option<Span>)>,
    apply_and_synchronize: impl FnOnce() -> Result<
        crate::arch::aarch64::paging::InnerShareableTlbShootdownReceiptV1,
        Error,
    >,
) -> Result<Option<crate::arch::aarch64::paging::InnerShareableTlbShootdownReceiptV1>, Error> {
    let mut keys = keys.peekable();
    let registry = REGISTRY.lock();
    let Some(&(first, _)) = keys.peek() else {
        return Ok(None);
    };
    // A non-executable run cannot create, remove or replace an execute
    // publication. Holding this guard fences new claims until synchronization.
    if !registry.data_leaf_root_available(first.root)
        || !keys.all(|(key, span)| {
            key.root == first.root
                && key.root_generation == first.root_generation
                && registry.validate_data_leaf_writer(key, span).is_ok()
        })
    {
        return Ok(None);
    }
    let completion = apply_and_synchronize()?;
    assert!(completion.is_complete(), "incomplete data leaf shootdown");
    drop(registry);
    Ok(Some(completion))
}

/// Cache writeback is another CPU write frontier. Only a validated full-page
/// invalidate can bypass a current CPU-write seal; no device policy lives here.
pub(crate) struct CpuCacheEffectGuard {
    _registry: MutexGuard<'static, Registry>,
}
impl CpuCacheEffectGuard {
    pub(crate) fn prepare(span: Span, whole_page_invalidate: bool) -> Result<Self, Error> {
        let registry = REGISTRY.lock();
        registry.validate_cpu_cache_effect(span, whole_page_invalidate)?;
        Ok(Self {
            _registry: registry,
        })
    }
}

/// Prepared state exists strictly before the root descriptor frontier. Drop
/// cancels this reservation only, after the paging owner releases pool locks.
pub(crate) struct PreparedRootRetirement {
    token: Option<RootRetirementToken>,
}
impl PreparedRootRetirement {
    pub(crate) fn prepare(root: u64, generation: u64) -> Result<Self, Error> {
        Ok(Self {
            token: Some(REGISTRY.lock().prepare_root_retirement(root, generation)?),
        })
    }
    pub(crate) fn begin_detach(mut self) -> ArmedRootRetirement {
        ArmedRootRetirement {
            token: self.token.take().expect("root retirement owner"),
        }
    }
}
impl Drop for PreparedRootRetirement {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            REGISTRY
                .lock()
                .cancel_root_retirement_before_effects(token)
                .unwrap_or_else(|_| panic!("physical root retirement reservation lost"));
        }
    }
}
/// Unknown Drop keeps the registry reservation and every executable row.
pub(crate) struct ArmedRootRetirement {
    token: RootRetirementToken,
}
impl ArmedRootRetirement {
    pub(crate) fn complete_known(
        self,
        receipt: crate::arch::aarch64::paging::PhysicalExecRootCutoverReceiptV1,
    ) {
        let (root, generation) = receipt.exact_completed_identity();
        REGISTRY
            .lock()
            .complete_root_retirement_known(self.token, root, generation)
            .unwrap_or_else(|_| panic!("physical root cutover receipt lost"));
    }
}
