//! Serial endpoint lifetime tests need a process without unrelated spawns.
//! Keep their libtest paths stable for existing filtered commands and probes.

mod qemu {
    mod run {
        // These byte-transport fixtures never carry an image export authority.
        // The separate runner integration test exercises the actual authority.
        #[cfg(unix)]
        #[derive(Debug)]
        enum InitialExportAuthorityLoadedV1 {}

        #[cfg(unix)]
        impl InitialExportAuthorityLoadedV1 {
            fn matches_process(&self, _pid: u32, _identity: &str) -> bool {
                match *self {}
            }
        }

        #[allow(dead_code)]
        mod exact_serial_chardev {
            include!("../src/qemu/run_parts/exact_serial_chardev.rs");
            include!("exact_serial_chardev/cases.rs");
        }
    }
}
