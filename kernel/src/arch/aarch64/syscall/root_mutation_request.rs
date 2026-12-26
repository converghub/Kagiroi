//! Owned, unauthenticated input for a root mutation.
//!
//! User-copy custody must end before target MappingLease/RES/CapTable custody
//! begins. This snapshot only supplies a target hint and token bytes; the
//! production authority capture must still authenticate and pin their exact
//! current resource, capability slot, namespace and address incarnation.

/// Decode the complete syscall register before any permission bit is consumed.
/// R/W/X and the existing UC hint occupy bits 0..=3. Zero remains a valid
/// request shape; mapping semantics and capability checks are separate.
pub(super) fn page_permissions_from_syscall_v1(raw: u64) -> Result<u32, isize> {
    let bits = u32::try_from(raw).map_err(|_| -abi::errno::EINVAL)?;
    if bits & !0x0f != 0 {
        return Err(-abi::errno::EINVAL);
    }
    Ok(bits)
}

pub(super) struct RootMutationRequestV1 {
    capability: crate::cap::Capability,
}

impl RootMutationRequestV1 {
    pub(super) fn read_with(
        root_cap_ptr: u64,
        read: impl FnOnce(u64) -> Result<crate::cap::Capability, isize>,
    ) -> Result<Self, isize> {
        if root_cap_ptr == 0 {
            return Err(-abi::errno::EINVAL);
        }
        Self::from_owned_capability(read(root_cap_ptr)?)
    }

    pub(super) fn from_owned_capability(capability: crate::cap::Capability) -> Result<Self, isize> {
        let resource = crate::cap::resid::ResId::new(capability.res_id);
        if resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
            || resource.payload() == 0
            || !crate::cap::Rights::from_bits(capability.rights)
                .is_some_and(|rights| rights.contains(crate::cap::Rights::M))
        {
            return Err(-abi::errno::EPERM);
        }
        Ok(Self { capability })
    }

    pub(super) const fn target_pid_hint(&self) -> u32 {
        crate::cap::resid::ResId::new(self.capability.res_id).payload()
    }

    pub(super) const fn capability(&self) -> crate::cap::Capability {
        self.capability
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_permissions_reject_every_unknown_bit_without_low_word_aliasing() {
        for bit in 4..64 {
            for known in 0u64..=15 {
                let raw = (1u64 << bit) | known;
                assert_eq!(
                    page_permissions_from_syscall_v1(raw),
                    Err(-abi::errno::EINVAL)
                );
            }
        }
        for raw in [u64::from(u32::MAX), u64::from(u32::MAX) + 1, u64::MAX] {
            assert_eq!(
                page_permissions_from_syscall_v1(raw),
                Err(-abi::errno::EINVAL)
            );
        }
    }

    fn token() -> crate::cap::Capability {
        crate::cap::Capability {
            res_id: crate::cap::resid::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, 0x701).0,
            rights: crate::cap::Rights::M.bits(),
            mac: 0xa5a5,
        }
    }

    #[test]
    fn snapshot_reads_once_and_retains_bytes_after_user_input_changes() {
        let mut input = token();
        let mut calls = 0;
        let request = RootMutationRequestV1::read_with(0x1000, |address| {
            assert_eq!(address, 0x1000);
            calls += 1;
            Ok(input)
        })
        .unwrap();
        input.res_id = crate::cap::resid::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, 0x702).0;
        input.rights = 0;
        input.mac ^= 1;
        assert_eq!(calls, 1);
        assert_eq!(request.target_pid_hint(), 0x701);
        // CapToken is packed; copy fields before assertions borrow them.
        let actual = request.capability();
        let expected = token();
        assert_eq!(
            (actual.res_id, actual.rights, actual.mac),
            (expected.res_id, expected.rights, expected.mac)
        );
        let (actual_mac, input_mac) = (actual.mac, input.mac);
        assert_ne!(actual_mac, input_mac);
    }

    #[test]
    fn null_request_does_not_read_and_copy_failure_is_preserved() {
        assert!(matches!(
            RootMutationRequestV1::read_with(0, |_| panic!("null must not read")),
            Err(code) if code == -abi::errno::EINVAL
        ));
        let mut calls = 0;
        assert!(matches!(
            RootMutationRequestV1::read_with(0x1000, |_| {
                calls += 1;
                Err(-abi::errno::EFAULT)
            }),
            Err(code) if code == -abi::errno::EFAULT
        ));
        assert_eq!(calls, 1);
    }

    #[test]
    fn malformed_resource_and_rights_are_rejected_before_authority_capture() {
        let valid = token();
        for (res_id, rights) in [
            (crate::cap::resid::ResId::make(0, 0x701).0, valid.rights),
            (
                crate::cap::resid::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, 0).0,
                valid.rights,
            ),
            (valid.res_id, 0),
            (valid.res_id, crate::cap::Rights::R.bits()),
            (valid.res_id, valid.rights | 0x8000_0000),
        ] {
            let capability = crate::cap::Capability {
                res_id,
                rights,
                ..valid
            };
            assert!(matches!(
                RootMutationRequestV1::read_with(0x1000, |_| Ok(capability)),
                Err(code) if code == -abi::errno::EPERM
            ));
        }
    }
}
