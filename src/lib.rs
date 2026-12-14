//! rust-pane library target. The binary (`main.rs`) is a thin launcher;
//! keeping the code here lets `tests/` integration tests reach it.

pub mod app;
pub mod config;
pub mod filesystem;
pub mod platform;
