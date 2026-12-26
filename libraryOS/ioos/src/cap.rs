use crate::irq::bind_irq_raw;
use crate::mem::PagePerm;
use abi::capability::{CapabilityDomain, CapabilityInfoV1, ClaimDispositionV1};
pub use libos_common::cap::Capability;
use libos_common::{Result, cap::Rights, resid::ResId};
// use libos_common::event::EventRing;

#[cfg(any(
    target_os = "linux",
    target_os = "none",
    target_os = "windows",
    all(target_arch = "wasm32", target_os = "unknown")
))]
use kagiroi_compat_rt as host;

#[cfg(target_os = "macos")]
mod host {
    use abi::capability::{CapabilityDomain, CapabilityInfoV1, ClaimDispositionV1};
    use libos_common::cap::{Capability, Perm, Rights};
    use libos_common::resid::ResId;
    use libos_common::{Error, Result};

    pub fn exo_claim_with_disposition(
        _res: ResId,
        _rights: Rights,
    ) -> Result<(Capability, ClaimDispositionV1)> {
        Err(Error::IOError)
    }

    pub fn exo_grant_for_domain(
        _pid: u32,
        _cap: &Capability,
        _domain: CapabilityDomain,
    ) -> Result<()> {
        Err(Error::IOError)
    }

    pub fn exo_cap_query(_pid: u32, _out: &mut [CapabilityInfoV1]) -> Result<usize> {
        Err(Error::IOError)
    }

    pub fn exo_revoke(_cap: &Capability) -> Result<()> {
        Err(Error::IOError)
    }

    pub fn exo_page_map(
        _root: &Capability,
        _cap: &Capability,
        _vaddr: usize,
        _perm: Perm,
    ) -> Result<()> {
        Err(Error::IOError)
    }

    pub fn exo_alloc_and_map(_root: &Capability, _vaddr: usize, _perm: Perm) -> Result<()> {
        Err(Error::IOError)
    }

    pub fn exo_page_map_rootless(_cap: &Capability, _vaddr: usize, _perm: Perm) -> Result<()> {
        Err(Error::IOError)
    }
}

pub fn claim_for_process_lifetime(res: ResId, rights: Rights) -> Result<Capability> {
    let (capability, disposition) = host::exo_claim_with_disposition(res, rights)?;
    match disposition {
        ClaimDispositionV1::AlreadyOwnedByCaller => Ok(capability),
        ClaimDispositionV1::NewlyAcquired
            if Rights::from_bits_retain(capability.rights).contains(Rights::S) =>
        {
            // IOOS retains device/page claims for its process lifetime. Fresh
            // authority is accepted only when it carries explicit rollback.
            Ok(capability)
        }
        ClaimDispositionV1::NewlyAcquired => Err(libos_common::Error::PermissionDenied),
    }
}

pub fn grant(pid: u32, cap: &Capability) -> Result<()> {
    grant_with_domain(pid, cap, CapabilityDomain::GENERIC)
}

pub fn grant_with_domain(pid: u32, cap: &Capability, domain: CapabilityDomain) -> Result<()> {
    host::exo_grant_for_domain(pid, cap, domain)
}

pub fn query(pid: u32, out: &mut [CapabilityInfoV1]) -> Result<usize> {
    host::exo_cap_query(pid, out)
}

pub fn revoke(cap: &Capability) -> Result<()> {
    host::exo_revoke(cap)
}

pub fn page_map_with_root(
    root: &Capability,
    cap: &Capability,
    vaddr: *mut u8,
    perm: PagePerm,
) -> Result<()> {
    host::exo_page_map(root, cap, vaddr as usize, perm.into())
}

pub fn alloc_and_map(root: &Capability, vaddr: *mut u8, perm: PagePerm) -> Result<()> {
    let mut p = libos_common::cap::Perm::empty();
    if perm.contains(PagePerm::R) {
        p |= libos_common::cap::Perm::R;
    }
    if perm.contains(PagePerm::W) {
        p |= libos_common::cap::Perm::W;
    }
    if perm.contains(PagePerm::X) {
        p |= libos_common::cap::Perm::X;
    }
    host::exo_alloc_and_map(root, vaddr as usize, p)
}

pub fn page_map(cap: &Capability, vaddr: *mut u8, perm: PagePerm) -> Result<()> {
    host::exo_page_map_rootless(cap, vaddr as usize, perm.into())
}

pub fn bind_irq(cap: &Capability, ring: *const u8, ents: u32) -> Result<()> {
    bind_irq_raw(cap as *const _ as *const u8, ring as *mut _, ents)
}
