//! Receiver of the Root's input activation commands.
//!
//! The Root qualifies a discovered PCI input through this process's own exact
//! endpoint MMIO leases, one command at a time over the granted command
//! pages. This is ordinary device bring-up: it starts as soon as the pages are
//! granted and waits for no export, observation page or host acknowledgement.
//! Where an observation export exists, it reads the result from the same
//! pages; it never gates this service.
#[cfg(all(
    target_arch = "aarch64",
    not(test),
    not(feature = "input-bootstrap-export")
))]
#[path = "root_graphics_relay.rs"]
mod root_graphics_relay;
#[cfg(all(target_arch = "aarch64", not(test)))]
use abi::proof::Digest256;
#[cfg(all(target_arch = "aarch64", not(test)))]
use libos_common::input_bootstrap_export as wire;

/// The first command this receiver could not complete: sequence, stage and
/// detail. Sticky; the pending command is neither cleared nor replayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub sequence: u64,
    pub stage: u32,
    pub detail: u32,
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct Receiver {
    #[cfg(not(feature = "input-bootstrap-export"))]
    graphics: root_graphics_relay::Relay,
    consumer: wire::ReceiverCommandConsumer,
    failure: Option<Failure>,
}

/// Maps the command pages granted to this process and announces the session
/// to the Root. `None`: no command pages were granted (no PCI input).
///
/// The session binds every command and reply. An observation export supplies
/// its own identity so that its records name the same session; otherwise the
/// session is the grant's generation and capability digest.
///
/// # Safety
/// `boot` is this process's sealed BootInfo and this is called at most once.
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) unsafe fn start(
    boot: &libos_common::bootinfo::BootInfo,
    observed: Option<(u64, Digest256)>,
) -> Result<Option<Receiver>, &'static str> {
    let pid = kagiroi_rt::process::getpid().map_err(|_| "input_receiver_pid_unavailable")?;
    if pid != wire::TARGET_PID {
        return Err("input_receiver_wrong_target");
    }
    let Some((grant, caps)) =
        unsafe { boot.input_evidence_caps(pid, abi::input_evidence::DIAGNOSTICS) }
            .map_err(|_| "input_receiver_grants_invalid")?
    else {
        return Ok(None);
    };
    // Request pages are the Root's (read here); response pages are ours.
    for i in 0..4 {
        let base = if i < 2 {
            wire::MAILBOX_BASE
        } else {
            wire::RECEIVER_IO_BASE
        };
        kagiroi_compat_rt::exo_page_map_rootless(
            &caps[i],
            base + (i % 2) * 4096,
            if i % 2 == 0 {
                libos_common::cap::Perm::R
            } else {
                libos_common::cap::Perm::R | libos_common::cap::Perm::W
            },
        )
        .map_err(|_| "input_receiver_map_failed")?;
    }
    if !unsafe { wire::initialize_mailbox_page(wire::RECEIVER_IO_BASE + 4096) } {
        return Err("input_receiver_response_not_fresh");
    }
    let (generation, identity) = observed.unwrap_or((grant.generation, grant.capability_digest));
    let consumer = wire::ReceiverCommandConsumer::new(generation, identity, pid)
        .ok_or("input_receiver_session_invalid")?;
    // Also checks that the ready page is fresh.
    if !unsafe { wire::publish_mailbox_ready(wire::MAILBOX_BASE + 4096, generation, identity) } {
        return Err("input_receiver_ready_publish_failed");
    }
    Ok(Some(Receiver {
        #[cfg(not(feature = "input-bootstrap-export"))]
        graphics: root_graphics_relay::Relay::new(generation, identity, caps.get(5).copied()),
        consumer,
        failure: None,
    }))
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl Receiver {
    pub(crate) fn failure(&self) -> Option<Failure> {
        self.failure
    }

    /// Returns true only after publishing a reply. Each call still executes at most one command.
    pub(crate) fn service(&mut self) -> bool {
        if self.failure.is_some() {
            return false;
        }
        #[cfg(not(feature = "input-bootstrap-export"))]
        self.graphics.observe();
        let failed = |sequence, stage, detail| Failure {
            sequence,
            stage,
            detail,
        };
        let base = wire::RECEIVER_IO_BASE;
        let Some(seq) = self.consumer.next_sequence() else {
            return false;
        };
        let payload = match unsafe { wire::read_receiver_sequence(base, seq) } {
            Ok(Some(payload)) => payload,
            Ok(None) => return false,
            Err(()) => {
                self.failure = Some(failed(seq, 2, 0));
                return false;
            }
        };
        let query = |va: u64, out: &mut abi::endpoint_mmio::Descriptor| unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                abi::endpoint_mmio::QUERY_SELF_WINDOW,
                va as usize,
                out as *mut _ as usize,
            )
        };
        let reply = self.consumer.execute_with(
            seq,
            &payload,
            query,
            |va, width| unsafe {
                match width {
                    1 => u32::from(core::ptr::read_volatile(va as *const u8)),
                    2 => u32::from(core::ptr::read_volatile(va as *const u16)),
                    4 => core::ptr::read_volatile(va as *const u32),
                    _ => unreachable!(),
                }
            },
            |va, width, value| unsafe {
                match width {
                    1 => core::ptr::write_volatile(va as *mut u8, value as u8),
                    2 => core::ptr::write_volatile(va as *mut u16, value as u16),
                    4 => core::ptr::write_volatile(va as *mut u32, value),
                    _ => unreachable!(),
                }
            },
        );
        let Some(reply) = reply else {
            self.failure = Some(failed(seq, 3, self.consumer.failure_stage()));
            return false;
        };
        if !unsafe {
            wire::publish_receiver_sequence(base + 4096, base, seq, &reply.encode(), true)
        } {
            self.failure = Some(failed(seq, 4, 0));
            return false;
        }
        true
    }
}
