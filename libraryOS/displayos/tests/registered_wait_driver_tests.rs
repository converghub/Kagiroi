//! DisplayOS `BasicDriver` is in a bin crate whose in-source tests do not run.
//! These guards read the production driver source; the selection rule itself
//! is tested in `kagiroi_rt::permit` (`WaitBoundary`).

extern crate alloc;

#[path = "../src/shell/commands/command_hash.rs"]
mod command_hash;
#[path = "../src/runtime/reader_stream.rs"]
mod reader_stream;

#[path = "../src/storage/persistence.rs"]
mod persistence;

#[path = "support/document_engine_tests.rs"]
pub mod engine;
#[path = "../src/storage/documents/index.rs"]
pub mod index;
/// The pure parts of the document store, where its users look for them.
mod storage {
    pub mod documents {
        pub use crate::engine::{Asker, Job, News, Which, Why};
        pub use crate::index::Index;
        pub use crate::{engine, index};
    }
}
#[path = "support/document_store_tests.rs"]
mod document_store_tests;
#[path = "../src/shell/commands/note_commands.rs"]
mod note_commands;
