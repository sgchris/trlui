//! Headless core for Trlui: config, paths, environment, IPC. No UI dependencies.

pub mod config;
pub mod env;
pub mod error;
pub mod git;
pub mod ids;
pub mod ipc;
pub mod logging;
pub mod paths;

pub use error::CoreError;
pub use paths::TrluiPaths;
