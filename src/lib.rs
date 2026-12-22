//! Twinpane: as many Claude Desktop windows as you like, each with its own
//! sign-in, plus moving conversation contexts between the accounts.
//!
//! `core` knows nothing about the UI; `app` runs it on one worker thread; `ui` only draws.
pub mod app;
pub mod core;
pub mod platform;
pub mod ui;
