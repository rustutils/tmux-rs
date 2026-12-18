//! What customize mode's prompts read from the text typed in them, as
//! 3.8's window-customize.c reads it: a new user option or hook (`@name
//! value`), a new key binding (`key command`) and a new environment
//! variable (`NAME=value`, or `-NAME` to mark one removed).
//!
//! The adapter in `src/modes/customize.rs` carries the result out and
//! shows the error as a status message.
#![forbid(unsafe_code)]

/// The first word of `s` and the rest after the blanks that follow it,
/// for "@name value" and "key command". None when the line has no blank
/// after a first word, or nothing after the blanks (3.8's two checks give
/// the same message).
pub fn first_word_and_rest(s: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = s.iter().position(|&c| c == b' ' || c == b'\t')?;
    if end == 0 {
        return None;
    }
    let rest = &s[end..];
    let start = rest
        .iter()
        .position(|&c| c != b' ' && c != b'\t')
        .unwrap_or(rest.len());
    let rest = &rest[start..];
    if rest.is_empty() {
        return None;
    }
    Some((&s[..end], rest))
}

/// What a line typed at the "New environment: " prompt asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum EnvironInput<'a> {
    /// `-NAME`: mark the variable removed (`environ_clear`).
    Clear(&'a [u8]),
    /// `NAME=value`: set it, the value may be empty.
    Set { name: &'a [u8], value: &'a [u8] },
}

/// Why a line typed at the "New environment: " prompt was refused, with
/// 3.8's message.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum EnvironInputError {
    /// `-` alone, or `-NAME=value`.
    #[error("Bad environment variable: {}", String::from_utf8_lossy(.0))]
    Bad(Vec<u8>),
    /// No `=`, or nothing before it.
    #[error("Environment variable must be NAME=value")]
    NoValue,
}

/// Reads a line typed at the "New environment: " prompt. The caller has
/// already left an empty line alone.
pub fn parse_environ(s: &[u8]) -> Result<EnvironInput<'_>, EnvironInputError> {
    if let Some(name) = s.strip_prefix(b"-") {
        if name.is_empty() || name.contains(&b'=') {
            return Err(EnvironInputError::Bad(s.to_vec()));
        }
        return Ok(EnvironInput::Clear(name));
    }
    match s.iter().position(|&c| c == b'=') {
        None | Some(0) => Err(EnvironInputError::NoValue),
        Some(i) => Ok(EnvironInput::Set {
            name: &s[..i],
            value: &s[i + 1..],
        }),
    }
}

/// A key binding as customize mode compares it with its default:
/// whether it repeats, its note and its commands printed.
#[derive(Debug, Clone, Copy)]
pub struct BindingLook<'a> {
    pub repeat: bool,
    pub note: Option<&'a [u8]>,
    pub command: &'a [u8],
}

/// Whether a binding differs from its default binding, None when the
/// table has no default for the key (3.8's `window_customize_key_is_changed`,
/// whose bindings the C key hides).
pub fn binding_is_changed(binding: &BindingLook<'_>, default: Option<&BindingLook<'_>>) -> bool {
    let Some(default) = default else {
        return true;
    };
    binding.repeat != default.repeat || binding.note != default.note || binding.command != default.command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_needs_a_value_after_blanks() {
        assert_eq!(
            first_word_and_rest(b"@x \t one two"),
            Some((&b"@x"[..], &b"one two"[..]))
        );
        assert_eq!(first_word_and_rest(b"@x"), None);
        assert_eq!(first_word_and_rest(b"@x   "), None);
        assert_eq!(first_word_and_rest(b" @x one"), None);
        assert_eq!(first_word_and_rest(b""), None);
        assert_eq!(
            first_word_and_rest(b"C-a\tsend-prefix"),
            Some((&b"C-a"[..], &b"send-prefix"[..]))
        );
    }

    #[test]
    fn environment_lines() {
        assert_eq!(
            parse_environ(b"A=1=2"),
            Ok(EnvironInput::Set {
                name: b"A",
                value: b"1=2"
            })
        );
        assert_eq!(
            parse_environ(b"A="),
            Ok(EnvironInput::Set { name: b"A", value: b"" })
        );
        assert_eq!(parse_environ(b"-A"), Ok(EnvironInput::Clear(b"A")));
        assert_eq!(parse_environ(b"-"), Err(EnvironInputError::Bad(b"-".to_vec())));
        assert_eq!(parse_environ(b"-A=1"), Err(EnvironInputError::Bad(b"-A=1".to_vec())));
        assert_eq!(parse_environ(b"A"), Err(EnvironInputError::NoValue));
        assert_eq!(parse_environ(b"=1"), Err(EnvironInputError::NoValue));
    }

    #[test]
    fn environment_input_errors_have_their_messages() {
        assert_eq!(
            EnvironInputError::Bad(b"-A=1".to_vec()).to_string(),
            "Bad environment variable: -A=1"
        );
        assert_eq!(
            EnvironInputError::NoValue.to_string(),
            "Environment variable must be NAME=value"
        );
    }

    #[test]
    fn a_binding_differs_by_any_part() {
        let base = BindingLook {
            repeat: false,
            note: Some(b"n"),
            command: b"send-prefix",
        };
        assert!(!binding_is_changed(&base, Some(&base)));
        assert!(binding_is_changed(&base, None));
        assert!(binding_is_changed(&BindingLook { repeat: true, ..base }, Some(&base)));
        assert!(binding_is_changed(&BindingLook { note: None, ..base }, Some(&base)));
        assert!(binding_is_changed(&BindingLook { note: Some(b"m"), ..base }, Some(&base)));
        assert!(binding_is_changed(
            &BindingLook {
                command: b"detach",
                ..base
            },
            Some(&base)
        ));
    }
}
