//! Browser scheduling supplies readiness and wakeups. LibOS owns the counters
//! and the selection of ready interests, just as it does for native clients.
use libos_common::{
    Error,
    ipc::{epoll::Epoll, eventfd::EventFd, fd_table::FdOps},
};
use std::{cell::RefCell, collections::BTreeMap};

const LIMIT: usize = 128;
enum Handle {
    Counter(EventFd),
    Poll(Epoll),
}
thread_local! {
    static HANDLES: RefCell<BTreeMap<u32, Handle>> = const { RefCell::new(BTreeMap::new()) };
    static READY: RefCell<[u32; LIMIT]> = const { RefCell::new([0; LIMIT]) };
    static COUNTER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
fn insert(handle: Handle) -> i32 {
    HANDLES.with_borrow_mut(|table| {
        let Some(id) = (1..=LIMIT as u32).find(|k| !table.contains_key(k)) else {
            return -24;
        };
        table.insert(id, handle);
        id as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn counter_new(value: u32, semaphore: bool) -> i32 {
    insert(Handle::Counter(EventFd::new(
        u64::from(value),
        true,
        semaphore,
    )))
}
#[unsafe(no_mangle)]
pub extern "C" fn counter_io(id: u32, write: bool, value: u64) -> i32 {
    HANDLES.with_borrow_mut(|table| {
        let Some(Handle::Counter(counter)) = table.get_mut(&id) else {
            return -9;
        };
        let mut bytes = value.to_le_bytes();
        let result = if write {
            counter.write(&bytes)
        } else {
            counter.read(&mut bytes)
        };
        match result {
            Ok(n) => {
                if !write {
                    COUNTER.set(u64::from_le_bytes(bytes));
                }
                n as i32
            }
            Err(Error::WouldBlock) => -11,
            Err(Error::InvalidArgument) => -22,
            Err(_) => -5,
        }
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn counter_value() -> u64 {
    COUNTER.get()
}
#[unsafe(no_mangle)]
pub extern "C" fn counter_ready(id: u32) -> i32 {
    HANDLES.with_borrow(|table| match table.get(&id) {
        Some(Handle::Counter(counter)) => counter.poll().map_or(-5, |mask| mask as i32),
        _ => -9,
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn pollset_new() -> i32 {
    insert(Handle::Poll(Epoll::new()))
}
#[unsafe(no_mangle)]
pub extern "C" fn pollset_change(id: u32, slot: usize, op: u32, mask: u32) -> i32 {
    if slot >= LIMIT {
        return -22;
    }
    HANDLES.with_borrow_mut(|table| {
        let Some(Handle::Poll(set)) = table.get_mut(&id) else {
            return -9;
        };
        let fd = slot as i32;
        if op != 1 && op != 2 && op != 3 {
            return -22;
        }
        if op != 1 && set.del(fd).is_err() {
            return -2;
        }
        if op != 2 && set.add(fd, mask | 0x18).is_err() {
            return -12;
        }
        0
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn pollset_ready_buffer() -> *mut u32 {
    READY.with_borrow_mut(|data| data.as_mut_ptr())
}
#[unsafe(no_mangle)]
pub extern "C" fn pollset_collect(id: u32) -> i32 {
    HANDLES.with_borrow(|table| {
        let Some(Handle::Poll(set)) = table.get(&id) else {
            return -9;
        };
        READY.with_borrow_mut(|masks| {
            let Ok(ready) =
                set.poll(|slot| masks.get(slot as usize).copied().ok_or(Error::NotFound))
            else {
                return -5;
            };
            masks.fill(0);
            for event in &ready {
                masks[event.fd as usize] = event.events;
            }
            ready.len() as i32
        })
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn event_handle_close(id: u32) {
    HANDLES.with_borrow_mut(|table| table.remove(&id));
}
