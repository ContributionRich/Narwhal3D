//! Text facts the protocol needs, all delegated to the pure core so there is one
//! grammar and one message table: coordinate/scalar parsing (`coords_owned`),
//! Python-exact error messages, `repr`, `%g` (`coords_message`) and CPython's
//! `math.dist` (`python_norm`). Nothing here reimplements a parser.
use crate::protocol::{strip, CPlane};
use narwhal_pure_core::{coords_message, coords_owned, python_norm};

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

/// Python `repr(str)`.
pub fn repr(s: &str) -> String {
    coords_message::py_repr_str(&cps(s))
}

/// Python `'%g' % value`.
pub fn format_g(v: f64) -> String {
    coords_message::py_format_g(v)
}

/// Python `commands._num(v)`: `f"{v:.10g}"` with `-0.0` normalized to `0.0`.
pub fn format_num(v: f64) -> String {
    if v.is_nan() {
        return "nan".into();
    }
    let v = if v == 0.0 { 0.0 } else { v };
    let sign = if v.is_sign_negative() { "-" } else { "" };
    if v.is_infinite() {
        return format!("{sign}inf");
    }
    const PREC: usize = 10;
    let exact = format!("{:.800e}", v.abs());
    let Some((mantissa, exponent)) = exact.split_once('e') else {
        return format!("{v}");
    };
    let Ok(mut exp) = exponent.parse::<i32>() else {
        return format!("{v}");
    };
    let all: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    if all.len() < PREC {
        return format!("{v}");
    }
    let mut digits = all[..PREC].to_vec();
    let rest = &all[PREC..];
    let round_up = match rest.first().copied().unwrap_or(0) {
        0..=4 => false,
        5 => rest[1..].iter().any(|&d| d != 0) || digits[PREC - 1] % 2 == 1,
        _ => true,
    };
    if round_up {
        let mut i = PREC;
        loop {
            if i == 0 {
                digits.insert(0, 1);
                digits.truncate(PREC);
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
    let body = if (-4..(PREC as i32)).contains(&exp) {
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
        let exp_sign = if exp < 0 { '-' } else { '+' };
        let exp_abs = exp.unsigned_abs();
        if frac.is_empty() {
            format!("{}e{exp_sign}{exp_abs:02}", &text[..1])
        } else {
            format!("{}.{frac}e{exp_sign}{exp_abs:02}", &text[..1])
        }
    };
    format!("{sign}{body}")
}

/// CPython `math.dist` for two 3-D points.
pub fn dist(p: [f64; 3], q: [f64; 3]) -> f64 {
    python_norm::dist3(p, q)
}

fn parse(text: &str, unit: &str, mode: u32) -> Result<coords_owned::Reply, String> {
    let (s, m) = (cps(text), cps(unit));
    let reply = coords_owned::parse(&s, &m, true, mode);
    if reply.code == 0 {
        return Ok(reply);
    }
    match coords_message::message(&s, Some(&m), &reply, None) {
        Ok(Some(text)) => Err(text.into_iter().filter_map(char::from_u32).collect()),
        // Never a fabricated success or silent fallback: say the reply was inconsistent.
        _ => Err("internal error: inconsistent coordinate parser reply".to_owned()),
    }
}

/// `commands.parse_number` (`coords.parse_scalar` in the model unit).
pub fn parse_number(text: &str, unit: &str) -> Result<f64, String> {
    parse(text, unit, 1).map(|r| r.values[0])
}

/// `commands.parse_point` (`coords.resolve`): a WORLD point from typed text read
/// in `cplane`, relative forms measured from `last`.
pub fn parse_point(
    text: &str,
    cplane: &CPlane,
    last: Option<[f64; 3]>,
    unit: &str,
) -> Result<[f64; 3], String> {
    let reply = parse(text, unit, 0)?;
    let [u, v, w] = reply.values;
    let (world, relative) = (reply.flags & 1 != 0, reply.flags & 2 != 0);
    if relative {
        let last = last.ok_or("there is no previous point for a relative coordinate")?;
        let d = if world {
            [u, v, w]
        } else {
            cplane.vector_to_world(u, v, w)
        };
        return Ok([last[0] + d[0], last[1] + d[1], last[2] + d[2]]);
    }
    Ok(if world {
        [u, v, w]
    } else {
        cplane.to_world(u, v, w)
    })
}

/// Python `float(str)` for an option value. ASCII digits only: a non-ASCII
/// decimal digit is refused (OURS; Python would accept it). Underscores only
/// between digits; `inf`/`infinity`/`nan` in any case, optionally signed.
pub fn python_float(text: &str) -> Option<f64> {
    let t = strip(text);
    let bytes = t.as_bytes();
    if t.is_empty() || !t.is_ascii() {
        return None;
    }
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'_' {
            let digit =
                |j: Option<usize>| j.and_then(|j| bytes.get(j)).is_some_and(u8::is_ascii_digit);
            if !digit(i.checked_sub(1)) || !digit(Some(i + 1)) {
                return None;
            }
        }
    }
    t.replace('_', "").parse::<f64>().ok()
}
