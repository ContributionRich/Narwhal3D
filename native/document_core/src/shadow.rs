// SPDX-License-Identifier: GPL-3.0-or-later

//! Native save shadow (plan stage S2) and native writer (stage S4) evidence.
//!
//! Every save the application makes may also be written by the native document writer in a
//! separate process and compared with the saved file, record for record. This module owns
//! the parts of that evidence that are not openNURBS:
//!
//! * `diff`: the exact differences between the two canonical `NWMRC01` record streams (the
//!   format of `native/document_mirror`), named by table, record id and field;
//! * `summary`: what the local ledger holds (saves compared, equal, mismatched with
//!   reasons, refused, failed, timed out, not compared);
//! * `evaluate`: the stage-S4 flip criteria, applied to that ledger.
//!
//! Privacy: a diff names record kinds, component table names, record UUIDs, field names and
//! SHA-256 digests only. Names, user text, paths and geometry never enter it. The ledger and
//! the diagnostics stay in the local data directory; nothing here sends anything anywhere.

use crate::sha256::{digest, hex};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

pub const RECORD_MAGIC: &[u8; 8] = b"NWMRC01\0";
pub const LEDGER_MAGIC: &str = "NWSH1";
pub const LEDGER: &str = "ledger.tsv";
pub const LEDGER_ROTATED: &str = "ledger.1.tsv";
/// Differences listed by name in one compact ledger summary; the diagnostic file lists more.
pub const SUMMARY_DIFFERENCES: usize = 20;
/// Differences listed in one diff report.
pub const MAX_DIFFERENCES: usize = 500;

const MAX_RECORDS: u32 = 200_000;
const MAX_FIELD: usize = 16 * 1024 * 1024;
const MAX_STREAM: usize = 512 * 1024 * 1024;
const MAX_LEDGER: u64 = 64 * 1024 * 1024;
const ID_LEN: usize = 36;

const KIND_LAYER: u8 = 1;
const KIND_OBJECT: u8 = 2;
const KIND_DOCUMENT: u8 = 3;
const KIND_DIMSTYLE: u8 = 4;
const KIND_PLUGIN: u8 = 5;
const KIND_COMPONENT: u8 = 6;
const TAG_ID: u8 = 1;
const TAG_TABLE: u8 = 14;

/// The stage-S4 flip criteria (OURS; `docs/NATIVE_DOCUMENT_RUNTIME_PLAN.md`).
pub const MIN_COMPARED_SAVES: usize = 50;
pub const MIN_DISTINCT_DAYS: usize = 7;
pub const MAX_JOB_SECONDS: f64 = 60.0;

fn kind_name(kind: u8) -> &'static str {
    match kind {
        KIND_LAYER => "layer",
        KIND_OBJECT => "object",
        KIND_DOCUMENT => "document",
        KIND_DIMSTYLE => "dimstyle",
        KIND_PLUGIN => "plugin data",
        _ => "component",
    }
}

/// The same names `native/document_mirror` uses in its own reports.
fn field_name(kind: u8, tag: u8) -> &'static str {
    match (kind, tag) {
        (_, 1) => "id",
        (_, 2) => "name",
        (KIND_LAYER | KIND_DIMSTYLE | KIND_COMPONENT, 3) => "index",
        (KIND_DIMSTYLE | KIND_COMPONENT, 10) => "archive",
        (_, 14) => "table",
        (_, 3) => "layer_index",
        (_, 4) => "layer_id",
        (_, 5) => "user_strings",
        (_, 6) => "geometry_class",
        (_, 7) => "geometry",
        (_, 8) => "attributes",
        (_, 9) => "parent",
        (_, 10) => "layer_archive",
        (_, 11) => "settings",
        (_, 12) => "properties",
        (_, 13) => "data",
        (_, 15) => "rdk_document_xml",
        _ => "unknown",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub kind: u8,
    pub id: String,
    /// The component table name (`RenderMaterial`, `Group`, ...); a type name, not content.
    pub table: Option<String>,
    pub fields: Vec<(u8, [u8; 32])>,
    pub digest: [u8; 32],
}

impl Record {
    /// Where the record lives: its kind, or the component table it belongs to.
    pub fn table_name(&self) -> String {
        match &self.table {
            Some(table) => table.clone(),
            None => kind_name(self.kind).to_string(),
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.data.len())
            .ok_or("truncated record stream")?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

fn valid_id(id: &[u8]) -> bool {
    id.len() == ID_LEN
        && id.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn valid_table(name: &[u8]) -> bool {
    !name.is_empty() && name.len() <= 64 && name.iter().all(u8::is_ascii_alphanumeric)
}

/// Parse a complete canonical record stream. The record digest is the mirror's own
/// (`NWMDG01`), so a digest here equals the one `native/document_mirror` reports.
pub fn parse(data: &[u8]) -> Result<Vec<Record>, String> {
    if data.len() > MAX_STREAM {
        return Err("record stream limit".into());
    }
    let mut reader = Reader { data, at: 0 };
    if reader.take(8)? != RECORD_MAGIC {
        return Err("not an NWMRC01 record stream".into());
    }
    let count = reader.u32()?;
    if count > MAX_RECORDS {
        return Err("record count limit".into());
    }
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kind = reader.u8()?;
        if !(KIND_LAYER..=KIND_COMPONENT).contains(&kind) {
            return Err(format!("unknown record kind {kind}"));
        }
        let field_count = reader.u8()?;
        let mut fields = Vec::with_capacity(usize::from(field_count));
        let mut id = (kind == KIND_DOCUMENT).then(|| "document".to_string());
        let mut table = None;
        for _ in 0..field_count {
            let tag = reader.u8()?;
            let len = reader.u32()? as usize;
            if len > MAX_FIELD {
                return Err("record field limit".into());
            }
            let bytes = reader.take(len)?;
            if tag == TAG_ID {
                if !valid_id(bytes) {
                    return Err("invalid record id".into());
                }
                id = Some(String::from_utf8_lossy(bytes).into_owned());
            }
            if tag == TAG_TABLE && kind == KIND_COMPONENT {
                if !valid_table(bytes) {
                    return Err("invalid component table name".into());
                }
                table = Some(String::from_utf8_lossy(bytes).into_owned());
            }
            fields.push((tag, digest(bytes)));
        }
        let id = id.ok_or_else(|| format!("{} record without an id", kind_name(kind)))?;
        let mut bytes = Vec::with_capacity(9 + fields.len() * 33);
        bytes.extend_from_slice(b"NWMDG01\0");
        bytes.push(kind);
        for (tag, field) in &fields {
            bytes.push(*tag);
            bytes.extend_from_slice(field);
        }
        out.push(Record {
            kind,
            id,
            table,
            fields,
            digest: digest(&bytes),
        });
    }
    if reader.at != data.len() {
        return Err("trailing bytes after record stream".into());
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub table: String,
    pub kind: &'static str,
    pub id: String,
    /// The differing fields by name; `["missing"]` when one side has no such record.
    pub fields: Vec<&'static str>,
    pub native: Option<String>,
    pub rhino3dm: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    pub native_records: usize,
    pub rhino3dm_records: usize,
    pub differences: Vec<Difference>,
    pub differences_total: usize,
    /// Same records, different order within a table: `"<table> order differs at position N"`.
    pub order: Vec<String>,
}

impl Diff {
    pub fn equal(&self) -> bool {
        self.differences_total == 0 && self.order.is_empty()
    }

    /// One short line: `object <id> geometry,attributes; RenderMaterial <id> missing in native`.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        for difference in self.differences.iter().take(SUMMARY_DIFFERENCES) {
            if !out.is_empty() {
                out.push_str("; ");
            }
            let what = match (&difference.native, &difference.rhino3dm) {
                (None, _) => "missing in native".to_string(),
                (_, None) => "only in native".to_string(),
                _ => difference.fields.join(","),
            };
            let _ = write!(out, "{} {} {what}", difference.table, difference.id);
        }
        if self.differences_total > SUMMARY_DIFFERENCES {
            let _ = write!(
                out,
                "; +{} more",
                self.differences_total - SUMMARY_DIFFERENCES
            );
        }
        for order in &self.order {
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str(order);
        }
        out
    }

    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        let _ = write!(
            out,
            "\"records\":{{\"native\":{},\"rhino3dm\":{}}},\"differences_total\":{},\"equal\":{},",
            self.native_records,
            self.rhino3dm_records,
            self.differences_total,
            self.equal()
        );
        out.push_str("\"differences\":[");
        for (n, d) in self.differences.iter().enumerate() {
            if n > 0 {
                out.push(',');
            }
            let fields = d
                .fields
                .iter()
                .map(|f| json_string(f))
                .collect::<Vec<_>>()
                .join(",");
            let side =
                |v: &Option<String>| v.as_ref().map_or("null".to_string(), |s| json_string(s));
            let _ = write!(
                out,
                "{{\"table\":{},\"kind\":{},\"id\":{},\"fields\":[{fields}],\"native\":{},\"rhino3dm\":{}}}",
                json_string(&d.table),
                json_string(d.kind),
                json_string(&d.id),
                side(&d.native),
                side(&d.rhino3dm)
            );
        }
        out.push_str("],\"order\":[");
        out.push_str(
            &self
                .order
                .iter()
                .map(|o| json_string(o))
                .collect::<Vec<_>>()
                .join(","),
        );
        let _ = write!(out, "],\"summary\":{}}}", json_string(&self.summary()));
        out
    }
}

pub fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

type Key = (u8, String, usize);

fn keyed(records: &[Record]) -> BTreeMap<Key, &Record> {
    let mut seen: BTreeMap<(u8, &str), usize> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for record in records {
        let n = seen.entry((record.kind, record.id.as_str())).or_insert(0);
        *n += 1;
        out.insert((record.kind, record.id.clone(), *n), record);
    }
    out
}

/// Every record that differs between the native file and the saved file, by table, id and
/// field; then, for tables whose records are equal as a set, any difference of order.
pub fn diff(native: &[u8], rhino3dm: &[u8]) -> Result<Diff, String> {
    let a = parse(native).map_err(|e| format!("native: {e}"))?;
    let b = parse(rhino3dm).map_err(|e| format!("rhino3dm: {e}"))?;
    let (ka, kb) = (keyed(&a), keyed(&b));
    let keys: BTreeSet<&Key> = ka.keys().chain(kb.keys()).collect();
    let mut differences = Vec::new();
    let mut total = 0;
    for key in keys {
        let (x, y) = (ka.get(key), kb.get(key));
        let fields = match (x, y) {
            (Some(x), Some(y)) if x.digest == y.digest => continue,
            (Some(x), Some(y)) => {
                let mut names: Vec<&'static str> = Vec::new();
                let tags: BTreeSet<u8> =
                    x.fields.iter().chain(&y.fields).map(|(t, _)| *t).collect();
                for tag in tags {
                    let fx = x.fields.iter().find(|(t, _)| *t == tag);
                    let fy = y.fields.iter().find(|(t, _)| *t == tag);
                    if fx != fy {
                        names.push(field_name(key.0, tag));
                    }
                }
                if names.is_empty() {
                    names.push("field order");
                }
                names
            }
            _ => vec!["missing"],
        };
        total += 1;
        if differences.len() < MAX_DIFFERENCES {
            let record = x.or(y).expect("a key comes from one side");
            differences.push(Difference {
                table: record.table_name(),
                kind: kind_name(key.0),
                id: key.1.clone(),
                fields,
                native: x.map(|r| hex(&r.digest)),
                rhino3dm: y.map(|r| hex(&r.digest)),
            });
        }
    }
    let mut order = Vec::new();
    if total == 0 {
        let mut tables: BTreeMap<String, (Vec<&str>, Vec<&str>)> = BTreeMap::new();
        for r in &a {
            tables.entry(r.table_name()).or_default().0.push(&r.id);
        }
        for r in &b {
            tables.entry(r.table_name()).or_default().1.push(&r.id);
        }
        for (table, (x, y)) in tables {
            if let Some(position) = x.iter().zip(&y).position(|(p, q)| p != q) {
                order.push(format!("{table} order differs at position {position}"));
            }
        }
    }
    Ok(Diff {
        native_records: a.len(),
        rhino3dm_records: b.len(),
        differences,
        differences_total: total,
        order,
    })
}

// ------------------------------------------------------------------------------ ledger

/// One ledger line, written by the application after each shadow or native-writer job.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub time: String,
    pub mode: String,
    pub outcome: String,
    pub stage: String,
    pub interactive: bool,
    pub library: String,
    pub differences: Option<usize>,
    pub seconds: Option<f64>,
    pub detail: String,
    pub reason: String,
    pub summary: String,
}

impl Entry {
    /// A save the native writer was actually compared on (anything else is not evidence).
    pub fn compared(&self) -> bool {
        matches!(
            self.outcome.as_str(),
            "matched" | "mismatch" | "refused" | "failed" | "timed_out" | "written"
        )
    }

    pub fn day(&self) -> &str {
        self.time.get(..10).unwrap_or("")
    }
}

const OUTCOMES: [&str; 9] = [
    "matched",
    "written",
    "mismatch",
    "refused",
    "failed",
    "timed_out",
    "superseded",
    "unavailable",
    "skipped_version",
];

/// Parse a ledger line; `None` for anything malformed (counted, never trusted).
pub fn parse_entry(line: &str) -> Option<Entry> {
    let cols: Vec<&str> = line.split('\t').collect();
    if cols.len() != 14 || cols[0] != LEDGER_MAGIC {
        return None;
    }
    let time = cols[1];
    if time.len() != 20 || !time.ends_with('Z') || time.as_bytes()[10] != b'T' {
        return None;
    }
    if !matches!(cols[2], "shadow" | "write") || !OUTCOMES.contains(&cols[3]) {
        return None;
    }
    let interactive = match cols[5] {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    let number = |text: &str| {
        if text == "-" {
            Some(None)
        } else {
            text.parse::<usize>().ok().map(Some)
        }
    };
    let _native = number(cols[7])?;
    let _rhino3dm = number(cols[8])?;
    let differences = number(cols[9])?;
    let seconds = if cols[10] == "-" {
        None
    } else {
        Some(
            cols[10]
                .parse::<f64>()
                .ok()
                .filter(|s| s.is_finite() && *s >= 0.0)?,
        )
    };
    Some(Entry {
        time: time.to_string(),
        mode: cols[2].to_string(),
        outcome: cols[3].to_string(),
        stage: cols[4].to_string(),
        interactive,
        library: cols[6].to_string(),
        differences,
        seconds,
        detail: cols[11].to_string(),
        reason: cols[12].to_string(),
        summary: cols[13].to_string(),
    })
}

/// Mismatch diagnostics kept in one folder; beyond, only the ledger line is written.
pub const MAX_DIAGNOSTICS: usize = 1000;
const LEDGER_ROTATE: u64 = 8 * 1024 * 1024;
const MAX_TEXT: usize = 600;

/// What one shadow or native-writer job reports for the ledger.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Job {
    pub mode: String,
    pub outcome: String,
    pub stage: String,
    pub interactive: bool,
    pub library: String,
    pub seconds: Option<f64>,
    pub reason: String,
}

fn ledger_text(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text: String = joined.chars().take(MAX_TEXT).collect();
    if text.is_empty() {
        "-".into()
    } else {
        text
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` for seconds since the Unix epoch (proleptic Gregorian, UTC).
pub fn utc(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest / 60 % 60,
        rest % 60
    )
}

/// Append one ledger line for `job` to `dir` (created if needed), rotating the ledger
/// past 8 MiB. With both record streams, their diff gives the record counts, and a
/// mismatch also gets one JSON diagnostic (kinds, tables, ids, fields, digests). Returns
/// the line written.
pub fn record(
    dir: &Path,
    job: &Job,
    streams: Option<(&[u8], &[u8])>,
    now: u64,
) -> Result<String, String> {
    if !matches!(job.mode.as_str(), "shadow" | "write") || !OUTCOMES.contains(&job.outcome.as_str())
    {
        return Err(format!("not a ledger job: {} {}", job.mode, job.outcome));
    }
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let time = utc(now);
    let diff = match streams {
        Some((native, rhino3dm)) => Some(diff(native, rhino3dm)?),
        None => None,
    };
    let mut detail = "-".to_string();
    if let (Some(diff), "mismatch") = (&diff, job.outcome.as_str()) {
        let kept = fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
            .count();
        if kept < MAX_DIAGNOSTICS {
            let tag = hex(&digest(
                format!("{now}-{}-{}", std::process::id(), job.reason).as_bytes(),
            ));
            let name = format!(
                "{}-mismatch-{}.json",
                time.replace(['-', ':'], ""),
                &tag[..8]
            );
            let body = diff.to_json();
            let body = format!(
                "{{\"format\":\"narwhal-mirror-save-shadow-2\",\"mode\":{},\"outcome\":\"mismatch\",\"stage\":{},\"reason\":{},\"time\":{},\"mirror_library_sha256\":{},{}\n",
                json_string(&job.mode),
                json_string(&job.stage),
                json_string(&ledger_text(&job.reason)),
                json_string(&time),
                json_string(&job.library),
                &body[1..]
            );
            let partial = dir.join(format!("{name}.partial"));
            fs::write(&partial, body).map_err(|e| format!("{}: {e}", partial.display()))?;
            fs::rename(&partial, dir.join(&name)).map_err(|e| format!("{name}: {e}"))?;
            detail = name;
        }
    }
    let count = |n: Option<usize>| n.map_or("-".to_string(), |n| n.to_string());
    let line = [
        LEDGER_MAGIC.to_string(),
        time,
        job.mode.clone(),
        job.outcome.clone(),
        ledger_text(&job.stage),
        if job.interactive { "1" } else { "0" }.to_string(),
        ledger_text(&job.library),
        count(diff.as_ref().map(|d| d.native_records)),
        count(diff.as_ref().map(|d| d.rhino3dm_records)),
        count(diff.as_ref().map(|d| d.differences_total)),
        job.seconds
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map_or("-".to_string(), |s| format!("{s:.3}")),
        detail,
        ledger_text(&job.reason),
        ledger_text(&diff.as_ref().map(Diff::summary).unwrap_or_default()),
    ]
    .join("\t");
    let ledger = dir.join(LEDGER);
    if fs::metadata(&ledger).is_ok_and(|meta| meta.len() > LEDGER_ROTATE) {
        fs::rename(&ledger, dir.join(LEDGER_ROTATED))
            .map_err(|e| format!("{}: {e}", ledger.display()))?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&ledger)
        .map_err(|e| format!("{}: {e}", ledger.display()))?;
    use std::io::Write as _;
    file.write_all(format!("{line}\n").as_bytes())
        .map_err(|e| format!("{}: {e}", ledger.display()))?;
    Ok(line)
}

/// Every entry of the ledger and its one rotated generation, oldest first, and the number
/// of malformed lines.
pub fn read_ledger(dir: &Path) -> Result<(Vec<Entry>, usize), String> {
    let mut entries = Vec::new();
    let mut malformed = 0;
    for name in [LEDGER_ROTATED, LEDGER] {
        let path = dir.join(name);
        let size = match fs::metadata(&path) {
            Ok(meta) => meta.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        if size > MAX_LEDGER {
            return Err(format!(
                "{} exceeds {} MiB",
                path.display(),
                MAX_LEDGER >> 20
            ));
        }
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for line in String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|l| !l.is_empty())
        {
            match parse_entry(line) {
                Some(entry) => entries.push(entry),
                None => malformed += 1,
            }
        }
    }
    Ok((entries, malformed))
}

fn counted(entries: &[Entry], outcome: &str) -> usize {
    entries.iter().filter(|e| e.outcome == outcome).count()
}

pub fn summary(entries: &[Entry], malformed: usize) -> String {
    let mut out = String::new();
    let compared: Vec<&Entry> = entries.iter().filter(|e| e.compared()).collect();
    let equal = compared
        .iter()
        .filter(|e| matches!(e.outcome.as_str(), "matched" | "written"))
        .count();
    let _ = writeln!(
        out,
        "Native save shadow ledger: {} entries ({} malformed lines ignored)",
        entries.len(),
        malformed
    );
    let _ = writeln!(
        out,
        "saves compared: {} ({} from the application window); equal: {equal}; mismatched: {}; refused: {}; failed: {}; timed out: {}",
        compared.len(),
        compared.iter().filter(|e| e.interactive).count(),
        counted(entries, "mismatch"),
        counted(entries, "refused"),
        counted(entries, "failed"),
        counted(entries, "timed_out"),
    );
    let _ = writeln!(
        out,
        "native writer saves: {} written, {} refused (rhino3dm wrote those saves)",
        entries
            .iter()
            .filter(|e| e.mode == "write" && e.outcome == "written")
            .count(),
        entries
            .iter()
            .filter(|e| e.mode == "write" && e.outcome != "written")
            .count(),
    );
    let _ = writeln!(
        out,
        "not compared: {} superseded by a newer save, {} unavailable, {} not version 8",
        counted(entries, "superseded"),
        counted(entries, "unavailable"),
        counted(entries, "skipped_version"),
    );
    let mut reasons: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    for e in entries.iter().filter(|e| {
        !matches!(
            e.outcome.as_str(),
            "matched" | "written" | "superseded" | "mismatch"
        )
    }) {
        let reason: String = e.reason.chars().take(160).collect();
        *reasons
            .entry((e.outcome.clone(), e.stage.clone(), reason))
            .or_insert(0) += 1;
    }
    if !reasons.is_empty() {
        let _ = writeln!(out, "reasons:");
        for ((outcome, stage, reason), n) in reasons {
            let _ = writeln!(out, "  {n} x {outcome} ({stage}): {reason}");
        }
    }
    let mismatches: Vec<&Entry> = entries.iter().filter(|e| e.outcome == "mismatch").collect();
    if !mismatches.is_empty() {
        let _ = writeln!(
            out,
            "mismatches (newest last; full lists in the named diagnostics):"
        );
        for e in mismatches.iter().rev().take(20).rev() {
            let _ = writeln!(
                out,
                "  {} {} differing record(s) [{}]: {}",
                e.time,
                e.differences.map_or("?".to_string(), |n| n.to_string()),
                e.detail,
                e.summary
            );
        }
    }
    let libraries: BTreeSet<&str> = entries
        .iter()
        .map(|e| e.library.as_str())
        .filter(|l| *l != "-")
        .collect();
    for library in libraries {
        let _ = writeln!(
            out,
            "mirror library {library}: {} compared saves",
            compared.iter().filter(|e| e.library == library).count()
        );
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Criterion {
    pub name: String,
    pub met: bool,
    pub measured: String,
}

/// The compared saves from the application window made with ONE mirror library: the
/// library of the newest such save. Evidence resets whenever that library changes.
fn evidence(entries: &[Entry]) -> (Option<String>, Vec<&Entry>) {
    let library = entries
        .iter()
        .rev()
        .find(|e| e.interactive && e.compared() && e.library != "-")
        .map(|e| e.library.clone());
    let evidence = entries
        .iter()
        // A job stopped or crashed before it named its library ("-") is evidence AGAINST
        // the current library: excluding it hid a timed-out campaign save from the
        // zero-failure criterion (MEASURED: "0 timed out" beside a timed_out ledger line).
        .filter(|e| {
            e.interactive
                && e.compared()
                && (Some(&e.library) == library.as_ref() || e.library == "-")
        })
        .collect();
    (library, evidence)
}

/// The criteria every evidence mode shares: nothing differed, refused, failed or ran long.
fn clean_criteria(evidence: &[&Entry]) -> Vec<Criterion> {
    let bad = |outcome: &str| evidence.iter().filter(|e| e.outcome == outcome).count();
    let slowest = evidence
        .iter()
        .filter_map(|e| e.seconds)
        .fold(0.0_f64, f64::max);
    let untimed = evidence.iter().filter(|e| e.seconds.is_none()).count();
    vec![
        Criterion {
            name: "zero mismatches".into(),
            met: bad("mismatch") == 0,
            measured: bad("mismatch").to_string(),
        },
        Criterion {
            name: "zero refusals".into(),
            met: bad("refused") == 0,
            measured: bad("refused").to_string(),
        },
        Criterion {
            name: "zero failed or timed-out native jobs".into(),
            met: bad("failed") + bad("timed_out") == 0,
            measured: format!("{} failed, {} timed out", bad("failed"), bad("timed_out")),
        },
        Criterion {
            name: format!("every job finished within {MAX_JOB_SECONDS} s"),
            met: !evidence.is_empty() && untimed == 0 && slowest <= MAX_JOB_SECONDS,
            measured: format!("slowest {slowest:.2} s, {untimed} untimed"),
        },
    ]
}

/// The S4 flip criteria over the evidence of ONE mirror library: the library of the newest
/// compared save from the application window. Evidence resets whenever that library changes.
pub fn evaluate(entries: &[Entry]) -> (bool, Vec<Criterion>) {
    let (library, evidence) = evidence(entries);
    let days: BTreeSet<&str> = evidence.iter().map(|e| e.day()).collect();
    let mut criteria = vec![
        Criterion {
            name: format!("at least {MIN_COMPARED_SAVES} saves from the application window compared with one mirror library"),
            met: evidence.len() >= MIN_COMPARED_SAVES,
            measured: format!("{} (library {})", evidence.len(), library.as_deref().unwrap_or("none")),
        },
        Criterion {
            name: format!("those saves fall on at least {MIN_DISTINCT_DAYS} distinct days"),
            met: days.len() >= MIN_DISTINCT_DAYS,
            measured: days.len().to_string(),
        },
    ];
    criteria.extend(clean_criteria(&evidence));
    (criteria.iter().all(|c| c.met), criteria)
}

// ------------------------------------------------------------------- automated campaign

/// Campaign evidence mode (OURS): instead of saves spread over days, an automated campaign
/// drives the application's own save paths in a window through every object kind, a
/// document corpus and edit, save and reopen cycles.
pub const MIN_CAMPAIGN_SAVES: usize = 500;
pub const MIN_CAMPAIGN_DOCUMENTS: usize = 100;
/// Saves the native writer itself made (mode `write`), not only shadow compares.
pub const MIN_CAMPAIGN_WRITER_SAVES: usize = 50;
/// A `large` document is at least this big on disk.
pub const LARGE_DOCUMENT_BYTES: u64 = 100 * 1024 * 1024;
/// Every object-kind class the campaign must have saved at least once.
pub const CAMPAIGN_KINDS: [&str; 22] = [
    "curve",
    "nurbs-surface",
    "extrusion",
    "box",
    "cylinder",
    "cone",
    "sphere",
    "torus",
    "boolean",
    "fillet",
    "chamfer",
    "pipe",
    "loft",
    "mesh",
    "text",
    "block",
    "layer",
    "material",
    "user-text",
    "embedded-file",
    "large",
    "corpus",
];

/// One campaign manifest row: the ledger line it produced (time, mode, outcome), an opaque
/// document key, the object-kind classes the saved document held, and its size in bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct CampaignSave {
    pub time: String,
    pub mode: String,
    pub outcome: String,
    pub document: String,
    pub kinds: BTreeSet<String>,
    pub bytes: u64,
}

/// Parse a campaign manifest (TSV: time, mode, outcome, document, comma-separated kinds,
/// bytes; further columns ignored). A malformed line refuses the whole manifest.
pub fn parse_campaign(text: &str) -> Result<Vec<CampaignSave>, String> {
    let mut rows = Vec::new();
    for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.is_empty()) {
        let cols: Vec<&str> = line.split('\t').collect();
        let bad = || format!("campaign manifest line {} is malformed", n + 1);
        if cols.len() < 6 || cols[3].is_empty() {
            return Err(bad());
        }
        rows.push(CampaignSave {
            time: cols[0].to_string(),
            mode: cols[1].to_string(),
            outcome: cols[2].to_string(),
            document: cols[3].to_string(),
            kinds: cols[4]
                .split(',')
                .filter(|k| !k.is_empty())
                .map(str::to_string)
                .collect(),
            bytes: cols[5].parse().map_err(|_| bad())?,
        });
    }
    Ok(rows)
}

/// The S4 criteria in campaign mode: the evidence must be exactly the campaign's saves, in
/// order, and cover enough saves, documents, native-writer saves and every kind class.
pub fn evaluate_campaign(entries: &[Entry], campaign: &[CampaignSave]) -> (bool, Vec<Criterion>) {
    let (library, evidence) = evidence(entries);
    let accounted = evidence.len() == campaign.len()
        && evidence
            .iter()
            .zip(campaign)
            .all(|(e, c)| e.time == c.time && e.mode == c.mode && e.outcome == c.outcome);
    let documents: BTreeSet<&str> = campaign.iter().map(|c| c.document.as_str()).collect();
    let writer = evidence.iter().filter(|e| e.mode == "write").count();
    let covered: BTreeSet<&str> = campaign
        .iter()
        .flat_map(|c| {
            c.kinds
                .iter()
                .map(String::as_str)
                .filter(move |k| *k != "large" || c.bytes >= LARGE_DOCUMENT_BYTES)
        })
        .collect();
    let missing: Vec<&str> = CAMPAIGN_KINDS
        .iter()
        .copied()
        .filter(|k| !covered.contains(k))
        .collect();
    let mut criteria = vec![
        Criterion {
            name: format!("at least {MIN_CAMPAIGN_SAVES} saves from the application window compared with one mirror library"),
            met: evidence.len() >= MIN_CAMPAIGN_SAVES,
            measured: format!("{} (library {})", evidence.len(), library.as_deref().unwrap_or("none")),
        },
        Criterion {
            name: "every compared save is a campaign save, in order".into(),
            met: accounted,
            measured: format!("{} compared, {} in the campaign manifest", evidence.len(), campaign.len()),
        },
        Criterion {
            name: format!("at least {MIN_CAMPAIGN_DOCUMENTS} distinct documents"),
            met: documents.len() >= MIN_CAMPAIGN_DOCUMENTS,
            measured: documents.len().to_string(),
        },
        Criterion {
            name: format!("at least {MIN_CAMPAIGN_WRITER_SAVES} saves written by the native writer"),
            met: writer >= MIN_CAMPAIGN_WRITER_SAVES,
            measured: writer.to_string(),
        },
        Criterion {
            name: "every object-kind class saved".into(),
            met: missing.is_empty(),
            measured: if missing.is_empty() {
                format!("all {}", CAMPAIGN_KINDS.len())
            } else {
                format!("missing {}", missing.join(","))
            },
        },
    ];
    criteria.extend(clean_criteria(&evidence));
    (criteria.iter().all(|c| c.met), criteria)
}

pub fn evaluation_report(met: bool, criteria: &[Criterion]) -> String {
    let mut out = String::new();
    for c in criteria {
        let _ = writeln!(
            out,
            "[{}] {}: {}",
            if c.met { "MET" } else { "NOT MET" },
            c.name,
            c.measured
        );
    }
    let _ = writeln!(
        out,
        "S4 ledger criteria: {}",
        if met {
            "MET (the gate, corpus and maintainer approval criteria in docs/NATIVE_DOCUMENT_RUNTIME_PLAN.md still apply)"
        } else {
            "NOT MET -- keep the rhino3dm writer"
        }
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(out: &mut Vec<u8>, tag: u8, value: &[u8]) {
        out.push(tag);
        out.extend_from_slice(&(value.len() as u32).to_le_bytes());
        out.extend_from_slice(value);
    }

    const A: &str = "11111111-1111-4111-8111-111111111111";
    const B: &str = "22222222-2222-4222-8222-222222222222";
    const M: &str = "33333333-3333-4333-8333-333333333333";

    /// document, one layer, one material, two objects; `geometry` varies the second object.
    fn stream(geometry: &[u8], objects: &[&str], material_archive: &[u8]) -> Vec<u8> {
        let mut out = RECORD_MAGIC.to_vec();
        out.extend_from_slice(&(3 + objects.len() as u32).to_le_bytes());
        out.extend_from_slice(&[KIND_DOCUMENT, 4]);
        for tag in [11, 12, 5, 15] {
            field(&mut out, tag, b"doc");
        }
        out.extend_from_slice(&[KIND_LAYER, 6]);
        field(&mut out, 1, A.as_bytes());
        for tag in [2, 3, 9, 5, 10] {
            field(&mut out, tag, b"secret layer");
        }
        out.extend_from_slice(&[KIND_COMPONENT, 5]);
        field(&mut out, 1, M.as_bytes());
        field(&mut out, 14, b"RenderMaterial");
        field(&mut out, 2, b"secret material");
        field(&mut out, 3, b"0");
        field(&mut out, 10, material_archive);
        for id in objects {
            out.extend_from_slice(&[KIND_OBJECT, 8]);
            field(&mut out, 1, id.as_bytes());
            for tag in [2, 3, 4, 5, 6] {
                field(&mut out, tag, b"secret object");
            }
            field(&mut out, 7, if *id == B { geometry } else { b"g" });
            field(&mut out, 8, b"attributes");
        }
        out
    }

    #[test]
    fn equal_streams_have_no_differences() {
        let a = stream(b"g", &[A, B], b"m");
        let d = diff(&a, &a).unwrap();
        assert!(d.equal(), "{d:?}");
        assert_eq!((d.native_records, d.rhino3dm_records), (5, 5));
        assert_eq!(d.summary(), "");
    }

    #[test]
    fn a_changed_field_is_named_with_its_table_and_record() {
        let d = diff(
            &stream(b"other", &[A, B], b"m"),
            &stream(b"g", &[A, B], b"m"),
        )
        .unwrap();
        assert_eq!(d.differences_total, 1);
        let only = &d.differences[0];
        assert_eq!(
            (only.table.as_str(), only.kind, only.id.as_str()),
            ("object", "object", B)
        );
        assert_eq!(only.fields, vec!["geometry"]);
        assert_eq!(d.summary(), format!("object {B} geometry"));
        let d = diff(&stream(b"g", &[A, B], b"m2"), &stream(b"g", &[A, B], b"m")).unwrap();
        assert_eq!(
            (
                d.differences[0].table.as_str(),
                d.differences[0].fields.clone()
            ),
            ("RenderMaterial", vec!["archive"])
        );
    }

    #[test]
    fn a_missing_record_is_named_per_side() {
        let d = diff(&stream(b"g", &[A], b"m"), &stream(b"g", &[A, B], b"m")).unwrap();
        assert_eq!(d.differences_total, 1);
        assert_eq!(
            (
                d.differences[0].native.clone(),
                d.differences[0].fields.clone()
            ),
            (None, vec!["missing"])
        );
        assert_eq!(d.summary(), format!("object {B} missing in native"));
        let d = diff(&stream(b"g", &[A, B], b"m"), &stream(b"g", &[A], b"m")).unwrap();
        assert_eq!(d.summary(), format!("object {B} only in native"));
    }

    #[test]
    fn an_order_difference_is_reported() {
        let d = diff(&stream(b"g", &[B, A], b"m"), &stream(b"g", &[A, B], b"m")).unwrap();
        assert_eq!(d.differences_total, 0);
        assert_eq!(
            d.order,
            vec!["object order differs at position 0".to_string()]
        );
        assert!(!d.equal());
    }

    #[test]
    fn a_report_holds_no_private_content() {
        let d = diff(&stream(b"other", &[A], b"m2"), &stream(b"g", &[A, B], b"m")).unwrap();
        let json = d.to_json();
        for private in ["secret", "doc\"", "attributes\""] {
            assert!(!json.contains(private), "{json}");
        }
        assert!(json.contains("\"differences_total\":2"), "{json}");
    }

    #[test]
    fn digests_match_the_mirror_record_digest() {
        // NWMDG01 || kind || (tag || sha256(field))* -- native/document_mirror record_digest.
        let records = parse(&stream(b"g", &[A], b"m")).unwrap();
        let layer = &records[1];
        let mut bytes = b"NWMDG01\0".to_vec();
        bytes.push(KIND_LAYER);
        for (tag, value) in [(1u8, A.as_bytes())]
            .into_iter()
            .chain([2u8, 3, 9, 5, 10].map(|t| (t, b"secret layer".as_slice())))
        {
            bytes.push(tag);
            bytes.extend_from_slice(&digest(value));
        }
        assert_eq!(layer.digest, digest(&bytes));
    }

    #[test]
    fn malformed_streams_are_refused() {
        let good = stream(b"g", &[A], b"m");
        assert!(parse(&good[..good.len() - 1]).is_err());
        let mut trailing = good.clone();
        trailing.push(0);
        assert!(parse(&trailing).is_err());
        let mut bad_id = good.clone();
        let at = bad_id
            .windows(A.len())
            .position(|w| w == A.as_bytes())
            .unwrap();
        bad_id[at] = b'z';
        assert!(parse(&bad_id).is_err());
        assert!(parse(b"NWMRC02\0\0\0\0\0").is_err());
    }

    fn line(day: u32, outcome: &str, interactive: bool, library: &str, seconds: &str) -> String {
        format!(
            "NWSH1\t2026-12-{day:02}T10:00:00Z\tshadow\t{outcome}\tcompare\t{}\t{library}\t5\t5\t0\t{seconds}\t-\t\t",
            if interactive { 1 } else { 0 }
        )
    }

    fn entries(lines: &[String]) -> Vec<Entry> {
        lines
            .iter()
            .map(|l| parse_entry(l).unwrap_or_else(|| panic!("{l}")))
            .collect()
    }

    fn passing() -> Vec<String> {
        (0..MIN_COMPARED_SAVES)
            .map(|n| {
                line(
                    1 + (n % MIN_DISTINCT_DAYS) as u32,
                    "matched",
                    true,
                    "lib1",
                    "1.5",
                )
            })
            .collect()
    }

    #[test]
    fn criteria_met_on_enough_clean_interactive_evidence() {
        let (met, criteria) = evaluate(&entries(&passing()));
        assert!(met, "{}", evaluation_report(met, &criteria));
    }

    #[test]
    fn each_criterion_can_fail() {
        let mut few = passing();
        few.pop();
        assert!(!evaluate(&entries(&few)).0, "too few saves");
        let one_day: Vec<String> = (0..MIN_COMPARED_SAVES)
            .map(|_| line(3, "matched", true, "lib1", "1"))
            .collect();
        assert!(!evaluate(&entries(&one_day)).0, "too few days");
        for outcome in ["mismatch", "refused", "failed", "timed_out"] {
            let mut lines = passing();
            lines.insert(3, line(2, outcome, true, "lib1", "1"));
            assert!(
                !evaluate(&entries(&lines)).0,
                "{outcome} must fail the criteria"
            );
        }
        let mut slow = passing();
        slow.push(line(4, "matched", true, "lib1", "61"));
        assert!(!evaluate(&entries(&slow)).0, "a slow job");
        let mut untimed = passing();
        untimed.push(line(4, "matched", true, "lib1", "-"));
        assert!(!evaluate(&entries(&untimed)).0, "an untimed job");
    }

    #[test]
    fn evidence_is_interactive_and_per_library() {
        let mut lines = passing();
        lines.push(line(9, "mismatch", false, "lib1", "1")); // a headless test save
        assert!(
            evaluate(&entries(&lines)).0,
            "headless saves are not evidence"
        );
        let mut lines = passing();
        lines.push(line(9, "matched", true, "lib2", "1")); // a new library resets evidence
        assert!(!evaluate(&entries(&lines)).0);
        let mut lines = passing();
        lines.push(line(9, "unavailable", true, "-", "-"));
        lines.push(line(9, "superseded", true, "lib1", "-"));
        assert!(
            evaluate(&entries(&lines)).0,
            "not-compared saves are neither evidence nor failures"
        );
    }

    #[test]
    fn a_job_stopped_before_naming_its_library_still_fails_the_evidence() {
        for outcome in ["timed_out", "failed"] {
            let mut lines = passing();
            lines.push(line(9, outcome, true, "-", "120.0"));
            let (met, criteria) = evaluate(&entries(&lines));
            assert!(!met, "{outcome} without a library must fail");
            assert!(
                criteria
                    .iter()
                    .any(|c| !c.met && c.name.contains("failed or timed-out")),
                "{outcome}"
            );
        }
    }

    /// A clean campaign: every kind class, enough documents and native-writer saves,
    /// all on ONE day (the campaign mode has no distinct-day criterion).
    fn campaign() -> (Vec<String>, Vec<CampaignSave>) {
        let mut lines = Vec::new();
        let mut rows = Vec::new();
        for n in 0..MIN_CAMPAIGN_SAVES {
            let mode = if n < MIN_CAMPAIGN_WRITER_SAVES {
                "write"
            } else {
                "shadow"
            };
            let outcome = if mode == "write" {
                "written"
            } else {
                "matched"
            };
            let time = format!(
                "2026-12-17T{:02}:{:02}:{:02}Z",
                n / 3600,
                n / 60 % 60,
                n % 60
            );
            lines.push(format!(
                "NWSH1\t{time}\t{mode}\t{outcome}\tcompare\t1\tlib1\t5\t5\t0\t2.5\t-\t\t"
            ));
            let kind = CAMPAIGN_KINDS[n % CAMPAIGN_KINDS.len()];
            let bytes = if kind == "large" {
                LARGE_DOCUMENT_BYTES
            } else {
                1000
            };
            rows.push(format!(
                "{time}\t{mode}\t{outcome}\tdoc{}\t{kind},layer\t{bytes}\tsave",
                n % MIN_CAMPAIGN_DOCUMENTS
            ));
        }
        let rows = parse_campaign(&rows.join("\n")).unwrap();
        (lines, rows)
    }

    #[test]
    fn campaign_criteria_met_on_a_clean_complete_campaign() {
        let (lines, rows) = campaign();
        let (met, criteria) = evaluate_campaign(&entries(&lines), &rows);
        assert!(met, "{}", evaluation_report(met, &criteria));
        assert!(
            !evaluate(&entries(&lines)).0,
            "one day of saves never meets the window-save mode"
        );
    }

    #[test]
    fn each_campaign_criterion_can_fail() {
        let (lines, rows) = campaign();
        let fails = |lines: &[String], rows: &[CampaignSave], why: &str| {
            assert!(!evaluate_campaign(&entries(lines), rows).0, "{why}");
        };
        let last = lines.len() - 1; // a shadow save: only the count criterion can fail
        fails(&lines[..last], &rows[..last], "too few saves");
        fails(
            &lines,
            &rows[1..],
            "a compared save missing from the manifest",
        );
        let mut swapped = rows.clone();
        swapped[7].outcome = "mismatch".into();
        fails(
            &lines,
            &swapped,
            "a manifest row that is not the ledger's line",
        );
        let mut one_doc = rows.clone();
        one_doc.iter_mut().for_each(|r| r.document = "same".into());
        fails(&lines, &one_doc, "too few documents");
        let shadow_only: Vec<String> = lines
            .iter()
            .map(|l| l.replace("\twrite\twritten\t", "\tshadow\tmatched\t"))
            .collect();
        let mut shadow_rows = rows.clone();
        shadow_rows.iter_mut().for_each(|r| {
            r.mode = "shadow".into();
            r.outcome = "matched".into();
        });
        fails(&shadow_only, &shadow_rows, "no native-writer saves");
        for kind in CAMPAIGN_KINDS {
            let mut without = rows.clone();
            without.iter_mut().for_each(|r| {
                r.kinds.remove(kind);
            });
            fails(&lines, &without, kind);
        }
        let mut small = rows.clone();
        small
            .iter_mut()
            .for_each(|r| r.bytes = LARGE_DOCUMENT_BYTES - 1);
        fails(&lines, &small, "a 'large' document under the size floor");
        for outcome in ["mismatch", "refused", "failed", "timed_out"] {
            let mut bad_lines = lines.clone();
            bad_lines[60] = bad_lines[60].replace("\tmatched\t", &format!("\t{outcome}\t"));
            let mut bad_rows = rows.clone();
            bad_rows[60].outcome = outcome.into();
            fails(&bad_lines, &bad_rows, outcome);
        }
        let mut slow = lines.clone();
        slow[61] = slow[61].replace("\t2.5\t", "\t61\t");
        fails(&slow, &rows, "a slow job");
    }

    #[test]
    fn malformed_campaign_manifests_are_refused() {
        for bad in [
            "t\tshadow\tmatched\tdoc\tcurve",
            "t\tshadow\tmatched\t\tcurve\t1",
            "t\tshadow\tmatched\tdoc\tcurve\tbig",
        ] {
            assert!(parse_campaign(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn malformed_ledger_lines_are_not_trusted() {
        for bad in [
            "NWSH1\t2026-12-01T10:00:00Z\tshadow\tmatched\tcompare\t1\tlib\t5\t5\t0\t1",
            "NWSH2\t2026-12-01T10:00:00Z\tshadow\tmatched\tcompare\t1\tlib\t5\t5\t0\t1\t-\t\t",
            "NWSH1\t2026-12-01 10:00:00\tshadow\tmatched\tcompare\t1\tlib\t5\t5\t0\t1\t-\t\t",
            "NWSH1\t2026-12-01T10:00:00Z\tshadow\tequal\tcompare\t1\tlib\t5\t5\t0\t1\t-\t\t",
            "NWSH1\t2026-12-01T10:00:00Z\tshadow\tmatched\tcompare\tyes\tlib\t5\t5\t0\t1\t-\t\t",
            "NWSH1\t2026-12-01T10:00:00Z\tshadow\tmatched\tcompare\t1\tlib\t5\t5\t0\tNaN\t-\t\t",
        ] {
            assert!(parse_entry(bad).is_none(), "{bad}");
        }
    }

    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn scratch(label: &str) -> Dir {
        let path = std::env::temp_dir().join(format!(
            "narwhal-shadow-record-{}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        Dir(path)
    }

    fn job(outcome: &str, reason: &str) -> Job {
        Job {
            mode: "shadow".into(),
            outcome: outcome.into(),
            stage: "compare".into(),
            interactive: true,
            library: "lib1".into(),
            seconds: Some(0.25),
            reason: reason.into(),
        }
    }

    #[test]
    fn utc_formats_civil_dates() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_796_810_405), "2026-12-09T10:00:05Z");
    }

    #[test]
    fn record_writes_parseable_ledger_lines_and_one_diagnostic_per_mismatch() {
        let dir = scratch("ledger");
        let equal = stream(b"g", &[A, B], b"m");
        let other = stream(b"other", &[A, B], b"m");
        let line = record(
            &dir.0,
            &job("matched", ""),
            Some((&equal, &equal)),
            1_796_810_405,
        )
        .unwrap();
        let entry = parse_entry(&line).unwrap();
        assert_eq!(
            (entry.outcome.as_str(), entry.detail.as_str(), entry.seconds),
            ("matched", "-", Some(0.25))
        );
        let line = record(
            &dir.0,
            &job("mismatch", "streams\tdiffer\n"),
            Some((&other, &equal)),
            1_796_810_406,
        )
        .unwrap();
        let entry = parse_entry(&line).unwrap();
        assert_eq!(
            (entry.reason.as_str(), entry.differences),
            ("streams differ", Some(1))
        );
        assert_eq!(entry.summary, format!("object {B} geometry"));
        let body = fs::read_to_string(dir.0.join(&entry.detail)).unwrap();
        assert!(
            body.starts_with("{\"format\":\"narwhal-mirror-save-shadow-2\""),
            "{body}"
        );
        assert!(
            body.contains("\"fields\":[\"geometry\"]") && !body.contains("secret"),
            "{body}"
        );
        record(
            &dir.0,
            &job("unavailable", "no library"),
            None,
            1_796_810_407,
        )
        .unwrap();
        let (entries, malformed) = read_ledger(&dir.0).unwrap();
        assert_eq!((entries.len(), malformed), (3, 0));
        assert_eq!(entries[2].differences, None);
        assert!(
            record(&dir.0, &job("equal", ""), None, 0).is_err(),
            "unknown outcome"
        );
    }

    #[test]
    fn record_rotates_the_ledger() {
        let dir = scratch("rotate");
        fs::create_dir_all(&dir.0).unwrap();
        fs::write(dir.0.join(LEDGER), vec![b'x'; LEDGER_ROTATE as usize + 1]).unwrap();
        record(&dir.0, &job("matched", ""), None, 1).unwrap();
        assert_eq!(
            fs::metadata(dir.0.join(LEDGER_ROTATED)).unwrap().len(),
            LEDGER_ROTATE + 1
        );
        assert_eq!(read_ledger(&dir.0).unwrap().0.len(), 1);
    }

    #[test]
    fn summary_counts_outcomes_and_names_mismatches() {
        let mut lines = vec![
            line(1, "matched", true, "lib1", "1"),
            line(1, "unavailable", true, "-", "-"),
        ];
        lines.push(format!(
            "NWSH1\t2026-12-02T10:00:00Z\tshadow\tmismatch\tcompare\t1\tlib1\t5\t6\t1\t2\td.json\tnative and rhino3dm records differ\tobject {B} missing in native"
        ));
        lines.push("NWSH1\t2026-12-02T11:00:00Z\twrite\trefused\tbuild\t1\tlib1\t-\t-\t-\t1\t-\tnative write refused: the mirror does not carry Light\t".to_string());
        lines.push(
            line(3, "matched", true, "lib1", "1").replace("\tshadow\tmatched", "\twrite\twritten"),
        );
        let text = summary(&entries(&lines), 2);
        for expected in [
            "5 entries (2 malformed lines ignored)",
            "saves compared: 4 (4 from the application window); equal: 2; mismatched: 1; refused: 1; failed: 0; timed out: 0",
            "native writer saves: 1 written, 1 refused",
            "1 unavailable",
            "1 x refused (build): native write refused: the mirror does not carry Light",
            &format!("[d.json]: object {B} missing in native"),
        ] {
            assert!(text.contains(expected), "missing {expected:?} in\n{text}");
        }
    }
}
