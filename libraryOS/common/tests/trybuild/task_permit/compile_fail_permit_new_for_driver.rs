use libos_common::task_permit::Permit;

fn main() {
    let _p = Permit::new_for_driver();
}

