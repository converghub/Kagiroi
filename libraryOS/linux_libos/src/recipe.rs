//! Bounded instructions inferred by an opt-in Linux compatibility experiment.
//!
//! A recipe contains no pointers, path names, executable identity, Linux
//! numbers or native code. Its instructions operate on local IPC objects,
//! policy and clock masks, and descriptor allocation and reporting.
//! An empty program asks to *observe* misses. No recipe means no redirect.
//! This is process-local configuration, not evidence of authorization.

pub const ENV: &[u8] = b"KAGIROI_ABI_RECIPE=";
pub const BYTES: usize = 3 + 2 * 11;
pub const CALLS: [u64; 19] = [
    102, 103, 107, 108, 109, 110, 111, 125, 126, 143, 145, 190, 191, 192, 193, 194, 195, 196, 197,
];
pub const fn owns(nr: u64) -> bool {
    matches!(nr,102 | 103 | 107..=111 | 125 | 126 | 143 | 145 | 190..=197)
}

pub const LIMIT: u16 = 32767;
pub const WIDTH: usize = 4;
pub const MAX_OPS: usize = 16;
pub const REMOVED: u64 = 1 << 63;

/// Bytes of `struct seminfo`: ten 32-bit words.
pub const SEMINFO_BYTES: usize = 40;

/// The `struct seminfo` of `sets` sets of `WIDTH` semaphores: the maxima a
/// set, a call and a value have here. The last two words are the size of an
/// undo entry and the largest adjustment, or with `used` the sets and the
/// semaphores in use (`SEM_INFO`).
pub fn seminfo(sets: i32, used: Option<[i32; 2]>) -> [u8; SEMINFO_BYTES] {
    const UNDO_BYTES: i32 = 20;
    let (width, limit) = (WIDTH as i32, i32::from(LIMIT));
    let all = sets * width;
    let [size, adjust] = used.unwrap_or([UNDO_BYTES, limit]);
    let ops = MAX_OPS as i32;
    let words = [all, sets, all, all, width, ops, ops, size, limit, adjust];
    let mut out = [0; SEMINFO_BYTES];
    for (chunk, word) in out.chunks_exact_mut(4).zip(words) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    out
}
pub const NOWAIT: u16 = 0o4000;
pub const READ: u32 = 0o400;
pub const WRITE: u32 = 0o200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Program {
    pub aliases: bool,
    pub lowest: bool,
    pub notifications: bool,
    pub origins: bool,
    pub real: bool,
    pub streams: bool,
    pub same_ids: bool,
    ops: [u8; 3],
    policies: u8,
    elevated: u8,
    low: u8,
    high: u8,
    descriptors: [u8; 2],
    clocks: u8,
}

impl Program {
    /// A version and eleven octets of lower-case hex. Version 2 adds
    /// origins (bit 4). Version 3 opts into independent real interval
    /// delivery (bit 5), requiring notification and origin routes. Version 4
    /// adds independent stream descriptions (bit 6) and requests for the
    /// unchanged real and effective IDs (bit 7). An instruction
    /// family is either absent (all zero) or complete. Fail closed on
    /// trailing bytes, partially encoded families and unknown instructions.
    pub fn decode(text: &[u8]) -> Option<Self> {
        if text.len() != BYTES {
            return None;
        }
        let digit = |b: u8| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        };
        let mut code = [0; 11];
        for (byte, pair) in code.iter_mut().zip(text[3..].chunks_exact(2)) {
            *byte = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        let [
            features,
            minus,
            zero,
            plus,
            policies,
            elevated,
            low,
            high,
            soft,
            hard,
            clocks,
        ] = code;
        let ops = [minus, zero, plus];
        let version = if features & 0xc0 != 0 {
            b"v4:"
        } else if features & 0x20 != 0 {
            b"v3:"
        } else if features & 0x10 != 0 {
            b"v2:"
        } else {
            b"v1:"
        };
        if !text.starts_with(version)
            || features & !0xf7 != 0
            || (features & 0x20 != 0 && features & 0x14 != 0x14)
            || (features & 4 != 0 && clocks == 0)
            || (ops != [0; 3] && !ops.iter().all(|op| (1..=3).contains(op)))
            || elevated & !policies != 0
            || (elevated == 0 && (low != 0 || high != 0))
            || (elevated != 0 && low == 0)
            || low > high
            || high > 99
            || ((soft != 0 || hard != 0) && (!(8..=20).contains(&soft) || soft > hard || hard > 20))
            || clocks & !3 != 0
        {
            return None;
        }
        Some(Self {
            aliases: features & 1 != 0,
            lowest: features & 2 != 0,
            notifications: features & 4 != 0,
            origins: features & 0x10 != 0,
            real: features & 0x20 != 0,
            streams: features & 0x40 != 0,
            same_ids: features & 0x80 != 0,
            ops,
            policies,
            elevated,
            low,
            high,
            descriptors: [soft, hard],
            clocks,
        })
    }

    pub fn timer_clocks(self) -> u8 {
        self.clocks
    }

    /// A requested launch ceiling. It cannot raise an inherited limit.
    pub fn nofile(self) -> Option<[u64; 2]> {
        (self.descriptors[0] != 0).then(|| self.descriptors.map(|n| 1u64 << n))
    }

    pub fn counters(self) -> bool {
        self.ops[0] != 0
    }

    pub fn priority(self, policy: u32, maximum: bool) -> i64 {
        if self.policies == 0 {
            -38
        } else if policy >= 8 || self.policies >> policy & 1 == 0 {
            -22
        } else if self.elevated >> policy & 1 == 0 {
            0
        } else {
            i64::from(if maximum { self.high } else { self.low })
        }
    }

    /// Evaluate only in a private scratch word. The caller publishes the
    /// complete vector by ONE compare-exchange, or nothing at all.
    pub fn evaluate(self, original: u64, entries: &[Entry]) -> Result<Outcome, i64> {
        let mut word = original;
        for op in entries {
            let n = usize::from(op.index);
            if n >= WIDTH {
                return Err(-27);
            }
            let magnitude = op.delta.unsigned_abs();
            let before = value(word, n);
            let instruction = self.ops[usize::from(op.delta >= 0) + usize::from(op.delta > 0)];
            let after = match instruction {
                1 => before
                    .checked_add(magnitude)
                    .filter(|x| *x <= LIMIT)
                    .ok_or(-34)?,
                2 if before >= magnitude => before - magnitude,
                3 if before == 0 => 0,
                2 | 3 if op.flags & NOWAIT != 0 => return Err(-11),
                2 | 3 => {
                    return Ok(Outcome::Wait {
                        index: n,
                        zero: instruction == 3,
                    });
                }
                _ => return Err(-38),
            };
            word = replace(word, n, after);
        }
        Ok(Outcome::Publish(word))
    }
}

/// A reused slot always has a different positive ID. An exhausted slot
/// remains retired rather than wrapping around to a stale handle.
pub fn next_id(last: u32, index: usize, slots: usize) -> Option<u32> {
    let first = (index as u32).checked_add(1)?;
    let n = if last == 0 {
        first
    } else {
        last.checked_add(slots as u32)?
    };
    (n <= i32::MAX as u32 && slots != 0 && (n - 1) as usize % slots == index).then_some(n)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Publish(u64),
    Wait { index: usize, zero: bool },
}

/// Validated by both semget and shmget. No named IPC namespace.
pub fn private(key: u64, flags: u32) -> Result<u32, i64> {
    if key as i32 != 0 || flags & !0o3777 != 0 {
        Err(-95)
    } else {
        Ok(flags & (READ | WRITE))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub index: u16,
    pub delta: i16,
    pub flags: u16,
}

impl Entry {
    pub fn parse(bytes: &[u8], count: usize) -> Result<Self, i64> {
        let &[a, b, c, d, e, f] = bytes else {
            return Err(-22);
        };
        let index = u16::from_le_bytes([a, b]);
        let flags = u16::from_le_bytes([e, f]);
        if usize::from(index) >= count {
            return Err(-27);
        }
        if flags & !NOWAIT != 0 {
            return Err(-95);
        }
        Ok(Self {
            index,
            delta: i16::from_le_bytes([c, d]),
            flags,
        })
    }
}

/// The packed state has four 15-bit fields. Remaining bits never come
/// from application data. Bit 63 serializes removal with all operations.
pub fn value(word: u64, n: usize) -> u16 {
    ((word >> (n * 15)) as u16) & LIMIT
}

pub fn replace(word: u64, n: usize, next: u16) -> u64 {
    let shift = n * 15;
    (word & !(u64::from(LIMIT) << shift)) | (u64::from(next & LIMIT) << shift)
}

#[cfg(test)]
mod tests;

/// A delivery already claimed in the kernel binds the immutable timer
/// identity and a particular arm. Only the latest arm may advance time.
/// A timer id is never reused during the lifetime of an image.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Arms {
    last: u32,
    pub current: u64,
    pub retained: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimedArm {
    Current,
    Retained,
    Replaced,
}

impl Arms {
    pub const EMPTY: Self = Self {
        last: 0,
        current: 0,
        retained: 0,
    };

    pub fn next(self, tag: u32) -> Option<u64> {
        let id = self.last.checked_add(1)?;
        (tag != 0).then_some(u64::from(tag) << 32 | u64::from(id))
    }

    /// Called after a successful slot update. A disarm cannot reset the
    /// serial. A future arm of this timer must have a distinct cookie.
    pub fn published(&mut self, cookie: u64, kept: u8) {
        match kept {
            0 => self.retained = 0,
            1 => self.retained = self.current,
            _ => {}
        }
        if cookie != 0 {
            self.last = cookie as u32;
        }
        self.current = cookie;
    }

    /// Only for an event which won the kernel's single-consumer claim.
    /// A newer schedule may have replaced either or both slots since.
    pub fn classify(self, tag: u32, cookie: u64) -> Option<ClaimedArm> {
        let arm = cookie as u32;
        if tag == 0 || cookie >> 32 != u64::from(tag) || arm == 0 || arm > self.last {
            None
        } else if cookie == self.current {
            Some(ClaimedArm::Current)
        } else if cookie == self.retained {
            Some(ClaimedArm::Retained)
        } else {
            Some(ClaimedArm::Replaced)
        }
    }
}

/// POSIX deadlines for a timer observed by its owner. A missed period
/// advances to the next point on the original grid; never drift by now + d.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deadline {
    pub first: u64,
    pub interval: u64,
}

impl Deadline {
    pub const DISARMED: Self = Self {
        first: 0,
        interval: 0,
    };

    pub fn set(now: u64, initial: u64, interval: u64, absolute: bool) -> Self {
        if initial == 0 {
            return Self::DISARMED;
        }
        Self {
            first: if absolute {
                initial
            } else {
                now.saturating_add(initial)
            },
            interval,
        }
    }

    pub fn left(self, now: u64) -> u64 {
        if self.first == 0 {
            0
        } else if self.first > now {
            self.first - now
        } else if self.interval == 0 {
            0
        } else {
            self.interval - (now - self.first) % self.interval
        }
    }

    /// Deliver exactly one expiry. Count full extra periods on the
    /// original grid, including periods spent masked. The next point must
    /// be strictly in the future, even when the count saturated.
    pub fn delivered(self, now: u64) -> Option<(Self, u32)> {
        if self.first == 0 || now < self.first {
            return None;
        }
        if self.interval == 0 {
            return Some((Self::DISARMED, 0));
        }
        let count = (now - self.first) / self.interval;
        let next = now
            .checked_add(self.left(now))
            .map_or(Self::DISARMED, |first| Self {
                first,
                interval: self.interval,
            });
        Some((next, count.min(i32::MAX as u64) as u32))
    }

    /// For SIGEV_NONE the Linux query retains the next point on the
    /// old grid, but stops advancing the grid after a disarm.
    pub fn stopped(self, now: u64, notification: bool) -> Self {
        if notification {
            Self::DISARMED
        } else {
            Self::set(now, self.left(now), 0, false)
        }
    }
}

/// Linux AArch64 itimerval. Both supplied timevals are validated even
/// when the initial value is zero. The kernel's ktime_t is signed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RealInterval {
    pub initial: u64,
    pub interval: u64,
}

impl RealInterval {
    pub fn decode(bytes: &[u8; 32]) -> Option<Self> {
        fn ns(raw: &[u8]) -> Option<u64> {
            let sec = i64::from_le_bytes(raw[..8].try_into().ok()?);
            let usec = i64::from_le_bytes(raw[8..].try_into().ok()?);
            if sec < 0 || !(0..1_000_000).contains(&usec) {
                return None;
            }
            // Saturation is tested at whole seconds, including the last
            // partially representable second of a signed ktime.
            Some(if sec >= i64::MAX / 1_000_000_000 {
                i64::MAX as u64
            } else {
                (sec * 1_000_000_000 + usec * 1000) as u64
            })
        }
        Some(Self {
            interval: ns(&bytes[..16])?,
            initial: ns(&bytes[16..])?,
        })
    }

    pub fn arm(self, now: u64) -> Deadline {
        let mut d = Deadline::set(now, self.initial, self.interval, false);
        d.first = d.first.min(i64::MAX as u64);
        d
    }

    pub fn encode(schedule: Deadline, now: u64) -> [u8; 32] {
        // While an expiry is pending REAL is stopped. A periodic timer
        // resumes on delivery, not on observation or passage of a period.
        let remaining = schedule.first.saturating_sub(now);
        let mut bytes = [0; 32];
        for (pair, value) in bytes
            .chunks_exact_mut(16)
            .zip([schedule.interval, remaining])
        {
            pair[..8].copy_from_slice(&(value / 1_000_000_000).to_le_bytes());
            pair[8..].copy_from_slice(&(value % 1_000_000_000 / 1000).to_le_bytes());
        }
        bytes
    }
}
