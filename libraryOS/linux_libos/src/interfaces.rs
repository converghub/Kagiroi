//! What a socket answers about the network interfaces of its process
//! (netdevice(7)): the list of the addressed ones and what is asked of one by
//! its name or number. NetworkOS keeps the addresses; the Linux names, numbers
//! and records are here. An interface has no other fact: its hardware address
//! and packet size are not known here, and are refused rather than made up.

/// `struct ifreq`: a name, then what is asked of it.
pub const REQUEST_BYTES: usize = 40;
const NAME_BYTES: usize = 16;

pub const LIST: u32 = 0x8912; // SIOCGIFCONF
const NAME: u32 = 0x8910;
const FLAGS: u32 = 0x8913;
const ADDRESS: u32 = 0x8915;
const BROADCAST: u32 = 0x8919;
const NETMASK: u32 = 0x891b;
const INDEX: u32 = 0x8933;

const ENODEV: i64 = 19;
const ENOTTY: i64 = 25;
const EADDRNOTAVAIL: i64 = 99;
const AF_INET: u16 = 2;

/// The network a process is in, as NetworkOS answers it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Network {
    /// No connection to NetworkOS: no interface.
    Absent,
    /// Its own loopback alone: no uplink, or one this process is not told of.
    Loopback,
    Uplink {
        address: [u8; 4],
        mask: [u8; 4],
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Interface {
    name: &'static [u8],
    index: i32,
    flags: u16,
    address: [u8; 4],
    broadcast: [u8; 4],
    mask: [u8; 4],
}

impl Network {
    pub fn new(address: [u8; 4], mask: [u8; 4]) -> Self {
        if address == [0; 4] {
            Self::Loopback
        } else {
            Self::Uplink { address, mask }
        }
    }

    fn at(self, place: usize) -> Option<Interface> {
        match (place, self) {
            (0, Self::Loopback | Self::Uplink { .. }) => Some(Interface {
                name: b"lo",
                index: 1,
                flags: 0x49, // UP | LOOPBACK | RUNNING
                address: [127, 0, 0, 1],
                broadcast: [0; 4],
                mask: [255, 0, 0, 0],
            }),
            (1, Self::Uplink { address, mask }) => Some(Interface {
                name: b"eth0",
                index: 2,
                flags: 0x1043, // UP | BROADCAST | RUNNING | MULTICAST
                address,
                broadcast: (u32::from_ne_bytes(address) | !u32::from_ne_bytes(mask)).to_ne_bytes(),
                mask,
            }),
            _ => None,
        }
    }

    fn find(self, pick: impl Fn(&Interface) -> bool) -> Option<Interface> {
        (0..2).filter_map(|place| self.at(place)).find(pick)
    }

    /// The bytes the whole list takes.
    pub fn list_bytes(self) -> i32 {
        ((0..2).filter(|&place| self.at(place).is_some()).count() * REQUEST_BYTES) as i32
    }

    /// The records a buffer of `length` bytes takes: whole ones only.
    pub fn listed(self, length: i32) -> impl Iterator<Item = [u8; REQUEST_BYTES]> {
        let room = usize::try_from(length).unwrap_or(0) / REQUEST_BYTES;
        (0..2)
            .filter_map(move |place| self.at(place))
            .take(room)
            .map(|found| {
                let mut record = [0; REQUEST_BYTES];
                put_name(&mut record, found.name);
                put_address(&mut record, found.address);
                record
            })
    }
}

fn put_name(request: &mut [u8; REQUEST_BYTES], name: &[u8]) {
    request[..NAME_BYTES].fill(0);
    request[..name.len()].copy_from_slice(name);
}

fn put_address(request: &mut [u8; REQUEST_BYTES], address: [u8; 4]) {
    request[NAME_BYTES..NAME_BYTES + 16].fill(0);
    request[NAME_BYTES..NAME_BYTES + 2].copy_from_slice(&AF_INET.to_ne_bytes());
    request[NAME_BYTES + 4..NAME_BYTES + 8].copy_from_slice(&address);
}

/// Whether `command` asks about one interface in a way answered here. An IPv6
/// socket has no IPv4 address to ask for (ENOTTY).
pub fn asks(command: u32, v6: bool) -> bool {
    match command {
        NAME | FLAGS | INDEX => true,
        ADDRESS | BROADCAST | NETMASK => !v6,
        _ => false,
    }
}

/// Fill in what `command` asks of `request`; zero, or the refusal.
pub fn answer(network: Network, command: u32, request: &mut [u8; REQUEST_BYTES]) -> i64 {
    let word = |request: &[u8; REQUEST_BYTES]| {
        i32::from_ne_bytes(core::array::from_fn(|i| request[NAME_BYTES + i]))
    };
    if command == NAME {
        let index = word(request);
        return match network.find(|found| found.index == index) {
            Some(found) => {
                put_name(request, found.name);
                0
            }
            None => -ENODEV,
        };
    }
    // An alias ("eth0:1") names its interface, and an address of its own that
    // no interface has here.
    let asked = &request[..NAME_BYTES - 1];
    let end = asked.iter().position(|&b| b == 0).unwrap_or(asked.len());
    let base = asked[..end].iter().position(|&b| b == b':').unwrap_or(end);
    let Some(found) = network.find(|found| found.name == &request[..base]) else {
        return -ENODEV;
    };
    let address = match command {
        FLAGS => {
            request[NAME_BYTES..NAME_BYTES + 2].copy_from_slice(&found.flags.to_ne_bytes());
            return 0;
        }
        INDEX => {
            request[NAME_BYTES..NAME_BYTES + 4].copy_from_slice(&found.index.to_ne_bytes());
            return 0;
        }
        ADDRESS => found.address,
        BROADCAST => found.broadcast,
        NETMASK => found.mask,
        _ => return -ENOTTY,
    };
    if base != end {
        return -EADDRNOTAVAIL;
    }
    put_address(request, address);
    0
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    const HOME: Network = Network::Uplink {
        address: [10, 0, 2, 15],
        mask: [255, 255, 255, 0],
    };

    fn named(name: &[u8]) -> [u8; REQUEST_BYTES] {
        let mut request = [0xa5; REQUEST_BYTES];
        put_name(&mut request, name);
        request
    }

    #[test]
    fn a_list_holds_whole_records_and_its_size_is_asked_without_room() {
        assert_eq!(Network::new([0; 4], [0; 4]), Network::Loopback);
        assert_eq!(Network::new([10, 0, 2, 15], [255, 255, 255, 0]), HOME);
        for (network, bytes) in [(Network::Absent, 0), (Network::Loopback, 40), (HOME, 80)] {
            assert_eq!(network.list_bytes(), bytes);
        }
        for (length, records) in [
            (-1, 0),
            (0, 0),
            (39, 0),
            (40, 1),
            (79, 1),
            (80, 2),
            (400, 2),
        ] {
            assert_eq!(HOME.listed(length).count(), records, "{length}");
        }
        let all: Vec<_> = HOME.listed(400).collect();
        assert_eq!(&all[0][..3], b"lo\0");
        assert_eq!(&all[0][16..24], &[2, 0, 0, 0, 127, 0, 0, 1]);
        assert_eq!(&all[1][..5], b"eth0\0");
        assert_eq!(&all[1][16..24], &[2, 0, 0, 0, 10, 0, 2, 15]);
        assert_eq!(&all[1][24..], &[0; 16]);
        assert_eq!(Network::Absent.listed(400).count(), 0);
    }

    #[test]
    fn one_interface_is_asked_by_name_or_number_and_keeps_the_rest_of_its_record() {
        let mut request = named(b"eth0");
        assert_eq!(answer(HOME, FLAGS, &mut request), 0);
        assert_eq!(&request[16..18], &0x1043u16.to_ne_bytes());
        assert_eq!(&request[18..], &[0xa5; 22]);
        for (command, address) in [
            (ADDRESS, [10, 0, 2, 15]),
            (BROADCAST, [10, 0, 2, 255]),
            (NETMASK, [255, 255, 255, 0]),
        ] {
            let mut request = named(b"eth0");
            assert_eq!(answer(HOME, command, &mut request), 0);
            assert_eq!(&request[16..20], &[2, 0, 0, 0]);
            assert_eq!(&request[20..24], &address);
            assert_eq!(&request[24..32], &[0; 8]);
            assert_eq!(&request[32..], &[0xa5; 8]);
        }
        let mut request = named(b"lo");
        assert_eq!(answer(HOME, INDEX, &mut request), 0);
        assert_eq!(&request[16..20], &1i32.to_ne_bytes());
        request[..16].fill(b'x');
        assert_eq!(answer(HOME, NAME, &mut request), 0);
        assert_eq!(&request[..16], b"lo\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        request[16] = 9;
        assert_eq!(answer(HOME, NAME, &mut request), -ENODEV);
    }

    #[test]
    fn what_is_not_there_is_refused_as_linux_does() {
        for (network, name, command, refusal) in [
            (HOME, &b"wlan0"[..], FLAGS, ENODEV),
            (HOME, b"", ADDRESS, ENODEV),
            (HOME, b"eth0123456789abc", INDEX, ENODEV),
            (Network::Loopback, b"eth0", ADDRESS, ENODEV),
            (Network::Absent, b"lo", FLAGS, ENODEV),
            (HOME, b"eth0:1", ADDRESS, EADDRNOTAVAIL),
        ] {
            let mut request = named(name);
            let before = request;
            assert_eq!(answer(network, command, &mut request), -refusal);
            assert_eq!(request, before);
        }
        let mut alias = named(b"eth0:1");
        assert_eq!(answer(HOME, FLAGS, &mut alias), 0);
        assert_eq!(&alias[..7], b"eth0:1\0");
        assert!(asks(FLAGS, true) && asks(ADDRESS, false) && !asks(ADDRESS, true));
        // The hardware address, the packet size and every change.
        for command in [0x8927, 0x8921, 0x8914, 0x8916, LIST] {
            assert!(!asks(command, false));
        }
    }
}
