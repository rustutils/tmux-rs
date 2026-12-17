//! The paste buffer variables, for list-buffers -F and the buffer mode.

use super::{VarValue, Vars};
use crate::timestamp::Timestamp;

/// `buffer_created`: when the buffer was made.
pub fn created(v: &Vars<'_>) -> VarValue {
    v.buffer.map_or(VarValue::None, |pb| {
        VarValue::Time(Timestamp {
            sec: pb.created(),
            usec: 0,
        })
    })
}

/// `buffer_full`: the whole buffer, as bytes.
pub fn full(v: &Vars<'_>) -> VarValue {
    v.buffer.map_or(VarValue::None, |pb| pb.data().to_vec().into())
}

/// `buffer_name`.
pub fn name(v: &Vars<'_>) -> VarValue {
    v.buffer.map_or(VarValue::None, |pb| pb.name().to_string().into())
}

/// `buffer_sample`: the start of the buffer, made printable.
pub fn sample(v: &Vars<'_>) -> VarValue {
    v.buffer.map_or(VarValue::None, |pb| pb.sample().into())
}

/// `buffer_size`: its length in bytes.
pub fn size(v: &Vars<'_>) -> VarValue {
    v.buffer.map_or(VarValue::None, |pb| VarValue::number(pb.data().len()))
}
