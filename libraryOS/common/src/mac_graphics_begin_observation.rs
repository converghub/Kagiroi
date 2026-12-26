//! Bounded observations from the existing composition-begin owner. Optional
//! cells distinguish unobserved data from actual zero; no authority is granted.
pub const CAPSET_BYTES: usize = 308;
pub const REQUEST_BYTES: usize = 128;
pub const GUARDS: u32 = (1 << 9) - 1;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandV1 {
    pub generation: u64,
    pub fence: u64,
    pub opcode: u32,
    pub queue_state: u32,
    pub expected_used: u16,
    pub observed_used: Option<u16>,
    pub response_type: Option<u32>,
    pub request: Option<([u8; REQUEST_BYTES], u16)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeV1 {
    pub generation: u64,
    pub features: u64,
    pub fence_before: u64,
    pub guards_observed: u32,
    pub guards_satisfied: u32,
    /// Actual width, height, stride bytes and framebuffer prefix bytes.
    pub output: [u32; 4],
    pub backing_iova: u64,
    pub caps: Option<[u8; CAPSET_BYTES]>,
    pub pipeline_after: Option<(u32, u32, u64)>,
    pub command: Option<CommandV1>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeginObservationV1 {
    pub error: u32,
    pub device_response: Option<u32>,
    /// Actual arguments are known even when the runtime cannot be borrowed.
    pub requested_sources: [[u32; 3]; 2],
    pub runtime: Option<RuntimeV1>,
}
pub fn error_label(code: u32) -> Option<&'static str> {
    Some(match code {
        1 => "feature",
        2 => "capset",
        3 => "geometry",
        4 => "backing",
        5 => "identity",
        6 => "order",
        7 => "fence",
        8 => "generation",
        9 => "staging",
        10 => "request",
        11 => "response",
        12 => "device",
        13 => "digest",
        14 => "payload",
        _ => return None,
    })
}
impl BeginObservationV1 {
    pub const BYTES: usize = 640;
    pub fn valid(&self) -> bool {
        if error_label(self.error).is_none() || (self.error == 12) != self.device_response.is_some()
        {
            return false;
        }
        let Some(r) = self.runtime else {
            return self.error == 6;
        };
        if r.guards_observed & !GUARDS != 0 || r.guards_satisfied & !r.guards_observed != 0 {
            return false;
        }
        if r.pipeline_after.is_some_and(|p| match p.0 {
            1 | 6 | 9 => p.1 > 255 || p.2 != 0,
            2 => p.1 > 1,
            4 => p.1 > 1 || p.2 != 0,
            3 | 5 | 7 | 8 | 10 | 11 => p.1 != 0 || p.2 != 0,
            _ => true,
        }) {
            return false;
        }
        r.command.is_none_or(|c| {
            c.generation == r.generation
                && c.fence > r.fence_before
                && (1..=7).contains(&c.queue_state)
                && c.request.is_none_or(|(b, n)| {
                    usize::from(n) >= 24
                        && usize::from(n) <= REQUEST_BYTES
                        && b[usize::from(n)..].iter().all(|v| *v == 0)
                        && get32(&b, 0) == c.opcode
                        && get32(&b, 4) == 1
                        && get64(&b, 8) == c.fence
                })
        })
    }
    pub fn encode(self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; Self::BYTES];
        b[..8].copy_from_slice(b"KGCBEG01");
        put16(&mut b, 8, 1);
        put16(&mut b, 10, Self::BYTES as u16);
        put32(&mut b, 12, self.error);
        let mut flags = u32::from(self.device_response.is_some()) << 2;
        if let Some(v) = self.device_response {
            put32(&mut b, 20, v);
        }
        for (i, s) in self.requested_sources.iter().flatten().enumerate() {
            put32(&mut b, 80 + i * 4, *s);
        }
        if let Some(r) = self.runtime {
            flags |= 1;
            for (o, v) in [
                (24, r.generation),
                (32, r.features),
                (40, r.fence_before),
                (72, r.backing_iova),
            ] {
                put64(&mut b, o, v);
            }
            put32(&mut b, 48, r.guards_observed);
            put32(&mut b, 52, r.guards_satisfied);
            for (i, v) in r.output.iter().enumerate() {
                put32(&mut b, 56 + i * 4, *v);
            }
            if let Some(caps) = r.caps {
                flags |= 2;
                b[156..464].copy_from_slice(&caps);
            }
            if let Some((kind, subkind, offset)) = r.pipeline_after {
                flags |= 16;
                put32(&mut b, 104, kind);
                put32(&mut b, 108, subkind);
                put64(&mut b, 112, offset);
            }
            if let Some(c) = r.command {
                flags |= 8;
                put64(&mut b, 120, c.generation);
                put64(&mut b, 128, c.fence);
                put32(&mut b, 136, c.opcode);
                put32(&mut b, 140, c.queue_state);
                put16(&mut b, 144, c.expected_used);
                let mut f = 0;
                if let Some(v) = c.observed_used {
                    f |= 1;
                    put16(&mut b, 146, v);
                }
                if let Some(v) = c.response_type {
                    f |= 2;
                    put32(&mut b, 148, v);
                }
                if let Some((bytes, n)) = c.request {
                    f |= 4;
                    put16(&mut b, 464, n);
                    b[468..596].copy_from_slice(&bytes);
                }
                put32(&mut b, 152, f);
            }
        }
        put32(&mut b, 16, flags);
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || &b[..8] != b"KGCBEG01"
            || get16(b, 8) != 1
            || get16(b, 10) != Self::BYTES as u16
        {
            return None;
        }
        let flags = get32(b, 16);
        if flags & !31 != 0 || (flags & 1 == 0 && flags & (2 | 8 | 16) != 0) {
            return None;
        }
        let requested_sources =
            core::array::from_fn(|i| core::array::from_fn(|k| get32(b, 80 + (i * 3 + k) * 4)));
        let runtime = if flags & 1 != 0 {
            let command = if flags & 8 != 0 {
                let f = get32(b, 152);
                if f & !7 != 0 {
                    return None;
                }
                Some(CommandV1 {
                    generation: get64(b, 120),
                    fence: get64(b, 128),
                    opcode: get32(b, 136),
                    queue_state: get32(b, 140),
                    expected_used: get16(b, 144),
                    observed_used: (f & 1 != 0).then(|| get16(b, 146)),
                    response_type: (f & 2 != 0).then(|| get32(b, 148)),
                    request: (f & 4 != 0).then(|| (b[468..596].try_into().unwrap(), get16(b, 464))),
                })
            } else {
                None
            };
            Some(RuntimeV1 {
                generation: get64(b, 24),
                features: get64(b, 32),
                fence_before: get64(b, 40),
                guards_observed: get32(b, 48),
                guards_satisfied: get32(b, 52),
                output: core::array::from_fn(|i| get32(b, 56 + i * 4)),
                backing_iova: get64(b, 72),
                caps: (flags & 2 != 0).then(|| b[156..464].try_into().unwrap()),
                pipeline_after: (flags & 16 != 0)
                    .then(|| (get32(b, 104), get32(b, 108), get64(b, 112))),
                command,
            })
        } else {
            None
        };
        let v = Self {
            error: get32(b, 12),
            device_response: (flags & 4 != 0).then(|| get32(b, 20)),
            requested_sources,
            runtime,
        };
        // Canonical re-encoding checks every unused byte and absent cell.
        (v.encode()?.as_slice() == b).then_some(v)
    }
}
fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn get16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn get32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn get64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
