//! Implementation of the `ri` command. This is not a stable library API: the modules are
//! public for the binaries and the integration tests.

pub mod archive;
pub mod build_info;
pub mod cli;
pub mod config;
pub mod definitions;
pub mod error;
pub mod fsutil;
pub mod go_yaml;
pub mod install;
pub mod logging;
pub mod network;
pub mod output;
pub mod platform;
pub mod release;
pub mod remove;
pub mod template;
pub mod update;
pub mod xar;

pub use error::{Error, Result};
