//! What is done to the documents, one step at a time. Pure: the caller asks
//! for the next request (`next`), gives it to the storage channel, and hands
//! back what StorageOS answered (`answered`).
//!
//! Nothing here is believed before it is answered. The index held in memory
//! is always one that StorageOS confirmed; after a write whose outcome is
//! not known it is dropped and read again before anything else is done, so
//! no content file is ever reused on a guess.

#[path = "publication.rs"]
mod publication;

include!("store.rs");
