//! Command-option value coercion, value formatting, and key-split engine.
//!
//! Pure, deterministic, dependency-free Rust owner for the remaining value and
//! formatting semantics of `narwhal3d/options.py`:
//!
//! * `parse_bool` / `format_bool`
//! * `coerce` (TOGGLE, ENUM via `options_owned::resolve_enum`, VALUE number
//!   with units via `numparse_owned::owned_literal`, VALUE int, VALUE text,
//!   optional numeric bounds, MODE refusal)
//! * `format_option` (MODE, TOGGLE, ENUM, VALUE with exact CPython `%g` float
//!   formatting via `coords_message::py_format_g`)
//! * `key_split` (case-insensitive first occurrence split preserving exact
//!   rejoin `before + letter + after == text`)
//!
//! All whitespace stripping uses `python_text::is_space` (CPython's `str.strip`
//! set), and all quoted error messages use `coords_message::py_repr_str` so
//! refusal strings match CPython byte-for-byte.

use crate::coords_message::{py_format_g, py_repr_str};
use crate::numparse_owned;
use crate::options_owned::{self, Name, Query};
use crate::printwidths::py_repr_float;
use crate::python_text::is_space;

/// Maximum input text length in bytes for UTF-8 option APIs.
pub const MAX_TEXT_BYTES: usize = 16_384;
/// Maximum JSON request length in bytes for `coerce`.
pub const MAX_JSON_BYTES: usize = 262_144;
/// Maximum output buffer capacity accepted by UTF-8 option FFI calls.
pub const MAX_OUT_BYTES: usize = 262_144;
/// Maximum number of enum choices accepted in a coerce request.
pub const MAX_CHOICES: usize = 4_096;

/// Option kind matching `narwhal3d/options.py` (`MODE`, `TOGGLE`, `ENUM`, `VALUE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKind {
    Mode = 0,
    Toggle = 1,
    Enum = 2,
    Value = 3,
}

impl OptionKind {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Mode),
            1 => Some(Self::Toggle),
            2 => Some(Self::Enum),
            3 => Some(Self::Value),
            _ => None,
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "mode" => Some(Self::Mode),
            "toggle" => Some(Self::Toggle),
            "enum" => Some(Self::Enum),
            "value" => Some(Self::Value),
            _ => None,
        }
    }
}

/// Value sub-kind for `OptionKind::Value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Number,
    Int,
    Text,
}

impl ValueKind {
    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "number" => Some(Self::Number),
            "int" => Some(Self::Int),
            "text" => Some(Self::Text),
            _ => None,
        }
    }
}

/// Typed option value passed to [`format_option`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OptionValue<'a> {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(&'a str),
}

/// Typed value produced by [`coerce`].
#[derive(Debug, Clone, PartialEq)]
pub enum CoercedValue {
    Bool(bool),
    EnumIndex(usize),
    Float(f64),
    Int(i64),
    Text(String),
}

/// Coercion request describing one option and the raw user text.
#[derive(Debug, Clone, PartialEq)]
pub struct CoerceRequest {
    pub name: String,
    pub kind: OptionKind,
    pub value_kind: ValueKind,
    pub choices: Vec<String>,
    pub raw: String,
    pub model_unit: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// Strip leading and trailing whitespace using CPython's `str.strip` set.
pub fn strip_py(text: &str) -> &str {
    let start = text
        .char_indices()
        .find(|&(_, c)| !is_space(c))
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let rest = &text[start..];
    let end = rest
        .char_indices()
        .rev()
        .find(|&(_, c)| !is_space(c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    &rest[..end]
}

fn repr_str(s: &str) -> String {
    let cps: Vec<u32> = s.chars().map(|c| c as u32).collect();
    py_repr_str(&cps)
}

/// Parse a CAD boolean toggle: Yes/No, On/Off, True/False, Y/N, 1/0 (any case).
/// Returns `None` if unrecognised.
pub fn parse_bool(text: &str) -> Option<bool> {
    let t = strip_py(text);
    if t.eq_ignore_ascii_case("yes")
        || t.eq_ignore_ascii_case("y")
        || t.eq_ignore_ascii_case("on")
        || t.eq_ignore_ascii_case("true")
        || t == "1"
    {
        return Some(true);
    }
    if t.eq_ignore_ascii_case("no")
        || t.eq_ignore_ascii_case("n")
        || t.eq_ignore_ascii_case("off")
        || t.eq_ignore_ascii_case("false")
        || t == "0"
    {
        return Some(false);
    }
    None
}

/// Render a boolean toggle as `"Yes"` or `"No"`.
pub fn format_bool(value: bool) -> &'static str {
    if value {
        "Yes"
    } else {
        "No"
    }
}

/// Render one option as it appears in a command prompt.
///
/// MODE options print bare (`Diagonal`); others print `Name=Value` (or bare
/// `Name` when the value is `OptionValue::None`). Floats use exact CPython `%g`.
pub fn format_option(kind: OptionKind, name: &str, value: OptionValue<'_>) -> String {
    if kind == OptionKind::Mode {
        return name.to_string();
    }
    match value {
        OptionValue::None => name.to_string(),
        OptionValue::Bool(b) => {
            if kind == OptionKind::Toggle {
                format!("{name}={}", format_bool(b))
            } else {
                format!("{name}={}", if b { "True" } else { "False" })
            }
        }
        OptionValue::Int(i) => {
            if kind == OptionKind::Toggle {
                format!("{name}={}", format_bool(i != 0))
            } else {
                format!("{name}={i}")
            }
        }
        OptionValue::Float(f) => {
            if kind == OptionKind::Toggle {
                format!("{name}={}", format_bool(f != 0.0))
            } else {
                format!("{name}={}", py_format_g(f))
            }
        }
        OptionValue::Text(s) => {
            if kind == OptionKind::Toggle {
                format!("{name}={}", format_bool(!s.is_empty()))
            } else {
                format!("{name}={s}")
            }
        }
    }
}

/// Find the `(char_start, char_end)` of the first case-insensitive occurrence
/// of `key` in `text`, matching Python's `text.lower().find(key.lower())` for
/// splitting `text` into `(text[:i], text[i], text[i + 1:])`.
///
/// Returns `None` when `key` is empty or not found.
pub fn key_split_char_index(text: &str, key: &str) -> Option<(usize, usize)> {
    if key.is_empty() {
        return None;
    }
    let key_lower: Vec<char> = key.chars().flat_map(char::to_lowercase).collect();
    if key_lower.is_empty() {
        return None;
    }
    let text_chars: Vec<char> = text.chars().collect();
    let mut lowered = Vec::with_capacity(text_chars.len());
    let mut lowered_to_orig = Vec::with_capacity(text_chars.len());
    for (orig_idx, &ch) in text_chars.iter().enumerate() {
        for lc in ch.to_lowercase() {
            lowered.push(lc);
            lowered_to_orig.push(orig_idx);
        }
    }
    if key_lower.len() > lowered.len() {
        return None;
    }
    for start in 0..=(lowered.len() - key_lower.len()) {
        if lowered[start..start + key_lower.len()] == key_lower[..] {
            let orig_idx = lowered_to_orig[start];
            return Some((orig_idx, orig_idx + 1));
        }
    }
    None
}

/// Split `text` at the first case-insensitive occurrence of `key` into
/// `(before, letter, after)`. Always rejoins byte-for-byte to `text`.
pub fn key_split(text: &str, key: &str) -> Option<(String, String, String)> {
    let (start_char, end_char) = key_split_char_index(text, key)?;
    let chars: Vec<char> = text.chars().collect();
    let before: String = chars[..start_char].iter().collect();
    let letter: String = chars[start_char..end_char].iter().collect();
    let after: String = chars[end_char..].iter().collect();
    Some((before, letter, after))
}

fn make_owned_name(s: &str) -> Result<Name, options_owned::Error> {
    let original: Vec<u32> = s.chars().map(|c| c as u32).collect();
    let folded: Vec<u32> = s
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| c as u32)
        .collect();
    let per_char_folded: Vec<Vec<u32>> = s
        .chars()
        .map(|c| c.to_lowercase().map(|lc| lc as u32).collect())
        .collect();
    let alphabetic: Vec<bool> = s.chars().map(char::is_alphabetic).collect();
    Name::new(original, folded, per_char_folded, alphabetic)
}

fn make_owned_query(s: &str) -> Result<Query, options_owned::Error> {
    let original_len = s.chars().count();
    let folded: Vec<u32> = s
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| c as u32)
        .collect();
    let is_digit = !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    Query::new(folded, original_len, is_digit)
}

fn check_bounds(
    name: &str,
    text: &str,
    val: f64,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<(), String> {
    match (min, max) {
        (Some(lo), Some(hi)) if val < lo || val > hi => Err(format!(
            "{name} must be between {} and {} (got {})",
            py_format_g(lo),
            py_format_g(hi),
            repr_str(text)
        )),
        (Some(lo), None) if val < lo => Err(format!(
            "{name} must be at least {} (got {})",
            py_format_g(lo),
            repr_str(text)
        )),
        (None, Some(hi)) if val > hi => Err(format!(
            "{name} must be at most {} (got {})",
            py_format_g(hi),
            repr_str(text)
        )),
        _ => Ok(()),
    }
}

/// Coerce raw user text into the option's typed value, or return an exact
/// user-facing refusal message.
pub fn coerce(req: &CoerceRequest) -> Result<CoercedValue, String> {
    let text = strip_py(&req.raw);
    match req.kind {
        OptionKind::Toggle => match parse_bool(text) {
            Some(v) => Ok(CoercedValue::Bool(v)),
            None => Err(format!(
                "{} expects Yes or No (got {})",
                req.name,
                repr_str(text)
            )),
        },
        OptionKind::Enum => {
            let mut names = Vec::with_capacity(req.choices.len());
            for ch in &req.choices {
                let n = make_owned_name(ch).map_err(|_| {
                    format!(
                        "{} must be one of {} (got {})",
                        req.name,
                        req.choices.join(", "),
                        repr_str(text)
                    )
                })?;
                names.push(n);
            }
            let query = make_owned_query(text).map_err(|_| {
                format!(
                    "{} must be one of {} (got {})",
                    req.name,
                    req.choices.join(", "),
                    repr_str(text)
                )
            })?;
            let res = options_owned::resolve_enum(&names, &query).map_err(|_| {
                format!(
                    "{} must be one of {} (got {})",
                    req.name,
                    req.choices.join(", "),
                    repr_str(text)
                )
            })?;
            match res.choice_indices.len() {
                1 => Ok(CoercedValue::EnumIndex(res.choice_indices[0])),
                n if n > 1 => {
                    let hits: Vec<&str> = res
                        .choice_indices
                        .iter()
                        .map(|&i| req.choices[i].as_str())
                        .collect();
                    Err(format!(
                        "{}={} is ambiguous ({})",
                        req.name,
                        repr_str(text),
                        hits.join(", ")
                    ))
                }
                _ => Err(format!(
                    "{} must be one of {} (got {})",
                    req.name,
                    req.choices.join(", "),
                    repr_str(text)
                )),
            }
        }
        OptionKind::Value => match req.value_kind {
            ValueKind::Number => {
                let text_cps: Vec<u32> = text.chars().map(|c| c as u32).collect();
                let (model_cps, is_length) = match req
                    .model_unit
                    .as_deref()
                    .filter(|s| !s.is_empty())
                {
                    Some(model_str) => (model_str.chars().map(|c| c as u32).collect(), true),
                    None => (Vec::new(), false),
                };
                let reply = numparse_owned::owned_literal(&text_cps, &model_cps, is_length, 160);
                if reply.code != 0 || !reply.value.is_finite() {
                    return Err(format!(
                        "{} expects a number (got {})",
                        req.name,
                        repr_str(text)
                    ));
                }
                check_bounds(&req.name, text, reply.value, req.min, req.max)?;
                Ok(CoercedValue::Float(reply.value))
            }
            ValueKind::Int => {
                let parsed = text.parse::<i64>().map_err(|_| {
                    format!("{} expects an integer (got {})", req.name, repr_str(text))
                })?;
                check_bounds(&req.name, text, parsed as f64, req.min, req.max)?;
                Ok(CoercedValue::Int(parsed))
            }
            ValueKind::Text => Ok(CoercedValue::Text(text.to_string())),
        },
        OptionKind::Mode => Err(format!("{} takes no value", req.name)),
    }
}

// ---------------------------------------------------------------------------
// Strict dependency-free JSON codec for the C ABI (`coerce` request/reply)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonError {
    Malformed,
    Bound,
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            src: s,
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn eat(&mut self, expected: u8) -> Result<(), JsonError> {
        self.skip_ws();
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(JsonError::Malformed)
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(JsonError::Malformed);
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| JsonError::Malformed)?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| JsonError::Malformed)
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            return Err(JsonError::Malformed);
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b < 0x20 {
                return Err(JsonError::Malformed);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or(JsonError::Malformed)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let u = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&u) {
                            if self.pos + 2 > self.bytes.len()
                                || &self.bytes[self.pos..self.pos + 2] != b"\\u"
                            {
                                return Err(JsonError::Malformed);
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(JsonError::Malformed);
                            }
                            let cp =
                                0x10000 + (((u as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            let ch = char::from_u32(cp).ok_or(JsonError::Malformed)?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&u) {
                            return Err(JsonError::Malformed);
                        } else {
                            let ch = char::from_u32(u as u32).ok_or(JsonError::Malformed)?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(JsonError::Malformed),
                }
            } else if b < 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else {
                let ch = self
                    .src
                    .get(self.pos..)
                    .and_then(|s| s.chars().next())
                    .ok_or(JsonError::Malformed)?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(JsonError::Malformed)
    }

    fn parse_opt_f64(&mut self) -> Result<Option<f64>, JsonError> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            return Ok(None);
        }
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut digits = 0usize;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
            digits += 1;
        }
        if digits == 0 {
            return Err(JsonError::Malformed);
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let mut frac = 0usize;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
                frac += 1;
            }
            if frac == 0 {
                return Err(JsonError::Malformed);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut exp_digits = 0usize;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
                exp_digits += 1;
            }
            if exp_digits == 0 {
                return Err(JsonError::Malformed);
            }
        }
        let slice =
            std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| JsonError::Malformed)?;
        let val: f64 = slice.parse().map_err(|_| JsonError::Malformed)?;
        if !val.is_finite() {
            return Err(JsonError::Malformed);
        }
        Ok(Some(val))
    }

    fn parse_opt_string(&mut self) -> Result<Option<String>, JsonError> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            return Ok(None);
        }
        self.parse_string().map(Some)
    }

    fn parse_string_array(&mut self) -> Result<Vec<String>, JsonError> {
        self.eat(b'[')?;
        self.skip_ws();
        let mut out = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(out);
        }
        loop {
            if out.len() >= MAX_CHOICES {
                return Err(JsonError::Bound);
            }
            let item = self.parse_string()?;
            if item.len() > MAX_TEXT_BYTES {
                return Err(JsonError::Bound);
            }
            out.push(item);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(out);
                }
                _ => return Err(JsonError::Malformed),
            }
        }
    }
}

/// Strictly decode a JSON [`CoerceRequest`].
///
/// Expected keys: `name` (required), `kind` (required: `"mode"|"toggle"|"enum"|"value"`),
/// `raw` (required), `value_kind` (optional, default `"number"`), `choices` (optional),
/// `model_unit` (optional string or null), `min` / `max` (optional finite number or null).
/// Unknown keys, duplicate keys, or trailing data are rejected.
pub fn parse_coerce_request_json(input: &str) -> Result<CoerceRequest, JsonError> {
    if input.len() > MAX_JSON_BYTES {
        return Err(JsonError::Bound);
    }
    let mut p = JsonParser::new(input);
    p.eat(b'{')?;
    p.skip_ws();
    let mut name: Option<String> = None;
    let mut kind: Option<OptionKind> = None;
    let mut value_kind: Option<ValueKind> = None;
    let mut choices: Option<Vec<String>> = None;
    let mut raw: Option<String> = None;
    let mut model_unit: Option<Option<String>> = None;
    let mut min: Option<Option<f64>> = None;
    let mut max: Option<Option<f64>> = None;

    if p.peek() != Some(b'}') {
        loop {
            let key = p.parse_string()?;
            p.eat(b':')?;
            match key.as_str() {
                "name" => {
                    if name.is_some() {
                        return Err(JsonError::Malformed);
                    }
                    let s = p.parse_string()?;
                    if s.len() > MAX_TEXT_BYTES {
                        return Err(JsonError::Bound);
                    }
                    name = Some(s);
                }
                "kind" => {
                    if kind.is_some() {
                        return Err(JsonError::Malformed);
                    }
                    let s = p.parse_string()?;
                    kind = Some(OptionKind::from_str_name(&s).ok_or(JsonError::Malformed)?);
                }
                "value_kind" => {
                    if value_kind.is_some() {
                        return Err(JsonError::Malformed);
                    }
                    let s = p.parse_string()?;
                    value_kind = Some(ValueKind::from_str_name(&s).ok_or(JsonError::Malformed)?);
                }
                "choices" => {
                    if choices.is_some() {
                        return Err(JsonError::Malformed);
                    }
                    choices = Some(p.parse_string_array()?);
                }
                "raw" => {
                    if raw.is_some() {
                        return Err(JsonError::Malformed);
                    }
                    let s = p.parse_string()?;
                    if s.len() > MAX_TEXT_BYTES {
                        return Err(JsonError::Bound);
                    }
                    raw = Some(s);
                }
                "model_unit" => {
                    if model_unit.is_some() {
                        return Err(JsonError::Malformed);
                    }
                    let s = p.parse_opt_string()?;
                    if let Some(ref u) = s {
                        if u.len() > MAX_TEXT_BYTES {
                            return Err(JsonError::Bound);
                        }
                    }
                    model_unit = Some(s);
                }
                "min" => {
                    if min.is_some() {
                        return Err(JsonError::Malformed);
                    }
                    min = Some(p.parse_opt_f64()?);
                }
                "max" => {
                    if max.is_some() {
                        return Err(JsonError::Malformed);
                    }
                    max = Some(p.parse_opt_f64()?);
                }
                _ => return Err(JsonError::Malformed),
            }
            p.skip_ws();
            match p.peek() {
                Some(b',') => p.pos += 1,
                Some(b'}') => {
                    p.pos += 1;
                    break;
                }
                _ => return Err(JsonError::Malformed),
            }
        }
    } else {
        p.pos += 1;
    }

    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(JsonError::Malformed);
    }

    let name = name.ok_or(JsonError::Malformed)?;
    let kind = kind.ok_or(JsonError::Malformed)?;
    let raw = raw.ok_or(JsonError::Malformed)?;
    Ok(CoerceRequest {
        name,
        kind,
        value_kind: value_kind.unwrap_or(ValueKind::Number),
        choices: choices.unwrap_or_default(),
        raw,
        model_unit: model_unit.flatten(),
        min: min.flatten(),
        max: max.flatten(),
    })
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Encode a [`coerce`] result as a compact UTF-8 JSON object.
pub fn encode_coerce_reply_json(result: &Result<CoercedValue, String>) -> String {
    let mut out = String::new();
    match result {
        Ok(CoercedValue::Bool(b)) => {
            out.push_str("{\"ok\":true,\"kind\":\"bool\",\"value\":");
            out.push_str(if *b { "true" } else { "false" });
            out.push('}');
        }
        Ok(CoercedValue::EnumIndex(i)) => {
            out.push_str(&format!("{{\"ok\":true,\"kind\":\"enum\",\"index\":{i}}}"));
        }
        Ok(CoercedValue::Float(f)) => {
            out.push_str("{\"ok\":true,\"kind\":\"float\",\"value\":");
            out.push_str(&py_repr_float(*f));
            out.push('}');
        }
        Ok(CoercedValue::Int(i)) => {
            out.push_str(&format!("{{\"ok\":true,\"kind\":\"int\",\"value\":{i}}}"));
        }
        Ok(CoercedValue::Text(s)) => {
            out.push_str("{\"ok\":true,\"kind\":\"text\",\"value\":");
            push_json_str(&mut out, s);
            out.push('}');
        }
        Err(msg) => {
            out.push_str("{\"ok\":false,\"error\":");
            push_json_str(&mut out, msg);
            out.push('}');
        }
    }
    out
}
