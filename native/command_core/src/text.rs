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
