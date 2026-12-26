//! The data page supplied after the complete linked kernel, including zero-fill.

use anyhow::{Context, Result, ensure};
use object::{Object, ObjectSegment, ObjectSymbol};

pub fn spec_hash_loader_address(elf: &object::File<'_>, stack_end: u64) -> Result<u64> {
    let mut image_ends = elf
        .symbols()
        .filter(|symbol| symbol.name().ok() == Some("__kernel_image_end"));
    let image_end = image_ends.next().map(|symbol| symbol.address());
    ensure!(
        image_ends.next().is_none(),
        "ambiguous AArch64 kernel image end"
    );
    let mut load_end = 0;
    for segment in elf.segments() {
        let end = segment
            .address()
            .checked_add(segment.size())
            .context("AArch64 load segment overflow")?;
        load_end = load_end.max(end);
    }
    checked_loader_address(stack_end, image_end, load_end)
}

fn checked_loader_address(stack_end: u64, image_end: Option<u64>, load_end: u64) -> Result<u64> {
    // Before the image-end symbol was introduced the stack was the final
    // allocation. Require the ELF to confirm this for historical images.
    let end = image_end.unwrap_or(stack_end);
    ensure!(
        stack_end != 0 && end >= stack_end && end == load_end,
        "AArch64 kernel end does not cover its exact load extent"
    );
    let address = end
        .checked_add(4095)
        .context("AArch64 spec loader address overflow")?
        & !4095;
    ensure!(
        address <= abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE - 4096,
        "AArch64 kernel metadata overlaps the dev-hotload reservation"
    );
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_follows_all_loaded_bytes_with_early_or_historical_stacks() {
        let stack_end = 0x4800_0000;
        let image_end = 0x8300_0100;
        assert_eq!(
            checked_loader_address(stack_end, Some(image_end), image_end).unwrap(),
            0x8300_1000
        );
        assert_eq!(
            checked_loader_address(stack_end, None, stack_end).unwrap(),
            stack_end
        );
        assert!(checked_loader_address(stack_end, None, image_end).is_err());
        assert!(checked_loader_address(stack_end, Some(stack_end), image_end).is_err());
        assert!(checked_loader_address(stack_end, Some(u64::MAX), u64::MAX).is_err());
        let reserved = abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE;
        assert!(checked_loader_address(stack_end, Some(reserved - 1), reserved - 1).is_err());
    }
}
