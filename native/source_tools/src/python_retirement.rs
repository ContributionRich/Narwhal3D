//! Python retirement ledger check.
//!
//! A Python implementation that has a shipped native replacement is a "twin" until the
//! native path is the only production route and its parity is proven with independent
//! expected values; then it is deleted and its ledger entry becomes `retired`. This check
//! keeps the declarative ledger (`python_retirement.json`) honest:
//!
//! * a `retired` symbol must no longer be defined in its Python file, except an
//!   `"inline": true` retirement, whose host functions remain (only a fallback body
//!   inside them was deleted) and must still be defined, with a `note` naming the body;
//! * a `twin` / `retire-ready` symbol must still exist (otherwise the entry is stale);
//! * every entry names a native replacement that exists and has test evidence on disk
//!   (only a `retired` entry for dead code may say `none: <why it was unreachable>`);
//!   `twin`/`retire-ready` entries name a tracking issue; `retire-ready`/`retired` entries
//!   name the mutants that were seen RED;
//! * every `narwhal3d/native_*.py` adapter whose source shows an established Python
//!   fallback pattern is covered by a non-retired ledger entry;
//! * a `host-removed` entry is a twin whose Python file was deleted together with the
//!   Blender host (the ledger's `host_removal` record): the file must be absent, the
//!   native replacement must exist, and it names a tracking issue. It does not claim
//!   mutants were seen RED (the twin was deleted with its host, not retired by a parity
//!   campaign), so it is reported separately from `retired`;
//! * an evidence test may be missing only when the ledger's `host_removal.removed_tests`
//!   names it (deleted with the Blender host at `host_removal.ref`), and every entry
//!   still keeps at least one evidence test that exists on disk or was so removed.
use regex::Regex;
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, path::Path};

pub const LEDGER: &str = include_str!("python_retirement.json");
pub const LEDGER_PATH: &str = "native/source_tools/src/python_retirement.json";
const STATUSES: [&str; 4] = ["twin", "retire-ready", "retired", "host-removed"];
/// `native_replacement` prefix for retired Python that no production path could
/// reach (dead code): nothing replaced it, and the text after it says why.
pub const DEAD_CODE: &str = "none:";

/// Established fallback patterns in `narwhal3d/native_*.py`, measured at 46296c44:
/// a broad `except` documented as handing the caller back to Python, and adapter
/// docstrings that return `None` so the caller runs its Python implementation.
/// Negative statements ("no Python fallback") do not match, and a bare `available()`
/// probe is not a fallback: several required adapters keep one only for diagnostics.
pub const FALLBACK_PATTERNS: [&str; 4] = [
    r"noqa: BLE001\s*--.*\b(?:fallback|fall back)\b",
    r"(?i)\bNone\b`{0,2}\s+(?:for|to|requests?)\b.{0,60}\b(?:fallback|fall back)\b",
    r"(?i)\bor (?:request )?(?:\w+ )?fallback\.",
    r"(?i)\bcaller runs (?:its|the) (?:complete|unchanged) Python",
];

/// Lines of `source` that show an established Python fallback pattern.
pub fn fallback_markers(source: &str) -> Vec<(usize, String)> {
    let patterns: Vec<Regex> = FALLBACK_PATTERNS
        .iter()
        .map(|p| Regex::new(p).expect("fallback pattern"))
        .collect();
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| patterns.iter().any(|p| p.is_match(line)))
        .map(|(i, line)| (i + 1, line.trim().to_string()))
        .collect()
}

/// True when `symbol` (`name` or `Class.method`) is defined in `source`. Module-level
/// assignments count, so parity tables and platform constants can be ledgered too.
pub fn defines(source: &str, symbol: &str) -> bool {
    let def = |name: &str, indent: &str| {
        Regex::new(&format!(
            r"(?m)^{indent}(?:async[ \t]+)?def[ \t]+{n}\b|^{indent}class[ \t]+{n}\b",
            n = regex::escape(name)
        ))
        .expect("definition pattern")
    };
    if let Some((class, method)) = symbol.split_once('.') {
        let head = def(class, "");
        let method_re = def(method, r"[ \t]+");
        return head.find_iter(source).any(|found| {
            let body: String = source[found.end()..]
                .lines()
                .skip(1)
                .take_while(|l| l.is_empty() || l.starts_with([' ', '\t']) || l.starts_with('#'))
                .collect::<Vec<_>>()
                .join("\n");
            method_re.is_match(&body)
        });
    }
    let assign = Regex::new(&format!(
        r"(?m)^{}[ \t]*(?::[^=\n]*)?=",
        regex::escape(symbol)
    ))
    .expect("assignment pattern");
    def(symbol, "").is_match(source) || assign.is_match(source)
}

fn strings<'a>(entry: &'a Value, key: &str) -> Vec<&'a str> {
    entry[key]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// Every problem with `ledger` against a tree. `read` returns a repository file's text,
/// `adapters` lists the repository's `narwhal3d/native_*.py` paths.
pub fn evaluate(
    ledger: &Value,
    read: &dyn Fn(&str) -> Option<String>,
    adapters: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let Some(entries) = ledger["entries"].as_array() else {
        return vec!["ledger has no `entries` array".into()];
    };
    if ledger["schema"] != json!(1) {
        out.push("ledger `schema` must be 1".into());
    }
    let exists = |p: &str| read(p).is_some();
    let removal = &ledger["host_removal"];
    let removed_tests: BTreeSet<&str> = strings(removal, "removed_tests").into_iter().collect();
    if !removal.is_null()
        && (removal["ref"].as_str().unwrap_or("").is_empty() || removed_tests.is_empty())
    {
        out.push("`host_removal` must name its `ref` and its `removed_tests`".into());
    }
    for test in &removed_tests {
        if exists(test) {
            out.push(format!(
                "host_removal: removed test `{test}` still exists; it was not removed"
            ));
        }
    }
    let mut ids = BTreeSet::new();
    let mut covered = BTreeSet::new();
    for (index, entry) in entries.iter().enumerate() {
        let id = entry["id"].as_str().unwrap_or("").to_string();
        let tag = format!("ledger entry {index} `{id}`");
        if id.is_empty() || !ids.insert(id.clone()) {
            out.push(format!("{tag}: `id` must be non-empty and unique"));
        }
        let status = entry["status"].as_str().unwrap_or("");
        if !STATUSES.contains(&status) {
            out.push(format!(
                "{tag}: status `{status}` is not one of {STATUSES:?}"
            ));
            continue;
        }
        let file = entry["python_file"].as_str().unwrap_or("");
        let supported_root = ["narwhal3d/", "scripts/", "spike/"]
            .iter()
            .any(|prefix| file.starts_with(prefix));
        if !supported_root
            || !file.ends_with(".py")
            || file.split('/').any(|part| matches!(part, "" | "." | ".."))
            || file.contains('\\')
        {
            out.push(format!(
                "{tag}: `python_file` must be a repository-relative Python path under narwhal3d/, scripts/ or spike/"
            ));
        }
        let symbols = strings(entry, "symbols");
        if symbols.is_empty() {
            out.push(format!("{tag}: names no Python symbols"));
        }
        let native = entry["native_replacement"].as_str().unwrap_or("");
        let native_path = native.split_whitespace().next().unwrap_or("");
        if native_path == DEAD_CODE && status != "retired" {
            out.push(format!(
                "{tag}: only a `retired` entry may name no native replacement (`{DEAD_CODE}`)"
            ));
        } else if native_path == DEAD_CODE && native.trim().len() <= DEAD_CODE.len() {
            out.push(format!(
                "{tag}: `{DEAD_CODE}` must say why the code was dead"
            ));
        } else if native_path != DEAD_CODE && (native_path.is_empty() || !exists(native_path)) {
            out.push(format!(
                "{tag}: native replacement `{native_path}` does not exist"
            ));
        }
        let tests = strings(&entry["evidence"], "tests");
        let mutants = strings(&entry["evidence"], "mutants");
        if tests.is_empty() {
            out.push(format!(
                "{tag}: no parity evidence (evidence.tests is empty)"
            ));
        }
        for test in &tests {
            let path = test.split("::").next().unwrap_or("");
            if !exists(path) && !removed_tests.contains(path) {
                out.push(format!("{tag}: evidence test `{path}` does not exist"));
            }
        }
        if status == "host-removed" {
            if removal.is_null() {
                out.push(format!(
                    "{tag}: `host-removed` needs the ledger's `host_removal` record"
                ));
            }
            if native_path == DEAD_CODE {
                out.push(format!(
                    "{tag}: a `host-removed` twin must name its shipped native replacement"
                ));
            }
            if exists(file) {
                out.push(format!(
                    "{tag}: `host-removed` python_file {file} still exists"
                ));
            }
            if entry["issue"].as_u64().unwrap_or(0) == 0 {
                out.push(format!("{tag}: `{status}` entry has no tracking issue"));
            }
            continue;
        }
        if status != "twin" && mutants.is_empty() {
            out.push(format!(
                "{tag}: `{status}` requires evidence.mutants seen RED"
            ));
        }
        if status != "retired" && entry["issue"].as_u64().unwrap_or(0) == 0 {
            out.push(format!("{tag}: `{status}` entry has no tracking issue"));
        }
        let source = read(file);
        let inline = entry["inline"] == json!(true);
        if status == "retired" && inline {
            // An inline retirement deleted a fallback BODY inside host functions that
            // remain; the functions must still exist or the entry is stale.
            match &source {
                None => out.push(format!("{tag}: python_file {file} does not exist")),
                Some(text) => {
                    for symbol in &symbols {
                        if !defines(text, symbol) {
                            out.push(format!(
                                "{tag}: inline-retired host `{symbol}` is not defined in {file}"
                            ));
                        }
                    }
                }
            }
            if entry["note"].as_str().unwrap_or("").is_empty() {
                out.push(format!(
                    "{tag}: inline retirement needs a `note` naming what was deleted"
                ));
            }
            continue;
        }
        if status == "retired" {
            if let Some(text) = &source {
                for symbol in &symbols {
                    if defines(text, symbol) {
                        out.push(format!(
                            "{tag}: retired symbol `{symbol}` is still defined in {file}"
                        ));
                    }
                }
            }
            continue;
        }
        match &source {
            None => out.push(format!("{tag}: python_file {file} does not exist")),
            Some(text) => {
                for symbol in &symbols {
                    if !defines(text, symbol) {
                        out.push(format!(
                            "{tag}: `{symbol}` is not defined in {file}; mark it retired or fix the entry"
                        ));
                    }
                }
            }
        }
        if let Some(adapter) = entry["native_adapter"].as_str() {
            if !exists(adapter) {
                out.push(format!("{tag}: native adapter {adapter} does not exist"));
            }
            covered.insert(adapter.to_string());
        }
    }
    if let Some(tooling) = ledger.get("tooling_entries") {
        if let Some(entries) = tooling.as_array() {
            for entry in entries {
                let id = entry["id"].as_str().unwrap_or("");
                let file = entry["python_file"].as_str().unwrap_or("");
                let tag = format!("tooling retirement `{id}`");
                if id.is_empty() || !ids.insert(id.to_string()) {
                    out.push(format!("{tag}: id must be non-empty and unique"));
                }
                let safe_path = !file.contains(char::from(92))
                    && file
                        .split('/')
                        .all(|part| !part.is_empty() && part != "." && part != "..")
                    && ["scripts/", "spike/", "native/"]
                        .iter()
                        .any(|prefix| file.starts_with(prefix))
                    && file.ends_with(".py");
                if !safe_path
                    || entry["status"] != "retired"
                    || entry["bytes"].as_u64().unwrap_or(0) == 0
                {
                    out.push(format!("{tag}: requires a safe tooling .py path, retired status and measured bytes"));
                }
                if read(file).is_some() {
                    out.push(format!(
                        "{tag}: retired tooling file {file} was reintroduced"
                    ));
                }
                let native = entry["native_replacement"].as_str().unwrap_or("");
                if !exists(native.split_whitespace().next().unwrap_or("")) {
                    out.push(format!("{tag}: native replacement does not exist"));
                }
                let tests = strings(&entry["evidence"], "tests");
                if tests.is_empty()
                    || tests.iter().any(|test| {
                        let path = test.split("::").next().unwrap_or("");
                        !exists(path) && !removed_tests.contains(path)
                    })
                {
                    out.push(format!("{tag}: requires existing parity tests"));
                }
                if strings(&entry["evidence"], "mutants").is_empty() {
                    out.push(format!("{tag}: requires observed RED mutants"));
                }
            }
        } else {
            out.push("tooling_entries must be an array".into());
        }
    }
    for adapter in adapters {
        let Some(text) = read(adapter) else { continue };
        let markers = fallback_markers(&text);
        if let Some((line, marker)) = markers.first() {
            if !covered.contains(adapter) {
                out.push(format!(
                    "{adapter}:{line} keeps a Python fallback ({marker:?}, {} marker(s)) without a non-retired ledger entry naming it as native_adapter",
                    markers.len()
                ));
            }
        }
    }
    out
}

/// The repository's `narwhal3d/native_*.py` adapter paths.
pub fn adapter_paths(root: &Path) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let dir = root.join("narwhal3d");
    if !dir.is_dir() {
        // The Blender host and its adapters are gone: nothing can keep a fallback.
        return Ok(out);
    }
    for item in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let name = item.map_err(|e| e.to_string())?.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("native_") && name.ends_with(".py") {
            out.push(format!("narwhal3d/{name}"));
        }
    }
    out.sort();
    Ok(out)
}

/// A repository path's text; directories and binary files exist with empty text.
pub fn read_tree(root: &Path, relative: &str) -> Option<String> {
    let path = root.join(relative);
    if path.is_dir() {
        return Some(String::new());
    }
    path.is_file()
        .then(|| fs::read_to_string(&path).unwrap_or_default())
}

pub fn parse_ledger(text: &str) -> Result<Value, String> {
    crate::strict_json::parse(text.as_bytes()).map_err(|e| format!("{LEDGER_PATH}: {e}"))
}

/// Summary counts per status, used by the report.
pub fn summary(ledger: &Value) -> Value {
    let mut counts = serde_json::Map::new();
    for status in STATUSES {
        let chosen: Vec<&Value> = ledger["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["status"] == status)
            .collect();
        let bytes: u64 = chosen.iter().filter_map(|e| e["bytes"].as_u64()).sum();
        counts.insert(status.into(), json!({"entries":chosen.len(),"bytes":bytes}));
    }
    Value::Object(counts)
}

/// Check the committed ledger against the tree at `root`.
pub fn check(root: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(root.join(LEDGER_PATH)).map_err(|e| e.to_string())?;
    let ledger = parse_ledger(&text)?;
    let problems = evaluate(&ledger, &|p| read_tree(root, p), &adapter_paths(root)?);
    Ok(json!({"ok":problems.is_empty(),"problems":problems,"summary":summary(&ledger)}))
}
