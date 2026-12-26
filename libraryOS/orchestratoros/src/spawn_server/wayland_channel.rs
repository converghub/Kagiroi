//! Experimental Wayland channel introduction (`WAYLAND_SESSION_FLAG_CHANNEL_V1`).
//!
//! The requester (DisplayOS) allocated the channel pages, formatted the two
//! shared rings in them and granted the pages to this service. The request
//! names them as optional capability specs marked
//! `CAP_SPEC_FLAG_WAYLAND_CHANNEL_PAGE_V1`. Before the child may run, the
//! creator maps them, in order, at `WAYLAND_CHANNEL_CHILD_UVA_V1` in the
//! child's root, where the child attaches to the rings instead of opening
//! AF_UNIX. Only the creator can do this: it alone holds the child's root.
//!
//! The pages are not manifest capabilities of the image; they are taken out
//! of the request before the manifest policy sees it, and a request that
//! mixes them with anything else is refused. The Kernel owns the capability
//! check and the page protection; nothing here is a protection decision.

use abi::capability::CapToken;
use abi::spawn::{
    CAP_SPEC_FLAG_WAYLAND_CHANNEL_PAGE_V1, CapSpecV1, WAYLAND_CHANNEL_PAGES_V1,
    WAYLAND_SESSION_FLAG_CHANNEL_V1,
};

/// One channel page: the requester's delegated capability token.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ChannelPageV1 {
    pub(super) res_id: u32,
    pub(super) rights: u32,
    pub(super) mac: u64,
}

pub(super) type ChannelPagesV1 = [ChannelPageV1; WAYLAND_CHANNEL_PAGES_V1];
pub(super) type ChannelSpecsV1 = [CapSpecV1; WAYLAND_CHANNEL_PAGES_V1];
type BoundTokensV1 = [CapToken; WAYLAND_CHANNEL_PAGES_V1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChannelRequestErrorV1 {
    /// Channel pages without the session flag, or the flag without pages.
    FlagMismatch,
    /// Not exactly the expected number of pages.
    PageCount,
    /// A page spec with other rights, domain, flags or reserved bits.
    PageSpec,
    /// Channel pages mixed with required or manifest capabilities.
    MixedCapabilities,
    /// No binding for this request's trace id, or one that names other pages.
    Binding,
}

fn is_channel_page(spec: &CapSpecV1) -> bool {
    spec.flags & CAP_SPEC_FLAG_WAYLAND_CHANNEL_PAGE_V1 != 0
}

/// The channel pages a request names, in channel order. `Ok(None)` when the
/// request does not ask for a channel and names no channel page.
pub(super) fn channel_specs_from_request(
    wayland_flags: u32,
    required: impl Iterator<Item = CapSpecV1>,
    optional: impl Iterator<Item = CapSpecV1>,
) -> Result<Option<ChannelSpecsV1>, ChannelRequestErrorV1> {
    let wants_channel = wayland_flags & WAYLAND_SESSION_FLAG_CHANNEL_V1 != 0;
    let mut required = required.peekable();
    let optional: alloc::vec::Vec<CapSpecV1> = optional.collect();
    let marked = optional.iter().filter(|spec| is_channel_page(spec)).count();
    if !wants_channel {
        return if marked == 0 && required.all(|spec| !is_channel_page(&spec)) {
            Ok(None)
        } else {
            Err(ChannelRequestErrorV1::FlagMismatch)
        };
    }
    if marked == 0 {
        return Err(ChannelRequestErrorV1::FlagMismatch);
    }
    if required.peek().is_some() || marked != optional.len() {
        return Err(ChannelRequestErrorV1::MixedCapabilities);
    }
    if optional.len() != WAYLAND_CHANNEL_PAGES_V1 {
        return Err(ChannelRequestErrorV1::PageCount);
    }
    let rights = abi::syscall::UnmappedRamModeV1::SharedData.rights();
    let mut specs = [CapSpecV1::default(); WAYLAND_CHANNEL_PAGES_V1];
    for (index, spec) in optional.iter().enumerate() {
        if spec.flags != CAP_SPEC_FLAG_WAYLAND_CHANNEL_PAGE_V1
            || spec.reserved != 0
            || spec.res_id == 0
            || spec.rights != rights
            || spec.domain != abi::capability::CapabilityDomain::GENERIC
            || specs[..index].iter().any(|page| page.res_id == spec.res_id)
        {
            return Err(ChannelRequestErrorV1::PageSpec);
        }
        specs[index] = *spec;
    }
    Ok(Some(specs))
}

/// Pairs the request's pages with the tokens bound to its trace id: the same
/// pages, in the same order, with the same rights. No binding, no channel.
pub(super) fn bind_channel_pages(
    specs: &ChannelSpecsV1,
    binding: Option<BoundTokensV1>,
) -> Result<ChannelPagesV1, ChannelRequestErrorV1> {
    let tokens = binding.ok_or(ChannelRequestErrorV1::Binding)?;
    let mut pages = [ChannelPageV1::default(); WAYLAND_CHANNEL_PAGES_V1];
    for (index, (spec, token)) in specs.iter().zip(tokens.iter()).enumerate() {
        let (res_id, rights, mac) = (token.res_id, token.rights, token.mac);
        if res_id != spec.res_id || rights != spec.rights || mac == 0 {
            return Err(ChannelRequestErrorV1::Binding);
        }
        pages[index] = ChannelPageV1 {
            res_id,
            rights,
            mac,
        };
    }
    Ok(pages)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BindingErrorV1 {
    WrongOwner,
    Invalid,
    Duplicate,
    Full,
}

struct BindingV1 {
    trace_id: u64,
    control_seq: u64,
    tokens: BoundTokensV1,
}

impl BindingV1 {
    fn wipe(&mut self) {
        for token in self.tokens.iter_mut() {
            unsafe { core::ptr::write_volatile(token, CapToken::default()) };
        }
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    }
}

/// Bindings waiting for their spawn request. One per trace id, consumed once,
/// dropped (and wiped) when older than `STALE_SEQS` control sequences.
pub(super) struct BindingRegistryV1 {
    pending: alloc::vec::Vec<BindingV1>,
}

const BINDING_CAP: usize = 4;
const STALE_SEQS: u64 = 256;

impl BindingRegistryV1 {
    pub(super) const fn new() -> Self {
        Self {
            pending: alloc::vec::Vec::new(),
        }
    }

    fn prune(&mut self, now_seq: u64) {
        self.pending.retain_mut(|binding| {
            let keep = now_seq.saturating_sub(binding.control_seq) < STALE_SEQS;
            if !keep {
                binding.wipe();
            }
            keep
        });
    }

    pub(super) fn register(
        &mut self,
        owner_is_displayos: bool,
        entry_seq: u64,
        entry_trace_id: u64,
        payload: &[u8],
    ) -> Result<(), BindingErrorV1> {
        if !owner_is_displayos {
            return Err(BindingErrorV1::WrongOwner);
        }
        let req =
            abi::spawn::validate_spawn_wayland_channel_bind_request_v1(payload, entry_trace_id)
                .map_err(|_| BindingErrorV1::Invalid)?;
        self.prune(entry_seq);
        if self
            .pending
            .iter()
            .any(|binding| binding.trace_id == req.spawn_trace_id)
        {
            return Err(BindingErrorV1::Duplicate);
        }
        if self.pending.len() >= BINDING_CAP {
            return Err(BindingErrorV1::Full);
        }
        self.pending.push(BindingV1 {
            trace_id: req.spawn_trace_id,
            control_seq: entry_seq,
            tokens: req.pages,
        });
        Ok(())
    }

    /// The tokens bound to `trace_id`, removed: a binding is used once.
    pub(super) fn take(&mut self, trace_id: u64) -> Option<BoundTokensV1> {
        let index = self
            .pending
            .iter()
            .position(|binding| binding.trace_id == trace_id)?;
        let mut binding = self.pending.swap_remove(index);
        let tokens = binding.tokens;
        binding.wipe();
        Some(tokens)
    }
}

static BINDINGS: spin::Mutex<BindingRegistryV1> = spin::Mutex::new(BindingRegistryV1::new());

pub(super) fn register_binding(
    owner_is_displayos: bool,
    entry_seq: u64,
    entry_trace_id: u64,
    payload: &[u8],
) -> Result<(), BindingErrorV1> {
    BINDINGS
        .lock()
        .register(owner_is_displayos, entry_seq, entry_trace_id, payload)
}

pub(super) fn take_binding(trace_id: u64) -> Option<BoundTokensV1> {
    BINDINGS.lock().take(trace_id)
}

/// The only V3 shape that may ask for a channel: a KEX Linux app run by the
/// libOS entry as a user service, its image inline with a hash, no runtime
/// profile, no socket name or app id, no argv, env, mounts or event rings, and
/// the channel flag alone. The pages belong to the requester, so admitting
/// the shape grants the child nothing the requester did not already hold.
pub(super) fn exact_channel_posture(req: &abi::spawn::SpawnRequestRefV3<'_>) -> bool {
    use abi::spawn::{
        AppRuntimeProfile, EntryKind, ImageKind, IntegrityPolicy, RootFsKind, RuntimeId,
        SandboxServiceKind,
    };
    req.header.wayland.flags == WAYLAND_SESSION_FLAG_CHANNEL_V1
        && req.header.wayland.reserved0 == 0
        && req.str_slice(req.header.wayland.socket_name).is_empty()
        && req.str_slice(req.header.wayland.app_id).is_empty()
        && req.header.runtime_profile == AppRuntimeProfile::NONE
        && req.header.dbus.flags == 0
        && req.header.portal.flags == 0
        && req.header.ime.flags == 0
        && req.header.package_ref.store_kind == abi::spawn::APP_PACKAGE_STORE_NONE
        && req.header.sandbox.service_kind == SandboxServiceKind::USER
        && req.header.runtime == RuntimeId::LINUX
        && req.header.domain.entry.kind == EntryKind::LIBOS
        && req.header.image.kind == ImageKind::KEX
        && !req.image_bytes().is_empty()
        && req.header.integrity.policy == IntegrityPolicy::REQUIRE_HASH
        // The KEX digest itself is checked by the ordinary start path.
        && !req.integrity_hash_bytes().is_empty()
        && req.header.rootfs.kind == RootFsKind::NONE
        && req.str_slice(req.header.cwd).is_empty()
        && req.argv().next().is_none()
        && req.env().next().is_none()
        && req.mounts().next().is_none()
        && req.event_rings().next().is_none()
        && matches!(
            channel_specs_from_request(
                req.header.wayland.flags,
                req.caps_required(),
                req.caps_optional(),
            ),
            Ok(Some(_))
        )
}

/// The channel of one admitted request. It travels with the pending launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Admission {
    pages: ChannelPagesV1,
}

impl Admission {
    pub(super) fn new(pages: ChannelPagesV1) -> Self {
        Self { pages }
    }

    /// Maps the pages into the child before it is published. A failure
    /// leaves the child unpublished; the caller fails the launch closed.
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    pub(super) fn map_before_publish(
        self,
        seq: u64,
        proc: &ioos::proc::ProcCap,
    ) -> Result<(), isize> {
        for (index, page) in self.pages.iter().enumerate() {
            // The requester delegated the page to this service; the token it
            // sent is the one in this service's table (the Kernel checks the
            // MAC and the holder when mapping).
            let cap = abi::capability::CapToken {
                res_id: page.res_id,
                rights: page.rights,
                mac: page.mac,
            };
            let at = abi::spawn::WAYLAND_CHANNEL_CHILD_UVA_V1 + index as u64 * 4096;
            if let Err(error) = ioos::proc::map_page(
                proc,
                &cap,
                at as *mut u8,
                ioos::mem::PagePerm::R | ioos::mem::PagePerm::W,
            ) {
                crate::serial::serial_println!(
                    "[ORCH][SPAWN][WAYLAND_CHANNEL] map_fail seq={} page={} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    index
                );
                return Err(super::gpu_progress::libos_status(&Err(error)));
            }
        }
        crate::serial::serial_println!(
            "[ORCH][SPAWN][WAYLAND_CHANNEL] mapped seq={} pages={} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq,
            WAYLAND_CHANNEL_PAGES_V1
        );
        Ok(())
    }

    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    pub(super) fn map_before_publish(
        self,
        _seq: u64,
        _proc: &ioos::proc::ProcCap,
    ) -> Result<(), isize> {
        let _ = self.pages;
        Err(-abi::errno::ENOSYS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn page(res_id: u32) -> CapSpecV1 {
        CapSpecV1 {
            res_id,
            rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
            domain: abi::capability::CapabilityDomain::GENERIC,
            flags: CAP_SPEC_FLAG_WAYLAND_CHANNEL_PAGE_V1,
            reserved: 0,
        }
    }

    fn pages() -> Vec<CapSpecV1> {
        (1..=WAYLAND_CHANNEL_PAGES_V1 as u32).map(page).collect()
    }

    fn tokens(specs: &[CapSpecV1]) -> BoundTokensV1 {
        let mut out = [CapToken::default(); WAYLAND_CHANNEL_PAGES_V1];
        for (token, spec) in out.iter_mut().zip(specs) {
            *token = CapToken {
                res_id: spec.res_id,
                rights: spec.rights,
                mac: 0x1000 + u64::from(spec.res_id),
            };
        }
        out
    }

    fn bind_payload(trace: u64, tokens: BoundTokensV1) -> Vec<u8> {
        let req = abi::spawn::SpawnWaylandChannelBindRequestV1 {
            abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
            op: abi::spawn::SPAWN_CTRL_OP_BIND_WAYLAND_CHANNEL_V1,
            spawn_trace_id: trace,
            pages: tokens,
        };
        let mut out = alloc::vec![0u8; core::mem::size_of_val(&req)];
        unsafe { core::ptr::write_unaligned(out.as_mut_ptr().cast(), req) };
        out
    }

    const FLAG: u32 = WAYLAND_SESSION_FLAG_CHANNEL_V1;

    fn specs(
        flags: u32,
        required: &[CapSpecV1],
        optional: &[CapSpecV1],
    ) -> Result<Option<ChannelSpecsV1>, ChannelRequestErrorV1> {
        channel_specs_from_request(flags, required.iter().copied(), optional.iter().copied())
    }

    #[test]
    fn a_plain_request_has_no_channel() {
        let manifest = CapSpecV1 {
            res_id: 9,
            rights: 1,
            ..Default::default()
        };
        assert_eq!(specs(0, &[], &[manifest]), Ok(None));
    }

    #[test]
    fn pages_and_flag_must_come_together() {
        assert_eq!(
            specs(0, &[], &pages()),
            Err(ChannelRequestErrorV1::FlagMismatch)
        );
        assert_eq!(
            specs(FLAG, &[], &[]),
            Err(ChannelRequestErrorV1::FlagMismatch)
        );
    }

    #[test]
    fn other_capabilities_page_counts_and_specs_are_refused() {
        let manifest = CapSpecV1 {
            res_id: 9,
            rights: 1,
            ..Default::default()
        };
        let mut mixed = pages();
        mixed.push(manifest);
        assert_eq!(
            specs(FLAG, &[], &mixed),
            Err(ChannelRequestErrorV1::MixedCapabilities)
        );
        assert_eq!(
            specs(FLAG, &[manifest], &pages()),
            Err(ChannelRequestErrorV1::MixedCapabilities)
        );
        assert_eq!(
            specs(FLAG, &[], &pages()[..WAYLAND_CHANNEL_PAGES_V1 - 1]),
            Err(ChannelRequestErrorV1::PageCount)
        );
        let mut wrong_rights = pages();
        wrong_rights[1].rights |= 1 << 4;
        assert_eq!(
            specs(FLAG, &[], &wrong_rights),
            Err(ChannelRequestErrorV1::PageSpec)
        );
        let mut repeated = pages();
        repeated[3].res_id = repeated[0].res_id;
        assert_eq!(
            specs(FLAG, &[], &repeated),
            Err(ChannelRequestErrorV1::PageSpec)
        );
    }

    #[test]
    fn a_channel_needs_a_binding_that_names_the_same_pages_in_order() {
        let named = specs(FLAG, &[], &pages()).unwrap().unwrap();
        assert_eq!(
            bind_channel_pages(&named, None),
            Err(ChannelRequestErrorV1::Binding)
        );
        let mut swapped = pages();
        swapped.swap(0, 1);
        assert_eq!(
            bind_channel_pages(&named, Some(tokens(&swapped))),
            Err(ChannelRequestErrorV1::Binding)
        );
        let bound = bind_channel_pages(&named, Some(tokens(&pages()))).unwrap();
        assert_eq!(
            bound
                .iter()
                .map(|page| (page.res_id, page.mac))
                .collect::<Vec<_>>(),
            (1..=WAYLAND_CHANNEL_PAGES_V1 as u32)
                .map(|id| (id, 0x1000 + u64::from(id)))
                .collect::<Vec<_>>()
        );
    }

    fn channel_request(env: Option<&str>) -> Vec<u8> {
        use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
        let image = [0x4bu8; 64];
        let digest = [7u8; 32];
        let mut builder = libos_common::spawn_request::SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::LIBOS)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
            .set_integrity_hash(&digest)
            .set_image(ImageKind::KEX, &image)
            .set_wayland_session(None, None, FLAG);
        for spec in pages() {
            builder.add_wayland_channel_page(spec.res_id, spec.rights);
        }
        if let Some(env) = env {
            builder.add_env(env);
        }
        builder.build().expect("channel request")
    }

    /// The tokens travel only in the typed binding: the one request shape that
    /// may ask for a channel has no environment and no argv, so no token can
    /// reach the child through them.
    #[test]
    fn only_a_request_without_env_may_ask_for_a_channel() {
        let plain = channel_request(None);
        let req = abi::spawn::validate_spawn_request_v3(&plain).expect("valid v3");
        assert!(exact_channel_posture(&req));
        let with_env = channel_request(Some("KAGIROI_WAYLAND_CHANNEL_TOKENS=1:2:3"));
        let req = abi::spawn::validate_spawn_request_v3(&with_env).expect("valid v3");
        assert!(!exact_channel_posture(&req));
    }

    #[test]
    fn a_binding_is_registered_by_displayos_and_used_once() {
        let mut registry = BindingRegistryV1::new();
        let payload = bind_payload(7, tokens(&pages()));
        assert_eq!(
            registry.register(false, 1, 7, &payload),
            Err(BindingErrorV1::WrongOwner)
        );
        assert_eq!(
            registry.register(true, 1, 8, &payload),
            Err(BindingErrorV1::Invalid)
        );
        registry.register(true, 1, 7, &payload).unwrap();
        assert_eq!(
            registry.register(true, 2, 7, &payload),
            Err(BindingErrorV1::Duplicate)
        );
        assert!(registry.take(7).is_some());
        assert!(registry.take(7).is_none(), "a binding is consumed once");
    }

    #[test]
    fn stale_bindings_are_dropped_and_the_registry_is_bounded() {
        let mut registry = BindingRegistryV1::new();
        for trace in 1..=BINDING_CAP as u64 {
            registry
                .register(true, trace, trace, &bind_payload(trace, tokens(&pages())))
                .unwrap();
        }
        let extra = BINDING_CAP as u64 + 1;
        assert_eq!(
            registry.register(true, extra, extra, &bind_payload(extra, tokens(&pages()))),
            Err(BindingErrorV1::Full)
        );
        let later = STALE_SEQS + 10;
        registry
            .register(true, later, extra, &bind_payload(extra, tokens(&pages())))
            .unwrap();
        assert!(registry.take(1).is_none(), "stale bindings are dropped");
        assert!(registry.take(extra).is_some());
    }
}
