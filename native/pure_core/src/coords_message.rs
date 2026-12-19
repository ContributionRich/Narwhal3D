//! Coordinate/number parse-error MESSAGES, byte-for-byte as CPython renders them.
//!
//! MEASURED source of truth: `narwhal3d/native_coords.py` `_error`, `_calc_error`, their
//! tables (`_FIXED_COORDS`, `_QUOTED_COORDS`, `_FIXED_ERRORS`, `_QUOTED_ERRORS`,
//! `_MATH_ERRORS`) and the mode-3 code-22 line of `_parse`. Golden evidence:
//! `tests/coords_message_golden.rs` over `tests/fixtures/coords_message_golden.txt`,
//! captured once from those real Python functions (see `coords_message_provenance.txt`).
//!
//! Text is UTF-32 code points, the same convention as `coords_owned::parse`, so lone
//! surrogates survive. Messages are returned as code points too: `%s` of a label
//! copies the label verbatim, and CPython keeps a lone surrogate there. `%r` always
//! escapes surrogates, so `py_repr_str` returns a `String`.
//!
//! `str.isprintable()` comes from `printwidths::py_is_printable`, whose generated
//! CPython 3.13.13 / Unicode 15.1.0 range table was re-generated for this port from the
//! bundled interpreter and verified identical (713 ranges). `repr(float)` reuses
//! `printwidths::py_repr_float`. `%g` is implemented here with exact half-even rounding.
//!
//! Python's `_parse` validates a reply before rendering; this module does not repeat
//! that validation. It reproduces only the rendering, including Python's fall-through
//! to the bearing table for unlisted coordinate codes. Where Python would raise
//! (`KeyError` on an unlisted bearing/math code) or would need a host object Rust
//! cannot see (a non-`str` model unit, a `bytes`/`bytearray` label), it returns an error.
use crate::calc_owned;
use crate::coords_owned::Reply;
use crate::printwidths::{py_is_printable, py_repr_float};

/// Host type of a byte-admitted coordinate (only consulted for code 22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteLabel {
    Bytes,
    ByteArray,
}

/// Why a message cannot be rendered without Python.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageError {
    /// CPython raises `KeyError`: the bearing or calculator code has no message.
    UnknownCode,
    /// Calculator code 25 repr's the model unit, which must be a `str`.
    ModelNotString,
    /// Code 22 renders the admitted `bytes`/`bytearray`; the caller gave none.
    NotByteAdmitted,
    /// Code 22 text is the Latin-1 decoding of the admitted bytes; a code point > 0xff
    /// cannot have come from bytes.
    NotLatin1,
}

const FIXED_ERRORS: &[(u32, &str)] = &[
    (1, "no spaces in formulas"),
    (6, "empty formula"),
    (7, "expected an operand"),
    (15, "unbalanced parentheses"),
    (16, "division by zero"),
    (17, "result is not a finite number"),
    (24, "expected a model unit string"),
    (28, "calculator input exceeds 4096 characters"),
    (29, "calculator nesting exceeds 64 levels"),
];
const QUOTED_ERRORS: &[(u32, &str)] = &[
    (2, "bad number at"),
    (3, "bad number"),
    (4, "unknown unit"),
    (5, "unexpected character"),
    (9, "unexpected token"),
    (26, "not a length"),
    (27, "number outside finite range"),
];
const MATH_ERRORS: &[(u32, &str)] = &[
    (18, "math domain error"),
    (19, "math range error"),
    (20, "result is not a real number"),
    (21, "complex exponentiation"),
    (22, "0.0 cannot be raised to a negative power"),
];
/// `errno.ERANGE` on Linux and Windows CRTs alike.
const ERANGE: i32 = 34;
const FIXED_COORDS: &[(u32, &str)] = &[
    (1, "no coordinate given"),
    (2, "a coordinate may not contain spaces"),
    (10, "a bare number is a distance constraint in the reference CAD application (it locks the next pick's distance from the last point), not a coordinate; type x,y or x,y,z for a point"),
    (12, "no angle given"),
    (15, "empty number"),
    (16, "empty coordinate"),
    (17, "coordinate number outside finite range"),
    (18, "coordinate input exceeds 4096 characters"),
];
const QUOTED_COORDS: &[(u32, &str)] = &[
    (
        4,
        "is an angle constraint in the reference CAD application, not a coordinate",
    ),
    (5, "has a prefix but no coordinates"),
    (6, "has more than three coordinates"),
    (7, "is not x,y<angle"),
    (8, "has too many '<' for a coordinate"),
    (9, "has too many values after the angle"),
    (14, "is not an angle"),
];

fn lookup(table: &[(u32, &'static str)], code: u32) -> Option<&'static str> {
    table.iter().find(|(c, _)| *c == code).map(|(_, s)| *s)
}

/// Python `text[start:end]` for non-negative indices: clamped, never panics.
fn py_slice(text: &[u32], start: u32, end: u32) -> &[u32] {
    let n = text.len();
    let (a, b) = ((start as usize).min(n), (end as usize).min(n));
    if a >= b {
        &[]
    } else {
        &text[a..b]
    }
}

#[derive(Default)]
struct Out(Vec<u32>);
impl Out {
    fn s(&mut self, s: &str) -> &mut Self {
        self.0.extend(s.chars().map(u32::from));
        self
    }
    fn cps(&mut self, s: &[u32]) -> &mut Self {
        self.0.extend_from_slice(s);
        self
    }
}

fn utf32(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

/// Exactly Python `repr(str)` (CPython 3.13, Unicode 15.1.0) of a UTF-32 text.
///
/// Quote choice, `\\`/quote/`\t`/`\n`/`\r` escapes, `\xhh` for C0/DEL and
/// non-printable Latin-1, `\uhhhh`/`\Uhhhhhhhh` for other non-printables. Lone
/// surrogates (U+D800..U+DFFF) are non-printable and render as `\udxxx`. Values above
/// U+10FFFF cannot exist in a Python `str`; they are escaped as `\Uhhhhhhhh`.
pub fn py_repr_str(text: &[u32]) -> String {
    let quote = if text.contains(&0x27) && !text.contains(&0x22) {
        0x22
    } else {
        0x27
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote as u8 as char);
    for &cp in text {
        match cp {
            _ if cp == quote || cp == 0x5c => {
                out.push('\\');
                out.push(cp as u8 as char);
            }
            0x09 => out.push_str("\\t"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0..=0x1f | 0x7f => out.push_str(&format!("\\x{cp:02x}")),
            0x20..=0x7e => out.push(cp as u8 as char),
            _ => match char::from_u32(cp).filter(|&c| py_is_printable(c)) {
                Some(c) => out.push(c),
                None if cp <= 0xff => out.push_str(&format!("\\x{cp:02x}")),
                None if cp <= 0xffff => out.push_str(&format!("\\u{cp:04x}")),
                None => out.push_str(&format!("\\U{cp:08x}")),
            },
        }
    }
    out.push(quote as u8 as char);
    out
}

/// Exactly Python `repr(bytes)`; `bytearray(...)` wraps it for [`ByteLabel::ByteArray`].
pub fn py_repr_bytes(bytes: &[u8], kind: ByteLabel) -> String {
    // MEASURED: CPython bytearray repr escapes a single quote even inside double quotes.
    let always = matches!(kind, ByteLabel::ByteArray);
    let quote = if bytes.contains(&b'\'') && !bytes.contains(&b'"') {
        b'"'
    } else {
        b'\''
    };
    let mut out = String::from("b");
    out.push(quote as char);
    for &b in bytes {
        match b {
            _ if b == quote || b == b'\\' || (always && b == b'\'') => {
                out.push('\\');
                out.push(b as char);
            }
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out.push(quote as char);
    match kind {
        ByteLabel::Bytes => out,
        ByteLabel::ByteArray => format!("bytearray({out})"),
    }
}

/// Exactly Python `'%g' % value`, which equals `f"{value:g}"` for every float
/// (MEASURED over the golden corpus, including `inf`, `nan`, `-0.0` and ties).
///
/// Six significant digits rounded half-to-even on the EXACT binary value; fixed
/// notation for decimal exponents in `-4..6`, otherwise `d.ddddde±XX`; trailing
/// zeros and a bare point removed. NaN is `nan` regardless of sign, as in CPython.
pub fn py_format_g(value: f64) -> String {
    py_format_g_prec(value, 6)
}

/// Exactly Python `'%.{p}g' % value` (`p >= 1`), the same rules with `p` significant digits.
pub fn py_format_g_prec(value: f64, p: usize) -> String {
    let p = p.max(1);
    if value.is_nan() {
        return "nan".into();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    if value.is_infinite() {
        return format!("{sign}inf");
    }
    // A double's exact decimal expansion has at most 767 significant digits, so 800
    // fractional digits are exact; rounding below never relies on std's tie rule.
    let exact = format!("{:.800e}", value.abs());
    let (mantissa, exponent) = exact.split_once('e').expect("`{:e}` has an exponent");
    let mut exp: i32 = exponent.parse().expect("integer exponent");
    let all: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    let mut digits = all[..p].to_vec();
    let rest = &all[p..];
    let round_up = match rest.first().copied().unwrap_or(0) {
        0..=4 => false,
        5 => rest[1..].iter().any(|&d| d != 0) || digits[p - 1] % 2 == 1,
        _ => true,
    };
    if round_up {
        let mut i = p;
        loop {
            if i == 0 {
                digits.insert(0, 1);
                digits.truncate(p);
                exp += 1;
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let text: String = digits.iter().map(|d| char::from(b'0' + d)).collect();
    let body = if (-4..p as i32).contains(&exp) {
        let (int, frac) = if exp >= 0 {
            let split = exp as usize + 1;
            (text[..split].to_string(), text[split..].to_string())
        } else {
            ("0".to_string(), "0".repeat((-exp - 1) as usize) + &text)
        };
        let frac = frac.trim_end_matches('0');
        if frac.is_empty() {
            int
        } else {
            format!("{int}.{frac}")
        }
    } else {
        let frac = text[1..].trim_end_matches('0');
        let lead = if frac.is_empty() {
            text[..1].to_string()
        } else {
            format!("{}.{frac}", &text[..1])
        };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{lead}e{esign}{:02}", exp.unsigned_abs())
    };
    format!("{sign}{body}")
}

/// `os.strerror(errno.ERANGE)` for the host C library, as CPython reports it.
fn erange_text() -> String {
    if cfg!(windows) {
        // MEASURED: CPython on Windows MSVC (tests/fixtures/math_error_windows_msvc.txt).
        "Result too large".into()
    } else {
        let full = std::io::Error::from_raw_os_error(ERANGE).to_string();
        let suffix = format!(" (os error {ERANGE})");
        full.strip_suffix(&suffix).unwrap_or(&full).to_owned()
    }
}

/// Python `_calc_error(text, model_unit, reply)[1]` as UTF-32 code points.
pub fn calc_message(
    text: &[u32],
    model: Option<&[u32]>,
    reply: &calc_owned::Reply,
) -> Result<Vec<u32>, MessageError> {
    let code = reply.code;
    let label = py_slice(text, reply.start, reply.end);
    let mut o = Out::default();
    if let Some(fixed) = lookup(FIXED_ERRORS, code) {
        o.s(fixed);
    } else if let Some(prefix) = lookup(QUOTED_ERRORS, code) {
        o.s(prefix).s(": ").s(&py_repr_str(label));
    } else {
        match code {
            10 => {
                o.s("unexpected token: ").s(&py_repr_float(reply.value));
            }
            8 => {
                o.s("unknown name: ").cps(label);
            }
            11 => {
                o.cps(label).s(" requires parentheses");
            }
            12 => {
                o.cps(label).s(" requires at least one argument");
            }
            13 => {
                o.s("missing ) after ").cps(label);
            }
            14 => {
                o.cps(label).s(&format!(
                    " takes {} argument(s), got {}",
                    reply.aux >> 16,
                    reply.aux & 65535
                ));
            }
            25 => {
                let model = model.ok_or(MessageError::ModelNotString)?;
                o.s("unknown model unit: ").s(&py_repr_str(model));
            }
            23 => {
                let errno = utf32(&erange_text());
                o.cps(label)
                    .s(": (")
                    .s(&ERANGE.to_string())
                    .s(", ")
                    .s(&py_repr_str(&errno))
                    .s(")");
            }
            _ => {
                let math = lookup(MATH_ERRORS, code).ok_or(MessageError::UnknownCode)?;
                o.cps(label).s(": ").s(math);
            }
        }
    }
    Ok(o.0)
}

/// The error string CPython's `native_coords._parse` returns for `reply`, as UTF-32.
///
/// `Ok(None)` for success (code 0). `text` is the parsed text (for byte admission, its
/// Latin-1 decoding); `model` is the model unit when it is a `str`; `byte_label` is the
/// host type of a byte-admitted coordinate and is consulted only for code 22.
pub fn message(
    text: &[u32],
    model: Option<&[u32]>,
    reply: &Reply,
    byte_label: Option<ByteLabel>,
) -> Result<Option<Vec<u32>>, MessageError> {
    let code = reply.code;
    if code == 0 {
        return Ok(None);
    }
    let mut o = Out::default();
    if code == 22 {
        let kind = byte_label.ok_or(MessageError::NotByteAdmitted)?;
        let bytes = text
            .iter()
            .map(|&c| u8::try_from(c).map_err(|_| MessageError::NotLatin1))
            .collect::<Result<Vec<u8>, _>>()?;
        o.s(&py_repr_bytes(&bytes, kind))
            .s(" is not a number (expected a string)");
        return Ok(Some(o.0));
    }
    let label = py_slice(text, reply.start, reply.end);
    if let Some(fixed) = lookup(FIXED_COORDS, code) {
        o.s(fixed);
    } else if code == 3 {
        o.s("point filters like ")
            .s(&py_repr_str(label))
            .s(" are not supported yet");
    } else if code == 13 {
        o.s("the command-line calculator (")
            .s(&py_repr_str(label))
            .s(") is not supported yet");
    } else if let Some(suffix) = lookup(QUOTED_COORDS, code) {
        o.s(&py_repr_str(label)).s(" ").s(suffix);
    } else if code == 20 {
        let calc = calc_message(label, model, &reply.calc)?;
        o.s(&py_repr_str(label))
            .s(" is not a number (")
            .cps(&calc)
            .s(")");
    } else {
        let b = &reply.bearing;
        match b.code {
            4 => {
                o.s("quadrant angle must be in [0, 90]: ")
                    .s(&py_format_g(b.value));
            }
            5 => {
                o.s("bearing input exceeds 4096 characters");
            }
            6 => {
                o.s("bearing number outside finite range");
            }
            1..=3 => {
                let head = [
                    "not a bearing (need N/S + angle + E/W)",
                    "not a surveyor coordinate (need dist<N/SangE/W)",
                    "not an angle",
                ][b.code as usize - 1];
                o.s(head)
                    .s(": ")
                    .s(&py_repr_str(py_slice(label, b.start, b.end)));
            }
            _ => return Err(MessageError::UnknownCode),
        }
    }
    Ok(Some(o.0))
}

#[cfg(test)]
mod tests {
    /// Python `f"{v:.3g}"` (Catenary's deviation), MEASURED in CPython 3.13.
    #[test]
    fn py_format_g_prec_matches_python() {
        for (v, want) in [
            (0.000123456, "0.000123"),
            (1234567.0, "1.23e+06"),
            (0.5, "0.5"),
            (2.675e-5, "2.67e-05"),
            (999.6, "1e+03"),
            (0.0, "0"),
        ] {
            assert_eq!(py_format_g_prec(v, 3), want, "{v}");
        }
        assert_eq!(py_format_g_prec(1.0 / 3.0, 6), py_format_g(1.0 / 3.0));
    }

    use super::*;

    fn u(s: &str) -> Vec<u32> {
        utf32(s)
    }

    #[test]
    fn repr_quote_choice_and_escapes() {
        assert_eq!(py_repr_str(&u("ab")), "'ab'");
        assert_eq!(py_repr_str(&u("a'b")), "\"a'b\"");
        assert_eq!(py_repr_str(&u("a'\"b")), "'a\\'\"b'");
        assert_eq!(py_repr_str(&u("a\"b")), "'a\"b'");
        assert_eq!(
            py_repr_str(&u("\\\t\n\r\x00\x7f")),
            "'\\\\\\t\\n\\r\\x00\\x7f'"
        );
        assert_eq!(py_repr_str(&u("\u{a0}\u{ad}é")), "'\\xa0\\xadé'");
        assert_eq!(
            py_repr_str(&u("\u{2028}\u{378}\u{e0001}😀")),
            "'\\u2028\\u0378\\U000e0001😀'"
        );
        assert_eq!(py_repr_str(&[0xd800, 0x41, 0xdfff]), "'\\ud800A\\udfff'");
    }

    #[test]
    fn format_g_forms_and_half_even_ties() {
        let cases = [
            (0.0, "0"),
            (-0.0, "-0"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
            (f64::NAN, "nan"),
            (-f64::NAN, "nan"),
            (1234565.0, "1.23456e+06"),
            (1234575.0, "1.23458e+06"),
            (999999.5, "1e+06"),
            (123456.0, "123456"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (2.5e-5, "2.5e-05"),
            (1e100, "1e+100"),
            (5e-324, "4.94066e-324"),
            (90.5, "90.5"),
        ];
        for (v, want) in cases {
            assert_eq!(py_format_g(v), want, "{v:e}");
        }
    }

    #[test]
    fn bytes_repr_and_code_22() {
        assert_eq!(py_repr_bytes(b"a'b", ByteLabel::Bytes), "b\"a'b\"");
        assert_eq!(
            py_repr_bytes(b"a'b", ByteLabel::ByteArray),
            "bytearray(b\"a\\'b\")"
        );
        assert_eq!(
            py_repr_bytes(b"\x00\xff\\", ByteLabel::ByteArray),
            "bytearray(b'\\x00\\xff\\\\')"
        );
        let reply = Reply {
            code: 22,
            ..Reply::default()
        };
        assert_eq!(
            message(&[0x31, 0xe9], None, &reply, None),
            Err(MessageError::NotByteAdmitted)
        );
        assert_eq!(
            message(&[0x100], None, &reply, Some(ByteLabel::Bytes)),
            Err(MessageError::NotLatin1)
        );
        assert_eq!(
            message(&[0x31, 0xe9], None, &reply, Some(ByteLabel::Bytes)),
            Ok(Some(u("b'1\\xe9' is not a number (expected a string)")))
        );
    }

    #[test]
    fn unknown_codes_and_non_str_model_are_refused() {
        let mut reply = Reply {
            code: 21,
            ..Reply::default()
        };
        assert_eq!(
            message(&u("x"), None, &reply, None),
            Err(MessageError::UnknownCode)
        );
        reply.code = 20;
        reply.end = 1;
        reply.calc.code = 25;
        assert_eq!(
            message(&u("x"), None, &reply, None),
            Err(MessageError::ModelNotString)
        );
        assert_eq!(
            message(&u("x"), Some(&u("Parsec")), &reply, None),
            Ok(Some(u(
                "'x' is not a number (unknown model unit: 'Parsec')"
            )))
        );
        reply.code = 0;
        assert_eq!(message(&u("x"), None, &reply, None), Ok(None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn erange_matches_glibc() {
        assert_eq!(erange_text(), "Numerical result out of range");
    }
}
