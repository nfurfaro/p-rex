//! pom — a pomodoro timer for a Rex pane.
//!
//! `core` is the pure state machine; `render` draws the dial. Everything that
//! touches the terminal, clock, disk, socket or notifications lives in the
//! binary's shell modules.

pub mod core;
pub mod render;
