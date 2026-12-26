//! Parent-side interpretation of explicitly selected PCI metadata reads.
//! No full config scan and no PCI_CFG payload read. Window values are data;
//! actual ProcCap/MMIO/binding custody remains independently required.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Window {
    pub(crate) bar: u8,
    pub(crate) offset: u32,
    pub(crate) len: u32,
    pub(crate) notify_multiplier: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModernWindows {
    pub(crate) common: Window,
    pub(crate) notify: Window,
    pub(crate) isr: Window,
    pub(crate) device: Window,
}
/// Data-only page coverage for the Kernel's independently authenticated BAR
/// projection. Relative offsets cannot escape this one bounded window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProjectionPlan {
    pub(crate) bar: u32,
    pub(crate) bar_offset: u64,
    pub(crate) byte_len: u64,
    pub(crate) common: u64,
    pub(crate) notify: u64,
    pub(crate) isr: u64,
    pub(crate) device: u64,
}
impl ModernWindows {
    pub(crate) fn projection_plan(&self) -> Result<ProjectionPlan, Error> {
        let windows = [self.common, self.notify, self.isr, self.device];
        if windows
            .iter()
            .any(|w| w.bar != self.common.bar || w.bar >= 6 || w.len == 0)
        {
            return Err(Error::Malformed);
        }
        if self.common.offset % 8 != 0 || self.notify.offset % 2 != 0 || self.device.offset % 4 != 0
        {
            return Err(Error::Malformed);
        }
        let first = windows
            .iter()
            .map(|w| u64::from(w.offset))
            .min()
            .ok_or(Error::Missing)?;
        let mut last = 0;
        for window in windows {
            last = last.max(u64::from(
                window
                    .offset
                    .checked_add(window.len)
                    .ok_or(Error::Malformed)?,
            ));
        }
        let start = first & !4095;
        let end = last.checked_add(4095).ok_or(Error::Malformed)? & !4095;
        let byte_len = end
            .checked_sub(start)
            .filter(|len| *len != 0 && *len <= 16 * 4096)
            .ok_or(Error::Malformed)?;
        Ok(ProjectionPlan {
            bar: u32::from(self.common.bar),
            bar_offset: start,
            byte_len,
            common: u64::from(self.common.offset) - start,
            notify: u64::from(self.notify.offset) - start,
            isr: u64::from(self.isr.offset) - start,
            device: u64::from(self.device.offset) - start,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    ReadUnknown,
    WrongDevice,
    Malformed,
    Missing,
    Duplicate,
    MixedBars,
}

/// Explicit device policy; metadata cannot select another device profile.
#[derive(Clone, Copy)]
pub(crate) struct Profile {
    device_id: u16,
    min_device_len: u32,
}
pub(crate) const GPU: Profile = Profile {
    device_id: 0x1050,
    min_device_len: 16,
};
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(crate) const INPUT: Profile = Profile {
    device_id: 0x1052,
    min_device_len: 136,
};
/// Modern virtio-blk: the configuration must at least hold `capacity`.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(crate) const BLOCK: Profile = Profile {
    device_id: 0x1042,
    min_device_len: 8,
};

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(crate) const NET: Profile = Profile {
    device_id: 0x1041,
    min_device_len: 12,
};

pub(crate) fn discover(
    profile: Profile,
    mut source: impl FnMut(u16) -> Result<u32, Error>,
) -> Result<ModernWindows, Error> {
    let mut cache = [None; 64];
    let mut read = |offset: u16| {
        if offset > 252 || offset % 4 != 0 {
            return Err(Error::Malformed);
        }
        let slot = usize::from(offset / 4);
        if let Some(value) = cache[slot] {
            return Ok(value);
        }
        let value = source(offset)?;
        cache[slot] = Some(value);
        Ok(value)
    };
    if read(0)? != (u32::from(profile.device_id) << 16 | 0x1af4) {
        return Err(Error::WrongDevice);
    }
    if read(4)? >> 16 & 0x10 == 0 {
        return Err(Error::Missing);
    }
    let mut pointer = (read(0x34)? & 255) as u16;
    let mut visited = [false; 64];
    let mut declared_payload = [false; 64];
    let mut windows = [None; 4];
    while pointer != 0 {
        if pointer < 0x40
            || pointer > 0xfc
            || pointer % 4 != 0
            || visited[(pointer / 4) as usize]
            || declared_payload[(pointer / 4) as usize]
        {
            return Err(Error::Malformed);
        }
        visited[(pointer / 4) as usize] = true;
        let header = read(pointer)?;
        let next = ((header >> 8) & 255) as u16;
        // The NetworkOS projection carries dedicated INTx and no MSI table.
        // A device advertising MSI or MSI-X needs a different transport record.
        if profile.device_id == 0x1041 && matches!(header & 255, 0x05 | 0x11) {
            return Err(Error::Malformed);
        }
        if header & 255 == 9 {
            let kind = (header >> 24) as u8;
            let cap_len = ((header >> 16) & 255) as u16;
            let cap_end = pointer
                .checked_add(cap_len)
                .filter(|end| cap_len >= 4 && *end <= 256)
                .ok_or(Error::Malformed)?;
            for word in (pointer + 4..cap_end).step_by(4) {
                if visited[(word / 4) as usize] {
                    return Err(Error::Malformed);
                }
                declared_payload[(word / 4) as usize] = true;
            }
            // Type 5 PCI_CFG data is an indirect device access, not metadata.
            // Unknown capability kinds are skipped without reading payload.
            if (1..=4).contains(&kind) {
                let required = if kind == 2 { 20 } else { 16 };
                if cap_len < required || pointer.checked_add(required).is_none_or(|end| end > 256) {
                    return Err(Error::Malformed);
                }
                let index = usize::from(kind - 1);
                if windows[index].is_some() {
                    return Err(Error::Duplicate);
                }
                let bar = (read(pointer + 4)? & 255) as u8;
                let offset = read(pointer + 8)?;
                let len = read(pointer + 12)?;
                let minimum = match kind {
                    1 => 56,
                    2 => 2,
                    4 => profile.min_device_len,
                    _ => 1,
                };
                if bar >= 6 || len < minimum || offset.checked_add(len).is_none() {
                    return Err(Error::Malformed);
                }
                let notify_multiplier = if kind == 2 { read(pointer + 16)? } else { 0 };
                windows[index] = Some(Window {
                    bar,
                    offset,
                    len,
                    notify_multiplier,
                });
            }
        }
        pointer = next;
    }
    let [Some(common), Some(notify), Some(isr), Some(device)] = windows else {
        return Err(Error::Missing);
    };
    if [notify, isr, device]
        .iter()
        .any(|window| window.bar != common.bar)
    {
        return Err(Error::MixedBars);
    }
    let result = ModernWindows {
        common,
        notify,
        isr,
        device,
    };
    if profile.device_id == 0x1052 {
        let windows = [common, notify, isr, device];
        for (index, first) in windows.iter().enumerate() {
            let end = first
                .offset
                .checked_add(first.len)
                .ok_or(Error::Malformed)?;
            for second in &windows[index + 1..] {
                let second_end = second
                    .offset
                    .checked_add(second.len)
                    .ok_or(Error::Malformed)?;
                if first.offset < second_end && second.offset < end {
                    return Err(Error::Malformed);
                }
            }
        }
    }
    Ok(result)
}
