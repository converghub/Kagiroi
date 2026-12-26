//! Indexed recovery rows for a sealed continuation. Hold the seal and
//! expected generation independently from the rows. A seal does not
//! establish that an image is current, complete or safe to replay.
//!
//! Encode k data rows and p parity rows (both positive, k+p ≤ 255).
//! Correct e unknown bad rows and s erasures when 2e+s ≤ p. A missing
//! or wrong-width row counts as erased. At larger distances the decoder
//! can meet a different codeword, so it always checks an independent hash
//! before releasing bytes. This assumes a surviving, authentic seal.
//!
//! Each of the k+p rows holds ceil(len/k) bytes. Decode allocates one
//! padded output, O(k*p) coefficients and O(k+p) row references regardless
//! of the contents of damaged shards. No per-subset search or per-column
//! allocation. Rows are plaintext. This layer provides no media isolation,
//! confidentiality or storage ordering.

mod field;

use alloc::vec::Vec;
use field::{coefficients, locator, mul, point, syndromes, weights};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Context,
    Distance,
    Integrity,
    Allocation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seal {
    domain: [u8; 32],
    generation: u64,
    len: usize,
    data: u8,
    parity: u8,
    digest: [u8; 32],
}

pub struct Archive {
    pub seal: Seal,
    /// The index is part of the representation. Preserve holes as None.
    pub shards: Vec<Option<Vec<u8>>>,
}

struct Sample<'a> {
    x: u8,
    row: &'a [u8],
}

fn blank(len: usize) -> Result<Vec<u8>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| Error::Allocation)?;
    v.resize(len, 0);
    Ok(v)
}

fn samples(shards: &[Option<Vec<u8>>], width: usize) -> Result<Vec<Sample<'_>>, Error> {
    let mut points = Vec::new();
    points
        .try_reserve_exact(shards.len())
        .map_err(|_| Error::Allocation)?;
    for (i, s) in shards.iter().enumerate() {
        if let Some(row) = s.as_deref().filter(|v| v.len() == width) {
            points.push(Sample { x: point(i), row });
        }
    }
    Ok(points)
}

fn interpolate(x: u8, basis: &[Sample<'_>], factors: &[u8; 255], out: &mut [u8]) {
    if let Some(s) = basis.iter().find(|s| s.x == x) {
        out.copy_from_slice(s.row);
        return;
    }
    let mut terms = [0; 255];
    coefficients(x, basis, factors, &mut terms);
    out.fill(0);
    for (s, c) in basis.iter().zip(terms) {
        for (value, &b) in out.iter_mut().zip(s.row) {
            *value ^= mul(c, b);
        }
    }
}

impl Archive {
    /// Encode the immutable bytes of one generation. Store the returned
    /// seal outside the failure domain before acknowledging publication.
    pub fn encode(
        domain: [u8; 32],
        generation: u64,
        bytes: &[u8],
        data: u8,
        parity: u8,
    ) -> Result<Self, Error> {
        let mut seal = Seal {
            domain,
            generation,
            len: bytes.len(),
            data,
            parity,
            digest: [0; 32],
        };
        let (n, k, width) = seal.geometry()?;
        seal.digest = seal.stamp(bytes);
        let mut shards = Vec::new();
        shards.try_reserve_exact(n).map_err(|_| Error::Allocation)?;
        for i in 0..n {
            let mut row = blank(width)?;
            if i < k {
                let from = (i * width).min(bytes.len());
                let end = ((i + 1) * width).min(bytes.len());
                row[..end - from].copy_from_slice(&bytes[from..end]);
            }
            shards.push(Some(row));
        }
        let (data_rows, parity_rows) = shards.split_at_mut(k);
        let basis = samples(data_rows, width)?;
        let factors = weights(&basis);
        for (j, target) in parity_rows.iter_mut().enumerate() {
            let out = target.as_deref_mut().ok_or(Error::Invalid)?;
            interpolate(point(k + j), &basis, &factors, out);
        }
        Ok(Self { seal, shards })
    }
}

/// Check all intact measurements against a single degree < k polynomial
/// in each column. Run error location only on the first disagreeing
/// column. After dropping a damaged row, earlier columns remain certified
/// by interpolation uniqueness on the remaining k or more sites.
fn correct(rows: &mut Vec<Sample<'_>>, k: usize, width: usize) -> Result<(), Error> {
    let redundancy = rows.len().checked_sub(k).ok_or(Error::Distance)?;
    let mut budget = redundancy / 2;
    let mut matrix = blank(k * redundancy)?;
    let mut column = 0;
    while column < width && rows.len() > k {
        let (basis, extra) = rows.split_at(k);
        let factors = weights(basis);
        for (s, line) in extra.iter().zip(matrix.chunks_exact_mut(k)) {
            coefficients(s.x, basis, &factors, line);
        }
        while column < width {
            let matches = extra.iter().zip(matrix.chunks_exact(k)).all(|(s, line)| {
                let mut prediction = 0;
                for (b, &c) in basis.iter().zip(line) {
                    prediction ^= mul(b.row[column], c);
                }
                prediction == s.row[column]
            });
            if !matches {
                break;
            }
            column += 1;
        }
        if column == width {
            break;
        }
        let mut buffer = [0; 255];
        let synd = &mut buffer[..extra.len()];
        syndromes(rows, column, synd);
        let (poly, degree) = locator(synd, budget).ok_or(Error::Distance)?;
        let before = rows.len();
        rows.retain(|s| poly[..=degree].iter().fold(0, |v, &c| mul(v, s.x) ^ c) != 0);
        // Require progress, a split locator and enough surviving sites.
        // No locator is itself trusted to certify the remaining columns.
        if before - rows.len() != degree || rows.len() < k {
            return Err(Error::Distance);
        }
        budget -= degree;
    }
    Ok(())
}

impl Seal {
    fn geometry(&self) -> Result<(usize, usize, usize), Error> {
        let n = usize::from(self.data.checked_add(self.parity).ok_or(Error::Invalid)?);
        let k = usize::from(self.data);
        if k == 0 || self.parity == 0 || self.generation == 0 {
            return Err(Error::Invalid);
        }
        let width = self.len.div_ceil(k);
        width.checked_mul(n).ok_or(Error::Invalid)?;
        Ok((n, k, width))
    }

    fn stamp(&self, bytes: &[u8]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"kagiroi.continuation.repair.v1\0");
        h.update(self.domain);
        h.update(self.generation.to_le_bytes());
        h.update((self.len as u64).to_le_bytes());
        h.update([self.data, self.parity]);
        h.update(bytes);
        h.finalize().into()
    }

    /// The caller supplies *expected* domain and generation, not values
    /// obtained from the suspect media. Never stages or returns partial data.
    pub fn recover(
        &self,
        domain: [u8; 32],
        generation: u64,
        shards: &[Option<Vec<u8>>],
    ) -> Result<Vec<u8>, Error> {
        if domain != self.domain || generation != self.generation {
            return Err(Error::Context);
        }
        let (n, k, width) = self.geometry()?;
        if shards.len() != n {
            return Err(Error::Invalid);
        }
        let mut rows = samples(shards, width)?;
        correct(&mut rows, k, width)?;
        let basis = &rows[..k];
        let factors = weights(basis);
        let mut result = blank(width * k)?;
        for i in 0..k {
            let out = &mut result[i * width..(i + 1) * width];
            interpolate(point(i), basis, &factors, out);
        }
        if result[self.len..].iter().any(|&b| b != 0) {
            return Err(Error::Integrity);
        }
        result.truncate(self.len);
        if self.stamp(&result) != self.digest {
            return Err(Error::Integrity);
        }
        Ok(result)
    }
}

/// Allocation-free special case of one systematic symbol and four
/// redundant evaluations. A constant polynomial evaluates to the same
/// byte everywhere. The five untrusted row bytes and the independent
/// current seal have different failure assumptions, even when co-located.
pub(super) struct Register {
    pub(super) rows: [u8; 5],
    seal: Seal,
}

impl Register {
    pub(super) fn new(domain: [u8; 32], generation: u64, value: u8) -> Option<Self> {
        if generation == 0 {
            return None;
        }
        let mut register = Self {
            rows: [0; 5],
            seal: Seal {
                domain,
                generation,
                len: 1,
                data: 1,
                parity: 4,
                digest: [0; 32],
            },
        };
        register.set(value);
        Some(register)
    }
    pub(super) fn set(&mut self, value: u8) {
        self.rows.fill(value);
        self.seal.digest = self.seal.stamp(&[value]);
    }
    pub(super) fn get(&self) -> Option<u8> {
        // Require the unique decoding radius even if the seal could
        // distinguish a candidate in a smaller minority.
        let value = *self
            .rows
            .iter()
            .find(|x| self.rows.iter().filter(|y| x == y).count() >= 3)?;
        (self.seal.stamp(&[value]) == self.seal.digest).then_some(value)
    }
}

#[cfg(test)]
mod tests;
