//! Portable terminal state, rendering preparation, and supporting services.
//! The native window and macOS integration live in the `term` binary.
pub mod clipboard;
pub mod command_suggest;
pub mod completion;
pub mod config;
pub mod fonts;
pub mod input;
pub mod preferences;
pub mod pty_input;
pub mod renderer;
pub mod search;
pub mod session;
pub mod terminal;
pub mod trace;
pub mod updater;
