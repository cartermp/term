//! Portable terminal state, rendering preparation, and supporting services.
//! The native window and macOS integration live in the `term` binary.
pub mod command_suggest;
pub mod completion;
pub mod config;
pub mod input;
pub mod renderer;
pub mod session;
pub mod terminal;
pub mod updater;
