//! A generation-private channel to StorageOS. One incarnation may offer one
//! range. An unknown outcome quarantines that range until the VM is reaped.
use super::file::{Page, ReadSource, WorkspaceDevice, WorkspaceVolume};
use abi::{
    errno::{EBUSY, EIO, ESTALE, ETIMEDOUT},
    linux_workspace::{self, WorkspaceIdentity},
    storage::workspace_pages as wire,
};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::*};

const BASE: usize = 0x0000_0003_2700_0000;
static CLAIMED: AtomicBool = AtomicBool::new(false);

struct Device {
    identity: WorkspaceIdentity,
    requests: spin::Mutex<()>,
    serial: AtomicU64,
    poisoned: AtomicBool,
    read_window_pages: usize,
    write_window_pages: usize,
    word_window: bool,
    request_doorbell: Option<abi::capability::CapToken>,
}

fn control() -> &'static wire::Control {
    // Only called after our own exclusive pages were mapped at this reserved UVA.
    unsafe { &*(BASE as *const wire::Control) }
}

fn ticks() -> u64 {
    let now: u64;
    unsafe { core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) now, options(nomem, nostack)) };
    now
}

fn deadline() -> u64 {
    let freq: u64;
    unsafe { core::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack)) };
    ticks().saturating_add(freq.saturating_mul(90))
}

impl Device {
    fn shared_window(&self, op: u32, bytes: usize) -> wire::SharedWindow<'static> {
        let start = BASE + wire::PAGE;
        // request() already checked this length against the local mapping.
        if self.word_window
            && matches!(
                op,
                wire::READ_PAGES | wire::READ_INPUT_PAGES | wire::WRITE_PAGES
            )
        {
            wire::SharedWindow::Words(unsafe {
                core::slice::from_raw_parts(start as *const AtomicU64, bytes / 8)
            })
        } else {
            wire::SharedWindow::Bytes(unsafe {
                core::slice::from_raw_parts(start as *const AtomicU8, bytes)
            })
        }
    }

    fn wait(&self, state: u32) -> Result<(), isize> {
        let end = deadline();
        let mut yield_to_ready = false;
        loop {
            if self.poisoned.load(Acquire) {
                return Err(-EIO);
            }
            match control().state.load(Acquire) {
                current if current == state => return Ok(()),
                wire::CLOSED => return Err(-EIO),
                _ if ticks() >= end => {
                    self.poisoned.store(true, Release);
                    return Err(-ETIMEDOUT);
                }
                _ => {
                    // A provider out of CPU budget cannot accept another direct
                    // handoff yet. Give a runnable task one turn, then recheck
                    // completion and retry the provider through the same loop.
                    let target = if yield_to_ready {
                        0
                    } else if state == wire::IDLE && self.serial.load(Relaxed) == 0 {
                        libos_common::spawn_policy::DISPLAYOS_PID as usize
                    } else {
                        libos_common::spawn_policy::STORAGEOS_PID as usize
                    };
                    let status = unsafe {
                        crate::arch::kagiroi_exo_syscall2(abi::syscall::SYS_EXO_YIELD_TO, target, 0)
                    };
                    yield_to_ready = target != 0 && status == -abi::errno::EAGAIN;
                }
            }
        }
    }

    fn request(
        &self,
        op: u32,
        slot: u32,
        write: Option<&[u8]>,
        read: Option<&mut [u8]>,
    ) -> Result<(), isize> {
        let pages = if op == wire::WRITE_PAGES {
            let len = write
                .filter(|_| read.is_none())
                .ok_or(-abi::errno::EINVAL)?
                .len();
            let count = u32::try_from(len / wire::PAGE).map_err(|_| -abi::errno::EINVAL)?;
            if len % wire::PAGE != 0
                || wire::write_page_range(
                    0,
                    count,
                    wire::WRITE_WINDOW_PAGES as u32,
                    self.write_window_pages,
                )
                .is_none()
            {
                return Err(-abi::errno::EINVAL);
            }
            count
        } else {
            if write.is_some_and(|data| data.len() != wire::PAGE) {
                return Err(-abi::errno::EINVAL);
            }
            wire::request_read_count(
                op,
                read.as_ref().map(|out| out.len()),
                self.read_window_pages,
            )
            .ok_or(-abi::errno::EINVAL)?
        };
        let _singleflight = self.requests.lock();
        self.wait(wire::IDLE)?;
        let c = control();
        let seq = self.serial.load(Relaxed).checked_add(1).ok_or(-EIO)?;
        if c.generation.load(Relaxed) != self.identity.generation
            || c.sequence.load(Relaxed) != seq - 1
        {
            self.poisoned.store(true, Release);
            return Err(-ESTALE);
        }
        if let Some(input) = write {
            // Single-page commands use the original data page. The wider opcode is
            // admitted above only within the locally mapped, acknowledged window.
            self.shared_window(op, input.len())
                .store(0, input)
                .ok_or(-EIO)?;
        }
        c.op.store(op, Relaxed);
        c.slot.store(slot, Relaxed);
        c.read_count.store(pages, Relaxed);
        c.sequence.store(seq, Relaxed);
        c.state.store(wire::REQUEST, Release);
        if let Some(signal) = &self.request_doorbell {
            // The notification has no result authority. In particular a
            // coalesced signal or a retired token never resubmits this write.
            let _ = libos_common::eventtx::event_signal(signal);
        }
        self.wait(wire::COMPLETE)?;
        if c.sequence.load(Relaxed) != seq || c.generation.load(Relaxed) != self.identity.generation
        {
            self.poisoned.store(true, Release);
            return Err(-ESTALE);
        }
        let error = c.error.load(Relaxed);
        if error == 0
            && let Some(output) = read
        {
            // Only the acknowledged, locally mapped data pages are reachable.
            self.shared_window(op, output.len())
                .load(0, output)
                .ok_or(-EIO)?;
        }
        self.serial.store(seq, Relaxed);
        c.state.store(wire::IDLE, Release);
        match error {
            0 => Ok(()),
            n if n == abi::errno::EACCES as i32 => Err(-abi::errno::EACCES),
            _ => Err(-EIO),
        }
    }
}

impl WorkspaceDevice for Device {
    fn permits_flush_reuse(&self) -> bool {
        let channel = control();
        !self.poisoned.load(Acquire)
            && channel.state.load(Acquire) == wire::IDLE
            && channel.root_pid.load(Relaxed) == self.identity.root_pid
            && channel.namespace.load(Relaxed) == self.identity.fs_namespace
            && channel.generation.load(Relaxed) == self.identity.generation
            && channel.sequence.load(Relaxed) == self.serial.load(Acquire)
    }
    fn permits_input_references(&self) -> bool {
        self.permits_flush_reuse() && control().input_page_map.load(Relaxed) == wire::INPUT_PAGE_MAP
    }
    fn read_window_pages(&self) -> usize {
        if self.permits_flush_reuse() {
            self.read_window_pages
        } else {
            1
        }
    }
    fn read(&self, slot: u32, out: &mut Page) -> Result<(), isize> {
        self.request(wire::READ, slot, None, Some(out))
    }
    fn write(&self, slot: u32, input: &Page) -> Result<(), isize> {
        self.request(wire::WRITE, slot, Some(input), None)
    }
    fn write_window_pages(&self) -> usize {
        if self.permits_flush_reuse() {
            self.write_window_pages
        } else {
            1
        }
    }
    fn write_pages(&self, first: u32, input: &[u8]) -> Result<(), isize> {
        let op = if input.len() == wire::PAGE {
            wire::WRITE
        } else {
            wire::WRITE_PAGES
        };
        self.request(op, first, Some(input), None)
    }
    fn boot_parent(&self) -> Result<Option<[u8; 73]>, isize> {
        let mut page = [0; wire::PAGE];
        self.request(
            abi::storage::workspace_image::READ_PARENT,
            0,
            None,
            Some(&mut page),
        )?;
        if page[..72].iter().all(|&b| b == 0) {
            return Ok(None);
        }
        let source =
            abi::storage::workspace_image::BuildSource::decode_parent(&page[..8], page[72])
                .ok_or(-EIO)?;
        page[72] = source as u8;
        Ok(Some(page[..73].try_into().map_err(|_| -EIO)?))
    }
    fn input_bytes(&self) -> usize {
        control().input_bytes.load(Acquire) as usize
    }
    fn read_input(&self, page: u32, target: &mut Page) -> Result<(), isize> {
        self.request(
            abi::storage::workspace_image::READ_INPUT,
            page,
            None,
            Some(target),
        )
    }
    fn read_pages(&self, source: ReadSource, first: u32, output: &mut [u8]) -> Result<(), isize> {
        if output.is_empty() || output.len() % wire::PAGE != 0 {
            return Err(-abi::errno::EINVAL);
        }
        let mut slot = first;
        for chunk in output.chunks_mut(self.read_window_pages * wire::PAGE) {
            let pages = (chunk.len() / wire::PAGE) as u32;
            let end = slot.checked_add(pages).ok_or(-abi::errno::EINVAL)?;
            let op = match (source, pages == 1) {
                (ReadSource::File, true) => wire::READ,
                (ReadSource::File, false) => wire::READ_PAGES,
                (ReadSource::Input, true) => abi::storage::workspace_image::READ_INPUT,
                (ReadSource::Input, false) => wire::READ_INPUT_PAGES,
            };
            self.request(op, slot, None, Some(chunk))?;
            slot = end;
        }
        Ok(())
    }
    fn publish(&self, op: u32, arg: u32, map: Option<&Page>) -> Result<(), isize> {
        self.request(op, arg, map.map(|page| &page[..]), None)
    }
    fn flush(&self) -> Result<(), isize> {
        self.request(wire::FLUSH, 0, None, None)
    }
}

pub(in crate::server) fn connect(
    identity: WorkspaceIdentity,
) -> Result<Arc<WorkspaceVolume>, isize> {
    use abi::{
        capability::{CapToken, ClaimDispositionV1, Rights},
        syscall::UnmappedRamModeV1,
    };
    use libos_common::{cap::Perm, resid::ResId};
    if CLAIMED.swap(true, AcqRel) {
        return Err(-EBUSY);
    }
    let mode = UnmappedRamModeV1::SharedData;
    let image = option_env!("STORAGEOS_FEATURES") == Some("self-host-image-volume");
    let allocate = |count| unsafe {
        crate::arch::kagiroi_exo_syscall3(
            abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
            count,
            mode as usize,
            0,
        )
    };
    let mut count = if image {
        1 + wire::WRITE_WINDOW_PAGES
    } else {
        2
    };
    let mut first = allocate(count);
    // Unmapped RAM allocation publishes the entire run or no handles.
    // AArch64 reports a refused allocation as EBUSY. A small mount can
    // still use the original pair before any claim, grant, or offer exists.
    for smaller in [1 + wire::READ_WINDOW_PAGES, 2] {
        if count > smaller && [-EBUSY, -abi::errno::ENOMEM, -abi::errno::ENOSPC].contains(&first) {
            count = smaller;
            first = allocate(count);
        }
    }
    if first <= 0 || first as usize > (1 << 28) - count {
        return Err(-EIO);
    }
    let mut caps = [CapToken::empty(); 1 + wire::WRITE_WINDOW_PAGES];
    for (i, cap) in caps[..count].iter_mut().enumerate() {
        let (held, disposition) = crate::api::exo_claim_with_disposition(
            ResId(first as u32 + i as u32),
            Rights::from_bits_retain(mode.rights()),
        )
        .map_err(|_| -EIO)?;
        if disposition != ClaimDispositionV1::AlreadyOwnedByCaller {
            return Err(-EIO);
        }
        *cap = held;
    }
    crate::api::map_caps_slice(&caps[..count], BASE, Perm::R | Perm::W).map_err(|_| -EIO)?;
    let c = control();
    c.magic.store(wire::MAGIC, Relaxed);
    c.root_pid.store(identity.root_pid, Relaxed);
    c.namespace.store(identity.fs_namespace, Relaxed);
    c.generation.store(identity.generation, Relaxed);
    c.sequence.store(0, Relaxed);
    c.accepted_read_pages.store(0, Relaxed);
    c.accepted_write_pages.store(0, Relaxed);
    c.clear_bulk_write_offer();
    c.read_window_offer.store(0, Relaxed);
    c.word_window_offer.store(0, Relaxed);
    c.accepted_word_window.store(0, Relaxed);
    c.input_page_map.store(0, Relaxed);
    if image {
        c.offer_request_doorbell();
    }
    if count > 2 {
        c.offer_read_window(
            caps[2..1 + wire::READ_WINDOW_PAGES]
                .try_into()
                .map_err(|_| -EIO)?,
        );
        if count == 1 + wire::WRITE_WINDOW_PAGES {
            c.offer_bulk_reads();
            c.offer_bulk_write_pages(
                caps[1 + wire::READ_WINDOW_PAGES..count]
                    .try_into()
                    .map_err(|_| -EIO)?,
            );
        }
    }
    for cap in &caps[..count] {
        crate::api::exo_grant(libos_common::spawn_policy::STORAGEOS_PID, cap).map_err(|_| -EIO)?;
    }
    c.state.store(wire::OFFERED, Release);
    let payload = wire::encode_caps(&[caps[0], caps[1]]);
    let result = crate::linux_forward::workspace_channel(
        linux_workspace::OFFER_REGION,
        identity.root_pid as usize,
        identity.generation as usize,
        payload.as_ptr() as usize,
        payload.len(),
    );
    if result < 0 {
        return Err(result);
    }
    let mut device = Device {
        identity,
        requests: spin::Mutex::new(()),
        serial: AtomicU64::new(0),
        poisoned: AtomicBool::new(false),
        read_window_pages: 1,
        write_window_pages: 1,
        word_window: false,
        request_doorbell: None,
    };
    // Metadata can proceed while the registrar forwards the offer. Only page
    // I/O waits for the provider to attach.
    let slots = if image {
        device.wait(wire::IDLE)?;
        if control().slot_count.load(Relaxed) != abi::storage::workspace_image::IMAGE_SLOTS
            || !(1..=abi::storage::build_volume::EXTENT_BYTES)
                .contains(&control().input_bytes.load(Relaxed))
        {
            return Err(-EIO);
        }
        match control().accepted_read_pages.load(Relaxed) as usize {
            0 | 1 => (),
            n if n == wire::READ_WINDOW_PAGES && count >= n + 1 => device.read_window_pages = n,
            _ => return Err(-EIO),
        }
        match control().accepted_write_pages.load(Relaxed) as usize {
            0 | 1 => (),
            n if n == wire::READ_WINDOW_PAGES && device.read_window_pages == n => {
                device.write_window_pages = n
            }
            n if n == wire::WRITE_WINDOW_PAGES
                && count == n + 1
                && c.offers_bulk_writes()
                && device.read_window_pages == wire::READ_WINDOW_PAGES =>
            {
                device.write_window_pages = n
            }
            _ => return Err(-EIO),
        }
        device.word_window = c
            .word_window_accepted(device.read_window_pages)
            .ok_or(-EIO)?;
        device.read_window_pages = c
            .negotiated_read_window(device.read_window_pages, device.write_window_pages)
            .ok_or(-EIO)?;
        device.request_doorbell = c.request_doorbell().filter(|cap| {
            let storage = libos_common::spawn_policy::STORAGEOS_PID;
            libos_common::eventtx::event_observe(cap).is_ok_and(|observation| {
                observation.stats.owner_pid == storage && observation.stats.target_pid == storage
            })
        });
        abi::storage::workspace_image::IMAGE_SLOTS
    } else {
        wire::SLOTS
    };
    WorkspaceVolume::new(Arc::new(device), slots)
}
