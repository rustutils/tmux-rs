//! Re-export shim for the `tmux-protocol` crate.
//!
//! The wire-format types (`msgtype`, `msg_*` payloads, `PROTOCOL_VERSION`)
//! live in the standalone `tmux-protocol` crate. Re-exported here so
//! existing `use crate::msgtype` and `use crate::tmux_protocol::*` call
//! sites throughout tmux-rs keep resolving unchanged.

pub use tmux_protocol::{
    PROTOCOL_VERSION, MsgCommand, MsgReadCancel, MsgReadData, MsgReadDone, MsgReadOpen,
    MsgWriteClose, MsgWriteData, MsgWriteDone, MsgWriteOpen, MsgWriteReady, MsgType,
};
