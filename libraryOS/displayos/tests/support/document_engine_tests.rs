// Keep private state accessible to the publication tests in this harness only.
#[path = "../../src/storage/documents/publication_tests.rs"]
mod publication;

include!("../../src/storage/documents/store.rs");
