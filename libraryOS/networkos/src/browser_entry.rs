use networkos::browser::DatagramService;
use std::cell::{Cell, RefCell};
const MAX: usize = abi::net::NET_SOCK_MAX_PAYLOAD;
thread_local! {
    static NET:RefCell<DatagramService>=RefCell::new(DatagramService::default());
    static TRANSFER:RefCell<[u8;MAX]>=const{RefCell::new([0;MAX])};
    static SOURCE:Cell<u16>=const{Cell::new(0)};
}
fn number(result: Result<u32, i32>) -> i32 {
    result.map_or_else(|errno| errno, |value| value as i32)
}
#[unsafe(no_mangle)]
pub extern "C" fn udp_bind(port: u16) -> i32 {
    NET.with_borrow_mut(|n| number(n.bind(port)))
}
#[unsafe(no_mangle)]
pub extern "C" fn udp_port(id: u32) -> i32 {
    NET.with_borrow_mut(|n| number(n.port(id).map(u32::from)))
}
#[unsafe(no_mangle)]
pub extern "C" fn udp_close(id: u32) -> i32 {
    NET.with_borrow_mut(|n| number(n.close(id).map(|()| 0)))
}
#[unsafe(no_mangle)]
pub extern "C" fn udp_buffer() -> *mut u8 {
    TRANSFER.with_borrow_mut(|b| b.as_mut_ptr())
}
#[unsafe(no_mangle)]
pub extern "C" fn udp_capacity() -> usize {
    MAX
}
#[unsafe(no_mangle)]
pub extern "C" fn udp_send(id: u32, port: u16, len: usize) -> i32 {
    TRANSFER.with_borrow(|b| match b.get(..len) {
        Some(data) => NET.with_borrow_mut(|n| number(n.deliver(id, port, data))),
        None => -90,
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn udp_recv(id: u32, len: usize) -> i32 {
    TRANSFER.with_borrow_mut(|b| {
        NET.with_borrow_mut(|net| match net.receive(id, &mut b[..len.min(MAX)]) {
            Ok((n, port)) => {
                SOURCE.set(port);
                n as i32
            }
            Err(errno) => errno,
        })
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn udp_source_port() -> u16 {
    SOURCE.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn udp_readable(id: u32) -> i32 {
    NET.with_borrow_mut(|n| number(n.readable(id)))
}

thread_local! {
    static SOCKET_SLOT: RefCell<Option<kagiroi_compat_rt::net_socket::NetSockServerIpcV1Slot>>=const {RefCell::new(None)};
}
#[unsafe(no_mangle)]
pub extern "C" fn socket_slot_open(boot: *const u8) -> bool {
    let Some(info) = (unsafe { libos_common::bootinfo::BootInfo::from_ptr(boot) }) else {
        return false;
    };
    if !info.is_valid_tlv() {
        return false;
    }
    SOCKET_SLOT.with_borrow_mut(|slot| {
        if slot.is_some() {
            return false;
        }
        *slot = kagiroi_compat_rt::net_socket::NetSockServerIpcV1Slot::new(
            info,
            abi::net::NET_XCHAN_V1_SLOT_USER_APP,
        )
        .ok();
        slot.is_some()
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn socket_slot_step(pid: u32) -> i32 {
    SOCKET_SLOT.with_borrow_mut(|slot| match slot.as_mut() {
        Some(s) => NET.with_borrow_mut(|n| n.process_user_ring(s, pid).unwrap_or(-5)),
        None => -9,
    })
}
