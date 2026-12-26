pub mod arch;

pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/kagiroi_generated.rs"));
}

pub use arch::enforce_spec_hash;
