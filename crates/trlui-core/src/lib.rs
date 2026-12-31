//! Headless core for Trlui: config, paths, environment, IPC. No UI dependencies.

pub mod claude;
pub mod config;
pub mod env;
pub mod error;
pub mod git;
pub mod holders;
pub mod ids;
pub mod ipc;
pub mod logging;
pub mod paths;
pub mod shell_command;
pub mod text_pattern;
pub mod transcript;

pub use error::CoreError;
pub use paths::TrluiPaths;
