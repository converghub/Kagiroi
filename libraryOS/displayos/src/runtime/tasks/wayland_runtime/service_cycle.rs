//! The existing response consumer runs only at guard-free service boundaries.
//! It is a dependency pump, not a synchronous wait or a new scheduling effect.
pub(super) fn drive<P: Copy, O>(
    mut dependency: impl FnMut(),
    prepare: impl FnOnce() -> Option<P>,
    handoff: impl FnOnce(P) -> O,
    post_return: impl FnOnce(),
    finish: impl FnOnce(P, O),
) {
    dependency();
    let plan = prepare();
    dependency();
    if let Some(plan) = plan {
        let outcome = handoff(plan);
        dependency();
        post_return();
        finish(plan, outcome);
    }
}
