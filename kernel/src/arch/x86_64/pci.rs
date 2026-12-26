use core::num::NonZeroU64;
use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use x86_64::instructions::{interrupts, port::Port};

/// PCIアクセス用のポートアドレス
const PCI_CONFIG_ADDRESS: u16 = 0xCF8;
const PCI_CONFIG_DATA: u16 = 0xCFC;

/// PCIコンフィグレーション空間のオフセット
const PCI_VENDOR_ID: u8 = 0x00;
const PCI_DEVICE_ID: u8 = 0x02;
const PCI_COMMAND: u8 = 0x04;
const PCI_REVISION_ID: u8 = 0x08;
const PCI_PROG_IF: u8 = 0x09;
const PCI_SUBCLASS: u8 = 0x0A;
const PCI_CLASS: u8 = 0x0B;
const PCI_HEADER_TYPE: u8 = 0x0E;
const PCI_BAR0: u8 = 0x10;
const PCI_BAR_COUNT: usize = 6;
const PCI_INTERRUPT_LINE: u8 = 0x3C;
const PCI_INTERRUPT_PIN: u8 = 0x3D;
/// 最大PCI情報保持数
const MAX_PCI_DEVICES: usize = 128;

/// PCI BAR resource kind.  Only an aperture issued by the PCI inventory may
/// be converted into an MMIO range token; consumers never derive authority
/// from the raw BAR address alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PciBarSpaceV2 {
    Io,
    Mmio32,
    Mmio64,
}

/// Exact BAR aperture discovered while address decoding is disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PciBarApertureV2 {
    bar_index: u8,
    base: u64,
    size: NonZeroU64,
    space: PciBarSpaceV2,
}

impl PciBarApertureV2 {
    fn new(bar_index: u8, base: u64, size: u64, space: PciBarSpaceV2) -> Option<Self> {
        let size = NonZeroU64::new(size)?;
        if base == 0
            || !size.get().is_power_of_two()
            || !base.is_multiple_of(size.get())
            || base.checked_add(size.get()).is_none()
        {
            return None;
        }
        if space == PciBarSpaceV2::Mmio32
            && base.checked_add(size.get())? > (u64::from(u32::MAX) + 1)
        {
            return None;
        }
        Some(Self {
            bar_index,
            base,
            size,
            space,
        })
    }
}

/// PCIデバイス情報構造体
#[derive(Debug, Clone, Copy)]
pub struct PciDeviceInfo {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision_id: u8,
    pub header_type: u8,
    pub interrupt_line: u8,
    pub interrupt_pin: u8,
    #[allow(
        dead_code,
        reason = "the checked address ranges; no x86_64 driver reads them yet"
    )]
    pub(crate) bar_apertures: [Option<PciBarApertureV2>; PCI_BAR_COUNT],
}

/// 静的なPCIデバイス情報の保存領域
static mut PCI_DEVICES: [PciDeviceInfo; MAX_PCI_DEVICES] = [PciDeviceInfo {
    bus: 0,
    device: 0,
    function: 0,
    vendor_id: 0,
    device_id: 0,
    class_code: 0,
    subclass: 0,
    prog_if: 0,
    revision_id: 0,
    header_type: 0,
    interrupt_line: 0,
    interrupt_pin: 0,
    bar_apertures: [None; PCI_BAR_COUNT],
}; MAX_PCI_DEVICES];

/// 検出されたPCIデバイスの数
static PCI_DEVICE_COUNT: AtomicUsize = AtomicUsize::new(0);

const PCI_INVENTORY_UNINITIALIZED_V2: u8 = 0;
const PCI_INVENTORY_INITIALIZING_V2: u8 = 1;
const PCI_INVENTORY_READY_V2: u8 = 2;
const PCI_INVENTORY_FAILED_CAPACITY_V2: u8 = 3;
const PCI_INVENTORY_FAILED_PROBE_RESTORE_V2: u8 = 4;

static PCI_INVENTORY_STATE_V2: AtomicU8 = AtomicU8::new(PCI_INVENTORY_UNINITIALIZED_V2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PciInventoryErrorV2 {
    CapacityExhausted,
    ProbeRestoreFailed,
    InitializationInProgress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PciInventoryBuildErrorV2 {
    CapacityExhausted,
}

/// Discovery deliberately has no device-activation authority.  COMMAND,
/// INTx, MSI and MSI-X programming remains disconnected until OrchestratorOS
/// can transfer an exact endpoint + IOMMU-domain + binding authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PciActivationStateV2 {
    DisabledEndpointDomainBindingAuthorityUnavailable,
}

pub(crate) const fn pci_activation_state_v2() -> PciActivationStateV2 {
    PciActivationStateV2::DisabledEndpointDomainBindingAuthorityUnavailable
}

static PCI_CONFIG_ACCESS_V2: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

/// The only owner allowed to issue raw CF8/CFC transactions.  Construction is
/// sealed inside `with_pci_config_transaction_v2`, which disables local IRQs
/// before taking the global cross-core lock.  This prevents both BDF tearing
/// and same-CPU interrupt reentry deadlock.
struct PciConfigTransactionV2 {
    _sealed: (),
}

impl PciConfigTransactionV2 {
    fn address(bus: u8, device: u8, func: u8, offset: u8) -> u32 {
        0x8000_0000
            | ((bus as u32) << 16)
            | ((device as u32) << 11)
            | ((func as u32) << 8)
            | ((offset as u32) & 0xfc)
    }

    fn read32(&mut self, bus: u8, device: u8, func: u8, offset: u8) -> u32 {
        unsafe {
            let mut addr_port = Port::<u32>::new(PCI_CONFIG_ADDRESS);
            addr_port.write(Self::address(bus, device, func, offset));
            let mut data_port = Port::<u32>::new(PCI_CONFIG_DATA);
            data_port.read()
        }
    }

    fn read16(&mut self, bus: u8, device: u8, func: u8, offset: u8) -> u16 {
        let value = self.read32(bus, device, func, offset & 0xfc);
        ((value >> ((offset & 2) * 8)) & 0xffff) as u16
    }

    fn read8(&mut self, bus: u8, device: u8, func: u8, offset: u8) -> u8 {
        let value = self.read32(bus, device, func, offset & 0xfc);
        ((value >> ((offset & 3) * 8)) & 0xff) as u8
    }
}

fn with_pci_config_transaction_v2<R>(
    operation: impl FnOnce(&mut PciConfigTransactionV2) -> R,
) -> R {
    interrupts::without_interrupts(|| {
        let _global_custody = PCI_CONFIG_ACCESS_V2.lock();
        operation(&mut PciConfigTransactionV2 { _sealed: () })
    })
}

/// PCIのコンフィグ空間読み取り（16ビット）
fn pci_config_read16(bus: u8, device: u8, func: u8, offset: u8) -> u16 {
    with_pci_config_transaction_v2(|config| config.read16(bus, device, func, offset))
}

/// PCIのコンフィグ空間読み取り（8ビット）
fn pci_config_read8(bus: u8, device: u8, func: u8, offset: u8) -> u8 {
    with_pci_config_transaction_v2(|config| config.read8(bus, device, func, offset))
}

fn header_bar_count_v2(header_type: u8) -> usize {
    match header_type & 0x7f {
        0 => 6,
        1 => 2,
        _ => 0,
    }
}

fn decoded_bar_identity_v2(low: u32, high: Option<u32>) -> Option<(u64, PciBarSpaceV2)> {
    if low == 0 || low == u32::MAX {
        return None;
    }
    if low & 1 != 0 {
        return Some((u64::from(low & 0xffff_fffc), PciBarSpaceV2::Io));
    }
    match (low >> 1) & 0x3 {
        0 => Some((u64::from(low & 0xffff_fff0), PciBarSpaceV2::Mmio32)),
        2 => Some((
            u64::from(low & 0xffff_fff0) | (u64::from(high?) << 32),
            PciBarSpaceV2::Mmio64,
        )),
        // Below-1MiB memory and reserved encodings are not admitted into the
        // current exact resource inventory.
        _ => None,
    }
}

fn bar_size_from_probe_mask_v2(
    space: PciBarSpaceV2,
    mask_low: u32,
    mask_high: Option<u32>,
) -> Option<u64> {
    let size = match space {
        PciBarSpaceV2::Io => {
            let mask = u64::from(mask_low & 0xffff_fffc);
            if mask == 0 {
                return None;
            }
            ((!mask) & u64::from(u32::MAX)).checked_add(1)?
        }
        PciBarSpaceV2::Mmio32 => {
            let mask = u64::from(mask_low & 0xffff_fff0);
            if mask == 0 {
                return None;
            }
            ((!mask) & u64::from(u32::MAX)).checked_add(1)?
        }
        PciBarSpaceV2::Mmio64 => {
            let mask = u64::from(mask_low & 0xffff_fff0) | (u64::from(mask_high?) << 32);
            (!mask).checked_add(1)?
        }
    };
    NonZeroU64::new(size)
        .filter(|size| size.get().is_power_of_two())
        .map(NonZeroU64::get)
}

#[cold]
#[track_caller]
fn pci_bar_probe_restore_fail_stop_v2() -> ! {
    PCI_INVENTORY_STATE_V2.store(PCI_INVENTORY_FAILED_PROBE_RESTORE_V2, Ordering::Release);
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::PlatformStopReason::X86PciBarProbeRestore,
        &[],
    );
}

/// Move-only mutation authority for one exact BAR size probe. Generic PCI
/// config writes are not exposed by `PciConfigTransactionV2`; this owner can
/// only disable decoding, write the probe mask, and restore the captured
/// COMMAND/BAR identity. Drop restores exact state on every early return.
struct PciBarProbeMutationV2<'a> {
    config: &'a mut PciConfigTransactionV2,
    bus: u8,
    device: u8,
    func: u8,
    offset: u8,
    original_low: u32,
    original_high: Option<u32>,
    original_command: u16,
    restored: bool,
}

impl PciBarProbeMutationV2<'_> {
    fn write32_raw(&mut self, offset: u8, value: u32) {
        unsafe {
            let mut addr_port = Port::<u32>::new(PCI_CONFIG_ADDRESS);
            addr_port.write(PciConfigTransactionV2::address(
                self.bus,
                self.device,
                self.func,
                offset,
            ));
            let mut data_port = Port::<u32>::new(PCI_CONFIG_DATA);
            data_port.write(value);
        }
    }

    fn write_command_raw(&mut self, value: u16) {
        unsafe {
            let mut addr_port = Port::<u32>::new(PCI_CONFIG_ADDRESS);
            addr_port.write(PciConfigTransactionV2::address(
                self.bus,
                self.device,
                self.func,
                PCI_COMMAND,
            ));
            // A 32-bit read/modify/write of COMMAND would write adjacent STATUS
            // W1C bits back as ones. Use the native 16-bit config lane.
            let mut data_port = Port::<u16>::new(PCI_CONFIG_DATA);
            data_port.write(value);
        }
    }

    fn disable_decode(&mut self) -> bool {
        let decode_disabled =
            self.original_command & !(PCI_COMMAND_IO_SPACE | PCI_COMMAND_MEMORY_SPACE);
        self.write_command_raw(decode_disabled);
        self.config
            .read16(self.bus, self.device, self.func, PCI_COMMAND)
            == decode_disabled
    }

    fn restore_exact(&mut self) {
        if self.restored {
            return;
        }
        if let Some(high) = self.original_high {
            self.write32_raw(self.offset + 4, high);
        }
        self.write32_raw(self.offset, self.original_low);
        if self
            .config
            .read32(self.bus, self.device, self.func, self.offset)
            != self.original_low
            || self.original_high.is_some_and(|high| {
                self.config
                    .read32(self.bus, self.device, self.func, self.offset + 4)
                    != high
            })
        {
            self.restored = true;
            pci_bar_probe_restore_fail_stop_v2();
        }
        self.write_command_raw(self.original_command);
        if self
            .config
            .read16(self.bus, self.device, self.func, PCI_COMMAND)
            != self.original_command
        {
            self.restored = true;
            pci_bar_probe_restore_fail_stop_v2();
        }
        self.restored = true;
    }

    fn probe_masks_and_restore(mut self) -> Option<(u32, Option<u32>)> {
        if !self.disable_decode() {
            return None;
        }
        self.write32_raw(self.offset, u32::MAX);
        if self.original_high.is_some() {
            self.write32_raw(self.offset + 4, u32::MAX);
        }
        let mask_low = self
            .config
            .read32(self.bus, self.device, self.func, self.offset);
        let mask_high = self.original_high.map(|_| {
            self.config
                .read32(self.bus, self.device, self.func, self.offset + 4)
        });
        self.restore_exact();
        Some((mask_low, mask_high))
    }
}

impl Drop for PciBarProbeMutationV2<'_> {
    fn drop(&mut self) {
        if !self.restored {
            self.restore_exact();
        }
    }
}

/// Probe one BAR under exact decode-disable/restore custody.  No resource
/// token escapes unless BAR contents and COMMAND are both restored exactly.
fn probe_bar_aperture_v2(
    bus: u8,
    device: u8,
    func: u8,
    bar_index: u8,
    available_bar_count: usize,
) -> (Option<PciBarApertureV2>, bool) {
    with_pci_config_transaction_v2(|config| {
        probe_bar_aperture_locked_v2(config, bus, device, func, bar_index, available_bar_count)
    })
}

fn probe_bar_aperture_locked_v2(
    config: &mut PciConfigTransactionV2,
    bus: u8,
    device: u8,
    func: u8,
    bar_index: u8,
    available_bar_count: usize,
) -> (Option<PciBarApertureV2>, bool) {
    let offset = PCI_BAR0 + bar_index * 4;
    let original_low = config.read32(bus, device, func, offset);
    let is_64bit = original_low & 1 == 0 && ((original_low >> 1) & 0x3) == 2;
    if is_64bit && usize::from(bar_index) + 1 >= available_bar_count {
        return (None, false);
    }
    let original_high = is_64bit.then(|| config.read32(bus, device, func, offset + 4));
    let Some((base, space)) = decoded_bar_identity_v2(original_low, original_high) else {
        return (None, is_64bit);
    };

    let original_command = config.read16(bus, device, func, PCI_COMMAND);
    let mutation = PciBarProbeMutationV2 {
        config,
        bus,
        device,
        func,
        offset,
        original_low,
        original_high,
        original_command,
        restored: false,
    };
    let Some((mask_low, mask_high)) = mutation.probe_masks_and_restore() else {
        return (None, is_64bit);
    };

    let aperture = bar_size_from_probe_mask_v2(space, mask_low, mask_high)
        .and_then(|size| PciBarApertureV2::new(bar_index, base, size, space));
    (aperture, is_64bit)
}

fn initialize_pci_inventory_v2() -> Result<(), PciInventoryBuildErrorV2> {
    let mut count = 0;

    for bus in 0..=255 {
        for dev in 0..32 {
            for func in 0..8 {
                let vendor_id = pci_config_read16(bus, dev, func, PCI_VENDOR_ID);
                if vendor_id == 0xFFFF {
                    continue;
                }

                if count >= MAX_PCI_DEVICES {
                    PCI_DEVICE_COUNT.store(0, Ordering::Release);
                    return Err(PciInventoryBuildErrorV2::CapacityExhausted);
                }

                let device_id = pci_config_read16(bus, dev, func, PCI_DEVICE_ID);
                let class_code = pci_config_read8(bus, dev, func, PCI_CLASS);
                let subclass = pci_config_read8(bus, dev, func, PCI_SUBCLASS);
                let prog_if = pci_config_read8(bus, dev, func, PCI_PROG_IF);
                let revision_id = pci_config_read8(bus, dev, func, PCI_REVISION_ID);
                let header_type = pci_config_read8(bus, dev, func, PCI_HEADER_TYPE);
                let interrupt_line = pci_config_read8(bus, dev, func, PCI_INTERRUPT_LINE);
                let interrupt_pin = pci_config_read8(bus, dev, func, PCI_INTERRUPT_PIN);

                // Header-type exact BAR inventory.  Each aperture is issued
                // only by the decode-disabled size probe above.
                let mut bar_apertures = [None; PCI_BAR_COUNT];
                let available_bar_count = header_bar_count_v2(header_type);
                let mut bar_idx = 0;
                while bar_idx < available_bar_count {
                    let (aperture, is_64bit) =
                        probe_bar_aperture_v2(bus, dev, func, bar_idx as u8, available_bar_count);
                    if let Some(aperture) = aperture {
                        bar_apertures[bar_idx] = Some(aperture);
                    }
                    if is_64bit {
                        // consume next BAR entry as part of the 64-bit BAR
                        bar_idx += 2;
                    } else {
                        bar_idx += 1;
                    }
                }
                unsafe {
                    PCI_DEVICES[count] = PciDeviceInfo {
                        bus,
                        device: dev,
                        function: func,
                        vendor_id,
                        device_id,
                        class_code,
                        subclass,
                        prog_if,
                        revision_id,
                        header_type,
                        interrupt_line,
                        interrupt_pin,
                        bar_apertures,
                    };
                }
                count += 1;
            }
        }
    }

    PCI_DEVICE_COUNT.store(count, Ordering::Release);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PciInventoryStateActionV2 {
    Initialize,
    Ready,
}

fn classify_pci_inventory_state_v2(
    state: u8,
) -> Result<PciInventoryStateActionV2, PciInventoryErrorV2> {
    match state {
        PCI_INVENTORY_UNINITIALIZED_V2 => Ok(PciInventoryStateActionV2::Initialize),
        PCI_INVENTORY_READY_V2 => Ok(PciInventoryStateActionV2::Ready),
        PCI_INVENTORY_INITIALIZING_V2 => Err(PciInventoryErrorV2::InitializationInProgress),
        PCI_INVENTORY_FAILED_CAPACITY_V2 => Err(PciInventoryErrorV2::CapacityExhausted),
        PCI_INVENTORY_FAILED_PROBE_RESTORE_V2 => Err(PciInventoryErrorV2::ProbeRestoreFailed),
        _ => Err(PciInventoryErrorV2::ProbeRestoreFailed),
    }
}

/// Establish the mutation-zero PCI resource inventory exactly once.  A
/// concurrent or same-owner re-entry is a finite typed rejection; callers do
/// not spin while another owner may be waiting on them.
pub(crate) fn ensure_pci_inventory_v2() -> Result<(), PciInventoryErrorV2> {
    match classify_pci_inventory_state_v2(PCI_INVENTORY_STATE_V2.load(Ordering::Acquire))? {
        PciInventoryStateActionV2::Ready => return Ok(()),
        PciInventoryStateActionV2::Initialize => {}
    }

    if let Err(observed) = PCI_INVENTORY_STATE_V2.compare_exchange(
        PCI_INVENTORY_UNINITIALIZED_V2,
        PCI_INVENTORY_INITIALIZING_V2,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        return match classify_pci_inventory_state_v2(observed)? {
            PciInventoryStateActionV2::Ready => Ok(()),
            PciInventoryStateActionV2::Initialize => {
                Err(PciInventoryErrorV2::InitializationInProgress)
            }
        };
    }

    match initialize_pci_inventory_v2() {
        Ok(()) => {
            PCI_INVENTORY_STATE_V2.store(PCI_INVENTORY_READY_V2, Ordering::Release);
            Ok(())
        }
        Err(PciInventoryBuildErrorV2::CapacityExhausted) => {
            PCI_INVENTORY_STATE_V2.store(PCI_INVENTORY_FAILED_CAPACITY_V2, Ordering::Release);
            Err(PciInventoryErrorV2::CapacityExhausted)
        }
    }
}

/// スキャンされたPCIデバイス情報を取得
pub fn get_pci_devices() -> &'static [PciDeviceInfo] {
    let count = PCI_DEVICE_COUNT.load(Ordering::Acquire);
    unsafe { &PCI_DEVICES[..count] }
}
const PCI_COMMAND_IO_SPACE: u16 = 1 << 0;
const PCI_COMMAND_MEMORY_SPACE: u16 = 1 << 1;
