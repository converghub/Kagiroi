#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceCapabilityViewV1 {
    pub res_id: u32,
    pub rights: u32,
}

pub fn resource_read_authorized(
    table_owner_pid: u32,
    expected_pid: u32,
    table_active: bool,
    capability: Option<ResourceCapabilityViewV1>,
    expected_res_id: u32,
    required_rights: u32,
) -> bool {
    let Some(capability) = capability else {
        return false;
    };
    expected_pid != 0
        && table_owner_pid == expected_pid
        && table_active
        && capability.res_id == expected_res_id
        && capability.rights & required_rights == required_rights
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authority_rejects_absent_wrong_generation_sealed_and_insufficient_rights() {
        let pid = 0x0004_0009;
        let capability = Some(ResourceCapabilityViewV1 {
            res_id: 0x5000_0001,
            rights: 0x03,
        });
        assert!(resource_read_authorized(
            pid,
            pid,
            true,
            capability,
            0x5000_0001,
            0x03,
        ));
        assert!(!resource_read_authorized(
            pid,
            pid,
            true,
            None,
            0x5000_0001,
            0x03,
        ));
        assert!(!resource_read_authorized(
            0x0003_0009,
            pid,
            true,
            capability,
            0x5000_0001,
            0x03,
        ));
        assert!(!resource_read_authorized(
            pid,
            pid,
            false,
            capability,
            0x5000_0001,
            0x03,
        ));
        assert!(!resource_read_authorized(
            pid,
            pid,
            true,
            capability,
            0x5000_0001,
            0x07,
        ));
    }
}
