//! Initial-image-only read-only delivery. Replies are data; Kernel authenticates
//! actual Source D, created Root/creator and real sealed declaration each call.
use abi::{capability::CapToken, initial_image_readonly as a, proof::Digest256};
pub fn preview(source: CapToken) -> Result<a::Preview, isize> {
    invoke(a::Request::preview(source)).map(|r| r.preview)
}
pub fn publish(
    source: CapToken,
    preview: a::Preview,
    target_root: CapToken,
    input_bootinfo_digest: Digest256,
) -> Result<a::Reply, isize> {
    invoke(a::Request::publish(
        source,
        preview,
        target_root,
        input_bootinfo_digest,
    ))
}
fn invoke(request: a::Request) -> Result<a::Reply, isize> {
    if !request.canonical() {
        return Err(-abi::errno::EINVAL);
    }
    let mut reply = a::Reply::default();
    let status = kagiroi_rt::sys::ask_again(|| unsafe {
        kagiroi_rt::sys::raw_syscall3(
            abi::syscall::SYS_EXO_INITIAL_IMAGE_READONLY_CAP_V1,
            &request as *const _ as usize,
            &mut reply as *mut _ as usize,
            0,
        )
    });
    if status != 0 {
        return Err(status);
    }
    reply
        .canonical_for(&request)
        .then_some(reply)
        .ok_or(-abi::errno::EIO)
}
