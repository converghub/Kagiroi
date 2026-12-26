//! Experimental Wayland clients over shared-page rings
//! (`abi::spawn::WAYLAND_SESSION_FLAG_CHANNEL_V1`).
//!
//! DisplayOS allocates one channel (two rings and one pool page), maps it in
//! its own window, formats the rings and hands the pages to OrchestratorOS
//! with the spawn request; the creator maps them into the child before it
//! runs. The client is then served from the rings: no AF_UNIX descriptor,
//! accept4, recvmsg, sendmsg or SCM_RIGHTS exists for it. The rings are
//! polled every runtime pass, as the AF_UNIX clients are, so no doorbell is
//! needed yet.

use alloc::vec::Vec;
use core::num::NonZeroU32;
use libos_common::ipc::shared_channel::{
    DoorbellV1, SharedChannelV1, WAYLAND_CHANNEL_PAGES_V1, WAYLAND_CHANNEL_POOL_PAGE_V1,
    WAYLAND_CHANNEL_RECORD_POOL_V1, WAYLAND_CHANNEL_RING_BYTES_V1,
};
use libos_common::ipc::shared_ring::SharedRingCapRecordV1;

#[path = "channel_introduction.rs"]
mod channel_introduction;
use channel_introduction::Introductions;

/// The descriptor value a channel client carries in `WaylandClient::fd`.
pub(crate) const CHANNEL_CLIENT_FD: i32 = -2;

#[cfg(target_arch = "aarch64")]
const WINDOW_UVA: usize = 0x0000_0003_3100_0000;
#[cfg(not(target_arch = "aarch64"))]
const WINDOW_UVA: usize = 0x0000_6FFF_7100_0000;
const SLOT_COUNT: usize = 8;
const SLOT_BYTES: usize = 8 * 4096;
const PAGE: usize = 4096;

/// The rings are polled; ringing is a no-op until doorbells are wired.
pub(crate) struct PollDoorbell;

impl DoorbellV1 for PollDoorbell {
    fn ring(&self) -> libos_common::Result<()> {
        Ok(())
    }
}

pub(crate) struct ClientChannelV1 {
    channel: SharedChannelV1<PollDoorbell>,
    pool_addr: usize,
    pending_pools: usize,
    slot: usize,
    /// The pages this service owns; revoked when the connection ends, which
    /// also ends the creator's delegation and the child's mapping.
    pages: [abi::capability::CapToken; WAYLAND_CHANNEL_PAGES_V1],
}

static SLOTS: spin::Mutex<[bool; SLOT_COUNT]> = spin::Mutex::new([false; SLOT_COUNT]);
static INTRODUCTIONS: spin::Mutex<Introductions<ClientChannelV1>> =
    spin::Mutex::new(Introductions::new());

impl ClientChannelV1 {
    /// Reads what the client sent. `Ok(0)` is end of stream; the pool records
    /// that came with the bytes are counted for the next `wl_shm.create_pool`.
    pub(crate) fn recv(&mut self, out: &mut [u8]) -> libos_common::Result<usize> {
        let mut records = [SharedRingCapRecordV1::default(); 4];
        let got = self.channel.recv(out, &mut records)?;
        for record in &records[..got.caps] {
            if record.kind == WAYLAND_CHANNEL_RECORD_POOL_V1 {
                self.pending_pools += 1;
            }
        }
        Ok(got.read)
    }

    pub(crate) fn send(&self, bytes: &[u8]) -> libos_common::Result<usize> {
        self.channel.send(bytes, &[])
    }

    /// The pool a `wl_shm.create_pool` names, when the client sent a pool
    /// record with it: this channel's pool page, already mapped here.
    pub(crate) fn take_pool(&mut self, size: usize) -> Option<(usize, usize)> {
        if self.pending_pools == 0 || size == 0 || size > PAGE {
            return None;
        }
        self.pending_pools -= 1;
        Some((self.pool_addr, size))
    }

    pub(crate) fn peer_gone(&self) -> bool {
        self.channel
            .readiness()
            .map(|ready| ready.peer_gone)
            .unwrap_or(true)
    }
}

impl Drop for ClientChannelV1 {
    fn drop(&mut self) {
        let _ = self.channel.shutdown();
        // Unmap this service's window first: the Kernel keeps a RAM page
        // while any mapping of it remains.
        let base = WINDOW_UVA + self.slot * SLOT_BYTES;
        let unmapped = unmap_window(base, WAYLAND_CHANNEL_PAGES_V1 * PAGE);
        // The child may not have released its mapping yet (its address space
        // ends a little after it closes the channel): pages that do not come
        // back now are retried every pass (`retry_retiring`).
        let mut retiring = Retiring {
            slot: self.slot,
            pages: self.pages,
            passes: 0,
        };
        for page in self.pages.iter_mut() {
            // The token now lives only in the retiring entry.
            unsafe { core::ptr::write_volatile(page, abi::capability::CapToken::default()) };
        }
        let kept = retiring.try_return();
        crate::serial_println!(
            "[WAYLAND][CHANNEL] closed slot={} unmapped={} returned={} kept={} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
            self.slot,
            unmapped,
            WAYLAND_CHANNEL_PAGES_V1 - kept,
            kept
        );
        if kept == 0 {
            SLOTS.lock()[self.slot] = false;
        } else {
            RETIRING.lock().push(retiring);
        }
    }
}

/// Pages of a closed channel that the Kernel has not taken back yet.
struct Retiring {
    slot: usize,
    pages: [abi::capability::CapToken; WAYLAND_CHANNEL_PAGES_V1],
    passes: u32,
}

const RETIRE_LOG_AFTER_PASSES: u32 = 4096;

impl Retiring {
    /// Revokes every page still held; returns how many are still kept. A
    /// page that comes back is mapped nowhere (not here, not in the child).
    fn try_return(&mut self) -> usize {
        let mut kept = 0usize;
        for page in self.pages.iter_mut() {
            let res_id = page.res_id;
            if res_id == 0 {
                continue;
            }
            if ioos::cap::revoke(page).is_ok() {
                unsafe { core::ptr::write_volatile(page, abi::capability::CapToken::default()) };
            } else {
                kept += 1;
            }
        }
        kept
    }
}

static RETIRING: spin::Mutex<Vec<Retiring>> = spin::Mutex::new(Vec::new());

/// Called every runtime pass: frees the slot of a closed channel once all its
/// pages came back. The slot stays unused while any page is kept.
pub(crate) fn retry_retiring() {
    let Some(mut retiring) = RETIRING.try_lock() else {
        return;
    };
    retiring.retain_mut(|entry| {
        entry.passes = entry.passes.saturating_add(1);
        let kept = entry.try_return();
        if kept == 0 {
            SLOTS.lock()[entry.slot] = false;
            crate::serial_println!(
                "[WAYLAND][CHANNEL] retired slot={} passes={} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                entry.slot,
                entry.passes
            );
            return false;
        }
        if entry.passes == RETIRE_LOG_AFTER_PASSES {
            crate::serial_println!(
                "[WAYLAND][CHANNEL] still_retiring slot={} kept={} passes={} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                entry.slot,
                kept,
                entry.passes
            );
        }
        true
    });
}

#[cfg(target_os = "none")]
fn unmap_window(base: usize, len: usize) -> isize {
    unsafe { kagiroi_rt::sys::raw_syscall3(abi::syscall::SYS_MUNMAP, base, len, 0) }
}

#[cfg(not(target_os = "none"))]
fn unmap_window(_base: usize, _len: usize) -> isize {
    -(abi::errno::ENOSYS)
}

pub(crate) fn note_spawn_response(trace: u64, now_ms: u64, peer: Option<NonZeroU32>) {
    INTRODUCTIONS.lock().complete(trace, now_ms, peer);
}

/// Only adopt pages whose exact spawn completed. Failed and expired launches
/// leave no client in the runtime; their pages retire on this task.
pub(crate) fn adopt_launched() -> Vec<(ClientChannelV1, NonZeroU32)> {
    let now_ms = crate::orchestrator::monotonic_ms();
    let completed = INTRODUCTIONS.lock().drain(now_ms);
    completed
        .into_iter()
        .filter_map(|(channel, peer)| peer.map(|peer| (channel, peer)))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaunchErrorV1 {
    NoSlot,
    Allocate(isize),
    Claim(isize),
    Map(isize),
    Format,
    Grant,
    Build,
    Enqueue,
}

/// Launches `image` (a KEX Linux app, hash-bound) with a Wayland channel.
#[cfg(target_os = "none")]
pub(crate) fn launch_with_channel(
    image: &'static [u8],
    digest: &[u8],
    source: &'static str,
) -> Result<(), LaunchErrorV1> {
    use abi::capability::{ClaimDispositionV1, ClaimReceiptV1};
    use abi::spawn::{
        EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind,
        WAYLAND_SESSION_FLAG_CHANNEL_V1,
    };
    let slot = {
        let mut slots = SLOTS.lock();
        let slot = slots.iter().position(|used| !used).ok_or(LaunchErrorV1::NoSlot)?;
        slots[slot] = true;
        slot
    };
    let release = |error| {
        SLOTS.lock()[slot] = false;
        error
    };
    let base = WINDOW_UVA + slot * SLOT_BYTES;
    let rights = abi::syscall::UnmappedRamModeV1::SharedData.rights();
    let mut caps = [abi::capability::CapToken::default(); WAYLAND_CHANNEL_PAGES_V1];
    for (index, cap) in caps.iter_mut().enumerate() {
        let allocated = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                1,
                abi::syscall::UnmappedRamModeV1::SharedData as usize,
                0,
            )
        };
        let resource = u32::try_from(allocated)
            .ok()
            .filter(|resource| *resource != 0)
            .ok_or_else(|| release(LaunchErrorV1::Allocate(allocated)))?;
        let mut receipt = ClaimReceiptV1::default();
        let status = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_CLAIM,
                resource as usize,
                rights as usize,
                &mut receipt as *mut ClaimReceiptV1 as usize,
            )
        };
        if status != 0
            || receipt.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
            || receipt.capability.res_id != resource
        {
            return Err(release(LaunchErrorV1::Claim(status)));
        }
        *cap = receipt.capability;
        let at = base + index * PAGE;
        let mapped = unsafe {
            kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                abi::syscall::SYS_EXO_PAGE_MAP,
                0,
                cap as *const _ as usize,
                at,
                3,
                0,
                0,
            ))
        };
        if mapped != 0 {
            return Err(release(LaunchErrorV1::Map(mapped)));
        }
        unsafe { core::ptr::write_bytes(at as *mut u8, 0, PAGE) };
    }
    let ring = WAYLAND_CHANNEL_RING_BYTES_V1;
    let channel = unsafe {
        SharedChannelV1::create(
            (base as *mut u8, ring),
            ((base + ring) as *mut u8, ring),
            PollDoorbell,
        )
    }
    .map_err(|_| release(LaunchErrorV1::Format))?;
    for cap in &caps {
        if let Err(error) = ioos::cap::grant(libos_common::spawn_policy::ORCHESTRATOROS_PID, cap) {
            let (res_id, rights) = (cap.res_id, cap.rights);
            crate::serial_println!(
                "[WAYLAND][CHANNEL] grant failed res=0x{:x} rights=0x{:x} error={:?} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                res_id,
                rights,
                error
            );
            return Err(release(LaunchErrorV1::Grant));
        }
    }
    let (first_res, first_rights) = (caps[0].res_id, caps[0].rights);
    crate::serial_println!(
        "[WAYLAND][CHANNEL] launch slot={} pages={} first_res=0x{:x} rights=0x{:x} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
        slot,
        caps.len(),
        first_res,
        first_rights
    );
    let mut request = libos_common::spawn_request::SpawnRequestBuilderV3::new();
    request
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::LIBOS)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(digest)
        .set_image(ImageKind::KEX, image)
        .set_wayland_session(None, None, WAYLAND_SESSION_FLAG_CHANNEL_V1);
    for cap in &caps {
        let (res_id, rights) = (cap.res_id, cap.rights);
        request.add_wayland_channel_page(res_id, rights);
    }
    let payload = request.build().map_err(|_| release(LaunchErrorV1::Build))?;
    // The creator holds the delegated pages but cannot claim them: their
    // tokens go in a typed binding queued just before the request.
    let client = ClientChannelV1 {
        channel,
        pool_addr: base + WAYLAND_CHANNEL_POOL_PAGE_V1 * PAGE,
        pending_pools: 0,
        slot,
        pages: caps,
    };
    if !crate::orchestrator::spawn::spawn_enqueue_payload_with_wayland_channel(
        payload,
        caps,
        source,
        move |trace, deadline| INTRODUCTIONS.lock().expect(trace, deadline, client),
    ) {
        return Err(LaunchErrorV1::Enqueue);
    }
    Ok(())
}

#[cfg(not(target_os = "none"))]
pub(crate) fn launch_with_channel(
    _image: &'static [u8],
    _digest: &[u8],
    _source: &'static str,
) -> Result<(), LaunchErrorV1> {
    Err(LaunchErrorV1::Map(-(abi::errno::ENOSYS)))
}
