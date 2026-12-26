//! What a program that was started with fewer rights may not do with names.
//!
//! The word is a task's own (`proc_self::OP_WITHHOLD_V1`): bits are only ever
//! added, and every task it makes and every image it runs keeps them. The
//! Kernel gives the bits no meaning. It stamps a connection with the word of
//! the task that opened it, and the server of the names refuses by it. A word
//! of zero withholds nothing.

/// The names below `/home` and `/root`.
pub const HOME: u32 = 1 << 0;
pub const HOME_WRITE: u32 = 1 << 1;
/// The names below `/tmp`.
pub const TMP: u32 = 1 << 2;
pub const TMP_WRITE: u32 = 1 << 3;
/// The names below `/workspace`.
pub const WORK: u32 = 1 << 4;
pub const WORK_WRITE: u32 = 1 << 5;
/// Changing any other name: the image's own files stay readable.
pub const SYSTEM_WRITE: u32 = 1 << 6;
/// The folders below [`OWN_FOLDERS`], one of a program each. Which of them a
/// group reaches is told by twelve of these twenty-four bits ([`own`]): a
/// further bit leaves no folder at all, so what a group adds to its word never
/// leads it to another program's.
pub const OWN: u32 = ((1 << OWN_BITS) - 1) << OWN_SHIFT;
pub const ALL: u32 = (1 << (OWN_SHIFT + OWN_BITS)) - 1;

const OWN_SHIFT: u32 = 7;
const OWN_BITS: u32 = 24;
const OWN_SET: u32 = OWN_BITS / 2;

/// Where the programs' own folders are. A group that has given up any bit of
/// [`OWN`] sees none of them but its own.
pub const OWN_FOLDERS: &str = "/home/.apps";

/// `n` choose `k`: small enough for `u64` at every use here.
const fn choose(n: u32, k: u32) -> u64 {
    if k > n {
        return 0;
    }
    let (mut value, mut i) = (1, 0);
    while i < k {
        value = value * (n - i) as u64 / (i + 1) as u64;
        i += 1;
    }
    value
}

/// The bits of [`OWN`] that leave the folder with this number on its disk, or
/// `None` for a number too large to be written so.
pub const fn own(number: u64) -> Option<u32> {
    if number >= choose(OWN_BITS, OWN_SET) {
        return None;
    }
    let (mut rest, mut bits, mut place, mut left) = (number, 0, OWN_BITS, OWN_SET);
    while left > 0 {
        place -= 1;
        let below = choose(place, left);
        if below <= rest {
            rest -= below;
            bits |= 1 << place;
            left -= 1;
        }
    }
    Some(bits << OWN_SHIFT)
}

/// The number of the folder that is a group's own ([`own`]), if it has one.
pub const fn own_of(withheld: u32) -> Option<u64> {
    let bits = (withheld & OWN) >> OWN_SHIFT;
    if bits.count_ones() != OWN_SET {
        return None;
    }
    let (mut number, mut place, mut seen) = (0, 0, 0);
    while place < OWN_BITS {
        if bits & (1 << place) != 0 {
            seen += 1;
            number += choose(place, seen);
        }
        place += 1;
    }
    Some(number)
}

/// Whose names a path is among.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Home,
    Tmp,
    Work,
    System,
}

impl Place {
    /// The place of a path from the root (`tmp/x` or `/tmp/x`), without links
    /// or dots in it.
    pub fn of(path: &[u8]) -> Self {
        let path = path.strip_prefix(b"/").unwrap_or(path);
        match path.split(|&b| b == b'/').next().unwrap_or_default() {
            b"home" | b"root" => Self::Home,
            b"tmp" => Self::Tmp,
            b"workspace" => Self::Work,
            _ => Self::System,
        }
    }

    const fn bits(self) -> (u32, u32) {
        match self {
            Self::Home => (HOME, HOME_WRITE),
            Self::Tmp => (TMP, TMP_WRITE),
            Self::Work => (WORK, WORK_WRITE),
            Self::System => (0, SYSTEM_WRITE),
        }
    }

    /// Whether a task with the word `withheld` may see (or, with `writes`,
    /// change) what is there: `EACCES` where nothing is allowed, `EROFS`
    /// where only looking is.
    pub const fn admits(self, withheld: u32, writes: bool) -> Result<(), isize> {
        let (all, write) = self.bits();
        if withheld & all != 0 {
            Err(-crate::errno::EACCES)
        } else if writes && withheld & write != 0 {
            Err(-crate::errno::EROFS)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_told_by_the_first_name_only() {
        for (path, place) in [
            (&b"/home"[..], Place::Home),
            (b"home/dawn/tmp", Place::Home),
            (b"/root/.config", Place::Home),
            (b"/tmp/home", Place::Tmp),
            (b"workspace/kagiroi", Place::Work),
            (b"/homes/x", Place::System),
            (b"/tmpx", Place::System),
            (b"/", Place::System),
            (b"", Place::System),
            (b"/usr/home", Place::System),
        ] {
            assert_eq!(Place::of(path), place);
        }
    }

    #[test]
    fn no_bit_more_leads_to_another_folder() {
        assert_eq!(own_of(0), None);
        assert_eq!(own_of(OWN), None);
        assert_eq!(own_of(ALL), None);
        let last = choose(OWN_BITS, OWN_SET) - 1;
        assert_eq!(own(last + 1), None);
        for number in (0..3000).chain([65_535, 1_000_003, last]) {
            let bits = own(number).unwrap();
            assert_eq!(bits & !OWN, 0);
            // Whatever else is withheld, the folder is told the same.
            assert_eq!(own_of(bits), Some(number));
            assert_eq!(own_of(bits | (ALL & !OWN)), Some(number));
            for bit in (0..32).map(|bit| 1 << bit).filter(|bit| bits & bit == 0) {
                if bit & OWN != 0 {
                    assert_eq!(own_of(bits | bit), None);
                }
            }
        }
    }

    #[test]
    fn looking_and_changing_are_withheld_apart() {
        let (seen, read_only) = (Err(-crate::errno::EACCES), Err(-crate::errno::EROFS));
        for place in [Place::Home, Place::Tmp, Place::Work, Place::System] {
            assert_eq!(place.admits(0, true), Ok(()));
            assert_eq!(place.admits(ALL & !place.bits().0, false), Ok(()));
            assert_eq!(place.admits(ALL & !place.bits().0, true), read_only);
        }
        assert_eq!(Place::Home.admits(HOME, false), seen);
        assert_eq!(Place::Home.admits(HOME, true), seen);
        assert_eq!(Place::Tmp.admits(HOME | HOME_WRITE, true), Ok(()));
        // The image's own files stay readable whatever is withheld.
        assert_eq!(Place::System.admits(ALL, false), Ok(()));
    }
}
