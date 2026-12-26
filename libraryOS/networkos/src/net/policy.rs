use super::{Ipv4Addr, Ipv6Addr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NamespaceRoute {
    External,
    Loopback,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NetNamespacePolicy {
    net_ns: u32,
}

impl NetNamespacePolicy {
    pub(crate) const ROOT_NAMESPACE: u32 = 0;
    const IPV6_LOOPBACK: Ipv6Addr = Ipv6Addr([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);

    pub(crate) const fn new(net_ns: u32) -> Self {
        Self { net_ns }
    }

    pub(crate) const fn net_ns(self) -> u32 {
        self.net_ns
    }

    pub(crate) const fn is_root_namespace(self) -> bool {
        self.net_ns == Self::ROOT_NAMESPACE
    }

    pub(crate) const fn allows_external(self) -> bool {
        self.is_root_namespace()
    }

    pub(crate) const fn allows_loopback_only(self) -> bool {
        !self.is_root_namespace()
    }

    pub(crate) const fn allows_v1_rx_delivery(self) -> bool {
        self.net_ns == Self::ROOT_NAMESPACE
    }

    pub(crate) const fn allows_control_plane(self) -> bool {
        self.allows_external()
    }

    pub(crate) fn route_ipv4(self, dst_ip: Ipv4Addr) -> NamespaceRoute {
        if dst_ip.0[0] == 127 {
            NamespaceRoute::Loopback
        } else if self.allows_external() {
            NamespaceRoute::External
        } else {
            NamespaceRoute::Deny
        }
    }

    pub(crate) fn route_ipv6(self, dst_ip: Ipv6Addr) -> NamespaceRoute {
        if dst_ip == Self::IPV6_LOOPBACK {
            NamespaceRoute::Loopback
        } else if self.allows_external() {
            NamespaceRoute::External
        } else {
            NamespaceRoute::Deny
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NamespaceRoute, NetNamespacePolicy};
    use crate::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn loopback_never_uses_external_delivery_in_any_namespace() {
        for namespace in [NetNamespacePolicy::ROOT_NAMESPACE, 7] {
            let policy = NetNamespacePolicy::new(namespace);
            for address in [[127, 0, 0, 1], [127, 1, 2, 3], [127, 255, 255, 255]] {
                assert_eq!(
                    policy.route_ipv4(Ipv4Addr(address)),
                    NamespaceRoute::Loopback
                );
            }
            assert_eq!(
                policy.route_ipv6(NetNamespacePolicy::IPV6_LOOPBACK),
                NamespaceRoute::Loopback
            );
            let external = if namespace == 0 {
                NamespaceRoute::External
            } else {
                NamespaceRoute::Deny
            };
            assert_eq!(policy.route_ipv4(Ipv4Addr([126, 255, 255, 255])), external);
            assert_eq!(policy.route_ipv4(Ipv4Addr([128, 0, 0, 1])), external);
            assert_eq!(
                policy.route_ipv6(Ipv6Addr([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2])),
                external
            );
        }
    }

    #[test]
    fn root_namespace_allows_external_and_control_plane() {
        let policy = NetNamespacePolicy::new(NetNamespacePolicy::ROOT_NAMESPACE);

        assert!(policy.is_root_namespace());
        assert!(policy.allows_external());
        assert!(policy.allows_control_plane());
        assert!(policy.allows_v1_rx_delivery());
        assert_eq!(
            policy.route_ipv4(Ipv4Addr([10, 0, 2, 2])),
            NamespaceRoute::External
        );
        assert_eq!(
            policy.route_ipv6(Ipv6Addr([
                0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0x02, 0, 0, 0xff, 0xfe, 0, 0, 0x02
            ])),
            NamespaceRoute::External
        );
    }

    #[test]
    fn non_root_namespace_is_loopback_only() {
        let policy = NetNamespacePolicy::new(0x42);

        assert!(policy.allows_loopback_only());
        assert!(!policy.allows_external());
        assert!(!policy.allows_control_plane());
        assert!(!policy.allows_v1_rx_delivery());
        assert_eq!(
            policy.route_ipv4(Ipv4Addr([127, 0, 0, 1])),
            NamespaceRoute::Loopback
        );
        assert_eq!(
            policy.route_ipv4(Ipv4Addr([10, 0, 2, 2])),
            NamespaceRoute::Deny
        );
        assert_eq!(
            policy.route_ipv6(Ipv6Addr([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1])),
            NamespaceRoute::Loopback
        );
        assert_eq!(
            policy.route_ipv6(Ipv6Addr([
                0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0x02, 0, 0, 0xff, 0xfe, 0, 0, 0x02
            ])),
            NamespaceRoute::Deny
        );
    }

    #[test]
    fn non_root_namespace_allows_loopback_for_udp_and_tcp_destinations() {
        let policy = NetNamespacePolicy::new(7);

        assert_eq!(
            policy.route_ipv4(Ipv4Addr([127, 0, 0, 1])),
            NamespaceRoute::Loopback
        );
        assert_eq!(
            policy.route_ipv6(Ipv6Addr([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1])),
            NamespaceRoute::Loopback
        );
    }

    #[test]
    fn non_root_namespace_denies_external_destinations() {
        let policy = NetNamespacePolicy::new(9);

        assert_eq!(
            policy.route_ipv4(Ipv4Addr([10, 0, 2, 2])),
            NamespaceRoute::Deny
        );
        assert_eq!(
            policy.route_ipv6(Ipv6Addr([
                0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0x02, 0, 0, 0xff, 0xfe, 0, 0, 0x02
            ])),
            NamespaceRoute::Deny
        );
    }

    #[test]
    fn v1_rx_delivery_is_root_namespace_only() {
        assert!(NetNamespacePolicy::new(0).allows_v1_rx_delivery());
        assert!(!NetNamespacePolicy::new(1).allows_v1_rx_delivery());
    }
}
