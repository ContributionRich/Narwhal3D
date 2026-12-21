//! Conservative lexical inventory: strings/fixtures count too, so embedded host code cannot hide.
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Site {
    pub file: String,
    pub symbol: String,
    pub occurrence: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Baseline {
    pub version: u32,
    pub count: usize,
    pub sites: Vec<Site>,
}
#[derive(Debug, Clone)]
pub struct Row {
    pub site: Site,
    pub line: usize,
    pub kind: &'static str,
    pub issue: Option<u32>,
}
fn kind(symbol: &str, file: &str) -> &'static str {
    if symbol.contains("draw")
        || symbol.starts_with("gpu")
        || symbol.starts_with("blf")
        || symbol.starts_with("bgl")
    {
        "draw"
    } else if symbol.contains("event")
        || symbol.contains("modal")
        || symbol.contains("keymap")
        || symbol.starts_with("WM_")
    {
        "event"
    } else if symbol.contains("data")
        || symbol.contains("object")
        || symbol.contains("mesh")
        || symbol.starts_with("bmesh")
        || symbol.starts_with("BKE_")
        || symbol.starts_with("DEG_")
    {
        "document"
    } else if file.starts_with("launch/")
        || file.contains("startup")
        || symbol.contains("register")
        || symbol.contains("app.")
    {
        "startup"
    } else {
        "UI"
    }
}
fn issue(file: &str) -> Option<u32> {
    if file.contains("cad_boundary_wires") {
        Some(1253)
    } else if file.contains("app_drawn") {
        Some(1254)
    } else if file.contains("document_observer") {
        Some(1255)
    } else if file.contains("document_mirror") {
        Some(1256)
    } else {
        None
    }
}
pub fn scan_text(file: &str, text: &str) -> Vec<Row> {
    Scanner::new().text(file, text)
}
struct Scanner {
    roots: Regex,
    aliases: Regex,
}
impl Scanner {
    fn new() -> Self {
        let roots = Regex::new(r"\b(?:bpy_extras|bpy|bmesh|mathutils|bgl|blf|gpu_extras|gpu)(?:\s*\.\s*[A-Za-z_][A-Za-z_0-9]*)*\b|\b(?:BKE_|BLI_|BLO_|DEG_|DNA_|ED_|GPU_|RNA_|WM_)[A-Za-z_0-9]+\b").unwrap();
        let aliases = Regex::new(r"\bimport\s+(bpy_extras|bpy|bmesh|mathutils|bgl|blf|gpu_extras|gpu)\s+as\s+([A-Za-z_][A-Za-z_0-9]*)").unwrap();
        Self { roots, aliases }
    }
    fn text(&self, file: &str, text: &str) -> Vec<Row> {
        let mut found: Vec<(usize, String)> = self
            .roots
            .find_iter(text)
            .map(|m| (m.start(), m.as_str().split_whitespace().collect()))
            .collect();
        for capture in self.aliases.captures_iter(text) {
            let alias = Regex::new(&format!(
                r"\b{}(?:\s*\.\s*[A-Za-z_][A-Za-z_0-9]*)+\b",
                regex::escape(&capture[2])
            ))
            .unwrap();
            for m in alias.find_iter(text) {
                let canonical = m
                    .as_str()
                    .replacen(&capture[2], &capture[1], 1)
                    .split_whitespace()
                    .collect();
                found.push((m.start(), canonical));
            }
        }
        found.sort();
        found.dedup();
        let mut occurrences = BTreeMap::new();
        let mut cursor = 0;
        let mut line = 1;
        found
            .into_iter()
            .map(|(offset, symbol)| {
                line += text[cursor..offset].bytes().filter(|b| *b == b'\n').count();
                cursor = offset;
                let occurrence = occurrences.entry(symbol.clone()).or_insert(0);
                *occurrence += 1;
                Row {
                    line,
                    kind: kind(&symbol, file),
                    issue: issue(file),
                    site: Site {
                        file: file.into(),
                        symbol,
                        occurrence: *occurrence,
                    },
                }
            })
            .collect()
    }
}
fn source(file: &str) -> bool {
    [
        ".py", ".pyi", ".rs", ".c", ".cc", ".cpp", ".h", ".hh", ".hpp", ".patch", ".sh", ".ps1",
    ]
    .iter()
    .any(|ext| file.ends_with(ext))
}
pub fn scan(root: &Path) -> Result<Vec<Row>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--cached"])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("git ls-files failed".into());
    }
    let mut rows = Vec::new();
    let scanner = Scanner::new();
    for name in output.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let name = std::str::from_utf8(name).map_err(|e| e.to_string())?;
        if !source(name) {
            continue;
        }
        let path = root.join(name);
        // Deleted tracked paths are genuine retirements; other IO errors fail closed.
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{name}: {e}")),
        };
        let text =
            std::str::from_utf8(&bytes).map_err(|e| format!("{name}: source is not UTF-8: {e}"))?;
        rows.extend(scanner.text(name, text));
    }
    rows.sort_by(|a, b| a.site.cmp(&b.site));
    Ok(rows)
}
pub fn check(rows: &[Row], baseline: &Baseline) -> Result<(), String> {
    let allowed: BTreeSet<_> = baseline.sites.iter().cloned().collect();
    if baseline.version != 1
        || baseline.count != baseline.sites.len()
        || allowed.len() != baseline.count
    {
        return Err("invalid inventory baseline".into());
    }
    let new: Vec<_> = rows.iter().filter(|r| !allowed.contains(&r.site)).collect();
    if rows.len() > baseline.count || !new.is_empty() {
        return Err(format!("Blender dependencies increased or new sites introduced: {} > budget {}; new sites:\n{}", rows.len(), baseline.count,
            new.iter().map(|r| format!("{}:{} {} #{}", r.site.file, r.line, r.site.symbol, r.site.occurrence)).collect::<Vec<_>>().join("\n")));
    }
    Ok(())
}
pub fn check_snapshot(rows: &[Row], baseline: &Baseline) -> Result<(), String> {
    check(rows, baseline)?;
    if rows.len() != baseline.count {
        return Err("retirement detected: refresh the baseline to lower its budget".into());
    }
    Ok(())
}
pub fn check_base(
    root: &Path,
    rows: &[Row],
    baseline: &Baseline,
    revision: &str,
) -> Result<(), String> {
    check_snapshot(rows, baseline)?;
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("show")
        .arg(format!(
            "{}:native/source_tools/fixtures/blender_inventory.json",
            revision
        ))
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("cannot read base inventory (bootstrap requires review)".into());
    }
    let old: Baseline = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    check(rows, &old)?;
    Ok(())
}
pub fn cli(args: &[String]) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let baseline_path = root.join("native/source_tools/fixtures/blender_inventory.json");
    let rows = scan(&root)?;
    match args.first().map(String::as_str) {
        Some("refresh") if args.len() == 1 => {
            let baseline = Baseline {
                version: 1,
                count: rows.len(),
                sites: rows.iter().map(|r| r.site.clone()).collect(),
            };
            fs::write(
                baseline_path,
                serde_json::to_string_pretty(&baseline).unwrap() + "\n",
            )
            .map_err(|e| e.to_string())?;
        }
        Some("check") | Some("table") => {
            if args[0] == "check" {
                let baseline: Baseline =
                    serde_json::from_slice(&fs::read(&baseline_path).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                check_snapshot(&rows, &baseline)?;
                if args.len() == 3 && args[1] == "--base" {
                    check_base(&root, &rows, &baseline, &args[2])?;
                } else if args.len() != 1 {
                    return Err("usage: blender-inventory check [--base REV]".into());
                }
            } else if args.len() != 1 {
                return Err("usage: blender-inventory table".into());
            }
            println!("file:line\tsymbol\tkind\treplacement issue");
            for row in &rows {
                println!(
                    "{}:{}\t{}\t{}\t{}",
                    row.site.file,
                    row.line,
                    row.site.symbol,
                    row.kind,
                    row.issue
                        .map(|i| format!("#{i}"))
                        .unwrap_or_else(|| "unassigned".into())
                );
            }
            println!("TOTAL\t{}", rows.len());
        }
        _ => return Err("usage: blender-inventory table|check [--base REV]|refresh".into()),
    }
    Ok(())
}
