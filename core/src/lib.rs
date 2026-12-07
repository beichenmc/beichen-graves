#![forbid(unsafe_code)]
//! `graves-core` — Pure-Rust core for the BeichenMC Graves WASM plugin.
//!
//! Handles safe grave coordinate search, compact hex item-stack YAML persistence,
//! owner/public unlock timers, O(1) position indexing, and automatic expiry sweeps.

pub mod config;
pub mod model;
pub mod store;
