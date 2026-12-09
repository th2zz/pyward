#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]

pub mod diagnostics;
pub mod diffing;
pub mod discovery;
pub mod engine;
pub mod entrypoints;
pub mod error;
pub mod extractor;
pub mod globmatch;
pub mod models;
pub mod resolver;
pub mod rule_tester;
pub mod rules;
pub mod schema;
pub mod store;
pub mod suppressions;
