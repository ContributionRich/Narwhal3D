//! The determinism lint every native crate runs as a test.
//!
//! The standard `f64::sin`, `powf`, `hypot`, ... call the platform C library,
//! whose last-bit rounding differs between platforms; one direct call is enough
//! to make saved or golden-tested output platform dependent again. A crate's
//! `tests/detmath_lint.rs` calls [`assert_crate_clean`].

use std::path::Path;

const FORBIDDEN: &[&str] = &[
    "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "asinh", "acosh",
    "atanh", "exp", "exp2", "exp_m1", "ln", "ln_1p", "log", "log2", "log10", "powf", "powi",
    "hypot", "cbrt", "sin_cos", "mul_add",
];

/// Names too common as ordinary methods (`self.log(..)`) to forbid as `.name(`;
/// still forbidden as `f64::name(`.
const PATH_ONLY: &[&str] = &["log"];

/// C library names that must not be declared for FFI either.
const C_NAMES: &[&str] = &[
    "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "asinh", "acosh",
    "atanh", "exp", "exp2", "expm1", "log", "log2", "log10", "log1p", "pow", "hypot", "cbrt",
    "fma", "sincos",
];

/// Offending `(line number, call)` pairs in one source text.
pub fn offences(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (no, line) in text.lines().enumerate() {
        let code = match line.find("//") {
            Some(i) => &line[..i],
            None => line,
        };
        let bytes = code.as_bytes();
        for name in C_NAMES {
            let needle = format!("fn {name}(");
            if let Some(at) = code.find(&needle) {
                // A C declaration takes a double; `fn log(&mut self, ..)` is not one.
                let takes_float = code.contains("f64") || code.contains("c_double");
                let boundary =
                    at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
                if boundary && takes_float {
                    out.push((no + 1, needle));
                }
            }
        }
        for name in FORBIDDEN {
            for (prefix, kind) in [(".", "method"), ("f64::", "path"), ("f32::", "path")] {
                if kind == "method" && PATH_ONLY.contains(name) {
                    continue;
                }
                let needle = format!("{prefix}{name}(");
                let mut from = 0;
                while let Some(i) = code[from..].find(&needle) {
                    let at = from + i;
                    // `f64::` must not be the tail of a longer path segment.
                    let clean = kind == "method"
                        || at == 0
                        || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
                    if clean {
                        out.push((no + 1, needle.clone()));
                    }
                    from = at + needle.len();
                }
            }
        }
    }
    out
}

fn scan(dir: &Path, skip: &[&str], found: &mut Vec<String>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            scan(&path, skip, found);
        } else if path.extension().is_some_and(|e| e == "rs")
            && !skip.iter().any(|s| path.ends_with(s))
        {
            let text = std::fs::read_to_string(&path).unwrap();
            for (line, call) in offences(&text) {
                found.push(format!("{}:{line}: {call}", path.display()));
            }
        }
    }
}

/// Every offence under `root/src` and `root/tests`, skipping files whose path
/// ends with one of `skip` (relative, e.g. `"tests/detmath_lint.rs"`).
pub fn violations(root: &Path, skip: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for dir in ["src", "tests"] {
        let dir = root.join(dir);
        if dir.is_dir() {
            scan(&dir, skip, &mut found);
        }
    }
    found
}

/// Panics listing every direct platform-math call in the crate at `root`.
pub fn assert_crate_clean(root: &Path, skip: &[&str]) {
    let found = violations(root, skip);
    assert!(
        found.is_empty(),
        "use narwhal_detmath::DetMath (`.dsin()` ...) instead of platform math:\n{}",
        found.join("\n")
    );
}

#[cfg(test)]
mod tests {
    use super::offences;

    #[test]
    fn the_scanner_sees_what_it_must_forbid() {
        assert_eq!(offences("let y = x.sin();").len(), 1);
        assert_eq!(offences("let y = f64::hypot(a, b);").len(), 1);
        assert_eq!(offences("let y = (a * b).powf(2.0) + c.atan2(d);").len(), 2);
        assert!(offences("let y = x.dsin(); // x.sin() in a comment").is_empty());
        assert!(offences("let y = x.sqrt().abs().floor();").is_empty());
        assert!(offences("let y = my_f64::sin(x);").is_empty());
        assert_eq!(offences("    fn pow(x: f64, y: f64) -> f64;").len(), 1);
        assert!(offences("fn my_pow(x: f64) -> f64 {").is_empty());
        assert!(offences("fn log(&mut self, line: &str) { self.log(line) }").is_empty());
        assert_eq!(offences("let y = f64::log(x, 2.0);").len(), 1);
    }
}
