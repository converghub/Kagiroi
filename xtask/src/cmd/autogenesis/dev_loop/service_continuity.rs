//! Executable rootfs members have a dedicated cold-boot consumer outside the Cargo graph.
use super::*;

pub(super) fn requested(items: &[LiveItem]) -> bool {
    use crate::cmd::build::GUEST_SERVICE_SOURCES;
    let installed =
        |i: &LiveItem| i.rule == "apps-broad" && GUEST_SERVICE_SOURCES.contains(&i.path.as_str());
    items.iter().any(installed)
        && items.iter().all(|i| {
            installed(i)
                || (i.rule == "apps-broad"
                    && matches!(
                        i.path.as_str(),
                        "apps/guest_service/README.md"
                            | "apps/guest_service/guest_trial.py"
                            | "apps/guest_service/test_supervisor.py"
                            | "apps/guest_service/test_tools.py"
                    ))
                || TARGET_LIFECYCLE_RULES.contains(&i.rule.as_str())
        })
}

#[test]
fn another_guest_application_still_needs_its_own_consumer() {
    let item = |path: &str| LiveItem {
        rule: "apps-broad".into(),
        class: "guest-application".into(),
        path: path.into(),
    };
    assert!(requested(&[item("apps/guest_service/supervisor.py")]));
    assert!(!requested(&[item("apps/guest_service/README.md")]));
    assert!(!requested(&[
        item("apps/guest_service/tools.py"),
        item("apps/guest_service/other.py")
    ]));
}
