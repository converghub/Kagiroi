use core::ptr;

use libos_common::eventtx;
use libos_common::proc_control::{
    PROC_CONTROL_FLAG_EXITED, control_page_ptr, read_doorbell_cap, read_exit_seq,
};

fn push_dec(buf: &mut [u8], mut v: u32) -> usize {
    if v == 0 {
        buf[0] = b'0';
        return 1;
    }
    let mut tmp = [0u8; 10];
    let mut n = 0;
    while v != 0 && n < tmp.len() {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    let mut i = 0;
    while i < n {
        buf[i] = tmp[n - 1 - i];
        i += 1;
    }
    n
}

fn emit_exit_log(pid: u32, status: i32) {
    let mut buf = [0u8; 64];
    let mut n = 0;
    let prefix = b"[PROC][EXIT] pid=";
    buf[n..n + prefix.len()].copy_from_slice(prefix);
    n += prefix.len();
    n += push_dec(&mut buf[n..], pid);
    let mid = b" status=";
    buf[n..n + mid.len()].copy_from_slice(mid);
    n += mid.len();
    if status < 0 {
        buf[n] = b'-';
        n += 1;
        n += push_dec(&mut buf[n..], status.wrapping_neg() as u32);
    } else {
        n += push_dec(&mut buf[n..], status as u32);
    }
    buf[n] = b'\n';
    n += 1;
    let _ = crate::sys_write(1, buf.as_ptr(), n);
}

pub fn notify_exit(status: i32) {
    let mut pte = [0u64; 2];
    let wrote = match crate::sys_debug_pte_query(
        libos_common::proc_control::control_base(),
        1,
        pte.as_mut_ptr() as usize,
    ) {
        Ok(wrote) => wrote,
        Err(_) => return,
    };
    if wrote == 0 || (pte[0] & 0x1) == 0 || pte[1] == 0 {
        return;
    }
    let ptr = unsafe { control_page_ptr() };
    let Some(ctrl) = ptr else {
        return;
    };
    let pid = crate::sys_getpid().unwrap_or(0);
    unsafe {
        ptr::write_volatile(&mut (*ctrl).exit_status, status);
        let seq = read_exit_seq(ctrl).wrapping_add(1);
        ptr::write_volatile(&mut (*ctrl).exit_seq, seq);
        let flags = ptr::read_volatile(&(*ctrl).flags);
        ptr::write_volatile(&mut (*ctrl).flags, flags | PROC_CONTROL_FLAG_EXITED);
        let cap = read_doorbell_cap(ctrl);
        let _ = eventtx::event_signal(&cap);
    }
    emit_exit_log(pid, status);
}
