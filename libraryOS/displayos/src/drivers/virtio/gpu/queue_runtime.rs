const fn checked_next_gpu_identity_v1(current: u64) -> Option<u64> {
    match current.checked_add(1) {
        Some(next) if next != 0 => Some(next),
        _ => None,
    }
}

/// Controlq fence ids are monotonic for the whole DisplayOS process.
#[cfg(not(test))]
static GPU_CONTROLQ_NEXT_FENCE_ID_V1: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
std::thread_local! {
    // Host tests run their fake devices on parallel libtest threads. Each test
    // owns the fence sequence its device sees, as one DisplayOS process does,
    // so a test's fence arithmetic never depends on another test's commands.
    static GPU_CONTROLQ_NEXT_FENCE_ID_V1: AtomicU64 = const { AtomicU64::new(0) };
}

fn allocate_controlq_fence_id_v1() -> Option<u64> {
    #[cfg(not(test))]
    {
        allocate_gpu_identity_v1(&GPU_CONTROLQ_NEXT_FENCE_ID_V1)
    }
    #[cfg(test)]
    {
        GPU_CONTROLQ_NEXT_FENCE_ID_V1.with(allocate_gpu_identity_v1)
    }
}

fn allocate_gpu_identity_v1(counter: &AtomicU64) -> Option<u64> {
    let previous = counter
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            checked_next_gpu_identity_v1(current)
        })
        .ok()?;
    checked_next_gpu_identity_v1(previous)
}

const fn classify_gpu_used_idx_v1(
    last_used_idx: u16,
    expected_used_idx: u16,
    observed_used_idx: u16,
) -> GpuUsedIndexObservationV1 {
    if observed_used_idx == last_used_idx {
        return GpuUsedIndexObservationV1::Pending;
    }
    if observed_used_idx == expected_used_idx && expected_used_idx == last_used_idx.wrapping_add(1)
    {
        return GpuUsedIndexObservationV1::Next;
    }
    let forward = observed_used_idx.wrapping_sub(last_used_idx);
    if forward < (u16::MAX / 2) {
        GpuUsedIndexObservationV1::Gap
    } else {
        GpuUsedIndexObservationV1::Reordered
    }
}

impl GpuRuntime {
    /// The previous command still owns both DMA buffers until its exact
    /// terminal. This check must precede every CPU request write/response clear.
    fn prepare_controlq_buffers<T: Copy>(&mut self, request: T, response_bytes: usize) -> bool {
        // Legacy callers may carry packed structs, not canonical command
        // bytes. Even sizeof(T)==128 says nothing about initialized padding.
        if self.composition_blocks_legacy() {
            return false;
        }
        self.prepare_controlq_buffers_inner(request, response_bytes)
    }
    fn prepare_composition_controlq_buffers(
        &mut self,
        command: virgl_composition::Command,
    ) -> bool {
        let Some(session) = self.virgl_composition.as_ref() else {
            return false;
        };
        if session.pipeline.phase() == virgl_composition::Phase::Unknown
            || session.pipeline.pending() != Some(command)
            || command.lifecycle_generation != self.lifecycle_generation
        {
            return false;
        }
        let packet = command.bytes();
        if packet.len() > 1024 && !cfg!(feature = "dawn-virgl") && !cfg!(test) {
            return false;
        }
        self.prepare_controlq_packet(packet.as_ptr(), packet.len(), 1, command.response_bytes)
    }
    fn prepare_controlq_buffers_inner<T: Copy>(
        &mut self,
        request: T,
        response_bytes: usize,
    ) -> bool {
        self.prepare_controlq_packet(
            core::ptr::addr_of!(request).cast(),
            core::mem::size_of::<T>(),
            core::mem::align_of::<T>(),
            response_bytes,
        )
    }
    fn prepare_controlq_packet(
        &mut self,
        source: *const u8,
        request_bytes: usize,
        alignment: usize,
        response_bytes: usize,
    ) -> bool {
        if request_bytes < core::mem::size_of::<VirtioGpuCtrlHdr>()
            || request_bytes > GPU_REQUEST_BYTES
            || response_bytes < core::mem::size_of::<VirtioGpuCtrlHdr>()
            || response_bytes > GPU_RESPONSE_BYTES
            || self.req_uva.is_null()
            || self.resp_uva.is_null()
            || self.req_uva as usize % alignment != 0
            || self.avail_uva.is_null()
            || self.used_uva.is_null()
            || self.queue_size == 0
            || self.lifecycle_generation == 0
            || self.controlq_next_fence_id == u64::MAX
        {
            return false;
        }
        if matches!(&self.controlq_state, GpuControlqStateV1::Completed { .. })
            && self.read_bound_completed_response().type_ == 0
        {
            return false;
        }
        if !self.wait_present_async_completion(SUBMIT_TIME_BUDGET_MS)
            || !self.controlq_state.descriptor_reuse_permitted()
        {
            return false;
        }
        if matches!(&self.controlq_state, GpuControlqStateV1::Completed { .. })
            && self.read_bound_completed_response().type_ == 0
        {
            return false;
        }
        let avail_idx = unsafe { ptr::read_volatile(addr_of!((*self.avail_uva).idx)) };
        let used_idx = unsafe { ptr::read_volatile(addr_of!((*self.used_uva).idx)) };
        if avail_idx != self.driver_avail_idx {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::DriverAvailIndexTampered);
            return false;
        }
        if used_idx != self.last_used_idx {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::UnownedUsedEntryBeforeSubmit);
            return false;
        }
        unsafe {
            ptr::copy_nonoverlapping(source, self.req_uva, request_bytes);
            fence(Ordering::Release);
            core::ptr::write_bytes(self.resp_uva, 0, response_bytes);
        }
        true
    }
    #[inline(always)]
    fn read_resp_hdr(&self) -> VirtioGpuCtrlHdr {
        unsafe { ptr::read_volatile(self.resp_uva as *const VirtioGpuCtrlHdr) }
    }

    fn read_bound_completed_response(&mut self) -> VirtioGpuCtrlHdr {
        let hdr = self.read_resp_hdr();
        let bound = match &self.controlq_state {
            GpuControlqStateV1::Completed {
                transaction,
                response_type,
            } => {
                hdr.type_ == *response_type
                    && hdr.type_ != 0
                    && (hdr.flags & VIRTIO_GPU_FLAG_FENCE) != 0
                    && hdr.fence_id == transaction.submission.fence_id
            }
            _ => false,
        };
        if !bound {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::CompletedResponseBindingLost);
            mark_unhealthy(GpuControlqFailureV1::CompletedResponseBindingLost.as_str());
            return VirtioGpuCtrlHdr::default();
        }
        hdr
    }

    fn notify_queue(
        &self,
        queue_index: u16,
    ) -> Result<GpuQueueNotifyReceiptV1, GpuQueueNotifyErrorV1> {
        if self.use_mmio_notify {
            if self.mmio_regs.is_null() {
                return Err(GpuQueueNotifyErrorV1::MmioRegistersUnavailable);
            }
            unsafe {
                ptr::write_volatile(
                    addr_of_mut!((*self.mmio_regs).queue_notify),
                    queue_index as u32,
                );
                fence(Ordering::SeqCst);
            }
            Ok(GpuQueueNotifyReceiptV1 {
                transport: GpuQueueNotifyTransportV1::MmioModern,
                queue_index,
                byte_offset: 0,
            })
        } else {
            if self.common.is_null() {
                return Err(GpuQueueNotifyErrorV1::PciCommonUnavailable);
            }
            if self.notify_base.is_null() {
                return Err(GpuQueueNotifyErrorV1::PciNotifyUnavailable);
            }
            unsafe {
                // Follow virtio-pci modern notify rule:
                //   addr = notify_base + queue_notify_off(queue_index) * notify_off_multiplier
                ptr::write_volatile(addr_of_mut!((*self.common).queue_select), queue_index);
                let off = ptr::read_volatile(addr_of!((*self.common).queue_notify_off));
                let notify_address = super::transport::validate_pci_notify_address_v1(
                    self.notify_base as usize,
                    self.notify_len as usize,
                    off,
                    self.notify_mult,
                )
                .map_err(GpuQueueNotifyErrorV1::PciAddress)?;
                let addr = notify_address.address as *mut u16;
                ptr::write_volatile(addr, queue_index);
                fence(Ordering::SeqCst);
                Ok(GpuQueueNotifyReceiptV1 {
                    transport: GpuQueueNotifyTransportV1::PciModern,
                    queue_index,
                    byte_offset: notify_address.byte_offset,
                })
            }
        }
    }

    const fn expected_response_class(request_type: u32) -> Option<GpuControlqResponseClassV1> {
        match request_type {
            VIRTIO_GPU_CMD_GET_DISPLAY_INFO => Some(GpuControlqResponseClassV1::DisplayInfo),
            0x0108 => Some(GpuControlqResponseClassV1::VirglCapsetInfo),
            0x0109 => Some(GpuControlqResponseClassV1::VirglCapset),
            VIRTIO_GPU_CMD_RESOURCE_CREATE_2D
            | VIRTIO_GPU_CMD_SET_SCANOUT
            | VIRTIO_GPU_CMD_RESOURCE_FLUSH
            | VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D
            | VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING
            | 0x0102
            | 0x0107
            | 0x0200
            | 0x0201
            | 0x0202
            | 0x0203
            | 0x0204
            | 0x0205
            | 0x0206
            | 0x0207 => Some(GpuControlqResponseClassV1::NoData),
            _ => None,
        }
    }

    fn next_controlq_fence_id(&mut self) -> Option<u64> {
        if self.controlq_next_fence_id == u64::MAX {
            return None;
        }
        let next = allocate_controlq_fence_id_v1()?;
        if next <= self.controlq_next_fence_id {
            return None;
        }
        self.controlq_next_fence_id = next;
        Some(next)
    }

    fn begin_controlq_submission(
        &mut self,
        req_len: u32,
        resp_len: u32,
        completion_mode: GpuControlqCompletionModeV1,
        async_frame_digest: Option<AsyncPresentFrameDigestPendingV1>,
    ) -> bool {
        self.begin_controlq_submission_with_fence(
            req_len,
            resp_len,
            completion_mode,
            async_frame_digest,
            None,
        )
    }

    fn begin_controlq_submission_with_fence(
        &mut self,
        req_len: u32,
        resp_len: u32,
        completion_mode: GpuControlqCompletionModeV1,
        async_frame_digest: Option<AsyncPresentFrameDigestPendingV1>,
        reserved_fence: Option<u64>,
    ) -> bool {
        self.submit_observed(
            req_len,
            resp_len,
            completion_mode,
            async_frame_digest,
            reserved_fence,
            |_| {},
        )
    }

    // Run a read-only observation between avail publication and the kick.
    // A vanished recipient must never short-circuit the notification.
    fn submit_observed(
        &mut self,
        req_len: u32,
        resp_len: u32,
        completion_mode: GpuControlqCompletionModeV1,
        async_frame_digest: Option<AsyncPresentFrameDigestPendingV1>,
        reserved_fence: Option<u64>,
        after_avail: impl FnOnce(&Self),
    ) -> bool {
        let qsz = self.queue_size as usize;
        if self.composition_blocks_legacy() && self.owned_virgl_command().is_none() {
            return false;
        }
        if qsz == 0 || req_len < core::mem::size_of::<VirtioGpuCtrlHdr>() as u32 {
            return false;
        }
        if self.lifecycle_generation == 0 {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::LifecycleGenerationUnavailable);
            mark_unhealthy(GpuControlqFailureV1::LifecycleGenerationUnavailable.as_str());
            return false;
        }
        if !self.controlq_state.descriptor_reuse_permitted() {
            return false;
        }
        let shared_avail_idx = unsafe { ptr::read_volatile(addr_of!((*self.avail_uva).idx)) };
        if shared_avail_idx != self.driver_avail_idx {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::DriverAvailIndexTampered);
            mark_unhealthy(GpuControlqFailureV1::DriverAvailIndexTampered.as_str());
            return false;
        }
        let used_idx = unsafe { ptr::read_volatile(addr_of!((*self.used_uva).idx)) };
        if used_idx != self.last_used_idx {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::UnownedUsedEntryBeforeSubmit);
            mark_unhealthy(GpuControlqFailureV1::UnownedUsedEntryBeforeSubmit.as_str());
            return false;
        }
        let mut request = unsafe { ptr::read_volatile(self.req_uva as *const VirtioGpuCtrlHdr) };
        let expected = self.owned_virgl_command();
        if expected.is_some()
            || matches!(
                request.type_,
                0x0102
                    | 0x0107
                    | 0x0108
                    | 0x0109
                    | 0x0200
                    | 0x0201
                    | 0x0202
                    | 0x0203
                    | 0x0204
                    | 0x0205
                    | 0x0206
                    | 0x0207
            )
        {
            let valid = expected.is_some_and(|command| {
                let (generation, fence_id, response_bytes) = command.binding();
                (self.render_path == GpuRenderPathV1::VirglClearRequired
                    || (self.render_path == GpuRenderPathV1::DawnBackdrop
                        && (matches!(command, OwnedVirglCommandV1::Clear(_))
                            || self.virgl_composition.as_ref().is_some_and(|s| {
                                s.pipeline.observation_mode()
                                    == virgl_composition::ObservationMode::DawnDesktop
                            }))))
                    && self.negotiated_features & VIRTIO_GPU_F_VIRGL != 0
                    && generation == self.lifecycle_generation
                    && reserved_fence == Some(fence_id)
                    && req_len as usize == command.bytes().len()
                    && resp_len as usize == response_bytes
                    && command
                        .bytes()
                        .iter()
                        .enumerate()
                        .all(|(i, expected)| unsafe {
                            ptr::read_volatile(self.req_uva.add(i)) == *expected
                        })
            });
            if !valid {
                if let Some(session) = self.virgl_composition.as_mut() {
                    session.invalidate(virgl_composition::Error::Request);
                }
                self.controlq_state
                    .invalidate(GpuControlqFailureV1::RequestBindingLostBeforeTerminal);
                return false;
            }
        }
        let Some(response_class) = Self::expected_response_class(request.type_) else {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::UnknownRequestType);
            return false;
        };
        let Some(success_used_len) = response_class.exact_used_len(response_class.success_type())
        else {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::TerminalResponseClassRejected);
            return false;
        };
        if resp_len < success_used_len {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::WrongUsedLength);
            return false;
        }
        let allocated_fence = match reserved_fence {
            Some(fence)
                if fence != 0
                    && fence == self.controlq_next_fence_id
                    && fence > self.controlq_last_owned_fence_id
                    && request.flags == VIRTIO_GPU_FLAG_FENCE
                    && request.fence_id == fence =>
            {
                Some(fence)
            }
            Some(_) => None,
            None => self.next_controlq_fence_id(),
        };
        let Some(fence_id) = allocated_fence else {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::FenceIdentityExhausted);
            mark_unhealthy(GpuControlqFailureV1::FenceIdentityExhausted.as_str());
            return false;
        };
        request.flags |= VIRTIO_GPU_FLAG_FENCE;
        request.fence_id = fence_id;
        unsafe {
            ptr::write_volatile(self.req_uva as *mut VirtioGpuCtrlHdr, request);
            core::ptr::write_bytes(self.resp_uva, 0, resp_len as usize);
        }
        let avail_idx = self.driver_avail_idx;
        let submission = GpuControlqSubmissionV1 {
            request_type: request.type_,
            expected_response_type: response_class.success_type(),
            response_class,
            fence_id,
            avail_idx: avail_idx.wrapping_add(1),
            expected_used_idx: self.last_used_idx.wrapping_add(1),
            expected_head_id: 0,
            lifecycle_generation: self.lifecycle_generation,
            completion_mode,
        };
        let published_avail_idx = submission.avail_idx;
        if !self
            .controlq_state
            .begin_owned(submission, async_frame_digest)
        {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::PreparedTransitionRejected);
            mark_unhealthy(GpuControlqFailureV1::PreparedTransitionRejected.as_str());
            return false;
        }
        self.controlq_last_owned_fence_id = fence_id;
        unsafe {
            ptr::write_volatile(
                self.desc_uva,
                VirtqDesc {
                    addr: self.req_phys,
                    len: req_len,
                    flags: VIRTQ_DESC_F_NEXT,
                    next: 1,
                },
            );
            ptr::write_volatile(
                self.desc_uva.add(1),
                VirtqDesc {
                    addr: self.resp_phys,
                    len: resp_len,
                    flags: VIRTQ_DESC_F_WRITE,
                    next: 0,
                },
            );
            let slot = (avail_idx as usize) % qsz;
            let ring = addr_of_mut!((*self.avail_uva).ring) as *mut u16;
            ptr::write_volatile(ring.add(slot), 0);
            fence(Ordering::Release);
            ptr::write_volatile(addr_of_mut!((*self.avail_uva).idx), published_avail_idx);
            fence(Ordering::SeqCst);
            let observed_avail_idx = ptr::read_volatile(addr_of!((*self.avail_uva).idx));
            if observed_avail_idx != published_avail_idx {
                self.controlq_state
                    .make_indeterminate(GpuControlqFailureV1::AvailPublicationReadbackMismatch);
                mark_unhealthy(GpuControlqFailureV1::AvailPublicationReadbackMismatch.as_str());
                return false;
            }
        }
        self.driver_avail_idx = published_avail_idx;
        if !self.controlq_state.mark_avail_published() {
            self.controlq_state
                .make_indeterminate(GpuControlqFailureV1::AvailTransitionRejected);
            mark_unhealthy(GpuControlqFailureV1::AvailTransitionRejected.as_str());
            return false;
        }
        after_avail(self);
        let notify_receipt = match self.notify_queue(0) {
            Ok(receipt) => receipt,
            Err(error) => {
                let reason = GpuControlqFailureV1::PostPublishNotifyFailed(error);
                self.controlq_state.make_indeterminate(reason);
                mark_unhealthy(reason.as_str());
                return false;
            }
        };
        if !self.controlq_state.mark_notify_submitted(notify_receipt) {
            self.controlq_state
                .make_indeterminate(GpuControlqFailureV1::NotifyTransitionRejected);
            mark_unhealthy(GpuControlqFailureV1::NotifyTransitionRejected.as_str());
            return false;
        }
        true
    }

    fn poll_controlq_once(&mut self) -> GpuControlqObservationV1 {
        let qsz = self.queue_size as usize;
        if qsz == 0 {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::QueueSizeZero);
            return self.controlq_state.observation();
        }
        let (
            request_type,
            response_class,
            fence_id,
            avail_idx,
            expected_used_idx,
            expected_head_id,
            lifecycle_generation,
        ) = match &self.controlq_state {
            GpuControlqStateV1::NotifySubmitted(transaction) => {
                let submission = &transaction.submission;
                (
                    submission.request_type,
                    submission.response_class,
                    submission.fence_id,
                    submission.avail_idx,
                    submission.expected_used_idx,
                    submission.expected_head_id,
                    submission.lifecycle_generation,
                )
            }
            GpuControlqStateV1::Prepared(_) => {
                self.controlq_state
                    .make_indeterminate(GpuControlqFailureV1::PreparedTransitionRejected);
                return self.controlq_state.observation();
            }
            GpuControlqStateV1::AvailPublished(_) => {
                self.controlq_state
                    .make_indeterminate(GpuControlqFailureV1::NotifyTransitionRejected);
                return self.controlq_state.observation();
            }
            GpuControlqStateV1::UsedObservedAwaitingTerminal(_) => {
                self.controlq_state
                    .make_indeterminate(GpuControlqFailureV1::TerminalResponseBindingMismatch);
                return self.controlq_state.observation();
            }
            _ => return self.controlq_state.observation(),
        };
        if lifecycle_generation == 0 || lifecycle_generation != self.lifecycle_generation {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::UsedGenerationMismatch);
            return self.controlq_state.observation();
        }
        let published_avail_idx = unsafe { ptr::read_volatile(addr_of!((*self.avail_uva).idx)) };
        if published_avail_idx != avail_idx {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::AvailPublicationIdentityLost);
            return self.controlq_state.observation();
        }
        let used_idx = unsafe { ptr::read_volatile(addr_of!((*self.used_uva).idx)) };
        match classify_gpu_used_idx_v1(self.last_used_idx, expected_used_idx, used_idx) {
            GpuUsedIndexObservationV1::Pending => return self.controlq_state.observation(),
            GpuUsedIndexObservationV1::Next => {}
            GpuUsedIndexObservationV1::Gap => {
                self.controlq_state
                    .invalidate(GpuControlqFailureV1::UsedSequenceGap);
                return self.controlq_state.observation();
            }
            GpuUsedIndexObservationV1::Reordered => {
                self.controlq_state
                    .invalidate(GpuControlqFailureV1::UsedSequenceReordered);
                return self.controlq_state.observation();
            }
        }
        // Device-owned ring and response writes must become visible after the
        // used index transition and before either payload is inspected.
        fence(Ordering::Acquire);
        let elem = unsafe {
            let ring = addr_of!((*self.used_uva).ring) as *const VirtqUsedElem;
            ptr::read_volatile(ring.add((self.last_used_idx as usize) % qsz))
        };
        if elem.id != expected_head_id {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::WrongDescriptorHead);
            return self.controlq_state.observation();
        }
        let request = unsafe { ptr::read_volatile(self.req_uva as *const VirtioGpuCtrlHdr) };
        if request.type_ != request_type
            || request.fence_id != fence_id
            || (request.flags & VIRTIO_GPU_FLAG_FENCE) == 0
        {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::RequestBindingLostBeforeTerminal);
            return self.controlq_state.observation();
        }
        let response = self.read_resp_hdr();
        if response.type_ == 0 {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::TerminalResponseMissing);
            return self.controlq_state.observation();
        }
        if (response.flags & VIRTIO_GPU_FLAG_FENCE) == 0 {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::TerminalResponseMissingFence);
            return self.controlq_state.observation();
        }
        if response.fence_id != fence_id {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::TerminalResponseWrongFence);
            return self.controlq_state.observation();
        }
        let Some(expected_used_len) = response_class.exact_used_len(response.type_) else {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::TerminalResponseClassRejected);
            return self.controlq_state.observation();
        };
        if elem.len != expected_used_len {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::WrongUsedLength);
            return self.controlq_state.observation();
        }
        let used_receipt = GpuControlqUsedReceiptV1 {
            lifecycle_generation,
            used_idx,
            head_id: elem.id,
            len: elem.len,
            fence_id: response.fence_id,
            response_type: response.type_,
        };
        if !self.controlq_state.observe_used(used_receipt) {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::UsedTransitionRejected);
            return self.controlq_state.observation();
        }
        if !self.controlq_state.complete_bound(response.type_) {
            self.controlq_state
                .invalidate(GpuControlqFailureV1::TerminalResponseBindingMismatch);
            return self.controlq_state.observation();
        }
        self.last_used_idx = expected_used_idx;
        self.controlq_state.observation()
    }

    fn controlq_indeterminate(&mut self, reason: GpuControlqFailureV1) {
        if !self.controlq_state.make_indeterminate(reason) {
            self.controlq_state.invalidate(reason);
        }
        PRESENT_ASYNC_COMPLETION_POLLS.store(0, Ordering::Relaxed);
        mark_unhealthy(reason.as_str());
    }

    fn present_state_from_controlq(&mut self) -> PresentAsyncStateV1 {
        match self.controlq_state.observation() {
            GpuControlqObservationV1::Idle => PresentAsyncStateV1::Idle,
            GpuControlqObservationV1::Prepared(GpuControlqCompletionModeV1::AsyncPresent)
            | GpuControlqObservationV1::AvailPublished(GpuControlqCompletionModeV1::AsyncPresent)
            | GpuControlqObservationV1::NotifySubmitted(
                GpuControlqCompletionModeV1::AsyncPresent,
            )
            | GpuControlqObservationV1::UsedObservedAwaitingTerminal(
                GpuControlqCompletionModeV1::AsyncPresent,
            ) => PresentAsyncStateV1::InFlight,
            GpuControlqObservationV1::Completed {
                completion_mode: GpuControlqCompletionModeV1::AsyncPresent,
                expected_response_type,
                response_type,
            } => {
                if response_type == expected_response_type {
                    PresentAsyncStateV1::Completed
                } else {
                    self.controlq_state
                        .invalidate(GpuControlqFailureV1::AsyncExplicitErrorResponse);
                    PresentAsyncStateV1::Invalidated(
                        GpuControlqFailureV1::AsyncExplicitErrorResponse,
                    )
                }
            }
            GpuControlqObservationV1::Completed {
                completion_mode: GpuControlqCompletionModeV1::Synchronous,
                ..
            } => PresentAsyncStateV1::Idle,
            GpuControlqObservationV1::Indeterminate(reason)
            | GpuControlqObservationV1::Invalidated(reason) => {
                PresentAsyncStateV1::Invalidated(reason)
            }
            _ => {
                let reason = GpuControlqFailureV1::AsyncControlqOwnerMismatch;
                self.controlq_state.invalidate(reason);
                mark_unhealthy(reason.as_str());
                PresentAsyncStateV1::Invalidated(reason)
            }
        }
    }

    /// One terminal observation shared by scheduled polling and an explicitly
    /// time-bounded wait. A tight wait must not consume scheduling opportunities.
    fn observe_present_async_terminal_once(&mut self) -> PresentAsyncStateV1 {
        let before = self.present_state_from_controlq();
        #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
        if matches!(
            before,
            PresentAsyncStateV1::InFlight | PresentAsyncStateV1::Completed
        ) && repaint_barrier::reset_pending(self)
        {
            return PresentAsyncStateV1::InFlight;
        }
        if !matches!(before, PresentAsyncStateV1::InFlight) {
            return before;
        }
        self.poll_controlq_once();
        let state = self.present_state_from_controlq();
        #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
        if state == PresentAsyncStateV1::Completed && repaint_barrier::reset_pending(self) {
            // The old terminal response is not a publication. Leave its
            // transaction with the lifecycle owner for reset custody.
            return PresentAsyncStateV1::InFlight;
        }
        match state {
            PresentAsyncStateV1::Completed => {
                COMPLETED_SCANOUT_FLUSHES.fetch_add(1, Ordering::Release);
                PRESENT_ASYNC_COMPLETION_POLLS.store(0, Ordering::Relaxed);
                if let Some(pending) = self.controlq_state.take_completed_async_frame_digest() {
                    emit_guest_frame_digest_event(pending.present_count, pending.frame);
                }
            }
            PresentAsyncStateV1::InFlight
            | PresentAsyncStateV1::Idle
            | PresentAsyncStateV1::Invalidated(_) => {}
        }
        state
    }

    /// Scheduled observations retain their existing bounded opportunity count.
    fn poll_present_async_completion(&mut self) -> PresentAsyncStateV1 {
        let state = self.observe_present_async_terminal_once();
        if state == PresentAsyncStateV1::InFlight {
            let polls = PRESENT_ASYNC_COMPLETION_POLLS.fetch_add(1, Ordering::Relaxed) + 1;
            if polls >= RESP_POLL_LIMIT {
                self.controlq_indeterminate(
                    GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed,
                );
                return PresentAsyncStateV1::Invalidated(
                    GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed,
                );
            }
        }
        state
    }

    fn retire_completed_async_present(&mut self) -> bool {
        match self.controlq_state.observation() {
            GpuControlqObservationV1::Completed {
                completion_mode: GpuControlqCompletionModeV1::AsyncPresent,
                ..
            } => {
                self.controlq_state = GpuControlqStateV1::Idle;
                true
            }
            GpuControlqObservationV1::Idle => true,
            _ => false,
        }
    }

    fn wait_present_async_completion(&mut self, time_budget_ms: u64) -> bool {
        match self.observe_present_async_terminal_once() {
            PresentAsyncStateV1::Idle => return true,
            PresentAsyncStateV1::Completed => return self.retire_completed_async_present(),
            PresentAsyncStateV1::Invalidated(_) => return false,
            PresentAsyncStateV1::InFlight => {}
        }
        let budget_ms = time_budget_ms.max(1);
        let start_ms = orchestrator::monotonic_ms();
        let start_tsc = ui_runtime::rdtsc();
        let tsc_hz = framebuffer::hud_tsc_hz();
        let tsc_budget_cyc = if tsc_hz > 0 {
            tsc_hz.saturating_mul(budget_ms).saturating_div(1000)
        } else {
            0
        };
        let mut spins: u32 = 0;
        loop {
            match self.observe_present_async_terminal_once() {
                PresentAsyncStateV1::Idle => return true,
                PresentAsyncStateV1::Completed => {
                    return self.retire_completed_async_present();
                }
                PresentAsyncStateV1::Invalidated(reason) => {
                    crate::serial_println!(
                        "[GUI][GPU] present_async invalidated reason={}",
                        reason.as_str()
                    );
                    return false;
                }
                PresentAsyncStateV1::InFlight => {}
            }
            spins = spins.saturating_add(1);
            if (spins & 0x0f) == 0 {
                crate::drivers::virtio::poll_irq();
            }
            if spins >= RESP_SPIN_BEFORE_WAIT {
                submit_wait();
            } else {
                core::hint::spin_loop();
            }
            let budget_exhausted = if tsc_budget_cyc > 0 {
                ui_runtime::rdtsc().wrapping_sub(start_tsc) > tsc_budget_cyc
            } else {
                orchestrator::monotonic_ms().saturating_sub(start_ms) > budget_ms
            };
            if budget_exhausted {
                self.controlq_indeterminate(
                    GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed,
                );
                return false;
            }
        }
    }

    fn submit(&mut self, req_len: u32, resp_len: u32) -> bool {
        self.submit_with_budget(req_len, resp_len, SUBMIT_SPIN_LIMIT)
    }

    fn submit_with_budget(&mut self, req_len: u32, resp_len: u32, spin_limit: u32) -> bool {
        self.submit_with_budget_time(req_len, resp_len, spin_limit, SUBMIT_TIME_BUDGET_MS)
    }

    fn submit_with_budget_time(
        &mut self,
        req_len: u32,
        resp_len: u32,
        spin_limit: u32,
        time_budget_ms: u64,
    ) -> bool {
        if !self.wait_present_async_completion(time_budget_ms.max(SUBMIT_TIME_BUDGET_MS)) {
            return false;
        }
        if !self.begin_controlq_submission(
            req_len,
            resp_len,
            GpuControlqCompletionModeV1::Synchronous,
            None,
        ) {
            return false;
        }
        self.finish_synchronous_controlq(spin_limit, time_budget_ms)
    }

    fn finish_synchronous_controlq(&mut self, spin_limit: u32, time_budget_ms: u64) -> bool {
        let limit = spin_limit.max(1);
        let start_ms = orchestrator::monotonic_ms();
        let start_tsc = ui_runtime::rdtsc();
        let tsc_hz = framebuffer::hud_tsc_hz();
        let tsc_budget_cyc = if tsc_hz > 0 {
            tsc_hz.saturating_mul(time_budget_ms).saturating_div(1000)
        } else {
            0
        };
        let mut spins: u32 = 0;
        loop {
            match self.poll_controlq_once() {
                GpuControlqObservationV1::Completed { .. } => {
                    present_trace::completed(start_tsc);
                    return true;
                }
                GpuControlqObservationV1::Indeterminate(_)
                | GpuControlqObservationV1::Invalidated(_) => return false,
                GpuControlqObservationV1::Prepared(_)
                | GpuControlqObservationV1::AvailPublished(_)
                | GpuControlqObservationV1::NotifySubmitted(_)
                | GpuControlqObservationV1::UsedObservedAwaitingTerminal(_) => {}
                GpuControlqObservationV1::Idle => {
                    self.controlq_state
                        .invalidate(GpuControlqFailureV1::SubmissionLost);
                    return false;
                }
            }
            spins = spins.saturating_add(1);
            let budget_exhausted = spins >= limit
                || if tsc_budget_cyc > 0 {
                    ui_runtime::rdtsc().wrapping_sub(start_tsc) > tsc_budget_cyc
                } else {
                    orchestrator::monotonic_ms().saturating_sub(start_ms) > time_budget_ms
                };
            if budget_exhausted {
                self.controlq_indeterminate(GpuControlqFailureV1::TerminalCompletionUnconfirmed);
                return false;
            }
            if (spins & 0x0f) == 0 {
                crate::drivers::virtio::poll_irq();
            }
            if spins >= SUBMIT_SPIN_BEFORE_WAIT {
                submit_wait();
            } else {
                core::hint::spin_loop();
            }
        }
    }

    fn submit_nowait(
        &mut self,
        req_len: u32,
        resp_len: u32,
        async_frame_digest: Option<AsyncPresentFrameDigestPendingV1>,
    ) -> bool {
        self.begin_controlq_submission(
            req_len,
            resp_len,
            GpuControlqCompletionModeV1::AsyncPresent,
            async_frame_digest,
        )
    }

    /// The device's preferred mode for scanout 0: what its `xres`/`yres`
    /// named at start, and afterwards what the host window or viewer asks for.
    fn display_info_mode(&mut self) -> Option<(u32, u32)> {
        if !self.prepare_controlq_buffers(
            VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_CMD_GET_DISPLAY_INFO,
                ..VirtioGpuCtrlHdr::default()
            },
            1024,
        ) {
            return None;
        }
        if !self.submit(core::mem::size_of::<VirtioGpuCtrlHdr>() as u32, 1024) {
            return None;
        }
        let hdr = self.read_bound_completed_response();
        if hdr.type_ != VIRTIO_GPU_RESP_OK_DISPLAY_INFO {
            crate::serial_println!(
                "[GUI][GPU] get_display_info bad resp type=0x{:x}",
                hdr.type_
            );
            return None;
        }
        let resp = unsafe { ptr::read_volatile(self.resp_uva as *const VirtioGpuRespDisplayInfo) };
        // Scanout 0 is the one this driver sets. A disabled scanout reads as
        // an empty mode, which no caller takes.
        let first = resp.pmodes[0];
        let mode = if first.enabled != 0 {
            (first.r.width, first.r.height)
        } else {
            (0, 0)
        };
        crate::serial_println!(
            "[GUI][GPU] display_info scanout0 {}x{} enabled={}",
            mode.0,
            mode.1,
            first.enabled
        );
        Some(mode)
    }

    fn cmd_resource_create_2d(&mut self) -> bool {
        let req = VirtioGpuCmdResourceCreate2d {
            hdr: VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_CMD_RESOURCE_CREATE_2D,
                ..VirtioGpuCtrlHdr::default()
            },
            resource_id: self.resource_id,
            format: VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM,
            width: self.fb_pitch / 4,
            height: self.fb_h,
        };
        if !self.prepare_controlq_buffers(req, 64) {
            return false;
        }
        if !self.submit(
            core::mem::size_of::<VirtioGpuCmdResourceCreate2d>() as u32,
            64,
        ) {
            return false;
        }
        let hdr = self.read_bound_completed_response();
        if hdr.type_ != VIRTIO_GPU_RESP_OK_NODATA {
            crate::serial_println!(
                "[GUI][GPU] resource_create_2d bad resp type=0x{:x}",
                hdr.type_
            );
            return false;
        }
        true
    }

    fn cmd_resource_attach_backing_1(&mut self) -> bool {
        let req = VirtioGpuCmdResourceAttachBacking1 {
            hdr: VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING,
                ..VirtioGpuCtrlHdr::default()
            },
            resource_id: self.resource_id,
            nr_entries: 1,
            entry: VirtioGpuMemEntry {
                addr: self.fb_base_phys,
                length: self.fb_bytes,
                padding: 0,
            },
        };
        if !self.prepare_controlq_buffers(req, 64) {
            return false;
        }
        if !self.submit(
            core::mem::size_of::<VirtioGpuCmdResourceAttachBacking1>() as u32,
            64,
        ) {
            return false;
        }
        let hdr = self.read_bound_completed_response();
        if hdr.type_ != VIRTIO_GPU_RESP_OK_NODATA {
            crate::serial_println!("[GUI][GPU] attach_backing bad resp type=0x{:x}", hdr.type_);
            return false;
        }
        true
    }

    fn cmd_set_scanout(&mut self) -> bool {
        let req = VirtioGpuCmdSetScanout {
            hdr: VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_CMD_SET_SCANOUT,
                ..VirtioGpuCtrlHdr::default()
            },
            r: VirtioGpuRect {
                x: 0,
                y: 0,
                width: self.fb_w,
                height: self.fb_h,
            },
            scanout_id: 0,
            resource_id: self.resource_id,
        };
        if !self.prepare_controlq_buffers(req, 64) {
            return false;
        }
        if !self.submit(core::mem::size_of::<VirtioGpuCmdSetScanout>() as u32, 64) {
            crate::serial_println!("[GUI][GPU] set_scanout submit failed");
            return false;
        }
        let hdr = self.read_bound_completed_response();
        if hdr.type_ != VIRTIO_GPU_RESP_OK_NODATA {
            crate::serial_println!("[GUI][GPU] set_scanout bad resp type=0x{:x}", hdr.type_);
            return false;
        }
        self.scanout_set = true;
        self.scanout_resource_id = self.resource_id;
        if (self.scanout_w, self.scanout_h) != (self.fb_w, self.fb_h) {
            reset_present_stats_for_mode(self.fb_w, self.fb_h);
        }
        self.scanout_w = self.fb_w;
        self.scanout_h = self.fb_h;
        true
    }

    fn cmd_transfer_to_host_with_budget(
        &mut self,
        resource_id: u32,
        r: VirtioGpuRect,
        offset: u64,
        spin_limit: u32,
    ) -> bool {
        let bytes = (r.width as u64)
            .saturating_mul(r.height as u64)
            .saturating_mul(4);
        let budget_ms = transfer_time_budget_ms(bytes);
        let tsc_hz = framebuffer::hud_tsc_hz();
        let req_t = VirtioGpuCmdTransferToHost2d {
            hdr: VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D,
                ..VirtioGpuCtrlHdr::default()
            },
            r,
            offset,
            resource_id,
            padding: 0,
        };
        if !self.prepare_controlq_buffers(req_t, 64) {
            return false;
        }
        let submit_t0 = ui_runtime::rdtsc();
        if !self.submit_with_budget_time(
            core::mem::size_of::<VirtioGpuCmdTransferToHost2d>() as u32,
            64,
            spin_limit,
            budget_ms,
        ) {
            let submit_ms = tsc_delta_ms(ui_runtime::rdtsc().wrapping_sub(submit_t0), tsc_hz);
            self.stage_transfer_submit_ms = self.stage_transfer_submit_ms.saturating_add(submit_ms);
            self.stage_transfer_bytes = self.stage_transfer_bytes.saturating_add(bytes);
            log_gpu_stage("transfer_submit", submit_ms, bytes, r);
            return false;
        }
        let submit_ms = tsc_delta_ms(ui_runtime::rdtsc().wrapping_sub(submit_t0), tsc_hz);
        self.stage_transfer_submit_ms = self.stage_transfer_submit_ms.saturating_add(submit_ms);
        self.stage_transfer_bytes = self.stage_transfer_bytes.saturating_add(bytes);
        log_gpu_stage("transfer_submit", submit_ms, bytes, r);
        let resp_t0 = ui_runtime::rdtsc();
        let hdr = self.read_bound_completed_response();
        let resp_ms = tsc_delta_ms(ui_runtime::rdtsc().wrapping_sub(resp_t0), tsc_hz);
        self.stage_transfer_resp_ms = self.stage_transfer_resp_ms.saturating_add(resp_ms);
        log_gpu_stage("transfer_resp", resp_ms, bytes, r);
        if hdr.type_ != VIRTIO_GPU_RESP_OK_NODATA {
            return false;
        }
        true
    }

    fn cmd_transfer_to_host_rect_with_budget(&mut self, r: VirtioGpuRect, spin_limit: u32) -> bool {
        let bpp = self.fb_bpp.max(1) as u64;
        let pitch = if self.fb_pitch == 0 {
            (self.fb_w as u64).saturating_mul(bpp)
        } else {
            self.fb_pitch as u64
        };
        let offset = (r.y as u64)
            .saturating_mul(pitch)
            .saturating_add((r.x as u64).saturating_mul(bpp));
        if offset >= self.fb_bytes as u64 {
            log_once_present_fail("transfer_offset_oob", offset as u32);
            return false;
        }
        if !self.cmd_transfer_to_host_with_budget(self.resource_id, r, offset, spin_limit) {
            log_once_present_fail("transfer_submit", 0);
            return false;
        }
        true
    }

    fn cmd_transfer_flush(&mut self, r: VirtioGpuRect) -> bool {
        self.cmd_transfer_flush_with_budget(r, SUBMIT_SPIN_LIMIT)
    }

    fn cmd_transfer_flush_with_budget(&mut self, r: VirtioGpuRect, spin_limit: u32) -> bool {
        if !self.cmd_transfer_to_host_rect_with_budget(r, spin_limit) {
            return false;
        }
        self.cmd_resource_flush_with_budget(self.resource_id, r, spin_limit)
    }

    fn cmd_resource_flush_with_budget(
        &mut self,
        resource_id: u32,
        r: VirtioGpuRect,
        spin_limit: u32,
    ) -> bool {
        let bytes = (r.width as u64)
            .saturating_mul(r.height as u64)
            .saturating_mul(4);
        let budget_ms = transfer_time_budget_ms(bytes);
        let tsc_hz = framebuffer::hud_tsc_hz();
        let req_f = VirtioGpuCmdResourceFlush {
            hdr: VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_CMD_RESOURCE_FLUSH,
                ..VirtioGpuCtrlHdr::default()
            },
            r,
            resource_id,
            padding: 0,
        };
        if !self.prepare_controlq_buffers(req_f, 64) {
            return false;
        }
        let submit_t0 = ui_runtime::rdtsc();
        if !self.submit_with_budget_time(
            core::mem::size_of::<VirtioGpuCmdResourceFlush>() as u32,
            64,
            spin_limit,
            budget_ms,
        ) {
            let submit_ms = tsc_delta_ms(ui_runtime::rdtsc().wrapping_sub(submit_t0), tsc_hz);
            self.stage_flush_submit_ms = self.stage_flush_submit_ms.saturating_add(submit_ms);
            self.stage_flush_bytes = self.stage_flush_bytes.saturating_add(bytes);
            log_gpu_stage("flush_submit", submit_ms, bytes, r);
            return false;
        }
        let submit_ms = tsc_delta_ms(ui_runtime::rdtsc().wrapping_sub(submit_t0), tsc_hz);
        self.stage_flush_submit_ms = self.stage_flush_submit_ms.saturating_add(submit_ms);
        self.stage_flush_bytes = self.stage_flush_bytes.saturating_add(bytes);
        log_gpu_stage("flush_submit", submit_ms, bytes, r);
        let resp_t0 = ui_runtime::rdtsc();
        let hdr = self.read_bound_completed_response();
        let resp_ms = tsc_delta_ms(ui_runtime::rdtsc().wrapping_sub(resp_t0), tsc_hz);
        self.stage_flush_resp_ms = self.stage_flush_resp_ms.saturating_add(resp_ms);
        log_gpu_stage("flush_resp", resp_ms, bytes, r);
        hdr.type_ == VIRTIO_GPU_RESP_OK_NODATA
    }

    fn cmd_resource_flush_async(
        &mut self,
        resource_id: u32,
        r: VirtioGpuRect,
        async_frame_digest: Option<AsyncPresentFrameDigestPendingV1>,
    ) -> bool {
        let bytes = (r.width as u64)
            .saturating_mul(r.height as u64)
            .saturating_mul(4);
        let tsc_hz = framebuffer::hud_tsc_hz();
        let req_f = VirtioGpuCmdResourceFlush {
            hdr: VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_CMD_RESOURCE_FLUSH,
                ..VirtioGpuCtrlHdr::default()
            },
            r,
            resource_id,
            padding: 0,
        };
        if !self.prepare_controlq_buffers(req_f, 64) {
            return false;
        }
        let submit_t0 = ui_runtime::rdtsc();
        if !self.submit_nowait(
            core::mem::size_of::<VirtioGpuCmdResourceFlush>() as u32,
            64,
            async_frame_digest,
        ) {
            return false;
        }
        PRESENT_ASYNC_COMPLETION_POLLS.store(0, Ordering::Relaxed);
        let submit_ms = tsc_delta_ms(ui_runtime::rdtsc().wrapping_sub(submit_t0), tsc_hz);
        self.stage_flush_submit_ms = self.stage_flush_submit_ms.saturating_add(submit_ms);
        self.stage_flush_bytes = self.stage_flush_bytes.saturating_add(bytes);
        log_gpu_stage("flush_submit", submit_ms, bytes, r);
        true
    }

    fn scanout_is_framebuffer(&self) -> bool {
        self.scanout_resource_id == self.resource_id && self.scanout_win == 0
    }
    /// A display that changed size has its new output, and the scanout still
    /// shows the old one until the new one holds a frame.
    fn output_handover_pending(&self) -> bool {
        self.scanout_set && self.scanout_win == 0 && self.scanout_resource_id != self.resource_id
    }
}

fn setup_queue(
    common: *mut VirtioPciCommonCfg,
    queue_cpu: u64,
    base_phys: u64,
    desc_uva: u64,
    avail_uva: u64,
    used_uva: u64,
) -> u16 {
    let Some(desc_phys) = queue_dma_address_v1(
        queue_cpu,
        base_phys,
        desc_uva,
        core::mem::size_of::<VirtqDesc>() as u64 * GPU_QUEUE_SIZE as u64,
    ) else {
        return 0;
    };
    let Some(avail_phys) = queue_dma_address_v1(
        queue_cpu,
        base_phys,
        avail_uva,
        core::mem::size_of::<VirtqAvail>() as u64,
    ) else {
        return 0;
    };
    let Some(used_phys) = queue_dma_address_v1(
        queue_cpu,
        base_phys,
        used_uva,
        core::mem::size_of::<VirtqUsed>() as u64,
    ) else {
        return 0;
    };
    unsafe {
        ptr::write_volatile(addr_of_mut!((*common).queue_select), 0);
        fence(Ordering::SeqCst);
        if ptr::read_volatile(addr_of!((*common).queue_enable)) != 0 {
            return 0;
        }
        let qmax = ptr::read_volatile(addr_of!((*common).queue_size));
        if qmax == 0 {
            return 0;
        }
        let qsz = core::cmp::min(qmax, GPU_QUEUE_SIZE);
        ptr::write_volatile(addr_of_mut!((*common).queue_size), qsz);

        store_split_64(
            addr_of_mut!((*common).queue_desc_lo),
            addr_of_mut!((*common).queue_desc_hi),
            desc_phys,
        );
        store_split_64(
            addr_of_mut!((*common).queue_avail_lo),
            addr_of_mut!((*common).queue_avail_hi),
            avail_phys,
        );
        store_split_64(
            addr_of_mut!((*common).queue_used_lo),
            addr_of_mut!((*common).queue_used_hi),
            used_phys,
        );

        ptr::write_volatile(addr_of_mut!((*common).queue_enable), 1);
        fence(Ordering::SeqCst);
        if ptr::read_volatile(addr_of!((*common).queue_enable)) != 1 {
            return 0;
        }
        qsz
    }
}

fn setup_queue_mmio(
    regs: *mut VirtioMmioRegs,
    queue_cpu: u64,
    base_phys: u64,
    desc_uva: u64,
    avail_uva: u64,
    used_uva: u64,
) -> u16 {
    let Some(desc_phys) = queue_dma_address_v1(
        queue_cpu,
        base_phys,
        desc_uva,
        core::mem::size_of::<VirtqDesc>() as u64 * GPU_QUEUE_SIZE as u64,
    ) else {
        return 0;
    };
    let Some(avail_phys) = queue_dma_address_v1(
        queue_cpu,
        base_phys,
        avail_uva,
        core::mem::size_of::<VirtqAvail>() as u64,
    ) else {
        return 0;
    };
    let Some(used_phys) = queue_dma_address_v1(
        queue_cpu,
        base_phys,
        used_uva,
        core::mem::size_of::<VirtqUsed>() as u64,
    ) else {
        return 0;
    };
    unsafe {
        ptr::write_volatile(addr_of_mut!((*regs).queue_sel), 0);
        fence(Ordering::SeqCst);
        if ptr::read_volatile(addr_of!((*regs).queue_ready)) != 0 {
            return 0;
        }
        let qmax = ptr::read_volatile(addr_of!((*regs).queue_num_max)) as u16;
        if qmax == 0 {
            return 0;
        }
        let qsz = core::cmp::min(qmax, GPU_QUEUE_SIZE);
        ptr::write_volatile(addr_of_mut!((*regs).queue_num), qsz as u32);

        store_split_64(
            addr_of_mut!((*regs).queue_desc_low),
            addr_of_mut!((*regs).queue_desc_high),
            desc_phys,
        );
        store_split_64(
            addr_of_mut!((*regs).queue_avail_low),
            addr_of_mut!((*regs).queue_avail_high),
            avail_phys,
        );
        store_split_64(
            addr_of_mut!((*regs).queue_used_low),
            addr_of_mut!((*regs).queue_used_high),
            used_phys,
        );
        ptr::write_volatile(addr_of_mut!((*regs).queue_ready), 1);
        fence(Ordering::SeqCst);
        if ptr::read_volatile(addr_of!((*regs).queue_ready)) != 1 {
            return 0;
        }
        qsz
    }
}

#[cfg(test)]
mod controlq_fsm_tests {
    use super::*;
    use alloc::boxed::Box;

    fn submission(mode: GpuControlqCompletionModeV1) -> GpuControlqSubmissionV1 {
        GpuControlqSubmissionV1 {
            request_type: VIRTIO_GPU_CMD_RESOURCE_FLUSH,
            expected_response_type: VIRTIO_GPU_RESP_OK_NODATA,
            response_class: GpuControlqResponseClassV1::NoData,
            fence_id: 41,
            avail_idx: 7,
            expected_used_idx: 1,
            expected_head_id: 0,
            lifecycle_generation: 7,
            completion_mode: mode,
        }
    }

    fn notify_receipt() -> GpuQueueNotifyReceiptV1 {
        GpuQueueNotifyReceiptV1 {
            transport: GpuQueueNotifyTransportV1::MmioModern,
            queue_index: 0,
            byte_offset: 0,
        }
    }

    fn used_receipt() -> GpuControlqUsedReceiptV1 {
        GpuControlqUsedReceiptV1 {
            lifecycle_generation: 7,
            used_idx: 1,
            head_id: 0,
            len: core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            fence_id: 41,
            response_type: VIRTIO_GPU_RESP_OK_NODATA,
        }
    }

    fn async_frame_digest(frame_id: u64) -> AsyncPresentFrameDigestPendingV1 {
        AsyncPresentFrameDigestPendingV1 {
            present_count: frame_id,
            frame: GuestFrameDigestPending {
                win_id: 7,
                frame_id,
                width: 64,
                height: 48,
                stride_bytes: 256,
                damage_rect_count: 1,
                damage_bytes: 64 * 48 * 4,
                source: GUEST_FRAME_DIGEST_SOURCE_FRAMEBUFFER_PRESENT_DAMAGE,
                digest: [0x5a; 32],
            },
        }
    }

    #[test]
    fn async_frame_digest_moves_out_of_exact_terminal_transaction_once() {
        let mut state = GpuControlqStateV1::Idle;
        assert!(state.begin_owned(
            submission(GpuControlqCompletionModeV1::AsyncPresent),
            Some(async_frame_digest(71)),
        ));
        assert!(state.mark_avail_published());
        assert!(state.mark_notify_submitted(notify_receipt()));
        assert!(state.take_completed_async_frame_digest().is_none());
        assert!(state.observe_used(used_receipt()));
        assert!(state.complete_bound(VIRTIO_GPU_RESP_OK_NODATA));

        let completed = state
            .take_completed_async_frame_digest()
            .expect("exact async completion owns digest");
        assert_eq!(completed.present_count, 71);
        assert_eq!(completed.frame.frame_id, 71);
        assert!(state.take_completed_async_frame_digest().is_none());
    }

    #[test]
    fn invalidated_async_digest_cannot_leak_into_a_later_transaction() {
        let mut state = GpuControlqStateV1::Idle;
        assert!(state.begin_owned(
            submission(GpuControlqCompletionModeV1::AsyncPresent),
            Some(async_frame_digest(81)),
        ));
        assert!(state.mark_avail_published());
        assert!(state.mark_notify_submitted(notify_receipt()));
        assert!(state.make_indeterminate(GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed));
        assert!(state.take_completed_async_frame_digest().is_none());
        assert!(!state.begin(submission(GpuControlqCompletionModeV1::AsyncPresent)));

        state = GpuControlqStateV1::Idle;
        assert!(state.begin(submission(GpuControlqCompletionModeV1::AsyncPresent)));
        assert!(state.mark_avail_published());
        assert!(state.mark_notify_submitted(notify_receipt()));
        assert!(state.observe_used(used_receipt()));
        assert!(state.complete_bound(VIRTIO_GPU_RESP_OK_NODATA));
        assert!(state.take_completed_async_frame_digest().is_none());
    }

    #[test]
    fn synchronous_transaction_cannot_accept_async_frame_digest_custody() {
        let mut state = GpuControlqStateV1::Idle;
        assert!(!state.begin_owned(
            submission(GpuControlqCompletionModeV1::Synchronous),
            Some(async_frame_digest(91)),
        ));
        assert!(matches!(state, GpuControlqStateV1::Idle));
    }

    #[test]
    fn used_without_terminal_response_never_unlocks_descriptor_reuse() {
        let mut state = GpuControlqStateV1::Idle;
        assert!(state.begin(submission(GpuControlqCompletionModeV1::Synchronous)));
        assert!(state.mark_avail_published());
        assert!(state.mark_notify_submitted(notify_receipt()));
        assert!(state.observe_used(used_receipt()));
        assert!(matches!(
            &state,
            GpuControlqStateV1::UsedObservedAwaitingTerminal(_)
        ));
        assert!(!state.descriptor_reuse_permitted());
        assert!(state.make_indeterminate(GpuControlqFailureV1::TerminalCompletionUnconfirmed));
        assert!(!state.descriptor_reuse_permitted());
        assert!(!state.begin(submission(GpuControlqCompletionModeV1::Synchronous)));
    }

    #[test]
    fn async_completion_cannot_be_retired_by_a_new_sync_submission() {
        let mut state = GpuControlqStateV1::Idle;
        assert!(state.begin(submission(GpuControlqCompletionModeV1::AsyncPresent)));
        assert!(state.mark_avail_published());
        assert!(state.mark_notify_submitted(notify_receipt()));
        assert!(state.observe_used(used_receipt()));
        assert!(state.complete_bound(VIRTIO_GPU_RESP_OK_NODATA));
        assert!(matches!(&state, GpuControlqStateV1::Completed { .. }));
        assert!(!state.begin(submission(GpuControlqCompletionModeV1::Synchronous)));
    }

    #[test]
    fn missing_used_transition_enters_indeterminate_without_reuse() {
        let mut state = GpuControlqStateV1::Idle;
        assert!(state.begin(submission(GpuControlqCompletionModeV1::Synchronous)));
        assert!(state.mark_avail_published());
        assert!(state.mark_notify_submitted(notify_receipt()));
        assert!(state.make_indeterminate(GpuControlqFailureV1::TerminalCompletionUnconfirmed));
        assert!(matches!(&state, GpuControlqStateV1::Indeterminate { .. }));
        assert!(!state.descriptor_reuse_permitted());
        assert!(!state.begin(submission(GpuControlqCompletionModeV1::Synchronous)));
    }

    pub(super) struct FakeGpuQueueV1 {
        pub(super) runtime: GpuRuntime,
        _desc: Box<[VirtqDesc; GPU_QUEUE_SIZE as usize]>,
        avail: Box<VirtqAvail>,
        pub(super) used: Box<VirtqUsed>,
        pub(super) req: Box<[u64; virgl_composition::DESKTOP_COMMAND_BYTES / 8]>,
        pub(super) resp: Box<[u64; 128]>,
        _mmio: Box<VirtioMmioRegs>,
    }

    #[test]
    fn largest_control_packets_use_only_their_reserved_parts_of_the_split_ring() {
        // Use one aligned allocation for request, response and both rings.
        // The guard bytes must stay intact even at the exact wire limits.
        let mut pages = Box::new([0u64; VRING_PAGES * 4096 / 8]);
        let base = pages.as_mut_ptr() as usize;
        let (desc, avail, used, req, resp, _, _) = layout_vring(base, 0x8000);
        let mut fake = FakeGpuQueueV1::new();
        let r = &mut fake.runtime;
        r.desc_uva = desc;
        r.avail_uva = avail;
        r.used_uva = used;
        r.req_uva = req;
        r.resp_uva = resp;
        let payload = [0x53; GPU_REQUEST_BYTES + 1];
        // A zero used and available index matches the idle fixture.
        unsafe {
            core::ptr::write_bytes(resp, 0xa6, GPU_RESPONSE_BYTES);
        }
        let before = *pages;
        assert!(!r.prepare_controlq_packet(
            payload.as_ptr(),
            GPU_REQUEST_BYTES + 1,
            1,
            GPU_RESPONSE_BYTES
        ));
        assert!(!r.prepare_controlq_packet(
            payload.as_ptr(),
            GPU_REQUEST_BYTES,
            1,
            GPU_RESPONSE_BYTES + 1
        ));
        assert_eq!(*pages, before);
        assert!(r.prepare_controlq_packet(
            payload.as_ptr(),
            GPU_REQUEST_BYTES,
            1,
            GPU_RESPONSE_BYTES
        ));
        let request = req as usize - base;
        let response = resp as usize - base;
        for (i, &word) in pages.iter().enumerate() {
            for (j, b) in word.to_ne_bytes().into_iter().enumerate() {
                let at = 8 * i + j;
                let inside = (request..request + GPU_REQUEST_BYTES).contains(&at);
                if (response..response + GPU_RESPONSE_BYTES).contains(&at) {
                    assert!(!inside);
                }
                assert_eq!(b, if inside { 0x53 } else { 0 }, "offset {at}");
            }
        }
    }

    #[test]
    fn every_gpu_command_preserves_device_owned_buffers_before_reuse_is_rejected() {
        for state in 0..3 {
            for command in 0..7 {
                let mut fake = FakeGpuQueueV1::new();
                assert!(fake.begin_flush());
                if state == 1 {
                    fake.runtime
                        .controlq_state
                        .make_indeterminate(GpuControlqFailureV1::TerminalCompletionUnconfirmed);
                } else if state == 2 {
                    fake.runtime
                        .controlq_state
                        .invalidate(GpuControlqFailureV1::DeviceResetReceipt);
                }
                let before_request = *fake.req;
                fake.resp.fill(0xa5a5_1234_9876_55aa);
                let before_response = *fake.resp;
                let rect = VirtioGpuRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                };
                let accepted = match command {
                    0 => fake.runtime.display_info_mode().is_some(),
                    1 => fake.runtime.cmd_resource_create_2d(),
                    2 => fake.runtime.cmd_resource_attach_backing_1(),
                    3 => fake.runtime.cmd_set_scanout(),
                    4 => fake.runtime.cmd_transfer_to_host_with_budget(1, rect, 0, 1),
                    5 => fake.runtime.cmd_resource_flush_with_budget(1, rect, 1),
                    _ => fake.runtime.cmd_resource_flush_async(1, rect, None),
                };
                assert!(
                    !accepted,
                    "command {command} must reject owned state {state}"
                );
                assert_eq!(*fake.req, before_request, "request mutated before terminal");
                assert_eq!(
                    *fake.resp, before_response,
                    "response cleared before terminal"
                );
                assert_eq!(fake.runtime.driver_avail_idx, 1);
            }
        }
    }

    #[test]
    fn preparation_checks_actual_terminal_and_indices_before_buffer_mutation() {
        for drift in 0..5 {
            let mut fake = FakeGpuQueueV1::new();
            assert!(fake.begin_flush());
            let first_fence = fake.fence_id();
            fake.publish_used(
                0,
                core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
                first_fence,
                1,
            );
            assert!(matches!(
                fake.runtime.poll_controlq_once(),
                GpuControlqObservationV1::Completed { .. }
            ));
            unsafe {
                match drift {
                    0 => ptr::write_volatile(addr_of_mut!((*fake.avail).idx), 0),
                    1 => ptr::write_volatile(addr_of_mut!((*fake.used).idx), 2),
                    2 => (*fake.resp.as_mut_ptr().cast::<VirtioGpuCtrlHdr>()).fence_id += 1,
                    3 => fake.runtime.lifecycle_generation = 0,
                    _ => fake.runtime.controlq_next_fence_id = u64::MAX,
                }
            }
            let before_request = *fake.req;
            let before_response = *fake.resp;
            assert!(!fake.runtime.prepare_controlq_buffers(
                VirtioGpuCtrlHdr {
                    type_: VIRTIO_GPU_CMD_GET_DISPLAY_INFO,
                    ..VirtioGpuCtrlHdr::default()
                },
                1024
            ));
            assert_eq!(*fake.req, before_request);
            assert_eq!(*fake.resp, before_response);
        }
        let mut fake = FakeGpuQueueV1::new();
        assert!(fake.begin_flush());
        let first_fence = fake.fence_id();
        fake.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            first_fence,
            1,
        );
        assert!(matches!(
            fake.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Completed { .. }
        ));
        assert!(fake.runtime.prepare_controlq_buffers(
            VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_CMD_GET_DISPLAY_INFO,
                ..VirtioGpuCtrlHdr::default()
            },
            1024
        ));
        let request = fake.runtime.read_resp_hdr();
        assert_eq!(request.type_, 0);
        let next = unsafe { ptr::read_volatile(fake.req.as_ptr().cast::<VirtioGpuCtrlHdr>()) };
        assert_eq!(next.type_, VIRTIO_GPU_CMD_GET_DISPLAY_INFO);
        assert_eq!(next.fence_id, 0);
    }

    #[test]
    fn scanout_count_advances_only_on_the_first_observed_successful_flush() {
        let mut fake = FakeGpuQueueV1::new();
        let rect = VirtioGpuRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        assert!(fake.runtime.cmd_resource_flush_async(1, rect, None));
        let before = completed_scanout_flushes().0;
        assert_eq!(
            fake.runtime.observe_present_async_terminal_once(),
            PresentAsyncStateV1::InFlight
        );
        assert_eq!(completed_scanout_flushes().0, before);
        fake.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            fake.fence_id(),
            1,
        );
        for _ in 0..2 {
            assert_eq!(
                fake.runtime.observe_present_async_terminal_once(),
                PresentAsyncStateV1::Completed
            );
        }
        assert_eq!(completed_scanout_flushes().0, before + 1);
    }

    #[test]
    fn display_mode_keeps_row_padding_outside_the_visible_reservation() {
        let mut fake = FakeGpuQueueV1::new();
        assert_eq!(fake.runtime.display_reservation(), None);
        let layout = GpuDmaBackingLayoutV1::for_framebuffer(1366, 768, 5504).unwrap();
        fake.runtime.backing =
            GpuBackingViewV1::new(layout, 0x1000, 0x8000, layout.total_pages() as u64);
        fake.runtime.fb_pitch = 5504;
        fake.runtime.fb_bytes = 5504 * 768;
        fake.runtime.fb_w = 1024;
        fake.runtime.fb_h = 720;
        let reserved = fake.runtime.display_reservation().unwrap();
        assert_eq!(reserved, (1366, 768));
        assert_eq!(
            display_mode_within((1376, 800), reserved),
            Some((1366, 768))
        );
    }

    #[test]
    fn display_mode_observes_the_previous_async_frame_before_reusing_its_queue() {
        let mut fake = FakeGpuQueueV1::new();
        let rect = VirtioGpuRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        assert!(fake.runtime.cmd_resource_flush_async(1, rect, None));
        let before_request = *fake.req;
        let before_response = *fake.resp;
        let before_count = completed_scanout_flushes().0;
        assert!(!fake.runtime.display_mode_queue_ready());
        assert_eq!(*fake.req, before_request);
        assert_eq!(*fake.resp, before_response);

        fake.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            fake.fence_id(),
            1,
        );
        assert!(fake.runtime.display_mode_queue_ready());
        assert_eq!(completed_scanout_flushes().0, before_count + 1);
        assert!(fake.runtime.display_mode_queue_ready());
        assert_eq!(completed_scanout_flushes().0, before_count + 1);
        assert_eq!(
            fake.runtime.controlq_state.observation(),
            GpuControlqObservationV1::Idle
        );
    }

    #[test]
    fn delayed_async_terminal_owns_buffers_and_only_known_completion_allows_next_write() {
        for completed in [false, true] {
            let mut fake = FakeGpuQueueV1::new();
            let rect = VirtioGpuRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            };
            assert!(fake.runtime.cmd_resource_flush_async(1, rect, None));
            let fence_id = fake.fence_id();
            let before_request = *fake.req;
            if completed {
                fake.publish_used(
                    0,
                    core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
                    fence_id,
                    1,
                );
            }
            let before_response = *fake.resp;
            let next = fake.runtime.prepare_controlq_buffers(
                VirtioGpuCtrlHdr {
                    type_: VIRTIO_GPU_CMD_GET_DISPLAY_INFO,
                    ..VirtioGpuCtrlHdr::default()
                },
                1024,
            );
            assert_eq!(next, completed);
            if completed {
                assert_eq!(fake.runtime.last_used_idx, 1);
                assert_eq!(
                    fake.runtime.controlq_state.observation(),
                    GpuControlqObservationV1::Idle
                );
                assert_ne!(*fake.req, before_request);
                assert_eq!(*fake.resp, [0; 128]);
            } else {
                assert_eq!(fake.runtime.last_used_idx, 0);
                assert_eq!(*fake.req, before_request);
                assert_eq!(*fake.resp, before_response);
                assert!(!fake.runtime.controlq_state.descriptor_reuse_permitted());
            }
        }
    }

    impl FakeGpuQueueV1 {
        pub(super) fn new() -> Self {
            let mut desc = Box::new([VirtqDesc::default(); GPU_QUEUE_SIZE as usize]);
            let mut avail = Box::new(VirtqAvail::default());
            let mut used = Box::new(VirtqUsed::default());
            let mut req = Box::new([0u64; virgl_composition::DESKTOP_COMMAND_BYTES / 8]);
            let mut resp = Box::new([0u64; 128]);
            let mut mmio: Box<VirtioMmioRegs> = Box::new(unsafe { core::mem::zeroed() });
            let runtime = GpuRuntime {
                common: core::ptr::null_mut(),
                notify_base: core::ptr::null_mut(),
                notify_mult: 0,
                notify_len: 0,
                mmio_regs: &mut *mmio,
                use_mmio_notify: true,
                desc_uva: desc.as_mut_ptr(),
                avail_uva: &mut *avail,
                used_uva: &mut *used,
                base_uva: 0,
                base_phys: 0,
                queue_size: GPU_QUEUE_SIZE,
                driver_avail_idx: 0,
                last_used_idx: 0,
                req_uva: req.as_mut_ptr().cast::<u8>(),
                resp_uva: resp.as_mut_ptr().cast::<u8>(),
                req_phys: 0x1000,
                resp_phys: 0x2000,
                backing: None,
                fb_base_uva: 0,
                fb_base_phys: 0,
                fb_bytes: 0,
                fb_w: 1,
                fb_h: 1,
                fb_pitch: 4,
                fb_bpp: 4,
                resource_id: 1,
                scanout_resource_id: 1,
                scanout_w: 1,
                scanout_h: 1,
                scanout_win: 0,
                scanout_set: true,
                stage_transfer_submit_ms: 0,
                stage_transfer_resp_ms: 0,
                stage_transfer_bytes: 0,
                stage_flush_submit_ms: 0,
                stage_flush_resp_ms: 0,
                stage_flush_bytes: 0,
                controlq_state: GpuControlqStateV1::Idle,
                controlq_next_fence_id: 0,
                controlq_last_owned_fence_id: 0,
                present_async_pending: None,
                lifecycle_generation: 7,
                lifecycle_custody: None,
                render_path: GpuRenderPathV1::Cpu2d,
                negotiated_features: VIRTIO_F_VERSION_1 | VIRTIO_F_ACCESS_PLATFORM,
                virgl_clear: None,
                virgl_clear_receipt: None,
                dawn_backdrop: None,
                dawn_ui_pixels: alloc::vec::Vec::new(),
                dawn_flight: None,
                dawn_resident_grains: None,
                dawn_trail: alloc::vec::Vec::new(),
                dawn_boot_resident: None,
                dawn_pending_damage: None,
                virgl_caps_v1: None,
                virgl_composition: None,
            };
            Self {
                runtime,
                _desc: desc,
                avail,
                used,
                req,
                resp,
                _mmio: mmio,
            }
        }

        fn begin_flush(&mut self) -> bool {
            unsafe {
                ptr::write_volatile(
                    self.req.as_mut_ptr().cast::<VirtioGpuCtrlHdr>(),
                    VirtioGpuCtrlHdr {
                        type_: VIRTIO_GPU_CMD_RESOURCE_FLUSH,
                        ..VirtioGpuCtrlHdr::default()
                    },
                );
            }
            self.runtime.begin_controlq_submission(
                core::mem::size_of::<VirtioGpuCmdResourceFlush>() as u32,
                64,
                GpuControlqCompletionModeV1::Synchronous,
                None,
            )
        }

        fn fence_id(&self) -> u64 {
            self.runtime
                .controlq_state
                .submission()
                .expect("submission")
                .fence_id
        }

        fn publish_used(&mut self, id: u32, len: u32, fence_id: u64, used_idx: u16) {
            self.publish_used_with_type(id, len, fence_id, used_idx, VIRTIO_GPU_RESP_OK_NODATA);
        }

        fn publish_used_with_type(
            &mut self,
            id: u32,
            len: u32,
            fence_id: u64,
            used_idx: u16,
            response_type: u32,
        ) {
            unsafe {
                ptr::write_volatile(
                    self.resp.as_mut_ptr().cast::<VirtioGpuCtrlHdr>(),
                    VirtioGpuCtrlHdr {
                        type_: response_type,
                        flags: VIRTIO_GPU_FLAG_FENCE,
                        fence_id,
                        ..VirtioGpuCtrlHdr::default()
                    },
                );
                let ring = addr_of_mut!((*self.used).ring) as *mut VirtqUsedElem;
                ptr::write_volatile(ring, VirtqUsedElem { id, len });
                ptr::write_volatile(addr_of_mut!((*self.used).idx), used_idx);
            }
        }
    }

    fn install_fixture_virgl(fake: &mut FakeGpuQueueV1) {
        fake.runtime.render_path = GpuRenderPathV1::VirglClearRequired;
        fake.runtime.negotiated_features |= VIRTIO_GPU_F_VIRGL;
        fake.runtime.virgl_clear = Some(
            virgl::ClearReadback::new(fake.runtime.negotiated_features, 7, 1, 2, 0x3000, 4096)
                .unwrap(),
        );
    }

    fn fixture_virgl_used(fake: &mut FakeGpuQueueV1, command: virgl::Command) {
        let bytes = unsafe { slice::from_raw_parts_mut(fake.resp.as_mut_ptr().cast::<u8>(), 1024) };
        bytes.fill(0);
        let mut word = |offset: usize, value: u32| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes())
        };
        word(0, command.response_type);
        word(4, 1);
        word(16, command.context_id);
        if command.response_type == 0x1102 {
            word(24, 1);
            word(28, 1);
            word(32, virgl::CAPSET_BYTES as u32);
        } else if command.response_type == 0x1103 {
            word(24, 1);
            word(24 + 68, 2);
            word(24 + 280, 1);
        }
        bytes[8..16].copy_from_slice(&command.fence_id.to_le_bytes());
        unsafe {
            let ring = addr_of_mut!((*fake.used).ring) as *mut VirtqUsedElem;
            ptr::write_volatile(
                ring.add(fake.runtime.last_used_idx as usize % GPU_QUEUE_SIZE as usize),
                VirtqUsedElem {
                    id: 0,
                    len: command.response_bytes as u32,
                },
            );
            ptr::write_volatile(
                addr_of_mut!((*fake.used).idx),
                fake.runtime.last_used_idx.wrapping_add(1),
            );
        }
    }

    #[test]
    fn explicit_virgl_feature_selection_has_no_cpu_fallback_or_ambient_features() {
        let base = VIRTIO_F_VERSION_1 | VIRTIO_F_ACCESS_PLATFORM;
        assert_eq!(
            required_gpu_features_v1(base | 1 | 0x1e, true, GpuRenderPathV1::Cpu2d),
            Some(base)
        );
        assert_eq!(
            required_gpu_features_v1(base, true, GpuRenderPathV1::VirglClearRequired),
            None
        );
        assert_eq!(
            required_gpu_features_v1(base | 1 | 0x1e, true, GpuRenderPathV1::VirglClearRequired),
            Some(base | 1)
        );
        for features in [
            1,
            base & !VIRTIO_F_VERSION_1 | 1,
            base & !VIRTIO_F_ACCESS_PLATFORM | 1,
        ] {
            assert_eq!(
                required_gpu_features_v1(features, true, GpuRenderPathV1::VirglClearRequired),
                None
            );
        }
        assert_eq!(
            required_gpu_features_v1(base | 1, false, GpuRenderPathV1::VirglClearRequired),
            None
        );
    }

    #[test]
    fn virgl_adapter_requires_actual_controlq_receipts_for_all_twelve_operations() {
        let mut fake = FakeGpuQueueV1::new();
        install_fixture_virgl(&mut fake);
        for _ in 0..13 {
            let phase = fake.runtime.virgl_clear.as_ref().unwrap().phase();
            if phase == virgl::Phase::VerifyPixels {
                fake.runtime
                    .virgl_clear
                    .as_mut()
                    .unwrap()
                    .verify_pixels(7, &[0, 0, 255, 255].repeat(64))
                    .unwrap();
                continue;
            }
            let command = fake.runtime.begin_virgl_command().unwrap();
            assert_eq!(
                fake.runtime.complete_virgl_command(command),
                Err(virgl::Error::QueueUnavailable)
            );
            fixture_virgl_used(&mut fake, command);
            assert!(matches!(
                fake.runtime.poll_controlq_once(),
                GpuControlqObservationV1::Completed { .. }
            ));
            assert_eq!(
                fake.runtime.complete_virgl_command(command).unwrap().0,
                phase
            );
        }
        assert_eq!(fake.runtime.last_used_idx, 12);
        assert_eq!(
            fake.runtime.virgl_clear.as_ref().unwrap().phase(),
            virgl::Phase::Closed
        );
        assert!(
            fake.runtime
                .virgl_clear
                .as_ref()
                .unwrap()
                .completed_fences()
                .is_some()
        );
        // Host-authored fixture bytes are not actual GPU/guest observations.
        assert!(fake.runtime.virgl_clear_receipt.is_none());
    }

    #[test]
    fn virgl_adapter_rejects_tampered_request_before_avail_and_fence_replay() {
        let mut fake = FakeGpuQueueV1::new();
        install_fixture_virgl(&mut fake);
        let fence = fake.runtime.next_controlq_fence_id().unwrap();
        let command = fake
            .runtime
            .virgl_clear
            .as_mut()
            .unwrap()
            .begin(fence)
            .unwrap();
        let mut bytes = [0u8; 128];
        bytes[..command.bytes().len()].copy_from_slice(command.bytes());
        assert!(
            fake.runtime
                .prepare_controlq_buffers(bytes, command.response_bytes)
        );
        unsafe {
            ptr::write_volatile(fake.runtime.req_uva.add(24), 1);
        }
        assert!(!fake.runtime.begin_controlq_submission_with_fence(
            32,
            40,
            GpuControlqCompletionModeV1::Synchronous,
            None,
            Some(fence)
        ));
        assert_eq!(fake.runtime.driver_avail_idx, 0);
        assert_eq!(fake.runtime.last_used_idx, 0);
        assert_eq!(
            fake.runtime
                .virgl_clear
                .as_ref()
                .unwrap()
                .pending()
                .unwrap()
                .fence_id,
            fence
        );

        let mut fake = FakeGpuQueueV1::new();
        install_fixture_virgl(&mut fake);
        let command = fake.runtime.begin_virgl_command().unwrap();
        fixture_virgl_used(&mut fake, command);
        assert!(matches!(
            fake.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Completed { .. }
        ));
        let mut bytes = [0u8; 128];
        bytes[..command.bytes().len()].copy_from_slice(command.bytes());
        assert!(fake.runtime.prepare_controlq_buffers(bytes, 40));
        assert!(!fake.runtime.begin_controlq_submission_with_fence(
            32,
            40,
            GpuControlqCompletionModeV1::Synchronous,
            None,
            Some(command.fence_id)
        ));
        assert_eq!(fake.runtime.driver_avail_idx, 1); // second publication forbidden
    }

    #[test]
    fn pending_virgl_attach_backing_checks_iova_length_and_any_opcode() {
        for tamper in 0..4 {
            let mut fake = FakeGpuQueueV1::new();
            install_fixture_virgl(&mut fake);
            for _ in 0..4 {
                let command = fake.runtime.begin_virgl_command().unwrap();
                fixture_virgl_used(&mut fake, command);
                assert!(matches!(
                    fake.runtime.poll_controlq_once(),
                    GpuControlqObservationV1::Completed { .. }
                ));
                fake.runtime.complete_virgl_command(command).unwrap();
            }
            assert_eq!(
                fake.runtime.virgl_clear.as_ref().unwrap().phase(),
                virgl::Phase::AttachBacking
            );
            let fence = fake.runtime.next_controlq_fence_id().unwrap();
            let command = fake
                .runtime
                .virgl_clear
                .as_mut()
                .unwrap()
                .begin(fence)
                .unwrap();
            let mut bytes = [0u8; 128];
            bytes[..command.bytes().len()].copy_from_slice(command.bytes());
            if tamper != 0 {
                let offset = match tamper {
                    1 => 32,
                    2 => 40,
                    _ => 0,
                };
                bytes[offset..offset + 4]
                    .copy_from_slice(&(if tamper == 3 { 0x101u32 } else { 0x4000 }).to_le_bytes());
            }
            assert!(fake.runtime.prepare_controlq_buffers(bytes, 24));
            let before = fake.runtime.driver_avail_idx;
            let submitted = fake.runtime.begin_controlq_submission_with_fence(
                48,
                24,
                GpuControlqCompletionModeV1::Synchronous,
                None,
                Some(fence),
            );
            assert_eq!(submitted, tamper == 0);
            assert_eq!(
                fake.runtime.driver_avail_idx,
                before + u16::from(tamper == 0)
            );
        }
    }

    #[test]
    fn virgl_capset_wrong_used_length_and_wrong_context_cannot_advance() {
        for context_wrong in [false, true] {
            let mut fake = FakeGpuQueueV1::new();
            install_fixture_virgl(&mut fake);
            let command = fake.runtime.begin_virgl_command().unwrap();
            fixture_virgl_used(&mut fake, command);
            if context_wrong {
                unsafe {
                    ptr::write_volatile(fake.runtime.resp_uva.add(16).cast::<u32>(), 9);
                }
                assert!(matches!(
                    fake.runtime.poll_controlq_once(),
                    GpuControlqObservationV1::Completed { .. }
                ));
                assert_eq!(
                    fake.runtime.complete_virgl_command(command),
                    Err(virgl::Error::MalformedResponse)
                );
                assert_eq!(
                    fake.runtime.virgl_clear.as_ref().unwrap().phase(),
                    virgl::Phase::Unknown
                );
            } else {
                unsafe {
                    ptr::write_volatile(
                        (addr_of_mut!((*fake.used).ring) as *mut VirtqUsedElem)
                            .cast::<u32>()
                            .add(1),
                        24,
                    );
                }
                assert!(matches!(
                    fake.runtime.poll_controlq_once(),
                    GpuControlqObservationV1::Invalidated(GpuControlqFailureV1::WrongUsedLength)
                ));
                assert_eq!(
                    fake.runtime.complete_virgl_command(command),
                    Err(virgl::Error::QueueUnavailable)
                );
            }
            assert_eq!(
                fake.runtime
                    .virgl_clear
                    .as_ref()
                    .unwrap()
                    .pending()
                    .unwrap()
                    .fence_id,
                command.fence_id
            );
            assert!(fake.runtime.virgl_clear_receipt.is_none());
        }
    }

    #[test]
    fn notify_failure_after_publish_is_indeterminate_and_non_reusable() {
        let mut fake = FakeGpuQueueV1::new();
        fake.runtime.mmio_regs = core::ptr::null_mut();
        assert!(!fake.begin_flush());
        let avail_idx = unsafe { ptr::read_volatile(addr_of!((*fake.avail).idx)) };
        assert_eq!(avail_idx, 1);
        assert!(matches!(
            fake.runtime.controlq_state.observation(),
            GpuControlqObservationV1::Indeterminate(GpuControlqFailureV1::PostPublishNotifyFailed(
                GpuQueueNotifyErrorV1::MmioRegistersUnavailable
            ))
        ));
        assert!(!fake.runtime.controlq_state.descriptor_reuse_permitted());
        reset_health();
    }

    #[test]
    fn shared_avail_tamper_gap_and_replay_leave_driver_authority_unmutated() {
        for observed in [1u16, 2, u16::MAX] {
            let mut fake = FakeGpuQueueV1::new();
            unsafe {
                ptr::write_volatile(addr_of_mut!((*fake.avail).idx), observed);
            }
            assert!(!fake.begin_flush());
            assert_eq!(fake.runtime.driver_avail_idx, 0);
            assert_eq!(fake.runtime.controlq_next_fence_id, 0);
            assert_eq!(fake.runtime.last_used_idx, 0);
            assert_eq!(
                fake.runtime.controlq_state.observation(),
                GpuControlqObservationV1::Invalidated(
                    GpuControlqFailureV1::DriverAvailIndexTampered
                )
            );
            let shared = unsafe { ptr::read_volatile(addr_of!((*fake.avail).idx)) };
            assert_eq!(shared, observed);
        }

        let mut replay = FakeGpuQueueV1::new();
        assert!(replay.begin_flush());
        let first_fence = replay.fence_id();
        replay.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            first_fence,
            1,
        );
        assert!(matches!(
            replay.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Completed { .. }
        ));
        assert_eq!(replay.runtime.driver_avail_idx, 1);
        let next_fence_before = replay.runtime.controlq_next_fence_id;
        unsafe {
            ptr::write_volatile(addr_of_mut!((*replay.avail).idx), 0);
        }
        assert!(!replay.begin_flush());
        assert_eq!(replay.runtime.driver_avail_idx, 1);
        assert_eq!(replay.runtime.controlq_next_fence_id, next_fence_before);
        assert_eq!(replay.runtime.last_used_idx, 1);
        assert_eq!(
            replay.runtime.controlq_state.observation(),
            GpuControlqObservationV1::Invalidated(GpuControlqFailureV1::DriverAvailIndexTampered)
        );
        reset_health();
    }

    #[test]
    fn driver_owned_avail_index_wraps_from_coherent_idle_and_rejects_stale_fence() {
        let mut fake = FakeGpuQueueV1::new();
        fake.runtime.driver_avail_idx = u16::MAX;
        fake.runtime.last_used_idx = u16::MAX;
        unsafe {
            ptr::write_volatile(addr_of_mut!((*fake.avail).idx), u16::MAX);
            ptr::write_volatile(addr_of_mut!((*fake.used).idx), u16::MAX);
        }

        assert!(fake.begin_flush());
        let fence_id = fake.fence_id();
        assert_eq!(fake.runtime.driver_avail_idx, 0);
        assert_eq!(
            unsafe { ptr::read_volatile(addr_of!((*fake.avail).idx)) },
            0
        );
        assert!(matches!(
            fake.runtime.controlq_state.observation(),
            GpuControlqObservationV1::NotifySubmitted(_)
        ));
        fake.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            fence_id.wrapping_sub(1),
            0,
        );
        assert_eq!(
            fake.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Invalidated(GpuControlqFailureV1::TerminalResponseWrongFence)
        );
        assert_eq!(fake.runtime.last_used_idx, u16::MAX);
        assert_eq!(fake.runtime.driver_avail_idx, 0);
        reset_health();
    }

    #[test]
    fn exact_used_receipt_completes_and_advances_once() {
        let mut fake = FakeGpuQueueV1::new();
        assert!(fake.begin_flush());
        let fence_id = fake.fence_id();
        fake.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            fence_id,
            1,
        );
        assert!(matches!(
            fake.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Completed { .. }
        ));
        assert_eq!(fake.runtime.driver_avail_idx, 1);
        assert_eq!(fake.runtime.last_used_idx, 1);
        assert!(matches!(
            fake.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Completed { .. }
        ));
        assert_eq!(fake.runtime.last_used_idx, 1);
    }

    #[test]
    fn mutated_retained_response_never_retires_the_terminal_for_staging() {
        let mut fake = FakeGpuQueueV1::new();
        assert!(fake.begin_flush());
        let fence = fake.fence_id();
        fake.publish_used(0, 24, fence, 1);
        fake.runtime.poll_controlq_once();
        unsafe {
            (*(fake.resp.as_mut_ptr() as *mut VirtioGpuCtrlHdr)).fence_id ^= 1;
        }
        assert!(!fake.runtime.staging_terminal_quiescent());
        assert!(!fake.runtime.controlq_state.descriptor_reuse_permitted());
        reset_health();
    }
    #[test]
    fn validated_sync_terminal_retires_before_first_copy_but_inflight_never_does() {
        let mut fake = FakeGpuQueueV1::new();
        assert!(fake.begin_flush());
        assert!(!fake.runtime.staging_terminal_quiescent());
        let fence = fake.fence_id();
        fake.publish_used(0, 24, fence, 1);
        fake.runtime.poll_controlq_once();
        assert!(matches!(
            fake.runtime.controlq_state,
            GpuControlqStateV1::Completed { .. }
        ));
        assert!(fake.runtime.staging_terminal_quiescent());
        assert!(matches!(
            fake.runtime.controlq_state,
            GpuControlqStateV1::Idle
        ));
        reset_health();
    }

    #[test]
    fn wrong_id_len_fence_and_generation_never_advance_cursor() {
        for defect in 0..5 {
            let mut fake = FakeGpuQueueV1::new();
            assert!(fake.begin_flush());
            let fence_id = fake.fence_id();
            let id = if defect == 0 { u32::MAX } else { 0 };
            let len = if defect == 1 {
                core::mem::size_of::<VirtioGpuCtrlHdr>() as u32 - 1
            } else {
                core::mem::size_of::<VirtioGpuCtrlHdr>() as u32
            };
            let response_fence = if defect == 2 { fence_id + 1 } else { fence_id };
            if defect == 3 {
                fake.runtime.lifecycle_generation += 1;
            }
            if defect == 4 {
                fake.publish_used_with_type(id, len, response_fence, 1, 0xdead_beef);
            } else {
                fake.publish_used(id, len, response_fence, 1);
            }
            assert!(matches!(
                fake.runtime.poll_controlq_once(),
                GpuControlqObservationV1::Invalidated(_)
            ));
            assert_eq!(fake.runtime.last_used_idx, 0);
        }
    }

    #[test]
    fn gap_reorder_duplicate_replay_and_identity_exhaustion_fail_closed() {
        assert_eq!(
            classify_gpu_used_idx_v1(7, 8, 10),
            GpuUsedIndexObservationV1::Gap
        );
        assert_eq!(
            classify_gpu_used_idx_v1(7, 8, 6),
            GpuUsedIndexObservationV1::Reordered
        );
        assert_eq!(checked_next_gpu_identity_v1(u64::MAX), None);
        let exhausted_identity = AtomicU64::new(u64::MAX);
        assert_eq!(allocate_gpu_identity_v1(&exhausted_identity), None);
        assert_eq!(exhausted_identity.load(Ordering::Acquire), u64::MAX);

        let mut gap = FakeGpuQueueV1::new();
        assert!(gap.begin_flush());
        let gap_fence = gap.fence_id();
        gap.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            gap_fence,
            2,
        );
        assert_eq!(
            gap.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Invalidated(GpuControlqFailureV1::UsedSequenceGap)
        );

        let mut reordered = FakeGpuQueueV1::new();
        assert!(reordered.begin_flush());
        let reordered_fence = reordered.fence_id();
        reordered.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            reordered_fence,
            u16::MAX,
        );
        assert_eq!(
            reordered.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Invalidated(GpuControlqFailureV1::UsedSequenceReordered)
        );

        let mut replay = FakeGpuQueueV1::new();
        assert!(replay.begin_flush());
        let old_fence = replay.fence_id();
        replay.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            old_fence,
            1,
        );
        assert!(matches!(
            replay.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Completed { .. }
        ));
        assert!(replay.begin_flush());
        replay.publish_used(
            0,
            core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
            old_fence,
            2,
        );
        assert_eq!(
            replay.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Invalidated(GpuControlqFailureV1::TerminalResponseWrongFence)
        );

        let mut exhausted = FakeGpuQueueV1::new();
        exhausted.runtime.controlq_next_fence_id = u64::MAX;
        assert!(!exhausted.begin_flush());
        assert_eq!(
            exhausted.runtime.controlq_state.observation(),
            GpuControlqObservationV1::Invalidated(GpuControlqFailureV1::FenceIdentityExhausted)
        );
        reset_health();
    }
}

const GPU_RESPONSE_BYTES: usize = 1024;
const GPU_REQUEST_BYTES: usize = if cfg!(feature = "dawn-virgl") {
    virgl_composition::DESKTOP_COMMAND_BYTES
} else {
    1024
};

fn layout_vring(
    base: usize,
    base_phys: u64,
) -> (
    *mut VirtqDesc,
    *mut VirtqAvail,
    *mut VirtqUsed,
    *mut u8,
    *mut u8,
    u64,
    u64,
) {
    let layout = libos_common::virtio::gpu_probe::GpuQueueMemoryLayoutV1::for_split(
        GPU_QUEUE_SIZE,
        VRING_ALIGNMENT,
        GPU_RESPONSE_BYTES as u64,
        VRING_PAGES as u64 * 4096,
    )
    .expect("fixed GPU split ring fits its retained allocation");
    let avail_off = layout.avail;
    let avail_uva = (base as u64 + avail_off) as *mut VirtqAvail;
    let used_off = layout.used;
    let used_uva = (base as u64 + used_off) as *mut VirtqUsed;

    let req_off = layout.request;
    // The used ring begins at a page boundary. Put the larger VirGL
    // request after it and the reply in the unused tail of the avail
    // page. The two DMA descriptors stay within the original allocation.
    let resp_off = if cfg!(feature = "dawn-virgl") {
        let offset = used_off - GPU_RESPONSE_BYTES as u64;
        assert!(avail_off + 6 + u64::from(GPU_QUEUE_SIZE) * 2 <= offset);
        assert!(req_off + GPU_REQUEST_BYTES as u64 <= VRING_PAGES as u64 * 4096);
        offset
    } else {
        layout.response
    };
    let req_uva = (base as u64 + req_off) as *mut u8;
    let resp_uva = (base as u64 + resp_off) as *mut u8;
    let req_phys = base_phys + req_off;
    let resp_phys = base_phys + resp_off;

    (
        base as *mut VirtqDesc,
        avail_uva,
        used_uva,
        req_uva,
        resp_uva,
        req_phys,
        resp_phys,
    )
}

fn read_device_features(common: *mut VirtioPciCommonCfg) -> u64 {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*common).device_feature_select), 0);
        let lo = ptr::read_volatile(addr_of!((*common).device_feature)) as u64;
        ptr::write_volatile(addr_of_mut!((*common).device_feature_select), 1);
        let hi = ptr::read_volatile(addr_of!((*common).device_feature)) as u64;
        lo | (hi << 32)
    }
}

fn write_driver_features(common: *mut VirtioPciCommonCfg, features: u64) {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*common).driver_feature_select), 0);
        ptr::write_volatile(addr_of_mut!((*common).driver_feature), features as u32);
        ptr::write_volatile(addr_of_mut!((*common).driver_feature_select), 1);
        ptr::write_volatile(
            addr_of_mut!((*common).driver_feature),
            (features >> 32) as u32,
        );
    }
}

fn set_status(common: *mut VirtioPciCommonCfg, bits: u8) {
    unsafe {
        let cur = ptr::read_volatile(addr_of!((*common).device_status));
        ptr::write_volatile(addr_of_mut!((*common).device_status), cur | bits);
    }
}

fn read_device_features_mmio(regs: *mut VirtioMmioRegs) -> u64 {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*regs).host_features_sel), 0);
        let lo = ptr::read_volatile(addr_of!((*regs).host_features)) as u64;
        ptr::write_volatile(addr_of_mut!((*regs).host_features_sel), 1);
        let hi = ptr::read_volatile(addr_of!((*regs).host_features)) as u64;
        ptr::write_volatile(addr_of_mut!((*regs).host_features_sel), 0);
        (hi << 32) | lo
    }
}

fn write_driver_features_mmio(regs: *mut VirtioMmioRegs, features: u64) {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*regs).guest_features_sel), 0);
        ptr::write_volatile(addr_of_mut!((*regs).guest_features), features as u32);
        ptr::write_volatile(addr_of_mut!((*regs).guest_features_sel), 1);
        ptr::write_volatile(
            addr_of_mut!((*regs).guest_features),
            (features >> 32) as u32,
        );
        ptr::write_volatile(addr_of_mut!((*regs).guest_features_sel), 0);
    }
}

fn set_status_mmio(regs: *mut VirtioMmioRegs, bits: u8) {
    unsafe {
        let cur = ptr::read_volatile(addr_of!((*regs).status));
        ptr::write_volatile(addr_of_mut!((*regs).status), cur | (bits as u32));
    }
}

fn align_up(value: u64, align: u64) -> u64 {
    if align == 0 {
        value
    } else {
        (value + align - 1) & !(align - 1)
    }
}

fn store_split_64(lo: *mut u32, hi: *mut u32, value: u64) {
    unsafe {
        ptr::write_volatile(lo, value as u32);
        ptr::write_volatile(hi, (value >> 32) as u32);
    }
}

static DAWN_INIT_REASON: AtomicU32 = AtomicU32::new(8);
pub(crate) fn dawn_init_reason() -> u32 {
    DAWN_INIT_REASON.load(Ordering::Acquire)
}
fn log_once_fail(tag: &str) {
    let reason = match tag {
        "gpu_bound_transport_unavailable" | "fb_info_missing" => 4,
        "virgl_feature_required" | "virgl_feature_missing" | "virgl_capset_unavailable" => 5,
        "dawn_backdrop_failed"
        | "dawn_backdrop_readback_failed"
        | "virgl_clear_readback_failed" => 6,
        "gpu_backing_layout_invalid" | "gpu_registration_rejected" | "gpu_backing_lease_failed" => {
            7
        }
        _ => 8,
    };
    if reason != 8 {
        DAWN_INIT_REASON.store(reason, Ordering::Release);
    }
    if INIT_FAIL_LOGGED.swap(true, Ordering::AcqRel) {
        return;
    }
    GPU_HEALTHY.store(false, Ordering::Release);
    crate::serial_println!("[GUI][GPU] init failed tag={}", tag);
}

fn log_once_present_fail(tag: &str, code: u32) {
    if PRESENT_FAIL_LOGGED.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::serial_println!("[GUI][GPU] present failed tag={} code=0x{:x}", tag, code);
}
