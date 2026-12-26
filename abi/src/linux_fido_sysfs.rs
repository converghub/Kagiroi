//! Static names and metadata of the Linux FIDO sysfs presentation. Callers
//! supply access checks, live device facts and handle ownership separately.
//!
//! Since stage B7-2 the LinuxCompat service presents this tree as its
//! read-only `/sys` mount. The Kernel keeps the grant and the device: it
//! selects the mount only for a subject holding its FIDO grant and answers
//! the service's `SERVICE_OP_RING_FIDO_FACTS_V1` query with the [`SubjectFacts`] below.

use crate::fido_hid::{FidoDeviceInfo, MAX_DESCRIPTOR};
use crate::linux_operation::Name;

/// One field of an already granted device. A filtered caller may query
/// only the field its admitted ioctl selected, with the same descriptor.
pub const fn handle_field(request: u64) -> Option<u64> {
    use crate::fido_device::*;
    match request {
        0x80044801 => Some(FIELD_DESCRIPTOR_LENGTH),
        0x90044802 => Some(FIELD_DESCRIPTOR),
        0x80084803 => Some(FIELD_PRODUCT),
        _ if request & 0xc000ffff == 0x80004804 => Some(FIELD_PRESENT),
        _ if request & 0xc000ffff == 0x80004805 => Some(FIELD_PORT),
        _ => None,
    }
}

pub const HIDRAW_CLASS: &str = "/sys/class/hidraw";
pub const HID_BUS: &str = "/sys/bus/hid";
pub const USB_BUS: &str = "/sys/bus/usb";
pub const HIDRAW0_CLASS_LINK: &str = "/sys/class/hidraw/hidraw0";

/// The character device number of `/dev/hidraw0`.
pub const HIDRAW_MAJOR: u32 = 240;
pub const HIDRAW_MINOR: u32 = 0;
pub const HIDRAW_NODE: &str = "/dev/hidraw0";

/// Endpoint names accept exactly open, access and stat. Neither a link
/// query nor a descriptor-only operation reads a pathname.
pub const fn endpoint_name(nr: u64, argument: u64, flags: u64) -> Option<Name> {
    match Name::decode(nr, argument, flags) {
        Some(Name::Link { .. }) | None => None,
        request => request,
    }
}

/// An exact endpoint request, after the caller has copied the terminated
/// name. Even an error reply requires the grant and a present device.
/// Only Claim may allocate an endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidrawPath {
    Claim(u32),
    Metadata,
    Reply(i64),
}

impl HidrawPath {
    pub fn for_node(nr: u64, name: &[u8], argument: u64) -> Option<Self> {
        Self::for_name(endpoint_name(nr, argument, 0)?, name)
    }

    pub fn for_name(request: Name, name: &[u8]) -> Option<Self> {
        if name != HIDRAW_NODE.as_bytes() {
            return None;
        }
        Some(match request {
            Name::Open { flags } if crate::fido_device::admissible_word(flags as u32) => {
                Self::Claim(flags as u32)
            }
            Name::Open { .. } => Self::Reply(-(crate::errno::EINVAL as i64)),
            Name::Access { mode, .. } if mode & !7 != 0 => {
                Self::Reply(-(crate::errno::EINVAL as i64))
            }
            Name::Access { mode, .. } if mode & 1 != 0 => {
                Self::Reply(-(crate::errno::EACCES as i64))
            }
            Name::Access { .. } => Self::Reply(0),
            Name::Stat { .. } => Self::Metadata,
            Name::Link { .. } => return None,
        })
    }

    pub const fn claim(self) -> Option<u32> {
        match self {
            Self::Claim(flags) => Some(flags),
            Self::Metadata | Self::Reply(_) => None,
        }
    }
}

/// A candidate held-handle operation. Validate flags only once the
/// descriptor is known to be a device, before checking its generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Read { destination: u64, count: usize },
    Write { source: u64, count: u64 },
    Metadata { out: u64, flags: u32 },
}

impl Held {
    pub const fn direct(nr: usize, b: u64, c: u64) -> Option<Self> {
        Some(match nr {
            63 => Self::Read {
                destination: b,
                count: c as usize,
            },
            64 => Self::Write {
                source: b,
                count: c,
            },
            80 => Self::Metadata { out: b, flags: 0 },
            _ => return None,
        })
    }

    pub fn empty_name(request: Name, empty: bool) -> Option<Self> {
        match request {
            Name::Stat { out, flags } if empty && flags & crate::boot_view::AT_EMPTY_PATH != 0 => {
                Some(Self::Metadata {
                    out,
                    flags: flags as u32,
                })
            }
            _ => None,
        }
    }

    pub const fn valid(self) -> bool {
        match self {
            Self::Metadata { flags, .. } => {
                flags & !(crate::boot_view::AT_EMPTY_PATH as u32 | 0x100 | 0x800) == 0
            }
            _ => true,
        }
    }
}

/// The same device presentation is used for a name and a checked handle.
/// Device ownership and the caller-visible IDs must be obtained separately.
pub fn hidraw_stat(uid: u32, gid: u32) -> [u8; crate::linux_stat::BYTES] {
    let mut stat = crate::linux_stat::Stat::new(0o020600, 1, 0, 0xf1d0);
    stat.st_rdev = (u64::from(HIDRAW_MAJOR) << 8) | u64::from(HIDRAW_MINOR);
    stat.st_dev = 0x0064;
    stat.st_uid = uid;
    stat.st_gid = gid;
    stat.to_le_bytes()
}

/// The disconnected tree, in directory iteration order.
pub const DIRECTORIES: [&str; 12] = [
    "/sys",
    "/sys/class",
    HIDRAW_CLASS,
    "/sys/dev",
    "/sys/dev/char",
    "/sys/devices",
    "/sys/devices/virtual",
    "/sys/bus",
    HID_BUS,
    "/sys/bus/hid/devices",
    USB_BUS,
    "/sys/bus/usb/devices",
];

pub const USB_INTERFACE_UEVENT: &str = "DEVTYPE=usb_interface\n";
pub const USB_DEVICE_UEVENT: &str = "DEVTYPE=usb_device\n";

pub const SYSFS_MAGIC: u64 = 0x6265_6572;

#[derive(Clone, Copy)]
pub enum NodeKind {
    Directory,
    Link,
    Attribute,
}

impl NodeKind {
    pub const fn stat_mode(self) -> u32 {
        match self {
            Self::Directory => 0o040555,
            Self::Link => 0o120777,
            Self::Attribute => 0o100444,
        }
    }

    pub const fn stat_nlink(self) -> u32 {
        match self {
            Self::Directory => 2,
            Self::Link | Self::Attribute => 1,
        }
    }

    /// The getdents64 `d_type` of a node of this kind.
    pub const fn dirent_type(self) -> u8 {
        match self {
            Self::Directory => 4,
            Self::Link => 10,
            Self::Attribute => 8,
        }
    }
}

/// Bytes of the existing AArch64 Linux `statfs` reply for this read-only tree.
pub fn statfs_bytes() -> [u8; 120] {
    let mut bytes = [0u8; 120];
    bytes[..8].copy_from_slice(&SYSFS_MAGIC.to_ne_bytes());
    bytes[8..16].copy_from_slice(&4096u64.to_ne_bytes());
    bytes[64..72].copy_from_slice(&255u64.to_ne_bytes());
    bytes[72..80].copy_from_slice(&4096u64.to_ne_bytes());
    bytes[80..88].copy_from_slice(&15u64.to_ne_bytes()); // RDONLY, NOSUID, NODEV, NOEXEC
    bytes
}

/// The kobject path of the forwarded authenticator below `/sys`, shared by
/// the sysfs tree and the uevent producer. The generation distinguishes a
/// new connection on the same physical port from the old kobject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevPath {
    pub port: u8,
    pub interface: u8,
    pub vendor: u16,
    pub product: u16,
    pub generation: u64,
}

impl core::fmt::Display for DevPath {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let Self {
            port,
            interface,
            vendor,
            product,
            generation,
        } = *self;
        write!(
            f,
            "/devices/virtual/dawn-fido/port{port}/port{port}-interface{interface}/0003:{vendor:04X}:{product:04X}.{generation:04X}/hidraw/hidraw0"
        )
    }
}

/// The stable inode number of a node: the 64-bit FNV-1a hash of its
/// absolute path (never zero), mixed with the generation of a device node.
pub fn inode(path: &str, generation: Option<u64>) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in path.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let path_inode = if hash == 0 { 1 } else { hash };
    (path_inode ^ generation.unwrap_or(0).rotate_left(17)).max(1)
}

/// The AArch64 Linux `struct stat` of a node: owner root, no device number,
/// zero times, 4096-byte blocks.
pub fn stat_bytes(kind: NodeKind, size: u64, inode: u64) -> [u8; 128] {
    let mut out = [0u8; 128];
    out[..8].copy_from_slice(&SYSFS_MAGIC.to_le_bytes());
    out[8..16].copy_from_slice(&inode.to_le_bytes());
    out[16..20].copy_from_slice(&kind.stat_mode().to_le_bytes());
    out[20..24].copy_from_slice(&kind.stat_nlink().to_le_bytes());
    out[48..56].copy_from_slice(&size.to_le_bytes());
    out[56..60].copy_from_slice(&4096u32.to_le_bytes());
    out[64..72].copy_from_slice(&size.div_ceil(512).to_le_bytes());
    out
}

/// Reply bytes of `SERVICE_OP_RING_FIDO_FACTS_V1`.
pub const SUBJECT_FACTS_BYTES: usize = 16 + MAX_DESCRIPTOR;

/// What the Kernel tells the LinuxCompat service about the subject of one
/// delivered `/sys` request: the subject holds the FIDO grant (otherwise
/// the query fails with `EACCES`) and this authenticator, if any, is
/// attached. Little-endian: generation (u64, zero without a device), port,
/// interface, vendor (u16), product (u16), descriptor length (u16), then
/// the report descriptor padded with zeros.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubjectFacts {
    pub generation: u64,
    pub port: u8,
    pub interface: u8,
    pub vendor: u16,
    pub product: u16,
    descriptor_len: u16,
    descriptor: [u8; MAX_DESCRIPTOR],
}

impl SubjectFacts {
    pub const NO_DEVICE: Self = Self {
        generation: 0,
        port: 0,
        interface: 0,
        vendor: 0,
        product: 0,
        descriptor_len: 0,
        descriptor: [0; MAX_DESCRIPTOR],
    };

    pub fn from_device(device: Option<&FidoDeviceInfo>) -> Self {
        let Some(d) = device else {
            return Self::NO_DEVICE;
        };
        let mut facts = Self {
            generation: d.generation,
            port: d.port,
            interface: d.interface,
            vendor: d.vendor,
            product: d.product,
            descriptor_len: d.descriptor_len.min(MAX_DESCRIPTOR as u16),
            descriptor: [0; MAX_DESCRIPTOR],
        };
        let len = usize::from(facts.descriptor_len);
        facts.descriptor[..len].copy_from_slice(&d.descriptor[..len]);
        facts
    }

    pub fn descriptor(&self) -> &[u8] {
        &self.descriptor[..usize::from(self.descriptor_len)]
    }

    /// A device appears in the tree only with a generation and a nonempty
    /// report descriptor.
    pub fn attached(&self) -> bool {
        self.generation != 0 && self.descriptor_len != 0
    }

    pub fn encode(&self) -> [u8; SUBJECT_FACTS_BYTES] {
        let mut out = [0u8; SUBJECT_FACTS_BYTES];
        out[..8].copy_from_slice(&self.generation.to_le_bytes());
        out[8] = self.port;
        out[9] = self.interface;
        out[10..12].copy_from_slice(&self.vendor.to_le_bytes());
        out[12..14].copy_from_slice(&self.product.to_le_bytes());
        out[14..16].copy_from_slice(&self.descriptor_len.to_le_bytes());
        out[16..].copy_from_slice(&self.descriptor);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; SUBJECT_FACTS_BYTES] = bytes.try_into().ok()?;
        let descriptor_len = u16::from_le_bytes([bytes[14], bytes[15]]);
        let len = usize::from(descriptor_len);
        if len > MAX_DESCRIPTOR || bytes[16 + len..].iter().any(|&b| b != 0) {
            return None;
        }
        let mut descriptor = [0; MAX_DESCRIPTOR];
        descriptor.copy_from_slice(&bytes[16..]);
        Some(Self {
            generation: u64::from_le_bytes(bytes[..8].try_into().ok()?),
            port: bytes[8],
            interface: bytes[9],
            vendor: u16::from_le_bytes([bytes[10], bytes[11]]),
            product: u16::from_le_bytes([bytes[12], bytes[13]]),
            descriptor_len,
            descriptor,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::string::ToString;

    #[test]
    fn device_path_names_port_interface_ids_and_generation() {
        let path = DevPath {
            port: 7,
            interface: 2,
            vendor: 0x1234,
            product: 0xcafe,
            generation: 31,
        };
        assert_eq!(
            path.to_string(),
            "/devices/virtual/dawn-fido/port7/port7-interface2/0003:1234:CAFE.001F/hidraw/hidraw0"
        );
    }

    #[test]
    fn subject_facts_round_trip_and_reject_a_long_or_dirty_descriptor() {
        let mut descriptor = [0; MAX_DESCRIPTOR];
        descriptor[..3].copy_from_slice(&[6, 0xd0, 0xf1]);
        let device = FidoDeviceInfo {
            generation: 9,
            port: 1,
            interface: 3,
            vendor: 0x1050,
            product: 0x0407,
            descriptor_len: 3,
            descriptor,
        };
        let facts = SubjectFacts::from_device(Some(&device));
        assert!(facts.attached());
        assert_eq!(facts.descriptor(), [6, 0xd0, 0xf1]);
        let bytes = facts.encode();
        assert_eq!(SubjectFacts::decode(&bytes), Some(facts));
        let mut long = bytes;
        long[14..16].copy_from_slice(&(MAX_DESCRIPTOR as u16 + 1).to_le_bytes());
        assert_eq!(SubjectFacts::decode(&long), None);
        let mut dirty = bytes;
        dirty[16 + 3] = 1;
        assert_eq!(SubjectFacts::decode(&dirty), None);
        assert_eq!(SubjectFacts::decode(&bytes[1..]), None);
        let none = SubjectFacts::from_device(None);
        assert!(!none.attached());
        assert_eq!(SubjectFacts::decode(&none.encode()), Some(none));
    }
}
