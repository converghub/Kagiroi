use super::runtime::{
    LocalRuntimeCoreV1, LocalRuntimeErrorV1, LocalRuntimeInboundV1, LocalRuntimeObservationV1,
    LocalRuntimeOutboundCompletionV1, LocalRuntimePortFailureV1, LocalRuntimePortV1, sealed,
};
use abi::protected_endpoint::{
    LIFECYCLE_SERVICE_ADMISSION_ACK_MESSAGE_MAX_BYTES_V1,
    LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1,
    PRODUCER_ISOLATED_SPSC_CACHE_RANGE_SIZE_V1, PRODUCER_ISOLATED_SPSC_CACHE_RANGE_VERSION_V1,
    PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_MAGIC_V1, PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_SIZE_V1,
    PRODUCER_ISOLATED_SPSC_DATA_HEADER_MAGIC_V1, PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1,
    PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1, ProducerIsolatedSpscCacheOperationV1,
    ProducerIsolatedSpscCacheRangeV1, ProducerIsolatedSpscControlPageHeaderV1,
    ProducerIsolatedSpscDataPageHeaderV1, ProducerIsolatedSpscDirectionV1,
    ProducerIsolatedSpscRuntimeEventKindV1, ProducerIsolatedSpscRuntimeEventV1,
    ProducerIsolatedSpscRuntimeReasonV1, ProducerIsolatedSpscSlotStateV1,
    decode_producer_isolated_spsc_publication_word_v1, producer_isolated_spsc_publication_word_v1,
    validate_producer_isolated_spsc_runtime_event_v1,
};
use core::sync::atomic::{AtomicU64, Ordering};

type TestRuntimeErrorV1 = LocalRuntimeErrorV1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestPageKindV1 {
    Data,
    Control,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestTraceOpV1 {
    Release(
        ProducerIsolatedSpscDirectionV1,
        TestPageKindV1,
        ProducerIsolatedSpscSlotStateV1,
    ),
    Acquire(ProducerIsolatedSpscDirectionV1, TestPageKindV1),
    Cache(ProducerIsolatedSpscCacheRangeV1),
    Signal(ProducerIsolatedSpscDirectionV1),
    Wait(ProducerIsolatedSpscDirectionV1, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestFailurePointV1 {
    AnyCache,
    DataHeaderInvalidate,
    DataPayloadInvalidate,
    ControlObserve,
    ControlClean,
    Signal,
    Wait,
    EventCapacity,
    EventSink,
}

struct TestDataPageV1 {
    direction: ProducerIsolatedSpscDirectionV1,
    publication: AtomicU64,
    magic: u32,
    version: u16,
    size: u16,
    endpoint_generation: u64,
    tail_sequence: u64,
    direction_generation: u64,
    payload: heapless::Vec<u8, LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1>,
    payload_digest: Digest256,
    reserved0: u32,
    reserved1: [u8; 48],
}

impl TestDataPageV1 {
    fn new(direction: ProducerIsolatedSpscDirectionV1, endpoint_generation: u64) -> Self {
        Self {
            direction,
            publication: AtomicU64::new(publication(
                direction,
                ProducerIsolatedSpscSlotStateV1::Empty,
            )),
            magic: PRODUCER_ISOLATED_SPSC_DATA_HEADER_MAGIC_V1,
            version: PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1,
            endpoint_generation,
            tail_sequence: 1,
            direction_generation: 1,
            payload: heapless::Vec::new(),
            payload_digest: Digest256::zero(),
            reserved0: 0,
            reserved1: [0; 48],
        }
    }

    fn snapshot(&self, ordering: Ordering) -> ProducerIsolatedSpscDataPageHeaderV1 {
        ProducerIsolatedSpscDataPageHeaderV1 {
            magic: self.magic,
            version: self.version,
            size: self.size,
            publication: self.publication.load(ordering),
            endpoint_generation: self.endpoint_generation,
            tail_sequence: self.tail_sequence,
            direction_generation: self.direction_generation,
            payload_len: self.payload.len() as u32,
            reserved0: self.reserved0,
            payload_digest: self.payload_digest,
            reserved1: self.reserved1,
        }
    }

    fn state(&self) -> Option<ProducerIsolatedSpscSlotStateV1> {
        decode_producer_isolated_spsc_publication_word_v1(self.publication.load(Ordering::Relaxed))
            .map(|(_, state)| state)
    }

    fn store_state(&self, state: ProducerIsolatedSpscSlotStateV1, ordering: Ordering) {
        self.publication
            .store(publication(self.direction, state), ordering);
    }
}

struct TestControlPageV1 {
    direction: ProducerIsolatedSpscDirectionV1,
    publication: AtomicU64,
    magic: u32,
    version: u16,
    size: u16,
    endpoint_generation: u64,
    head_sequence: u64,
    ack_sequence: u64,
    ack_direction_generation: u64,
    event_sequence: u64,
    runtime_reason: ProducerIsolatedSpscRuntimeReasonV1,
    reserved0: u16,
    reserved1: u32,
}

impl TestControlPageV1 {
    fn new(direction: ProducerIsolatedSpscDirectionV1, endpoint_generation: u64) -> Self {
        Self {
            direction,
            publication: AtomicU64::new(publication(
                direction,
                ProducerIsolatedSpscSlotStateV1::Empty,
            )),
            magic: PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_MAGIC_V1,
            version: PRODUCER_ISOLATED_SPSC_RUNTIME_HEADER_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_CONTROL_HEADER_SIZE_V1,
            endpoint_generation,
            head_sequence: 0,
            ack_sequence: 0,
            ack_direction_generation: 0,
            event_sequence: 0,
            runtime_reason: ProducerIsolatedSpscRuntimeReasonV1::None,
            reserved0: 0,
            reserved1: 0,
        }
    }

    fn snapshot(&self, ordering: Ordering) -> ProducerIsolatedSpscControlPageHeaderV1 {
        ProducerIsolatedSpscControlPageHeaderV1 {
            magic: self.magic,
            version: self.version,
            size: self.size,
            publication: self.publication.load(ordering),
            endpoint_generation: self.endpoint_generation,
            head_sequence: self.head_sequence,
            ack_sequence: self.ack_sequence,
            ack_direction_generation: self.ack_direction_generation,
            event_sequence: self.event_sequence,
            runtime_reason: self.runtime_reason as u16,
            reserved0: self.reserved0,
            reserved1: self.reserved1,
        }
    }

    fn state(&self) -> Option<ProducerIsolatedSpscSlotStateV1> {
        decode_producer_isolated_spsc_publication_word_v1(self.publication.load(Ordering::Relaxed))
            .map(|(_, state)| state)
    }

    fn store_state(&self, state: ProducerIsolatedSpscSlotStateV1, ordering: Ordering) {
        self.publication
            .store(publication(self.direction, state), ordering);
    }
}

struct TestDirectionPagesV1 {
    data: TestDataPageV1,
    control: TestControlPageV1,
}

impl TestDirectionPagesV1 {
    fn new(direction: ProducerIsolatedSpscDirectionV1, endpoint_generation: u64) -> Self {
        Self {
            data: TestDataPageV1::new(direction, endpoint_generation),
            control: TestControlPageV1::new(direction, endpoint_generation),
        }
    }
}

struct TestPortV1 {
    endpoint_generation: u64,
    request: TestDirectionPagesV1,
    response: TestDirectionPagesV1,
    pending_request_events: u8,
    pending_response_events: u8,
    absolute_signal_totals: [u64; 2],
    absolute_observed_totals: Option<[u64; 2]>,
    events: std::vec::Vec<ProducerIsolatedSpscRuntimeEventV1>,
    event_capacity: usize,
    trace: std::vec::Vec<TestTraceOpV1>,
    fail_next: Option<TestFailurePointV1>,
}

impl TestPortV1 {
    fn new(endpoint_generation: u64, event_capacity: usize) -> Self {
        Self {
            endpoint_generation,
            request: TestDirectionPagesV1::new(
                ProducerIsolatedSpscDirectionV1::Request,
                endpoint_generation,
            ),
            response: TestDirectionPagesV1::new(
                ProducerIsolatedSpscDirectionV1::Response,
                endpoint_generation,
            ),
            pending_request_events: 0,
            pending_response_events: 0,
            absolute_signal_totals: [0; 2],
            absolute_observed_totals: None,
            events: std::vec::Vec::new(),
            event_capacity,
            trace: std::vec::Vec::new(),
            fail_next: None,
        }
    }

    fn pages(&self, direction: ProducerIsolatedSpscDirectionV1) -> &TestDirectionPagesV1 {
        match direction {
            ProducerIsolatedSpscDirectionV1::Request => &self.request,
            ProducerIsolatedSpscDirectionV1::Response => &self.response,
            ProducerIsolatedSpscDirectionV1::Invalid => unreachable!("test uses exact direction"),
        }
    }

    fn pages_mut(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> &mut TestDirectionPagesV1 {
        match direction {
            ProducerIsolatedSpscDirectionV1::Request => &mut self.request,
            ProducerIsolatedSpscDirectionV1::Response => &mut self.response,
            ProducerIsolatedSpscDirectionV1::Invalid => unreachable!("test uses exact direction"),
        }
    }

    fn take_failure(&mut self, point: TestFailurePointV1) -> bool {
        if self.fail_next == Some(point) {
            self.fail_next = None;
            true
        } else {
            false
        }
    }

    fn pending_mut(&mut self, direction: ProducerIsolatedSpscDirectionV1) -> &mut u8 {
        match direction {
            ProducerIsolatedSpscDirectionV1::Request => &mut self.pending_request_events,
            ProducerIsolatedSpscDirectionV1::Response => &mut self.pending_response_events,
            ProducerIsolatedSpscDirectionV1::Invalid => unreachable!("test uses exact direction"),
        }
    }
}

impl sealed::Sealed for TestPortV1 {}

impl LocalRuntimePortV1 for TestPortV1 {
    fn observe_data_relaxed(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscDataPageHeaderV1, LocalRuntimePortFailureV1> {
        Ok(self.pages(direction).data.snapshot(Ordering::Relaxed))
    }

    fn observe_data_acquire(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscDataPageHeaderV1, LocalRuntimePortFailureV1> {
        let snapshot = self.pages(direction).data.snapshot(Ordering::Acquire);
        self.trace
            .push(TestTraceOpV1::Acquire(direction, TestPageKindV1::Data));
        Ok(snapshot)
    }

    fn observe_control_relaxed(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscControlPageHeaderV1, LocalRuntimePortFailureV1> {
        if self.take_failure(TestFailurePointV1::ControlObserve) {
            return Err(LocalRuntimePortFailureV1);
        }
        Ok(self.pages(direction).control.snapshot(Ordering::Relaxed))
    }

    fn observe_control_acquire(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<ProducerIsolatedSpscControlPageHeaderV1, LocalRuntimePortFailureV1> {
        if self.take_failure(TestFailurePointV1::ControlObserve) {
            return Err(LocalRuntimePortFailureV1);
        }
        let snapshot = self.pages(direction).control.snapshot(Ordering::Acquire);
        self.trace
            .push(TestTraceOpV1::Acquire(direction, TestPageKindV1::Control));
        Ok(snapshot)
    }

    fn read_payload(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        output: &mut [u8],
    ) -> Result<(), LocalRuntimePortFailureV1> {
        let payload = &self.pages(direction).data.payload;
        if payload.len() != output.len() {
            return Err(LocalRuntimePortFailureV1);
        }
        output.copy_from_slice(payload);
        Ok(())
    }

    fn release_data_reserved(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        endpoint_generation: u64,
        sequence: u64,
        direction_generation: u64,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        let pages = self.pages_mut(direction);
        pages.data.endpoint_generation = endpoint_generation;
        pages.data.tail_sequence = sequence;
        pages.data.direction_generation = direction_generation;
        pages.data.payload.clear();
        pages.data.payload_digest = Digest256::zero();
        pages
            .data
            .store_state(ProducerIsolatedSpscSlotStateV1::Reserved, Ordering::Release);
        self.trace.push(TestTraceOpV1::Release(
            direction,
            TestPageKindV1::Data,
            ProducerIsolatedSpscSlotStateV1::Reserved,
        ));
        Ok(())
    }

    fn release_data_ready(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        endpoint_generation: u64,
        sequence: u64,
        direction_generation: u64,
        payload: &[u8],
        payload_digest: Digest256,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        let pages = self.pages_mut(direction);
        pages.data.endpoint_generation = endpoint_generation;
        pages.data.tail_sequence = sequence;
        pages.data.direction_generation = direction_generation;
        pages.data.payload.clear();
        pages
            .data
            .payload
            .extend_from_slice(payload)
            .map_err(|_| LocalRuntimePortFailureV1)?;
        pages.data.payload_digest = payload_digest;
        pages
            .data
            .store_state(ProducerIsolatedSpscSlotStateV1::Ready, Ordering::Release);
        self.trace.push(TestTraceOpV1::Release(
            direction,
            TestPageKindV1::Data,
            ProducerIsolatedSpscSlotStateV1::Ready,
        ));
        Ok(())
    }

    fn release_data_empty(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        let pages = self.pages_mut(direction);
        pages.data.payload.clear();
        pages.data.payload_digest = Digest256::zero();
        pages
            .data
            .store_state(ProducerIsolatedSpscSlotStateV1::Empty, Ordering::Release);
        self.trace.push(TestTraceOpV1::Release(
            direction,
            TestPageKindV1::Data,
            ProducerIsolatedSpscSlotStateV1::Empty,
        ));
        Ok(())
    }

    fn release_control_consuming(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        head_sequence: u64,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        let pages = self.pages_mut(direction);
        pages.control.head_sequence = head_sequence;
        pages.control.store_state(
            ProducerIsolatedSpscSlotStateV1::Consuming,
            Ordering::Release,
        );
        self.trace.push(TestTraceOpV1::Release(
            direction,
            TestPageKindV1::Control,
            ProducerIsolatedSpscSlotStateV1::Consuming,
        ));
        Ok(())
    }

    fn release_control_ack(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        head_sequence: u64,
        ack_sequence: u64,
        ack_direction_generation: u64,
        event_sequence: u64,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        let pages = self.pages_mut(direction);
        pages.control.head_sequence = head_sequence;
        pages.control.ack_sequence = ack_sequence;
        pages.control.ack_direction_generation = ack_direction_generation;
        pages.control.event_sequence = event_sequence;
        pages.control.runtime_reason = ProducerIsolatedSpscRuntimeReasonV1::None;
        pages
            .control
            .store_state(ProducerIsolatedSpscSlotStateV1::Empty, Ordering::Release);
        self.trace.push(TestTraceOpV1::Release(
            direction,
            TestPageKindV1::Control,
            ProducerIsolatedSpscSlotStateV1::Empty,
        ));
        Ok(())
    }

    fn release_data_invalidated(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        self.pages(direction).data.store_state(
            ProducerIsolatedSpscSlotStateV1::Invalidated,
            Ordering::Release,
        );
        self.trace.push(TestTraceOpV1::Release(
            direction,
            TestPageKindV1::Data,
            ProducerIsolatedSpscSlotStateV1::Invalidated,
        ));
        Ok(())
    }

    fn release_control_invalidated(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
        reason: ProducerIsolatedSpscRuntimeReasonV1,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        let pages = self.pages_mut(direction);
        pages.control.runtime_reason = reason;
        pages.control.store_state(
            ProducerIsolatedSpscSlotStateV1::Invalidated,
            Ordering::Release,
        );
        self.trace.push(TestTraceOpV1::Release(
            direction,
            TestPageKindV1::Control,
            ProducerIsolatedSpscSlotStateV1::Invalidated,
        ));
        Ok(())
    }

    fn cache(
        &mut self,
        range: ProducerIsolatedSpscCacheRangeV1,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        self.trace.push(TestTraceOpV1::Cache(range));
        let operation = ProducerIsolatedSpscCacheOperationV1::from_raw(range.operation);
        let data_region = range.region_role == ProtectedEndpointRegionRoleV1::RequestData as u16
            || range.region_role == ProtectedEndpointRegionRoleV1::ResponseData as u16;
        let control_region = range.region_role
            == ProtectedEndpointRegionRoleV1::RequestControl as u16
            || range.region_role == ProtectedEndpointRegionRoleV1::ResponseControl as u16;
        let targeted = if operation
            == Some(ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal)
            && data_region
            && range.offset == 0
        {
            TestFailurePointV1::DataHeaderInvalidate
        } else if operation == Some(ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal)
            && data_region
            && range.offset == u64::from(PRODUCER_ISOLATED_SPSC_DATA_HEADER_SIZE_V1)
        {
            TestFailurePointV1::DataPayloadInvalidate
        } else if operation == Some(ProducerIsolatedSpscCacheOperationV1::CleanForPeer)
            && control_region
            && range.offset == 0
        {
            TestFailurePointV1::ControlClean
        } else {
            TestFailurePointV1::AnyCache
        };
        if self.take_failure(targeted) || self.take_failure(TestFailurePointV1::AnyCache) {
            Err(LocalRuntimePortFailureV1)
        } else {
            Ok(())
        }
    }

    fn signal(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        self.trace.push(TestTraceOpV1::Signal(direction));
        if self.take_failure(TestFailurePointV1::Signal) {
            return Err(LocalRuntimePortFailureV1);
        }
        let index = direction_index_v1(direction).map_err(|_| LocalRuntimePortFailureV1)?;
        let total = self.absolute_signal_totals[index]
            .checked_add(1)
            .ok_or(LocalRuntimePortFailureV1)?;
        let pending = self.pending_mut(direction);
        let Some(next) = pending.checked_add(1) else {
            return Err(LocalRuntimePortFailureV1);
        };
        *pending = next;
        self.absolute_signal_totals[index] = total;
        Ok(())
    }

    fn wait(
        &mut self,
        direction: ProducerIsolatedSpscDirectionV1,
    ) -> Result<u8, LocalRuntimePortFailureV1> {
        if self.take_failure(TestFailurePointV1::Wait) {
            return Err(LocalRuntimePortFailureV1);
        }
        let index = direction_index_v1(direction).map_err(|_| LocalRuntimePortFailureV1)?;
        let delivered = if let Some(observed) = self.absolute_observed_totals.as_mut() {
            observe_signal_total_v1(&mut observed[index], self.absolute_signal_totals[index])?
        } else {
            core::mem::take(self.pending_mut(direction))
        };
        self.trace.push(TestTraceOpV1::Wait(direction, delivered));
        Ok(delivered)
    }

    fn event_slots_available(&mut self, needed: u8) -> Result<bool, LocalRuntimePortFailureV1> {
        if self.take_failure(TestFailurePointV1::EventCapacity) {
            return Err(LocalRuntimePortFailureV1);
        }
        Ok(self.events.len() + usize::from(needed) <= self.event_capacity)
    }

    fn emit_event(
        &mut self,
        event: ProducerIsolatedSpscRuntimeEventV1,
    ) -> Result<(), LocalRuntimePortFailureV1> {
        if self.take_failure(TestFailurePointV1::EventSink)
            || self.events.len() >= self.event_capacity
        {
            return Err(LocalRuntimePortFailureV1);
        }
        self.events.push(event);
        Ok(())
    }
}

struct TestEndpointHarnessV1 {
    producer: LocalRuntimeCoreV1,
    consumer: LocalRuntimeCoreV1,
    port: TestPortV1,
}

impl TestEndpointHarnessV1 {
    fn new_verified() -> Self {
        Self::new_verified_with_capacity(64)
    }

    fn new_verified_with_capacity(event_capacity: usize) -> Self {
        let (producer, consumer) = verified_witness_pair_v1();
        Self::try_new_with_capacity(producer, consumer, event_capacity)
            .expect("canonical pair and bounded sink")
    }

    fn try_new(
        producer: KernelVerifiedLocalProjectionV1,
        consumer: KernelVerifiedLocalProjectionV1,
    ) -> Result<Self, TestRuntimeErrorV1> {
        Self::try_new_with_capacity(producer, consumer, 64)
    }

    fn try_new_with_capacity(
        producer: KernelVerifiedLocalProjectionV1,
        consumer: KernelVerifiedLocalProjectionV1,
        event_capacity: usize,
    ) -> Result<Self, TestRuntimeErrorV1> {
        let producer_request = producer.request();
        let consumer_request = consumer.request();
        let exact_pair = producer_request.grant.local_role
            == ProducerIsolatedSpscLocalRoleV1::Producer as u16
            && consumer_request.grant.local_role
                == ProducerIsolatedSpscLocalRoleV1::Consumer as u16
            && producer_request.grant.endpoint_generation
                == consumer_request.grant.endpoint_generation
            && producer_request.grant.endpoint_digest == consumer_request.grant.endpoint_digest
            && producer_request.local_pid == consumer_request.grant.peer_pid
            && producer_request.grant.peer_pid == consumer_request.local_pid
            && !producer.verification_digest().is_zero()
            && !consumer.verification_digest().is_zero();
        if !exact_pair {
            return Err(TestRuntimeErrorV1::AdmissionRejected);
        }
        let endpoint_generation = producer_request.grant.endpoint_generation;
        let mut port = TestPortV1::new(endpoint_generation, event_capacity);
        let mut producer = LocalRuntimeCoreV1::new_for_test(producer)?;
        let mut consumer = LocalRuntimeCoreV1::new_for_test(consumer)?;
        producer.emit_local_ready(&mut port)?;
        consumer.emit_local_ready(&mut port)?;
        Ok(Self {
            producer,
            consumer,
            port,
        })
    }

    fn producer_send_request(&mut self, payload: &[u8]) -> Result<(), TestRuntimeErrorV1> {
        self.producer.reserve_outbound(&mut self.port)?;
        self.producer.publish_outbound(&mut self.port, payload)
    }

    fn consumer_wait_and_observe(
        &mut self,
    ) -> Result<LocalRuntimeObservationV1, TestRuntimeErrorV1> {
        self.consumer.wait_and_observe(&mut self.port)
    }

    fn consumer_complete_request_and_send_response(
        &mut self,
        inbound: LocalRuntimeInboundV1,
        payload: &[u8],
    ) -> Result<(), TestRuntimeErrorV1> {
        self.consumer.complete_inbound(&mut self.port, inbound)?;
        self.consumer.reserve_outbound(&mut self.port)?;
        self.consumer.publish_outbound(&mut self.port, payload)
    }

    fn producer_wait_and_observe(
        &mut self,
    ) -> Result<LocalRuntimeObservationV1, TestRuntimeErrorV1> {
        self.producer.wait_and_observe(&mut self.port)
    }

    fn producer_complete_response(
        &mut self,
        inbound: LocalRuntimeInboundV1,
    ) -> Result<(), TestRuntimeErrorV1> {
        self.producer.complete_inbound(&mut self.port, inbound)
    }

    fn protocol_snapshot(&self) -> TestProtocolSnapshotV1 {
        let producer = self.producer.state_for_test();
        let consumer = self.consumer.state_for_test();
        TestProtocolSnapshotV1 {
            scalars: [
                self.port.request.data.publication.load(Ordering::Relaxed),
                self.port
                    .request
                    .control
                    .publication
                    .load(Ordering::Relaxed),
                self.port.response.data.publication.load(Ordering::Relaxed),
                self.port
                    .response
                    .control
                    .publication
                    .load(Ordering::Relaxed),
                self.port.request.data.tail_sequence,
                self.port.request.data.direction_generation,
                self.port.request.data.payload.len() as u64,
                self.port.request.control.ack_sequence,
                self.port.request.control.ack_direction_generation,
                self.port.request.control.event_sequence,
                self.port.response.data.tail_sequence,
                self.port.response.data.direction_generation,
                self.port.response.data.payload.len() as u64,
                self.port.response.control.ack_sequence,
                self.port.response.control.ack_direction_generation,
                self.port.response.control.event_sequence,
                producer.next_outbound_sequence,
                consumer.next_outbound_sequence,
                producer.expected_inbound_sequence,
                consumer.expected_inbound_sequence,
                self.port.events.len() as u64,
                u64::from(producer.outbound_inflight.is_some()),
                u64::from(producer.inbound_inflight.is_some()),
                u64::from(consumer.inbound_inflight.is_some()),
            ],
            request_digest: self.port.request.data.payload_digest,
            response_digest: self.port.response.data.payload_digest,
            producer_outbound_digest: producer.outbound_payload_digest,
            consumer_outbound_digest: consumer.outbound_payload_digest,
            producer_terminal: producer.terminal_reason,
            consumer_terminal: consumer.terminal_reason,
        }
    }

    fn assert_terminal_complete_and_non_acceptance(&self) {
        assert_eq!(self.producer.state_for_test().terminal_reason, None);
        assert_eq!(self.consumer.state_for_test().terminal_reason, None);
        assert_eq!(self.port.request.control.ack_sequence, 1);
        assert_eq!(self.port.response.control.ack_sequence, 1);
        assert!(self.port.events.iter().all(|event| {
            event.acceptance_eligible == 0
                && event.release_proof == 0
                && validate_producer_isolated_spsc_runtime_event_v1(event) == Ok(())
        }));
        assert_eq!(
            self.port.events.last().map(|event| event.kind),
            Some(ProducerIsolatedSpscRuntimeEventKindV1::Complete as u16)
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TestProtocolSnapshotV1 {
    scalars: [u64; 24],
    request_digest: Digest256,
    response_digest: Digest256,
    producer_outbound_digest: Option<Digest256>,
    consumer_outbound_digest: Option<Digest256>,
    producer_terminal: Option<ProducerIsolatedSpscRuntimeReasonV1>,
    consumer_terminal: Option<ProducerIsolatedSpscRuntimeReasonV1>,
}

fn verified_witness_pair_v1() -> (
    KernelVerifiedLocalProjectionV1,
    KernelVerifiedLocalProjectionV1,
) {
    (
        verified_witness_v1(
            ProducerIsolatedSpscLocalRoleV1::Producer,
            false,
            Digest256::from_bytes([0xA5; 32]),
        ),
        verified_witness_v1(
            ProducerIsolatedSpscLocalRoleV1::Consumer,
            true,
            Digest256::from_bytes([0xA5; 32]),
        ),
    )
}

fn verified_witness_v1(
    role: ProducerIsolatedSpscLocalRoleV1,
    swap_participants: bool,
    endpoint_digest: Digest256,
) -> KernelVerifiedLocalProjectionV1 {
    let (mut grant, caps) = canonical_projection(role);
    if swap_participants {
        core::mem::swap(&mut grant.local_pid, &mut grant.peer_pid);
    }
    grant.endpoint_digest = endpoint_digest;
    let tokens = core::array::from_fn(|index| caps[index + 1]);
    grant.local_projection_digest =
        producer_isolated_spsc_local_projection_digest_v1(grant, tokens);
    let payload = encode_producer_isolated_spsc_boot_grant_v1(grant);
    let candidate =
        parse_lifecycle_service_admission_candidate_v1(&payload, &caps, grant.local_pid)
            .expect("strict test candidate");
    let receipt = correlation_receipt(candidate.request());
    verify_candidate_against_retained_owner_for_test_v1(&candidate, candidate.request(), &receipt)
        .expect("retained-owner test witness")
}

fn publication(
    direction: ProducerIsolatedSpscDirectionV1,
    state: ProducerIsolatedSpscSlotStateV1,
) -> u64 {
    producer_isolated_spsc_publication_word_v1(direction, state)
        .expect("test uses exact publication")
}

fn expected_cache_v1(
    operation: ProducerIsolatedSpscCacheOperationV1,
    region_role: ProtectedEndpointRegionRoleV1,
    offset: u64,
    len: u64,
) -> ProducerIsolatedSpscCacheRangeV1 {
    ProducerIsolatedSpscCacheRangeV1 {
        version: PRODUCER_ISOLATED_SPSC_CACHE_RANGE_VERSION_V1,
        size: PRODUCER_ISOLATED_SPSC_CACHE_RANGE_SIZE_V1,
        operation: operation as u16,
        region_role: region_role as u16,
        flags: 0,
        reserved0: 0,
        offset,
        len,
    }
}

fn assert_invalidated(
    result: Result<impl Sized, TestRuntimeErrorV1>,
    reason: ProducerIsolatedSpscRuntimeReasonV1,
) {
    assert_eq!(result.err(), Some(TestRuntimeErrorV1::Invalidated(reason)));
}

fn send_and_take_request_claim(
    harness: &mut TestEndpointHarnessV1,
    payload: &[u8],
) -> LocalRuntimeInboundV1 {
    harness
        .producer_send_request(payload)
        .expect("request publication");
    let mut observation = harness
        .consumer_wait_and_observe()
        .expect("request observation");
    assert_eq!(observation.progress, 1);
    assert_eq!(observation.inbound_payload(), Some(payload));
    observation.take_inbound().expect("exact inbound claim")
}

// Runs the production fresh-activation body; mapping/cache/EventTx hardware
// remain fixture boundaries. It is not a reconnect or a Kernel witness mint.
fn initialize_fresh_fixture_v1(
    port: &TestPortV1,
    role: ProducerIsolatedSpscLocalRoleV1,
) -> Result<[u64; 2], ProducerIsolatedSpscRuntimeErrorV1> {
    initialize_fresh_local_projection_v1(
        role,
        port.endpoint_generation,
        |direction| Ok(port.pages(direction).data.snapshot(Ordering::Acquire)),
        |direction| Ok(port.pages(direction).control.snapshot(Ordering::Acquire)),
        |_| Ok(()),
    )
}

#[test]
fn fresh_activation_delivers_peer_ready_and_prior_signal_through_canonical_runtime() {
    let (producer_witness, consumer_witness) = verified_witness_pair_v1();
    let mut port = TestPortV1::new(producer_witness.request().grant.endpoint_generation, 64);
    assert_eq!(
        initialize_fresh_fixture_v1(&port, ProducerIsolatedSpscLocalRoleV1::Producer),
        Ok([0; 2])
    );
    let mut producer = LocalRuntimeCoreV1::new_for_test(producer_witness).unwrap();
    producer.emit_local_ready(&mut port).unwrap();
    let payload = b"first descriptor before consumer activation";
    producer.reserve_outbound(&mut port).unwrap();
    producer.publish_outbound(&mut port, payload).unwrap();
    assert_eq!(
        port.request.data.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Ready)
    );
    assert_eq!(port.absolute_signal_totals[0], 1);

    // The old construction baseline swallowed exactly this pending signal.
    let mut old_baseline = port.absolute_signal_totals[0];
    assert_eq!(
        observe_signal_total_v1(&mut old_baseline, port.absolute_signal_totals[0]),
        Ok(0)
    );
    let observed =
        initialize_fresh_fixture_v1(&port, ProducerIsolatedSpscLocalRoleV1::Consumer).unwrap();
    assert_eq!(observed, [0; 2]);
    port.absolute_observed_totals = Some(observed);
    let mut consumer = LocalRuntimeCoreV1::new_for_test(consumer_witness).unwrap();
    consumer.emit_local_ready(&mut port).unwrap();
    let mut observation = consumer.wait_and_observe(&mut port).unwrap();
    assert_eq!(observation.inbound_payload(), Some(payload.as_slice()));
    let inbound = observation.take_inbound().unwrap();
    let identity = inbound.identity_for_test();
    assert_eq!(identity.slot_sequence, 1);
    assert_eq!(identity.direction_generation, 1);
    assert_eq!(identity.payload_digest, port.request.data.payload_digest);
    consumer.complete_inbound(&mut port, inbound).unwrap();
    assert_eq!(port.request.control.ack_sequence, 1);
    let mut completed = producer.wait_and_observe(&mut port).unwrap();
    assert!(
        completed
            .take_outbound_completion()
            .unwrap()
            .matches_payload(payload)
    );
    assert_eq!(consumer.wait_and_observe(&mut port).unwrap().progress, 0);
}

#[test]
fn fresh_activation_never_snapshots_peer_reserved_payload_in_progress() {
    let (_, witness) = verified_witness_pair_v1();
    let mut port = TestPortV1::new(witness.request().grant.endpoint_generation, 64);
    port.request
        .data
        .store_state(ProducerIsolatedSpscSlotStateV1::Reserved, Ordering::Release);
    port.request.data.payload.push(1).unwrap();
    // A legitimate peer may be between writing payload and its digest. The
    // canonical validator recognizes identity, not published payload, here.
    assert!(
        validate_producer_isolated_spsc_data_header_snapshot_v1(
            &port.request.data.snapshot(Ordering::Acquire),
            LIFECYCLE_SERVICE_ADMISSION_REGION_BYTES_V1
        )
        .is_ok()
    );
    let peer_reads = core::cell::Cell::new(0);
    let baseline = initialize_fresh_local_projection_v1(
        ProducerIsolatedSpscLocalRoleV1::Consumer,
        witness.request().grant.endpoint_generation,
        |direction| {
            if direction == ProducerIsolatedSpscDirectionV1::Request {
                peer_reads.set(peer_reads.get() + 1);
            }
            Ok(port.pages(direction).data.snapshot(Ordering::Acquire))
        },
        |direction| Ok(port.pages(direction).control.snapshot(Ordering::Acquire)),
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(peer_reads.get(), 0);
    port.absolute_observed_totals = Some(baseline);
    let mut consumer = LocalRuntimeCoreV1::new_for_test(witness).unwrap();
    let mut no_signal = consumer.wait_and_observe(&mut port).unwrap();
    assert!(no_signal.take_inbound().is_none());
    assert_eq!(no_signal.progress, 0);
    assert_eq!(port.request.control.ack_sequence, 0);
}

#[test]
fn ack_wake_during_peer_reserved_payload_waits_for_exact_ready_claim() {
    let (producer_witness, consumer_witness) = verified_witness_pair_v1();
    let mut port = TestPortV1::new(producer_witness.request().grant.endpoint_generation, 64);
    let mut producer = LocalRuntimeCoreV1::new_for_test(producer_witness).unwrap();
    let mut consumer = LocalRuntimeCoreV1::new_for_test(consumer_witness).unwrap();
    producer.reserve_outbound(&mut port).unwrap();
    producer.publish_outbound(&mut port, b"request").unwrap();
    let inbound = consumer
        .wait_and_observe(&mut port)
        .unwrap()
        .take_inbound()
        .unwrap();
    consumer.complete_inbound(&mut port, inbound).unwrap();
    assert_eq!(port.request.control.ack_sequence, 1);
    // The real ACK signal has occurred, but the reverse Ready signal has not.
    consumer.reserve_outbound(&mut port).unwrap();
    port.response.data.payload.push(0x5a).unwrap();
    assert!(port.response.data.payload_digest.is_zero());
    let mut ack_only = producer.wait_and_observe(&mut port).unwrap();
    assert_eq!(ack_only.progress, 1);
    assert!(
        ack_only
            .take_outbound_completion()
            .unwrap()
            .matches_payload(b"request")
    );
    assert!(ack_only.take_inbound().is_none());
    assert_eq!(port.response.control.ack_sequence, 0);
    assert!(producer.state_for_test().inbound_inflight.is_none());

    let response = b"same response published after the partial copy";
    consumer.publish_outbound(&mut port, response).unwrap();
    let mut ready = producer.wait_and_observe(&mut port).unwrap();
    assert_eq!(ready.inbound_payload(), Some(response.as_slice()));
    let inbound = ready.take_inbound().unwrap();
    let identity = inbound.identity_for_test();
    assert_eq!(identity.slot_sequence, 1);
    assert_eq!(identity.direction_generation, 1);
    assert_eq!(identity.payload_digest, port.response.data.payload_digest);
    producer.complete_inbound(&mut port, inbound).unwrap();
    assert_eq!(port.response.control.ack_sequence, identity.slot_sequence);
    assert_eq!(
        port.response.control.ack_direction_generation,
        identity.direction_generation
    );
    assert_eq!(
        port.response.control.event_sequence,
        identity.control_event_sequence
    );
    assert_eq!(producer.wait_and_observe(&mut port).unwrap().progress, 0);
}

#[test]
fn data_snapshot_acquisition_is_bounded_and_revalidates_ready() {
    use core::cell::Cell;
    let mut page = TestDataPageV1::new(ProducerIsolatedSpscDirectionV1::Request, 7);
    let empty = page.snapshot(Ordering::Acquire);
    page.store_state(ProducerIsolatedSpscSlotStateV1::Reserved, Ordering::Release);
    page.payload.push(1).unwrap();
    let reserved = page.snapshot(Ordering::Acquire);
    page.payload_digest = Digest256::from_bytes([0x71; 32]);
    page.store_state(ProducerIsolatedSpscSlotStateV1::Ready, Ordering::Release);
    let ready = page.snapshot(Ordering::Acquire);
    let snapshots = [empty, reserved, ready];
    let reads = Cell::new(0);
    let acquired = acquire_data_snapshot_v1(
        || Ok(snapshots[reads.get()]),
        || {
            let index = reads.get();
            reads.set(index + 1);
            Ok(snapshots[(index + 1).min(2)].publication)
        },
    )
    .unwrap();
    assert_eq!(reads.get(), 3);
    assert_eq!(acquired, ready);
    let unstable_reads = Cell::new(0);
    assert!(
        acquire_data_snapshot_v1(
            || {
                unstable_reads.set(unstable_reads.get() + 1);
                Ok(reserved)
            },
            || Ok(ready.publication),
        )
        .is_err()
    );
    assert_eq!(unstable_reads.get(), 3);
    let mut bad_ready = ready;
    bad_ready.payload_digest = Digest256::zero();
    let invalid_reads = Cell::new(0);
    assert!(
        acquire_data_snapshot_v1(
            || {
                invalid_reads.set(invalid_reads.get() + 1);
                Ok(bad_ready)
            },
            || Ok(bad_ready.publication),
        )
        .is_err()
    );
    assert_eq!(
        invalid_reads.get(),
        1,
        "invalid stable Ready must not be retried"
    );
}

#[test]
fn fresh_activation_keeps_own_initial_pages_exact_and_peer_corruption_unacknowledged() {
    for role in [
        ProducerIsolatedSpscLocalRoleV1::Producer,
        ProducerIsolatedSpscLocalRoleV1::Consumer,
    ] {
        let mut port = TestPortV1::new(7, 64);
        let outbound = if role == ProducerIsolatedSpscLocalRoleV1::Producer {
            ProducerIsolatedSpscDirectionV1::Request
        } else {
            ProducerIsolatedSpscDirectionV1::Response
        };
        let inbound = if outbound == ProducerIsolatedSpscDirectionV1::Request {
            ProducerIsolatedSpscDirectionV1::Response
        } else {
            ProducerIsolatedSpscDirectionV1::Request
        };
        assert_eq!(initialize_fresh_fixture_v1(&port, role), Ok([0; 2]));
        port.pages_mut(outbound).data.tail_sequence = 2;
        assert!(initialize_fresh_fixture_v1(&port, role).is_err());
        port.pages_mut(outbound).data.tail_sequence = 1;
        port.pages_mut(inbound).control.head_sequence = 1;
        assert!(initialize_fresh_fixture_v1(&port, role).is_err());
    }
    for mutation in 0..4 {
        let (producer_witness, consumer_witness) = verified_witness_pair_v1();
        let mut port = TestPortV1::new(producer_witness.request().grant.endpoint_generation, 64);
        let mut producer = LocalRuntimeCoreV1::new_for_test(producer_witness).unwrap();
        producer.reserve_outbound(&mut port).unwrap();
        producer
            .publish_outbound(&mut port, b"authenticated first payload")
            .unwrap();
        match mutation {
            0 => port.request.data.endpoint_generation += 1,
            1 => port.request.data.tail_sequence += 1,
            2 => port.request.data.direction_generation += 1,
            _ => port.request.data.payload[0] ^= 1,
        }
        port.absolute_observed_totals = Some(
            initialize_fresh_fixture_v1(&port, ProducerIsolatedSpscLocalRoleV1::Consumer).unwrap(),
        );
        let mut consumer = LocalRuntimeCoreV1::new_for_test(consumer_witness).unwrap();
        assert!(consumer.wait_and_observe(&mut port).is_err());
        assert_eq!(port.request.control.ack_sequence, 0);
        assert_eq!(consumer.state_for_test().inbound_inflight, None);
    }
    let mut previous = 0;
    assert_eq!(observe_signal_total_v1(&mut previous, 3), Ok(1));
    assert_eq!(observe_signal_total_v1(&mut previous, 3), Ok(0));
    assert!(observe_signal_total_v1(&mut previous, 2).is_err());
    assert_eq!(previous, 3);
}

#[test]
fn inbound_claim_is_bound_to_the_committed_consuming_transition() {
    assert!(core::mem::needs_drop::<LocalRuntimeInboundV1>());
    let mut harness = TestEndpointHarnessV1::new_verified();
    let payload = [0x4B; 32];
    let inbound = send_and_take_request_claim(&mut harness, &payload);
    let identity = inbound.identity_for_test();

    assert_eq!(
        identity.endpoint_generation,
        harness.port.request.data.endpoint_generation
    );
    assert_eq!(identity.direction, ProducerIsolatedSpscDirectionV1::Request);
    assert_eq!(identity.slot_sequence, 1);
    assert_eq!(identity.direction_generation, 1);
    assert_eq!(identity.control_event_sequence, 1);
    assert_eq!(
        identity.payload_digest,
        harness.port.request.data.payload_digest
    );
    assert!(harness.port.events.iter().any(|event| {
        event.kind == ProducerIsolatedSpscRuntimeEventKindV1::SlotConsuming as u16
            && event.event_sequence == identity.consuming_event_sequence
            && event.endpoint_generation == identity.endpoint_generation
            && event.direction == identity.direction as u16
            && event.slot_sequence == identity.slot_sequence
            && event.direction_generation == identity.direction_generation
            && event.payload_digest == identity.payload_digest
    }));

    harness
        .consumer
        .complete_inbound(&mut harness.port, inbound)
        .expect("exact claim completes");
    assert_eq!(harness.port.request.control.ack_sequence, 1);
    assert_eq!(harness.port.request.control.event_sequence, 1);
}

#[test]
fn every_forged_inbound_claim_or_payload_fails_before_ack_publication() {
    for field in 0..8 {
        let mut harness = TestEndpointHarnessV1::new_verified();
        let mut inbound = send_and_take_request_claim(&mut harness, &[0x5C; 16]);
        let mut forged = inbound.identity_for_test();
        match field {
            0 => forged.endpoint_generation += 1,
            1 => forged.direction = ProducerIsolatedSpscDirectionV1::Response,
            2 => forged.slot_sequence += 1,
            3 => forged.direction_generation += 1,
            4 => forged.consuming_event_sequence += 1,
            5 => forged.control_event_sequence += 1,
            6 => forged.payload_digest.0[0] ^= 1,
            7 => inbound.corrupt_payload_for_test(),
            _ => unreachable!(),
        }
        if field != 7 {
            inbound.replace_identity_for_test(forged);
        }
        let ack_before = harness.port.request.control.ack_sequence;
        let event_before = harness.port.request.control.event_sequence;
        let trace_start = harness.port.trace.len();

        assert_invalidated(
            harness
                .consumer
                .complete_inbound(&mut harness.port, inbound),
            ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
        );
        assert_eq!(harness.port.request.control.ack_sequence, ack_before);
        assert_eq!(harness.port.request.control.event_sequence, event_before);
        assert!(!harness.port.trace[trace_start..].iter().any(|operation| {
            matches!(
                operation,
                TestTraceOpV1::Release(
                    ProducerIsolatedSpscDirectionV1::Request,
                    TestPageKindV1::Control,
                    ProducerIsolatedSpscSlotStateV1::Empty
                )
            )
        }));
        assert_invalidated(
            harness.consumer.reserve_outbound(&mut harness.port),
            ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
        );
    }
}

#[test]
fn prior_round_identity_cannot_complete_the_next_inflight_claim() {
    let mut harness = TestEndpointHarnessV1::new_verified();
    let payload = [0x6D; 16];
    let first = send_and_take_request_claim(&mut harness, &payload);
    let stale_identity = first.identity_for_test();
    harness
        .consumer
        .complete_inbound(&mut harness.port, first)
        .expect("first exact claim");
    assert_eq!(
        harness
            .producer_wait_and_observe()
            .expect("first ACK reclaim")
            .progress,
        1
    );

    let mut second = send_and_take_request_claim(&mut harness, &payload);
    assert_ne!(second.identity_for_test(), stale_identity);
    second.replace_identity_for_test(stale_identity);
    let trace_start = harness.port.trace.len();
    assert_invalidated(
        harness.consumer.complete_inbound(&mut harness.port, second),
        ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
    );
    assert_eq!(harness.port.request.control.ack_sequence, 1);
    assert_eq!(harness.port.request.control.event_sequence, 1);
    assert!(!harness.port.trace[trace_start..].iter().any(|operation| {
        matches!(
            operation,
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Control,
                ProducerIsolatedSpscSlotStateV1::Empty
            )
        )
    }));
}

#[test]
fn lifecycle_roundtrip_requires_both_verified_local_projections() {
    assert!(core::mem::needs_drop::<LocalRuntimeOutboundCompletionV1>());
    assert!(core::mem::needs_drop::<LocalRuntimeInboundV1>());
    assert!(core::mem::needs_drop::<LifecycleServiceAdmissionInboundV1>());
    assert!(core::mem::needs_drop::<
        LifecycleServiceAdmissionOutboundCompletionV1,
    >());
    assert!(core::mem::needs_drop::<LifecycleServiceAdmissionProgressV1>());
    let mut harness = TestEndpointHarnessV1::new_verified();
    let request = [0x51; 256];
    let response = [0xA7; 192];

    harness
        .producer_send_request(&request)
        .expect("producer request");
    let mut consumer_observation = harness.consumer_wait_and_observe().expect("consumer wake");
    assert_eq!(consumer_observation.progress, 1);
    assert_eq!(
        consumer_observation.inbound_payload(),
        Some(request.as_slice())
    );
    let consumer_inbound = consumer_observation
        .take_inbound()
        .expect("exact request claim");
    harness
        .consumer_complete_request_and_send_response(consumer_inbound, &response)
        .expect("consumer ACK and response");
    let mut producer_observation = harness
        .producer_wait_and_observe()
        .expect("coalesced request ACK and response wake");
    assert_eq!(producer_observation.progress, 2);
    let completion = producer_observation
        .outbound_completion()
        .expect("exact request completion");
    assert_eq!(
        completion.endpoint_generation(),
        harness.port.request.control.endpoint_generation
    );
    assert_eq!(
        completion.direction(),
        ProducerIsolatedSpscDirectionV1::Request
    );
    assert_eq!(completion.slot_sequence(), 1);
    assert_eq!(completion.direction_generation(), 1);
    assert_eq!(completion.control_event_sequence(), 1);
    assert!(completion.matches_payload(&request));
    assert!(!completion.matches_payload(&response));
    assert_eq!(
        producer_observation.inbound_payload(),
        Some(response.as_slice())
    );
    let producer_inbound = producer_observation
        .take_inbound()
        .expect("exact response claim");
    harness
        .producer_complete_response(producer_inbound)
        .expect("producer response ACK");

    harness.assert_terminal_complete_and_non_acceptance();
    assert_eq!(
        harness.port.trace,
        std::vec![
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Data,
                ProducerIsolatedSpscSlotStateV1::Reserved,
            ),
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Data,
                ProducerIsolatedSpscSlotStateV1::Ready,
            ),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::CleanForPeer,
                ProtectedEndpointRegionRoleV1::RequestData,
                0,
                128 + 256,
            )),
            TestTraceOpV1::Signal(ProducerIsolatedSpscDirectionV1::Request),
            TestTraceOpV1::Wait(ProducerIsolatedSpscDirectionV1::Request, 1),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal,
                ProtectedEndpointRegionRoleV1::ResponseControl,
                0,
                64,
            )),
            TestTraceOpV1::Acquire(
                ProducerIsolatedSpscDirectionV1::Response,
                TestPageKindV1::Control,
            ),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal,
                ProtectedEndpointRegionRoleV1::RequestData,
                0,
                128,
            )),
            TestTraceOpV1::Acquire(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Data,
            ),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal,
                ProtectedEndpointRegionRoleV1::RequestData,
                128,
                256,
            )),
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Control,
                ProducerIsolatedSpscSlotStateV1::Consuming,
            ),
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Control,
                ProducerIsolatedSpscSlotStateV1::Empty,
            ),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::CleanForPeer,
                ProtectedEndpointRegionRoleV1::RequestControl,
                0,
                64,
            )),
            TestTraceOpV1::Signal(ProducerIsolatedSpscDirectionV1::Response),
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Response,
                TestPageKindV1::Data,
                ProducerIsolatedSpscSlotStateV1::Reserved,
            ),
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Response,
                TestPageKindV1::Data,
                ProducerIsolatedSpscSlotStateV1::Ready,
            ),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::CleanForPeer,
                ProtectedEndpointRegionRoleV1::ResponseData,
                0,
                128 + 192,
            )),
            TestTraceOpV1::Signal(ProducerIsolatedSpscDirectionV1::Response),
            TestTraceOpV1::Wait(ProducerIsolatedSpscDirectionV1::Response, 2),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal,
                ProtectedEndpointRegionRoleV1::RequestControl,
                0,
                64,
            )),
            TestTraceOpV1::Acquire(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Control,
            ),
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Data,
                ProducerIsolatedSpscSlotStateV1::Empty,
            ),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal,
                ProtectedEndpointRegionRoleV1::ResponseData,
                0,
                128,
            )),
            TestTraceOpV1::Acquire(
                ProducerIsolatedSpscDirectionV1::Response,
                TestPageKindV1::Data,
            ),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::InvalidateForLocal,
                ProtectedEndpointRegionRoleV1::ResponseData,
                128,
                192,
            )),
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Response,
                TestPageKindV1::Control,
                ProducerIsolatedSpscSlotStateV1::Consuming,
            ),
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Response,
                TestPageKindV1::Control,
                ProducerIsolatedSpscSlotStateV1::Empty,
            ),
            TestTraceOpV1::Cache(expected_cache_v1(
                ProducerIsolatedSpscCacheOperationV1::CleanForPeer,
                ProtectedEndpointRegionRoleV1::ResponseControl,
                0,
                64,
            )),
            TestTraceOpV1::Signal(ProducerIsolatedSpscDirectionV1::Request),
        ]
    );
}

#[test]
fn lifecycle_admission_rejects_unpaired_verified_witnesses() {
    let producer = verified_witness_v1(
        ProducerIsolatedSpscLocalRoleV1::Producer,
        false,
        Digest256::from_bytes([0xA5; 32]),
    );
    let wrong_role = verified_witness_v1(
        ProducerIsolatedSpscLocalRoleV1::Producer,
        true,
        Digest256::from_bytes([0xA5; 32]),
    );
    assert_eq!(
        TestEndpointHarnessV1::try_new(producer, wrong_role).err(),
        Some(TestRuntimeErrorV1::AdmissionRejected)
    );

    let producer = verified_witness_v1(
        ProducerIsolatedSpscLocalRoleV1::Producer,
        false,
        Digest256::from_bytes([0xA5; 32]),
    );
    let non_mutual_consumer = verified_witness_v1(
        ProducerIsolatedSpscLocalRoleV1::Consumer,
        false,
        Digest256::from_bytes([0xA5; 32]),
    );
    assert_eq!(
        TestEndpointHarnessV1::try_new(producer, non_mutual_consumer).err(),
        Some(TestRuntimeErrorV1::AdmissionRejected)
    );

    let producer = verified_witness_v1(
        ProducerIsolatedSpscLocalRoleV1::Producer,
        false,
        Digest256::from_bytes([0xA5; 32]),
    );
    let digest_drift = verified_witness_v1(
        ProducerIsolatedSpscLocalRoleV1::Consumer,
        true,
        Digest256::from_bytes([0xB6; 32]),
    );
    assert_eq!(
        TestEndpointHarnessV1::try_new(producer, digest_drift).err(),
        Some(TestRuntimeErrorV1::AdmissionRejected)
    );
}

#[test]
fn full_incomplete_bounds_and_duplicate_wakes_are_mutation_zero() {
    let mut full = TestEndpointHarnessV1::new_verified();
    full.producer_send_request(&[0x11; 1])
        .expect("first request");
    let before_full = full.protocol_snapshot();
    assert_eq!(
        full.producer.reserve_outbound(&mut full.port),
        Err(TestRuntimeErrorV1::Full)
    );
    assert_eq!(full.protocol_snapshot(), before_full);

    let mut incomplete = TestEndpointHarnessV1::new_verified();
    incomplete
        .producer
        .reserve_outbound(&mut incomplete.port)
        .expect("reserve");
    let before_incomplete = incomplete.protocol_snapshot();
    assert_eq!(
        incomplete
            .producer
            .publish_outbound(&mut incomplete.port, &[]),
        Err(TestRuntimeErrorV1::Incomplete)
    );
    assert_eq!(incomplete.protocol_snapshot(), before_incomplete);
    assert_eq!(
        incomplete.producer.publish_outbound(
            &mut incomplete.port,
            &[0x22; LIFECYCLE_SERVICE_ADMISSION_REQUEST_MESSAGE_MAX_BYTES_V1 + 1],
        ),
        Err(TestRuntimeErrorV1::PayloadTooLarge)
    );
    assert_eq!(incomplete.protocol_snapshot(), before_incomplete);

    let mut reserved = TestEndpointHarnessV1::new_verified();
    reserved
        .producer
        .reserve_outbound(&mut reserved.port)
        .expect("reserve");
    reserved
        .port
        .signal(ProducerIsolatedSpscDirectionV1::Request)
        .expect("synthetic incomplete wake");
    let before_reserved = reserved.protocol_snapshot();
    let observation = reserved
        .consumer_wait_and_observe()
        .expect("Reserved is no-progress");
    assert_eq!(observation.progress, 0);
    assert_eq!(reserved.protocol_snapshot(), before_reserved);

    let mut response_bound = TestEndpointHarnessV1::new_verified();
    response_bound
        .producer_send_request(&[0x25; 1])
        .expect("request");
    let mut response_bound_observation = response_bound
        .consumer_wait_and_observe()
        .expect("request ready");
    let response_bound_inbound = response_bound_observation
        .take_inbound()
        .expect("request claim");
    response_bound
        .consumer
        .complete_inbound(&mut response_bound.port, response_bound_inbound)
        .expect("request ACK");
    response_bound
        .consumer
        .reserve_outbound(&mut response_bound.port)
        .expect("response reserve");
    let before_response_bound = response_bound.protocol_snapshot();
    assert_eq!(
        response_bound.consumer.publish_outbound(
            &mut response_bound.port,
            &[0x26; LIFECYCLE_SERVICE_ADMISSION_ACK_MESSAGE_MAX_BYTES_V1 + 1],
        ),
        Err(TestRuntimeErrorV1::PayloadTooLarge)
    );
    assert_eq!(response_bound.protocol_snapshot(), before_response_bound);

    let mut spurious = TestEndpointHarnessV1::new_verified();
    let before_spurious = spurious.protocol_snapshot();
    let observation = spurious.consumer_wait_and_observe().expect("spurious wait");
    assert_eq!(observation.progress, 0);
    assert_eq!(observation.inbound_payload(), None);
    assert_eq!(spurious.protocol_snapshot(), before_spurious);

    let mut duplicate = TestEndpointHarnessV1::new_verified();
    duplicate
        .producer_send_request(&[0x33; 8])
        .expect("request");
    let mut first_observation = duplicate
        .consumer_wait_and_observe()
        .expect("first observation");
    assert_eq!(first_observation.progress, 1);
    let first_inbound = first_observation
        .take_inbound()
        .expect("first drive mints the only claim");
    duplicate.port.pending_request_events = 1;
    let before_duplicate = duplicate.protocol_snapshot();
    let mut duplicate_observation = duplicate
        .consumer_wait_and_observe()
        .expect("duplicate wake");
    assert_eq!(duplicate_observation.progress, 0);
    assert!(duplicate_observation.take_inbound().is_none());
    assert_eq!(duplicate.protocol_snapshot(), before_duplicate);

    duplicate
        .consumer_complete_request_and_send_response(first_inbound, &[0x34; 8])
        .expect("ACK and response");
    duplicate
        .producer_wait_and_observe()
        .expect("coalesced observation");
    duplicate.port.pending_response_events = 1;
    let before_duplicate_ack = duplicate.protocol_snapshot();
    assert_eq!(
        duplicate
            .producer_wait_and_observe()
            .expect("duplicate ACK")
            .progress,
        0
    );
    assert_eq!(duplicate.protocol_snapshot(), before_duplicate_ack);
}

#[test]
fn sequence_generation_and_digest_drift_terminally_invalidate() {
    let mut wrong_digest = TestEndpointHarnessV1::new_verified();
    wrong_digest
        .producer_send_request(&[0x41; 8])
        .expect("request");
    wrong_digest.port.request.data.payload[0] ^= 0xFF;
    assert_invalidated(
        wrong_digest.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut wrong_sequence = TestEndpointHarnessV1::new_verified();
    wrong_sequence
        .producer_send_request(&[0x42; 8])
        .expect("request");
    wrong_sequence.port.request.data.tail_sequence += 1;
    assert_invalidated(
        wrong_sequence.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
    );

    let mut wrong_generation = TestEndpointHarnessV1::new_verified();
    wrong_generation
        .producer_send_request(&[0x43; 8])
        .expect("request");
    wrong_generation.port.request.data.direction_generation += 1;
    assert_invalidated(
        wrong_generation.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::OperationGenerationMismatch,
    );

    let mut wrong_endpoint = TestEndpointHarnessV1::new_verified();
    wrong_endpoint
        .producer_send_request(&[0x44; 8])
        .expect("request");
    wrong_endpoint.port.request.data.endpoint_generation += 1;
    assert_invalidated(
        wrong_endpoint.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::EndpointGenerationMismatch,
    );

    let mut unexpected_ack = TestEndpointHarnessV1::new_verified();
    unexpected_ack.port.request.control.head_sequence = 1;
    unexpected_ack.port.request.control.ack_sequence = 1;
    unexpected_ack.port.request.control.ack_direction_generation = 1;
    unexpected_ack.port.request.control.event_sequence = 1;
    unexpected_ack.port.pending_response_events = 1;
    assert_invalidated(
        unexpected_ack.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
    );

    for harness in [
        &wrong_digest,
        &wrong_sequence,
        &wrong_generation,
        &wrong_endpoint,
        &unexpected_ack,
    ] {
        assert!(harness.port.events.iter().all(|event| {
            event.acceptance_eligible == 0
                && event.release_proof == 0
                && validate_producer_isolated_spsc_runtime_event_v1(event) == Ok(())
        }));
    }
}

#[test]
fn sequence_exhaustion_is_checked_before_ack_or_reclaim_publication() {
    let mut reclaim = TestEndpointHarnessV1::new_verified();
    reclaim
        .producer
        .set_sequences_for_test(u64::MAX - 1, 1, 1, 1);
    reclaim
        .producer_send_request(&[0x52; 8])
        .expect("last nonwrapping request");
    reclaim.port.request.control.head_sequence = u64::MAX - 1;
    reclaim.port.request.control.ack_sequence = u64::MAX - 1;
    reclaim.port.request.control.ack_direction_generation = 1;
    reclaim.port.request.control.event_sequence = u64::MAX - 1;
    reclaim.port.pending_response_events = 1;
    let retained_payload = reclaim.port.request.data.payload.clone();
    assert_invalidated(
        reclaim.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
    );
    assert_eq!(reclaim.port.request.data.payload, retained_payload);
    assert_eq!(
        reclaim.port.request.data.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Invalidated)
    );

    let mut completion = TestEndpointHarnessV1::new_verified();
    completion
        .producer
        .set_sequences_for_test(u64::MAX - 1, 1, 1, 1);
    completion
        .consumer
        .set_sequences_for_test(1, 1, u64::MAX - 1, 1);
    completion.port.request.control.ack_sequence = u64::MAX - 2;
    completion.port.request.control.event_sequence = u64::MAX - 2;
    completion
        .producer_send_request(&[0x53; 8])
        .expect("last request");
    let mut completion_observation = completion
        .consumer_wait_and_observe()
        .expect("last request observed");
    let completion_inbound = completion_observation
        .take_inbound()
        .expect("last request claim");
    assert_invalidated(
        completion
            .consumer
            .complete_inbound(&mut completion.port, completion_inbound),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
    );
    assert_eq!(completion.port.request.control.ack_sequence, u64::MAX - 2);
    assert_eq!(completion.port.request.control.event_sequence, u64::MAX - 2);

    let mut zero = TestEndpointHarnessV1::new_verified();
    zero.producer.set_sequences_for_test(1, 0, 1, 1);
    assert_invalidated(
        zero.producer.reserve_outbound(&mut zero.port),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
    );
}

#[test]
fn cache_signal_wait_and_loss_failures_never_reuse_the_endpoint() {
    let mut cache_failure = TestEndpointHarnessV1::new_verified();
    cache_failure.port.fail_next = Some(TestFailurePointV1::AnyCache);
    assert_invalidated(
        cache_failure.producer_send_request(&[0x61; 8]),
        ProducerIsolatedSpscRuntimeReasonV1::CacheMaintenanceFailed,
    );
    let terminal = cache_failure.protocol_snapshot();
    assert_invalidated(
        cache_failure
            .producer
            .reserve_outbound(&mut cache_failure.port),
        ProducerIsolatedSpscRuntimeReasonV1::CacheMaintenanceFailed,
    );
    assert_eq!(cache_failure.protocol_snapshot(), terminal);

    let mut signal_failure = TestEndpointHarnessV1::new_verified();
    signal_failure.port.fail_next = Some(TestFailurePointV1::Signal);
    assert_invalidated(
        signal_failure.producer_send_request(&[0x62; 8]),
        ProducerIsolatedSpscRuntimeReasonV1::EventTxSignalFailed,
    );

    let mut wait_failure = TestEndpointHarnessV1::new_verified();
    wait_failure
        .producer_send_request(&[0x63; 8])
        .expect("request");
    wait_failure.port.fail_next = Some(TestFailurePointV1::Wait);
    assert_invalidated(
        wait_failure.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::EventTxWaitFailed,
    );

    let mut loss = TestEndpointHarnessV1::new_verified();
    let result: Result<(), TestRuntimeErrorV1> = loss.producer.invalidate(
        &mut loss.port,
        ProducerIsolatedSpscDirectionV1::Request,
        ProducerIsolatedSpscRuntimeReasonV1::EventTxLost,
    );
    assert_invalidated(result, ProducerIsolatedSpscRuntimeReasonV1::EventTxLost);
    let terminal = loss.protocol_snapshot();
    assert_invalidated(
        loss.producer.reserve_outbound(&mut loss.port),
        ProducerIsolatedSpscRuntimeReasonV1::EventTxLost,
    );
    assert_eq!(loss.protocol_snapshot(), terminal);
}

#[test]
fn fallible_port_failures_terminally_invalidate_without_reuse() {
    for failure in [
        TestFailurePointV1::DataHeaderInvalidate,
        TestFailurePointV1::DataPayloadInvalidate,
    ] {
        let mut harness = TestEndpointHarnessV1::new_verified();
        harness.producer_send_request(&[0x70; 8]).expect("request");
        harness.port.fail_next = Some(failure);
        assert_invalidated(
            harness.consumer_wait_and_observe(),
            ProducerIsolatedSpscRuntimeReasonV1::CacheMaintenanceFailed,
        );
    }

    let mut control_invalidate = ack_ready_harness();
    control_invalidate.port.fail_next = Some(TestFailurePointV1::AnyCache);
    assert_invalidated(
        control_invalidate.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::CacheMaintenanceFailed,
    );

    let mut control_observe = TestEndpointHarnessV1::new_verified();
    control_observe.port.pending_response_events = 1;
    control_observe.port.fail_next = Some(TestFailurePointV1::ControlObserve);
    assert_invalidated(
        control_observe.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut control_clean = TestEndpointHarnessV1::new_verified();
    control_clean
        .producer_send_request(&[0x71; 8])
        .expect("request");
    let mut control_clean_observation = control_clean
        .consumer_wait_and_observe()
        .expect("observe request");
    let control_clean_inbound = control_clean_observation
        .take_inbound()
        .expect("request claim");
    control_clean.port.fail_next = Some(TestFailurePointV1::ControlClean);
    assert_invalidated(
        control_clean
            .consumer
            .complete_inbound(&mut control_clean.port, control_clean_inbound),
        ProducerIsolatedSpscRuntimeReasonV1::CacheMaintenanceFailed,
    );

    let mut event_sink = TestEndpointHarnessV1::new_verified();
    event_sink.port.fail_next = Some(TestFailurePointV1::EventSink);
    assert_invalidated(
        event_sink.producer.reserve_outbound(&mut event_sink.port),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );
    assert_eq!(
        event_sink.port.request.data.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Invalidated)
    );
}

fn ack_ready_harness() -> TestEndpointHarnessV1 {
    let mut harness = TestEndpointHarnessV1::new_verified();
    harness.producer_send_request(&[0x81; 8]).expect("request");
    let mut observation = harness
        .consumer_wait_and_observe()
        .expect("consumer observation");
    let inbound = observation.take_inbound().expect("request claim");
    harness
        .consumer
        .complete_inbound(&mut harness.port, inbound)
        .expect("request ACK");
    harness
}

#[test]
fn malformed_detached_data_and_control_snapshots_fail_closed() {
    let mut data_magic = TestEndpointHarnessV1::new_verified();
    data_magic
        .producer_send_request(&[0x82; 8])
        .expect("request");
    data_magic.port.request.data.magic ^= 1;
    assert_invalidated(
        data_magic.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut data_publication = TestEndpointHarnessV1::new_verified();
    data_publication
        .producer_send_request(&[0x83; 8])
        .expect("request");
    data_publication
        .port
        .request
        .data
        .publication
        .store(u64::MAX, Ordering::Relaxed);
    assert_invalidated(
        data_publication.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut data_direction = TestEndpointHarnessV1::new_verified();
    data_direction
        .producer_send_request(&[0x84; 8])
        .expect("request");
    data_direction.port.request.data.publication.store(
        publication(
            ProducerIsolatedSpscDirectionV1::Response,
            ProducerIsolatedSpscSlotStateV1::Ready,
        ),
        Ordering::Relaxed,
    );
    assert_invalidated(
        data_direction.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut data_reserved = TestEndpointHarnessV1::new_verified();
    data_reserved
        .producer_send_request(&[0x85; 8])
        .expect("request");
    data_reserved.port.request.data.reserved1[0] = 1;
    assert_invalidated(
        data_reserved.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut control_magic = TestEndpointHarnessV1::new_verified();
    control_magic.port.request.control.magic ^= 1;
    control_magic.port.pending_response_events = 1;
    assert_invalidated(
        control_magic.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut control_publication = TestEndpointHarnessV1::new_verified();
    control_publication
        .port
        .request
        .control
        .publication
        .store(u64::MAX, Ordering::Relaxed);
    control_publication.port.pending_response_events = 1;
    assert_invalidated(
        control_publication.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut control_reserved = TestEndpointHarnessV1::new_verified();
    control_reserved.port.request.control.reserved1 = 1;
    control_reserved.port.pending_response_events = 1;
    assert_invalidated(
        control_reserved.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut invalidated_zero_ack = TestEndpointHarnessV1::new_verified();
    invalidated_zero_ack.port.request.control.runtime_reason =
        ProducerIsolatedSpscRuntimeReasonV1::EventTxLost;
    invalidated_zero_ack.port.request.control.store_state(
        ProducerIsolatedSpscSlotStateV1::Invalidated,
        Ordering::Relaxed,
    );
    invalidated_zero_ack.port.pending_response_events = 1;
    assert_invalidated(
        invalidated_zero_ack.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::EventTxLost,
    );

    let mut max_control_event = TestEndpointHarnessV1::new_verified();
    max_control_event.port.request.control.event_sequence = u64::MAX;
    max_control_event.port.pending_response_events = 1;
    assert_invalidated(
        max_control_event.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut max_completion_event = TestEndpointHarnessV1::new_verified();
    max_completion_event
        .producer_send_request(&[0x86; 8])
        .expect("request");
    let mut max_completion_observation = max_completion_event
        .consumer_wait_and_observe()
        .expect("consumer observation");
    let max_completion_inbound = max_completion_observation
        .take_inbound()
        .expect("request claim");
    max_completion_event.port.request.control.event_sequence = u64::MAX;
    assert_invalidated(
        max_completion_event
            .consumer
            .complete_inbound(&mut max_completion_event.port, max_completion_inbound),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );
}

#[test]
fn control_ack_identity_direction_head_and_event_are_exact() {
    let mut endpoint = ack_ready_harness();
    endpoint.port.request.control.endpoint_generation += 1;
    assert_invalidated(
        endpoint.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::EndpointGenerationMismatch,
    );

    let mut direction = ack_ready_harness();
    direction.port.request.control.publication.store(
        publication(
            ProducerIsolatedSpscDirectionV1::Response,
            ProducerIsolatedSpscSlotStateV1::Empty,
        ),
        Ordering::Relaxed,
    );
    assert_invalidated(
        direction.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );

    let mut head = ack_ready_harness();
    head.port.request.control.head_sequence = 2;
    assert_invalidated(
        head.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
    );

    let mut generation = ack_ready_harness();
    generation.port.request.control.ack_direction_generation = 2;
    assert_invalidated(
        generation.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::OperationGenerationMismatch,
    );

    let mut event = ack_ready_harness();
    event.port.request.control.event_sequence = 2;
    assert_invalidated(
        event.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
    );

    let mut state = ack_ready_harness();
    state.port.request.control.store_state(
        ProducerIsolatedSpscSlotStateV1::Consuming,
        Ordering::Relaxed,
    );
    assert_invalidated(
        state.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::CompletionViolation,
    );
}

#[test]
fn bounded_event_sink_and_event_sequence_preflight_before_publication() {
    let mut full = TestEndpointHarnessV1::new_verified_with_capacity(2);
    assert_invalidated(
        full.producer.reserve_outbound(&mut full.port),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );
    assert!(!full.port.trace.iter().any(|op| {
        matches!(
            op,
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Data,
                ProducerIsolatedSpscSlotStateV1::Reserved
            )
        )
    }));

    let mut exhausted = TestEndpointHarnessV1::new_verified();
    exhausted
        .producer
        .set_next_runtime_event_sequence_for_test(u64::MAX - 1);
    assert_invalidated(
        exhausted.producer.reserve_outbound(&mut exhausted.port),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceExhausted,
    );
    assert!(!exhausted.port.trace.iter().any(|op| {
        matches!(
            op,
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Request,
                TestPageKindV1::Data,
                ProducerIsolatedSpscSlotStateV1::Reserved
            )
        )
    }));

    let mut complete = TestEndpointHarnessV1::new_verified();
    complete.producer_send_request(&[0x91; 8]).expect("request");
    let mut consumer_observation = complete
        .consumer_wait_and_observe()
        .expect("consumer observation");
    let consumer_inbound = consumer_observation.take_inbound().expect("request claim");
    complete
        .consumer_complete_request_and_send_response(consumer_inbound, &[0x92; 8])
        .expect("ACK and response");
    let mut producer_observation = complete
        .producer_wait_and_observe()
        .expect("producer observation");
    let producer_inbound = producer_observation.take_inbound().expect("response claim");
    complete.port.event_capacity = complete.port.events.len() + 1;
    let trace_start = complete.port.trace.len();
    assert_invalidated(
        complete.producer_complete_response(producer_inbound),
        ProducerIsolatedSpscRuntimeReasonV1::ResourceLost,
    );
    assert_eq!(complete.port.response.control.ack_sequence, 0);
    assert!(!complete.port.trace[trace_start..].iter().any(|op| {
        matches!(
            op,
            TestTraceOpV1::Release(
                ProducerIsolatedSpscDirectionV1::Response,
                TestPageKindV1::Control,
                ProducerIsolatedSpscSlotStateV1::Empty
            )
        )
    }));
}

fn first_request_ack_reclaimed_harness() -> TestEndpointHarnessV1 {
    let mut harness = TestEndpointHarnessV1::new_verified();
    harness
        .producer_send_request(&[0xA1; 8])
        .expect("first request");
    let mut observation = harness
        .consumer_wait_and_observe()
        .expect("first request observation");
    assert_eq!(observation.progress, 1);
    let inbound = observation.take_inbound().expect("first request claim");
    harness
        .consumer
        .complete_inbound(&mut harness.port, inbound)
        .expect("first request ACK");
    assert_eq!(
        harness
            .producer_wait_and_observe()
            .expect("first ACK reclaim")
            .progress,
        1
    );
    harness
}

#[test]
fn duplicate_retained_ack_never_reemits_completion() {
    let mut harness = first_request_ack_reclaimed_harness();
    harness.port.pending_response_events = 1;
    let before = harness.protocol_snapshot();
    let duplicate = harness
        .producer_wait_and_observe()
        .expect("retained ACK duplicate is no-progress");
    assert_eq!(duplicate.progress, 0);
    assert!(duplicate.outbound_completion().is_none());
    assert_eq!(harness.protocol_snapshot(), before);
}

#[test]
fn second_round_retained_previous_ack_is_no_progress_then_roundtrip_succeeds() {
    let mut harness = first_request_ack_reclaimed_harness();
    harness
        .producer_send_request(&[0xA2; 8])
        .expect("second request");
    harness.port.pending_response_events = 1;
    let before = harness.protocol_snapshot();
    let retained = harness
        .producer_wait_and_observe()
        .expect("retained previous ACK is no-progress");
    assert_eq!(retained.progress, 0);
    assert!(retained.outbound_completion().is_none());
    assert_eq!(harness.protocol_snapshot(), before);

    let mut observation = harness
        .consumer_wait_and_observe()
        .expect("second request observation");
    assert_eq!(observation.progress, 1);
    let inbound = observation.take_inbound().expect("second request claim");
    harness
        .consumer
        .complete_inbound(&mut harness.port, inbound)
        .expect("second request ACK");
    assert_eq!(
        harness
            .producer_wait_and_observe()
            .expect("second ACK reclaim")
            .progress,
        1
    );
}

#[test]
fn second_round_consuming_with_retained_previous_ack_is_no_progress() {
    let mut harness = first_request_ack_reclaimed_harness();
    harness
        .producer_send_request(&[0xA4; 8])
        .expect("second request");
    let mut observation = harness
        .consumer_wait_and_observe()
        .expect("consumer enters second Consuming state");
    assert_eq!(observation.progress, 1);
    let inbound = observation.take_inbound().expect("second request claim");
    assert_eq!(
        harness.port.request.control.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Consuming)
    );
    assert_eq!(harness.port.request.control.head_sequence, 2);
    assert_eq!(harness.port.request.control.ack_sequence, 1);
    assert_eq!(harness.port.request.control.ack_direction_generation, 1);
    assert_eq!(harness.port.request.control.event_sequence, 1);

    harness.port.pending_response_events = 1;
    let before = harness.protocol_snapshot();
    let retained = harness
        .producer_wait_and_observe()
        .expect("exact retained ACK while Consuming is no-progress");
    assert_eq!(retained.progress, 0);
    assert!(retained.outbound_completion().is_none());
    assert_eq!(harness.protocol_snapshot(), before);

    harness
        .consumer
        .complete_inbound(&mut harness.port, inbound)
        .expect("second ACK completes");
    assert_eq!(
        harness
            .producer_wait_and_observe()
            .expect("producer reclaims second ACK")
            .progress,
        1
    );
}

#[test]
fn zero_control_regression_after_prior_ack_terminally_invalidates() {
    let mut idle = first_request_ack_reclaimed_harness();
    idle.port.request.control.head_sequence = 0;
    idle.port.request.control.ack_sequence = 0;
    idle.port.request.control.ack_direction_generation = 0;
    idle.port.request.control.event_sequence = 0;
    idle.port.pending_response_events = 1;
    assert_invalidated(
        idle.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
    );

    let mut inflight = first_request_ack_reclaimed_harness();
    inflight
        .producer_send_request(&[0xA3; 8])
        .expect("second request");
    inflight.port.request.control.head_sequence = 0;
    inflight.port.request.control.ack_sequence = 0;
    inflight.port.request.control.ack_direction_generation = 0;
    inflight.port.request.control.event_sequence = 0;
    inflight.port.pending_response_events = 1;
    assert_invalidated(
        inflight.producer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
    );
}

#[test]
fn inbound_empty_requires_exact_previous_sequence_and_generation() {
    let mut exact = first_request_ack_reclaimed_harness();
    exact.port.pending_request_events = 1;
    assert_eq!(
        exact
            .consumer_wait_and_observe()
            .expect("exact previous Empty is no-progress")
            .progress,
        0
    );

    let mut wrong_sequence = first_request_ack_reclaimed_harness();
    wrong_sequence.port.request.data.tail_sequence = 2;
    wrong_sequence.port.pending_request_events = 1;
    assert_invalidated(
        wrong_sequence.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
    );

    let mut wrong_generation = first_request_ack_reclaimed_harness();
    wrong_generation.port.request.data.direction_generation = 2;
    wrong_generation.port.pending_request_events = 1;
    assert_invalidated(
        wrong_generation.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::OperationGenerationMismatch,
    );
}

#[test]
fn inbound_reserved_requires_current_expected_sequence_and_generation() {
    let mut wrong_sequence = TestEndpointHarnessV1::new_verified();
    wrong_sequence
        .producer
        .reserve_outbound(&mut wrong_sequence.port)
        .expect("reserve");
    wrong_sequence.port.request.data.tail_sequence = 2;
    wrong_sequence
        .port
        .signal(ProducerIsolatedSpscDirectionV1::Request)
        .expect("synthetic wake");
    assert_invalidated(
        wrong_sequence.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
    );

    let mut wrong_generation = TestEndpointHarnessV1::new_verified();
    wrong_generation
        .producer
        .reserve_outbound(&mut wrong_generation.port)
        .expect("reserve");
    wrong_generation.port.request.data.direction_generation = 2;
    wrong_generation
        .port
        .signal(ProducerIsolatedSpscDirectionV1::Request)
        .expect("synthetic wake");
    assert_invalidated(
        wrong_generation.consumer_wait_and_observe(),
        ProducerIsolatedSpscRuntimeReasonV1::OperationGenerationMismatch,
    );
}

// Descriptor-handoff shaped exchange over both directions.  The Producer (the
// linux_compat guest) sends one request.  The Consumer (OrchestratorOS)
// publishes its ACK message and only then completes the request; boundary-policy
// pins that caller order.  Each runtime call below is one atomic step of a
// two-party schedule, so a peer step may fall between any two local calls.
const EXCHANGE_REQUEST_FOR_TEST_V1: [u8; 256] = [0x51; 256];
const EXCHANGE_ACK_FOR_TEST_V1: [u8; 192] = [0xA7; 192];

fn exchange_until_ack_consumed_before_request_completion_v1() -> TestEndpointHarnessV1 {
    let mut harness = TestEndpointHarnessV1::new_verified();
    let request_claim = send_and_take_request_claim(&mut harness, &EXCHANGE_REQUEST_FOR_TEST_V1);
    harness
        .consumer
        .reserve_outbound(&mut harness.port)
        .expect("ACK reserve");
    harness
        .consumer
        .publish_outbound(&mut harness.port, &EXCHANGE_ACK_FOR_TEST_V1)
        .expect("ACK publish");

    // The Producer drives between the Consumer's publish and its completion.
    let mut ack_only = harness
        .producer_wait_and_observe()
        .expect("ACK wake before the request completion");
    assert_eq!(ack_only.progress, 1);
    assert!(ack_only.outbound_completion().is_none());
    assert_eq!(
        ack_only.inbound_payload(),
        Some(EXCHANGE_ACK_FOR_TEST_V1.as_slice())
    );
    let ack_claim = ack_only.take_inbound().expect("exact ACK claim");
    harness
        .producer_complete_response(ack_claim)
        .expect("Producer consumes the ACK");

    harness
        .consumer
        .complete_inbound(&mut harness.port, request_claim)
        .expect("Consumer completes the request after its ACK publish");

    // Neither writer has observed the ACK of its own slot yet, so both data
    // pages still carry the Ready slot whose ACK is already published.
    assert_eq!(
        harness.port.request.data.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Ready)
    );
    assert_eq!(
        harness.port.response.data.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Ready)
    );
    assert_eq!(harness.port.request.data.tail_sequence, 1);
    assert_eq!(harness.port.response.data.tail_sequence, 1);
    assert_eq!(harness.port.request.control.ack_sequence, 1);
    assert_eq!(harness.port.response.control.ack_sequence, 1);
    assert_eq!(
        harness.producer.state_for_test().expected_inbound_sequence,
        2
    );
    assert_eq!(
        harness.consumer.state_for_test().expected_inbound_sequence,
        2
    );
    harness
}

fn assert_exchange_settled_v1(harness: &TestEndpointHarnessV1) {
    assert_eq!(harness.producer.state_for_test().terminal_reason, None);
    assert_eq!(harness.consumer.state_for_test().terminal_reason, None);
    assert_eq!(
        harness.port.request.data.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Empty)
    );
    assert_eq!(
        harness.port.response.data.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Empty)
    );
    assert_eq!(
        harness.port.request.control.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Empty)
    );
    assert_eq!(
        harness.port.response.control.state(),
        Some(ProducerIsolatedSpscSlotStateV1::Empty)
    );
    assert_eq!(harness.port.request.control.ack_sequence, 1);
    assert_eq!(harness.port.response.control.ack_sequence, 1);
    assert!(harness.port.events.iter().all(|event| {
        event.kind != ProducerIsolatedSpscRuntimeEventKindV1::Invalidated as u16
            && event.acceptance_eligible == 0
            && event.release_proof == 0
            && validate_producer_isolated_spsc_runtime_event_v1(event) == Ok(())
    }));
}

#[test]
fn producer_wake_on_request_completion_sees_its_acked_response_slot_as_no_progress() {
    let mut harness = exchange_until_ack_consumed_before_request_completion_v1();

    let mut completed = harness
        .producer_wait_and_observe()
        .expect("the Ready slot the Producer already ACKed is not a sequence gap");
    assert_eq!(completed.progress, 1);
    assert!(
        completed
            .take_outbound_completion()
            .expect("request completion")
            .matches_payload(&EXCHANGE_REQUEST_FOR_TEST_V1)
    );
    assert!(completed.take_inbound().is_none());
    assert!(harness.producer.state_for_test().inbound_inflight.is_none());
    assert_eq!(
        harness.producer.state_for_test().expected_inbound_sequence,
        2
    );

    let mut delivered = harness
        .consumer_wait_and_observe()
        .expect("Consumer reclaims its ACK slot");
    assert_eq!(delivered.progress, 1);
    assert!(
        delivered
            .take_outbound_completion()
            .expect("ACK delivery")
            .matches_payload(&EXCHANGE_ACK_FOR_TEST_V1)
    );
    assert!(delivered.take_inbound().is_none());
    assert_exchange_settled_v1(&harness);
}

#[test]
fn consumer_wake_on_ack_delivery_sees_its_acked_request_slot_as_no_progress() {
    let mut harness = exchange_until_ack_consumed_before_request_completion_v1();

    let mut delivered = harness
        .consumer_wait_and_observe()
        .expect("the Ready slot the Consumer already ACKed is not a sequence gap");
    assert_eq!(delivered.progress, 1);
    assert!(
        delivered
            .take_outbound_completion()
            .expect("ACK delivery")
            .matches_payload(&EXCHANGE_ACK_FOR_TEST_V1)
    );
    assert!(delivered.take_inbound().is_none());
    assert!(harness.consumer.state_for_test().inbound_inflight.is_none());
    assert_eq!(
        harness.consumer.state_for_test().expected_inbound_sequence,
        2
    );

    let mut completed = harness
        .producer_wait_and_observe()
        .expect("Producer reclaims its request slot");
    assert_eq!(completed.progress, 1);
    assert!(
        completed
            .take_outbound_completion()
            .expect("request completion")
            .matches_payload(&EXCHANGE_REQUEST_FOR_TEST_V1)
    );
    assert!(completed.take_inbound().is_none());
    assert_exchange_settled_v1(&harness);
}

#[test]
fn acked_ready_slot_with_any_identity_drift_still_invalidates() {
    for mutation in 0..3 {
        let mut harness = exchange_until_ack_consumed_before_request_completion_v1();
        match mutation {
            0 => harness.port.response.data.tail_sequence = 3,
            1 => harness.port.response.data.direction_generation = 2,
            _ => harness.port.response.data.payload_digest = Digest256::from_bytes([0x3C; 32]),
        }
        assert_invalidated(
            harness.producer_wait_and_observe(),
            ProducerIsolatedSpscRuntimeReasonV1::SequenceGap,
        );
        assert_eq!(harness.port.response.control.ack_sequence, 1);
        assert!(harness.producer.state_for_test().inbound_inflight.is_none());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExchangeActionV1 {
    Producer,
    Consumer,
    ProducerLateWake,
    ConsumerLateWake,
}

#[derive(Clone, Copy, Debug)]
struct ExchangeScheduleConfigV1 {
    /// A wake is only a notification: a signal can be counted after the page
    /// write it announced was already observed.  Each side may see this many
    /// such wakes at any point of its poll loop.
    late_wakes_per_side: u8,
    /// Production callers stop driving once their part of the exchange is
    /// complete.  `true` keeps honoring every pending wake afterwards.
    drive_after_completion: bool,
}

struct ExchangeModelV1 {
    harness: TestEndpointHarnessV1,
    config: ExchangeScheduleConfigV1,
    producer_step: u8,
    producer_claim: Option<LocalRuntimeInboundV1>,
    producer_request_completed: bool,
    producer_ack_consumed: bool,
    consumer_step: u8,
    consumer_claim: Option<LocalRuntimeInboundV1>,
    consumer_ack_delivered: bool,
    late_wakes: [u8; 2],
}

impl ExchangeModelV1 {
    fn new(config: ExchangeScheduleConfigV1) -> Self {
        Self {
            harness: TestEndpointHarnessV1::new_verified(),
            config,
            producer_step: 0,
            producer_claim: None,
            producer_request_completed: false,
            producer_ack_consumed: false,
            consumer_step: 0,
            consumer_claim: None,
            consumer_ack_delivered: false,
            late_wakes: [0; 2],
        }
    }

    fn producer_polls(&self) -> bool {
        self.producer_step == 2
            && self.producer_claim.is_none()
            && (self.config.drive_after_completion
                || !(self.producer_request_completed && self.producer_ack_consumed))
    }

    fn consumer_polls(&self) -> bool {
        matches!(self.consumer_step, 0 | 4)
            && (self.config.drive_after_completion || !self.consumer_ack_delivered)
    }

    fn enabled_actions(&self) -> std::vec::Vec<ExchangeActionV1> {
        let port = &self.harness.port;
        let mut enabled = std::vec::Vec::new();
        if self.producer_step < 2
            || self.producer_claim.is_some()
            || (self.producer_polls() && port.pending_response_events > 0)
        {
            enabled.push(ExchangeActionV1::Producer);
        }
        if matches!(self.consumer_step, 1..=3)
            || (self.consumer_polls() && port.pending_request_events > 0)
        {
            enabled.push(ExchangeActionV1::Consumer);
        }
        if self.producer_polls()
            && port.pending_response_events == 0
            && port.absolute_signal_totals[1] > 0
            && self.late_wakes[0] < self.config.late_wakes_per_side
        {
            enabled.push(ExchangeActionV1::ProducerLateWake);
        }
        if self.consumer_polls()
            && port.pending_request_events == 0
            && port.absolute_signal_totals[0] > 0
            && self.late_wakes[1] < self.config.late_wakes_per_side
        {
            enabled.push(ExchangeActionV1::ConsumerLateWake);
        }
        enabled
    }

    fn apply(&mut self, action: ExchangeActionV1) -> Result<(), TestRuntimeErrorV1> {
        match action {
            ExchangeActionV1::Producer => self.producer_program_step(),
            ExchangeActionV1::Consumer => self.consumer_program_step(),
            ExchangeActionV1::ProducerLateWake => {
                self.late_wakes[0] += 1;
                self.harness.port.pending_response_events = 1;
                self.producer_drive()
            }
            ExchangeActionV1::ConsumerLateWake => {
                self.late_wakes[1] += 1;
                self.harness.port.pending_request_events = 1;
                self.consumer_drive()
            }
        }
    }

    fn producer_program_step(&mut self) -> Result<(), TestRuntimeErrorV1> {
        match self.producer_step {
            0 => {
                self.harness
                    .producer
                    .reserve_outbound(&mut self.harness.port)?;
                self.producer_step = 1;
                Ok(())
            }
            1 => {
                self.harness
                    .producer
                    .publish_outbound(&mut self.harness.port, &EXCHANGE_REQUEST_FOR_TEST_V1)?;
                self.producer_step = 2;
                Ok(())
            }
            _ => match self.producer_claim.take() {
                Some(claim) => {
                    self.harness.producer_complete_response(claim)?;
                    self.producer_ack_consumed = true;
                    Ok(())
                }
                None => self.producer_drive(),
            },
        }
    }

    fn producer_drive(&mut self) -> Result<(), TestRuntimeErrorV1> {
        let mut observation = self.harness.producer_wait_and_observe()?;
        if let Some(completion) = observation.take_outbound_completion() {
            assert!(!self.producer_request_completed, "one request completion");
            assert!(completion.matches_payload(&EXCHANGE_REQUEST_FOR_TEST_V1));
            self.producer_request_completed = true;
        }
        if let Some(inbound) = observation.take_inbound() {
            assert!(!self.producer_ack_consumed, "one ACK claim");
            assert_eq!(inbound.payload(), EXCHANGE_ACK_FOR_TEST_V1.as_slice());
            self.producer_claim = Some(inbound);
        }
        Ok(())
    }

    fn consumer_program_step(&mut self) -> Result<(), TestRuntimeErrorV1> {
        match self.consumer_step {
            1 => {
                self.harness
                    .consumer
                    .reserve_outbound(&mut self.harness.port)?;
                self.consumer_step = 2;
                Ok(())
            }
            2 => {
                self.harness
                    .consumer
                    .publish_outbound(&mut self.harness.port, &EXCHANGE_ACK_FOR_TEST_V1)?;
                self.consumer_step = 3;
                Ok(())
            }
            3 => {
                let claim = self.consumer_claim.take().expect("retained request claim");
                self.harness
                    .consumer
                    .complete_inbound(&mut self.harness.port, claim)?;
                self.consumer_step = 4;
                Ok(())
            }
            _ => self.consumer_drive(),
        }
    }

    fn consumer_drive(&mut self) -> Result<(), TestRuntimeErrorV1> {
        let mut observation = self.harness.consumer_wait_and_observe()?;
        if let Some(completion) = observation.take_outbound_completion() {
            assert!(!self.consumer_ack_delivered, "one ACK delivery");
            assert!(completion.matches_payload(&EXCHANGE_ACK_FOR_TEST_V1));
            self.consumer_ack_delivered = true;
        }
        if let Some(inbound) = observation.take_inbound() {
            assert_eq!(self.consumer_step, 0, "one request claim");
            assert_eq!(inbound.payload(), EXCHANGE_REQUEST_FOR_TEST_V1.as_slice());
            self.consumer_claim = Some(inbound);
            self.consumer_step = 1;
        }
        Ok(())
    }

    fn exchange_complete(&self) -> bool {
        self.producer_request_completed
            && self.producer_ack_consumed
            && self.consumer_ack_delivered
            && self
                .harness
                .producer
                .state_for_test()
                .terminal_reason
                .is_none()
            && self
                .harness
                .consumer
                .state_for_test()
                .terminal_reason
                .is_none()
    }
}

#[derive(Default)]
struct ExchangeExplorationV1 {
    complete_schedules: usize,
    failures: std::vec::Vec<(std::vec::Vec<ExchangeActionV1>, Option<TestRuntimeErrorV1>)>,
}

fn explore_exchange_schedules_v1(
    config: ExchangeScheduleConfigV1,
    prefix: &mut std::vec::Vec<ExchangeActionV1>,
    exploration: &mut ExchangeExplorationV1,
) {
    let mut model = ExchangeModelV1::new(config);
    if let Some((last, earlier)) = prefix.split_last() {
        for action in earlier {
            model.apply(*action).expect("explored prefix replays");
        }
        if let Err(error) = model.apply(*last) {
            exploration.failures.push((prefix.clone(), Some(error)));
            return;
        }
    }
    let enabled = model.enabled_actions();
    let program_step_enabled = enabled.iter().any(|action| {
        matches!(
            action,
            ExchangeActionV1::Producer | ExchangeActionV1::Consumer
        )
    });
    if !program_step_enabled && !model.exchange_complete() {
        // No pending wake and no local step: the exchange can never finish.
        exploration.failures.push((prefix.clone(), None));
        return;
    }
    if enabled.is_empty() {
        exploration.complete_schedules += 1;
        return;
    }
    for action in enabled {
        prefix.push(action);
        explore_exchange_schedules_v1(config, prefix, exploration);
        prefix.pop();
    }
}

#[test]
fn every_schedule_of_ack_before_completion_exchange_completes_without_invalidation() {
    let configs = [
        // Production callers, each wake observed exactly once.
        ExchangeScheduleConfigV1 {
            late_wakes_per_side: 0,
            drive_after_completion: false,
        },
        ExchangeScheduleConfigV1 {
            late_wakes_per_side: 1,
            drive_after_completion: false,
        },
        ExchangeScheduleConfigV1 {
            late_wakes_per_side: 1,
            drive_after_completion: true,
        },
    ];
    let mut complete_schedules = [0usize; 3];
    for (index, config) in configs.into_iter().enumerate() {
        let mut exploration = ExchangeExplorationV1::default();
        explore_exchange_schedules_v1(config, &mut std::vec::Vec::new(), &mut exploration);
        assert!(
            exploration.failures.is_empty(),
            "{config:?}: {} failing schedule prefixes, {} complete schedules; failures: {:#?}",
            exploration.failures.len(),
            exploration.complete_schedules,
            exploration.failures
        );
        complete_schedules[index] = exploration.complete_schedules;
    }
    // Fixed counts: a change here means the explored schedule set changed.
    assert_eq!(complete_schedules, [5, 11, 25]);
}
