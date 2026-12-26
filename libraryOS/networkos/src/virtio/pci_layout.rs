#[repr(C)]
pub(crate) struct VirtioPciCommonCfg {
    pub(super) device_feature_select: u32,
    pub(super) device_feature: u32,
    pub(super) driver_feature_select: u32,
    pub(super) driver_feature: u32,
    pub(super) msix_config: u16,
    pub(super) num_queues: u16,
    pub(super) device_status: u8,
    pub(super) config_generation: u8,
    pub(super) queue_select: u16,
    pub(super) queue_size: u16,
    pub(super) queue_msix_vector: u16,
    pub(super) queue_enable: u16,
    pub(super) queue_notify_off: u16,
    pub(super) queue_desc_lo: u32,
    pub(super) queue_desc_hi: u32,
    pub(super) queue_avail_lo: u32,
    pub(super) queue_avail_hi: u32,
    pub(super) queue_used_lo: u32,
    pub(super) queue_used_hi: u32,
}

#[repr(C)]
pub(crate) struct VirtioNetConfig {
    pub(super) mac: [u8; 6],
    pub(super) status: u16,
    pub(super) max_virtqueue_pairs: u16,
    pub(super) mtu: u16,
}
