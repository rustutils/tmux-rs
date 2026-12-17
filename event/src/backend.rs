//! calloop-backed event loop.
//!
//! Provides safe RAII wrappers (`TimerHandle`, `SignalHandle`, `IoHandle`,
//! defer) and the core `event_init` and `event_loop` dispatch.

mod event_impl;

// Re-export all public API functions.
pub use event_impl::*;
