use libos_common::task::WaitSet;
use libos_common::task_permit::Pending;

fn main() {
    let _p = Pending {
        ws: WaitSet::TIMER0,
        timeout_ms: None,
        _priv: (),
    };
}

