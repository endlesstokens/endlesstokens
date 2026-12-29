// SPDX-License-Identifier: MIT

pub mod claude;

pub use claude::{
    CLAUDE_CODE_PARSER_VERSION, ClaudeCodeAdapter, claude_default_roots, claude_env_roots,
};

pub const CRATE_NAME: &str = "eltk-adapters";
