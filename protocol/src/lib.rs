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
pub enum MsgType {
    Zero = 0, // TODO rust added so not ub on static init
    Version = 12,

    IdentifyFlags = 100,
    IdentifyTerm,
    IdentifyTtyName,
    IdentifyOldCwd, // unused
    IdentifyStdin,
    IdentifyEnviron,
    IdentifyDone,
    IdentifyClientPid,
    IdentifyCwd,
    IdentifyFeatures,
    IdentifyStdout,
    IdentifyLongFlags,
    IdentifyTerminfo,

    Command = 200,
    Detach,
    DetachKill,
    Exit,
    Exited,
    Exiting,
    Lock,
    Ready,
    Resize,
    Shell,
    Shutdown,
    OldStderr, // unused
    OldStdin,  // unused
    OldStdout, // unused
    Suspend,
    Unlock,
    Wakeup,
    Exec,
    Flags,

    ReadOpen = 300,
    Read,
    ReadDone,
    WriteOpen,
    Write,
    WriteReady,
    WriteClose,
    ReadCancel,
    WriteDone,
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
            0 => MsgType::Zero,
            12 => MsgType::Version,
            100 => MsgType::IdentifyFlags,
            101 => MsgType::IdentifyTerm,
            102 => MsgType::IdentifyTtyName,
            103 => MsgType::IdentifyOldCwd,
            104 => MsgType::IdentifyStdin,
            105 => MsgType::IdentifyEnviron,
            106 => MsgType::IdentifyDone,
            107 => MsgType::IdentifyClientPid,
            108 => MsgType::IdentifyCwd,
            109 => MsgType::IdentifyFeatures,
            110 => MsgType::IdentifyStdout,
            111 => MsgType::IdentifyLongFlags,
            112 => MsgType::IdentifyTerminfo,
            200 => MsgType::Command,
            201 => MsgType::Detach,
            202 => MsgType::DetachKill,
            203 => MsgType::Exit,
            204 => MsgType::Exited,
            205 => MsgType::Exiting,
            206 => MsgType::Lock,
            207 => MsgType::Ready,
            208 => MsgType::Resize,
            209 => MsgType::Shell,
            210 => MsgType::Shutdown,
            211 => MsgType::OldStderr,
            212 => MsgType::OldStdin,
            213 => MsgType::OldStdout,
            214 => MsgType::Suspend,
            215 => MsgType::Unlock,
            216 => MsgType::Wakeup,
            217 => MsgType::Exec,
            218 => MsgType::Flags,
            300 => MsgType::ReadOpen,
            301 => MsgType::Read,
            302 => MsgType::ReadDone,
            303 => MsgType::WriteOpen,
            304 => MsgType::Write,
            305 => MsgType::WriteReady,
            306 => MsgType::WriteClose,
            307 => MsgType::ReadCancel,
            308 => MsgType::WriteDone,
            _ => return Err(InvalidEnumValue),
        })
    }
}

/// Payload of [`MsgType::Command`]: argv length of the command.
/// The argv bytes themselves follow the struct in the imsg payload.
#[repr(C)]
pub struct MsgCommand {
    pub argc: i32,
}

/// Payload of [`MsgType::ReadOpen`]: open a read stream whose
/// bytes the server will forward to the client via `MSG_READ` messages.
/// `fd` carries the source descriptor via `SCM_RIGHTS`.
#[repr(C)]
pub struct MsgReadOpen {
    pub stream: i32,
    pub fd: i32,
}

/// Payload of [`MsgType::Read`]: stream id. The actual bytes follow
/// in the imsg payload after the struct.
#[repr(C)]
pub struct MsgReadData {
    pub stream: i32,
}

/// Payload of [`MsgType::ReadDone`]: EOF (or terminal error) on a
/// read stream. `error` is 0 on clean EOF, or an errno otherwise.
#[repr(C)]
pub struct MsgReadDone {
    pub stream: i32,
    pub error: i32,
}

/// Payload of [`MsgType::ReadCancel`]: abort an in-flight read
/// stream (e.g. client lost interest in the bytes being forwarded).
#[repr(C)]
pub struct MsgReadCancel {
    pub stream: i32,
}

/// Payload of [`MsgType::WriteOpen`]: open a write stream that the
/// client will use to forward bytes to `fd`. `flags` carries `open(2)`
/// flags.
#[repr(C)]
pub struct MsgWriteOpen {
    pub stream: i32,
    pub fd: i32,
    pub flags: i32,
}

/// Payload of [`MsgType::Write`]: stream id. The bytes to write
/// follow in the imsg payload after the struct.
#[repr(C)]
pub struct MsgWriteData {
    pub stream: i32,
}

/// Payload of [`MsgType::WriteReady`]: the server is ready for
/// more bytes on a write stream (flow control ack). `error` is 0 or an
/// errno on failure.
#[repr(C)]
pub struct MsgWriteReady {
    pub stream: i32,
    pub error: i32,
}

/// Payload of [`MsgType::WriteClose`]: flush-and-close a write
/// stream.
#[repr(C)]
pub struct MsgWriteClose {
    pub stream: i32,
}

/// Payload of [`MsgType::WriteDone`], added in tmux 3.8. Sent by the
/// client once a write stream is fully written and closed. `error` is 0 or
/// the errno of the failed write or close. The server only waits for it
/// when the client set the `WRITE_ACK` flag.
#[repr(C)]
pub struct MsgWriteDone {
    pub stream: i32,
    pub error: i32,
}

/// A fixed-size message payload: native-endian fields, read from the
/// front of a message's bytes without casts.
pub trait Payload: Sized {
    /// Its size on the wire.
    const SIZE: usize;
    /// Reads it from `bytes`, which must be at least [`Self::SIZE`] long.
    fn read(bytes: &[u8]) -> Self;
}

impl Payload for i32 {
    const SIZE: usize = 4;
    fn read(bytes: &[u8]) -> Self {
        i32::from_ne_bytes(bytes[..4].try_into().expect("four bytes"))
    }
}

impl Payload for u64 {
    const SIZE: usize = 8;
    fn read(bytes: &[u8]) -> Self {
        u64::from_ne_bytes(bytes[..8].try_into().expect("eight bytes"))
    }
}

/// Implements [`Payload`] for a `#[repr(C)]` struct of `i32` fields.
macro_rules! payload {
    ($($name:ident { $($field:ident),+ })+) => {$(
        impl Payload for $name {
            const SIZE: usize = size_of::<$name>();
            fn read(bytes: &[u8]) -> Self {
                let mut fields = bytes[..Self::SIZE].chunks_exact(4).map(i32::read);
                $name { $($field: fields.next().expect("a field")),+ }
            }
        }
    )+};
}

payload! {
    MsgCommand { argc }
    MsgReadOpen { stream, fd }
    MsgReadData { stream }
    MsgReadDone { stream, error }
    MsgReadCancel { stream }
    MsgWriteOpen { stream, fd, flags }
    MsgWriteData { stream }
    MsgWriteReady { stream, error }
    MsgWriteClose { stream }
    MsgWriteDone { stream, error }
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    #[test]
    fn reads_fields_in_order() {
        let bytes: Vec<u8> = [7i32, -1, 0o644]
            .iter()
            .flat_map(|f| f.to_ne_bytes())
            .collect();
        let msg = MsgWriteOpen::read(&bytes);
        assert_eq!((msg.stream, msg.fd, msg.flags), (7, -1, 0o644));
        assert_eq!(MsgWriteOpen::SIZE, 12);
    }

    #[test]
    fn reads_only_the_front() {
        let mut bytes = 3i32.to_ne_bytes().to_vec();
        bytes.extend_from_slice(b"data");
        assert_eq!(MsgReadData::read(&bytes).stream, 3);
        assert_eq!(u64::read(&u64::MAX.to_ne_bytes()), u64::MAX);
    }
}
