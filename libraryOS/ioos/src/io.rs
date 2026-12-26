use kagiroi_compat_rt as lc_io;
use libos_common::Result;
use libos_common::io::PortWidth;

/// Perform a raw port I/O read using the proposed SYS_EXO_PORT_IN syscall.
/// The current kernel does not implement this path yet, so the call will
/// return `Error::IOError` (ENOSYS) until the capability plumbing lands.
#[inline]
pub fn port_in(port: u16, width: PortWidth) -> Result<u32> {
    lc_io::port_in(width, port)
}

/// Perform a raw port I/O write using the proposed SYS_EXO_PORT_OUT syscall.
#[inline]
pub fn port_out(port: u16, width: PortWidth, value: u32) -> Result<()> {
    lc_io::port_out(width, port, value)
}

#[inline]
pub fn port_in_u8(port: u16) -> Result<u8> {
    port_in(port, PortWidth::U8).map(|v| v as u8)
}

#[inline]
pub fn port_in_u16(port: u16) -> Result<u16> {
    port_in(port, PortWidth::U16).map(|v| v as u16)
}

#[inline]
pub fn port_in_u32(port: u16) -> Result<u32> {
    port_in(port, PortWidth::U32)
}

#[inline]
pub fn port_out_u8(port: u16, value: u8) -> Result<()> {
    port_out(port, PortWidth::U8, value as u32)
}

#[inline]
pub fn port_out_u16(port: u16, value: u16) -> Result<()> {
    port_out(port, PortWidth::U16, value as u32)
}

#[inline]
pub fn port_out_u32(port: u16, value: u32) -> Result<()> {
    port_out(port, PortWidth::U32, value)
}
