//! Shared macOS core utilities for Tachyon Suite.
//!
//! Provides symlink-safe `0600`/`0700` atomic storage, canonical suite paths with
//! lossless one-time legacy migration, unified macOS TCC permission helpers, shared
//! IPC notification constants, and WebKit/browser helper display-name cleanup.

pub mod fs_safe;
pub mod ipc_contract;
pub mod paths;
pub mod process_names;
pub mod tcc;
pub mod updater;

use objc2 as _;
use objc2_app_kit as _;
use objc2_core_graphics as _;
use objc2_foundation as _;
use serde as _;
use serde_json as _;
use tachyon_policy as _;
