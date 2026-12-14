// Copyright (c) 2026 Dane Jensen <dhcjensen@gmail.com>
//
// Permission to use, copy, modify, and distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF MIND, USE, DATA OR PROFITS, WHETHER
// IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING
// OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

//! The subset of JSON 3.8 reads layouts in (its json.c), with its
//! errors:
//!
//! - Arrays may only hold objects.
//! - The top-level value must be an object.
//! - Numbers are 64-bit signed integers in base 10; there are no
//!   fractions and no exponents.
//! - There is no null, and a string may not be empty.
//! - Escapes are checked but not decoded.
//! - A key may not appear twice in the same object (as written, since
//!   escapes are not decoded).
//! - Objects may only nest [`PARSE_DEPTH_MAX`] deep.
//!
//! An error names what is wrong and shows up to eight bytes of the
//! input from where it is, with "..." when more follow.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

/// How many bytes of the input an error shows (3.8's `ERROR_CTX_LEN`).
const ERROR_CTX_LEN: usize = 8;

/// How deep objects may nest (3.8's `PARSE_DEPTH_MAX`).
pub const PARSE_DEPTH_MAX: u32 = 200;

/// A value. Strings are the bytes between the quotes, escapes as
/// written. An object's fields are by key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Json {
    String(Vec<u8>),
    Number(i64),
    Boolean(bool),
    Object(BTreeMap<Vec<u8>, Json>),
    Array(Vec<Json>),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Tok {
    OpenObject,
    CloseObject,
    OpenArray,
    CloseArray,
    Comma,
    Colon,
    Quote,
    Value,
    Eof,
}

/// A token: its kind, where it starts and how long it is.
#[derive(Copy, Clone, Debug)]
struct Token {
    kind: Tok,
    offset: usize,
    len: usize,
}

/// C's isspace in the C locale.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// `reason`, then the input at `loc` (`json_error`).
fn error(reason: &str, loc: &[u8]) -> String {
    if loc.is_empty() {
        return reason.to_string();
    }
    let shown = &loc[..loc.len().min(ERROR_CTX_LEN)];
    let ellipsis = if loc.len() > ERROR_CTX_LEN { "..." } else { "" };
    format!("{reason}: {}{ellipsis}", String::from_utf8_lossy(shown))
}

/// The length of the value at `loc` (`json_tokenize_value`): after an
/// opening quote a string, up to its closing quote, with its escapes
/// checked; after a colon a number or a boolean, up to a comma, a
/// closing bracket or a space. None anywhere else, or when the input
/// ends first.
fn value_len(prev: Option<Tok>, s: &[u8], loc: usize) -> Option<usize> {
    let at = |k: usize| s.get(loc + k).copied().unwrap_or(0);
    let mut scan = 0;
    match prev? {
        Tok::Quote => {
            while at(scan) != b'"' {
                let c = at(scan);
                if c < 0x20 {
                    return None;
                }
                scan += 1;
                if c != b'\\' {
                    continue;
                }
                match at(scan) {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => scan += 1,
                    b'u' => {
                        if !(1..=4).all(|i| at(scan + i).is_ascii_hexdigit()) {
                            return None;
                        }
                        scan += 5;
                    }
                    _ => return None,
                }
            }
        }
        Tok::Colon => loop {
            if at(scan) == 0 {
                return None;
            }
            scan += 1;
            let c = at(scan);
            if matches!(c, b']' | b'}' | b',') || is_space(c) {
                break;
            }
        },
        _ => return None,
    }
    Some(scan)
}

/// The tokens of `s` (`json_tokenize_input`), ending with one for the
/// end, which is where the last byte read was.
fn tokenize(s: &[u8]) -> Result<Vec<Token>, String> {
    let mut toks: Vec<Token> = Vec::new();
    let mut in_string = false;
    let mut i = 0;
    let mut loc = 0;
    while i < s.len() {
        loc = i;
        let mut scan = 1;
        let kind = if in_string && s[i] != b'"' {
            Tok::Value
        } else {
            match s[i] {
                b' ' | b'\t' | b'\n' | b'\r' => {
                    i += 1;
                    continue;
                }
                b'{' => Tok::OpenObject,
                b'}' => Tok::CloseObject,
                b'[' => Tok::OpenArray,
                b']' => Tok::CloseArray,
                b'"' => Tok::Quote,
                b':' => Tok::Colon,
                b',' => Tok::Comma,
                _ => Tok::Value,
            }
        };
        if kind == Tok::Value {
            scan = value_len(toks.last().map(|t| t.kind), s, loc).ok_or_else(|| error("tokenization error", &s[loc..]))?;
            i += scan - 1;
        }
        toks.push(Token { kind, offset: loc, len: scan });
        if kind == Tok::Quote {
            in_string = !in_string;
        }
        i += 1;
    }
    toks.push(Token {
        kind: Tok::Eof,
        offset: loc,
        len: 0,
    });
    Ok(toks)
}

/// Parses `input` (`json_parse`). The input ends at a NUL, as C's
/// string does.
pub fn parse(input: &[u8]) -> Result<Json, String> {
    let input = input.split(|&b| b == 0).next().unwrap_or_default();
    if input.is_empty() {
        return Err(error("empty input", b""));
    }
    let toks = tokenize(input)?;
    let mut p = Parser {
        s: input,
        toks,
        pos: 0,
        depth: 0,
    };
    // `json_parse_tokens`.
    if p.kind() != Tok::OpenObject {
        return Err(p.error("expected object"));
    }
    let json = p.object()?;
    if p.kind() != Tok::Eof {
        return Err(p.error("unexpected trailing data"));
    }
    Ok(json)
}

struct Parser<'a> {
    s: &'a [u8],
    toks: Vec<Token>,
    pos: usize,
    depth: u32,
}

impl Parser<'_> {
    fn tok(&self) -> Token {
        self.tok_at(self.pos)
    }

    /// The token at `pos`, the end past the last.
    fn tok_at(&self, pos: usize) -> Token {
        let last = *self.toks.last().expect("an end token");
        self.toks.get(pos).copied().unwrap_or(last)
    }

    fn kind(&self) -> Tok {
        self.tok().kind
    }

    fn text(&self, t: Token) -> &[u8] {
        &self.s[t.offset..t.offset + t.len]
    }

    fn error_at(&self, reason: &str, offset: usize) -> String {
        error(reason, self.s.get(offset..).unwrap_or_default())
    }

    /// `reason` at the current token.
    fn error(&self, reason: &str) -> String {
        self.error_at(reason, self.tok().offset)
    }

    /// A key in quotes (`json_parse_key`).
    fn key(&mut self) -> Result<Vec<u8>, String> {
        let start = self.tok().offset;
        if self.kind() != Tok::Quote {
            return Err(self.error_at("invalid key", start));
        }
        self.pos += 1;
        let value = self.tok();
        if value.kind != Tok::Value {
            return Err(self.error_at("invalid key", start));
        }
        self.pos += 1;
        if self.kind() != Tok::Quote {
            return Err(self.error_at("invalid key", start));
        }
        self.pos += 1;
        Ok(self.text(value).to_vec())
    }

    /// An object (`json_parse_object`), at its opening brace.
    fn object(&mut self) -> Result<Json, String> {
        self.depth += 1;
        if self.depth > PARSE_DEPTH_MAX {
            return Err(self.error("parse depth exceeded"));
        }
        self.pos += 1;

        let mut fields = BTreeMap::new();
        while self.kind() != Tok::CloseObject {
            let key = self.key()?;
            if fields.contains_key(&key) {
                return Err(self.error("duplicate key"));
            }
            if self.kind() != Tok::Colon {
                return Err(self.error("missing colon"));
            }
            self.pos += 1;

            let field = match self.kind() {
                Tok::Quote => self.string()?,
                Tok::Value => {
                    let v = self.text(self.tok());
                    let digit = |i: usize| v.get(i).is_some_and(u8::is_ascii_digit);
                    if (v.first() == Some(&b'-') && digit(1)) || digit(0) {
                        self.number()?
                    } else {
                        self.boolean()?
                    }
                }
                Tok::OpenObject => self.object()?,
                Tok::OpenArray => self.array()?,
                _ => return Err(self.error("unexpected value when parsing object")),
            };
            fields.insert(key, field);

            if self.kind() == Tok::Comma {
                if self.tok_at(self.pos + 1).kind == Tok::CloseObject {
                    return Err(self.error("invalid object"));
                }
                self.pos += 1;
            } else if self.kind() != Tok::CloseObject {
                return Err(self.error("invalid object"));
            }
        }
        self.pos += 1;
        self.depth -= 1;
        Ok(Json::Object(fields))
    }

    /// An array of objects (`json_parse_array`), at its opening bracket.
    fn array(&mut self) -> Result<Json, String> {
        self.pos += 1;
        let mut members = Vec::new();
        while self.kind() != Tok::CloseArray {
            if self.kind() != Tok::OpenObject {
                return Err(self.error("invalid array member"));
            }
            members.push(self.object()?);

            if self.kind() == Tok::Comma {
                if self.tok_at(self.pos + 1).kind == Tok::CloseArray {
                    return Err(self.error("invalid array"));
                }
                self.pos += 1;
            } else if self.kind() != Tok::CloseArray {
                return Err(self.error("invalid array"));
            }
        }
        self.pos += 1;
        Ok(Json::Array(members))
    }

    /// A string that is not empty (`json_parse_string`), at its opening
    /// quote.
    fn string(&mut self) -> Result<Json, String> {
        let start = self.tok().offset;
        self.pos += 1;
        let value = self.tok();
        if value.kind != Tok::Value {
            return Err(self.error_at("invalid string", start));
        }
        self.pos += 1;
        if self.kind() != Tok::Quote {
            return Err(self.error_at("invalid string", start));
        }
        self.pos += 1;
        Ok(Json::String(self.text(value).to_vec()))
    }

    /// A number (`json_parse_number`): base 10, no leading zero, in 64
    /// bits.
    fn number(&mut self) -> Result<Json, String> {
        let t = self.tok();
        let text = self.text(t);
        let leading_zero = (text[0] == b'0' && text.len() != 1)
            || (text[0] == b'-' && text.get(1) == Some(&b'0') && text.len() != 2);
        let num = std::str::from_utf8(text).ok().and_then(|n| n.parse::<i64>().ok());
        match num {
            Some(num) if !leading_zero => {
                self.pos += 1;
                Ok(Json::Number(num))
            }
            _ => Err(self.error_at("invalid number", t.offset)),
        }
    }

    /// true or false (`json_parse_boolean`).
    fn boolean(&mut self) -> Result<Json, String> {
        let t = self.tok();
        let b = match self.text(t) {
            b"true" => true,
            b"false" => false,
            _ => return Err(self.error_at("invalid boolean", t.offset)),
        };
        self.pos += 1;
        Ok(Json::Boolean(b))
    }
}

impl Json {
    /// The value as compact JSON (`json_to_string`): no spaces, an
    /// object's fields in key order, strings with their escapes as
    /// written.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.append(&mut out);
        out
    }

    /// `json_string_append`.
    fn append(&self, out: &mut Vec<u8>) {
        match self {
            Self::String(s) => {
                out.push(b'"');
                out.extend_from_slice(s);
                out.push(b'"');
            }
            Self::Number(n) => out.extend_from_slice(n.to_string().as_bytes()),
            Self::Boolean(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
            Self::Object(fields) => {
                out.push(b'{');
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i != 0 {
                        out.push(b',');
                    }
                    out.push(b'"');
                    out.extend_from_slice(key);
                    out.extend_from_slice(b"\":");
                    value.append(out);
                }
                out.push(b'}');
            }
            Self::Array(members) => {
                out.push(b'[');
                for (i, member) in members.iter().enumerate() {
                    if i != 0 {
                        out.push(b',');
                    }
                    member.append(out);
                }
                out.push(b']');
            }
        }
    }

    /// The field `key` of an object (`json_find`), None for anything
    /// else.
    pub fn find(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.get(key.as_bytes()),
            _ => None,
        }
    }

    /// The field `key`, or 3.8's error when it is not there.
    fn field(&self, key: &str) -> Result<&Json, String> {
        self.find(key).ok_or_else(|| format!("key \"{key}\" not found"))
    }

    /// The string in field `key` (`json_find_string`).
    pub fn find_string(&self, key: &str) -> Result<&[u8], String> {
        match self.field(key)? {
            Json::String(s) => Ok(s),
            _ => Err(format!("key \"{key}\" expected a string")),
        }
    }

    /// The number in field `key` (`json_find_number`).
    pub fn find_number(&self, key: &str) -> Result<i64, String> {
        match self.field(key)? {
            Json::Number(n) => Ok(*n),
            _ => Err(format!("key \"{key}\" expected a number")),
        }
    }

    /// The boolean in field `key` (`json_find_boolean`).
    pub fn find_boolean(&self, key: &str) -> Result<bool, String> {
        match self.field(key)? {
            Json::Boolean(b) => Ok(*b),
            _ => Err(format!("key \"{key}\" expected a boolean")),
        }
    }

    /// The object in field `key` (`json_find_object`).
    pub fn find_object(&self, key: &str) -> Result<&Json, String> {
        match self.field(key)? {
            o @ Json::Object(_) => Ok(o),
            _ => Err(format!("key \"{key}\" expected an object")),
        }
    }

    /// The members of the array in field `key` (`json_find_array`).
    pub fn find_array(&self, key: &str) -> Result<&[Json], String> {
        match self.field(key)? {
            Json::Array(members) => Ok(members),
            _ => Err(format!("key \"{key}\" expected an array")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(input: &str) -> String {
        parse(input.as_bytes()).expect_err(input)
    }

    #[test]
    fn values_are_written_compact_with_fields_in_order() {
        // Arrays hold objects only, as in 3.8.
        let json = parse(br#"{ "b" : [{}, {"t": true, "n": 1}], "a": "x\"y", "c": [] }"#).unwrap();
        assert_eq!(json.to_bytes(), br#"{"a":"x\"y","b":[{},{"n":1,"t":true}],"c":[]}"#);
    }

    #[test]
    fn a_layout_parses() {
        let json = parse(br#"{"V":2,"L":{"t":"p","w":80,"h":-24,"a":true,"c":[{"x":1},{"y":false}],"I":"%1"}}"#)
            .expect("valid");
        assert_eq!(json.find_number("V"), Ok(2));
        let l = json.find_object("L").expect("an object");
        assert_eq!(l.find_string("t"), Ok(&b"p"[..]));
        assert_eq!(l.find_number("h"), Ok(-24));
        assert_eq!(l.find_boolean("a"), Ok(true));
        assert_eq!(l.find_array("c").map(<[Json]>::len), Ok(2));
        assert_eq!(l.find_string("I"), Ok(&b"%1"[..]));
    }

    #[test]
    fn whitespace_goes_between_tokens_and_ends_values() {
        let json = parse(b" {\n\t\"a\" :  1 ,\r\"b\":true }  ").expect("valid");
        assert_eq!(json.find_number("a"), Ok(1));
        assert_eq!(json.find_boolean("b"), Ok(true));
        assert!(parse(br#"{"a":[ ]}"#).is_ok());
        assert!(parse(b"{}").is_ok());
    }

    #[test]
    fn a_missing_or_wrong_field_says_which() {
        let json = parse(br#"{"a":1,"b":"x"}"#).expect("valid");
        assert_eq!(json.find_number("z"), Err("key \"z\" not found".into()));
        assert_eq!(json.find_string("a"), Err("key \"a\" expected a string".into()));
        assert_eq!(json.find_number("b"), Err("key \"b\" expected a number".into()));
        assert_eq!(json.find_boolean("a"), Err("key \"a\" expected a boolean".into()));
        assert_eq!(json.find_object("a"), Err("key \"a\" expected an object".into()));
        assert_eq!(json.find_array("a"), Err("key \"a\" expected an array".into()));
    }

    #[test]
    fn errors_show_eight_bytes_from_where_they_are() {
        assert_eq!(err(""), "empty input");
        assert_eq!(err("[]"), "expected object: []");
        assert_eq!(err("{}{}"), "unexpected trailing data: {}");
        assert_eq!(err("{} x"), "tokenization error: x");
        assert_eq!(err(r#"{"abcdefghij":1}x"#), "tokenization error: x");
        assert_eq!(err(r#"{"a":1,"a":2}"#), "duplicate key: :2}");
        assert_eq!(err(r#"{"a" 1}"#), "tokenization error: 1}");
        assert_eq!(err(r#"{"a"}"#), "missing colon: }");
        assert_eq!(err(r#"{"a":1,}"#), "invalid object: ,}");
        assert_eq!(err(r#"{"a":1 "b":2}"#), "invalid object: \"b\":2}");
        assert_eq!(err(r#"{"a":[1]}"#), "tokenization error: 1]}");
        assert_eq!(err(r#"{"a":[{},]}"#), "invalid array: ,]}");
        assert_eq!(err(r#"{"a":[[]]}"#), "invalid array member: []]}");
        assert_eq!(err(r#"{"a":}"#), "unexpected value when parsing object: }");
        assert_eq!(err(concat!("{", "1:2}")), "tokenization error: 1:2}");
        assert_eq!(err(r#"{"":2}"#), "invalid key: \"\":2}");
        assert_eq!(err(r#"{"a":"long string here"}x"#), "tokenization error: x");
        assert_eq!(err(r#"{"aaaaaaaaaaaaaa":"#), "unexpected value when parsing object: :");
    }

    #[test]
    fn strings_are_not_empty_and_their_escapes_are_checked() {
        assert_eq!(err(r#"{"a":""}"#), "invalid string: \"\"}");
        assert_eq!(err(r#"{"a":"\x"}"#), "tokenization error: \\x\"}");
        assert_eq!(err(r#"{"a":"\u12g4"}"#), "tokenization error: \\u12g4\"}");
        assert_eq!(err("{\"a\":\"\t\"}"), "tokenization error: \t\"}");
        assert_eq!(err(r#"{"a":"open"#), "tokenization error: open");
        let json = parse(br#"{"a":"\"\u00e9\n"}"#).expect("valid");
        assert_eq!(json.find_string("a"), Ok(&br#"\"\u00e9\n"#[..]));
    }

    #[test]
    fn numbers_are_base_ten_integers_without_leading_zeros() {
        for (input, n) in [("0", 0), ("-0", 0), ("42", 42), ("-7", -7), ("9223372036854775807", i64::MAX)] {
            let json = parse(format!("{{\"n\":{input}}}").as_bytes()).expect(input);
            assert_eq!(json.find_number("n"), Ok(n), "{input}");
        }
        assert_eq!(err(r#"{"n":01}"#), "invalid number: 01}");
        assert_eq!(err(r#"{"n":-01}"#), "invalid number: -01}");
        assert_eq!(err(r#"{"n":1.5}"#), "invalid number: 1.5}");
        assert_eq!(err(r#"{"n":9223372036854775808}"#), "invalid number: 92233720...");
        assert_eq!(err(r#"{"n":-}"#), "invalid boolean: -}");
    }

    #[test]
    fn booleans_are_true_or_false() {
        assert_eq!(parse(br#"{"b":false}"#).expect("valid").find_boolean("b"), Ok(false));
        assert_eq!(err(r#"{"b":tru}"#), "invalid boolean: tru}");
        assert_eq!(err(r#"{"b":null}"#), "invalid boolean: null}");
    }

    #[test]
    fn objects_nest_two_hundred_deep() {
        let deep = |n: usize| format!("{}{}", r#"{"a":"#.repeat(n - 1) + "{", "}".repeat(n));
        assert!(parse(deep(PARSE_DEPTH_MAX as usize).as_bytes()).is_ok());
        assert!(err(&deep(PARSE_DEPTH_MAX as usize + 1)).starts_with("parse depth exceeded: {}"));
    }
}
