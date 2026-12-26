//! Checked CPU backing storage. Plans carry offsets only, never DMA authority.
pub(crate) const MAX_BACKINGS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Backing {
    pub offset: usize,
    pub width: i32,
    pub height: i32,
}
impl Backing {
    fn length(self) -> Option<usize> {
        usize::try_from(self.width)
            .ok()?
            .checked_mul(usize::try_from(self.height).ok()?)
    }
    fn checked_end(self, allocated: usize) -> Option<usize> {
        let end = self.offset.checked_add(self.length()?)?;
        (end <= allocated).then_some(end)
    }
}

pub(crate) fn allocate(
    cursor: &mut usize,
    capacity: usize,
    width: i32,
    height: i32,
) -> Option<usize> {
    let length = Backing {
        offset: 0,
        width,
        height,
    }
    .length()?;
    let next = cursor.checked_add(length)?;
    if *cursor > capacity || next > capacity {
        return None;
    }
    let offset = *cursor;
    *cursor = next;
    Some(offset)
}

/// Reserve only after all checks. Existing pixels and geometry stay with the
/// caller until it commits the returned backing; unchanged size consumes no RAM.
pub(crate) fn reserve_resize(
    old: Backing,
    width: i32,
    height: i32,
    cursor: &mut usize,
    capacity: usize,
) -> Option<Backing> {
    let old_length = old.length()?;
    if *cursor > capacity || (old_length != 0 && old.checked_end(*cursor).is_none()) {
        return None;
    }
    if width <= 0 || height <= 0 {
        return Some(Backing {
            width: 0,
            height: 0,
            ..old
        });
    }
    if old.width == width && old.height == height {
        return Some(old);
    }
    let offset = allocate(cursor, capacity, width, height)?;
    Some(Backing {
        offset,
        width,
        height,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Invalid,
    Overlap,
    Capacity,
}

/// All validation precedes the first pixel/cursor/metadata write. Packing in
/// source order guarantees each destination ends before every unread source.
pub(crate) fn compact(
    pixels: &mut [u32],
    backings: &mut [Backing],
    cursor: &mut usize,
) -> Result<(), Error> {
    if backings.len() > MAX_BACKINGS || *cursor > pixels.len() {
        return Err(Error::Capacity);
    }
    let mut order = [0usize; MAX_BACKINGS];
    let mut count = 0;
    let mut total = 0usize;
    for (slot, backing) in backings.iter().copied().enumerate() {
        let length = backing.length().ok_or(Error::Invalid)?;
        if length == 0 {
            continue;
        }
        backing.checked_end(*cursor).ok_or(Error::Invalid)?;
        total = total
            .checked_add(length)
            .filter(|total| *total <= pixels.len())
            .ok_or(Error::Capacity)?;
        let mut position = count;
        while position > 0 && backings[order[position - 1]].offset > backing.offset {
            order[position] = order[position - 1];
            position -= 1;
        }
        order[position] = slot;
        count += 1;
    }
    let mut previous_end = 0usize;
    let mut next_offset = 0usize;
    let mut destinations = [0usize; MAX_BACKINGS];
    for (position, slot) in order[..count].iter().copied().enumerate() {
        let backing = backings[slot];
        let length = backing.length().ok_or(Error::Invalid)?;
        let end = backing.checked_end(*cursor).ok_or(Error::Invalid)?;
        if position != 0 && backing.offset < previous_end {
            return Err(Error::Overlap);
        }
        if next_offset > backing.offset {
            return Err(Error::Overlap);
        }
        destinations[position] = next_offset;
        next_offset = next_offset.checked_add(length).ok_or(Error::Capacity)?;
        previous_end = end;
    }
    if next_offset != total {
        return Err(Error::Invalid);
    }
    for (position, slot) in order[..count].iter().copied().enumerate() {
        let backing = backings[slot];
        let length = backing.length().unwrap();
        pixels.copy_within(
            backing.offset..backing.offset + length,
            destinations[position],
        );
    }
    for (position, slot) in order[..count].iter().copied().enumerate() {
        backings[slot].offset = destinations[position];
    }
    *cursor = total;
    Ok(())
}

/// Resize one tile in a packed pool. A rejected plan changes no live pixels.
/// An overlapping stride change moves rows from the end when widening.
pub(crate) fn resize_tile(
    pixels: &mut [u32],
    backings: &mut [Backing],
    slot: usize,
    cursor: &mut usize,
    width: i32,
    height: i32,
    background: u32,
) -> Result<(), Error> {
    let old = *backings.get(slot).ok_or(Error::Invalid)?;
    if old.width == width && old.height == height {
        return Ok(());
    }
    let size = Backing {
        offset: 0,
        width,
        height,
    };
    let new_len = size.length().ok_or(Error::Invalid)?;
    let old_len = old.length().ok_or(Error::Invalid)?;
    let used = backings
        .iter()
        .try_fold(0usize, |used, b| used.checked_add(b.length()?))
        .ok_or(Error::Invalid)?;
    let next = (used - old_len)
        .checked_add(new_len)
        .filter(|n| *n <= pixels.len())
        .ok_or(Error::Capacity)?;
    compact(pixels, backings, cursor)?;
    let start = if old_len == 0 {
        used
    } else {
        backings[slot].offset
    };
    let tail = start + old_len;
    let rows = height.min(old.height) as usize;
    let cols = width.min(old.width) as usize;
    let stride = width as usize;
    if new_len > old_len {
        pixels.copy_within(tail..used, start + new_len);
    }
    for step in 0..rows {
        let row = if width > old.width {
            rows - 1 - step
        } else {
            step
        };
        let source = start + row * old.width as usize;
        let dest = start + row * stride;
        pixels.copy_within(source..source + cols, dest);
        pixels[dest + cols..dest + stride].fill(background);
    }
    pixels[start + rows * stride..start + new_len].fill(background);
    if new_len < old_len {
        pixels.copy_within(tail..used, start + new_len);
    }
    for (index, b) in backings.iter_mut().enumerate() {
        if index != slot && b.width > 0 && b.height > 0 && b.offset >= tail {
            b.offset = b.offset - old_len + new_len;
        }
    }
    backings[slot] = Backing {
        offset: start,
        ..size
    };
    *cursor = next;
    Ok(())
}
