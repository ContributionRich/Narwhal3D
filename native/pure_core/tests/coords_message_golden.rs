//! Coordinate parse-error messages against CPython captures. Provenance:
//! fixtures/coords_message_provenance.txt. A second, independent check replays every
//! row of the original coords_golden.txt through the Rust parser and compares the
//! rendered message with the full error text captured from the original implementation.
use narwhal_pure_core::coords_message::{
    message, py_format_g, py_repr_str, ByteLabel, MessageError,
};
use narwhal_pure_core::coords_owned::{parse, Reply};

const GOLDEN: &str = include_str!("fixtures/coords_message_golden.txt");

fn cps(s: &str) -> Vec<u32> {
    s.split(',')
        .filter(|s| !s.is_empty())
        .map(|s| u32::from_str_radix(s, 16).unwrap())
        .collect()
}
fn num(s: &str) -> u32 {
    s.parse().unwrap()
}
fn f(s: &str) -> f64 {
    f64::from_bits(u64::from_str_radix(s, 16).unwrap())
}
fn string(cps: &[u32]) -> String {
    cps.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}
fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}
fn section(tag: &str) -> Vec<Vec<&'static str>> {
    GOLDEN
        .lines()
        .map(|l| l.split('|').collect::<Vec<_>>())
        .filter(|r| r[0] == tag)
        .collect()
}

/// MEASURED: glibc's strerror(ERANGE); MSVC's (tests/fixtures/
/// math_error_windows_msvc.txt) and the BSD/macOS libc's read "Result too large".
const GLIBC_ERANGE: &str = "Numerical result out of range";
/// The captured message with glibc's ERANGE wording replaced by the host's.
fn host_wording(want: Vec<u32>) -> Vec<u32> {
    let from: Vec<u32> = GLIBC_ERANGE.chars().map(u32::from).collect();
    let Some(at) = want.windows(from.len()).position(|w| w == from) else {
        return want;
    };
    let mut out = want[..at].to_vec();
    out.extend(HOST_ERANGE.chars().map(u32::from));
    out.extend_from_slice(&want[at + from.len()..]);
    out
}
const HOST_ERANGE: &str = if cfg!(target_os = "linux") {
    GLIBC_ERANGE
} else {
    "Result too large"
};

#[test]
fn fixture_identity() {
    assert_eq!(GOLDEN.lines().count(), 15871);
    assert_eq!(fingerprint(GOLDEN), 0xa995cb835db5efb2);
}

#[test]
fn messages_match_python_error_and_calc_error() {
    let rows = section("M");
    assert_eq!(rows.len(), 6000);
    let (mut ok, mut refused, mut host_skipped) = (0, 0, 0);
    let mut codes = std::collections::BTreeSet::new();
    for r in &rows {
        assert_eq!(r.len(), 8);
        let text = cps(r[1]);
        let model = cps(r[3]);
        let model = (r[2] == "1").then_some(&model[..]);
        let c: Vec<_> = r[4].split(',').collect();
        let k: Vec<_> = r[5].split(',').collect();
        let b: Vec<_> = r[6].split(',').collect();
        let mut reply = Reply {
            code: num(c[0]),
            start: num(c[1]),
            end: num(c[2]),
            ..Reply::default()
        };
        reply.calc.code = num(k[0]);
        reply.calc.aux = num(k[1]);
        reply.calc.value = f(k[2]);
        reply.calc.start = num(k[3]);
        reply.calc.end = num(k[4]);
        reply.bearing.code = num(b[0]);
        reply.bearing.value = f(b[1]);
        reply.bearing.start = num(b[2]);
        reply.bearing.end = num(b[3]);
        // The ERANGE wording is the host C library's; this capture is glibc,
        // so off Linux the row expects the host's own wording instead.
        if !cfg!(target_os = "linux") && reply.code == 20 && reply.calc.code == 23 {
            host_skipped += 1;
        }
        codes.insert((reply.code, reply.calc.code, reply.bearing.code));
        let got = message(&text, model, &reply, None);
        if r[7] == "EXC:KeyError" {
            assert_eq!(got, Err(MessageError::UnknownCode), "row {r:?}");
            refused += 1;
        } else {
            let want = host_wording(cps(r[7].strip_prefix("OK:").unwrap()));
            assert_eq!(got, Ok(Some(want)), "row {r:?}");
            ok += 1;
        }
    }
    assert!(ok > 5500 && refused > 100, "{ok} {refused} {host_skipped}");
    // Every calculator code 1..=29 reached through coordinate code 20.
    for calc in 1..=29 {
        assert!(
            codes.iter().any(|&(c, k, _)| c == 20 && k == calc),
            "calc {calc}"
        );
    }
    for bearing in 1..=6 {
        assert!(
            codes.iter().any(|&(c, _, b)| c == 21 && b == bearing),
            "bearing {bearing}"
        );
    }
}

#[test]
fn byte_admitted_code_22_matches_python() {
    let rows = section("B");
    assert_eq!(rows.len(), 600);
    for r in rows {
        let kind = match r[2] {
            "1" => ByteLabel::Bytes,
            "2" => ByteLabel::ByteArray,
            other => panic!("kind {other}"),
        };
        let reply = Reply {
            code: 22,
            ..Reply::default()
        };
        let want = cps(r[3].strip_prefix("OK:").unwrap());
        assert_eq!(
            message(&cps(r[1]), None, &reply, Some(kind)),
            Ok(Some(want)),
            "{r:?}"
        );
    }
}

#[test]
fn format_g_matches_python_percent_g() {
    let rows = section("G");
    assert_eq!(rows.len(), 4000);
    for r in rows {
        let v = f(r[1]);
        assert_eq!(py_format_g(v), string(&cps(r[2])), "{v:e} bits {}", r[1]);
    }
}

#[test]
fn repr_str_matches_python_repr() {
    let rows = section("R");
    assert_eq!(rows.len(), 5271);
    let mut surrogates = 0;
    for r in rows {
        let text = cps(r[1]);
        surrogates += text
            .iter()
            .filter(|c| (0xd800..=0xdfff).contains(*c))
            .count();
        assert_eq!(py_repr_str(&text), string(&cps(r[2])), "{r:?}");
    }
    assert!(surrogates > 50, "{surrogates}");
}

/// Independent evidence: the original implementation's full error text for all 20402
/// parser rows, rendered here from the Rust parser's reply.
#[test]
fn original_coords_golden_error_text() {
    let golden = include_str!("fixtures/coords_golden.txt");
    let mut errors = 0;
    for row in golden.lines() {
        let r: Vec<_> = row.split('|').collect();
        let mode: u32 = num(r[2]);
        let text = cps(r[3]);
        let ms = r[5] == "1";
        let model = cps(r[6]);
        let want = cps(r[7]);
        let reply = parse(&text, &model, ms, mode);
        // This older capture did not record bytes vs bytearray; its text names it.
        let kind = if r[7].starts_with("62,79,74,65,61,72,72,61,79,28") {
            ByteLabel::ByteArray
        } else {
            ByteLabel::Bytes
        };
        let got = message(&text, ms.then_some(&model[..]), &reply, Some(kind)).unwrap();
        if want.is_empty() {
            assert_eq!(got, None, "case {}", r[0]);
        } else {
            errors += 1;
            assert_eq!(got, Some(want), "case {}", r[0]);
        }
    }
    assert_eq!(errors, 20402 - 6792 - 711 - 569 - 22 - 5);
}
