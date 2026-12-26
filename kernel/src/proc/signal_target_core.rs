//! Who may end or signal whom across processes. Linux has users and ownership
//! for this; here the boundary is the one the Kernel already keeps: programs
//! may reach each other, and no program may reach a system service.

/// Whether a signal from `caller_group` may act on `target_group`. Signalling
/// the own group stays possible for everyone (`raise`, `abort`).
pub(crate) fn admits_signal(caller_group: u32, target_group: u32, target_is_service: bool) -> bool {
    target_group != 0 && (caller_group == target_group || !target_is_service)
}

#[cfg(test)]
mod tests {
    use super::admits_signal;

    #[test]
    fn a_program_reaches_programs_and_itself_but_no_service() {
        let (program, other, service) = (4110, 4115, 4102);
        assert!(admits_signal(program, other, false));
        assert!(admits_signal(program, program, false));
        assert!(!admits_signal(program, service, true));
        assert!(!admits_signal(service, 1, true));
        // A service may still end itself.
        assert!(admits_signal(service, service, true));
        assert!(!admits_signal(program, 0, false));
    }

    /// kill, tkill, tgkill, pidfd_send_signal and rt_sigqueueinfo share one
    /// delivery function. It decides before the probe signal 0 and before any
    /// state of the target changes.
    #[test]
    fn every_cross_process_signal_passes_the_one_check_first() {
        let delivery = include_str!("thread_exit.rs");
        let body = delivery
            .split_once("fn linux_deliver_signal(")
            .unwrap()
            .1
            .split_once("\n}\n")
            .unwrap()
            .0;
        let check = body.find("event_upcall::needs_termination(").unwrap();
        assert!(check < body.find("TASKS.terminate_group(").unwrap());
        let policy = include_str!("event_upcall.rs");
        let offer = policy.split_once("fn needs_termination(").unwrap().1;
        assert!(offer.contains("TASKS.offer_event("));
        assert!(offer.contains("super::compat_service_binding::is_bound_service_pid,"));
        let body = include_str!("event_upcall.rs")
            .split_once("fn offer_event(")
            .unwrap()
            .1
            .split_once("\n    }")
            .unwrap()
            .0;
        let check = body.find("admits_signal(").unwrap();
        assert!(body[check..].contains("return Err(-abi::errno::EPERM);"));
        for effect in [
            "if number == 0 {",
            "let mut states = self.lock();",
            ".offer(bit, forced, default_fatal,",
            "publish_event(tid);",
        ] {
            assert!(check < body.find(effect).unwrap(), "{effect}");
        }
        assert!(body.contains("[tid, group]"));
        assert!(body.contains("is_reserved_pid(pid) || is_service(pid)"));
        let path = include_str!("resident_call.rs");
        assert!(!path.contains(".terminate_group("));
        assert_eq!(path.matches("linux_deliver_signal(").count(), 1);
        assert!(!path.contains("linux_force_signal_terminate("));
        let request = path.split_once("Request::Signal {").unwrap().1;
        assert!(
            request.find("signal_target(pid, target, signal)").unwrap()
                < request
                    .find("linux_deliver_signal(tf, pid, tid, signal)")
                    .unwrap()
        );
    }
}
