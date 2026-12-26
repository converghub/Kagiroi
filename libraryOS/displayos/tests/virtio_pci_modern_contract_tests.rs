#[derive(Clone, Copy, Debug, Default)]
struct SyntheticMsixEvidence {
    pci_cfg_present: bool,
    status_read: bool,
    capability_list_present: bool,
    capability_walk_complete: bool,
    control_read: bool,
    control_write_readback: bool,
    command_read: bool,
    command_write_readback: bool,
    table_write_readback: bool,
}

fn synthetic_msix_transition_allowed(evidence: SyntheticMsixEvidence) -> bool {
    evidence.pci_cfg_present
        && evidence.status_read
        && evidence.capability_list_present
        && evidence.capability_walk_complete
        && evidence.control_read
        && evidence.control_write_readback
        && evidence.command_read
        && evidence.command_write_readback
        && evidence.table_write_readback
}

fn exact_config_evidence() -> SyntheticMsixEvidence {
    SyntheticMsixEvidence {
        pci_cfg_present: true,
        status_read: true,
        capability_list_present: true,
        capability_walk_complete: true,
        control_read: true,
        control_write_readback: true,
        command_read: true,
        command_write_readback: true,
        table_write_readback: true,
    }
}

#[test]
fn msix_transition_requires_complete_config_evidence_when_kernel_receipt_is_absent() {
    assert!(synthetic_msix_transition_allowed(exact_config_evidence()));

    let cases = [
        SyntheticMsixEvidence {
            status_read: false,
            ..exact_config_evidence()
        },
        SyntheticMsixEvidence {
            capability_list_present: false,
            ..exact_config_evidence()
        },
        SyntheticMsixEvidence {
            pci_cfg_present: false,
            ..exact_config_evidence()
        },
        SyntheticMsixEvidence {
            control_read: false,
            ..exact_config_evidence()
        },
        SyntheticMsixEvidence {
            control_write_readback: false,
            ..exact_config_evidence()
        },
        SyntheticMsixEvidence {
            command_read: false,
            ..exact_config_evidence()
        },
        SyntheticMsixEvidence {
            command_write_readback: false,
            ..exact_config_evidence()
        },
        SyntheticMsixEvidence {
            table_write_readback: false,
            ..exact_config_evidence()
        },
        SyntheticMsixEvidence {
            pci_cfg_present: false,
            status_read: false,
            capability_list_present: false,
            capability_walk_complete: false,
            control_read: false,
            control_write_readback: false,
            command_read: false,
            command_write_readback: false,
            table_write_readback: true,
        },
    ];
    for evidence in cases {
        assert!(
            !synthetic_msix_transition_allowed(evidence),
            "incomplete synthetic MSI-X evidence must fail closed: {evidence:?}"
        );
    }
}
