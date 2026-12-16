//! Client-server IPC protocol for tmux-rs.
//!
//! Three concerns live here:
//!
//! 1. **Message vocabulary**: the [`MsgType`] enum of recognized
//!    message kinds, the `msg_*` payload structs that accompany them,
//!    and the [`PROTOCOL_VERSION`] constant that gates handshake
//!    compatibility.
//! 2. **Wire framing**: the [`imsg`] module owns `ImsgBuf`, the
//!    per-connection state (read buffer, write queue and received-fd
//!    queue) and the `imsg_read`, `imsg_get`, `imsg_compose*` and
//!    `imsg_flush` lifecycle. Messages are length-prefixed with an
//!    `imsg_hdr`, optionally carry a file descriptor via `SCM_RIGHTS`,
//!    and are capped at `MAX_IMSGSIZE` bytes.
//! 3. **Buffer primitives**: the [`imsg_buffer`] module holds the
//!    `ibuf` byte-buffer and `msgbuf` output-queue types, plus the
//!    `ibuf_add_*` and `ibuf_get_*` accessors used to marshal
//!    fixed-width integers with explicit endianness.
//!
//! The current surface is C-shaped (free functions over raw pointers)
//! to keep the call sites in `src/proc.rs` and the former
//! `src/compat/imsg*.rs` working unchanged. A safer Rust-idiomatic API
//! can layer on top later.

mod compat;
pub mod imsg;
pub mod imsg_buffer;

/// Wire-format version. Bumped when a breaking change lands in
/// [`MsgType`] variants or `msg_*` payload shapes. The client and
/// server exchange this in the `MSG_VERSION` handshake and refuse to
/// continue on mismatch.
pub const PROTOCOL_VERSION: i32 = 8;

/// Message types exchanged on the client-server imsg socket.
///
/// The three numeric ranges group messages by lifecycle:
/// - `100..=112`: client identification (sent during the handshake).
/// - `200..=218`: runtime commands and lifecycle events (attach,
///   detach, resize, shutdown, etc.).
/// - `300..=307`: file read and write streaming for commands that proxy
///   I/O between client and server (`load-buffer`, `save-buffer`, ...).
///
/// Zero is reserved so a zero-initialized `msgtype` isn't undefined
/// behavior (Rust forbids out-of-range enum values).
#[repr(i32)]
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
#[expect(
    non_camel_case_types,
    reason = "the variants keep their C names until ENG-837"
)]
pub enum MsgType {
    MSG_ZERO = 0, // TODO rust added so not ub on static init
    MSG_VERSION = 12,

    MSG_IDENTIFY_FLAGS = 100,
    MSG_IDENTIFY_TERM,
    MSG_IDENTIFY_TTYNAME,
    MSG_IDENTIFY_OLDCWD, // unused
    MSG_IDENTIFY_STDIN,
    MSG_IDENTIFY_ENVIRON,
    MSG_IDENTIFY_DONE,
    MSG_IDENTIFY_CLIENTPID,
    MSG_IDENTIFY_CWD,
    MSG_IDENTIFY_FEATURES,
    MSG_IDENTIFY_STDOUT,
    MSG_IDENTIFY_LONGFLAGS,
    MSG_IDENTIFY_TERMINFO,

    MSG_COMMAND = 200,
    MSG_DETACH,
    MSG_DETACHKILL,
    MSG_EXIT,
    MSG_EXITED,
    MSG_EXITING,
    MSG_LOCK,
    MSG_READY,
    MSG_RESIZE,
    MSG_SHELL,
    MSG_SHUTDOWN,
    MSG_OLDSTDERR, // unused
    MSG_OLDSTDIN,  // unused
    MSG_OLDSTDOUT, // unused
    MSG_SUSPEND,
    MSG_UNLOCK,
    MSG_WAKEUP,
    MSG_EXEC,
    MSG_FLAGS,

    MSG_READ_OPEN = 300,
    MSG_READ,
    MSG_READ_DONE,
    MSG_WRITE_OPEN,
    MSG_WRITE,
    MSG_WRITE_READY,
    MSG_WRITE_CLOSE,
    MSG_READ_CANCEL,
    MSG_WRITE_DONE,
}

/// Error returned by [`MsgType::try_from`] when the numeric value on
/// the wire doesn't correspond to any known variant. Appears when a
/// peer advertises a protocol version we recognize but sends a message
/// kind that was added in a later revision. This is handled by dropping the
/// message.
#[derive(Debug)]
pub struct InvalidEnumValue;

impl TryFrom<u32> for MsgType {
    type Error = InvalidEnumValue;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Ok(match value {
            0 => MsgType::MSG_ZERO,
            12 => MsgType::MSG_VERSION,
            100 => MsgType::MSG_IDENTIFY_FLAGS,
            101 => MsgType::MSG_IDENTIFY_TERM,
            102 => MsgType::MSG_IDENTIFY_TTYNAME,
            103 => MsgType::MSG_IDENTIFY_OLDCWD,
            104 => MsgType::MSG_IDENTIFY_STDIN,
            105 => MsgType::MSG_IDENTIFY_ENVIRON,
            106 => MsgType::MSG_IDENTIFY_DONE,
            107 => MsgType::MSG_IDENTIFY_CLIENTPID,
            108 => MsgType::MSG_IDENTIFY_CWD,
            109 => MsgType::MSG_IDENTIFY_FEATURES,
            110 => MsgType::MSG_IDENTIFY_STDOUT,
            111 => MsgType::MSG_IDENTIFY_LONGFLAGS,
            112 => MsgType::MSG_IDENTIFY_TERMINFO,
            200 => MsgType::MSG_COMMAND,
            201 => MsgType::MSG_DETACH,
            202 => MsgType::MSG_DETACHKILL,
            203 => MsgType::MSG_EXIT,
            204 => MsgType::MSG_EXITED,
            205 => MsgType::MSG_EXITING,
            206 => MsgType::MSG_LOCK,
            207 => MsgType::MSG_READY,
            208 => MsgType::MSG_RESIZE,
            209 => MsgType::MSG_SHELL,
            210 => MsgType::MSG_SHUTDOWN,
            211 => MsgType::MSG_OLDSTDERR,
            212 => MsgType::MSG_OLDSTDIN,
            213 => MsgType::MSG_OLDSTDOUT,
            214 => MsgType::MSG_SUSPEND,
            215 => MsgType::MSG_UNLOCK,
            216 => MsgType::MSG_WAKEUP,
            217 => MsgType::MSG_EXEC,
            218 => MsgType::MSG_FLAGS,
            300 => MsgType::MSG_READ_OPEN,
            301 => MsgType::MSG_READ,
            302 => MsgType::MSG_READ_DONE,
            303 => MsgType::MSG_WRITE_OPEN,
            304 => MsgType::MSG_WRITE,
            305 => MsgType::MSG_WRITE_READY,
            306 => MsgType::MSG_WRITE_CLOSE,
            307 => MsgType::MSG_READ_CANCEL,
            308 => MsgType::MSG_WRITE_DONE,
            _ => return Err(InvalidEnumValue),
        })
    }
}

/// Payload of [`MsgType::MSG_COMMAND`]: argv length of the command.
/// The argv bytes themselves follow the struct in the imsg payload.
#[repr(C)]
pub struct MsgCommand {
    pub argc: i32,
}

/// Payload of [`MsgType::MSG_READ_OPEN`]: open a read stream whose
/// bytes the server will forward to the client via `MSG_READ` messages.
/// `fd` carries the source descriptor via `SCM_RIGHTS`.
#[repr(C)]
pub struct MsgReadOpen {
    pub stream: i32,
    pub fd: i32,
}

/// Payload of [`MsgType::MSG_READ`]: stream id. The actual bytes follow
/// in the imsg payload after the struct.
#[repr(C)]
pub struct MsgReadData {
    pub stream: i32,
}

/// Payload of [`MsgType::MSG_READ_DONE`]: EOF (or terminal error) on a
/// read stream. `error` is 0 on clean EOF, or an errno otherwise.
#[repr(C)]
pub struct MsgReadDone {
    pub stream: i32,
    pub error: i32,
}

/// Payload of [`MsgType::MSG_READ_CANCEL`]: abort an in-flight read
/// stream (e.g. client lost interest in the bytes being forwarded).
#[repr(C)]
pub struct MsgReadCancel {
    pub stream: i32,
}

/// Payload of [`MsgType::MSG_WRITE_OPEN`]: open a write stream that the
/// client will use to forward bytes to `fd`. `flags` carries `open(2)`
/// flags.
#[repr(C)]
pub struct MsgWriteOpen {
    pub stream: i32,
    pub fd: i32,
    pub flags: i32,
}

/// Payload of [`MsgType::MSG_WRITE`]: stream id. The bytes to write
/// follow in the imsg payload after the struct.
#[repr(C)]
pub struct MsgWriteData {
    pub stream: i32,
}

/// Payload of [`MsgType::MSG_WRITE_READY`]: the server is ready for
/// more bytes on a write stream (flow control ack). `error` is 0 or an
/// errno on failure.
#[repr(C)]
pub struct MsgWriteReady {
    pub stream: i32,
    pub error: i32,
}

/// Payload of [`MsgType::MSG_WRITE_CLOSE`]: flush-and-close a write
/// stream.
#[repr(C)]
pub struct MsgWriteClose {
    pub stream: i32,
}

/// Payload of [`MsgType::MSG_WRITE_DONE`], added in tmux 3.8. Sent by the
/// client once a write stream is fully written and closed. `error` is 0 or
/// the errno of the failed write or close. The server only waits for it
/// when the client set the `WRITE_ACK` flag.
#[repr(C)]
pub struct MsgWriteDone {
    pub stream: i32,
    pub error: i32,
}
