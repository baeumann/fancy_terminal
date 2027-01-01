//! Fancy Terminal: a frameless, neon-styled desktop terminal.
//!
//! Everything except the window itself lives in this library, so it can be tested
//! (and drawn into an image) without a display.

pub mod ansi;
pub mod buffer;
pub mod input;
pub mod python;
pub mod render;
pub mod shell;
pub mod stats;
pub mod sys;
pub mod terminal;
pub mod tools;
