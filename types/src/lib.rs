//! Shared terminal data vocabulary for tmux-rs.
//!
//! Definitions that every subsystem (grid, screen, tty, input, format,
//! status, styles) needs to agree on but that belong to none of them:
//! colour encoding, and a cell with its attributes and flags
//! (`GridCell`, `GridAttr`, `GridFlag`, the attribute names). tmux-grid
//! re-exports the cell types, so most code names them through it.

mod attributes;
mod cell;
mod colour;
mod flags;

pub use attributes::*;
pub use cell::*;
pub use colour::*;
pub use flags::*;
