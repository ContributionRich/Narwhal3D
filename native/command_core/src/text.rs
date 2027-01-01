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
///
/// Narwhal's own grammar is authoritative and runs first, unchanged: mixed
/// numbers (`1-3/4` is 1.75), fractions, feet-inches compounds and
/// case-insensitive unit suffixes keep their exact values. Only text that
/// grammar rejects falls back to the vendored MitCad expression evaluator
/// (`native/mitcad_expr`, MIT), so typed scalars may also use the forms
/// the calculator refuses: whitespace (`2 * 10 + 5 mm`), `^`,
/// `max`/`min`/`abs`/`floor`/`round`/`if`, and space-form fractional
/// inches (`1 5/8"`). The fallback accepts only a finite
/// dimensionless or length result, with no parameter lookup; anything else
/// (unknown names, areas, angles, texts, over-complex input) keeps the
/// original Narwhal rejection and its error message. Point parsing
/// (`parse_point`) never uses the fallback.
pub fn parse_number(text: &str, unit: &str) -> Result<f64, String> {
    match parse(text, unit, 1) {
        Ok(r) => Ok(r.values[0]),
        Err(e) => expr_fallback(text, unit).ok_or(e),
    }
}

/// The model units `coords` accepts (`numparse::MODEL_UNITS`), as MitCad
/// length units. Any other model unit leaves the original error standing.
fn model_length_unit(unit: &str) -> Option<mitcad_expr::LengthUnit> {
    use mitcad_expr::LengthUnit;
    Some(match unit.to_ascii_lowercase().as_str() {
        "millimeters" => LengthUnit::Millimetre,
        "centimeters" => LengthUnit::Centimetre,
        "meters" => LengthUnit::Metre,
        "kilometers" => LengthUnit::Kilometre,
        "microns" => LengthUnit::Micrometre,
        "inches" => LengthUnit::Inch,
        "feet" => LengthUnit::Foot,
        "yards" => LengthUnit::Yard,
        "miles" => LengthUnit::Mile,
        _ => return None,
    })
}

fn expr_fallback(text: &str, unit: &str) -> Option<f64> {
    // Same practical bound as numparse's typed-number input cap; the
    // upstream parser additionally refuses over-complex expressions.
    if text.len() > 256 {
        return None;
    }
    // A comma is Narwhal's coordinate separator (`2,3` is a point), so the
    // MitCad decimal comma must never claim it: the fallback also refuses
    // point brackets. MitCad's own argument separator is `;`.
    if text.bytes().any(|b| matches!(b, b',' | b'<' | b'>')) {
        return None;
    }
    let model = model_length_unit(unit)?;
    let expr = mitcad_expr::Expr::parse(text).ok()?;
    let vars: std::collections::BTreeMap<String, mitcad_expr::Quantity> =
        std::collections::BTreeMap::new();
    let ctx = mitcad_expr::EvalContext::new(model, mitcad_expr::AngleUnit::Degree);
    let q = expr.eval(&vars, &ctx).ok()?;
    if !q.value.is_finite() {
        return None;
    }
    match q.dims {
        mitcad_expr::Dims::NONE => Some(q.value),
        mitcad_expr::Dims::LENGTH => q.in_unit(mitcad_expr::Unit::of_length(model)).ok(),
        _ => None,
    }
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

#[cfg(test)]
mod tests {
    use super::parse_number;

    fn ok(text: &str, unit: &str) -> f64 {
        parse_number(text, unit).unwrap_or_else(|e| panic!("{text:?}: {e}"))
    }

    #[test]
    fn narwhal_grammar_stays_authoritative() {
        // Mixed number, long and case-insensitive suffixes: Narwhal values,
        // never the MitCad readings (1-3/4 would be 0.25 there).
        assert_eq!(ok("1-3/4", "Millimeters"), 1.75);
        assert_eq!(ok("1.235millimeters", "Millimeters"), 1.235);
        assert_eq!(ok("5CM", "Millimeters"), 50.0);
        assert_eq!(ok("5/16", "Millimeters"), 0.3125);
        assert!((ok("1'2-3/4\"", "Millimeters") - 374.65).abs() < 1e-9);
    }

    #[test]
    fn expression_fallback_evaluates_arithmetic() {
        // The calculator already owns these; the fallback must not change
        // them (sin is radians there, MitCad's degrees never run).
        assert_eq!(ok("2*10+5mm", "Millimeters"), 25.0);
        let sin30 = ok("sin(30)", "Millimeters");
        assert!(
            (sin30 - (-0.9880316240928618)).abs() < 1e-15,
            "sin(30) = {sin30}"
        );
        // Forms the calculator refuses (measured: code 20) that only the
        // fallback accepts.
        assert_eq!(ok("2 * 10 + 5 mm", "Millimeters"), 25.0);
        assert_eq!(ok("max(10mm; 5mm)", "Millimeters"), 10.0);
        assert_eq!(ok("2^3", "Millimeters"), 8.0);
        // A comma stays Narwhal's coordinate separator, never a decimal
        // comma, so point text is never claimed as a scalar.
        assert!(parse_number("2,3", "Millimeters").is_err());
        assert_eq!(ok("sqrt(100mm^2)", "Millimeters"), 10.0);
        assert!((ok("1 5/8\"", "Millimeters") - 41.275).abs() < 1e-9);
        // A bare operand beside a length is read in the model unit, as
        // MitCad's promotion rule and Narwhal's bare-number rule agree.
        assert_eq!(ok("2*10+5mm", "Meters"), 20.005);
        assert_eq!(ok("2*10mm+5mm", "Meters"), 0.025);
    }

    #[test]
    fn expression_fallback_refuses_non_scalars() {
        for text in ["abc", "10mm^2", "30deg", "'abc'", "1/0", "sqrt(-1)"] {
            assert!(parse_number(text, "Millimeters").is_err(), "{text}");
        }
        // Over-complex input is refused by the upstream parser's own cap.
        let deep = format!("{}1{}", "(".repeat(120), ")".repeat(120));
        assert!(parse_number(&deep, "Millimeters").is_err());
        // An unrecognised model unit keeps the original rejection for a
        // suffixed expression (bare scalars never reach the fallback).
        assert!(parse_number("2*3mm", "Furlongs").is_err());
    }
}
