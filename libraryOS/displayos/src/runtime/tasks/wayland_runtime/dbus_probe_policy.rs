//! Broker-origin observations are not application launch requests. A process
//! profile or exported interface never authorizes an additional application effect.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DbusServerCallKind {
    Introspect,
    IntrospectProbe,
    Activate,
    ActivateBadArgs,
    CommandLine,
    Ping,
    ActionsList,
    ActionsListBadArgs,
    ActionsBadMethod,
    ActionTrigger,
}

pub(super) fn allows_automatic_observation(
    kind: DbusServerCallKind,
    interface: &str,
    member: &str,
    signature: Option<&str>,
    body: &[u8],
) -> bool {
    if !body.is_empty() || !matches!(signature, None | Some("")) {
        return false;
    }
    matches!(
        (kind, interface, member),
        (
            DbusServerCallKind::Introspect | DbusServerCallKind::IntrospectProbe,
            "org.freedesktop.DBus.Introspectable",
            "Introspect"
        ) | (
            DbusServerCallKind::Ping,
            "org.freedesktop.DBus.Peer",
            "Ping"
        ) | (DbusServerCallKind::ActionsList, "org.gtk.Actions", "List")
    )
}

#[cfg(test)]
mod tests {
    use super::{DbusServerCallKind as Kind, allows_automatic_observation as allows};

    #[test]
    fn only_exact_argument_free_observations_are_admitted() {
        for (kind, interface, member) in [
            (
                Kind::Introspect,
                "org.freedesktop.DBus.Introspectable",
                "Introspect",
            ),
            (
                Kind::IntrospectProbe,
                "org.freedesktop.DBus.Introspectable",
                "Introspect",
            ),
            (Kind::Ping, "org.freedesktop.DBus.Peer", "Ping"),
            (Kind::ActionsList, "org.gtk.Actions", "List"),
        ] {
            assert!(allows(kind, interface, member, None, &[]));
            assert!(allows(kind, interface, member, Some(""), &[]));
            assert!(!allows(kind, interface, member, Some("s"), &[]));
            assert!(!allows(kind, interface, member, None, &[0]));
            assert!(!allows(kind, "org.gtk.Application", member, None, &[]));
            assert!(!allows(kind, interface, "Activate", None, &[]));
        }
    }

    #[test]
    fn activation_command_line_and_actions_need_a_real_requester() {
        for kind in [
            Kind::Activate,
            Kind::ActivateBadArgs,
            Kind::CommandLine,
            Kind::ActionsListBadArgs,
            Kind::ActionsBadMethod,
            Kind::ActionTrigger,
        ] {
            for (interface, member) in [
                ("org.gtk.Application", "Activate"),
                ("org.freedesktop.Application", "Activate"),
                ("org.gtk.Application", "CommandLine"),
                ("org.gtk.Actions", "Activate"),
                ("org.gtk.Actions", "List"),
                ("org.freedesktop.DBus.Peer", "Ping"),
            ] {
                assert!(!allows(kind, interface, member, None, &[]));
            }
        }
    }
}
