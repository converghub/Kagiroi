use memoryos::pager;

pub enum StorageCacheFaultOutcome {
    Resolved,
    Unhandled(pager::PageFaultAction),
}

pub fn drive_reclaim_tick() {
    pager::drive_reclaim();
}

pub fn handle_storage_fault(addr: u64, code: u32) -> StorageCacheFaultOutcome {
    let cfg = pager::PgfConfig::default();
    let result = pager::handle_fault_with(addr, code, cfg, |fault_addr, fault_code| {
        ioos::pfault::handle_user_fault(fault_addr, fault_code)
    });
    match result.action {
        pager::PageFaultAction::DemandZero | pager::PageFaultAction::SwappedIn => {
            StorageCacheFaultOutcome::Resolved
        }
        action => StorageCacheFaultOutcome::Unhandled(action),
    }
}
