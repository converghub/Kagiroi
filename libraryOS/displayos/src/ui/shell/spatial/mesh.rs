//! Borrow the checked-in KGS1 stream without alignment assumptions or a
//! second copy of the world. The packer owns source provenance, this reader
//! owns bounds and index validity. No allocation depends on unbounded input.
use super::World;

pub(super) type V3 = [f32; 3];
/// A bit of the kind of a primitive (0 a face, 1 a line, 2 a point): it lies on
/// the primitive before it, and is painted right after it.
pub(super) const ON_LAST: u8 = 4;

#[derive(Clone, Copy)]
pub(super) struct Mesh<'a> {
    pub opening: [f32; 8],
    sites: &'a [u8],
    vertices: &'a [u8],
    pub primitives: &'a [u8],
}

fn number(bytes: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}
pub(super) fn index(bytes: &[u8], offset: usize) -> usize {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as usize
}

impl World {
    pub(super) fn mesh(self) -> Option<Mesh<'static>> {
        let data: &[u8] = match self {
            Self::Nexus => include_bytes!("../../../../assets/spatial/nexus.kg3"),
            Self::Corridor => include_bytes!("../../../../assets/spatial/corridor.kg3"),
            Self::Internet => include_bytes!("../../../../assets/spatial/internet.kg3"),
            Self::Daybreak => include_bytes!("../../../../assets/spatial/dawn.kg3"),
            Self::Ink => include_bytes!("../../../../assets/spatial/ink.kg3"),
        };
        Mesh::read(data, self.sites())
    }
}

impl<'a> Mesh<'a> {
    pub(super) fn read(data: &'a [u8], sites: usize) -> Option<Self> {
        if data.len() < 48 || data[..4] != *b"KGS1" {
            return None;
        }
        let count = |offset: usize| {
            u32::from_le_bytes([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ]) as usize
        };
        let (n, m) = (count(4), count(8));
        if !(1..=60000).contains(&n)
            || !(1..=22000).contains(&m)
            || !(1..=28).contains(&sites)
            || count(12) != sites
            || data.len() != 48 + 12 * sites + 6 * n + 12 * m
        {
            return None;
        }
        let opening = core::array::from_fn(|i| number(data, 16 + 4 * i));
        if opening.iter().any(|v| !v.is_finite() || v.abs() > 1024.)
            || !(0.05..=3.).contains(&opening[6])
            || opening[7] <= 0.
        {
            return None;
        }
        let (sites, body) = data[48..].split_at(12 * sites);
        if sites
            .chunks_exact(4)
            .any(|b| !(-1024. ..=1024.).contains(&number(b, 0)))
        {
            return None;
        }
        let (vertices, primitives) = body.split_at(6 * n);
        // Faces are checked as they are fetched, alongside the depth pass.
        Some(Self {
            opening,
            sites,
            vertices,
            primitives,
        })
    }
    pub(super) fn site(&self, i: usize) -> Option<V3> {
        let p = self.sites.chunks_exact(12).nth(i)?;
        Some([number(p, 0), number(p, 4), number(p, 8)])
    }
    pub(super) fn vertices(&self) -> impl ExactSizeIterator<Item = V3> + '_ {
        self.vertices.chunks_exact(6).map(|bytes| {
            core::array::from_fn(|i| {
                i16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]) as f32 / 128.
            })
        })
    }
}
