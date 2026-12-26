use abi::iommu::IommuPerm;
use core::num::{NonZeroU32, NonZeroU64};

/// Kernel-private correlation identity for one hardware domain generation.
///
/// A scalar domain number is insufficient protection authority: it can be
/// recycled after detach or backend reinitialization.  Every mapping therefore
/// carries the noncycling authority generation that admitted it.  There is no
/// public ABI constructor and no PID/pool compatibility adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct IommuDomainIdentityV2 {
    domain_id: NonZeroU32,
    generation: NonZeroU64,
}

impl IommuDomainIdentityV2 {
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(in crate::iommu) fn from_authority(
        authority: &super::authority::DomainAuthorityV2,
    ) -> Self {
        let (domain_id, generation) = authority.identity_parts();
        Self {
            domain_id,
            generation,
        }
    }

    pub(crate) const fn domain_id(self) -> u32 {
        self.domain_id.get()
    }

    pub(crate) const fn generation(self) -> NonZeroU64 {
        self.generation
    }

    #[cfg(test)]
    pub(crate) fn for_test(domain_id: u32, generation: u64) -> Self {
        Self {
            domain_id: NonZeroU32::new(domain_id).expect("nonzero test hardware domain"),
            generation: NonZeroU64::new(generation).expect("nonzero test domain generation"),
        }
    }
}

/// Copy correlation value carried by backend commands and journals.  This is
/// deliberately not transition authority; the DMA lifecycle owns the sole
/// non-Copy `IommuMappingAuthorityV2` and only lends this identity to mechanism
/// code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IommuMappingIdentityV2 {
    domain: IommuDomainIdentityV2,
    mapping_generation: NonZeroU64,
    iova: u64,
    pfn: u64,
    page_count: u64,
    perm: IommuPerm,
    shared_read: bool,
}

impl IommuMappingIdentityV2 {
    pub(crate) fn new(
        domain: IommuDomainIdentityV2,
        mapping_generation: NonZeroU64,
        iova: u64,
        pfn: u64,
        page_count: u64,
        perm: IommuPerm,
    ) -> Self {
        Self {
            domain,
            mapping_generation,
            iova,
            pfn,
            page_count,
            perm,
            shared_read: false,
        }
    }

    pub(in crate::iommu) const fn is_shared_read(self) -> bool {
        self.shared_read
    }
    #[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active, not(test)))]
    pub(in crate::iommu) fn bind_shared_read(&mut self, pin: &super::dma::SharedReadRun) -> bool {
        if self.pfn != pin.base_pfn || self.page_count != pin.pages || self.perm != IommuPerm::R {
            return false;
        }
        self.shared_read = true;
        true
    }
    pub(crate) const fn domain_id(self) -> u32 {
        self.domain.domain_id()
    }

    pub(crate) const fn domain(self) -> IommuDomainIdentityV2 {
        self.domain
    }

    pub(crate) const fn mapping_generation(self) -> NonZeroU64 {
        self.mapping_generation
    }

    pub(crate) const fn iova(self) -> u64 {
        self.iova
    }

    pub(crate) const fn pfn(self) -> u64 {
        self.pfn
    }

    pub(crate) const fn page_count(self) -> u64 {
        self.page_count
    }

    pub(crate) const fn perm(self) -> IommuPerm {
        self.perm
    }
}
