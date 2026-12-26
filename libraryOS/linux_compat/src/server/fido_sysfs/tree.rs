//! Read-only Linux sysfs view of the HID class driver and its one selected
//! authenticator. Paths below devices/virtual describe Dawn's forwarded USB
//! interface. Product strings and serial numbers are never synthesized.
//! Moved from the Kernel's `hid_sysfs_tree.rs` in stage B7-2; the device
//! facts come from the Kernel's `SERVICE_OP_RING_FIDO_FACTS_V1` answer.
use abi::linux_fido_sysfs::{
    DIRECTORIES, DevPath, HID_BUS, HIDRAW_CLASS, HIDRAW0_CLASS_LINK, USB_BUS, USB_DEVICE_UEVENT,
    USB_INTERFACE_UEVENT,
};
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

pub(super) struct Device<'a> {
    pub generation: u64,
    pub port: u8,
    pub interface: u8,
    pub vendor: u16,
    pub product: u16,
    pub descriptor: &'a [u8],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Data {
    Directory,
    Link(String),
    Attribute(Vec<u8>),
}

#[derive(Clone, Debug)]
pub(super) struct Node {
    pub path: String,
    pub generation: Option<u64>,
    pub data: Data,
}

pub(super) struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    pub(super) fn new(device: Option<Device<'_>>, major: u32, minor: u32) -> Self {
        let mut t = Self { nodes: Vec::new() };
        for path in DIRECTORIES {
            t.add(path, None, Data::Directory);
        }
        let Some(d) = device else {
            return t;
        };
        let g = Some(d.generation);
        let raw = format!(
            "/sys{}",
            DevPath {
                port: d.port,
                interface: d.interface,
                vendor: d.vendor,
                product: d.product,
                generation: d.generation,
            }
        );
        let (raw_dir, _) = raw.rsplit_once('/').expect("hidraw entry");
        let (hid, _) = raw_dir.rsplit_once('/').expect("hidraw class");
        let (iface, hid_name) = hid.rsplit_once('/').expect("HID ancestor");
        let (usb, iface_name) = iface.rsplit_once('/').expect("USB interface");
        let (controller, usb_name) = usb.rsplit_once('/').expect("USB device");
        for p in [controller, usb, iface, hid, raw_dir, &raw] {
            t.add(p, g, Data::Directory);
        }
        for (p, dst) in [
            (String::from(HIDRAW0_CLASS_LINK), raw.clone()),
            (format!("/sys/dev/char/{major}:{minor}"), raw.clone()),
            (format!("/sys/bus/usb/devices/{usb_name}"), usb.to_string()),
            (
                format!("/sys/bus/usb/devices/{iface_name}"),
                iface.to_string(),
            ),
            (format!("/sys/bus/hid/devices/{hid_name}"), hid.to_string()),
            (format!("{raw}/device"), hid.to_string()),
            (format!("{raw}/subsystem"), String::from(HIDRAW_CLASS)),
            (format!("{hid}/subsystem"), String::from(HID_BUS)),
            (format!("{iface}/subsystem"), String::from(USB_BUS)),
            (format!("{usb}/subsystem"), String::from(USB_BUS)),
        ] {
            t.add(&p, g, Data::Link(dst));
        }
        for (p, value) in [
            (
                format!("{raw}/uevent"),
                format!("MAJOR={major}\nMINOR={minor}\nDEVNAME=hidraw0\n"),
            ),
            (format!("{raw}/dev"), format!("{major}:{minor}\n")),
            (
                format!("{hid}/uevent"),
                format!("HID_ID=0003:{:08X}:{:08X}\n", d.vendor, d.product),
            ),
            (
                format!("{iface}/uevent"),
                String::from(USB_INTERFACE_UEVENT),
            ),
            (
                format!("{iface}/bInterfaceNumber"),
                format!("{:02x}\n", d.interface),
            ),
            (format!("{usb}/uevent"), String::from(USB_DEVICE_UEVENT)),
            (format!("{usb}/idVendor"), format!("{:04x}\n", d.vendor)),
            (format!("{usb}/idProduct"), format!("{:04x}\n", d.product)),
        ] {
            t.add(&p, g, Data::Attribute(value.into_bytes()));
        }
        t.add(
            &format!("{hid}/report_descriptor"),
            g,
            Data::Attribute(d.descriptor.to_vec()),
        );
        t
    }

    pub(super) fn retained(&self, path: &str, generation: Option<u64>) -> Option<&Node> {
        self.at(path).filter(|n| n.generation == generation)
    }

    fn add(&mut self, path: &str, generation: Option<u64>, data: Data) {
        self.nodes.push(Node {
            path: path.to_string(),
            generation,
            data,
        });
    }

    fn at(&self, path: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.path == path)
    }

    pub(super) fn children<'a>(&'a self, path: &str) -> impl Iterator<Item = (&'a str, &'a Data)> {
        let prefix = format!("{path}/");
        self.nodes.iter().filter_map(move |n| {
            let name = n.path.strip_prefix(&prefix)?;
            (!name.is_empty() && !name.contains('/')).then_some((name, &n.data))
        })
    }

    pub(super) fn resolve(&self, base: &str, path: &str, follow: bool) -> Result<&Node, Lookup> {
        if path.is_empty() {
            return Err(Lookup::Missing);
        }
        let mut remaining = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("{base}/{path}")
        };
        for _ in 0..41 {
            let mut current = String::new();
            let mut parts = remaining.split('/').filter(|c| !c.is_empty()).peekable();
            let mut next = None;
            while let Some(c) = parts.next() {
                if !current.is_empty()
                    && !self
                        .at(&current)
                        .is_some_and(|n| matches!(n.data, Data::Directory))
                {
                    return Err(Lookup::NotDirectory);
                }
                match c {
                    "." => continue,
                    ".." => {
                        current.truncate(current.rfind('/').unwrap_or(0));
                        continue;
                    }
                    _ => {
                        current.push('/');
                        current.push_str(c);
                    }
                }
                let node = self.at(&current).ok_or(Lookup::Missing)?;
                if let Data::Link(target) = &node.data
                    && (follow || parts.peek().is_some() || path.ends_with('/'))
                {
                    let mut suffix = target.clone();
                    for c in parts.by_ref() {
                        suffix.push('/');
                        suffix.push_str(c);
                    }
                    next = Some(suffix);
                    break;
                }
            }
            if let Some(n) = next {
                remaining = n;
                continue;
            }
            let node = self.at(&current).ok_or(Lookup::Missing)?;
            if path.ends_with('/') && !matches!(node.data, Data::Directory) {
                return Err(Lookup::NotDirectory);
            }
            return Ok(node);
        }
        Err(Lookup::Loop)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lookup {
    Missing,
    NotDirectory,
    Loop,
}
