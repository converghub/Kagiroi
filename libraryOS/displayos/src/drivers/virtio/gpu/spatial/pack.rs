//! KGV5 supplies the templates and three scenes. KGI1 appends an independent
//! vertex and index block. KGA1 appends only instances and folded paper at
//! the end of the vertex buffer. No file or allocation authority.
//! Validate every draw span before the first resource creation, and every
//! local index while expanding its block before the corresponding upload.
use super::Error;

// Host fixtures exercise the real decoder in crates that have no Dawn feature.
// Only a production DisplayOS build needs to check the device feature.
#[cfg(test)]
const WITH_GEOMETRY: bool = true;
#[cfg(not(test))]
const WITH_GEOMETRY: bool = cfg!(feature = "dawn-virgl");
pub(super) const SOURCE: &[u8] = if WITH_GEOMETRY {
    include_bytes!("../../../../../assets/spatial/world.kgv")
} else {
    &[]
};
pub(super) const INTERNET: &[u8] = if WITH_GEOMETRY {
    include_bytes!("../../../../../assets/spatial/internet.kgi")
} else {
    &[]
};
const DAYLIGHT: &[u8] = if WITH_GEOMETRY {
    include_bytes!("../../../../../assets/spatial/dawn.kga")
} else {
    &[]
};

const ORIGINAL_LAYERS: usize = 3;
const INDEXED_LAYERS: usize = ORIGINAL_LAYERS + 1;
pub(super) const LAYERS: usize = INDEXED_LAYERS + 1;
const HEADER: usize = 16 + ORIGINAL_LAYERS * 56;
const INTERNET_HEADER: usize = 4 + 6 * 4;
const DAYLIGHT_HEADER: usize = 4 + 4 * 4;
const ORIGINAL_BLOCKS: u8 = 10;
const INTERNET_BLOCKS: u8 = 2;
const DAYLIGHT_BLOCKS: u8 = 2;
pub(super) const BLOCKS: u8 = ORIGINAL_BLOCKS + INTERNET_BLOCKS + DAYLIGHT_BLOCKS;
const MAX_BLOCK_BYTES: u32 = 3_200_000;
// The immutable buffers must still fit the speculative budget of one UHD
// frame. The two indexed streams together occupy 29,190,996 bytes.
const MAX_DAYLIGHT_BYTES: u32 = 3_986_592;
pub(super) const STONE_STRIDE: u32 = 48;
const FOLD_VERTICES: u32 = 114 * 3;
pub(super) const BOX_STRIDE: u32 = 40;
pub(super) const QUAD_BYTES: u32 = 6 * 32;
pub(super) const PAPER: u32 = QUAD_BYTES + 36 * 32;
pub(super) const PAPER_VERTICES: u32 = 40 * 3;
pub(super) const ROUTES: u32 = PAPER + PAPER_VERTICES * 32;
pub(super) const ROUTE_COUNT: u32 = 256;
pub(super) const ROUTE_STRIDE: u32 = 64;
const TEMPLATES: u32 = ROUTES + ROUTE_COUNT * ROUTE_STRIDE;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Range {
    pub base: u32,
    pub count: u32,
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Mesh {
    pub vertices: Range,
    pub indices: Range,
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Batch {
    pub solid: Mesh,
    pub glass: Mesh,
    pub boxes: Range,
    pub paths: Range,
    pub dots: Range,
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Daylight {
    pub stones: Range,
    pub paper: Range,
    pub sparks: Range,
    blocks: u8,
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Pack {
    pub vertices: u32,
    pub indices: u32,
    pub blocks: u8,
    pub layers: [Batch; INDEXED_LAYERS],
    pub internet_traffic: Range,
    pub daylight: Daylight,
}

fn word(s: &[u8], i: usize) -> Result<u32, Error> {
    let bytes = s.get(i..i + 4).ok_or(Error::Payload)?;
    Ok(u32::from_le_bytes(
        bytes.try_into().map_err(|_| Error::Payload)?,
    ))
}
fn span(s: &[u8], i: usize, cursor: &mut u32, stride: u32) -> Result<Range, Error> {
    let (base, count) = (word(s, i)?, word(s, i + 4)?);
    if count == 0 && base == 0 {
        return Ok(Range::default());
    }
    if base != *cursor {
        return Err(Error::Geometry);
    }
    append(cursor, count, stride)
}
fn append(cursor: &mut u32, count: u32, stride: u32) -> Result<Range, Error> {
    let base = *cursor;
    if count == 0 {
        return Err(Error::Geometry);
    }
    *cursor = base
        .checked_add(count.checked_mul(stride).ok_or(Error::Geometry)?)
        .ok_or(Error::Geometry)?;
    Ok(Range { base, count })
}
fn mesh(s: &[u8], i: usize, v: &mut u32, e: &mut u32) -> Result<Mesh, Error> {
    let vertices = span(s, i, v, 24)?;
    let indices = span(s, i + 8, e, 4)?;
    if !indices.count.is_multiple_of(3) || (vertices.count == 0) != (indices.count == 0) {
        return Err(Error::Geometry);
    }
    Ok(Mesh { vertices, indices })
}

#[cfg_attr(not(test), cfg(feature = "dawn-virgl"))]
fn validate_traffic(routes: &[u8], count: u32) -> Result<(), Error> {
    let bytes = count.checked_mul(ROUTE_STRIDE).ok_or(Error::Payload)?;
    if routes.len() != bytes as usize {
        return Err(Error::Payload);
    }
    for route in routes.chunks_exact(ROUTE_STRIDE as usize) {
        for field in 0..16 {
            let value = f32::from_bits(word(route, 4 * field)?);
            // The shader takes reciprocals of the period and flight duration.
            if !value.is_finite() || (matches!(field, 7 | 11) && value < f32::MIN_POSITIVE) {
                return Err(Error::Geometry);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Block<'a> {
    pub index: bool,
    pub offset: u32,
    pub bytes: u32,
    packed: &'a [u8],
}

impl<'a> Block<'a> {
    fn read(
        s: &'a [u8],
        cursor: &mut usize,
        index: bool,
        offset: u32,
        limit: u32,
    ) -> Result<Self, Error> {
        let start = cursor.checked_add(8).ok_or(Error::Payload)?;
        let header = s.get(*cursor..start).ok_or(Error::Payload)?;
        let bytes = word(header, 0)?;
        let compressed = word(header, 4)? as usize;
        let end = start.checked_add(compressed).ok_or(Error::Payload)?;
        if bytes == 0
            || bytes > MAX_BLOCK_BYTES
            || !bytes.is_multiple_of(4)
            || compressed == 0
            || offset.checked_add(bytes).is_none_or(|v| v > limit)
        {
            return Err(Error::Payload);
        }
        let packed = s.get(start..end).ok_or(Error::Payload)?;
        *cursor = end;
        Ok(Self {
            index,
            offset,
            bytes,
            packed,
        })
    }
}

impl Daylight {
    fn parse(s: &[u8], base: u32) -> Result<Self, Error> {
        if !s.starts_with(b"KGA1") {
            return Err(Error::Payload);
        }
        let blocks = word(s, 4)?;
        if !(1..=u32::from(DAYLIGHT_BLOCKS)).contains(&blocks) {
            return Err(Error::Payload);
        }
        if word(s, 12)? != FOLD_VERTICES {
            return Err(Error::Geometry);
        }
        let mut v = base;
        let draw = Self {
            stones: append(&mut v, word(s, 8)?, STONE_STRIDE)?,
            paper: append(&mut v, FOLD_VERTICES, 32)?,
            sparks: append(&mut v, word(s, 16)?, 32)?,
            blocks: blocks as u8,
        };
        if v - base > MAX_DAYLIGHT_BYTES {
            return Err(Error::Geometry);
        }
        // Walk every header and both stream boundaries before allocation.
        draw.block(s, draw.blocks - 1)?;
        Ok(draw)
    }

    fn end(self) -> u32 {
        self.sparks.base + self.sparks.count * 32
    }

    #[cfg_attr(not(test), cfg(feature = "dawn-virgl"))]
    fn validate(self, offset: u32, data: &[u8]) -> Result<(), Error> {
        // Only the stone records use integer fields. A block can contain
        // the whole city or just a suffix of it.
        let first = self.paper.base.saturating_sub(offset) as usize;
        for word in data[first.min(data.len())..].chunks_exact(4) {
            if !f32::from_le_bytes([word[0], word[1], word[2], word[3]]).is_finite() {
                return Err(Error::Geometry);
            }
        }
        Ok(())
    }

    fn block(self, s: &[u8], id: u8) -> Result<Block<'_>, Error> {
        let mut cursor = DAYLIGHT_HEADER;
        let mut offset = self.stones.base;
        for n in 0..self.blocks {
            let block = Block::read(s, &mut cursor, false, offset, self.end())?;
            offset += block.bytes;
            if n + 1 == self.blocks {
                if offset != self.end() || cursor != s.len() {
                    return Err(Error::Payload);
                }
            } else if !((offset <= self.paper.base
                && (offset - self.stones.base).is_multiple_of(STONE_STRIDE))
                || offset == self.sparks.base)
            {
                // Split between stone instances or after the whole bird.
                // All three record strides are multiples of 16 bytes.
                return Err(Error::Geometry);
            }
            if n == id {
                return Ok(block);
            }
        }
        Err(Error::Order)
    }
}

impl Pack {
    pub fn parse(s: &[u8], internet: &[u8]) -> Result<Self, Error> {
        if s.len() < HEADER
            || &s[..4] != b"KGV5"
            || internet.len() < INTERNET_HEADER
            || &internet[..4] != b"KGI1"
        {
            return Err(Error::Payload);
        }
        let blocks = word(s, 12)?;
        if !(2..=u32::from(ORIGINAL_BLOCKS)).contains(&blocks) {
            return Err(Error::Payload);
        }
        let mut layers = [Batch::default(); INDEXED_LAYERS];
        let (mut v, mut e) = (TEMPLATES, 0);
        for (n, batch) in layers[..ORIGINAL_LAYERS].iter_mut().enumerate() {
            let i = 16 + n * 56;
            *batch = Batch {
                solid: mesh(s, i, &mut v, &mut e)?,
                glass: mesh(s, i + 16, &mut v, &mut e)?,
                boxes: span(s, i + 32, &mut v, BOX_STRIDE)?,
                paths: span(s, i + 40, &mut v, 20)?,
                dots: span(s, i + 48, &mut v, 12)?,
            };
            if batch.solid.indices.count == 0
                || batch.boxes.count == 0
                || batch.paths.count == 0
                || batch.dots.count == 0
            {
                return Err(Error::Geometry);
            }
        }
        if v != word(s, 4)? || e != word(s, 8)? {
            return Err(Error::Geometry);
        }
        let solid = Mesh {
            vertices: append(&mut v, word(internet, 4)?, 24)?,
            indices: append(&mut e, word(internet, 8)?, 4)?,
        };
        if !solid.indices.count.is_multiple_of(3) {
            return Err(Error::Geometry);
        }
        layers[ORIGINAL_LAYERS] = Batch {
            solid,
            glass: Mesh::default(),
            boxes: append(&mut v, word(internet, 12)?, BOX_STRIDE)?,
            paths: append(&mut v, word(internet, 16)?, 20)?,
            dots: append(&mut v, word(internet, 20)?, 12)?,
        };
        let internet_traffic = append(&mut v, word(internet, 24)?, ROUTE_STRIDE)?;
        let daylight = Daylight::parse(DAYLIGHT, v)?;
        let result = Self {
            vertices: daylight.end(),
            indices: e,
            blocks: blocks as u8 + INTERNET_BLOCKS + daylight.blocks,
            layers,
            internet_traffic,
            daylight,
        };
        // Both indexed files must end exactly at their own index boundary.
        result.block(s, internet, blocks as u8 - 1)?;
        result.block(s, internet, blocks as u8 + INTERNET_BLOCKS - 1)?;
        Ok(result)
    }
    pub fn block<'a>(
        &self,
        source: &'a [u8],
        internet: &'a [u8],
        id: u8,
    ) -> Result<Block<'a>, Error> {
        let indexed = self.blocks - self.daylight.blocks;
        if id >= indexed {
            return self.daylight.block(DAYLIGHT, id - indexed);
        }
        let original = indexed - INTERNET_BLOCKS;
        let mesh = self.layers[ORIGINAL_LAYERS].solid;
        let boundary = [mesh.vertices.base, mesh.indices.base];
        let (s, mut cursor, id, blocks, start, end_offsets) = if id < original {
            (source, HEADER, id, original, [0, 0], boundary)
        } else {
            (
                internet,
                INTERNET_HEADER,
                id - original,
                INTERNET_BLOCKS,
                boundary,
                [self.daylight.stones.base, self.indices],
            )
        };
        let mut offset = start[0];
        let mut index = false;
        for n in 0..blocks {
            if !index && offset == end_offsets[0] {
                index = true;
                offset = start[1];
            }
            let limit = end_offsets[usize::from(index)];
            let block = Block::read(s, &mut cursor, index, offset, limit)?;
            offset += block.bytes;
            if n + 1 == blocks && (!index || offset != limit || cursor != s.len()) {
                return Err(Error::Payload);
            }
            if n == id {
                return Ok(block);
            }
        }
        Err(Error::Order)
    }
    #[cfg_attr(not(test), cfg(feature = "dawn-virgl"))]
    pub fn decode(&self, block: Block<'_>, out: &mut [u8]) -> Result<(), Error> {
        use miniz_oxide::inflate::{
            TINFLStatus,
            core::{DecompressorOxide, decompress, inflate_flags},
        };
        if out.len() != block.bytes as usize {
            return Err(Error::Payload);
        }
        let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
            | inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
        let decoded = decompress(&mut DecompressorOxide::new(), block.packed, out, 0, flags);
        if decoded != (TINFLStatus::Done, block.packed.len(), out.len()) {
            return Err(Error::Payload);
        }
        if block.index {
            let mut previous = 0u32;
            for batch in self.layers {
                for mesh in [batch.solid, batch.glass] {
                    let first = mesh.indices.base.max(block.offset);
                    let end = (mesh.indices.base + 4 * mesh.indices.count)
                        .min(block.offset + block.bytes);
                    if first >= end {
                        continue;
                    }
                    let lo = (first - block.offset) as usize;
                    let hi = (end - block.offset) as usize;
                    for code in out[lo..hi].chunks_exact_mut(4) {
                        let delta = u32::from_le_bytes([code[0], code[1], code[2], code[3]]);
                        previous = previous.wrapping_add(delta);
                        if previous >= mesh.vertices.count {
                            return Err(Error::Geometry);
                        }
                        code.copy_from_slice(&previous.to_le_bytes());
                    }
                }
            }
        } else if block.offset == self.layers[ORIGINAL_LAYERS].solid.vertices.base {
            // KGI1 traffic is the only floating-point payload in this block.
            let start = (self.internet_traffic.base - block.offset) as usize;
            validate_traffic(
                out.get(start..).ok_or(Error::Payload)?,
                self.internet_traffic.count,
            )?;
        } else if block.offset >= self.daylight.stones.base {
            self.daylight.validate(block.offset, out)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    #[test]
    fn reject_incomplete_or_overlapping_streams_before_upload() {
        let pack = Pack::parse(SOURCE, INTERNET).unwrap();
        assert!(Pack::parse(&SOURCE[..SOURCE.len() - 1], INTERNET).is_err());
        assert!(Pack::parse(&SOURCE[..HEADER - 1], INTERNET).is_err());
        let mut bytes = SOURCE.to_vec();
        for (offset, invalid) in [
            (0, 0),
            (12, 11),
            (12, 13),
            (16, TEMPLATES - 4),
            (20, u32::MAX),
            (28, 1),
            (HEADER, MAX_BLOCK_BYTES + 4),
            (HEADER + 4, u32::MAX),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&invalid.to_le_bytes());
            assert!(Pack::parse(&bytes, INTERNET).is_err());
            bytes[offset..offset + 4].copy_from_slice(&SOURCE[offset..offset + 4]);
        }
        let b = pack.block(SOURCE, INTERNET, 0).unwrap();
        assert_eq!(pack.decode(b, &mut [0; 4]), Err(Error::Payload));
        bytes[HEADER + 8] ^= 0x80;
        assert_eq!(
            pack.decode(
                pack.block(&bytes, INTERNET, 0).unwrap(),
                &mut vec![0; b.bytes as usize]
            ),
            Err(Error::Payload)
        );
        let b = pack.block(SOURCE, INTERNET, ORIGINAL_BLOCKS - 1).unwrap();
        assert!(b.index);
        let mut bad = pack;
        bad.layers[2].solid.vertices.count = 0;
        assert_eq!(
            bad.decode(b, &mut vec![0; b.bytes as usize]),
            Err(Error::Geometry)
        );
    }

    #[test]
    fn reject_malformed_internet_tables_and_stream_boundaries() {
        let second = INTERNET_HEADER + 8 + word(INTERNET, INTERNET_HEADER + 4).unwrap() as usize;
        for length in [INTERNET_HEADER - 1, second, INTERNET.len() - 1] {
            assert!(Pack::parse(SOURCE, &INTERNET[..length]).is_err());
        }
        let mut bytes = INTERNET.to_vec();
        for (offset, invalid) in [
            (0, 0),
            (4, 0),
            (8, 0),
            (12, 0),
            (16, 0),
            (20, 0),
            (24, 0),
            (4, u32::MAX),
            (8, 1),
            (24, u32::MAX),
            (INTERNET_HEADER, MAX_BLOCK_BYTES + 4),
            (
                INTERNET_HEADER,
                word(INTERNET, INTERNET_HEADER).unwrap() - 4,
            ),
            (INTERNET_HEADER + 4, u32::MAX),
            (second, word(INTERNET, second).unwrap() - 4),
            (second + 4, 0),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&invalid.to_le_bytes());
            assert!(Pack::parse(SOURCE, &bytes).is_err());
            bytes[offset..offset + 4].copy_from_slice(&INTERNET[offset..offset + 4]);
        }
        bytes.push(0);
        assert!(Pack::parse(SOURCE, &bytes).is_err());
    }

    #[test]
    fn internet_routes_require_finite_attributes_and_valid_clocks() {
        let mut route = [0u8; 64];
        route[28..32].copy_from_slice(&1f32.to_le_bytes());
        route[44..48].copy_from_slice(&1f32.to_le_bytes());
        assert_eq!(validate_traffic(&route, 1), Ok(()));
        assert_eq!(validate_traffic(&route[..63], 1), Err(Error::Payload));
        for (i, invalid) in [(0, f32::NAN), (28, 0.), (44, -1.), (60, f32::INFINITY)] {
            let mut bad = route;
            bad[i..i + 4].copy_from_slice(&invalid.to_le_bytes());
            assert_eq!(validate_traffic(&bad, 1), Err(Error::Geometry));
        }
    }

    #[test]
    fn internet_uses_two_complete_blocks_and_mesh_local_indices() {
        let pack = Pack::parse(SOURCE, INTERNET).unwrap();
        assert_eq!(pack.blocks - pack.daylight.blocks, 12);
        assert!(pack.block(SOURCE, INTERNET, pack.blocks).is_err());
        let vertices = pack.block(SOURCE, INTERNET, 10).unwrap();
        let indices = pack.block(SOURCE, INTERNET, 11).unwrap();
        assert!(!vertices.index && indices.index);
        assert_eq!(vertices.offset, word(SOURCE, 4).unwrap());
        assert_eq!(indices.offset, word(SOURCE, 8).unwrap());
        assert_eq!(vertices.offset + vertices.bytes, pack.daylight.stones.base);
        assert_eq!(indices.offset + indices.bytes, pack.indices);
        let batch = pack.layers[3];
        assert_eq!(batch.glass.indices.count, 0);
        assert_eq!(batch.solid.vertices.base, vertices.offset);
        assert_eq!(batch.solid.indices.base, indices.offset);
        assert_eq!(
            pack.internet_traffic.base + pack.internet_traffic.count * 64,
            pack.daylight.stones.base
        );
        for block in [vertices, indices] {
            let mut raw = vec![0; block.bytes as usize];
            pack.decode(block, &mut raw).unwrap();
            let mut packed = block.packed.to_vec();
            packed.push(0);
            let corrupt = |packed: &[u8], raw: &mut [u8]| {
                assert_eq!(
                    pack.decode(Block { packed, ..block }, raw),
                    Err(Error::Payload)
                );
            };
            corrupt(&packed, &mut raw);
            packed.pop();
            *packed.last_mut().unwrap() ^= 1;
            corrupt(&packed, &mut raw);
        }
        let mut bad = pack;
        bad.layers[3].solid.vertices.count = 0;
        assert_eq!(
            bad.decode(indices, &mut vec![0; indices.bytes as usize]),
            Err(Error::Geometry)
        );
    }

    // Structural tests use a tiny placeholder for each compressed body.
    // The real stream and the inflater are checked separately below.
    fn daylight(stones: u32, sparks: u32, sizes: &[u32]) -> std::vec::Vec<u8> {
        let mut bytes = b"KGA1".to_vec();
        for value in [sizes.len() as u32, stones, 342, sparks] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for size in sizes {
            bytes.extend_from_slice(&size.to_le_bytes());
            bytes.extend_from_slice(&1u32.to_le_bytes());
            bytes.push(0);
        }
        bytes
    }

    #[test]
    fn daylight_rejects_partial_records_and_trailing_or_missing_data() {
        let base = 20_735_044;
        let bytes = 3 * 48 + (342 + 2) * 32;
        for parts in [
            vec![bytes],
            vec![48, bytes - 48],
            vec![144, bytes - 144],
            vec![bytes - 64, 64],
        ] {
            let mut data = daylight(3, 2, &parts);
            let spans = Daylight::parse(&data, base).unwrap();
            assert_eq!(spans.paper.base, base + 144);
            assert_eq!(spans.sparks.base, base + bytes - 64);
            assert_eq!(spans.end(), base + bytes);
            assert!(Daylight::parse(&data, u32::MAX - bytes + 1).is_err());
            for n in 0..data.len() {
                assert!(Daylight::parse(&data[..n], base).is_err());
            }
            data.push(0);
            assert!(Daylight::parse(&data, base).is_err());
        }
        for split in [0, 4, 16, 64, 144 + 32, bytes - 32, bytes] {
            let data = daylight(3, 2, &[split, bytes - split]);
            assert!(Daylight::parse(&data, base).is_err());
        }
        let original = daylight(3, 2, &[bytes]);
        for (offset, value) in [
            (0, 0u32),
            (4, 0),
            (4, 3),
            (4, 257),
            (8, 0),
            (8, u32::MAX),
            (12, 341),
            (12, 343),
            (16, 0),
            (16, u32::MAX),
            (20, bytes - 16),
            (20, bytes + 16),
            (24, 0),
            (24, u32::MAX),
        ] {
            let mut data = original.clone();
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(Daylight::parse(&data, base).is_err());
        }
        let tail = 3 * 32 + 342 * 32;
        let stones = 82_824;
        let size = stones * 48;
        assert_eq!(size + tail, MAX_DAYLIGHT_BYTES);
        let asset = |count| daylight(count, 3, &[48 * 60_000, 48 * (count - 60_000) + tail]);
        assert!(Daylight::parse(&asset(stones), base).is_ok());
        assert!(Daylight::parse(&asset(stones + 1), base).is_err());
        assert!(Daylight::parse(&daylight(stones, 3, &[size + tail]), base).is_err());
    }

    #[test]
    fn daylight_checks_floats_even_after_a_partial_stone_upload() {
        let base = 20_735_044;
        let bytes = 3 * 48 + (342 + 2) * 32;
        let spans = Daylight::parse(&daylight(3, 2, &[48, bytes - 48]), base).unwrap();
        let mut raw = vec![0u8; bytes as usize];
        raw[..144].fill(255);
        assert_eq!(spans.validate(base, &raw[..48]), Ok(()));
        assert_eq!(spans.validate(base + 48, &raw[48..]), Ok(()));
        for offset in [
            144,
            bytes as usize - 68,
            bytes as usize - 64,
            bytes as usize - 4,
        ] {
            for bad in [f32::NAN, f32::NEG_INFINITY, f32::INFINITY] {
                raw[offset..offset + 4].copy_from_slice(&bad.to_le_bytes());
                assert_eq!(spans.validate(base, &raw), Err(Error::Geometry));
                assert_eq!(spans.validate(base + 48, &raw[48..]), Err(Error::Geometry));
            }
            raw[offset..offset + 4].fill(0);
        }
    }

    #[test]
    fn daylight_is_a_vertex_only_suffix_within_the_uhd_idle_budget() {
        let pack = Pack::parse(SOURCE, INTERNET).unwrap();
        let city = pack.daylight;
        let first = pack.blocks - city.blocks;
        assert_eq!(first, 12);
        assert_eq!(city.stones.base, 20_735_044);
        assert_eq!(city.paper.base, city.stones.base + city.stones.count * 48);
        assert_eq!(city.paper.count, 342);
        assert_eq!(city.sparks.base, city.paper.base + city.paper.count * 32);
        assert_eq!(pack.vertices, city.sparks.base + city.sparks.count * 32);
        assert_eq!(pack.indices, 8_455_752);
        assert!(pack.vertices + pack.indices <= 3840 * 2160 * 4);
        let mut offset = city.stones.base;
        for id in first..pack.blocks {
            let b = pack.block(SOURCE, INTERNET, id).unwrap();
            assert!(!b.index);
            assert_eq!(b.offset, offset);
            assert!(b.bytes.is_multiple_of(16));
            offset += b.bytes;
            let mut raw = vec![0; b.bytes as usize];
            pack.decode(b, &mut raw).unwrap();
            let mut packed = b.packed.to_vec();
            packed.push(0);
            assert_eq!(
                pack.decode(
                    Block {
                        packed: &packed,
                        ..b
                    },
                    &mut raw
                ),
                Err(Error::Payload)
            );
            packed.pop();
            *packed.last_mut().unwrap() ^= 1;
            assert_eq!(
                pack.decode(
                    Block {
                        packed: &packed,
                        ..b
                    },
                    &mut raw
                ),
                Err(Error::Payload)
            );
        }
        assert_eq!(offset, pack.vertices);
        assert!(pack.block(SOURCE, INTERNET, pack.blocks).is_err());
    }
}
