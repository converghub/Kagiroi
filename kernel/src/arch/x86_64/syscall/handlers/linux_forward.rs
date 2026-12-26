pub(super) fn sys_exo_cache_maint(
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    (-(abi::errno::ENOSYS as isize)) as usize
}
