#[cfg(not(target_os = "none"))]
pub fn serial_log(msg: &str) {
    println!("{msg}");
}

#[cfg(target_os = "none")]
pub fn serial_log(msg: &str) {
    kagiroi_kernel::serial_println!("{}", msg);
}
