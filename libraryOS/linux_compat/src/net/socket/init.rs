use super::*;
use sha2::{Digest, Sha256};

pub fn has_client_v0_caps(boot_info: *const BootInfo) -> bool {
    select_xchan_pages_from_bootinfo(boot_info).is_ok()
}

pub fn init_client_from_bootinfo(boot_info: *const BootInfo) -> Result<()> {
    let layout = layout();
    if !CLIENT_INIT_DONE.load(Ordering::Acquire) {
        let caps = select_xchan_pages_from_bootinfo(boot_info)?;

        // map rings
        map_ring_pages(request_base(), &caps[0..2])?;
        map_ring_pages(response_base(), &caps[2..4])?;

        // producer init: req ring (DisplayOS -> NetworkOS)
        init_producer_header(request_base(), layout);

        CLIENT_INIT_DONE.store(true, Ordering::Release);
    }

    // resp doorbell publish (DisplayOS -> NetworkOS, targeting DisplayOS):
    // NetworkOS uses this doorbell strictly for response delivery.
    if RESP_DOORBELL_EVENT_ID.load(Ordering::Acquire) == 0 {
        let hdr = unsafe { &*resp_header_ptr() };
        require_header_ready(hdr, layout)?;
        if hdr.reserved1.load(Ordering::Acquire) != 0 {
            let packed = unsafe { core::ptr::read_volatile(&hdr.reserved2) };
            let mac = unsafe { core::ptr::read_volatile(&hdr.reserved3) };
            if let Some(cap) = unpack_cap(packed, mac) {
                let event_id = libos_common::eventtx::event_id_of(&cap);
                RESP_DOORBELL_EVENT_ID.store(event_id, Ordering::Release);
                RESP_DOORBELL_LAST_TOTAL.store(0, Ordering::Release);
                return Ok(());
            }
            return Err(Error::IOError);
        }

        let cfg = libos_common::kxps_generated::CH_NETWORK_TO_DISPLAY;
        let mut doorbell = Capability::default();
        libos_common::eventtx::event_create(
            &mut doorbell,
            cfg.doorbell_rate,
            cfg.doorbell_burst,
            0,
        )?;
        exo_grant(NETWORKOS_PID, &doorbell)?;
        publish_doorbell_cap_to_header(resp_header_ptr(), &doorbell);

        let event_id = libos_common::eventtx::event_id_of(&doorbell);
        RESP_DOORBELL_EVENT_ID.store(event_id, Ordering::Release);
        RESP_DOORBELL_LAST_TOTAL.store(0, Ordering::Release);

        let ticket = RESP_DOORBELL_PUBLISH_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if ticket == 0 {
            let res_id = cap_res_id(&doorbell);
            serial_println!(
                "[NET][sock] resp doorbell published to pid={} res=0x{:08x}",
                NETWORKOS_PID,
                res_id
            );
        }
    }
    Ok(())
}

pub fn resp_doorbell_event_id() -> u32 {
    RESP_DOORBELL_EVENT_ID.load(Ordering::Acquire)
}

pub fn resp_doorbell_event_id_v1() -> u32 {
    RESP_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire)
}

pub fn heartbeat_doorbell_event_id_v1() -> u32 {
    HEARTBEAT_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire)
}

#[inline(always)]
fn v1_doorbell_init_complete() -> bool {
    RESP_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire) != 0
        && HEARTBEAT_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire) != 0
}

pub fn reset_resp_doorbell_event_id() {
    RESP_DOORBELL_EVENT_ID.store(0, Ordering::Release);
    RESP_DOORBELL_LAST_TOTAL.store(0, Ordering::Release);
    *RESP_DOORBELL_CAP.lock() = None;
    RESP_DOORBELL_LOG_COUNT.store(0, Ordering::Release);
    RESP_DOORBELL_PUBLISH_LOG_COUNT.store(0, Ordering::Release);
}

pub fn reset_resp_doorbell_event_id_v1() {
    let _guard = CLIENT_V1_INIT_RESET_LOCK.lock();
    clear_active_v1_client_doorbell_header_lanes_locked(true, false);
    RESP_DOORBELL_EVENT_ID_V1.store(0, Ordering::Release);
    RESP_DOORBELL_LAST_TOTAL_V1.store(0, Ordering::Release);
    #[cfg(test)]
    reset_test_eventtx_signals_total(1);
    #[cfg(test)]
    reset_test_eventtx_signals_total(3);
    *RESP_DOORBELL_CAP_V1.lock() = None;
    RESP_DOORBELL_LOG_COUNT_V1.store(0, Ordering::Release);
    RESP_DOORBELL_PUBLISH_LOG_COUNT_V1.store(0, Ordering::Release);
}

pub fn reset_heartbeat_doorbell_event_id_v1() {
    let _guard = CLIENT_V1_INIT_RESET_LOCK.lock();
    clear_active_v1_client_doorbell_header_lanes_locked(false, true);
    HEARTBEAT_DOORBELL_EVENT_ID_V1.store(0, Ordering::Release);
    HEARTBEAT_DOORBELL_LAST_TOTAL_V1.store(0, Ordering::Release);
    #[cfg(test)]
    reset_test_eventtx_signals_total(2);
    #[cfg(test)]
    reset_test_eventtx_signals_total(4);
    *HEARTBEAT_DOORBELL_CAP_V1.lock() = None;
    HEARTBEAT_DOORBELL_LOG_COUNT_V1.store(0, Ordering::Release);
    HEARTBEAT_DOORBELL_PUBLISH_LOG_COUNT_V1.store(0, Ordering::Release);
}

pub fn poll_resp_doorbell_signals() -> Result<bool> {
    let event_id = RESP_DOORBELL_EVENT_ID.load(Ordering::Acquire);
    query_resp_doorbell_signal_change(event_id, &RESP_DOORBELL_LAST_TOTAL, "v0", true)
}

pub fn poll_resp_doorbell_signals_v1() -> Result<bool> {
    let event_id = RESP_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire);
    query_resp_doorbell_signal_change(event_id, &RESP_DOORBELL_LAST_TOTAL_V1, "v1", true)
}

pub fn peek_resp_doorbell_signals_v1() -> Result<bool> {
    let event_id = RESP_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire);
    query_resp_doorbell_signal_change(event_id, &RESP_DOORBELL_LAST_TOTAL_V1, "v1", false)
}

pub fn poll_heartbeat_doorbell_signals_v1() -> Result<bool> {
    let event_id = HEARTBEAT_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire);
    query_resp_doorbell_signal_change(event_id, &HEARTBEAT_DOORBELL_LAST_TOTAL_V1, "v1-hb", true)
}

const V1_DOORBELL_LANE_RESPONSE: u8 = 1;
const V1_DOORBELL_LANE_HEARTBEAT: u8 = 2;

#[cfg(test)]
static TEST_V1_DOORBELL_INSTALL_PAUSE_BEFORE_EVENT_PUBLISH_LANE: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_V1_DOORBELL_INSTALL_WAITING_BEFORE_EVENT_PUBLISH_LANE: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_V1_DOORBELL_CREATE_PAUSE_BEFORE_PUBLISH_LANE: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_V1_DOORBELL_CREATE_WAITING_BEFORE_PUBLISH_LANE: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_V1_DOORBELL_CREATE_PAUSE_RELEASED: AtomicBool = AtomicBool::new(true);
#[cfg(test)]
static TEST_V1_DOORBELL_CREATE_PAUSE_AFTER_HEADER_PUBLISH_LANE: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_V1_DOORBELL_CREATE_WAITING_AFTER_HEADER_PUBLISH_LANE: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_V1_DOORBELL_CREATE_AFTER_HEADER_PUBLISH_RELEASED: AtomicBool = AtomicBool::new(true);
#[cfg(test)]
static TEST_V1_DOORBELL_CREATE_COUNT_RESPONSE: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_V1_DOORBELL_CREATE_COUNT_HEARTBEAT: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_V1_DOORBELL_NEXT_CREATED_EVENT_ID_RESPONSE: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_V1_DOORBELL_NEXT_CREATED_EVENT_ID_HEARTBEAT: AtomicU32 = AtomicU32::new(0);

#[cfg(test)]
fn bump_test_v1_doorbell_create_count(lane: u8) {
    match lane {
        V1_DOORBELL_LANE_RESPONSE => {
            TEST_V1_DOORBELL_CREATE_COUNT_RESPONSE.fetch_add(1, Ordering::AcqRel);
        }
        V1_DOORBELL_LANE_HEARTBEAT => {
            TEST_V1_DOORBELL_CREATE_COUNT_HEARTBEAT.fetch_add(1, Ordering::AcqRel);
        }
        _ => {}
    }
}

#[cfg(test)]
fn maybe_pause_v1_doorbell_create_before_publish(lane: u8) {
    bump_test_v1_doorbell_create_count(lane);
    if TEST_V1_DOORBELL_CREATE_PAUSE_BEFORE_PUBLISH_LANE
        .compare_exchange(u32::from(lane), 0, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    TEST_V1_DOORBELL_CREATE_WAITING_BEFORE_PUBLISH_LANE.store(u32::from(lane), Ordering::Release);
    while !TEST_V1_DOORBELL_CREATE_PAUSE_RELEASED.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    TEST_V1_DOORBELL_CREATE_WAITING_BEFORE_PUBLISH_LANE.store(0, Ordering::Release);
}

#[cfg(not(test))]
#[inline(always)]
fn maybe_pause_v1_doorbell_create_before_publish(_lane: u8) {}

#[cfg(test)]
fn maybe_pause_v1_doorbell_create_after_header_publish(lane: u8) {
    if TEST_V1_DOORBELL_CREATE_PAUSE_AFTER_HEADER_PUBLISH_LANE
        .compare_exchange(u32::from(lane), 0, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    TEST_V1_DOORBELL_CREATE_WAITING_AFTER_HEADER_PUBLISH_LANE
        .store(u32::from(lane), Ordering::Release);
    while !TEST_V1_DOORBELL_CREATE_AFTER_HEADER_PUBLISH_RELEASED.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    TEST_V1_DOORBELL_CREATE_WAITING_AFTER_HEADER_PUBLISH_LANE.store(0, Ordering::Release);
}

#[cfg(not(test))]
#[inline(always)]
fn maybe_pause_v1_doorbell_create_after_header_publish(_lane: u8) {}

#[cfg(test)]
fn set_test_v1_doorbell_create_pause_before_publish_lane(lane: u8) {
    TEST_V1_DOORBELL_CREATE_PAUSE_RELEASED.store(false, Ordering::Release);
    TEST_V1_DOORBELL_CREATE_WAITING_BEFORE_PUBLISH_LANE.store(0, Ordering::Release);
    TEST_V1_DOORBELL_CREATE_PAUSE_BEFORE_PUBLISH_LANE.store(u32::from(lane), Ordering::Release);
}

#[cfg(test)]
fn release_test_v1_doorbell_create_pause_before_publish() {
    TEST_V1_DOORBELL_CREATE_PAUSE_RELEASED.store(true, Ordering::Release);
    TEST_V1_DOORBELL_CREATE_WAITING_BEFORE_PUBLISH_LANE.store(0, Ordering::Release);
}

#[cfg(test)]
fn test_v1_doorbell_create_waiting_before_publish_lane() -> u8 {
    TEST_V1_DOORBELL_CREATE_WAITING_BEFORE_PUBLISH_LANE.load(Ordering::Acquire) as u8
}

#[cfg(test)]
fn set_test_v1_doorbell_create_pause_after_header_publish_lane(lane: u8) {
    TEST_V1_DOORBELL_CREATE_AFTER_HEADER_PUBLISH_RELEASED.store(false, Ordering::Release);
    TEST_V1_DOORBELL_CREATE_WAITING_AFTER_HEADER_PUBLISH_LANE.store(0, Ordering::Release);
    TEST_V1_DOORBELL_CREATE_PAUSE_AFTER_HEADER_PUBLISH_LANE
        .store(u32::from(lane), Ordering::Release);
}

#[cfg(test)]
fn release_test_v1_doorbell_create_pause_after_header_publish() {
    TEST_V1_DOORBELL_CREATE_AFTER_HEADER_PUBLISH_RELEASED.store(true, Ordering::Release);
    TEST_V1_DOORBELL_CREATE_WAITING_AFTER_HEADER_PUBLISH_LANE.store(0, Ordering::Release);
}

#[cfg(test)]
fn test_v1_doorbell_create_waiting_after_header_publish_lane() -> u8 {
    TEST_V1_DOORBELL_CREATE_WAITING_AFTER_HEADER_PUBLISH_LANE.load(Ordering::Acquire) as u8
}

#[cfg(test)]
fn reset_test_v1_doorbell_create_counts() {
    TEST_V1_DOORBELL_CREATE_COUNT_RESPONSE.store(0, Ordering::Release);
    TEST_V1_DOORBELL_CREATE_COUNT_HEARTBEAT.store(0, Ordering::Release);
}

#[cfg(test)]
fn test_v1_doorbell_create_count(lane: u8) -> usize {
    match lane {
        V1_DOORBELL_LANE_RESPONSE => TEST_V1_DOORBELL_CREATE_COUNT_RESPONSE.load(Ordering::Acquire),
        V1_DOORBELL_LANE_HEARTBEAT => {
            TEST_V1_DOORBELL_CREATE_COUNT_HEARTBEAT.load(Ordering::Acquire)
        }
        _ => 0,
    }
}

#[cfg(test)]
fn set_test_v1_next_created_event_id(lane: u8, event_id: u32) {
    match lane {
        V1_DOORBELL_LANE_RESPONSE => {
            TEST_V1_DOORBELL_NEXT_CREATED_EVENT_ID_RESPONSE.store(event_id, Ordering::Release);
        }
        V1_DOORBELL_LANE_HEARTBEAT => {
            TEST_V1_DOORBELL_NEXT_CREATED_EVENT_ID_HEARTBEAT.store(event_id, Ordering::Release);
        }
        _ => {}
    }
}

#[cfg(test)]
fn reset_test_v1_next_created_event_ids() {
    TEST_V1_DOORBELL_NEXT_CREATED_EVENT_ID_RESPONSE.store(0, Ordering::Release);
    TEST_V1_DOORBELL_NEXT_CREATED_EVENT_ID_HEARTBEAT.store(0, Ordering::Release);
}

#[cfg(test)]
fn maybe_pause_v1_doorbell_install_before_event_publish(lane: u8) {
    if TEST_V1_DOORBELL_INSTALL_PAUSE_BEFORE_EVENT_PUBLISH_LANE.load(Ordering::Acquire)
        != u32::from(lane)
    {
        return;
    }
    TEST_V1_DOORBELL_INSTALL_WAITING_BEFORE_EVENT_PUBLISH_LANE
        .store(u32::from(lane), Ordering::Release);
    while TEST_V1_DOORBELL_INSTALL_PAUSE_BEFORE_EVENT_PUBLISH_LANE.load(Ordering::Acquire)
        == u32::from(lane)
    {
        std::thread::yield_now();
    }
    TEST_V1_DOORBELL_INSTALL_WAITING_BEFORE_EVENT_PUBLISH_LANE.store(0, Ordering::Release);
}

#[cfg(not(test))]
#[inline(always)]
fn maybe_pause_v1_doorbell_install_before_event_publish(_lane: u8) {}

#[cfg(test)]
fn set_test_v1_doorbell_install_pause_before_event_publish_lane(lane: u8) {
    TEST_V1_DOORBELL_INSTALL_WAITING_BEFORE_EVENT_PUBLISH_LANE.store(0, Ordering::Release);
    TEST_V1_DOORBELL_INSTALL_PAUSE_BEFORE_EVENT_PUBLISH_LANE
        .store(u32::from(lane), Ordering::Release);
}

#[cfg(test)]
fn release_test_v1_doorbell_install_pause_before_event_publish() {
    TEST_V1_DOORBELL_INSTALL_WAITING_BEFORE_EVENT_PUBLISH_LANE.store(0, Ordering::Release);
    TEST_V1_DOORBELL_INSTALL_PAUSE_BEFORE_EVENT_PUBLISH_LANE.store(0, Ordering::Release);
}

#[cfg(test)]
fn test_v1_doorbell_install_waiting_before_event_publish_lane() -> u8 {
    TEST_V1_DOORBELL_INSTALL_WAITING_BEFORE_EVENT_PUBLISH_LANE.load(Ordering::Acquire) as u8
}

fn install_v1_client_doorbell_cap_with_last_total(
    cap: Capability,
    last_total: u64,
    event_id_dst: &AtomicU32,
    last_total_dst: &AtomicU64,
    cache: &Mutex<Option<Capability>>,
    lane: u8,
) -> Result<()> {
    let event_id = libos_common::eventtx::event_id_of(&cap);
    last_total_dst.store(last_total, Ordering::Release);
    *cache.lock() = Some(cap);
    maybe_pause_v1_doorbell_install_before_event_publish(lane);
    // Publish event_id last because event_id != 0 is the observable "lane is live" bit.
    event_id_dst.store(event_id, Ordering::Release);
    Ok(())
}

fn install_v1_client_doorbell_cap(
    cap: Capability,
    event_id_dst: &AtomicU32,
    last_total_dst: &AtomicU64,
    cache: &Mutex<Option<Capability>>,
    lane: u8,
) -> Result<()> {
    let event_id = libos_common::eventtx::event_id_of(&cap);
    let last_total = query_doorbell_signals_total(event_id)?;
    install_v1_client_doorbell_cap_with_last_total(
        cap,
        last_total,
        event_id_dst,
        last_total_dst,
        cache,
        lane,
    )
}

fn take_live_local_v1_client_doorbell_cap(
    event_id_dst: &AtomicU32,
    last_total_dst: &AtomicU64,
    cache: &Mutex<Option<Capability>>,
) -> Result<Option<Capability>> {
    if event_id_dst.load(Ordering::Acquire) == 0 {
        return Ok(None);
    }
    let Some(cap) = *cache.lock() else {
        clear_v1_client_doorbell_local_state(event_id_dst, last_total_dst, cache);
        return Ok(None);
    };
    match query_doorbell_signals_total(libos_common::eventtx::event_id_of(&cap)) {
        Ok(_) => Ok(Some(cap)),
        Err(Error::NotFound | Error::PermissionDenied) => {
            clear_v1_client_doorbell_local_state(event_id_dst, last_total_dst, cache);
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

fn ensure_local_v1_response_doorbell_binding_locked(
    header_ptr: *mut NetSockRingHeaderV1,
) -> Result<bool> {
    let Some(cap) = take_live_local_v1_client_doorbell_cap(
        &RESP_DOORBELL_EVENT_ID_V1,
        &RESP_DOORBELL_LAST_TOTAL_V1,
        &RESP_DOORBELL_CAP_V1,
    )?
    else {
        return Ok(false);
    };
    let (response, _) = read_v1_doorbell_caps_from_header(header_ptr as *const _)?;
    if response.as_ref() != Some(&cap) {
        publish_doorbell_cap_to_header_v1(header_ptr, &cap);
    }
    Ok(true)
}

fn ensure_local_v1_heartbeat_doorbell_binding_locked(
    header_ptr: *mut NetSockRingHeaderV1,
) -> Result<bool> {
    let Some(cap) = take_live_local_v1_client_doorbell_cap(
        &HEARTBEAT_DOORBELL_EVENT_ID_V1,
        &HEARTBEAT_DOORBELL_LAST_TOTAL_V1,
        &HEARTBEAT_DOORBELL_CAP_V1,
    )?
    else {
        return Ok(false);
    };
    let (_, heartbeat) = read_v1_doorbell_caps_from_header(header_ptr as *const _)?;
    if heartbeat.as_ref() != Some(&cap) {
        publish_heartbeat_doorbell_cap_to_header_v1(header_ptr, &cap);
    }
    Ok(true)
}

fn clear_v1_client_doorbell_local_state(
    event_id_dst: &AtomicU32,
    last_total_dst: &AtomicU64,
    cache: &Mutex<Option<Capability>>,
) {
    event_id_dst.store(0, Ordering::Release);
    last_total_dst.store(0, Ordering::Release);
    *cache.lock() = None;
}

fn clear_active_v1_client_doorbell_header_lanes_locked(
    clear_response: bool,
    clear_heartbeat: bool,
) {
    if !CLIENT_V1_INIT_DONE.load(Ordering::Acquire) {
        return;
    }
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    if slot == usize::MAX {
        return;
    }
    let header_ptr = resp_header_ptr_v1(resp_base_uva_v1(slot));
    if clear_response {
        clear_doorbell_cap_from_header_v1(header_ptr);
    }
    if clear_heartbeat {
        clear_heartbeat_doorbell_cap_from_header_v1(header_ptr);
    }
}

fn create_and_grant_v1_client_doorbell(lane: u8) -> Result<Capability> {
    #[cfg(test)]
    {
        let cap = match lane {
            V1_DOORBELL_LANE_RESPONSE => Capability {
                res_id: TEST_V1_DOORBELL_NEXT_CREATED_EVENT_ID_RESPONSE
                    .swap(0, Ordering::AcqRel)
                    .max(3),
                rights: 1,
                mac: 1,
            },
            V1_DOORBELL_LANE_HEARTBEAT => Capability {
                res_id: TEST_V1_DOORBELL_NEXT_CREATED_EVENT_ID_HEARTBEAT
                    .swap(0, Ordering::AcqRel)
                    .max(4),
                rights: 1,
                mac: 1,
            },
            _ => return Err(Error::InvalidArgument),
        };
        Ok(cap)
    }

    #[cfg(not(test))]
    {
        let _ = lane;
        let cfg = libos_common::kxps_generated::CH_NETWORK_TO_DISPLAY;
        let mut doorbell = Capability::default();
        libos_common::eventtx::event_create(
            &mut doorbell,
            cfg.doorbell_rate,
            cfg.doorbell_burst,
            0,
        )?;
        match grant_v1_notification_to(NETWORKOS_PID, &doorbell) {
            Ok(()) => Ok(doorbell),
            Err(Error::PermissionDenied) => Err(Error::PermissionDenied),
            Err(err) => Err(err),
        }
    }
}

fn ensure_v1_response_doorbell_ready_locked(
    header_ptr: *mut NetSockRingHeaderV1,
    layout: RingLayout,
    client_pid: u32,
) -> Result<()> {
    if client_pid == 0 {
        return Err(Error::InvalidArgument);
    }
    let hdr = unsafe { &*header_ptr };
    match classify_header_readiness_v1(hdr, layout) {
        HeaderReadinessV1::Ready => {}
        HeaderReadinessV1::Blank => return Err(Error::WouldBlock),
        HeaderReadinessV1::Corrupt => return Err(Error::IOError),
    }
    if ensure_local_v1_response_doorbell_binding_locked(header_ptr)? {
        return Ok(());
    }
    restore_v1_client_doorbells_from_header(header_ptr)?;
    if RESP_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    maybe_pause_v1_doorbell_create_before_publish(V1_DOORBELL_LANE_RESPONSE);
    let doorbell = create_and_grant_v1_client_doorbell(V1_DOORBELL_LANE_RESPONSE)?;
    let last_total = query_doorbell_signals_total(libos_common::eventtx::event_id_of(&doorbell))?;
    publish_doorbell_cap_to_header_v1(header_ptr, &doorbell);
    maybe_pause_v1_doorbell_create_after_header_publish(V1_DOORBELL_LANE_RESPONSE);

    install_v1_client_doorbell_cap_with_last_total(
        doorbell,
        last_total,
        &RESP_DOORBELL_EVENT_ID_V1,
        &RESP_DOORBELL_LAST_TOTAL_V1,
        &RESP_DOORBELL_CAP_V1,
        V1_DOORBELL_LANE_RESPONSE,
    )?;

    #[cfg(not(test))]
    {
        let ticket = RESP_DOORBELL_PUBLISH_LOG_COUNT_V1.fetch_add(1, Ordering::Relaxed);
        if ticket == 0 {
            let res_id = cap_res_id(&doorbell);
            serial_println!(
                "[NET][sock] resp doorbell(v1) published to pid={} res=0x{:08x}",
                NETWORKOS_PID,
                res_id
            );
        }
    }
    #[cfg(test)]
    RESP_DOORBELL_PUBLISH_LOG_COUNT_V1.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

fn ensure_v1_heartbeat_doorbell_ready_locked(
    header_ptr: *mut NetSockRingHeaderV1,
    layout: RingLayout,
) -> Result<()> {
    let hdr = unsafe { &*header_ptr };
    match classify_header_readiness_v1(hdr, layout) {
        HeaderReadinessV1::Ready => {}
        HeaderReadinessV1::Blank => return Err(Error::WouldBlock),
        HeaderReadinessV1::Corrupt => return Err(Error::IOError),
    }
    if ensure_local_v1_heartbeat_doorbell_binding_locked(header_ptr)? {
        return Ok(());
    }
    restore_v1_client_doorbells_from_header(header_ptr)?;
    if HEARTBEAT_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    maybe_pause_v1_doorbell_create_before_publish(V1_DOORBELL_LANE_HEARTBEAT);
    let doorbell = create_and_grant_v1_client_doorbell(V1_DOORBELL_LANE_HEARTBEAT)?;
    let last_total = query_doorbell_signals_total(libos_common::eventtx::event_id_of(&doorbell))?;
    publish_heartbeat_doorbell_cap_to_header_v1(header_ptr, &doorbell);
    maybe_pause_v1_doorbell_create_after_header_publish(V1_DOORBELL_LANE_HEARTBEAT);

    install_v1_client_doorbell_cap_with_last_total(
        doorbell,
        last_total,
        &HEARTBEAT_DOORBELL_EVENT_ID_V1,
        &HEARTBEAT_DOORBELL_LAST_TOTAL_V1,
        &HEARTBEAT_DOORBELL_CAP_V1,
        V1_DOORBELL_LANE_HEARTBEAT,
    )?;

    #[cfg(not(test))]
    {
        let ticket = HEARTBEAT_DOORBELL_PUBLISH_LOG_COUNT_V1.fetch_add(1, Ordering::Relaxed);
        if ticket == 0 {
            let res_id = cap_res_id(&doorbell);
            serial_println!(
                "[NET][sock] heartbeat doorbell(v1) published to pid={} res=0x{:08x}",
                NETWORKOS_PID,
                res_id
            );
        }
    }
    #[cfg(test)]
    HEARTBEAT_DOORBELL_PUBLISH_LOG_COUNT_V1.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

fn ensure_v1_client_doorbells_ready_locked(
    header_ptr: *mut NetSockRingHeaderV1,
    layout: RingLayout,
    client_pid: u32,
) -> Result<()> {
    ensure_v1_response_doorbell_ready_locked(header_ptr, layout, client_pid)?;
    ensure_v1_heartbeat_doorbell_ready_locked(header_ptr, layout)?;
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
fn ensure_v1_client_doorbells_ready(
    header_ptr: *mut NetSockRingHeaderV1,
    layout: RingLayout,
    client_pid: u32,
) -> Result<()> {
    let _guard = CLIENT_V1_INIT_RESET_LOCK.lock();
    ensure_v1_client_doorbells_ready_locked(header_ptr, layout, client_pid)
}

fn restore_v1_client_doorbells_from_header(header_ptr: *mut NetSockRingHeaderV1) -> Result<()> {
    let hdr = unsafe { &*header_ptr };
    let resp_ready = v1_u32_load(&hdr.doorbell_ready, Ordering::Acquire);
    let resp_packed = unsafe { core::ptr::read_volatile(&hdr.doorbell_packed) };
    let resp_mac = unsafe { core::ptr::read_volatile(&hdr.doorbell_mac) };
    let heartbeat_ready = v1_u32_load(&hdr.heartbeat_doorbell_ready, Ordering::Acquire);
    let heartbeat_packed = unsafe { core::ptr::read_volatile(&hdr.heartbeat_doorbell_packed) };
    let heartbeat_mac = unsafe { core::ptr::read_volatile(&hdr.heartbeat_doorbell_mac) };
    let response = unpack_optional_cap_v1(resp_ready, resp_packed, resp_mac)?;
    let heartbeat = unpack_optional_cap_v1(heartbeat_ready, heartbeat_packed, heartbeat_mac)?;
    if ensure_v1_doorbells_do_not_alias_live_cross_lane(response.as_ref(), heartbeat.as_ref())
        .is_err()
    {
        RESP_DOORBELL_EVENT_ID_V1.store(0, Ordering::Release);
        RESP_DOORBELL_LAST_TOTAL_V1.store(0, Ordering::Release);
        HEARTBEAT_DOORBELL_EVENT_ID_V1.store(0, Ordering::Release);
        HEARTBEAT_DOORBELL_LAST_TOTAL_V1.store(0, Ordering::Release);
        *RESP_DOORBELL_CAP_V1.lock() = None;
        *HEARTBEAT_DOORBELL_CAP_V1.lock() = None;
        return Err(Error::IOError);
    }

    if RESP_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire) == 0 {
        if let Some(cap) = response {
            match install_v1_client_doorbell_cap(
                cap,
                &RESP_DOORBELL_EVENT_ID_V1,
                &RESP_DOORBELL_LAST_TOTAL_V1,
                &RESP_DOORBELL_CAP_V1,
                V1_DOORBELL_LANE_RESPONSE,
            ) {
                Ok(()) => {}
                Err(Error::NotFound | Error::PermissionDenied) => {
                    clear_doorbell_cap_from_header_v1(header_ptr);
                    clear_v1_client_doorbell_local_state(
                        &RESP_DOORBELL_EVENT_ID_V1,
                        &RESP_DOORBELL_LAST_TOTAL_V1,
                        &RESP_DOORBELL_CAP_V1,
                    );
                }
                Err(err) => return Err(err),
            }
        }
    }

    if HEARTBEAT_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire) == 0 {
        if let Some(cap) = heartbeat {
            match install_v1_client_doorbell_cap(
                cap,
                &HEARTBEAT_DOORBELL_EVENT_ID_V1,
                &HEARTBEAT_DOORBELL_LAST_TOTAL_V1,
                &HEARTBEAT_DOORBELL_CAP_V1,
                V1_DOORBELL_LANE_HEARTBEAT,
            ) {
                Ok(()) => {}
                Err(Error::NotFound | Error::PermissionDenied) => {
                    clear_heartbeat_doorbell_cap_from_header_v1(header_ptr);
                    clear_v1_client_doorbell_local_state(
                        &HEARTBEAT_DOORBELL_EVENT_ID_V1,
                        &HEARTBEAT_DOORBELL_LAST_TOTAL_V1,
                        &HEARTBEAT_DOORBELL_CAP_V1,
                    );
                }
                Err(err) => return Err(err),
            }
        }
    }

    Ok(())
}

pub fn client_v1_recv_bootstrap_needed(sock_id: u32) -> bool {
    match *CLIENT_V1_PENDING.lock() {
        None => true,
        Some(ClientPending::Recv { sock_id: sid, .. }) if sid == sock_id => false,
        Some(ClientPending::Recv6 { sock_id: sid, .. }) if sid == sock_id => false,
        Some(_) => false,
    }
}

pub fn client_v1_has_stashed_recv(sock_id: u32) -> bool {
    matches!(
        *CLIENT_V1_STASHED_RECV.lock(),
        Some(StashedRecvResponse {
            kind: StashedRecvKind::Recv,
            sock_id: sid,
            ..
        }) if sid == sock_id
    )
}

fn query_resp_doorbell_signal_change(
    event_id: u32,
    last_total: &AtomicU64,
    lane: &'static str,
    consume: bool,
) -> Result<bool> {
    if event_id == 0 {
        return Err(Error::NotFound);
    }
    let prev = last_total.load(Ordering::Acquire);
    let cur = query_doorbell_signals_total(event_id)?;
    if cur < prev {
        mark_doorbell_monotonic_violation(prev, cur, lane);
    }
    if cur != prev {
        if consume {
            last_total.store(cur, Ordering::Release);
        }
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn query_doorbell_signals_total(event_id: u32) -> Result<u64> {
    #[cfg(test)]
    if test_eventtx_query_should_fail(event_id) {
        return Err(Error::IOError);
    }

    #[cfg(test)]
    if test_eventtx_query_should_notfound(event_id) {
        return Err(Error::NotFound);
    }

    #[cfg(test)]
    if test_eventtx_query_should_permission_denied(event_id) {
        return Err(Error::PermissionDenied);
    }

    #[cfg(test)]
    if let Some(total) = test_eventtx_signals_total(event_id) {
        return Ok(total);
    }

    let mut stats = abi::eventtx::EventTxStatsV1::default();
    libos_common::eventtx::event_query(&mut stats, event_id)?;
    Ok(stats.signals_total)
}

pub fn is_client_ready() -> bool {
    if !CLIENT_INIT_DONE.load(Ordering::Acquire) {
        return false;
    }
    let layout = layout();
    unsafe {
        is_header_ready(&*req_header_ptr(), layout) && is_header_ready(&*resp_header_ptr(), layout)
    }
}

pub fn ensure_client_ready_or_ioerror() -> Result<()> {
    if !CLIENT_INIT_DONE.load(Ordering::Acquire) {
        return Err(Error::NotFound);
    }
    let layout = layout();
    unsafe {
        require_header_ready(&*req_header_ptr(), layout)?;
        require_header_ready(&*resp_header_ptr(), layout)?;
    }
    Ok(())
}

pub fn reset_client_state() {
    *CLIENT_PENDING.lock() = None;
}

fn reset_client_state_v1_tail_no_lock() {
    reset_v1_send_wait_tracker();
    reset_v1_recv_wait_tracker();
    clear_v1_send_request_meta();
    set_client_v1_pending_trace_id(0);
    #[cfg(test)]
    reset_test_v1_next_created_event_ids();
    CLIENT_V1_INIT_DONE.store(false, Ordering::Release);
    CLIENT_V1_SLOT.store(usize::MAX, Ordering::Release);
    RESP_DOORBELL_EVENT_ID_V1.store(0, Ordering::Release);
    RESP_DOORBELL_LAST_TOTAL_V1.store(0, Ordering::Release);
    HEARTBEAT_DOORBELL_EVENT_ID_V1.store(0, Ordering::Release);
    HEARTBEAT_DOORBELL_LAST_TOTAL_V1.store(0, Ordering::Release);
    RESP_DOORBELL_LOG_COUNT_V1.store(0, Ordering::Release);
    RESP_DOORBELL_PUBLISH_LOG_COUNT_V1.store(0, Ordering::Release);
    HEARTBEAT_DOORBELL_LOG_COUNT_V1.store(0, Ordering::Release);
    HEARTBEAT_DOORBELL_PUBLISH_LOG_COUNT_V1.store(0, Ordering::Release);
    REQ_DOORBELL_LOG_COUNT_V1.store(0, Ordering::Release);
    REQ_PUSH_LOG_COUNT_V1.store(0, Ordering::Release);
    RESP_PUSH_LOG_COUNT_V1.store(0, Ordering::Release);
}

pub fn reset_client_state_v1() {
    let _guard = CLIENT_V1_INIT_RESET_LOCK.lock();
    clear_active_v1_client_doorbell_header_lanes_locked(true, true);
    *CLIENT_V1_PENDING.lock() = None;
    *RESP_DOORBELL_CAP_V1.lock() = None;
    *HEARTBEAT_DOORBELL_CAP_V1.lock() = None;
    *REQ_DOORBELL_CAP_V1.lock() = None;
    clear_client_v1_stashed_recv();
    reset_client_state_v1_tail_no_lock();
}

pub fn reset_client_state_v1_try() -> Result<()> {
    let _init = match CLIENT_V1_INIT_RESET_LOCK.try_lock() {
        Some(guard) => guard,
        None => return Err(Error::WouldBlock),
    };
    let mut pending = match CLIENT_V1_PENDING.try_lock() {
        Some(guard) => guard,
        None => return Err(Error::WouldBlock),
    };
    let mut resp = match RESP_DOORBELL_CAP_V1.try_lock() {
        Some(guard) => guard,
        None => return Err(Error::WouldBlock),
    };
    let mut heartbeat = match HEARTBEAT_DOORBELL_CAP_V1.try_lock() {
        Some(guard) => guard,
        None => return Err(Error::WouldBlock),
    };
    let mut req = match REQ_DOORBELL_CAP_V1.try_lock() {
        Some(guard) => guard,
        None => return Err(Error::WouldBlock),
    };
    let mut stashed_recv = match CLIENT_V1_STASHED_RECV.try_lock() {
        Some(guard) => guard,
        None => return Err(Error::WouldBlock),
    };
    clear_active_v1_client_doorbell_header_lanes_locked(true, true);
    *pending = None;
    *resp = None;
    *heartbeat = None;
    *req = None;
    clear_client_v1_stashed_recv_locked(&mut stashed_recv);
    reset_client_state_v1_tail_no_lock();
    Ok(())
}

pub fn debug_client_req_snapshot_v1() -> Result<NetSockRingSnapshotV1> {
    if !CLIENT_V1_INIT_DONE.load(Ordering::Acquire) {
        return Err(Error::NotFound);
    }
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    if slot == usize::MAX {
        return Err(Error::NotFound);
    }
    let layout = layout_v1();
    let req_base = req_base_uva_v1(slot);
    let hdr = unsafe { &*(req_base as *const NetSockRingHeaderV1) };
    if !is_header_ready_v1(hdr, layout) {
        return Err(Error::NotFound);
    }
    let capacity = hdr.entry_count.max(1);
    let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
    let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
    let next_tail = (tail + 1) % capacity;
    let head_entry = unsafe { &*ring_entry_ptr_v1(req_base, head as usize, layout) };
    let tail_entry = unsafe { &*ring_entry_ptr_v1(req_base, tail as usize, layout) };
    let head_status = v1_u32_load(&head_entry.status, Ordering::Acquire);
    let tail_status = v1_u32_load(&tail_entry.status, Ordering::Acquire);

    let (pending_kind, pending_req_id) = match *CLIENT_V1_PENDING.lock() {
        None => (0, 0),
        Some(ClientPending::Bind { req_id, .. }) => (NetSockOpcode::Bind as u32, req_id),
        Some(ClientPending::Bind6 { req_id, .. }) => (NetSockOpcode::Bind6 as u32, req_id),
        Some(ClientPending::Send { req_id, .. }) => (NetSockOpcode::Send as u32, req_id),
        Some(ClientPending::Send6 { req_id, .. }) => (NetSockOpcode::Send6 as u32, req_id),
        Some(ClientPending::Recv { req_id, .. }) => (NetSockOpcode::Recv as u32, req_id),
        Some(ClientPending::Recv6 { req_id, .. }) => (NetSockOpcode::Recv6 as u32, req_id),
        Some(ClientPending::NetCfgGet { req_id }) => (NetSockOpcode::NetCfgGet as u32, req_id),
        Some(ClientPending::NetCfgGetV2 { req_id }) => (NetSockOpcode::NetCfgGetV2 as u32, req_id),
        Some(ClientPending::NetCfgSetDnsOverride { req_id, .. }) => {
            (NetSockOpcode::NetCfgSetDnsOverride as u32, req_id)
        }
        Some(ClientPending::DhcpStart { req_id }) => (NetSockOpcode::DhcpStart as u32, req_id),
        Some(ClientPending::DnsResolve { req_id, .. }) => {
            (NetSockOpcode::DnsResolve as u32, req_id)
        }
        Some(ClientPending::DnsResolve6 { req_id, .. }) => {
            (NetSockOpcode::DnsResolve6 as u32, req_id)
        }
        Some(ClientPending::TcpOpen { req_id, .. }) => (NetSockOpcode::TcpOpen as u32, req_id),
        Some(ClientPending::TcpOpen6 { req_id, .. }) => (NetSockOpcode::TcpOpen6 as u32, req_id),
        Some(ClientPending::TcpSend { req_id, .. }) => (NetSockOpcode::TcpSend as u32, req_id),
        Some(ClientPending::TcpRecv { req_id, .. }) => (NetSockOpcode::TcpRecv as u32, req_id),
        Some(ClientPending::TcpClose { req_id, .. }) => (NetSockOpcode::TcpClose as u32, req_id),
        Some(ClientPending::DiagQueueHealth { req_id }) => {
            (NetSockOpcode::DiagQueueHealth as u32, req_id)
        }
        Some(ClientPending::ResidentTurn { req_id, .. }) => (abi::net::resident::OPCODE, req_id),
    };

    Ok(NetSockRingSnapshotV1 {
        slot,
        client_pid: v1_u32_load(&hdr.client_pid, Ordering::Acquire),
        head,
        tail,
        capacity,
        next_tail_eq_head: next_tail == head,
        head_status,
        head_opcode: head_entry.opcode,
        head_req_id: head_entry.req_id,
        head_trace_id: head_entry.trace_id(),
        tail_status,
        pending_kind,
        pending_req_id,
    })
}

pub fn debug_client_req_canary_v1() -> Result<NetSockCanarySnapshotV1> {
    if !CLIENT_V1_INIT_DONE.load(Ordering::Acquire) {
        return Err(Error::NotFound);
    }
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    if slot == usize::MAX {
        return Err(Error::NotFound);
    }
    let layout = layout_v1();
    let req_base = req_base_uva_v1(slot);
    Ok(debug_v1_canary_snapshot(req_base, layout))
}

pub fn debug_client_resp_snapshot_v1() -> Result<NetSockRingSnapshotV1> {
    if !CLIENT_V1_INIT_DONE.load(Ordering::Acquire) {
        return Err(Error::NotFound);
    }
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    if slot == usize::MAX {
        return Err(Error::NotFound);
    }
    let layout = layout_v1();
    let resp_base = resp_base_uva_v1(slot);
    let hdr = unsafe { &*(resp_base as *const NetSockRingHeaderV1) };
    if !is_header_ready_v1(hdr, layout) {
        return Err(Error::NotFound);
    }
    let capacity = hdr.entry_count.max(1);
    let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
    let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
    let next_tail = (tail + 1) % capacity;
    let head_entry = unsafe { &*ring_entry_ptr_v1(resp_base, head as usize, layout) };
    let tail_entry = unsafe { &*ring_entry_ptr_v1(resp_base, tail as usize, layout) };
    let head_status = v1_u32_load(&head_entry.status, Ordering::Acquire);
    let tail_status = v1_u32_load(&tail_entry.status, Ordering::Acquire);

    let (pending_kind, pending_req_id) = match *CLIENT_V1_PENDING.lock() {
        None => (0, 0),
        Some(ClientPending::Bind { req_id, .. }) => (NetSockOpcode::Bind as u32, req_id),
        Some(ClientPending::Bind6 { req_id, .. }) => (NetSockOpcode::Bind6 as u32, req_id),
        Some(ClientPending::Send { req_id, .. }) => (NetSockOpcode::Send as u32, req_id),
        Some(ClientPending::Send6 { req_id, .. }) => (NetSockOpcode::Send6 as u32, req_id),
        Some(ClientPending::Recv { req_id, .. }) => (NetSockOpcode::Recv as u32, req_id),
        Some(ClientPending::Recv6 { req_id, .. }) => (NetSockOpcode::Recv6 as u32, req_id),
        Some(ClientPending::NetCfgGet { req_id }) => (NetSockOpcode::NetCfgGet as u32, req_id),
        Some(ClientPending::NetCfgGetV2 { req_id }) => (NetSockOpcode::NetCfgGetV2 as u32, req_id),
        Some(ClientPending::NetCfgSetDnsOverride { req_id, .. }) => {
            (NetSockOpcode::NetCfgSetDnsOverride as u32, req_id)
        }
        Some(ClientPending::DhcpStart { req_id }) => (NetSockOpcode::DhcpStart as u32, req_id),
        Some(ClientPending::DnsResolve { req_id, .. }) => {
            (NetSockOpcode::DnsResolve as u32, req_id)
        }
        Some(ClientPending::DnsResolve6 { req_id, .. }) => {
            (NetSockOpcode::DnsResolve6 as u32, req_id)
        }
        Some(ClientPending::TcpOpen { req_id, .. }) => (NetSockOpcode::TcpOpen as u32, req_id),
        Some(ClientPending::TcpOpen6 { req_id, .. }) => (NetSockOpcode::TcpOpen6 as u32, req_id),
        Some(ClientPending::TcpSend { req_id, .. }) => (NetSockOpcode::TcpSend as u32, req_id),
        Some(ClientPending::TcpRecv { req_id, .. }) => (NetSockOpcode::TcpRecv as u32, req_id),
        Some(ClientPending::TcpClose { req_id, .. }) => (NetSockOpcode::TcpClose as u32, req_id),
        Some(ClientPending::DiagQueueHealth { req_id }) => {
            (NetSockOpcode::DiagQueueHealth as u32, req_id)
        }
        Some(ClientPending::ResidentTurn { req_id, .. }) => (abi::net::resident::OPCODE, req_id),
    };

    Ok(NetSockRingSnapshotV1 {
        slot,
        client_pid: v1_u32_load(&hdr.client_pid, Ordering::Acquire),
        head,
        tail,
        capacity,
        next_tail_eq_head: next_tail == head,
        head_status,
        head_opcode: head_entry.opcode,
        head_req_id: head_entry.req_id,
        head_trace_id: head_entry.trace_id(),
        tail_status,
        pending_kind,
        pending_req_id,
    })
}

pub fn debug_client_resp_canary_v1() -> Result<NetSockCanarySnapshotV1> {
    if !CLIENT_V1_INIT_DONE.load(Ordering::Acquire) {
        return Err(Error::NotFound);
    }
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    if slot == usize::MAX {
        return Err(Error::NotFound);
    }
    let layout = layout_v1();
    let resp_base = resp_base_uva_v1(slot);
    Ok(debug_v1_canary_snapshot(resp_base, layout))
}

pub fn init_client_v1_from_bootinfo(
    boot_info: *const BootInfo,
    slot_index: usize,
    client_pid: u32,
    client_net_ns: u32,
) -> Result<()> {
    if client_pid == 0 {
        return Err(Error::InvalidArgument);
    }
    let layout = layout_v1();
    let _init_guard = CLIENT_V1_INIT_RESET_LOCK.lock();

    if !CLIENT_V1_INIT_DONE.load(Ordering::Acquire) {
        let slot = match xchan_v1_slot_caps_from_bootinfo(boot_info, slot_index) {
            Ok(slot) => slot,
            Err(err) => {
                if NET_SOCK_DEBUG_TRACE {
                    serial_println!(
                        "[NET][sock][dbg] v1 client slot caps err={:?} slot={}",
                        err,
                        slot_index
                    );
                }
                return Err(err);
            }
        };
        let req_base = req_base_uva_v1(slot_index);
        let resp_base = resp_base_uva_v1(slot_index);

        // v1 xchan pages are shared; avoid claiming to keep caps valid for other peers.
        let ring_perm = v1_ring_perm();
        if let Err(err) = map_ring_pages_with_perm(req_base, &slot[0..2], ring_perm) {
            if NET_SOCK_DEBUG_TRACE {
                serial_println!(
                    "[NET][sock][dbg] v1 client map req failed slot={} err={:?}",
                    slot_index,
                    err
                );
            }
            return Err(err);
        }
        if let Err(err) = map_ring_pages_with_perm(resp_base, &slot[2..4], ring_perm) {
            if NET_SOCK_DEBUG_TRACE {
                serial_println!(
                    "[NET][sock][dbg] v1 client map resp failed slot={} err={:?}",
                    slot_index,
                    err
                );
            }
            return Err(err);
        }
        super::register_v1_slot_caps(slot_index, &slot);

        init_producer_header_v1(req_base, layout, client_pid, client_net_ns);
        bootchk_v1_ring(req_base, layout, "net-sock-v1-req");
        let resp_hdr = unsafe { &*(resp_base as *const NetSockRingHeaderV1) };
        if is_header_ready_v1(resp_hdr, layout) {
            bootchk_v1_ring(resp_base, layout, "net-sock-v1-resp");
        }
        if NET_SOCK_DEBUG_TRACE && !CLIENT_V1_HDR_LOGGED.swap(true, Ordering::Relaxed) {
            let hdr = unsafe { &*req_header_ptr_v1(req_base) };
            let latch = v1_u32_load(&hdr.reserved0, Ordering::Acquire);
            serial_println!(
                "[NET][sock][dbg] v1 client req header init latch={} magic=0x{:x} ver={} count={} stride={}",
                latch,
                hdr.magic,
                hdr.version,
                hdr.entry_count,
                hdr.entry_stride
            );
        }

        ensure_v1_client_doorbells_ready_locked(resp_header_ptr_v1(resp_base), layout, client_pid)?;
        // A fresh request header has no request doorbell yet. Wake NetworkOS
        // so it finds this header and the response doorbells and publishes one.
        super::admission::wake_network_admission_v1(resp_base)?;
        CLIENT_V1_SLOT.store(slot_index, Ordering::Release);
        CLIENT_V1_INIT_DONE.store(true, Ordering::Release);
        return Ok(());
    } else {
        let cur = CLIENT_V1_SLOT.load(Ordering::Acquire);
        if cur != slot_index {
            return Err(Error::WouldBlock);
        }
    }

    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    if slot == usize::MAX {
        return Err(Error::WouldBlock);
    }
    let resp_base = resp_base_uva_v1(slot);
    let header_ptr = resp_header_ptr_v1(resp_base);
    // NetworkOS may scrub the response ring during owner handoff; republish local doorbells
    // even when the local event ids still exist so the shared header converges again.
    ensure_v1_client_doorbells_ready_locked(header_ptr, layout, client_pid)?;
    wake_network_admission_if_request_doorbell_blank_v1(slot)
}

/// Until NetworkOS publishes this client's request doorbell, only the
/// admission doorbell can make NetworkOS observe the client's headers.
fn wake_network_admission_if_request_doorbell_blank_v1(slot: usize) -> Result<()> {
    let req = unsafe { &*req_header_ptr_v1(req_base_uva_v1(slot)) };
    match classify_v1_request_doorbell_readiness(req) {
        HeaderReadinessV1::Ready => Ok(()),
        HeaderReadinessV1::Blank => {
            super::admission::wake_network_admission_v1(resp_base_uva_v1(slot)).map(|_| ())
        }
        HeaderReadinessV1::Corrupt => Err(Error::IOError),
    }
}

fn repair_v1_client_doorbells_after_handoff(
    header_ptr: *mut NetSockRingHeaderV1,
    layout: RingLayout,
    client_pid: u32,
    resp_doorbells_ready: HeaderReadinessV1,
    local_doorbells_ready: bool,
) -> (HeaderReadinessV1, bool) {
    if client_pid == 0
        || (matches!(resp_doorbells_ready, HeaderReadinessV1::Ready) && local_doorbells_ready)
    {
        return (resp_doorbells_ready, local_doorbells_ready);
    }
    let hdr = unsafe { &*header_ptr };
    if !matches!(
        classify_header_readiness_v1(hdr, layout),
        HeaderReadinessV1::Ready
    ) {
        return (resp_doorbells_ready, local_doorbells_ready);
    }
    if ensure_v1_client_doorbells_ready(header_ptr, layout, client_pid).is_err() {
        return (resp_doorbells_ready, local_doorbells_ready);
    }
    let hdr = unsafe { &*header_ptr };
    (
        classify_v1_client_doorbells_readiness(hdr),
        v1_doorbell_init_complete(),
    )
}

fn check_client_ready_v1() -> Result<()> {
    if !CLIENT_V1_INIT_DONE.load(Ordering::Acquire) {
        return Err(Error::NotFound);
    }
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    if slot == usize::MAX {
        return Err(Error::NotFound);
    }
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);
    let layout = layout_v1();
    #[cfg(target_arch = "aarch64")]
    {
        // Keep v1 readiness checks coherent with NetworkOS header updates.
        maybe_cache_maint_v1_range(
            req_base,
            0,
            core::mem::size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
        maybe_cache_maint_v1_range(
            resp_base,
            0,
            core::mem::size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
        v1_dsb_sy();
    }
    unsafe {
        let req = &*req_header_ptr_v1(req_base);
        let resp = &*resp_header_ptr_v1(resp_base);
        let req_ready = classify_header_readiness_v1(req, layout);
        let req_doorbell_ready = if matches!(req_ready, HeaderReadinessV1::Ready) {
            classify_v1_request_doorbell_readiness(req)
        } else {
            HeaderReadinessV1::Blank
        };
        let resp_ready = classify_header_readiness_v1(resp, layout);
        let resp_doorbells_ready = if matches!(resp_ready, HeaderReadinessV1::Ready) {
            classify_v1_client_doorbells_readiness(resp)
        } else {
            HeaderReadinessV1::Blank
        };
        let local_doorbells_ready = v1_doorbell_init_complete();
        let (resp_doorbells_ready, local_doorbells_ready) =
            repair_v1_client_doorbells_after_handoff(
                resp_header_ptr_v1(resp_base),
                layout,
                crate::sys_getpid()
                    .unwrap_or_else(|_| v1_u32_load(&resp.client_pid, Ordering::Acquire)),
                resp_doorbells_ready,
                local_doorbells_ready,
            );
        if !matches!(req_ready, HeaderReadinessV1::Ready)
            || !matches!(resp_ready, HeaderReadinessV1::Ready)
            || !matches!(req_doorbell_ready, HeaderReadinessV1::Ready)
            || !matches!(resp_doorbells_ready, HeaderReadinessV1::Ready)
            || !local_doorbells_ready
        {
            use core::sync::atomic::{AtomicUsize, Ordering};
            static LOGGED: AtomicUsize = AtomicUsize::new(0);
            let ticket = LOGGED.fetch_add(1, Ordering::Relaxed);
            if NET_SOCK_DEBUG_TRACE && ticket == 0 {
                serial_println!(
                    "[NET][sock][dbg] v1 client not ready slot={} req(latch={} magic=0x{:x} ver={} count={} stride={} doorbell_ready={}) resp(latch={} magic=0x{:x} ver={} count={} stride={}) resp_doorbell_event_id={}",
                    slot,
                    v1_u32_load(&req.reserved0, Ordering::Acquire),
                    req.magic,
                    req.version,
                    req.entry_count,
                    req.entry_stride,
                    v1_u32_load(&req.doorbell_ready, Ordering::Acquire),
                    v1_u32_load(&resp.reserved0, Ordering::Acquire),
                    resp.magic,
                    resp.version,
                    resp.entry_count,
                    resp.entry_stride,
                    RESP_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire)
                );
            }
        }
        finalize_client_ready_v1_state(
            req_ready,
            req_doorbell_ready,
            resp_ready,
            resp_doorbells_ready,
            local_doorbells_ready,
        )
    }
}

fn classify_v1_request_doorbell_readiness(hdr: &NetSockRingHeaderV1) -> HeaderReadinessV1 {
    match require_header_ready_v1(hdr, layout_v1()) {
        Ok(()) => {}
        Err(Error::NotFound) => return HeaderReadinessV1::Blank,
        Err(_) => return HeaderReadinessV1::Corrupt,
    }
    match unpack_optional_cap_v1(
        v1_u32_load(&hdr.doorbell_ready, Ordering::Acquire),
        unsafe { core::ptr::read_volatile(&hdr.doorbell_packed) },
        unsafe { core::ptr::read_volatile(&hdr.doorbell_mac) },
    ) {
        Ok(Some(_)) => HeaderReadinessV1::Ready,
        Ok(None) => HeaderReadinessV1::Blank,
        Err(_) => HeaderReadinessV1::Corrupt,
    }
}

fn classify_v1_client_doorbells_readiness(hdr: &NetSockRingHeaderV1) -> HeaderReadinessV1 {
    match read_v1_doorbell_caps_from_header(hdr as *const _) {
        Ok((Some(_), Some(_))) => HeaderReadinessV1::Ready,
        Ok((None, _)) | Ok((_, None)) | Err(Error::NotFound) => HeaderReadinessV1::Blank,
        Err(_) => HeaderReadinessV1::Corrupt,
    }
}

pub fn client_ready_poll_v1() -> Result<bool> {
    finalize_client_ready_wait_state_v1(check_client_ready_v1())
}

pub fn is_client_ready_v1() -> Result<bool> {
    client_ready_poll_v1()
}

fn finalize_client_ready_v1_state(
    req_ready: HeaderReadinessV1,
    req_doorbell_ready: HeaderReadinessV1,
    resp_ready: HeaderReadinessV1,
    resp_doorbells_ready: HeaderReadinessV1,
    local_doorbells_ready: bool,
) -> Result<()> {
    match (
        req_ready,
        req_doorbell_ready,
        resp_ready,
        resp_doorbells_ready,
        local_doorbells_ready,
    ) {
        (HeaderReadinessV1::Corrupt, _, _, _, _)
        | (_, HeaderReadinessV1::Corrupt, _, _, _)
        | (_, _, HeaderReadinessV1::Corrupt, _, _)
        | (_, _, _, HeaderReadinessV1::Corrupt, _) => Err(Error::IOError),
        (HeaderReadinessV1::Blank, _, _, _, _) | (_, _, HeaderReadinessV1::Blank, _, _) => {
            Err(Error::NotFound)
        }
        (_, _, _, HeaderReadinessV1::Blank, _) | (_, _, _, _, false) => Err(Error::NotFound),
        (
            HeaderReadinessV1::Ready,
            HeaderReadinessV1::Ready | HeaderReadinessV1::Blank,
            HeaderReadinessV1::Ready,
            HeaderReadinessV1::Ready,
            true,
        ) => Ok(()),
    }
}

pub(super) fn push_client_request_v1(
    req_base: usize,
    layout: RingLayout,
    req: &NetSockRpcMsg,
) -> Result<u64> {
    let hdr = unsafe { &*(req_base as *const NetSockRingHeaderV1) };
    match classify_v1_request_doorbell_readiness(hdr) {
        HeaderReadinessV1::Ready => {}
        HeaderReadinessV1::Blank => {
            let expected_owner = (
                v1_u32_load(&hdr.client_pid, Ordering::Acquire),
                v1_u32_load(&hdr.client_net_namespace, Ordering::Acquire),
            );
            let req_id = push_ring_msg_v1_polling_for_owner(
                req_base,
                layout,
                req,
                "req",
                Some(expected_owner),
                None,
            )?;
            // The enqueue itself signals nothing; the admission doorbell is
            // the bootstrap wake until the request doorbell is published.
            let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
            if slot != usize::MAX && req_base == req_base_uva_v1(slot) {
                super::admission::wake_network_admission_v1(resp_base_uva_v1(slot))?;
            }
            return Ok(req_id);
        }
        HeaderReadinessV1::Corrupt => return Err(Error::IOError),
    }
    push_ring_msg_v1(
        req_base,
        layout,
        req,
        &REQ_DOORBELL_CAP_V1,
        &REQ_DOORBELL_GOV_V1,
        &REQ_DOORBELL_LOG_COUNT_V1,
        "req",
    )
}

fn finalize_client_ready_wait_state_v1(ready_state: Result<()>) -> Result<bool> {
    match ready_state {
        Ok(()) => Ok(true),
        Err(Error::NotFound) => Ok(false),
        Err(err) => Err(err),
    }
}

pub(crate) fn ensure_client_ready_v1_or_pending_ioerror() -> Result<()> {
    match check_client_ready_v1() {
        Ok(()) => Ok(()),
        Err(Error::NotFound) => {
            if CLIENT_V1_PENDING.lock().is_some() {
                Err(Error::IOError)
            } else {
                Err(Error::NotFound)
            }
        }
        Err(err) => Err(err),
    }
}

pub fn udp_bind_v1(port: u16) -> Result<u32> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    const V1_BIND_SPINS: usize = 32;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Bind);
                let trace_id = req.trace_id;
                req.local_port = port;
                req.payload_len = 0;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::Bind { req_id, port });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::Bind { req_id, port: p }) if p == port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    for spin in 0..=V1_BIND_SPINS {
        if spin != 0 {
            core::hint::spin_loop();
        }
        if pop_matching_client_response_v1(
            resp_base,
            layout,
            req_id,
            trace_id,
            0,
            "bind_resp",
            &mut resp,
        )? {
            clear_client_v1_pending();
            errno_to_error(resp.errno)?;
            return Ok(resp.sock_id);
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        use core::sync::atomic::{AtomicU32, Ordering};
        let hdr = unsafe { &*(req_base as *const NetSockRingHeaderV1) };
        maybe_cache_maint_v1_range(
            req_base,
            0,
            NET_XCHAN_PAGES_PER_RING * PAGE_SIZE,
            CACHE_MAINT_INVALIDATE,
        );
        let head_raw = v1_u32_load(&hdr.head, Ordering::Acquire);
        let tail_raw = v1_u32_load(&hdr.tail, Ordering::Acquire);
        static BIND_WAIT_LOG: AtomicU32 = AtomicU32::new(0);
        let ticket = BIND_WAIT_LOG.fetch_add(1, Ordering::Relaxed);
        if NET_SOCK_DEBUG_TRACE && (ticket < 4 || ticket.is_power_of_two()) {
            serial_println!(
                "[NET][sock][dbg] v1 bind wait head={} tail={} req_id={}",
                head_raw,
                tail_raw,
                req_id
            );
        }
    }
    Err(Error::WouldBlock)
}

pub fn udp_bind_v6_v1(port: u16) -> Result<u32> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    const V1_BIND_SPINS: usize = 32;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Bind6);
                let trace_id = req.trace_id;
                req.local_port = port;
                req.payload_len = 0;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::Bind6 { req_id, port });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::Bind6 { req_id, port: p }) if p == port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    for spin in 0..=V1_BIND_SPINS {
        if spin != 0 {
            core::hint::spin_loop();
        }
        if pop_matching_client_response_v1(
            resp_base,
            layout,
            req_id,
            trace_id,
            0,
            "bind6_resp",
            &mut resp,
        )? {
            clear_client_v1_pending();
            errno_to_error(resp.errno)?;
            return Ok(resp.sock_id);
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        use core::sync::atomic::{AtomicU32, Ordering};
        let hdr = unsafe { &*(req_base as *const NetSockRingHeaderV1) };
        maybe_cache_maint_v1_range(
            req_base,
            0,
            NET_XCHAN_PAGES_PER_RING * PAGE_SIZE,
            CACHE_MAINT_INVALIDATE,
        );
        let head_raw = v1_u32_load(&hdr.head, Ordering::Acquire);
        let tail_raw = v1_u32_load(&hdr.tail, Ordering::Acquire);
        static BIND6_WAIT_LOG: AtomicU32 = AtomicU32::new(0);
        let ticket = BIND6_WAIT_LOG.fetch_add(1, Ordering::Relaxed);
        if NET_SOCK_DEBUG_TRACE && (ticket < 4 || ticket.is_power_of_two()) {
            serial_println!(
                "[NET][sock][dbg] v1 bind6 wait head={} tail={} req_id={}",
                head_raw,
                tail_raw,
                req_id
            );
        }
    }
    Err(Error::WouldBlock)
}

pub fn udp_send_v1(sock_id: u32, dst_ip: [u8; 4], dst_port: u16, payload: &[u8]) -> Result<()> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = loop {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Send);
                let trace_id = req.trace_id;
                req.sock_id = sock_id;
                req.dst_ip = dst_ip;
                req.dst_port = dst_port;
                let len = payload.len().min(NET_SOCK_MAX_PAYLOAD);
                req.payload_len = len as u16;
                req.payload[..len].copy_from_slice(&payload[..len]);
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                remember_v1_send_request_meta(req_id, sock_id, dst_ip, dst_port, payload);
                *pending = Some(ClientPending::Send { req_id, sock_id });
                set_client_v1_pending_trace_id(trace_id);
                break req_id;
            }
            Some(ClientPending::Send {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                if v1_send_request_matches(req_id, sock_id, dst_ip, dst_port, payload) {
                    break req_id;
                }
                let pending_trace_id = client_v1_pending_trace_id();
                let mut prior_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: req_id,
                        expected_trace_id: pending_trace_id,
                        sock_id,
                        context: "send_prior_resp",
                        out: &mut prior_resp,
                    },
                    || clear_v1_send_mismatch_state_locked(&mut pending),
                )? {
                    complete_v1_send_locked(&mut pending);
                    errno_to_error(prior_resp.errno)?;
                    continue;
                }
                if v1_send_stalled(req_id, sock_id) {
                    return fail_closed_v1_send_stall_locked(&mut pending);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::Recv {
                req_id: recv_req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                // RX 待ちが in-flight のまま送信が詰まるのを避けるため、send 側で recv 応答を回収する。
                let recv_trace_id = client_v1_pending_trace_id();
                let mut recv_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: recv_req_id,
                        expected_trace_id: recv_trace_id,
                        sock_id,
                        context: "send_wait_recv",
                        out: &mut recv_resp,
                    },
                    || clear_v1_recv_mismatch_state_locked(&mut pending),
                )? {
                    preserve_v1_recv_response_for_later(
                        StashedRecvKind::Recv,
                        recv_req_id,
                        sock_id,
                        &recv_resp,
                    )?;
                    return Err(Error::WouldBlock);
                }
                if v1_recv_stall_blocked_by_stashed_response(
                    StashedRecvKind::Recv,
                    recv_req_id,
                    sock_id,
                )? {
                    return Err(Error::WouldBlock);
                }
                if v1_recv_stalled(recv_req_id, sock_id) {
                    return recover_v1_recv_stall_locked(&mut pending);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::Recv6 {
                req_id: recv_req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                let recv_trace_id = client_v1_pending_trace_id();
                let mut recv_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: recv_req_id,
                        expected_trace_id: recv_trace_id,
                        sock_id,
                        context: "send_wait_recv6",
                        out: &mut recv_resp,
                    },
                    || clear_v1_recv_mismatch_state_locked(&mut pending),
                )? {
                    preserve_v1_recv_response_for_later(
                        StashedRecvKind::Recv6,
                        recv_req_id,
                        sock_id,
                        &recv_resp,
                    )?;
                    return Err(Error::WouldBlock);
                }
                if v1_recv_stall_blocked_by_stashed_response(
                    StashedRecvKind::Recv6,
                    recv_req_id,
                    sock_id,
                )? {
                    return Err(Error::WouldBlock);
                }
                if v1_recv_stalled(recv_req_id, sock_id) {
                    return recover_v1_recv_stall_locked(&mut pending);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::DiagQueueHealth { .. }) => {
                if try_drain_diag_queue_health_pending_locked(
                    &mut pending,
                    resp_base,
                    layout,
                    "send_wait_diag_queue_health",
                )? {
                    continue;
                }
                return Err(Error::WouldBlock);
            }
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1_with_cleanup(
        PopMatchingClientResponseV1Input {
            base_uva: resp_base,
            layout,
            expected_req_id: req_id,
            expected_trace_id: trace_id,
            sock_id,
            context: "send_resp",
            out: &mut resp,
        },
        clear_v1_send_mismatch_state,
    )? {
        complete_v1_send();
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    if v1_send_stalled(req_id, sock_id) {
        // 応答 lane が stall した send は fail-closed とし、同一呼び出しで再発行しない。
        return fail_closed_v1_send_stall();
    }
    Err(Error::WouldBlock)
}

// aarch64/hvf では TX 応答遅延が起こり得るが、閾値が大きすぎると
// control-plane の request/response が数十秒単位で詰まる。
// host 側リトライ(2s)より短いスパンで stale pending を解放できる値に保つ。
const V1_SEND_STALL_POLLS: u32 = 64;
static V1_SEND_WAIT_REQ_ID: AtomicU64 = AtomicU64::new(0);
static V1_SEND_WAIT_POLLS: AtomicU32 = AtomicU32::new(0);
static V1_SEND_META_KIND: AtomicU32 = AtomicU32::new(0);
static V1_SEND_META_REQ_ID: AtomicU64 = AtomicU64::new(0);
static V1_SEND_META_SOCK_ID: AtomicU32 = AtomicU32::new(0);
static V1_SEND_META_DST_WORD0: AtomicU64 = AtomicU64::new(0);
static V1_SEND_META_DST_WORD1: AtomicU64 = AtomicU64::new(0);
static V1_SEND_META_DST_PORT: AtomicU32 = AtomicU32::new(0);
static V1_SEND_META_PAYLOAD_LEN: AtomicU32 = AtomicU32::new(0);
static V1_SEND_META_PAYLOAD_SIG: AtomicU64 = AtomicU64::new(0);
// control-plane / app verify の host-side timeout は 2.5s 前後が多い。
// ここが 128 poll だと recv pending の自己回復が 4s 超へ伸びやすく、
// guest に UDP frame が着弾しても timeout 内に再発行できない周回がある。
const V1_RECV_STALL_POLLS: u32 = 48;
static V1_RECV_WAIT_REQ_ID: AtomicU64 = AtomicU64::new(0);
static V1_RECV_WAIT_POLLS: AtomicU32 = AtomicU32::new(0);

#[inline(always)]
fn reset_v1_send_wait_tracker() {
    V1_SEND_WAIT_REQ_ID.store(0, Ordering::Relaxed);
    V1_SEND_WAIT_POLLS.store(0, Ordering::Relaxed);
}

#[inline(always)]
fn pack_ipv4_u32(ip: [u8; 4]) -> u32 {
    u32::from_be_bytes(ip)
}

#[inline(always)]
fn pack_ipv6_u64_words(ip: [u8; 16]) -> (u64, u64) {
    let mut hi = [0u8; 8];
    hi.copy_from_slice(&ip[..8]);
    let mut lo = [0u8; 8];
    lo.copy_from_slice(&ip[8..]);
    (u64::from_be_bytes(hi), u64::from_be_bytes(lo))
}

#[inline(always)]
fn v1_send_payload_v4(payload: &[u8]) -> &[u8] {
    &payload[..payload.len().min(NET_SOCK_MAX_PAYLOAD)]
}

#[inline(always)]
fn v1_send_payload_v6(payload: &[u8]) -> &[u8] {
    let max_payload = NET_SOCK_MAX_PAYLOAD.saturating_sub(18);
    &payload[..payload.len().min(max_payload)]
}

#[inline(always)]
fn v1_send_payload_sig(payload: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in payload.iter().copied() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn sha256_digest_prefix_u64(payload: &[u8]) -> u64 {
    let digest = Sha256::digest(payload);
    u64::from_be_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DnsQuerySummary {
    qr: u8,
    qdcount: u16,
    qtype: u16,
    qclass: u16,
    question_digest_prefix: u64,
    payload_digest_prefix: u64,
}

fn summarize_dns_query_payload(payload: &[u8]) -> Option<DnsQuerySummary> {
    if payload.len() < 12 {
        return None;
    }
    let flags = u16::from_be_bytes([payload[2], payload[3]]);
    let qr = ((flags >> 15) & 1) as u8;
    let qdcount = u16::from_be_bytes([payload[4], payload[5]]);
    if qr != 0 || qdcount == 0 {
        return None;
    }

    let mut cursor = 12usize;
    loop {
        let len = *payload.get(cursor)?;
        cursor += 1;
        if len == 0 {
            break;
        }
        if (len & 0xc0) != 0 {
            return None;
        }
        cursor = cursor.checked_add(len as usize)?;
        if cursor > payload.len() {
            return None;
        }
    }
    let qtype = u16::from_be_bytes([*payload.get(cursor)?, *payload.get(cursor + 1)?]);
    let qclass = u16::from_be_bytes([*payload.get(cursor + 2)?, *payload.get(cursor + 3)?]);

    Some(DnsQuerySummary {
        qr,
        qdcount,
        qtype,
        qclass,
        question_digest_prefix: sha256_digest_prefix_u64(&payload[12..cursor]),
        payload_digest_prefix: sha256_digest_prefix_u64(payload),
    })
}

fn trace_dns_query_summary(route: &str, src_port: u16, dst_port: u16, payload: &[u8]) {
    if dst_port != 53 {
        return;
    }
    let Some(summary) = summarize_dns_query_payload(payload) else {
        return;
    };
    serial_println!(
        "[NET][dns-query] route={} src_port={} dst_port={} payload_len={} qr={} qdcount={} qtype={} qclass={} question_digest={:016x} payload_digest={:016x} acceptance_eligible=0 release_proof=0",
        route,
        src_port,
        dst_port,
        payload.len(),
        summary.qr,
        summary.qdcount,
        summary.qtype,
        summary.qclass,
        summary.question_digest_prefix,
        summary.payload_digest_prefix
    );
}

const V1_SEND_META_KIND_NONE: u32 = 0;
const V1_SEND_META_KIND_V4: u32 = 4;
const V1_SEND_META_KIND_V6: u32 = 6;

#[inline(always)]
fn remember_v1_send_request_meta(
    req_id: u64,
    sock_id: u32,
    dst_ip: [u8; 4],
    dst_port: u16,
    payload: &[u8],
) {
    let payload = v1_send_payload_v4(payload);
    trace_dns_query_summary("linux-compat-v1-send4", 0, dst_port, payload);
    V1_SEND_META_KIND.store(V1_SEND_META_KIND_V4, Ordering::Relaxed);
    V1_SEND_META_REQ_ID.store(req_id, Ordering::Relaxed);
    V1_SEND_META_SOCK_ID.store(sock_id, Ordering::Relaxed);
    V1_SEND_META_DST_WORD0.store(pack_ipv4_u32(dst_ip) as u64, Ordering::Relaxed);
    V1_SEND_META_DST_WORD1.store(0, Ordering::Relaxed);
    V1_SEND_META_DST_PORT.store(dst_port as u32, Ordering::Relaxed);
    V1_SEND_META_PAYLOAD_LEN.store(payload.len() as u32, Ordering::Relaxed);
    V1_SEND_META_PAYLOAD_SIG.store(v1_send_payload_sig(payload), Ordering::Relaxed);
}

#[inline(always)]
fn remember_v1_send6_request_meta(
    req_id: u64,
    sock_id: u32,
    dst_ip: [u8; 16],
    dst_port: u16,
    payload: &[u8],
) {
    let payload = v1_send_payload_v6(payload);
    trace_dns_query_summary("linux-compat-v1-send6", 0, dst_port, payload);
    let (dst_word0, dst_word1) = pack_ipv6_u64_words(dst_ip);
    V1_SEND_META_KIND.store(V1_SEND_META_KIND_V6, Ordering::Relaxed);
    V1_SEND_META_REQ_ID.store(req_id, Ordering::Relaxed);
    V1_SEND_META_SOCK_ID.store(sock_id, Ordering::Relaxed);
    V1_SEND_META_DST_WORD0.store(dst_word0, Ordering::Relaxed);
    V1_SEND_META_DST_WORD1.store(dst_word1, Ordering::Relaxed);
    V1_SEND_META_DST_PORT.store(dst_port as u32, Ordering::Relaxed);
    V1_SEND_META_PAYLOAD_LEN.store(payload.len() as u32, Ordering::Relaxed);
    V1_SEND_META_PAYLOAD_SIG.store(v1_send_payload_sig(payload), Ordering::Relaxed);
}

#[inline(always)]
fn clear_v1_send_request_meta() {
    V1_SEND_META_KIND.store(V1_SEND_META_KIND_NONE, Ordering::Relaxed);
    V1_SEND_META_REQ_ID.store(0, Ordering::Relaxed);
    V1_SEND_META_SOCK_ID.store(0, Ordering::Relaxed);
    V1_SEND_META_DST_WORD0.store(0, Ordering::Relaxed);
    V1_SEND_META_DST_WORD1.store(0, Ordering::Relaxed);
    V1_SEND_META_DST_PORT.store(0, Ordering::Relaxed);
    V1_SEND_META_PAYLOAD_LEN.store(0, Ordering::Relaxed);
    V1_SEND_META_PAYLOAD_SIG.store(0, Ordering::Relaxed);
}

#[inline(always)]
fn v1_send_request_matches(
    req_id: u64,
    sock_id: u32,
    dst_ip: [u8; 4],
    dst_port: u16,
    payload: &[u8],
) -> bool {
    let payload = v1_send_payload_v4(payload);
    V1_SEND_META_KIND.load(Ordering::Relaxed) == V1_SEND_META_KIND_V4
        && V1_SEND_META_REQ_ID.load(Ordering::Relaxed) == req_id
        && V1_SEND_META_SOCK_ID.load(Ordering::Relaxed) == sock_id
        && V1_SEND_META_DST_WORD0.load(Ordering::Relaxed) == pack_ipv4_u32(dst_ip) as u64
        && V1_SEND_META_DST_WORD1.load(Ordering::Relaxed) == 0
        && V1_SEND_META_DST_PORT.load(Ordering::Relaxed) == dst_port as u32
        && V1_SEND_META_PAYLOAD_LEN.load(Ordering::Relaxed) == payload.len() as u32
        && V1_SEND_META_PAYLOAD_SIG.load(Ordering::Relaxed) == v1_send_payload_sig(payload)
}

#[inline(always)]
fn v1_send6_request_matches(
    req_id: u64,
    sock_id: u32,
    dst_ip: [u8; 16],
    dst_port: u16,
    payload: &[u8],
) -> bool {
    let payload = v1_send_payload_v6(payload);
    let (dst_word0, dst_word1) = pack_ipv6_u64_words(dst_ip);
    V1_SEND_META_KIND.load(Ordering::Relaxed) == V1_SEND_META_KIND_V6
        && V1_SEND_META_REQ_ID.load(Ordering::Relaxed) == req_id
        && V1_SEND_META_SOCK_ID.load(Ordering::Relaxed) == sock_id
        && V1_SEND_META_DST_WORD0.load(Ordering::Relaxed) == dst_word0
        && V1_SEND_META_DST_WORD1.load(Ordering::Relaxed) == dst_word1
        && V1_SEND_META_DST_PORT.load(Ordering::Relaxed) == dst_port as u32
        && V1_SEND_META_PAYLOAD_LEN.load(Ordering::Relaxed) == payload.len() as u32
        && V1_SEND_META_PAYLOAD_SIG.load(Ordering::Relaxed) == v1_send_payload_sig(payload)
}

#[inline(always)]
fn v1_send_stalled(req_id: u64, sock_id: u32) -> bool {
    let prev_req = V1_SEND_WAIT_REQ_ID.load(Ordering::Relaxed);
    if prev_req != req_id {
        V1_SEND_WAIT_REQ_ID.store(req_id, Ordering::Relaxed);
        V1_SEND_WAIT_POLLS.store(1, Ordering::Relaxed);
        return false;
    }
    let polls = V1_SEND_WAIT_POLLS
        .fetch_add(1, Ordering::Relaxed)
        .saturating_add(1);
    if polls < V1_SEND_STALL_POLLS {
        return false;
    }
    serial_println!(
        "[NET][sock][WARN] v1 send pending stall clear req_id={} sock_id={} polls={}",
        req_id,
        sock_id,
        polls
    );
    reset_v1_send_wait_tracker();
    true
}

#[inline(always)]
fn clear_v1_send_mismatch_state() {
    clear_client_pending_on_req_mismatch();
    reset_v1_send_wait_tracker();
    clear_v1_send_request_meta();
}

#[inline(always)]
fn clear_v1_send_mismatch_state_locked(pending: &mut Option<ClientPending>) {
    clear_client_pending_on_req_mismatch_locked(pending);
    reset_v1_send_wait_tracker();
    clear_v1_send_request_meta();
}

#[inline(always)]
fn complete_v1_send() {
    let mut pending = CLIENT_V1_PENDING.lock();
    complete_v1_send_locked(&mut pending);
}

#[inline(always)]
fn complete_v1_send_locked(pending: &mut Option<ClientPending>) {
    clear_client_v1_pending_locked(pending);
    reset_v1_send_wait_tracker();
    clear_v1_send_request_meta();
}

#[inline(always)]
fn fail_closed_v1_send_stall() -> Result<()> {
    clear_v1_send_mismatch_state();
    Err(Error::IOError)
}

#[inline(always)]
fn fail_closed_v1_send_stall_locked(pending: &mut Option<ClientPending>) -> Result<()> {
    clear_v1_send_mismatch_state_locked(pending);
    Err(Error::IOError)
}

#[inline(always)]
fn reset_v1_recv_wait_tracker() {
    V1_RECV_WAIT_REQ_ID.store(0, Ordering::Relaxed);
    V1_RECV_WAIT_POLLS.store(0, Ordering::Relaxed);
}

#[inline(always)]
fn v1_recv_stalled(req_id: u64, sock_id: u32) -> bool {
    let prev_req = V1_RECV_WAIT_REQ_ID.load(Ordering::Relaxed);
    if prev_req != req_id {
        V1_RECV_WAIT_REQ_ID.store(req_id, Ordering::Relaxed);
        V1_RECV_WAIT_POLLS.store(1, Ordering::Relaxed);
        return false;
    }
    let polls = V1_RECV_WAIT_POLLS
        .fetch_add(1, Ordering::Relaxed)
        .saturating_add(1);
    if polls < V1_RECV_STALL_POLLS {
        return false;
    }
    serial_println!(
        "[NET][sock][WARN] v1 recv pending stall clear req_id={} sock_id={} polls={}",
        req_id,
        sock_id,
        polls
    );
    reset_v1_recv_wait_tracker();
    true
}

#[inline(always)]
fn preserve_v1_recv_response_for_later(
    kind: StashedRecvKind,
    req_id: u64,
    sock_id: u32,
    resp: &NetSockRpcMsg,
) -> Result<()> {
    stash_client_v1_recv_response(kind, req_id, sock_id, resp)?;
    reset_v1_recv_wait_tracker();
    Ok(())
}

#[inline(always)]
fn v1_recv_stall_blocked_by_stashed_response(
    kind: StashedRecvKind,
    req_id: u64,
    sock_id: u32,
) -> Result<bool> {
    if has_client_v1_recv_response(kind, req_id, sock_id)? {
        reset_v1_recv_wait_tracker();
        return Ok(true);
    }
    Ok(false)
}

#[inline(always)]
fn clear_v1_recv_mismatch_state() {
    clear_client_pending_on_req_mismatch();
    reset_v1_recv_wait_tracker();
}

#[inline(always)]
fn clear_v1_recv_mismatch_state_locked(pending: &mut Option<ClientPending>) {
    clear_client_pending_on_req_mismatch_locked(pending);
    reset_v1_recv_wait_tracker();
}

#[inline(always)]
fn recover_v1_recv_stall_locked(pending: &mut Option<ClientPending>) -> Result<()> {
    // A stale in-flight Recv is recoverable client bookkeeping, not transport corruption.
    clear_v1_recv_mismatch_state_locked(pending);
    Err(Error::WouldBlock)
}

#[inline(always)]
fn complete_v1_recv() {
    let mut pending = CLIENT_V1_PENDING.lock();
    complete_v1_recv_locked(&mut pending);
}

#[inline(always)]
fn complete_v1_recv_locked(pending: &mut Option<ClientPending>) {
    clear_client_v1_pending_locked(pending);
    reset_v1_recv_wait_tracker();
}

fn try_drain_diag_queue_health_pending_locked(
    pending: &mut Option<ClientPending>,
    resp_base: usize,
    layout: RingLayout,
    label: &'static str,
) -> Result<bool> {
    let Some(ClientPending::DiagQueueHealth { req_id }) = *pending else {
        return Ok(false);
    };
    let trace_id = client_v1_pending_trace_id();
    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(resp_base, layout, req_id, trace_id, 0, label, &mut resp)? {
        clear_client_v1_pending_locked(pending);
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod send_meta_tests {
    use super::{
        CLIENT_V1_INIT_DONE, CLIENT_V1_PENDING, CLIENT_V1_SLOT, CLIENT_V1_STASHED_RECV,
        ClientPending, HEARTBEAT_DOORBELL_CAP_V1, HEARTBEAT_DOORBELL_EVENT_ID_V1,
        HEARTBEAT_DOORBELL_LAST_TOTAL_V1, HEARTBEAT_DOORBELL_PUBLISH_LOG_COUNT_V1,
        HeaderReadinessV1, NET_SOCK_MAX_PAYLOAD, NET_XCHAN_PAGES_PER_RING, NetSockOpcode,
        NetSockRingHeaderV1, NetSockRpcMsg, NetSockServerIpcV1Slot, PAGE_SIZE,
        PopMatchingClientResponseV1Input, REQ_PUSH_LOG_COUNT_V1, RESP_DOORBELL_CAP_V1,
        RESP_DOORBELL_EVENT_ID_V1, RESP_DOORBELL_LAST_TOTAL_V1, RESP_DOORBELL_PUBLISH_LOG_COUNT_V1,
        RESP_PUSH_LOG_COUNT_V1, StashedRecvKind, V1_DOORBELL_LANE_HEARTBEAT,
        V1_DOORBELL_LANE_RESPONSE, V1_RECV_STALL_POLLS, V1_RECV_WAIT_POLLS, V1_RECV_WAIT_REQ_ID,
        V1_SEND_WAIT_POLLS, V1_SEND_WAIT_REQ_ID, cap_res_id,
        classify_v1_client_doorbells_readiness, clear_client_pending_on_req_mismatch,
        clear_client_v1_stashed_recv, clear_doorbell_cap_from_header_v1,
        clear_heartbeat_doorbell_cap_from_header_v1, clear_v1_client_doorbell_local_state,
        clear_v1_send_request_meta, client_v1_pending_trace_id, ensure_v1_client_doorbells_ready,
        ensure_v1_response_doorbell_ready_locked, fail_closed_v1_send_stall_locked,
        finalize_client_ready_v1_state, heartbeat_doorbell_event_id_v1, init_producer_header_v1,
        layout_v1, peek_resp_doorbell_signals_v1, pop_matching_client_response_v1,
        pop_matching_client_response_v1_with_cleanup, pop_ring_msg_v1,
        preserve_v1_recv_response_for_later, push_client_request_v1, push_ring_msg_v1,
        push_ring_msg_v1_polling_for_owner, read_v1_doorbell_caps_from_header,
        recover_v1_recv_stall_locked, release_test_v1_doorbell_create_pause_after_header_publish,
        release_test_v1_doorbell_create_pause_before_publish,
        release_test_v1_doorbell_install_pause_before_event_publish,
        release_test_v1_resp_refresh_pause_before_write, remember_v1_send_request_meta,
        repair_v1_client_doorbells_after_handoff, reset_client_state_v1, reset_client_state_v1_try,
        reset_heartbeat_doorbell_event_id_v1, reset_resp_doorbell_event_id_v1,
        reset_test_v1_doorbell_create_counts, reset_test_v1_next_created_event_ids,
        reset_v1_recv_wait_tracker, resp_doorbell_event_id_v1,
        restore_v1_client_doorbells_from_header, set_client_v1_pending_trace_id,
        set_test_eventtx_query_fail_once, set_test_eventtx_query_notfound_once,
        set_test_eventtx_signals_total,
        set_test_v1_doorbell_create_pause_after_header_publish_lane,
        set_test_v1_doorbell_create_pause_before_publish_lane,
        set_test_v1_doorbell_install_pause_before_event_publish_lane,
        set_test_v1_next_created_event_id, set_test_v1_resp_refresh_pause_before_write,
        signal_ring_doorbell, stash_client_v1_recv_response, take_client_v1_recv_response,
        test_v1_doorbell_create_count, test_v1_doorbell_create_waiting_after_header_publish_lane,
        test_v1_doorbell_create_waiting_before_publish_lane,
        test_v1_doorbell_install_waiting_before_event_publish_lane,
        test_v1_resp_refresh_waiting_before_write, try_drain_diag_queue_health_pending_locked,
        v1_doorbell_init_complete, v1_recv_stall_blocked_by_stashed_response, v1_recv_stalled,
        v1_send_request_matches, v1_send_stalled, v1_u32_load,
    };
    use super::{Capability, install_test_doorbell_cap_v1, install_test_heartbeat_doorbell_cap_v1};
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use libos_common::Error;
    use libos_common::xchan::{DoorbellGovernor, DoorbellGovernorConfig};
    use spin::Mutex;
    use std::alloc::{Layout, alloc_zeroed, dealloc};
    use std::sync::Arc;
    use std::thread;

    use super::super::V1_CLIENT_TEST_LOCK as V1_SEND_STALL_TEST_LOCK;

    /// Releases every test pause a test armed, also when the test fails. A
    /// pause left armed parks the next test that installs or creates a
    /// doorbell forever, and every other test waiting for the lock spins.
    struct ReleasePausesOnDrop;

    impl Drop for ReleasePausesOnDrop {
        fn drop(&mut self) {
            release_test_v1_doorbell_install_pause_before_event_publish();
            release_test_v1_doorbell_create_pause_before_publish();
            release_test_v1_doorbell_create_pause_after_header_publish();
            release_test_v1_resp_refresh_pause_before_write();
        }
    }

    struct AlignedBuf {
        ptr: *mut u8,
        layout: Layout,
    }

    impl AlignedBuf {
        fn new(size: usize, align: usize) -> Self {
            let layout = Layout::from_size_align(size, align).expect("layout");
            let ptr = unsafe { alloc_zeroed(layout) };
            assert!(!ptr.is_null(), "alloc failed");
            Self { ptr, layout }
        }

        fn as_usize(&self) -> usize {
            self.ptr as usize
        }
    }

    impl Drop for AlignedBuf {
        fn drop(&mut self) {
            unsafe {
                dealloc(self.ptr, self.layout);
            }
        }
    }

    fn alloc_ring_buf() -> AlignedBuf {
        let size = NET_XCHAN_PAGES_PER_RING * PAGE_SIZE;
        AlignedBuf::new(size, 4096)
    }

    #[test]
    fn zero_client_identity_is_rejected_before_client_state_publication() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_client_state_v1();
        assert_eq!(
            super::init_client_v1_from_bootinfo(core::ptr::null(), 0, 0, 0),
            Err(Error::InvalidArgument)
        );
        assert!(!CLIENT_V1_INIT_DONE.load(Ordering::Acquire));
        assert_eq!(CLIENT_V1_SLOT.load(Ordering::Acquire), usize::MAX);
    }

    #[test]
    fn client_ready_requires_response_notification_and_rejects_corrupt_doorbells() {
        use HeaderReadinessV1::{Blank, Corrupt, Ready};

        assert_eq!(
            finalize_client_ready_v1_state(Ready, Blank, Ready, Blank, false),
            Err(Error::NotFound)
        );
        assert_eq!(
            finalize_client_ready_v1_state(Ready, Ready, Ready, Ready, false),
            Err(Error::NotFound)
        );
        assert_eq!(
            finalize_client_ready_v1_state(Ready, Corrupt, Ready, Blank, false),
            Err(Error::IOError)
        );
        assert_eq!(
            finalize_client_ready_v1_state(Ready, Blank, Ready, Corrupt, false),
            Err(Error::IOError)
        );
    }

    #[test]
    fn client_request_blank_doorbell_uses_request_polling_enqueue() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_client_state_v1();
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 4102, 0);
        REQ_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        let mut msg = NetSockRpcMsg::new(NetSockOpcode::Bind);
        msg.local_port = 10002;

        let req_id = push_client_request_v1(base, layout, &msg)
            .expect("request enqueue should not require a request doorbell");
        assert_eq!(req_id, msg.req_id);

        let mut out = NetSockRpcMsg::default();
        pop_ring_msg_v1(base, layout, &mut out).expect("polling request visible");
        assert_eq!(out.opcode, msg.opcode);
        assert_eq!(out.req_id, msg.req_id);
        assert_eq!(out.local_port, msg.local_port);

        reset_client_state_v1();
    }

    #[test]
    fn client_response_drain_rejects_visible_response_without_notification_lane() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_client_state_v1();
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 4102, 0);
        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        let mut msg = NetSockRpcMsg::new(NetSockOpcode::Bind);
        msg.sock_id = 7;
        push_ring_msg_v1_polling_for_owner(base, layout, &msg, "resp", Some((4102, 0)), None)
            .expect("seed polling response");

        let mut out = NetSockRpcMsg::default();
        assert_eq!(
            pop_matching_client_response_v1(
                base,
                layout,
                msg.req_id,
                msg.trace_id,
                0,
                "response_without_notification_lane",
                &mut out
            ),
            Err(Error::IOError)
        );
        let hdr = unsafe { &*(base as *const NetSockRingHeaderV1) };
        assert_eq!(hdr.head.load(Ordering::Acquire), 0);
        assert_eq!(out.req_id, 0);

        reset_client_state_v1();
    }

    #[test]
    fn v1_send_request_matches_rejects_different_destination() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        remember_v1_send_request_meta(7, 42, [10, 0, 2, 2], 11000, b"abc");
        assert!(v1_send_request_matches(7, 42, [10, 0, 2, 2], 11000, b"abc"));
        assert!(!v1_send_request_matches(
            7,
            42,
            [10, 0, 2, 2],
            11001,
            b"abc"
        ));
        assert!(!v1_send_request_matches(
            7,
            42,
            [10, 0, 2, 3],
            11000,
            b"abc"
        ));
        assert!(!v1_send_request_matches(
            7,
            42,
            [10, 0, 2, 2],
            11000,
            b"abd"
        ));
        clear_v1_send_request_meta();
    }

    #[test]
    fn v1_send_request_matches_accepts_oversized_retry_using_truncated_payload() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        let mut payload = [0u8; NET_SOCK_MAX_PAYLOAD + 8];
        for (idx, byte) in payload.iter_mut().enumerate() {
            *byte = (idx & 0xff) as u8;
        }

        remember_v1_send_request_meta(11, 7, [10, 0, 2, 8], 12000, &payload);
        assert!(v1_send_request_matches(
            11,
            7,
            [10, 0, 2, 8],
            12000,
            &payload
        ));

        let mut different_tail = payload;
        different_tail[NET_SOCK_MAX_PAYLOAD..].fill(0xaa);
        assert!(v1_send_request_matches(
            11,
            7,
            [10, 0, 2, 8],
            12000,
            &different_tail
        ));

        clear_v1_send_request_meta();
    }

    #[test]
    fn udp_send_v1_stall_fail_closed_clears_pending_and_request_meta() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();
        clear_v1_send_request_meta();

        let mut pending = CLIENT_V1_PENDING.lock();
        *pending = Some(ClientPending::Send {
            req_id: 0x81,
            sock_id: 7,
        });
        remember_v1_send_request_meta(0x81, 7, [10, 0, 2, 2], 11000, b"oci");

        assert_eq!(
            fail_closed_v1_send_stall_locked(&mut pending),
            Err(Error::IOError)
        );
        drop(pending);
        assert!(CLIENT_V1_PENDING.lock().is_none());
        assert!(!v1_send_request_matches(
            0x81,
            7,
            [10, 0, 2, 2],
            11000,
            b"oci"
        ));
    }

    #[test]
    fn recover_v1_recv_stall_locked_returns_wouldblock_and_clears_pending() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();

        let mut pending = CLIENT_V1_PENDING.lock();
        *pending = Some(ClientPending::Recv {
            req_id: 0x91,
            sock_id: 7,
        });
        set_client_v1_pending_trace_id(0x92);
        V1_RECV_WAIT_REQ_ID.store(0x91, Ordering::Relaxed);
        V1_RECV_WAIT_POLLS.store(17, Ordering::Relaxed);

        assert_eq!(
            recover_v1_recv_stall_locked(&mut pending),
            Err(Error::WouldBlock)
        );
        drop(pending);

        assert!(CLIENT_V1_PENDING.lock().is_none());
        assert_eq!(client_v1_pending_trace_id(), 0);
        assert_eq!(V1_RECV_WAIT_REQ_ID.load(Ordering::Relaxed), 0);
        assert_eq!(V1_RECV_WAIT_POLLS.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn matching_stashed_recv_blocks_stall_cleanup_and_preserves_response() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();
        clear_client_v1_stashed_recv();
        reset_v1_recv_wait_tracker();

        *CLIENT_V1_PENDING.lock() = Some(ClientPending::Recv {
            req_id: 0x74,
            sock_id: 9,
        });

        let mut resp = NetSockRpcMsg::new(NetSockOpcode::Recv);
        resp.req_id = 0x74;
        resp.sock_id = 9;
        resp.errno = 0;
        resp.payload_len = 4;
        resp.payload[..4].copy_from_slice(b"stay");
        preserve_v1_recv_response_for_later(StashedRecvKind::Recv, 0x74, 9, &resp)
            .expect("stash recv response");

        V1_RECV_WAIT_REQ_ID.store(0x74, Ordering::Relaxed);
        V1_RECV_WAIT_POLLS.store(V1_RECV_STALL_POLLS.saturating_sub(1), Ordering::Relaxed);

        assert!(
            v1_recv_stall_blocked_by_stashed_response(StashedRecvKind::Recv, 0x74, 9)
                .expect("matching stash should suppress stall")
        );
        assert!(matches!(
            *CLIENT_V1_PENDING.lock(),
            Some(ClientPending::Recv {
                req_id: 0x74,
                sock_id: 9
            })
        ));
        assert_eq!(V1_RECV_WAIT_REQ_ID.load(Ordering::Relaxed), 0);
        assert_eq!(V1_RECV_WAIT_POLLS.load(Ordering::Relaxed), 0);

        let mut out = NetSockRpcMsg::default();
        assert!(
            take_client_v1_recv_response(StashedRecvKind::Recv, 0x74, 9, &mut out)
                .expect("take stashed recv")
        );
        assert_eq!(&out.payload[..4], b"stay");

        clear_client_pending_on_req_mismatch();
    }

    #[test]
    fn stashed_v1_recv_response_rejects_mismatched_take_fail_closed() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();
        clear_client_v1_stashed_recv();

        let mut resp = NetSockRpcMsg::new(NetSockOpcode::Recv6);
        resp.req_id = 0x52;
        resp.sock_id = 9;
        resp.errno = 0;
        stash_client_v1_recv_response(StashedRecvKind::Recv6, 0x52, 9, &resp)
            .expect("initial stash");

        let mut out = NetSockRpcMsg::default();
        let err = take_client_v1_recv_response(StashedRecvKind::Recv, 0x52, 9, &mut out)
            .expect_err("mismatch should fail closed");
        assert!(matches!(err, Error::IOError));

        clear_client_pending_on_req_mismatch();
    }

    #[test]
    fn reset_client_state_v1_clears_wait_trackers_before_req_id_reuse() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();
        V1_SEND_WAIT_REQ_ID.store(1, Ordering::Relaxed);
        V1_SEND_WAIT_POLLS.store(17, Ordering::Relaxed);
        V1_RECV_WAIT_REQ_ID.store(1, Ordering::Relaxed);
        V1_RECV_WAIT_POLLS.store(23, Ordering::Relaxed);

        reset_client_state_v1();

        assert_eq!(V1_SEND_WAIT_REQ_ID.load(Ordering::Relaxed), 0);
        assert_eq!(V1_SEND_WAIT_POLLS.load(Ordering::Relaxed), 0);
        assert_eq!(V1_RECV_WAIT_REQ_ID.load(Ordering::Relaxed), 0);
        assert_eq!(V1_RECV_WAIT_POLLS.load(Ordering::Relaxed), 0);
        assert!(!v1_send_stalled(1, 7));
        assert!(!v1_recv_stalled(1, 7));

        clear_client_pending_on_req_mismatch();
    }

    #[test]
    fn reset_client_state_v1_try_returns_wouldblock_when_stashed_recv_is_locked() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();
        clear_client_v1_stashed_recv();

        let stash_guard = CLIENT_V1_STASHED_RECV.lock();
        let worker = thread::spawn(reset_client_state_v1_try);
        let result = worker.join().expect("join reset try worker");
        assert_eq!(result, Err(Error::WouldBlock));
        drop(stash_guard);

        clear_client_pending_on_req_mismatch();
    }

    #[test]
    fn restore_v1_client_doorbells_from_header_recovers_mixed_reinit_lane_state() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_resp_doorbell_event_id_v1();
        reset_heartbeat_doorbell_event_id_v1();

        let mut header = NetSockRingHeaderV1::empty();
        let header_ptr = &mut header as *mut NetSockRingHeaderV1;
        install_test_doorbell_cap_v1(header_ptr);
        install_test_heartbeat_doorbell_cap_v1(header_ptr);

        restore_v1_client_doorbells_from_header(header_ptr).expect("restore doorbells");

        assert_ne!(resp_doorbell_event_id_v1(), 0);
        assert_ne!(heartbeat_doorbell_event_id_v1(), 0);
        assert!(v1_doorbell_init_complete());

        reset_resp_doorbell_event_id_v1();
        reset_heartbeat_doorbell_event_id_v1();
    }

    #[test]
    fn restore_v1_client_doorbells_from_header_rebases_existing_signal_totals() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_resp_doorbell_event_id_v1();
        reset_heartbeat_doorbell_event_id_v1();

        let mut header = NetSockRingHeaderV1::empty();
        let header_ptr = &mut header as *mut NetSockRingHeaderV1;
        install_test_doorbell_cap_v1(header_ptr);
        assert!(set_test_eventtx_signals_total(1, 7));

        restore_v1_client_doorbells_from_header(header_ptr).expect("restore doorbells");

        assert_eq!(resp_doorbell_event_id_v1(), 1);
        assert!(!peek_resp_doorbell_signals_v1().expect("historical signals rebased"));

        signal_ring_doorbell(&Capability {
            res_id: 1,
            rights: 1,
            mac: 1,
        })
        .expect("signal synthetic doorbell");
        assert!(peek_resp_doorbell_signals_v1().expect("new signal visible"));

        reset_resp_doorbell_event_id_v1();
        reset_heartbeat_doorbell_event_id_v1();
    }

    #[test]
    fn restore_v1_client_doorbells_from_header_rolls_back_query_failure() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_resp_doorbell_event_id_v1();

        let mut header = NetSockRingHeaderV1::empty();
        let header_ptr = &mut header as *mut NetSockRingHeaderV1;
        install_test_doorbell_cap_v1(header_ptr);

        set_test_eventtx_query_fail_once(1);
        assert_eq!(
            restore_v1_client_doorbells_from_header(header_ptr),
            Err(Error::IOError)
        );
        assert_eq!(resp_doorbell_event_id_v1(), 0);
        assert!(RESP_DOORBELL_CAP_V1.lock().is_none());

        assert!(set_test_eventtx_signals_total(1, 5));
        restore_v1_client_doorbells_from_header(header_ptr)
            .expect("retry restore after transient query failure");
        assert_eq!(resp_doorbell_event_id_v1(), 1);
        assert!(!peek_resp_doorbell_signals_v1().expect("historical signal rebased on retry"));

        reset_resp_doorbell_event_id_v1();
    }

    #[test]
    fn ensure_v1_client_doorbells_ready_surfaces_corrupt_header_as_ioerror() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_client_state_v1();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let hdr = unsafe { &mut *(base as *mut NetSockRingHeaderV1) };
        hdr.magic = 0;

        assert_eq!(
            ensure_v1_client_doorbells_ready(base as *mut NetSockRingHeaderV1, layout, 1),
            Err(Error::IOError)
        );
    }

    #[test]
    fn ensure_v1_client_doorbells_ready_recreates_stale_response_cap_after_notfound() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_client_state_v1();
        reset_test_v1_next_created_event_ids();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;
        install_test_doorbell_cap_v1(header_ptr);
        install_test_heartbeat_doorbell_cap_v1(header_ptr);

        set_test_eventtx_query_notfound_once(1);
        ensure_v1_client_doorbells_ready(header_ptr, layout, 1)
            .expect("recreate stale doorbells after NotFound");

        assert_eq!(resp_doorbell_event_id_v1(), 3);
        assert_eq!(heartbeat_doorbell_event_id_v1(), 2);

        let hdr = unsafe { &*header_ptr };
        assert_eq!(v1_u32_load(&hdr.doorbell_ready, Ordering::Acquire), 1);
        assert_eq!(
            v1_u32_load(&hdr.heartbeat_doorbell_ready, Ordering::Acquire),
            1
        );

        reset_resp_doorbell_event_id_v1();
        reset_heartbeat_doorbell_event_id_v1();
        reset_test_v1_next_created_event_ids();
    }

    #[test]
    fn client_ready_republishes_response_doorbells_after_handoff_scrub() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_client_state_v1();
        reset_test_v1_next_created_event_ids();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 4102, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;

        ensure_v1_client_doorbells_ready(header_ptr, layout, 4102)
            .expect("initial doorbell publish");
        assert_eq!(
            classify_v1_client_doorbells_readiness(unsafe { &*header_ptr }),
            HeaderReadinessV1::Ready
        );
        assert!(v1_doorbell_init_complete());

        clear_doorbell_cap_from_header_v1(header_ptr);
        clear_heartbeat_doorbell_cap_from_header_v1(header_ptr);
        assert_eq!(
            classify_v1_client_doorbells_readiness(unsafe { &*header_ptr }),
            HeaderReadinessV1::Blank
        );

        let (ready, local_ready) = repair_v1_client_doorbells_after_handoff(
            header_ptr,
            layout,
            4102,
            HeaderReadinessV1::Blank,
            true,
        );

        assert_eq!(ready, HeaderReadinessV1::Ready);
        assert!(local_ready);
        assert_eq!(
            classify_v1_client_doorbells_readiness(unsafe { &*header_ptr }),
            HeaderReadinessV1::Ready
        );

        reset_resp_doorbell_event_id_v1();
        reset_heartbeat_doorbell_event_id_v1();
        reset_test_v1_next_created_event_ids();
    }

    #[test]
    fn server_slot_switches_cached_v1_doorbells_after_client_reset_reinit() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_client_state_v1();
        reset_test_v1_next_created_event_ids();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;
        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        ensure_v1_client_doorbells_ready(header_ptr, layout, 1).expect("initial doorbell publish");

        let mut slot = NetSockServerIpcV1Slot::new_test(base, base);
        let resp_cap = slot
            .try_load_resp_doorbell()
            .expect("load initial response doorbell");
        let heartbeat_cap = slot
            .try_load_heartbeat_doorbell()
            .expect("load initial heartbeat doorbell");
        let initial_resp_res_id = resp_cap.res_id;
        let initial_heartbeat_res_id = heartbeat_cap.res_id;
        assert_eq!(initial_resp_res_id, 3);
        assert_eq!(initial_heartbeat_res_id, 4);

        set_test_v1_next_created_event_id(V1_DOORBELL_LANE_RESPONSE, 5);
        set_test_v1_next_created_event_id(V1_DOORBELL_LANE_HEARTBEAT, 6);
        assert!(set_test_eventtx_signals_total(5, 0));
        assert!(set_test_eventtx_signals_total(6, 0));
        clear_doorbell_cap_from_header_v1(header_ptr);
        clear_heartbeat_doorbell_cap_from_header_v1(header_ptr);
        clear_v1_client_doorbell_local_state(
            &RESP_DOORBELL_EVENT_ID_V1,
            &RESP_DOORBELL_LAST_TOTAL_V1,
            &RESP_DOORBELL_CAP_V1,
        );
        clear_v1_client_doorbell_local_state(
            &HEARTBEAT_DOORBELL_EVENT_ID_V1,
            &HEARTBEAT_DOORBELL_LAST_TOTAL_V1,
            &HEARTBEAT_DOORBELL_CAP_V1,
        );

        ensure_v1_client_doorbells_ready(header_ptr, layout, 1)
            .expect("republish fresh doorbells after reset");

        let resp_cap = slot
            .try_load_resp_doorbell()
            .expect("switch cached response doorbell");
        let heartbeat_cap = slot
            .try_load_heartbeat_doorbell()
            .expect("switch cached heartbeat doorbell");
        let next_resp_res_id = resp_cap.res_id;
        let next_heartbeat_res_id = heartbeat_cap.res_id;
        assert_eq!(next_resp_res_id, 5);
        assert_eq!(next_heartbeat_res_id, 6);

        clear_doorbell_cap_from_header_v1(header_ptr);
        clear_heartbeat_doorbell_cap_from_header_v1(header_ptr);
        clear_v1_client_doorbell_local_state(
            &RESP_DOORBELL_EVENT_ID_V1,
            &RESP_DOORBELL_LAST_TOTAL_V1,
            &RESP_DOORBELL_CAP_V1,
        );
        clear_v1_client_doorbell_local_state(
            &HEARTBEAT_DOORBELL_EVENT_ID_V1,
            &HEARTBEAT_DOORBELL_LAST_TOTAL_V1,
            &HEARTBEAT_DOORBELL_CAP_V1,
        );
        reset_test_v1_next_created_event_ids();
    }

    #[test]
    fn response_wait_rollover_signals_after_current_publish_not_before() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        let _pauses = ReleasePausesOnDrop;
        reset_client_state_v1();
        reset_test_v1_next_created_event_ids();
        release_test_v1_resp_refresh_pause_before_write();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;
        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        ensure_v1_client_doorbells_ready(header_ptr, layout, 1).expect("initial doorbell publish");

        let mut slot = NetSockServerIpcV1Slot::new_test(base, base);
        let stale = NetSockRpcMsg::new(NetSockOpcode::Send);
        slot.send_response(&stale)
            .expect("enqueue stale response on old cap");

        set_test_v1_next_created_event_id(V1_DOORBELL_LANE_RESPONSE, 5);
        set_test_v1_next_created_event_id(V1_DOORBELL_LANE_HEARTBEAT, 6);
        assert!(set_test_eventtx_signals_total(5, 0));
        assert!(set_test_eventtx_signals_total(6, 0));
        clear_doorbell_cap_from_header_v1(header_ptr);
        clear_heartbeat_doorbell_cap_from_header_v1(header_ptr);
        clear_v1_client_doorbell_local_state(
            &RESP_DOORBELL_EVENT_ID_V1,
            &RESP_DOORBELL_LAST_TOTAL_V1,
            &RESP_DOORBELL_CAP_V1,
        );
        clear_v1_client_doorbell_local_state(
            &HEARTBEAT_DOORBELL_EVENT_ID_V1,
            &HEARTBEAT_DOORBELL_LAST_TOTAL_V1,
            &HEARTBEAT_DOORBELL_CAP_V1,
        );
        ensure_v1_client_doorbells_ready(header_ptr, layout, 1)
            .expect("republish fresh doorbells after reset");

        set_test_v1_resp_refresh_pause_before_write();
        let current = NetSockRpcMsg::new(NetSockOpcode::Send);
        let current_req_id = current.req_id;
        let current_trace_id = current.trace_id;
        let current_sock_id = current.sock_id;
        let worker = thread::spawn(move || {
            let mut worker_slot = NetSockServerIpcV1Slot::new_test(base, base);
            let preloaded = worker_slot
                .try_load_resp_doorbell()
                .expect("preload fresh response doorbell before current publish");
            assert_eq!(cap_res_id(&preloaded), 5);
            worker_slot.send_response(&current)
        });

        while !test_v1_resp_refresh_waiting_before_write() {
            thread::yield_now();
        }

        assert!(
            !peek_resp_doorbell_signals_v1()
                .expect("fresh cap must not pre-signal before current publish")
        );

        release_test_v1_resp_refresh_pause_before_write();
        worker
            .join()
            .expect("join rollover send worker")
            .expect("enqueue current response on fresh cap");

        let mut out = NetSockRpcMsg::default();
        assert!(
            pop_matching_client_response_v1(
                base,
                layout,
                current_req_id,
                current_trace_id,
                current_sock_id,
                "rollover_resp_after_publish",
                &mut out,
            )
            .expect("current response should be signaled only after publish")
        );
        assert_eq!(out.req_id, current_req_id);
        assert_eq!(out.trace_id, current_trace_id);

        reset_client_state_v1();
        reset_test_v1_next_created_event_ids();
        release_test_v1_resp_refresh_pause_before_write();
    }

    #[test]
    fn response_wait_recovers_after_full_stale_ring_doorbell_rollover() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        reset_client_state_v1();
        reset_test_v1_next_created_event_ids();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;
        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        ensure_v1_client_doorbells_ready(header_ptr, layout, 1).expect("initial doorbell publish");

        let mut slot = NetSockServerIpcV1Slot::new_test(base, base);
        for _ in 0..7 {
            let stale = NetSockRpcMsg::new(NetSockOpcode::Send);
            slot.send_response(&stale)
                .expect("fill ring with stale responses on old cap");
        }

        set_test_v1_next_created_event_id(V1_DOORBELL_LANE_RESPONSE, 5);
        set_test_v1_next_created_event_id(V1_DOORBELL_LANE_HEARTBEAT, 6);
        assert!(set_test_eventtx_signals_total(5, 0));
        assert!(set_test_eventtx_signals_total(6, 0));
        clear_doorbell_cap_from_header_v1(header_ptr);
        clear_heartbeat_doorbell_cap_from_header_v1(header_ptr);
        clear_v1_client_doorbell_local_state(
            &RESP_DOORBELL_EVENT_ID_V1,
            &RESP_DOORBELL_LAST_TOTAL_V1,
            &RESP_DOORBELL_CAP_V1,
        );
        clear_v1_client_doorbell_local_state(
            &HEARTBEAT_DOORBELL_EVENT_ID_V1,
            &HEARTBEAT_DOORBELL_LAST_TOTAL_V1,
            &HEARTBEAT_DOORBELL_CAP_V1,
        );
        ensure_v1_client_doorbells_ready(header_ptr, layout, 1)
            .expect("republish fresh doorbells after reset");
        let preloaded = slot
            .try_load_resp_doorbell()
            .expect("preload fresh response doorbell before full-ring send");
        assert_eq!(cap_res_id(&preloaded), 5);

        let current = NetSockRpcMsg::new(NetSockOpcode::Send);
        assert_eq!(slot.send_response(&current), Err(Error::WouldBlock));
        assert!(
            peek_resp_doorbell_signals_v1().expect("full stale ring rollover should emit signal")
        );

        let mut out = NetSockRpcMsg::default();
        assert!(
            !pop_matching_client_response_v1(
                base,
                layout,
                current.req_id,
                current.trace_id,
                current.sock_id,
                "rollover_resp_full",
                &mut out,
            )
            .expect("fresh cap should signal buffered stale ring and allow drain before requeue")
        );

        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);
        slot.send_response(&current)
            .expect("enqueue current response after stale drain");

        assert!(
            pop_matching_client_response_v1(
                base,
                layout,
                current.req_id,
                current.trace_id,
                current.sock_id,
                "rollover_resp_full",
                &mut out,
            )
            .expect("current response should match after stale drain")
        );
        assert_eq!(out.req_id, current.req_id);
        assert_eq!(out.trace_id, current.trace_id);

        reset_client_state_v1();
        reset_test_v1_next_created_event_ids();
    }

    #[test]
    fn response_doorbell_create_keeps_signal_after_header_publish_before_local_install() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        let _pauses = ReleasePausesOnDrop;
        reset_client_state_v1();
        reset_test_v1_next_created_event_ids();
        release_test_v1_doorbell_create_pause_after_header_publish();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;

        set_test_v1_next_created_event_id(V1_DOORBELL_LANE_RESPONSE, 5);
        assert!(set_test_eventtx_signals_total(5, 0));
        set_test_v1_doorbell_create_pause_after_header_publish_lane(V1_DOORBELL_LANE_RESPONSE);
        let header_addr = header_ptr as usize;
        let worker = thread::spawn(move || {
            ensure_v1_response_doorbell_ready_locked(
                header_addr as *mut NetSockRingHeaderV1,
                layout,
                1,
            )
        });

        while test_v1_doorbell_create_waiting_after_header_publish_lane()
            != V1_DOORBELL_LANE_RESPONSE
        {
            thread::yield_now();
        }

        let (response, _) = read_v1_doorbell_caps_from_header(header_ptr as *const _)
            .expect("read published response doorbell");
        let cap = response.expect("response doorbell published before local install");
        let cap_res_id = cap.res_id;
        assert_eq!(cap_res_id, 5);
        signal_ring_doorbell(&cap).expect("signal fresh cap after header publish");
        assert_eq!(resp_doorbell_event_id_v1(), 0);

        release_test_v1_doorbell_create_pause_after_header_publish();
        worker
            .join()
            .expect("join response create worker")
            .expect("install response doorbell");

        assert_eq!(resp_doorbell_event_id_v1(), 5);
        assert!(
            peek_resp_doorbell_signals_v1()
                .expect("post-publish signal must survive local install rebase")
        );

        reset_client_state_v1();
        reset_test_v1_next_created_event_ids();
        release_test_v1_doorbell_create_pause_after_header_publish();
    }

    #[test]
    fn restore_v1_client_doorbells_from_header_publishes_event_id_last() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        let _pauses = ReleasePausesOnDrop;
        reset_resp_doorbell_event_id_v1();
        release_test_v1_doorbell_install_pause_before_event_publish();

        let mut header = NetSockRingHeaderV1::empty();
        let header_ptr = &mut header as *mut NetSockRingHeaderV1;
        install_test_doorbell_cap_v1(header_ptr);
        assert!(set_test_eventtx_signals_total(1, 7));

        set_test_v1_doorbell_install_pause_before_event_publish_lane(V1_DOORBELL_LANE_RESPONSE);
        let header_addr = header_ptr as usize;
        let worker = thread::spawn(move || {
            restore_v1_client_doorbells_from_header(header_addr as *mut NetSockRingHeaderV1)
        });

        while test_v1_doorbell_install_waiting_before_event_publish_lane()
            != V1_DOORBELL_LANE_RESPONSE
        {
            thread::yield_now();
        }

        assert_eq!(resp_doorbell_event_id_v1(), 0);
        assert_eq!(RESP_DOORBELL_LAST_TOTAL_V1.load(Ordering::Acquire), 7);
        assert_eq!(peek_resp_doorbell_signals_v1(), Err(Error::NotFound));

        release_test_v1_doorbell_install_pause_before_event_publish();
        worker
            .join()
            .expect("join restore worker")
            .expect("restore doorbells");

        assert_eq!(resp_doorbell_event_id_v1(), 1);
        assert!(
            !peek_resp_doorbell_signals_v1().expect("historical signals rebased before publish")
        );

        reset_resp_doorbell_event_id_v1();
        release_test_v1_doorbell_install_pause_before_event_publish();
    }

    #[test]
    fn reset_client_state_v1_try_blocks_while_response_install_is_inflight() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        let _pauses = ReleasePausesOnDrop;
        reset_client_state_v1();
        release_test_v1_doorbell_install_pause_before_event_publish();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;
        install_test_doorbell_cap_v1(header_ptr);
        assert!(set_test_eventtx_signals_total(1, 7));

        set_test_v1_doorbell_install_pause_before_event_publish_lane(V1_DOORBELL_LANE_RESPONSE);
        let header_addr = header_ptr as usize;
        let worker = thread::spawn(move || {
            ensure_v1_client_doorbells_ready(
                header_addr as *mut NetSockRingHeaderV1,
                layout_v1(),
                1,
            )
        });

        while test_v1_doorbell_install_waiting_before_event_publish_lane()
            != V1_DOORBELL_LANE_RESPONSE
        {
            thread::yield_now();
        }

        assert_eq!(reset_client_state_v1_try(), Err(Error::WouldBlock));
        assert_eq!(resp_doorbell_event_id_v1(), 0);

        release_test_v1_doorbell_install_pause_before_event_publish();
        worker
            .join()
            .expect("join response install worker")
            .expect("response install completes");
        assert_eq!(resp_doorbell_event_id_v1(), 1);

        reset_client_state_v1();
        assert_eq!(resp_doorbell_event_id_v1(), 0);
    }

    #[test]
    fn reset_heartbeat_doorbell_waits_for_inflight_install_and_clears_lane() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        let _pauses = ReleasePausesOnDrop;
        reset_client_state_v1();
        release_test_v1_doorbell_install_pause_before_event_publish();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;
        install_test_doorbell_cap_v1(header_ptr);
        install_test_heartbeat_doorbell_cap_v1(header_ptr);
        assert!(set_test_eventtx_signals_total(1, 0));
        assert!(set_test_eventtx_signals_total(2, 5));

        set_test_v1_doorbell_install_pause_before_event_publish_lane(V1_DOORBELL_LANE_HEARTBEAT);
        let header_addr = header_ptr as usize;
        let worker = thread::spawn(move || {
            ensure_v1_client_doorbells_ready(
                header_addr as *mut NetSockRingHeaderV1,
                layout_v1(),
                1,
            )
        });

        while test_v1_doorbell_install_waiting_before_event_publish_lane()
            != V1_DOORBELL_LANE_HEARTBEAT
        {
            thread::yield_now();
        }

        let reset_done = Arc::new(AtomicBool::new(false));
        let reset_done_worker = Arc::clone(&reset_done);
        let reset_worker = thread::spawn(move || {
            reset_heartbeat_doorbell_event_id_v1();
            reset_done_worker.store(true, Ordering::Release);
        });

        for _ in 0..32 {
            thread::yield_now();
        }
        assert!(!reset_done.load(Ordering::Acquire));
        assert_eq!(heartbeat_doorbell_event_id_v1(), 0);

        release_test_v1_doorbell_install_pause_before_event_publish();
        worker
            .join()
            .expect("join heartbeat install worker")
            .expect("heartbeat install completes");
        reset_worker.join().expect("join heartbeat reset worker");

        assert!(reset_done.load(Ordering::Acquire));
        assert_eq!(heartbeat_doorbell_event_id_v1(), 0);
    }

    #[test]
    fn ensure_v1_client_doorbells_ready_serializes_concurrent_init_publish() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        let _pauses = ReleasePausesOnDrop;
        reset_client_state_v1();
        release_test_v1_doorbell_create_pause_before_publish();
        reset_test_v1_doorbell_create_counts();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;

        set_test_v1_doorbell_create_pause_before_publish_lane(V1_DOORBELL_LANE_RESPONSE);
        let header_addr = header_ptr as usize;
        let worker_a = thread::spawn(move || {
            ensure_v1_client_doorbells_ready(
                header_addr as *mut NetSockRingHeaderV1,
                layout_v1(),
                1,
            )
        });

        while test_v1_doorbell_create_waiting_before_publish_lane() != V1_DOORBELL_LANE_RESPONSE {
            thread::yield_now();
        }

        let header_addr_b = header_ptr as usize;
        let worker_b = thread::spawn(move || {
            ensure_v1_client_doorbells_ready(
                header_addr_b as *mut NetSockRingHeaderV1,
                layout_v1(),
                1,
            )
        });

        for _ in 0..32 {
            thread::yield_now();
        }
        assert_eq!(test_v1_doorbell_create_count(V1_DOORBELL_LANE_RESPONSE), 1);

        release_test_v1_doorbell_create_pause_before_publish();
        worker_a
            .join()
            .expect("join first init worker")
            .expect("first init completes");
        worker_b
            .join()
            .expect("join second init worker")
            .expect("second init completes");

        assert_eq!(test_v1_doorbell_create_count(V1_DOORBELL_LANE_RESPONSE), 1);
        assert_eq!(test_v1_doorbell_create_count(V1_DOORBELL_LANE_HEARTBEAT), 1);
        assert_eq!(
            RESP_DOORBELL_PUBLISH_LOG_COUNT_V1.load(Ordering::Acquire),
            1
        );
        assert_eq!(
            HEARTBEAT_DOORBELL_PUBLISH_LOG_COUNT_V1.load(Ordering::Acquire),
            1
        );
        assert_ne!(resp_doorbell_event_id_v1(), 0);
        assert_ne!(heartbeat_doorbell_event_id_v1(), 0);

        reset_client_state_v1();
        release_test_v1_doorbell_create_pause_before_publish();
    }

    #[test]
    fn pop_matching_client_response_v1_drains_stale_head_before_current_response() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();
        reset_resp_doorbell_event_id_v1();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        let mut stale = NetSockRpcMsg::new(NetSockOpcode::Send);
        stale.req_id = 1;
        stale.trace_id = 7;
        stale.sock_id = 3;
        push_ring_msg_v1(
            base,
            layout,
            &stale,
            &doorbell_cache,
            &doorbell_gov,
            &log_count,
            "resp",
        )
        .expect("push stale response");

        let mut current = stale;
        current.trace_id = 9;
        current.errno = 0;
        push_ring_msg_v1(
            base,
            layout,
            &current,
            &doorbell_cache,
            &doorbell_gov,
            &log_count,
            "resp",
        )
        .expect("push current response");

        assert!(set_test_eventtx_signals_total(1, 2));
        *RESP_DOORBELL_CAP_V1.lock() = Some(Capability {
            res_id: 1,
            rights: 1,
            mac: 1,
        });
        RESP_DOORBELL_EVENT_ID_V1.store(1, Ordering::Release);
        RESP_DOORBELL_LAST_TOTAL_V1.store(1, Ordering::Release);
        set_client_v1_pending_trace_id(9);
        let mut out = NetSockRpcMsg::default();
        assert!(
            pop_matching_client_response_v1_with_cleanup(
                PopMatchingClientResponseV1Input {
                    base_uva: base,
                    layout,
                    expected_req_id: 1,
                    expected_trace_id: 9,
                    sock_id: 3,
                    context: "test_stale_then_current",
                    out: &mut out
                },
                || {}
            )
            .expect("drain stale and pop current")
        );
        assert_eq!(out.req_id, 1);
        assert_eq!(out.trace_id, 9);
        assert!(!peek_resp_doorbell_signals_v1().expect("buffer drained after current response"));

        set_client_v1_pending_trace_id(0);
        reset_resp_doorbell_event_id_v1();
        clear_client_pending_on_req_mismatch();
    }

    #[test]
    fn pop_matching_client_response_v1_waits_for_notification_before_consuming_visible_bytes() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();
        reset_resp_doorbell_event_id_v1();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        let mut current = NetSockRpcMsg::new(NetSockOpcode::Send);
        current.req_id = 7;
        current.trace_id = 0x55;
        current.sock_id = 3;
        current.errno = 0;
        push_ring_msg_v1(
            base,
            layout,
            &current,
            &doorbell_cache,
            &doorbell_gov,
            &log_count,
            "resp",
        )
        .expect("push current response");

        assert!(set_test_eventtx_signals_total(1, 1));
        *RESP_DOORBELL_CAP_V1.lock() = Some(Capability {
            res_id: 1,
            rights: 1,
            mac: 1,
        });
        RESP_DOORBELL_EVENT_ID_V1.store(1, Ordering::Release);
        RESP_DOORBELL_LAST_TOTAL_V1.store(1, Ordering::Release);
        set_client_v1_pending_trace_id(0x55);

        let mut out = NetSockRpcMsg::default();
        assert!(
            !pop_matching_client_response_v1_with_cleanup(
                PopMatchingClientResponseV1Input {
                    base_uva: base,
                    layout,
                    expected_req_id: 7,
                    expected_trace_id: 0x55,
                    sock_id: 3,
                    context: "test_visible_without_signal",
                    out: &mut out
                },
                || {}
            )
            .expect("visible response waits for a fresh notification")
        );
        let hdr = unsafe { &*(base as *const NetSockRingHeaderV1) };
        assert_eq!(hdr.head.load(Ordering::Acquire), 0);
        assert!(set_test_eventtx_signals_total(1, 2));
        assert!(
            pop_matching_client_response_v1_with_cleanup(
                PopMatchingClientResponseV1Input {
                    base_uva: base,
                    layout,
                    expected_req_id: 7,
                    expected_trace_id: 0x55,
                    sock_id: 3,
                    context: "test_notified_after_visible",
                    out: &mut out,
                },
                || {},
            )
            .unwrap()
        );
        assert_eq!(out.req_id, 7);
        assert_eq!(out.trace_id, 0x55);
        assert!(!peek_resp_doorbell_signals_v1().expect("no synthetic signal consumed"));

        set_client_v1_pending_trace_id(0);
        reset_resp_doorbell_event_id_v1();
        clear_client_pending_on_req_mismatch();
    }

    #[test]
    fn pop_matching_client_response_v1_rejects_visible_response_when_doorbell_query_fails() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();
        reset_resp_doorbell_event_id_v1();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        let mut current = NetSockRpcMsg::new(NetSockOpcode::Recv);
        current.req_id = 8;
        current.trace_id = 0x56;
        current.sock_id = 4;
        current.errno = -11;
        push_ring_msg_v1(
            base,
            layout,
            &current,
            &doorbell_cache,
            &doorbell_gov,
            &log_count,
            "resp",
        )
        .expect("push current response");

        *RESP_DOORBELL_CAP_V1.lock() = Some(Capability {
            res_id: 1,
            rights: 1,
            mac: 1,
        });
        RESP_DOORBELL_EVENT_ID_V1.store(1, Ordering::Release);
        RESP_DOORBELL_LAST_TOTAL_V1.store(1, Ordering::Release);
        set_test_eventtx_query_fail_once(1);
        set_client_v1_pending_trace_id(0x56);

        let mut out = NetSockRpcMsg::default();
        let mut cleaned = false;
        assert_eq!(
            pop_matching_client_response_v1_with_cleanup(
                PopMatchingClientResponseV1Input {
                    base_uva: base,
                    layout,
                    expected_req_id: 8,
                    expected_trace_id: 0x56,
                    sock_id: 4,
                    context: "test_visible_with_failed_signal_query",
                    out: &mut out
                },
                || cleaned = true
            ),
            Err(Error::IOError)
        );
        assert!(cleaned);
        assert_eq!(out.req_id, 0);
        let hdr = unsafe { &*(base as *const NetSockRingHeaderV1) };
        assert_eq!(hdr.head.load(Ordering::Acquire), 0);
        assert_eq!(hdr.tail.load(Ordering::Acquire), 1);

        set_client_v1_pending_trace_id(0);
        reset_resp_doorbell_event_id_v1();
        clear_client_pending_on_req_mismatch();
    }

    #[test]
    fn diag_queue_health_pending_can_be_drained_before_udp_send_retry() {
        let _guard = V1_SEND_STALL_TEST_LOCK.lock();
        clear_client_pending_on_req_mismatch();
        reset_resp_doorbell_event_id_v1();

        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        let mut resp = NetSockRpcMsg::new(NetSockOpcode::DiagQueueHealth);
        resp.req_id = 0x40;
        resp.trace_id = 0x77;
        resp.errno = 0;
        push_ring_msg_v1(
            base,
            layout,
            &resp,
            &doorbell_cache,
            &doorbell_gov,
            &log_count,
            "resp",
        )
        .expect("push diag queue health response");

        assert!(set_test_eventtx_signals_total(1, 2));
        *RESP_DOORBELL_CAP_V1.lock() = Some(Capability {
            res_id: 1,
            rights: 1,
            mac: 1,
        });
        RESP_DOORBELL_EVENT_ID_V1.store(1, Ordering::Release);
        RESP_DOORBELL_LAST_TOTAL_V1.store(1, Ordering::Release);
        set_client_v1_pending_trace_id(0x77);
        let mut pending = CLIENT_V1_PENDING.lock();
        *pending = Some(ClientPending::DiagQueueHealth { req_id: 0x40 });

        assert!(
            try_drain_diag_queue_health_pending_locked(
                &mut pending,
                base,
                layout,
                "test_diag_queue_health_pending"
            )
            .expect("diag queue health response drains")
        );
        assert!(pending.is_none());
        drop(pending);

        assert!(CLIENT_V1_PENDING.lock().is_none());
        assert!(!peek_resp_doorbell_signals_v1().expect("buffer drained"));

        set_client_v1_pending_trace_id(0);
        reset_resp_doorbell_event_id_v1();
        clear_client_pending_on_req_mismatch();
    }
}

pub fn udp_send_v6_v1(sock_id: u32, dst_ip: [u8; 16], dst_port: u16, payload: &[u8]) -> Result<()> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = loop {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Send6);
                let trace_id = req.trace_id;
                req.sock_id = sock_id;
                let max_payload = NET_SOCK_MAX_PAYLOAD.saturating_sub(18);
                let len = payload.len().min(max_payload);
                req.payload_len = (len + 18) as u16;
                req.payload[..16].copy_from_slice(&dst_ip);
                let port = dst_port.to_be_bytes();
                req.payload[16] = port[0];
                req.payload[17] = port[1];
                req.payload[18..18 + len].copy_from_slice(&payload[..len]);
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                remember_v1_send6_request_meta(req_id, sock_id, dst_ip, dst_port, payload);
                *pending = Some(ClientPending::Send6 { req_id, sock_id });
                set_client_v1_pending_trace_id(trace_id);
                break req_id;
            }
            Some(ClientPending::Send6 {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                if v1_send6_request_matches(req_id, sock_id, dst_ip, dst_port, payload) {
                    break req_id;
                }
                let pending_trace_id = client_v1_pending_trace_id();
                let mut prior_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: req_id,
                        expected_trace_id: pending_trace_id,
                        sock_id,
                        context: "send6_prior_resp",
                        out: &mut prior_resp,
                    },
                    || clear_v1_send_mismatch_state_locked(&mut pending),
                )? {
                    complete_v1_send_locked(&mut pending);
                    errno_to_error(prior_resp.errno)?;
                    continue;
                }
                if v1_send_stalled(req_id, sock_id) {
                    return fail_closed_v1_send_stall_locked(&mut pending);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::Recv {
                req_id: recv_req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                let recv_trace_id = client_v1_pending_trace_id();
                let mut recv_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: recv_req_id,
                        expected_trace_id: recv_trace_id,
                        sock_id,
                        context: "send6_wait_recv",
                        out: &mut recv_resp,
                    },
                    || clear_v1_recv_mismatch_state_locked(&mut pending),
                )? {
                    preserve_v1_recv_response_for_later(
                        StashedRecvKind::Recv,
                        recv_req_id,
                        sock_id,
                        &recv_resp,
                    )?;
                    return Err(Error::WouldBlock);
                }
                if v1_recv_stall_blocked_by_stashed_response(
                    StashedRecvKind::Recv,
                    recv_req_id,
                    sock_id,
                )? {
                    return Err(Error::WouldBlock);
                }
                if v1_recv_stalled(recv_req_id, sock_id) {
                    return recover_v1_recv_stall_locked(&mut pending);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::Recv6 {
                req_id: recv_req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                let recv_trace_id = client_v1_pending_trace_id();
                let mut recv_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: recv_req_id,
                        expected_trace_id: recv_trace_id,
                        sock_id,
                        context: "send6_wait_recv6",
                        out: &mut recv_resp,
                    },
                    || clear_v1_recv_mismatch_state_locked(&mut pending),
                )? {
                    preserve_v1_recv_response_for_later(
                        StashedRecvKind::Recv6,
                        recv_req_id,
                        sock_id,
                        &recv_resp,
                    )?;
                    return Err(Error::WouldBlock);
                }
                if v1_recv_stall_blocked_by_stashed_response(
                    StashedRecvKind::Recv6,
                    recv_req_id,
                    sock_id,
                )? {
                    return Err(Error::WouldBlock);
                }
                if v1_recv_stalled(recv_req_id, sock_id) {
                    return recover_v1_recv_stall_locked(&mut pending);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::DiagQueueHealth { .. }) => {
                if try_drain_diag_queue_health_pending_locked(
                    &mut pending,
                    resp_base,
                    layout,
                    "send6_wait_diag_queue_health",
                )? {
                    continue;
                }
                return Err(Error::WouldBlock);
            }
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1_with_cleanup(
        PopMatchingClientResponseV1Input {
            base_uva: resp_base,
            layout,
            expected_req_id: req_id,
            expected_trace_id: trace_id,
            sock_id,
            context: "send6_resp",
            out: &mut resp,
        },
        clear_v1_send_mismatch_state,
    )? {
        complete_v1_send();
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    if v1_send_stalled(req_id, sock_id) {
        // send6 も応答 lane stall は fail-closed とし、同一呼び出しで再発行しない。
        return fail_closed_v1_send_stall();
    }
    Err(Error::WouldBlock)
}

pub fn udp_recv_v1(
    sock_id: u32,
    buf: &mut [u8],
    out_src_ip: &mut [u8; 4],
    out_src_port: &mut u16,
) -> Result<usize> {
    static RECV_V1_LOG: AtomicU32 = AtomicU32::new(0);
    let log_ticket = RECV_V1_LOG.fetch_add(1, Ordering::Relaxed) + 1;
    // Keep recv-path diagnostics sparse by default; verbose traces can dominate single-core
    // scheduling windows during bootstrap and hide shell progress.
    let log_hit = log_ticket <= 2 || (log_ticket & 0x0fff) == 0;
    let pid = if log_hit {
        crate::sys_getpid().unwrap_or(0)
    } else {
        0
    };
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);
    if log_hit {
        serial_println!(
            "[NET][sock] v1 recv enter pid={} slot={} sock_id={}",
            pid,
            slot,
            sock_id
        );
    }

    let req_id = loop {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Recv);
                let trace_id = req.trace_id;
                req.sock_id = sock_id;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::Recv { req_id, sock_id });
                set_client_v1_pending_trace_id(trace_id);
                if log_hit {
                    serial_println!(
                        "[NET][sock] v1 recv pushed pid={} slot={} req_id={}",
                        pid,
                        slot,
                        req_id
                    );
                }
                break req_id;
            }
            Some(ClientPending::Recv {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => break req_id,
            Some(ClientPending::Send {
                req_id: send_req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                // TX 完了待ちで recv が詰まらないよう、recv 側で send 応答を回収する。
                let send_trace_id = client_v1_pending_trace_id();
                let mut send_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: send_req_id,
                        expected_trace_id: send_trace_id,
                        sock_id,
                        context: "recv_wait_send",
                        out: &mut send_resp,
                    },
                    || clear_v1_send_mismatch_state_locked(&mut pending),
                )? {
                    complete_v1_send_locked(&mut pending);
                    errno_to_error(send_resp.errno)?;
                    continue;
                }
                if v1_send_stalled(send_req_id, sock_id) {
                    clear_v1_send_mismatch_state_locked(&mut pending);
                    return Err(Error::IOError);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::Send6 {
                req_id: send_req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                // IPv6 send 完了も同様に回収する。
                let send_trace_id = client_v1_pending_trace_id();
                let mut send_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: send_req_id,
                        expected_trace_id: send_trace_id,
                        sock_id,
                        context: "recv_wait_send6",
                        out: &mut send_resp,
                    },
                    || clear_v1_send_mismatch_state_locked(&mut pending),
                )? {
                    complete_v1_send_locked(&mut pending);
                    errno_to_error(send_resp.errno)?;
                    continue;
                }
                if v1_send_stalled(send_req_id, sock_id) {
                    clear_v1_send_mismatch_state_locked(&mut pending);
                    return Err(Error::IOError);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::DiagQueueHealth { .. }) => {
                if try_drain_diag_queue_health_pending_locked(
                    &mut pending,
                    resp_base,
                    layout,
                    "recv_wait_diag_queue_health",
                )? {
                    continue;
                }
                return Err(Error::WouldBlock);
            }
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if take_client_v1_recv_response(StashedRecvKind::Recv, req_id, sock_id, &mut resp)? {
        if log_hit {
            serial_println!(
                "[NET][sock] v1 recv stashed pid={} slot={} req_id={} errno={}",
                pid,
                slot,
                resp.req_id,
                resp.errno
            );
        }
        complete_v1_recv();
        errno_to_error(resp.errno)?;
        let len = (resp.payload_len as usize).min(NET_SOCK_MAX_PAYLOAD);
        let out_len = len.min(buf.len());
        buf[..out_len].copy_from_slice(&resp.payload[..out_len]);
        *out_src_ip = resp.src_ip;
        *out_src_port = resp.src_port;
        return Ok(out_len);
    }
    if pop_matching_client_response_v1_with_cleanup(
        PopMatchingClientResponseV1Input {
            base_uva: resp_base,
            layout,
            expected_req_id: req_id,
            expected_trace_id: trace_id,
            sock_id,
            context: "recv_resp",
            out: &mut resp,
        },
        clear_v1_recv_mismatch_state,
    )? {
        if log_hit {
            serial_println!(
                "[NET][sock] v1 recv resp pid={} slot={} req_id={} errno={}",
                pid,
                slot,
                resp.req_id,
                resp.errno
            );
        }
        complete_v1_recv();
        errno_to_error(resp.errno)?;
        let len = (resp.payload_len as usize).min(NET_SOCK_MAX_PAYLOAD);
        let out_len = len.min(buf.len());
        buf[..out_len].copy_from_slice(&resp.payload[..out_len]);
        *out_src_ip = resp.src_ip;
        *out_src_port = resp.src_port;
        return Ok(out_len);
    }
    if log_hit {
        serial_println!(
            "[NET][sock] v1 recv noresp pid={} slot={} req_id={}",
            pid,
            slot,
            req_id
        );
    }
    if v1_recv_stalled(req_id, sock_id) {
        clear_v1_recv_mismatch_state();
        return Err(Error::IOError);
    }
    Err(Error::WouldBlock)
}

pub fn udp_recv_v6_v1(
    sock_id: u32,
    buf: &mut [u8],
    out_src_ip: &mut [u8; 16],
    out_src_port: &mut u16,
) -> Result<usize> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = loop {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Recv6);
                let trace_id = req.trace_id;
                req.sock_id = sock_id;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::Recv6 { req_id, sock_id });
                set_client_v1_pending_trace_id(trace_id);
                break req_id;
            }
            Some(ClientPending::Recv6 {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => break req_id,
            Some(ClientPending::Send {
                req_id: send_req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                let send_trace_id = client_v1_pending_trace_id();
                let mut send_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: send_req_id,
                        expected_trace_id: send_trace_id,
                        sock_id,
                        context: "recv6_wait_send",
                        out: &mut send_resp,
                    },
                    || clear_v1_send_mismatch_state_locked(&mut pending),
                )? {
                    complete_v1_send_locked(&mut pending);
                    errno_to_error(send_resp.errno)?;
                    continue;
                }
                if v1_send_stalled(send_req_id, sock_id) {
                    clear_v1_send_mismatch_state_locked(&mut pending);
                    return Err(Error::IOError);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::Send6 {
                req_id: send_req_id,
                sock_id: sid,
            }) if sid == sock_id => {
                let send_trace_id = client_v1_pending_trace_id();
                let mut send_resp = NetSockRpcMsg::default();
                if pop_matching_client_response_v1_with_cleanup(
                    PopMatchingClientResponseV1Input {
                        base_uva: resp_base,
                        layout,
                        expected_req_id: send_req_id,
                        expected_trace_id: send_trace_id,
                        sock_id,
                        context: "recv6_wait_send6",
                        out: &mut send_resp,
                    },
                    || clear_v1_send_mismatch_state_locked(&mut pending),
                )? {
                    complete_v1_send_locked(&mut pending);
                    errno_to_error(send_resp.errno)?;
                    continue;
                }
                if v1_send_stalled(send_req_id, sock_id) {
                    clear_v1_send_mismatch_state_locked(&mut pending);
                    return Err(Error::IOError);
                }
                return Err(Error::WouldBlock);
            }
            Some(ClientPending::DiagQueueHealth { .. }) => {
                if try_drain_diag_queue_health_pending_locked(
                    &mut pending,
                    resp_base,
                    layout,
                    "recv6_wait_diag_queue_health",
                )? {
                    continue;
                }
                return Err(Error::WouldBlock);
            }
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if take_client_v1_recv_response(StashedRecvKind::Recv6, req_id, sock_id, &mut resp)? {
        complete_v1_recv();
        errno_to_error(resp.errno)?;
        if resp.payload_len as usize >= 18 {
            out_src_ip.copy_from_slice(&resp.payload[..16]);
            *out_src_port = u16::from_be_bytes([resp.payload[16], resp.payload[17]]);
            let data_len = (resp.payload_len as usize).saturating_sub(18);
            let out_len = data_len.min(buf.len());
            buf[..out_len].copy_from_slice(&resp.payload[18..18 + out_len]);
            return Ok(out_len);
        }
        return Err(Error::IOError);
    }
    if pop_matching_client_response_v1_with_cleanup(
        PopMatchingClientResponseV1Input {
            base_uva: resp_base,
            layout,
            expected_req_id: req_id,
            expected_trace_id: trace_id,
            sock_id,
            context: "recv6_resp",
            out: &mut resp,
        },
        clear_v1_recv_mismatch_state,
    )? {
        complete_v1_recv();
        errno_to_error(resp.errno)?;
        if resp.payload_len as usize >= 18 {
            out_src_ip.copy_from_slice(&resp.payload[..16]);
            *out_src_port = u16::from_be_bytes([resp.payload[16], resp.payload[17]]);
            let data_len = (resp.payload_len as usize).saturating_sub(18);
            let out_len = data_len.min(buf.len());
            buf[..out_len].copy_from_slice(&resp.payload[18..18 + out_len]);
            return Ok(out_len);
        }
        return Err(Error::IOError);
    }
    if v1_recv_stalled(req_id, sock_id) {
        clear_v1_recv_mismatch_state();
        return Err(Error::IOError);
    }
    Err(Error::WouldBlock)
}

pub fn net_cfg_get_v1() -> Result<NetCfgV1> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let req = NetSockRpcMsg::new(NetSockOpcode::NetCfgGet);
                let trace_id = req.trace_id;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::NetCfgGet { req_id });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::NetCfgGet { req_id }) => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        0,
        "net_cfg_get_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        let want = size_of::<NetCfgV1>();
        if resp.payload_len as usize >= want {
            let mut cfg = NetCfgV1::default();
            unsafe {
                core::ptr::copy_nonoverlapping(
                    resp.payload.as_ptr(),
                    &mut cfg as *mut NetCfgV1 as *mut u8,
                    want,
                );
            }
            return Ok(cfg);
        }
        return Err(Error::IOError);
    }
    Err(Error::WouldBlock)
}

pub fn net_cfg_get_v2_v1() -> Result<NetCfgV2> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let req = NetSockRpcMsg::new(NetSockOpcode::NetCfgGetV2);
                let trace_id = req.trace_id;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::NetCfgGetV2 { req_id });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::NetCfgGetV2 { req_id }) => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        0,
        "net_cfg_get_v2_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        let want = size_of::<NetCfgV2>();
        if resp.payload_len as usize >= want {
            let mut cfg = NetCfgV2::default();
            unsafe {
                core::ptr::copy_nonoverlapping(
                    resp.payload.as_ptr(),
                    &mut cfg as *mut NetCfgV2 as *mut u8,
                    want,
                );
            }
            return Ok(cfg);
        }
        return Err(Error::IOError);
    }
    Err(Error::WouldBlock)
}

fn abandon_turn(pending: &mut Option<ClientPending>, owner: abi::net::resident::Request) -> bool {
    if matches!(*pending, Some(ClientPending::ResidentTurn { request, .. }) if request == owner) {
        *pending = None;
        true
    } else {
        false
    }
}

/// Release just this observer's wait when its terminal closes. Never
/// retransmit a request whose outcome is unknown. The usual req/trace
/// matching logic discards a late reply before the next one.
pub fn abandon_resident_turn_v1(owner: abi::net::resident::Request) {
    let mut pending = CLIENT_V1_PENDING.lock();
    if abandon_turn(&mut pending, owner) {
        set_client_v1_pending_trace_id(0);
    }
}

#[test]
fn terminal_close_can_only_cancel_its_own_observation() {
    use abi::net::resident::{Phase, Request};
    let owner = Request {
        generation: 2,
        phase: Phase::After,
        job: 51,
        source: 2354,
        listener: 2353,
        storage_seq: 7,
        nonce: *b"0123456789abcdef",
    };
    let original = Some(ClientPending::ResidentTurn {
        request: owner,
        req_id: 19,
    });
    let mut pending = original;
    for other in [
        Request { job: 52, ..owner },
        Request {
            phase: Phase::Before,
            ..owner
        },
        Request {
            storage_seq: 9,
            ..owner
        },
    ] {
        assert!(!abandon_turn(&mut pending, other));
        assert_eq!(pending, original);
    }
    assert!(abandon_turn(&mut pending, owner));
    assert!(pending.is_none());
    assert!(!abandon_turn(&mut pending, owner));
    pending = Some(ClientPending::Bind {
        req_id: 27,
        port: 49152,
    });
    let unrelated = pending;
    assert!(!abandon_turn(&mut pending, owner));
    assert_eq!(pending, unrelated);
}

/// Single-flight on DisplayOS's existing control ring. The pending
/// transaction remembers all its inputs. Polling cannot publish it twice.
pub fn poll_resident_turn_v1(
    request: abi::net::resident::Request,
) -> Result<abi::net::resident::Receipt> {
    use abi::net::resident::{OPCODE, Receipt};
    if !request.valid() {
        return Err(Error::InvalidArgument);
    }
    ensure_client_ready_v1_or_pending_ioerror()?;
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    if slot != abi::net::NET_XCHAN_V1_SLOT_NETWORK {
        return Err(Error::InvalidArgument);
    }
    let layout = layout_v1();
    let req_id = {
        let Some(mut pending) = CLIENT_V1_PENDING.try_lock() else {
            return Err(Error::WouldBlock);
        };
        match *pending {
            None => {
                let data = request.encode();
                let mut req = NetSockRpcMsg {
                    opcode: OPCODE,
                    req_id: next_local_req_id(),
                    trace_id: next_local_trace_id(),
                    payload_len: data.len() as u16,
                    ..NetSockRpcMsg::default()
                };
                req.payload[..data.len()].copy_from_slice(&data);
                let req_id = push_client_request_v1(req_base_uva_v1(slot), layout, &req)?;
                *pending = Some(ClientPending::ResidentTurn { req_id, request });
                set_client_v1_pending_trace_id(req.trace_id);
                req_id
            }
            Some(ClientPending::ResidentTurn {
                req_id,
                request: prior,
            }) if prior == request => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();
    let mut response = NetSockRpcMsg::default();
    if !pop_matching_client_response_v1(
        resp_base_uva_v1(slot),
        layout,
        req_id,
        trace_id,
        0,
        "resident_turn",
        &mut response,
    )? {
        return Err(Error::WouldBlock);
    }
    clear_client_v1_pending();
    // A refusal is terminal even if it is encoded as EAGAIN. Only the
    // transport's pending state above can ask the caller to poll again.
    if response.opcode != OPCODE
        || response.sock_id != 0
        || response.errno != 0
        || response.payload_len as usize != Receipt::SIZE
    {
        return Err(Error::IOError);
    }
    Receipt::decode(&response.payload[..Receipt::SIZE])
        .filter(|r| {
            r.request == request
                && r.rpc == req_id
                && r.trace == trace_id
                && r.pid == libos_common::spawn_policy::NETWORKOS_PID
        })
        .ok_or(Error::IOError)
}

pub fn net_queue_health_v1() -> Result<NetQueueHealthV1> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let req = NetSockRpcMsg::new(NetSockOpcode::DiagQueueHealth);
                let trace_id = req.trace_id;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::DiagQueueHealth { req_id });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::DiagQueueHealth { req_id }) => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        0,
        "diag_queue_health_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        let want = size_of::<NetQueueHealthV1>();
        if resp.payload_len as usize >= want {
            let mut out = NetQueueHealthV1::default();
            unsafe {
                core::ptr::copy_nonoverlapping(
                    resp.payload.as_ptr(),
                    &mut out as *mut NetQueueHealthV1 as *mut u8,
                    want,
                );
            }
            return Ok(out);
        }
        return Err(Error::IOError);
    }
    Err(Error::WouldBlock)
}

pub fn network_backpressure_probe_enqueue_bind_v1(local_port: u16) -> Result<u64> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    {
        let pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        if pending.is_some() {
            return Err(Error::WouldBlock);
        }
    }
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let mut req = NetSockRpcMsg::new(NetSockOpcode::Bind);
    req.local_port = local_port;
    push_client_request_v1(req_base, layout, &req)
}

pub fn net_cfg_set_dns_override_v1(ip: [u8; 4], port: u16) -> Result<()> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::NetCfgSetDnsOverride);
                let trace_id = req.trace_id;
                let override_cfg = NetDnsOverrideV1 {
                    ip,
                    port,
                    reserved0: 0,
                };
                let len = size_of::<NetDnsOverrideV1>();
                if len > NET_SOCK_MAX_PAYLOAD {
                    return Err(Error::InvalidArgument);
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        &override_cfg as *const NetDnsOverrideV1 as *const u8,
                        req.payload.as_mut_ptr(),
                        len,
                    );
                }
                req.payload_len = len as u16;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::NetCfgSetDnsOverride { req_id, ip, port });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::NetCfgSetDnsOverride {
                req_id,
                ip: p,
                port: prt,
            }) if p == ip && prt == port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        0,
        "dns_override_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn dhcp_start_v1() -> Result<()> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let req = NetSockRpcMsg::new(NetSockOpcode::DhcpStart);
                let trace_id = req.trace_id;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::DhcpStart { req_id });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::DhcpStart { req_id }) => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        0,
        "dhcp_start_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn dns_resolve_v1(name: &str, out_ip: &mut [u8; 4], out_ttl: &mut u32) -> Result<()> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    if name.is_empty() || name.len() > NET_SOCK_MAX_PAYLOAD {
        return Err(Error::InvalidArgument);
    }
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);
    let name_hash = hash_name(name);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::DnsResolve);
                let trace_id = req.trace_id;
                let bytes = name.as_bytes();
                req.payload_len = bytes.len() as u16;
                req.payload[..bytes.len()].copy_from_slice(bytes);
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::DnsResolve { req_id, name_hash });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::DnsResolve {
                req_id,
                name_hash: h,
            }) if h == name_hash => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        0,
        "dns_resolve_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        *out_ip = resp.src_ip;
        if resp.payload_len as usize >= 4 {
            let ttl = u32::from_le_bytes([
                resp.payload[0],
                resp.payload[1],
                resp.payload[2],
                resp.payload[3],
            ]);
            *out_ttl = ttl;
        } else {
            *out_ttl = 0;
        }
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn dns_resolve_v6_v1(name: &str, out_ip: &mut [u8; 16], out_ttl: &mut u32) -> Result<()> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    if name.is_empty() || name.len() > NET_SOCK_MAX_PAYLOAD {
        return Err(Error::InvalidArgument);
    }
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);
    let name_hash = hash_name(name);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::DnsResolve6);
                let trace_id = req.trace_id;
                let bytes = name.as_bytes();
                req.payload_len = bytes.len() as u16;
                req.payload[..bytes.len()].copy_from_slice(bytes);
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::DnsResolve6 { req_id, name_hash });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::DnsResolve6 {
                req_id,
                name_hash: h,
            }) if h == name_hash => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        0,
        "dns_resolve6_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        if resp.payload_len as usize >= 20 {
            out_ip.copy_from_slice(&resp.payload[..16]);
            let ttl = u32::from_le_bytes([
                resp.payload[16],
                resp.payload[17],
                resp.payload[18],
                resp.payload[19],
            ]);
            *out_ttl = ttl;
            return Ok(());
        }
        Err(Error::IOError)
    } else {
        Err(Error::WouldBlock)
    }
}

pub fn tcp_open_v1(dst_ip: [u8; 4], dst_port: u16) -> Result<u32> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpOpen);
                let trace_id = req.trace_id;
                req.dst_ip = dst_ip;
                req.dst_port = dst_port;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::TcpOpen {
                    req_id,
                    dst_ip,
                    dst_port,
                });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::TcpOpen {
                req_id,
                dst_ip: ip,
                dst_port: port,
            }) if ip == dst_ip && port == dst_port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        0,
        "tcp_open_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        return Ok(resp.sock_id);
    }
    Err(Error::WouldBlock)
}

pub fn tcp_open_v6_v1(dst_ip: [u8; 16], dst_port: u16) -> Result<u32> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpOpen6);
                let trace_id = req.trace_id;
                req.dst_port = dst_port;
                req.payload_len = 18;
                req.payload[..16].copy_from_slice(&dst_ip);
                let port = dst_port.to_be_bytes();
                req.payload[16] = port[0];
                req.payload[17] = port[1];
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::TcpOpen6 {
                    req_id,
                    dst_ip,
                    dst_port,
                });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::TcpOpen6 {
                req_id,
                dst_ip: ip,
                dst_port: port,
            }) if ip == dst_ip && port == dst_port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        0,
        "tcp_open6_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        return Ok(resp.sock_id);
    }
    Err(Error::WouldBlock)
}

pub fn tcp_send_v1(sock_id: u32, payload: &[u8]) -> Result<()> {
    tcp_send_some_v1(sock_id, payload).map(|_| ())
}

pub fn tcp_send_some_v1(sock_id: u32, payload: &[u8]) -> Result<usize> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpSend);
                let trace_id = req.trace_id;
                req.sock_id = sock_id;
                let len = payload.len().min(NET_SOCK_MAX_PAYLOAD);
                req.payload_len = len as u16;
                req.payload[..len].copy_from_slice(&payload[..len]);
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::TcpSend { req_id, sock_id });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::TcpSend {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        sock_id,
        "tcp_send_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        return Ok(usize::from(resp.payload_len));
    }
    Err(Error::WouldBlock)
}

pub fn tcp_recv_v1(sock_id: u32, buf: &mut [u8]) -> Result<usize> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpRecv);
                let trace_id = req.trace_id;
                req.sock_id = sock_id;
                let req_id = push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::TcpRecv { req_id, sock_id });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::TcpRecv {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        sock_id,
        "tcp_recv_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        let len = (resp.payload_len as usize).min(NET_SOCK_MAX_PAYLOAD);
        let out_len = len.min(buf.len());
        buf[..out_len].copy_from_slice(&resp.payload[..out_len]);
        return Ok(out_len);
    }
    Err(Error::WouldBlock)
}

#[cfg(test)]
pub(super) fn with_closed_client_pending_for_test(
    pending: ClientPending,
    check: impl FnOnce() -> Result<()>,
) -> Result<()> {
    struct PreviousClientState {
        ready: bool,
        pending: Option<ClientPending>,
    }
    impl Drop for PreviousClientState {
        fn drop(&mut self) {
            *CLIENT_V1_PENDING.lock() = self.pending.take();
            CLIENT_V1_INIT_DONE.store(self.ready, Ordering::Release);
        }
    }

    let _guard = super::V1_CLIENT_TEST_LOCK.lock();
    let _previous = PreviousClientState {
        ready: CLIENT_V1_INIT_DONE.swap(false, Ordering::AcqRel),
        pending: CLIENT_V1_PENDING.lock().replace(pending),
    };
    check()
}
