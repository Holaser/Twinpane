//! Moving conversation contexts between accounts.
//!
//! Desktop keeps one small record per account and conversation; the conversation itself
//! (~/.claude/projects/*/<id>.jsonl) is shared by all accounts. Transferring means
//! pointing another account's record at the same conversation file.
pub mod carry;
pub mod contexts;
pub mod incoming;
pub mod io;
pub mod limits;
pub mod locks;
pub mod moved;
pub mod ops;
pub mod package;
pub mod reading;
pub mod recover;
pub mod search;
pub mod sessions;
pub mod store;
pub mod transcripts;
