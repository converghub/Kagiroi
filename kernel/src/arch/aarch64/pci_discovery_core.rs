//! Bounded DTB/ECAM discovery. These values describe hardware; they grant no
//! endpoint, BAR, interrupt, or DMA authority. The scanner has no write callback.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiscoveryError {
    InvalidDtb,
    UnsupportedTopology,
    MissingHost,
    MultipleHosts,
    InvalidEcam,
    InvalidAccess,
    InventoryFull,
    InvalidIommuTopology,
    InvalidInterruptTopology,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EcamHost {
    base: u64,
    length: u64,
    pub(crate) first_bus: u8,
    pub(crate) last_bus: u8,
    pub(crate) legacy_mmio: Option<(u64, u64)>,
    pub(crate) iommu: Option<PciIommuTopology>,
    pub(crate) interrupts: Option<PciInterruptTopology>,
}

impl EcamHost {
    fn new(base: u64, length: u64, first_bus: u32, last_bus: u32) -> Result<Self, DiscoveryError> {
        if first_bus > last_bus
            || last_bus > 255
            || base & 0xfffff != 0
            || base.checked_add(length).is_none()
            || length < (u64::from(last_bus - first_bus) + 1) << 20
        {
            return Err(DiscoveryError::InvalidEcam);
        }
        Ok(Self {
            base,
            length,
            first_bus: first_bus as u8,
            last_bus: last_bus as u8,
            legacy_mmio: None,
            iommu: None,
            interrupts: None,
        })
    }

    pub(crate) fn address(
        self,
        bus: u8,
        device: u8,
        function: u8,
        offset: u16,
        width: u16,
    ) -> Result<u64, DiscoveryError> {
        if bus < self.first_bus
            || bus > self.last_bus
            || device >= 32
            || function >= 8
            || !matches!(width, 1 | 2 | 4)
            || offset % width != 0
            || u32::from(offset) + u32::from(width) > 4096
        {
            return Err(DiscoveryError::InvalidAccess);
        }
        let relative = (u64::from(bus - self.first_bus) << 20)
            | (u64::from(device) << 15)
            | (u64::from(function) << 12)
            | u64::from(offset);
        if relative + u64::from(width) > self.length {
            return Err(DiscoveryError::InvalidAccess);
        }
        self.base
            .checked_add(relative)
            .ok_or(DiscoveryError::InvalidAccess)
    }

    /// Matches the early kernel Device mappings, not a claim of device authority.
    pub(crate) fn is_early_mapped(self) -> bool {
        let end = self.base + self.length; // validated by new
        (self.base >= 0x1000 && end <= 0x4000_0000)
            || (self.base >= 0x0040_0000_0000 && end <= 0x0040_4000_0000)
    }
}

/// Firmware-derived direct GIC SPI routing. This is topology, never an IRQ
/// resource, target selection, capability or permission to unmask a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PciInterruptRoute {
    pub(crate) controller: u32,
    pub(crate) intid: u32,
    pub(crate) trigger: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InterruptMapEntry {
    key: [u32; 4],
    route: PciInterruptRoute,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PciInterruptTopology {
    mask: [u32; 4],
    entries: [InterruptMapEntry; 128],
    count: usize,
}
#[derive(Clone, Copy, Default)]
struct InterruptController {
    phandle: u32,
    address_cells: usize,
}
impl PciInterruptTopology {
    fn parse(node: Node<'_>, controllers: &[InterruptController]) -> Result<Self, DiscoveryError> {
        let invalid = DiscoveryError::InvalidInterruptTopology;
        if node.address_cells != Some(&3u32.to_be_bytes()[..])
            || node.interrupt_cells != Some(&1u32.to_be_bytes()[..])
        {
            return Err(invalid);
        }
        let mask = node.interrupt_map_mask.ok_or(invalid)?;
        if mask.len() != 16 {
            return Err(invalid);
        }
        let mask = [
            word(mask, 0)?,
            word(mask, 4)?,
            word(mask, 8)?,
            word(mask, 12)?,
        ];
        if mask[0] & !0x00ff_ff00 != 0
            || mask[1] != 0
            || mask[2] != 0
            || !matches!(mask[3], 7 | u32::MAX)
        {
            return Err(invalid);
        }
        let bytes = node.interrupt_map.ok_or(invalid)?;
        if bytes.is_empty() || bytes.len() % 4 != 0 {
            return Err(invalid);
        }
        let mut out = Self {
            mask,
            entries: [InterruptMapEntry::default(); 128],
            count: 0,
        };
        let mut cursor = 0usize;
        while cursor < bytes.len() {
            let key = [
                word(bytes, cursor)?,
                word(bytes, cursor + 4)?,
                word(bytes, cursor + 8)?,
                word(bytes, cursor + 12)?,
            ];
            let phandle = word(bytes, cursor + 16)?;
            let controller = controllers
                .iter()
                .find(|c| c.phandle == phandle)
                .ok_or(invalid)?;
            let parent = cursor.checked_add(20).ok_or(invalid)?;
            for cell in 0..controller.address_cells {
                if word(bytes, parent + cell * 4)? != 0 {
                    return Err(invalid);
                }
            }
            let spec = parent
                .checked_add(controller.address_cells * 4)
                .ok_or(invalid)?;
            let kind = word(bytes, spec)?;
            let number = word(bytes, spec + 4)?;
            let trigger = word(bytes, spec + 8)?;
            if kind != 0
                || number > 987
                || !matches!(trigger, 1 | 4)
                || !(1..=4).contains(&key[3])
                || key.iter().zip(mask).any(|(k, m)| *k & !m != 0)
                || out.entries[..out.count].iter().any(|e| {
                    e.key == key
                        || (e.route.intid == number + 32
                            && (e.route.controller != phandle || e.route.trigger != trigger))
                })
                || out.count == out.entries.len()
            {
                return Err(invalid);
            }
            out.entries[out.count] = InterruptMapEntry {
                key,
                route: PciInterruptRoute {
                    controller: phandle,
                    intid: number + 32,
                    trigger,
                },
            };
            out.count += 1;
            cursor = spec.checked_add(12).ok_or(invalid)?;
        }
        Ok(out)
    }
    pub(crate) fn route(&self, header: PciHeader) -> Option<PciInterruptRoute> {
        if !(1..=4).contains(&header.interrupt_pin) {
            return None;
        }
        let key = [
            (u32::from(header.bus) << 16)
                | (u32::from(header.device) << 11)
                | (u32::from(header.function) << 8),
            0,
            0,
            u32::from(header.interrupt_pin),
        ];
        let key = core::array::from_fn(|i| key[i] & self.mask[i]);
        self.entries[..self.count]
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.route)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct IommuRidRange {
    rid_start: u32,
    endpoint_start: u32,
    length: u32,
}

/// Firmware routing metadata, not attach, DMA or capability authority. Only
/// PCI requester IDs are represented; MMIO devices cannot enter this lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PciIommuTopology {
    backend_rid: u16,
    ranges: [IommuRidRange; 8],
    count: usize,
    dma_coherent: bool,
}

impl PciIommuTopology {
    pub(crate) const fn dma_coherent(self) -> bool {
        self.dma_coherent
    }

    pub(crate) fn controller(self, headers: &[PciHeader]) -> Result<PciHeader, DiscoveryError> {
        self.validate_inventory(headers)?;
        headers
            .iter()
            .copied()
            .find(|h| h.requester_id() == self.backend_rid)
            .ok_or(DiscoveryError::InvalidIommuTopology)
    }

    fn parse(node: Node<'_>, parent: Node<'_>) -> Result<Self, DiscoveryError> {
        let invalid = DiscoveryError::InvalidIommuTopology;
        if !parent.has_compatible(b"pci-host-ecam-generic")
            || parent.address_cells != Some(&3u32.to_be_bytes()[..])
            || parent.size_cells != Some(&2u32.to_be_bytes()[..])
            || node.iommu_cells != Some(&1u32.to_be_bytes()[..])
        {
            return Err(invalid);
        }
        let phandle = node.exact_phandle()?.ok_or(invalid)?;
        let reg = node.reg.ok_or(invalid)?;
        if reg.len() != 20 || word(reg, 0)? & !0x00ff_ff00 != 0 || reg[4..].iter().any(|&b| b != 0)
        {
            return Err(invalid);
        }
        let backend_rid = (word(reg, 0)? >> 8) as u16;
        // A mask that aliases distinct requesters cannot establish exact
        // endpoint isolation. Both full-width encodings are identity on RIDs.
        if let Some(mask) = parent.iommu_map_mask {
            if mask.len() != 4 || !matches!(word(mask, 0)?, 0xffff | 0xffff_ffff) {
                return Err(invalid);
            }
        }
        let map = parent.iommu_map.ok_or(invalid)?;
        if map.is_empty() || map.len() % 16 != 0 || map.len() / 16 > 8 {
            return Err(invalid);
        }
        let mut topology = Self {
            backend_rid,
            ranges: [IommuRidRange::default(); 8],
            count: 0,
            dma_coherent: node.coherent()?,
        };
        for entry in map.chunks_exact(16) {
            let range = IommuRidRange {
                rid_start: word(entry, 0)?,
                endpoint_start: word(entry, 8)?,
                length: word(entry, 12)?,
            };
            let rid_end = u64::from(range.rid_start) + u64::from(range.length);
            let endpoint_end = u64::from(range.endpoint_start) + u64::from(range.length);
            if word(entry, 4)? != phandle
                || range.length == 0
                || rid_end > 0x1_0000
                || endpoint_end > 0x1_0000_0000
                || (u32::from(backend_rid) >= range.rid_start && u64::from(backend_rid) < rid_end)
            {
                return Err(invalid);
            }
            for previous in &topology.ranges[..topology.count] {
                if (u64::from(previous.rid_start) < rid_end
                    && u64::from(range.rid_start)
                        < u64::from(previous.rid_start) + u64::from(previous.length))
                    || (u64::from(previous.endpoint_start) < endpoint_end
                        && u64::from(range.endpoint_start)
                            < u64::from(previous.endpoint_start) + u64::from(previous.length))
                {
                    return Err(invalid);
                }
            }
            topology.ranges[topology.count] = range;
            topology.count += 1;
        }
        Ok(topology)
    }

    /// Cross-check firmware's exact BDF with the real ECAM header. Merely
    /// finding another virtio-IOMMU device never repairs a mismatched route.
    pub(crate) fn validate_inventory(self, headers: &[PciHeader]) -> Result<(), DiscoveryError> {
        match headers
            .iter()
            .find(|h| h.requester_id() == self.backend_rid)
        {
            Some(h)
                if h.vendor_id == 0x1af4 && h.device_id == 0x1057 && h.header_type & 0x7f == 0 =>
            {
                Ok(())
            }
            _ => Err(DiscoveryError::InvalidIommuTopology),
        }
    }

    pub(crate) fn endpoint_id(self, header: &PciHeader) -> Option<u32> {
        let rid = u32::from(header.requester_id());
        self.ranges[..self.count].iter().find_map(|r| {
            rid.checked_sub(r.rid_start)
                .filter(|&offset| offset < r.length)
                .map(|offset| r.endpoint_start + offset)
        })
    }
}

fn word(bytes: &[u8], offset: usize) -> Result<u32, DiscoveryError> {
    let b = bytes
        .get(offset..offset.checked_add(4).ok_or(DiscoveryError::InvalidDtb)?)
        .ok_or(DiscoveryError::InvalidDtb)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn cells(bytes: &[u8], count: u32) -> Result<u64, DiscoveryError> {
    match count {
        1 if bytes.len() == 4 => Ok(u64::from(word(bytes, 0)?)),
        2 if bytes.len() == 8 => {
            Ok((u64::from(word(bytes, 0)?) << 32) | u64::from(word(bytes, 4)?))
        }
        _ => Err(DiscoveryError::UnsupportedTopology),
    }
}

fn string(bytes: &[u8]) -> Result<&[u8], DiscoveryError> {
    let end = bytes
        .iter()
        .position(|&b| b == 0)
        .ok_or(DiscoveryError::InvalidDtb)?;
    Ok(&bytes[..end])
}

#[derive(Clone, Copy, Default)]
struct Node<'a> {
    memory: bool,
    memory_type: Option<&'a [u8]>,
    compatible: Option<&'a [u8]>,
    reg: Option<&'a [u8]>,
    buses: Option<&'a [u8]>,
    status: Option<&'a [u8]>,
    address_cells: Option<&'a [u8]>,
    size_cells: Option<&'a [u8]>,
    domain: Option<&'a [u8]>,
    ranges: Option<&'a [u8]>,
    phandle: Option<&'a [u8]>,
    linux_phandle: Option<&'a [u8]>,
    iommu_cells: Option<&'a [u8]>,
    iommu_map: Option<&'a [u8]>,
    iommu_map_mask: Option<&'a [u8]>,
    interrupt_cells: Option<&'a [u8]>,
    interrupt_controller: Option<&'a [u8]>,
    interrupt_map: Option<&'a [u8]>,
    interrupt_map_mask: Option<&'a [u8]>,
    children_started: bool,
    ancestor_disabled: bool,
    dma_coherent: Option<&'a [u8]>,
    dma_noncoherent: Option<&'a [u8]>,
    ancestor_coherent: bool,
}

impl Node<'_> {
    fn coherent(self) -> Result<bool, DiscoveryError> {
        if self.dma_coherent.is_some_and(|v| !v.is_empty())
            || self.dma_noncoherent.is_some_and(|v| !v.is_empty())
            || (self.dma_coherent.is_some() && self.dma_noncoherent.is_some())
        {
            return Err(DiscoveryError::InvalidDtb);
        }
        Ok(self.dma_noncoherent.is_none()
            && (self.dma_coherent.is_some() || self.ancestor_coherent))
    }

    fn has_compatible(self, value: &[u8]) -> bool {
        self.compatible
            .is_some_and(|c| c.split(|&b| b == 0).any(|s| s == value))
    }

    fn exact_phandle(self) -> Result<Option<u32>, DiscoveryError> {
        if let (Some(a), Some(b)) = (self.phandle, self.linux_phandle) {
            if a != b {
                return Err(DiscoveryError::InvalidDtb);
            }
        }
        match self.phandle.or(self.linux_phandle) {
            Some(p) if p.len() == 4 && !matches!(word(p, 0)?, 0 | u32::MAX) => {
                Ok(Some(word(p, 0)?))
            }
            Some(_) => Err(DiscoveryError::InvalidDtb),
            None => Ok(None),
        }
    }

    fn disabled(self) -> Result<bool, DiscoveryError> {
        Ok(self.ancestor_disabled
            || match self.status {
                None => false,
                Some(b"okay\0" | b"ok\0") => false,
                Some(s) if string(s)?.len() + 1 == s.len() => true,
                Some(_) => return Err(DiscoveryError::InvalidDtb),
            })
    }
}

/// Supports one root-attached generic ECAM host, as described by QEMU virt's
/// DTB. Nested address translation and multiple segments are explicit errors.
/// No fixed-address or malformed-DTB fallback exists.
#[cfg(test)]
pub(crate) fn parse_ecam_host(dtb: &[u8]) -> Result<EcamHost, DiscoveryError> {
    parse_virt_hardware(dtb).map(|(host, _)| host)
}

/// Use extra whole GiB windows only within a single contiguous QEMU virt RAM bank.
/// Keep the previous memory layout when firmware has a reserved-memory subtree,
/// an intersecting or malformed reservation, or ambiguous RAM nodes.
pub(crate) fn parse_virt_hardware(
    dtb: &[u8],
) -> Result<(EcamHost, Option<super::virt_ram::ExtraRamRange>), DiscoveryError> {
    if dtb.len() < 40
        || dtb.len() > 2 * 1024 * 1024
        || word(dtb, 0)? != 0xd00d_feed
        || word(dtb, 4)? as usize != dtb.len()
        || word(dtb, 20)? < 17
        || word(dtb, 24)? > 17
    {
        return Err(DiscoveryError::InvalidDtb);
    }
    let structure_start = word(dtb, 8)? as usize;
    let strings_start = word(dtb, 12)? as usize;
    let structure_end = structure_start
        .checked_add(word(dtb, 36)? as usize)
        .ok_or(DiscoveryError::InvalidDtb)?;
    let strings_end = strings_start
        .checked_add(word(dtb, 32)? as usize)
        .ok_or(DiscoveryError::InvalidDtb)?;
    if structure_start < 40
        || strings_start < 40
        || structure_start % 4 != 0
        || structure_end > dtb.len()
        || strings_end > dtb.len()
        || (structure_start < strings_end && strings_start < structure_end)
    {
        return Err(DiscoveryError::InvalidDtb);
    }
    let structure = &dtb[structure_start..structure_end];
    let strings = &dtb[strings_start..strings_end];
    let mut stack = [Node::default(); 32];
    let mut depth = 0;
    let mut cursor = 0;
    let mut saw_root = false;
    let mut ram_nodes = 0usize;
    let mut contiguous_ram = None;
    let mut reserved_subtree = false;
    let mut host = None;
    let mut iommu = None;
    let mut host_has_iommu_map = false;
    let mut interrupt_host = None;
    let mut interrupt_controllers = [InterruptController::default(); 8];
    let mut interrupt_controller_count = 0;
    let mut phandles = [0u32; 256];
    let mut phandle_count = 0;
    loop {
        let token = word(structure, cursor)?;
        cursor += 4;
        match token {
            1 => {
                if depth == stack.len() || (depth == 0 && saw_root) {
                    return Err(DiscoveryError::InvalidDtb);
                }
                let name = string(structure.get(cursor..).ok_or(DiscoveryError::InvalidDtb)?)?;
                if depth == 0 && !name.is_empty() {
                    return Err(DiscoveryError::InvalidDtb);
                }
                cursor = (cursor + name.len() + 4) & !3;
                if cursor > structure.len() {
                    return Err(DiscoveryError::InvalidDtb);
                }
                let disabled = if depth == 0 {
                    false
                } else {
                    stack[depth - 1].children_started = true;
                    stack[depth - 1].disabled()?
                };
                if depth == 1
                    && (name == b"reserved-memory" || name.starts_with(b"reserved-memory@"))
                {
                    reserved_subtree = true;
                }
                stack[depth] = Node {
                    memory: depth == 1 && (name == b"memory" || name.starts_with(b"memory@")),
                    ancestor_disabled: disabled,
                    ancestor_coherent: if depth == 0 {
                        false
                    } else {
                        stack[depth - 1].coherent()?
                    },
                    ..Node::default()
                };
                depth += 1;
                saw_root = true;
            }
            2 => {
                if depth == 0 {
                    return Err(DiscoveryError::InvalidDtb);
                }
                let node = stack[depth - 1];
                if depth == 2 && (node.memory || node.memory_type == Some(b"memory\0")) {
                    ram_nodes += 1;
                    if node.memory
                        && !node.disabled()?
                        && node.memory_type == Some(b"memory\0")
                        && stack[0].address_cells == Some(&2u32.to_be_bytes())
                        && stack[0].size_cells == Some(&2u32.to_be_bytes())
                        && let Some(reg) = node.reg.filter(|reg| reg.len() == 16)
                    {
                        contiguous_ram = super::virt_ram::ExtraRamRange::from_firmware(
                            cells(&reg[..8], 2)?,
                            cells(&reg[8..], 2)?,
                        );
                    }
                }
                if let Some(phandle) = node.exact_phandle()? {
                    if phandles[..phandle_count].contains(&phandle) {
                        return Err(DiscoveryError::InvalidDtb);
                    }
                    *phandles
                        .get_mut(phandle_count)
                        .ok_or(DiscoveryError::InventoryFull)? = phandle;
                    phandle_count += 1;
                }
                if let Some(compatible) = node.compatible {
                    if compatible.last() != Some(&0) {
                        return Err(DiscoveryError::InvalidDtb);
                    }
                    if compatible
                        .split(|&b| b == 0)
                        .any(|s| s == b"pci-host-ecam-generic")
                        && !node.disabled()?
                    {
                        if depth != 2 {
                            return Err(DiscoveryError::UnsupportedTopology);
                        }
                        if host.is_some() {
                            return Err(DiscoveryError::MultipleHosts);
                        }
                        if let Some(domain) = node.domain {
                            if domain.len() != 4 || word(domain, 0)? != 0 {
                                return Err(DiscoveryError::UnsupportedTopology);
                            }
                        }
                        let root = stack[0];
                        let a = root
                            .address_cells
                            .ok_or(DiscoveryError::UnsupportedTopology)?;
                        let s = root.size_cells.ok_or(DiscoveryError::UnsupportedTopology)?;
                        if a.len() != 4 || s.len() != 4 {
                            return Err(DiscoveryError::InvalidDtb);
                        }
                        let a = word(a, 0)?;
                        let s = word(s, 0)?;
                        if !(1..=2).contains(&a) || !(1..=2).contains(&s) {
                            return Err(DiscoveryError::UnsupportedTopology);
                        }
                        let reg = node.reg.ok_or(DiscoveryError::InvalidDtb)?;
                        if reg.len() != ((a + s) * 4) as usize {
                            return Err(DiscoveryError::InvalidDtb);
                        }
                        let base = cells(&reg[..a as usize * 4], a)?;
                        let length = cells(&reg[a as usize * 4..], s)?;
                        // Require an explicit finite bus range for this initial adapter.
                        let buses = node.buses.ok_or(DiscoveryError::UnsupportedTopology)?;
                        if buses.len() != 8 {
                            return Err(DiscoveryError::InvalidDtb);
                        }
                        let mut parsed =
                            EcamHost::new(base, length, word(buses, 0)?, word(buses, 4)?)?;
                        host_has_iommu_map = node.iommu_map.is_some();
                        if node.interrupt_map.is_some() || node.interrupt_map_mask.is_some() {
                            interrupt_host = Some(node);
                        }
                        // Existing xHCI diagnostic caller supports only identity-translated
                        // 32-bit non-prefetchable memory in the early Device mapping.
                        // This optional aperture is never an authority grant.
                        if node.address_cells == Some(&3u32.to_be_bytes()[..])
                            && node.size_cells == Some(&2u32.to_be_bytes()[..])
                        {
                            if let Some(ranges) = node.ranges {
                                let stride = (3 + a as usize + 2) * 4;
                                if ranges.len() % stride != 0 {
                                    return Err(DiscoveryError::InvalidDtb);
                                }
                                for range in ranges.chunks_exact(stride) {
                                    let kind = word(range, 0)?;
                                    let child = cells(&range[4..12], 2)?;
                                    let parent = cells(&range[12..12 + a as usize * 4], a)?;
                                    let size = cells(&range[12 + a as usize * 4..], 2)?;
                                    let end = parent
                                        .checked_add(size)
                                        .ok_or(DiscoveryError::InvalidDtb)?;
                                    if kind == 0x0200_0000
                                        && child == parent
                                        && parent >= 0x1000
                                        && end <= 0x4000_0000
                                        && size != 0
                                    {
                                        if parsed.legacy_mmio.replace((parent, end)).is_some() {
                                            return Err(DiscoveryError::UnsupportedTopology);
                                        }
                                    }
                                }
                            }
                        }
                        host = Some(parsed);
                    }
                    if node.has_compatible(b"virtio,pci-iommu") && !node.disabled()? {
                        if depth != 3 || iommu.is_some() {
                            return Err(DiscoveryError::InvalidIommuTopology);
                        }
                        iommu = Some(PciIommuTopology::parse(node, stack[depth - 2])?);
                    }
                    if (node.has_compatible(b"arm,gic-v3")
                        || node.has_compatible(b"arm,cortex-a15-gic")
                        || node.has_compatible(b"arm,gic-400"))
                        && !node.disabled()?
                    {
                        let invalid = DiscoveryError::InvalidInterruptTopology;
                        // The current GIC mechanism is the QEMU-virt distributor.
                        // A controller with another actual aperture is unsupported.
                        let reg = node.reg.ok_or(invalid)?;
                        if depth != 2
                            || stack[0].address_cells != Some(&2u32.to_be_bytes()[..])
                            || stack[0].size_cells != Some(&2u32.to_be_bytes()[..])
                            || reg.len() < 16
                            || reg.len() % 16 != 0
                            || cells(&reg[..8], 2)? != 0x0800_0000
                            || cells(&reg[8..16], 2)? < 0x10000
                            || node.interrupt_controller != Some(&[][..])
                            || node.interrupt_cells != Some(&3u32.to_be_bytes()[..])
                        {
                            return Err(invalid);
                        }
                        let address_cells = match node.address_cells {
                            None => 0,
                            Some(v) if v.len() == 4 && word(v, 0)? <= 2 => word(v, 0)? as usize,
                            _ => return Err(invalid),
                        };
                        let slot = interrupt_controllers
                            .get_mut(interrupt_controller_count)
                            .ok_or(invalid)?;
                        *slot = InterruptController {
                            phandle: node.exact_phandle()?.ok_or(invalid)?,
                            address_cells,
                        };
                        interrupt_controller_count += 1;
                    }
                }
                depth -= 1;
            }
            3 => {
                if depth == 0 || stack[depth - 1].children_started {
                    return Err(DiscoveryError::InvalidDtb);
                }
                let length = word(structure, cursor)? as usize;
                let name_offset = word(structure, cursor + 4)? as usize;
                cursor += 8;
                let end = cursor
                    .checked_add(length)
                    .ok_or(DiscoveryError::InvalidDtb)?;
                let value = structure
                    .get(cursor..end)
                    .ok_or(DiscoveryError::InvalidDtb)?;
                cursor = (end + 3) & !3;
                if cursor > structure.len() {
                    return Err(DiscoveryError::InvalidDtb);
                }
                let name = string(
                    strings
                        .get(name_offset..)
                        .ok_or(DiscoveryError::InvalidDtb)?,
                )?;
                let node = &mut stack[depth - 1];
                let field = match name {
                    b"device_type" if depth == 2 => Some(&mut node.memory_type),
                    b"compatible" => Some(&mut node.compatible),
                    b"reg" => Some(&mut node.reg),
                    b"bus-range" => Some(&mut node.buses),
                    b"status" => Some(&mut node.status),
                    b"#address-cells" => Some(&mut node.address_cells),
                    b"#size-cells" => Some(&mut node.size_cells),
                    b"linux,pci-domain" => Some(&mut node.domain),
                    b"ranges" => Some(&mut node.ranges),
                    b"phandle" => Some(&mut node.phandle),
                    b"linux,phandle" => Some(&mut node.linux_phandle),
                    b"#iommu-cells" => Some(&mut node.iommu_cells),
                    b"iommu-map" => Some(&mut node.iommu_map),
                    b"iommu-map-mask" => Some(&mut node.iommu_map_mask),
                    b"#interrupt-cells" => Some(&mut node.interrupt_cells),
                    b"interrupt-controller" => Some(&mut node.interrupt_controller),
                    b"interrupt-map" => Some(&mut node.interrupt_map),
                    b"interrupt-map-mask" => Some(&mut node.interrupt_map_mask),
                    b"dma-coherent" => Some(&mut node.dma_coherent),
                    b"dma-noncoherent" => Some(&mut node.dma_noncoherent),
                    _ => None,
                };
                if let Some(field) = field {
                    if field.replace(value).is_some() {
                        return Err(DiscoveryError::InvalidDtb);
                    }
                }
            }
            4 => {}
            9 if depth == 0 && saw_root && cursor == structure.len() => {
                let mut host = host.ok_or(DiscoveryError::MissingHost)?;
                if host_has_iommu_map && iommu.is_none() {
                    return Err(DiscoveryError::InvalidIommuTopology);
                }
                host.iommu = iommu;
                host.interrupts = interrupt_host
                    .map(|node| {
                        PciInterruptTopology::parse(
                            node,
                            &interrupt_controllers[..interrupt_controller_count],
                        )
                    })
                    .transpose()?;
                let extra_ram = contiguous_ram.filter(|range| {
                    ram_nodes == 1
                        && !reserved_subtree
                        && extra_ram_unreserved(
                            dtb,
                            structure_start.min(strings_start),
                            range.end(),
                        )
                });
                return Ok((host, extra_ram));
            }
            _ => return Err(DiscoveryError::InvalidDtb),
        }
    }
}

fn extra_ram_unreserved(dtb: &[u8], first_block: usize, ram_end: u64) -> bool {
    let Some(offset) = dtb.get(16..20) else {
        return false;
    };
    let start = u32::from_be_bytes(offset.try_into().unwrap()) as usize;
    if start < 40 || start % 8 != 0 {
        return false;
    }
    let Some(reservations) = dtb.get(start..first_block) else {
        return false;
    };
    for pair in reservations.chunks_exact(16) {
        let base = u64::from_be_bytes(pair[..8].try_into().unwrap());
        let len = u64::from_be_bytes(pair[8..].try_into().unwrap());
        if base == 0 && len == 0 {
            return true;
        }
        let Some(end) = base.checked_add(len) else {
            return false;
        };
        if len == 0 || (base < ram_end && end > super::virt_ram::EXTRA_START) {
            return false;
        }
    }
    false
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PciHeader {
    pub(crate) bus: u8,
    pub(crate) device: u8,
    pub(crate) function: u8,
    pub(crate) vendor_id: u16,
    pub(crate) device_id: u16,
    pub(crate) class_revision: u32,
    pub(crate) header_type: u8,
    pub(crate) interrupt_pin: u8,
}

impl PciHeader {
    fn requester_id(self) -> u16 {
        (u16::from(self.bus) << 8) | (u16::from(self.device) << 3) | u16::from(self.function)
    }
}

pub(crate) fn scan_headers(
    host: EcamHost,
    output: &mut [PciHeader],
    mut read: impl FnMut(u64) -> Result<u32, DiscoveryError>,
) -> Result<usize, DiscoveryError> {
    let mut count = 0;
    for bus in host.first_bus..=host.last_bus {
        for device in 0..32 {
            let id = read(host.address(bus, device, 0, 0, 4)?)?;
            if id as u16 == 0xffff {
                continue;
            }
            let header = read(host.address(bus, device, 0, 12, 4)?)?;
            let functions = if header & 0x0080_0000 != 0 { 8 } else { 1 };
            for function in 0..functions {
                let id = if function == 0 {
                    id
                } else {
                    read(host.address(bus, device, function, 0, 4)?)?
                };
                if id as u16 == 0xffff {
                    continue;
                }
                let header = if function == 0 {
                    header
                } else {
                    read(host.address(bus, device, function, 12, 4)?)?
                };
                let class_revision = read(host.address(bus, device, function, 8, 4)?)?;
                let interrupt_pin =
                    (read(host.address(bus, device, function, 0x3c, 4)?)? >> 8) as u8;
                let slot = output.get_mut(count).ok_or(DiscoveryError::InventoryFull)?;
                *slot = PciHeader {
                    bus,
                    device,
                    function,
                    vendor_id: id as u16,
                    device_id: (id >> 16) as u16,
                    class_revision,
                    header_type: (header >> 16) as u8,
                    interrupt_pin,
                };
                count += 1;
            }
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::{DiscoveryError, EcamHost, PciHeader, parse_ecam_host, scan_headers};
    use alloc::vec;
    use alloc::vec::Vec;

    #[derive(Default)]
    struct Dtb {
        structure: Vec<u8>,
        strings: Vec<u8>,
    }

    impl Dtb {
        fn token(&mut self, token: u32) {
            self.structure.extend(token.to_be_bytes());
        }
        fn begin(&mut self, name: &[u8]) {
            self.token(1);
            self.structure.extend(name);
            self.structure.push(0);
            while self.structure.len() % 4 != 0 {
                self.structure.push(0);
            }
        }
        fn property(&mut self, name: &[u8], data: &[u8]) {
            self.token(3);
            self.token(data.len() as u32);
            self.token(self.strings.len() as u32);
            self.strings.extend(name);
            self.strings.push(0);
            self.structure.extend(data);
            while self.structure.len() % 4 != 0 {
                self.structure.push(0);
            }
        }
        fn values(&mut self, name: &[u8], values: &[u32]) {
            self.property(
                name,
                &values
                    .iter()
                    .flat_map(|v| v.to_be_bytes())
                    .collect::<Vec<_>>(),
            );
        }
        fn root() -> Self {
            let mut dtb = Self::default();
            dtb.begin(b"");
            dtb.property(b"dma-coherent", &[]);
            dtb.values(b"#address-cells", &[2]);
            dtb.values(b"#size-cells", &[2]);
            dtb
        }
        fn host(&mut self, first: u32, last: u32) {
            self.begin(b"pcie@4010000000");
            self.property(b"compatible", b"pci-host-ecam-generic\0");
            self.values(b"reg", &[0x40, 0x1000_0000, 0, 0x1000_0000]);
            self.values(b"bus-range", &[first, last]);
            self.values(b"#address-cells", &[3]);
            self.values(b"#size-cells", &[2]);
            self.values(
                b"ranges",
                &[0x0200_0000, 0, 0x1000_0000, 0, 0x1000_0000, 0, 0x2eff_0000],
            );
        }
        fn finish(mut self) -> Vec<u8> {
            self.token(2);
            self.token(9);
            let strings_offset = 56 + self.structure.len();
            let total = strings_offset + self.strings.len();
            let header = [
                0xd00d_feed,
                total as u32,
                56,
                strings_offset as u32,
                40,
                17,
                16,
                0,
                self.strings.len() as u32,
                self.structure.len() as u32,
            ];
            let mut bytes: Vec<_> = header.iter().flat_map(|v| v.to_be_bytes()).collect();
            bytes.extend([0u8; 16]);
            bytes.extend(self.structure);
            bytes.extend(self.strings);
            bytes
        }
    }

    #[test]
    fn extra_ram_requires_one_enabled_unreserved_firmware_bank() {
        fn hardware(bytes: u64, banks: usize, reserve: bool, disabled: bool) -> Vec<u8> {
            let mut dtb = Dtb::root();
            for _ in 0..banks {
                dtb.begin(b"memory@40000000");
                dtb.property(b"device_type", b"memory\0");
                dtb.values(
                    b"reg",
                    &[0, 0x4000_0000, (bytes >> 32) as u32, bytes as u32],
                );
                if disabled {
                    dtb.property(b"status", b"disabled\0");
                }
                dtb.token(2);
            }
            if reserve {
                dtb.begin(b"reserved-memory");
                dtb.token(2);
            }
            dtb.host(0, 255);
            dtb.token(2);
            dtb.finish()
        }
        let three = 3 << 30;
        let eight = 8 << 30;
        for size in [three, 4 << 30, eight] {
            let bank = super::parse_virt_hardware(&hardware(size, 1, false, false))
                .unwrap()
                .1
                .unwrap();
            assert_eq!(bank.end(), (1 << 30) + size);
        }
        for dtb in [
            hardware(0x8000_0000, 1, false, false),
            hardware(eight + 4096, 1, false, false),
            hardware(three, 2, false, false),
            hardware(three, 1, true, false),
            hardware(three, 1, false, true),
        ] {
            assert!(super::parse_virt_hardware(&dtb).unwrap().1.is_none());
        }
        for base in [0xc100_0000, 0x1_8000_0000, (9u64 << 30) - 4096] {
            let mut reserved = hardware(eight, 1, false, false);
            reserved[40..48].copy_from_slice(&base.to_be_bytes());
            reserved[48..56].copy_from_slice(&4096u64.to_be_bytes());
            assert!(super::parse_virt_hardware(&reserved).unwrap().1.is_none());
        }
    }

    fn fixture() -> Vec<u8> {
        let mut dtb = Dtb::root();
        dtb.host(0, 255);
        dtb.token(2);
        dtb.finish()
    }

    fn irq_fixture(
        map: &[u32],
        mask: Option<&[u32]>,
        before: bool,
        change: impl FnOnce(&mut Dtb),
    ) -> Vec<u8> {
        fn controller(d: &mut Dtb) {
            d.begin(b"intc@8000000");
            d.property(b"compatible", b"arm,gic-v3\0");
            d.property(b"interrupt-controller", &[]);
            d.values(b"#interrupt-cells", &[3]);
            d.values(b"#address-cells", &[2]);
            d.values(
                b"reg",
                &[0, 0x0800_0000, 0, 0x10000, 0, 0x080a_0000, 0, 0xf60000],
            );
            d.values(b"phandle", &[9]);
            d.token(2);
        }
        let mut d = Dtb::root();
        if before {
            controller(&mut d);
        }
        d.host(0, 255);
        d.values(b"#interrupt-cells", &[1]);
        d.values(b"interrupt-map", map);
        if let Some(mask) = mask {
            d.values(b"interrupt-map-mask", mask);
        }
        change(&mut d);
        d.token(2);
        if !before {
            controller(&mut d);
        }
        d.finish()
    }

    fn irq_map() -> Vec<u32> {
        (0..4u32)
            .flat_map(|device| {
                (1..=4u32).flat_map(move |pin| {
                    [
                        device << 11,
                        0,
                        0,
                        pin,
                        9,
                        0,
                        0,
                        0,
                        3 + (device + pin - 1) % 4,
                        4,
                    ]
                })
            })
            .collect()
    }

    #[test]
    fn pci_interrupt_routes_use_exact_firmware_mask_real_pin_and_shared_line_trigger() {
        for before in [false, true] {
            let bytes = irq_fixture(&irq_map(), Some(&[0x1800, 0, 0, 7]), before, |_| {});
            let host = parse_ecam_host(&bytes).unwrap();
            let routes = host.interrupts.unwrap();
            for device in 0..32u8 {
                for pin in 1..=4u8 {
                    let h = PciHeader {
                        device,
                        interrupt_pin: pin,
                        ..PciHeader::default()
                    };
                    let r = routes.route(h).unwrap();
                    assert_eq!(r.controller, 9);
                    assert_eq!(r.intid, 35 + (u32::from(device) + u32::from(pin) - 1) % 4);
                    assert_eq!(r.trigger, 4);
                }
            }
            for pin in [0, 5, 255] {
                assert!(
                    routes
                        .route(PciHeader {
                            interrupt_pin: pin,
                            ..PciHeader::default()
                        })
                        .is_none()
                );
            }
            let h = PciHeader {
                device: 0,
                interrupt_pin: 1,
                ..PciHeader::default()
            };
            assert_eq!(routes.route(h), routes.route(PciHeader { device: 4, ..h }));
        }
        assert!(parse_ecam_host(&fixture()).unwrap().interrupts.is_none());
    }

    #[test]
    fn pci_interrupt_routing_rejects_missing_truncated_ambiguous_and_non_gic_routes() {
        let map = irq_map();
        for mode in 0..13 {
            let mut m = map.clone();
            let mut mask = [0x1800, 0, 0, 7];
            match mode {
                0 => m[4] = 10,
                1 => m[7] = 1,
                2 => m[8] = 988,
                3 => m[9] = 2,
                4 => m[5] = 1,
                5 => m.extend_from_slice(&map[..10]),
                6 => m[3] = 0,
                7 => m[0] = 0x100,
                8 => mask[1] = 1,
                9 => mask[3] = 3,
                10 => m[19] = 1,
                11 => {
                    m.pop();
                }
                _ => m.clear(),
            }
            assert!(
                parse_ecam_host(&irq_fixture(&m, Some(&mask), false, |_| {})).is_err(),
                "mode {mode}"
            );
        }
        assert!(parse_ecam_host(&irq_fixture(&map, None, false, |_| {})).is_err());
        // A missing real pin route cannot be inferred from another device.
        let host = parse_ecam_host(&irq_fixture(
            &map[..10],
            Some(&[0x00ffff00, 0, 0, 7]),
            false,
            |_| {},
        ))
        .unwrap();
        assert!(
            host.interrupts
                .unwrap()
                .route(PciHeader {
                    device: 1,
                    interrupt_pin: 1,
                    ..PciHeader::default()
                })
                .is_none()
        );
        let bytes = irq_fixture(&map, Some(&[0x1800, 0, 0, 7]), false, |_| {});
        for len in 0..bytes.len() {
            assert!(parse_ecam_host(&bytes[..len]).is_err());
        }
    }

    #[test]
    fn pci_dtb_produces_actual_ecam_and_legacy_aperture_without_grants() {
        let host = parse_ecam_host(&fixture()).unwrap();
        assert_eq!(host.base, 0x0040_1000_0000);
        assert_eq!(host.legacy_mmio, Some((0x1000_0000, 0x3eff_0000)));
        assert!(host.is_early_mapped());
        assert_eq!(host.address(255, 31, 7, 4092, 4), Ok(0x0040_1fff_fffc));
    }

    #[test]
    fn pci_ecam_first_bus_is_base_not_an_absolute_bus_offset() {
        let mut dtb = Dtb::root();
        dtb.host(32, 63);
        dtb.token(2);
        let host = parse_ecam_host(&dtb.finish()).unwrap();
        assert_eq!(host.address(32, 0, 0, 0, 4), Ok(host.base));
        assert_eq!(host.address(33, 2, 3, 0x14, 4), Ok(host.base + 0x0011_3014));
        for args in [
            (31, 0, 0, 0, 4),
            (64, 0, 0, 0, 4),
            (32, 32, 0, 0, 4),
            (32, 0, 8, 0, 4),
            (32, 0, 0, 1, 4),
            (32, 0, 0, 4096, 4),
            (32, 0, 0, 0, 3),
        ] {
            assert_eq!(
                host.address(args.0, args.1, args.2, args.3, args.4),
                Err(DiscoveryError::InvalidAccess)
            );
        }
        assert_eq!(host.address(32, 0, 0, 2, 2), Ok(host.base + 2));
    }

    #[test]
    fn pci_dtb_rejects_duplicate_conflicting_missing_and_unsupported_hosts() {
        let mut dtb = Dtb::root();
        dtb.host(0, 255);
        dtb.values(b"bus-range", &[1, 2]);
        dtb.token(2);
        assert_eq!(
            parse_ecam_host(&dtb.finish()),
            Err(DiscoveryError::InvalidDtb)
        );
        let mut dtb = Dtb::root();
        dtb.host(0, 255);
        dtb.token(2);
        dtb.host(0, 255);
        dtb.token(2);
        assert_eq!(
            parse_ecam_host(&dtb.finish()),
            Err(DiscoveryError::MultipleHosts)
        );
        let mut dtb = Dtb::root();
        dtb.begin(b"bridge");
        dtb.host(0, 255);
        dtb.token(2);
        dtb.token(2);
        assert_eq!(
            parse_ecam_host(&dtb.finish()),
            Err(DiscoveryError::UnsupportedTopology)
        );
        let mut dtb = Dtb::root();
        dtb.host(0, 255);
        dtb.property(b"status", b"disabled\0");
        dtb.token(2);
        assert_eq!(
            parse_ecam_host(&dtb.finish()),
            Err(DiscoveryError::MissingHost)
        );
        let mut dtb = Dtb::root();
        dtb.host(2, 1);
        dtb.token(2);
        assert_eq!(
            parse_ecam_host(&dtb.finish()),
            Err(DiscoveryError::InvalidEcam)
        );
        let mut dtb = Dtb::root();
        dtb.host(0, 256);
        dtb.token(2);
        assert_eq!(
            parse_ecam_host(&dtb.finish()),
            Err(DiscoveryError::InvalidEcam)
        );
    }

    #[test]
    fn pci_dtb_bounds_all_header_and_property_lengths_without_panics() {
        let bytes = fixture();
        for offset in (0..bytes.len().saturating_sub(3)).step_by(4) {
            for value in [0, 0xffff_ffff, 0x8000_0000] {
                let mut malformed = bytes.clone();
                malformed[offset..offset + 4].copy_from_slice(&u32::to_be_bytes(value));
                let _ = parse_ecam_host(&malformed);
            }
        }
    }

    #[test]
    fn pci_ecam_rejects_overflow_short_region_and_unmapped_region() {
        assert_eq!(
            EcamHost::new(u64::MAX & !0xfffff, 0x200000, 0, 0),
            Err(DiscoveryError::InvalidEcam)
        );
        assert_eq!(
            EcamHost::new(0x1000_0000, 0x100000, 0, 1),
            Err(DiscoveryError::InvalidEcam)
        );
        assert!(
            !EcamHost::new(0x4000_0000, 0x100000, 0, 0)
                .unwrap()
                .is_early_mapped()
        );
        assert!(
            !EcamHost::new(0x0040_4000_0000, 0x100000, 0, 0)
                .unwrap()
                .is_early_mapped()
        );
    }

    #[test]
    fn pci_read_only_scanner_preserves_bdf_and_multifunction_identity() {
        let host = EcamHost::new(0x1000_0000, 0x100000, 7, 7).unwrap();
        let mut output = [PciHeader::default(); 4];
        let mut reads = Vec::new();
        let count = scan_headers(host, &mut output, |address| {
            let offset = address - host.base;
            reads.push(offset);
            Ok(match offset {
                0 => 0x1041_1af4,
                12 => 0x0080_0000,
                8 => 0x0200_0001,
                0x3c => 0x100,
                0x3000 => 0x1057_1af4,
                0x300c => 0,
                0x3008 => 0x0880_0002,
                0x303c => 0x400,
                _ => u32::MAX,
            })
        })
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(output[0].bus, 7);
        assert_eq!(output[1].function, 3);
        assert_eq!(output[1].device_id, 0x1057);
        assert_eq!(output[0].interrupt_pin, 1);
        assert_eq!(output[1].interrupt_pin, 4);
        assert!(reads.iter().all(|o| matches!(o & 4095, 0 | 8 | 12 | 0x3c)));
        assert!(!reads.contains(&0x9000)); // missing device 1 never probes extra functions
    }

    #[test]
    fn pci_scanner_rejects_capacity_and_transport_failure() {
        let host = EcamHost::new(0x1000_0000, 0x100000, 0, 0).unwrap();
        assert_eq!(
            scan_headers(host, &mut [], |_| Ok(0)),
            Err(DiscoveryError::InventoryFull)
        );
        let mut output = vec![PciHeader::default(); 32];
        assert_eq!(
            scan_headers(host, &mut output, |_| Err(DiscoveryError::InvalidAccess)),
            Err(DiscoveryError::InvalidAccess)
        );
    }

    fn iommu_fixture(map: &[u32], mask: Option<u32>, change: impl FnOnce(&mut Dtb)) -> Vec<u8> {
        let mut dtb = Dtb::root();
        dtb.host(0, 255);
        dtb.values(b"iommu-map", map);
        if let Some(mask) = mask {
            dtb.values(b"iommu-map-mask", &[mask]);
        }
        dtb.begin(b"virtio_iommu@2,0");
        dtb.property(b"compatible", b"virtio,pci-iommu\0pci1af4,1057\0");
        dtb.values(b"reg", &[0x1000, 0, 0, 0, 0]);
        dtb.values(b"#iommu-cells", &[1]);
        dtb.values(b"phandle", &[77]);
        change(&mut dtb);
        dtb.token(2);
        dtb.token(2);
        dtb.finish()
    }

    const IOMMU_MAP: &[u32] = &[0, 77, 0, 16, 17, 77, 17, 65519];

    fn pci_header(device: u8, id: u16) -> PciHeader {
        PciHeader {
            device,
            vendor_id: 0x1af4,
            device_id: id,
            ..PciHeader::default()
        }
    }

    #[test]
    fn pci_iommu_real_header_must_match_firmware_backend_and_self_is_uncovered() {
        for mask in [None, Some(0xffff), Some(u32::MAX)] {
            let host = parse_ecam_host(&iommu_fixture(IOMMU_MAP, mask, |_| {})).unwrap();
            let topology = host.iommu.unwrap();
            assert!(topology.dma_coherent());
            let backend = pci_header(2, 0x1057);
            assert_eq!(
                topology.controller(&[pci_header(1, 0x1052), backend]),
                Ok(backend)
            );
            assert_eq!(
                topology.validate_inventory(&[pci_header(1, 0x1052), backend]),
                Ok(())
            );
            assert_eq!(topology.endpoint_id(&backend), None);
            assert_eq!(topology.endpoint_id(&pci_header(1, 0x1052)), Some(8));
            assert_eq!(
                topology.endpoint_id(&PciHeader {
                    bus: 255,
                    device: 31,
                    function: 7,
                    ..backend
                }),
                Some(65535)
            );
            for inventory in [
                vec![],
                vec![pci_header(3, 0x1057)],
                vec![pci_header(2, 0x1052)],
                vec![PciHeader {
                    vendor_id: 1,
                    ..backend
                }],
                vec![PciHeader {
                    header_type: 1,
                    ..backend
                }],
            ] {
                assert_eq!(
                    topology.controller(&inventory),
                    Err(DiscoveryError::InvalidIommuTopology)
                );
                assert_eq!(
                    topology.validate_inventory(&inventory),
                    Err(DiscoveryError::InvalidIommuTopology)
                );
            }
        }
        assert_eq!(parse_ecam_host(&fixture()).unwrap().iommu, None);
    }

    #[test]
    fn pci_iommu_map_translation_and_holes_are_exact() {
        let bytes = iommu_fixture(&[8, 77, 1000, 8, 17, 77, u32::MAX, 1], None, |_| {});
        let topology = parse_ecam_host(&bytes).unwrap().iommu.unwrap();
        assert_eq!(topology.endpoint_id(&pci_header(0, 0)), None);
        assert_eq!(topology.endpoint_id(&pci_header(1, 0)), Some(1000));
        assert_eq!(
            topology.endpoint_id(&PciHeader {
                device: 1,
                function: 7,
                ..PciHeader::default()
            }),
            Some(1007)
        );
        assert_eq!(
            topology.endpoint_id(&PciHeader {
                device: 2,
                function: 1,
                ..PciHeader::default()
            }),
            Some(u32::MAX)
        );
        assert_eq!(topology.endpoint_id(&pci_header(3, 0)), None);
    }

    #[test]
    fn pci_iommu_rejects_aliasing_ambiguous_or_overflowing_coverage() {
        for map in [
            &[][..],
            &[0, 77, 0][..],
            &[0, 78, 0, 16][..],
            &[0, 77, 0, 0][..],
            &[0, 77, 0, 65536][..],
            &[65535, 77, 0, 2][..],
            &[0, 77, u32::MAX, 2][..],
            &[0, 77, 100, 16, 8, 77, 200, 8][..],
            &[0, 77, 100, 8, 24, 77, 104, 8][..],
        ] {
            assert_eq!(
                parse_ecam_host(&iommu_fixture(map, None, |_| {})),
                Err(DiscoveryError::InvalidIommuTopology)
            );
        }
        for mask in [0, 7, 0xff, 0x7fff] {
            assert_eq!(
                parse_ecam_host(&iommu_fixture(IOMMU_MAP, Some(mask), |_| {})),
                Err(DiscoveryError::InvalidIommuTopology)
            );
        }
    }

    #[test]
    fn pci_iommu_rejects_disabled_missing_and_duplicate_phandle_targets() {
        let invalid = DiscoveryError::InvalidIommuTopology;
        assert_eq!(
            parse_ecam_host(&iommu_fixture(IOMMU_MAP, None, |dtb| {
                dtb.property(b"status", b"disabled\0");
            })),
            Err(invalid)
        );
        assert_eq!(
            parse_ecam_host(&iommu_fixture(IOMMU_MAP, None, |dtb| {
                dtb.values(b"linux,phandle", &[78]);
            })),
            Err(DiscoveryError::InvalidDtb)
        );
        // Matching legacy alias is one identity; a second node is not.
        assert!(
            parse_ecam_host(&iommu_fixture(IOMMU_MAP, None, |dtb| {
                dtb.values(b"linux,phandle", &[77]);
            }))
            .is_ok()
        );
        assert_eq!(
            parse_ecam_host(&iommu_fixture(IOMMU_MAP, None, |dtb| {
                dtb.begin(b"unrelated");
                dtb.values(b"phandle", &[77]);
                dtb.token(2);
            })),
            Err(DiscoveryError::InvalidDtb)
        );
        let mut dtb = Dtb::root();
        dtb.host(0, 255);
        dtb.values(b"iommu-map", IOMMU_MAP);
        dtb.token(2);
        assert_eq!(parse_ecam_host(&dtb.finish()), Err(invalid));
    }

    #[test]
    fn controller_dma_coherence_is_inherited_and_explicitly_overridable() {
        let bytes = iommu_fixture(IOMMU_MAP, None, |_| {});
        assert!(
            parse_ecam_host(&bytes)
                .unwrap()
                .iommu
                .unwrap()
                .dma_coherent()
        );
        let bytes = iommu_fixture(IOMMU_MAP, None, |dtb| dtb.property(b"dma-noncoherent", &[]));
        assert!(
            !parse_ecam_host(&bytes)
                .unwrap()
                .iommu
                .unwrap()
                .dma_coherent()
        );
        let bytes = iommu_fixture(IOMMU_MAP, None, |dtb| dtb.property(b"dma-coherent", &[1]));
        assert_eq!(parse_ecam_host(&bytes), Err(DiscoveryError::InvalidDtb));
        let bytes = iommu_fixture(IOMMU_MAP, None, |dtb| {
            dtb.property(b"dma-coherent", &[]);
            dtb.property(b"dma-noncoherent", &[]);
        });
        assert_eq!(parse_ecam_host(&bytes), Err(DiscoveryError::InvalidDtb));
        let mut bytes = iommu_fixture(IOMMU_MAP, None, |_| {});
        let name = bytes
            .windows(13)
            .position(|b| b == b"dma-coherent\0")
            .unwrap();
        bytes[name..name + 13].copy_from_slice(b"dma-ignoredx\0");
        assert!(
            !parse_ecam_host(&bytes)
                .unwrap()
                .iommu
                .unwrap()
                .dma_coherent()
        );
    }
}
