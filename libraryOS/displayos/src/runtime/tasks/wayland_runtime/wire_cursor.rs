fn align4(value: usize) -> usize {
    (value + 3) & !3
}

fn read_u32_at(data: &[u8], off: usize) -> Option<u32> {
    if off.saturating_add(4) > data.len() {
        return None;
    }
    Some(u32::from_le_bytes([
        data[off],
        data[off + 1],
        data[off + 2],
        data[off + 3],
    ]))
}

struct ParseCursor<'a> {
    data: &'a [u8],
    off: usize,
}

impl<'a> ParseCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, off: 0 }
    }

    fn read_u32(&mut self) -> Option<u32> {
        let value = read_u32_at(self.data, self.off)?;
        self.off = self.off.saturating_add(4);
        Some(value)
    }

    fn read_i32(&mut self) -> Option<i32> {
        self.read_u32().map(|v| v as i32)
    }

    fn read_string(&mut self) -> Option<String> {
        let len = self.read_u32()? as usize;
        if len == 0 {
            return Some(String::new());
        }
        let end = self.off.checked_add(len)?;
        let aligned = end.checked_add(3)? & !3;
        let raw = self.data.get(self.off..end)?;
        if aligned > self.data.len() {
            return None;
        }
        let used = raw
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(raw.len())
            .min(raw.len());
        let text = String::from(core::str::from_utf8(&raw[..used]).ok()?);
        self.off = aligned;
        Some(text)
    }
}
