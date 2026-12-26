use libos_common::{
    Error, Result,
    bootinfo::BootInfo,
    dma::{BoundPciEndpoint, PollingEndpointDma},
};

pub(super) type BoundStorageEndpoint = BoundPciEndpoint<{ abi::iommu_bootinfo::PURPOSE_STORAGE }>;
pub(super) type StorageEndpointDma = PollingEndpointDma<{ abi::iommu_bootinfo::PURPOSE_STORAGE }>;

pub(super) fn from_boot(boot: &BootInfo) -> Result<Option<BoundStorageEndpoint>> {
    let pid = kagiroi_rt::process::getpid().map_err(|_| Error::PermissionDenied)?;
    let namespace = kagiroi_compat_rt::exo_namespace_query(0)
        .map_err(|_| Error::PermissionDenied)?
        .pid
        .raw();
    BoundStorageEndpoint::storage(boot, pid, namespace)
}
