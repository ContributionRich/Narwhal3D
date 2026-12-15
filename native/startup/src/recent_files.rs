//! Shared recent-files (MRU) contract for the welcome window and the application (#519).
//!
//! Both `narwhal-welcome` (directly via `narwhal-startup`) and `narwhal3d/file_commands.py`
//! (through the `narwhal-application-core` C ABI) use this single implementation so the
//! store format, lexical path normalization, de-duplication, existence filtering, atomic
//! replacement, and tolerant loading can never drift.
//!
//! Contract constants (OURS):
//! * [`DEFAULT_STORAGE_LIMIT`] = `10` — the persisted store holds at most 10 entries;
//!   adding an 11th distinct path drops the oldest entry.
//! * [`WELCOME_DISPLAY_LIMIT`] = `8` — welcome-window view choice: at most 8 existing
//!   regular files are displayed, read from the same store.
//! * [`STORE_VERSION`] = `1` — written as `{"version":1,"items":[...]}`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Maximum number of entries persisted in `recent.json` (OURS).
pub const DEFAULT_STORAGE_LIMIT: usize = 10;

/// Maximum number of existing files displayed by the welcome window (OURS view choice).
pub const WELCOME_DISPLAY_LIMIT: usize = 8;

/// JSON schema version written by [`RecentFiles::save`].
pub const STORE_VERSION: u32 = 1;

const MAX_JSON_DEPTH: usize = 64;
const MAX_STORE_BYTES: u64 = 1024 * 1024;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Lexically normalize `path` against `cwd`, matching `os.path.abspath` semantics.
///
/// Relative paths are joined onto `cwd`; absolute paths (Unix leading `/`, Windows
/// drive letters like `C:\...`, and UNC paths like `\\server\share\...`) keep their
/// root/prefix. `.` components are removed and `..` pops the preceding normal component
/// without escaping past a root or prefix.
pub fn normalize_path(path: &Path, cwd: &Path) -> PathBuf {
    let joined = cwd.join(path);
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::Prefix(_) | Component::RootDir) => {}
                _ => out.push(Component::ParentDir),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A bounded, de-duplicated, newest-first MRU list of model files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFiles {
    store_path: PathBuf,
    limit: usize,
    items: Vec<String>,
}

impl RecentFiles {
    /// Create an empty recent-files handle for `store_path` with an explicit storage `limit`.
    pub fn new(store_path: impl Into<PathBuf>, limit: usize) -> Self {
        Self {
            store_path: store_path.into(),
            limit,
            items: Vec::new(),
        }
    }

    /// Create an empty recent-files handle with [`DEFAULT_STORAGE_LIMIT`] (`10`).
    pub fn with_default_limit(store_path: impl Into<PathBuf>) -> Self {
        Self::new(store_path, DEFAULT_STORAGE_LIMIT)
    }

    /// Path to the JSON store file.
    pub fn store_path(&self) -> &Path {
        &self.store_path
    }

    /// Configured storage limit.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Move `path` to the front, normalizing lexically against `cwd` and de-duplicating.
    ///
    /// Returns the normalized absolute path that was stored.
    pub fn add_with_cwd(&mut self, path: &Path, cwd: &Path) -> String {
        let normalized = normalize_path(path, cwd).to_string_lossy().into_owned();
        self.items.retain(|existing| existing != &normalized);
        self.items.insert(0, normalized.clone());
        self.items.truncate(self.limit);
        normalized
    }

    /// Move `path` to the front using the process's current working directory.
    pub fn add(&mut self, path: &Path) -> io::Result<String> {
        let cwd = std::env::current_dir()?;
        Ok(self.add_with_cwd(path, &cwd))
    }

    /// All stored paths (newest first), including paths currently missing on disk.
    pub fn all_items(&self) -> &[String] {
        &self.items
    }

    /// Stored paths (newest first) that satisfy `exists`, leaving the underlying store untouched.
    pub fn items_filtered<F>(&self, mut exists: F) -> Vec<String>
    where
        F: FnMut(&Path) -> bool,
    {
        self.items
            .iter()
            .filter(|entry| exists(Path::new(entry.as_str())))
            .cloned()
            .collect()
    }

    /// Stored paths (newest first) that currently exist on disk (`Path::exists`).
    ///
    /// Missing files are hidden here but preserved in the store so removable drives
    /// or temporarily unmounted shares are not forgotten across `save`/`load`.
    pub fn existing_items(&self) -> Vec<String> {
        self.items_filtered(Path::exists)
    }

    /// Welcome-window view: at most [`WELCOME_DISPLAY_LIMIT`] (`8`) existing regular files.
    pub fn welcome_items(&self) -> Vec<PathBuf> {
        self.items
            .iter()
            .map(PathBuf::from)
            .filter(|path| path.is_file())
            .take(WELCOME_DISPLAY_LIMIT)
            .collect()
    }

    /// Load the JSON store into `self`, tolerating missing, invalid UTF-8, truncated,
    /// or corrupt files by loading as empty without returning an error.
    ///
    /// Accepts both `{"items": [...]}` (with optional `"version"` or other keys) and
    /// a bare JSON array `[...]`. Missing files on disk are preserved in `self`.
    pub fn load(&mut self) -> Vec<String> {
        self.items = read_store_items(&self.store_path, self.limit);
        self.items.clone()
    }

    /// Atomically persist the store as `{"version":1,"items":[...]}`.
    ///
    /// Writes to a unique sibling temporary file in the same directory, flushes and
    /// syncs it to disk, then replaces the target atomically (`MoveFileExW` on Windows,
    /// `fs::rename` on Unix). Any error removes the temporary file so no orphan remains.
    pub fn save(&self) -> io::Result<()> {
        let cwd = std::env::current_dir()?;
        let store_abs = normalize_path(&self.store_path, &cwd);
        let parent = store_abs.parent().unwrap_or_else(|| Path::new("."));
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }

        let payload = encode_store_json(&self.items);
        let (tmp_path, mut file) = create_unique_sibling(&store_abs)?;

        let write_result = (|| -> io::Result<()> {
            file.write_all(payload.as_bytes())?;
            file.flush()?;
            file.sync_all()?;
            Ok(())
        })();
        // Close handle before replacing (required on Windows).
        drop(file);

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        if let Err(err) = replace_file_atomic(&tmp_path, &store_abs) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }
}

/// Read the welcome window's recent files (existing regular files, capped at
/// [`WELCOME_DISPLAY_LIMIT`] = `8`) from `store_path`.
pub fn read_welcome_recent(store_path: &Path) -> Vec<PathBuf> {
    let mut recent = RecentFiles::with_default_limit(store_path);
    recent.load();
    recent.welcome_items()
}

fn create_unique_sibling(target: &Path) -> io::Result<(PathBuf, fs::File)> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let base_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recent.json");
    let pid = std::process::id();

    for _ in 0..128 {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!("{base_name}.tmp.{pid}.{seq}");
        let tmp_path = parent.join(tmp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique temporary sibling file",
    ))
}

#[cfg(unix)]
fn replace_file_atomic(tmp: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(tmp, dst)
}

#[cfg(windows)]
fn replace_file_atomic(tmp: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }

    let tmp_wide: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst_wide: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();

    // SAFETY: both pointers are valid NUL-terminated UTF-16 buffers alive for the call.
    let ok = unsafe {
        MoveFileExW(
            tmp_wide.as_ptr(),
            dst_wide.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn encode_store_json(items: &[String]) -> String {
    let mut out = String::with_capacity(64 + items.len() * 48);
    out.push_str("{\"version\":");
    out.push_str(&STORE_VERSION.to_string());
    out.push_str(",\"items\":[");
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_json_string(&mut out, item);
    }
    out.push_str("]}");
    out
}

fn write_json_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let code = c as u32;
                out.push_str(&format!("\\u{code:04x}"));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn read_store_items(store_path: &Path, limit: usize) -> Vec<String> {
    let Ok(file) = File::open(store_path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_STORE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Vec::new();
    }
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Vec::new();
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Vec::new();
    };
    parse_store_json(text, limit).unwrap_or_default()
}

/// Parse either `{"items": [...]}` or a bare `[...]` JSON store.
fn parse_store_json(text: &str, limit: usize) -> Option<Vec<String>> {
    let mut parser = JsonParser::new(text);
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return None;
    }
    let array = match value {
        JsonValue::Array(items) => items,
        JsonValue::Object(entries) => {
            let mut found = None;
            for (k, v) in entries {
                if k == "items" {
                    found = Some(v);
                }
            }
            match found {
                Some(JsonValue::Array(items)) => items,
                None => Vec::new(),
                Some(_) => return None,
            }
        }
        _ => return None,
    };

    let mut out = Vec::with_capacity(array.len().min(limit));
    for elem in array {
        if out.len() >= limit {
            break;
        }
        if let JsonValue::String(s) = elem {
            if !s.is_empty() {
                out.push(s);
            }
        }
    }
    Some(out)
}

enum JsonValue {
    Null,
    Bool,
    Number,
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Option<JsonValue> {
        if depth > MAX_JSON_DEPTH {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'"' => self.parse_string().map(JsonValue::String),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b't' => self.expect_bytes(b"true").map(|()| JsonValue::Bool),
            b'f' => self.expect_bytes(b"false").map(|()| JsonValue::Bool),
            b'n' => self.expect_bytes(b"null").map(|()| JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number().map(|()| JsonValue::Number),
            _ => None,
        }
    }

    fn expect_bytes(&mut self, lit: &[u8]) -> Option<()> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Some(())
        } else {
            None
        }
    }

    fn parse_array(&mut self, depth: usize) -> Option<JsonValue> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(JsonValue::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Option<JsonValue> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return None;
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return None;
            }
            self.pos += 1;
            let value = self.parse_value(depth)?;
            entries.push((key, value));
            self.skip_ws();
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(JsonValue::Object(entries));
                }
                _ => return None,
            }
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        self.pos += 1; // opening '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            match b {
                b'"' => {
                    self.pos += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // High surrogate: must be followed by \uXXXX low surrogate.
                                self.expect_bytes(b"\\u")?;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return None;
                                }
                                let scalar = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                out.push(char::from_u32(scalar)?);
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return None;
                            } else {
                                out.push(char::from_u32(code as u32)?);
                            }
                        }
                        _ => return None,
                    }
                }
                0x00..=0x1F => return None, // unescaped control char
                _ if b < 0x80 => {
                    out.push(b as char);
                    self.pos += 1;
                }
                _ => {
                    // O(1) panic-free decode from the already-validated UTF-8 source.
                    let ch = self.text.get(self.pos..)?.chars().next()?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        let mut val = 0u16;
        for &b in slice {
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return None,
            };
            val = (val << 4) | digit;
        }
        self.pos += 4;
        Some(val)
    }

    fn parse_number(&mut self) -> Option<()> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek()? {
            b'0' => self.pos += 1,
            b'1'..=b'9' => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return None,
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "narwhal-recent-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn duplicate_paths_normalize_and_deduplicate_to_one_entry() {
        let root = scratch("dedup");
        let store = root.join("recent.json");
        let mut recent = RecentFiles::with_default_limit(&store);

        let first = recent.add_with_cwd(Path::new("a/../a/x.3dm"), &root);
        let second = recent.add_with_cwd(Path::new("a/x.3dm"), &root);
        let expected = root.join("a").join("x.3dm").to_string_lossy().into_owned();

        assert_eq!(first, expected);
        assert_eq!(second, expected);
        assert_eq!(recent.all_items(), &[expected]);

        // Re-adding an older path moves it back to the front without duplicating.
        let other = recent.add_with_cwd(Path::new("b/y.3dm"), &root);
        let moved = recent.add_with_cwd(Path::new("a/./../a/x.3dm"), &root);
        assert_eq!(recent.all_items(), &[moved, other]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn eleventh_add_drops_oldest_entry_at_storage_limit_ten() {
        let root = scratch("limit10");
        let store = root.join("recent.json");
        let mut recent = RecentFiles::with_default_limit(&store);

        let mut added = Vec::new();
        for i in 0..11 {
            added.push(recent.add_with_cwd(Path::new(&format!("m{i}.3dm")), &root));
        }

        assert_eq!(recent.all_items().len(), DEFAULT_STORAGE_LIMIT);
        assert_eq!(recent.all_items().len(), 10);
        // Newest is m10, oldest kept is m1; m0 was dropped.
        assert_eq!(recent.all_items()[0], added[10]);
        assert_eq!(recent.all_items()[9], added[1]);
        assert!(!recent.all_items().contains(&added[0]));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_file_is_hidden_by_items_but_survives_save_and_load() {
        let root = scratch("missing");
        let store = root.join("recent.json");
        let kept = root.join("kept.3dm");
        let missing = root.join("missing.3dm");
        fs::write(&kept, b"model").unwrap();

        let mut writer = RecentFiles::with_default_limit(&store);
        writer.add_with_cwd(&missing, &root);
        writer.add_with_cwd(&kept, &root);
        writer.save().unwrap();

        let mut reader = RecentFiles::with_default_limit(&store);
        reader.load();

        assert_eq!(
            reader.existing_items(),
            vec![kept.to_string_lossy().into_owned()]
        );
        assert_eq!(
            reader.all_items(),
            &[
                kept.to_string_lossy().into_owned(),
                missing.to_string_lossy().into_owned(),
            ]
        );

        // Save again after reload and bring the missing file back: it is still remembered.
        reader.save().unwrap();
        fs::write(&missing, b"returned").unwrap();
        let mut reloaded = RecentFiles::with_default_limit(&store);
        reloaded.load();
        assert_eq!(
            reloaded.existing_items(),
            vec![
                kept.to_string_lossy().into_owned(),
                missing.to_string_lossy().into_owned(),
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tolerant_load_handles_missing_corrupt_truncated_invalid_utf8_and_both_shapes() {
        let root = scratch("tolerant");
        let store = root.join("recent.json");
        let mut recent = RecentFiles::with_default_limit(&store);

        // Missing file -> empty
        assert!(recent.load().is_empty());

        // Non-JSON -> empty
        fs::write(&store, "not json at all").unwrap();
        assert!(recent.load().is_empty());

        // Truncated JSON -> empty
        fs::write(&store, r#"{"version":1,"items":["/a.3dm""#).unwrap();
        assert!(recent.load().is_empty());

        // Invalid UTF-8 -> empty
        fs::write(&store, [0xffu8, 0xfe, 0x00, 0x80]).unwrap();
        assert!(recent.load().is_empty());

        // Object shape {"items": [...]} with non-strings/empty strings ignored
        fs::write(
            &store,
            r#"{"version":1,"items":["/a.3dm","",123,null,"/b.3dm"]}"#,
        )
        .unwrap();
        assert_eq!(recent.load(), vec!["/a.3dm", "/b.3dm"]);

        // Bare JSON array shape [...]
        fs::write(&store, r#"["/c.3dm", "/d.3dm", 42, ""]"#).unwrap();
        assert_eq!(recent.load(), vec!["/c.3dm", "/d.3dm"]);

        // Unicode escapes including surrogate pairs round-trip cleanly
        fs::write(
            &store,
            r#"["/models/caf\u00e9.3dm","/models/\uD83D\uDC0B.3dm"]"#,
        )
        .unwrap();
        assert_eq!(
            recent.load(),
            vec!["/models/café.3dm", "/models/\u{1F40B}.3dm"]
        );

        // Deeply nested JSON exceeding MAX_JSON_DEPTH loads as empty without stack overflow
        let deep_arrays = format!("{}{}", "[".repeat(80), "]".repeat(80));
        fs::write(&store, deep_arrays).unwrap();
        assert!(recent.load().is_empty());

        let deep_objects = format!("{}1{}", "{\"a\":".repeat(80), "}".repeat(80));
        fs::write(&store, deep_objects).unwrap();
        assert!(recent.load().is_empty());

        // Unknown keys with nested objects/arrays both before and after "items"
        fs::write(
            &store,
            r#"{"meta":{"nested":[1,true,null,"x"]},"items":["/e.3dm","/f.3dm"],"trailing":{"k":2,"arr":[false]}}"#,
        )
        .unwrap();
        assert_eq!(recent.load(), vec!["/e.3dm", "/f.3dm"]);

        // Escaped backslashes, quotes, and control characters round-trip through save() -> load()
        let tricky = format!("{}/quote\"back\\tab\tctrl\x07.3dm", root.to_string_lossy());
        let mut writer = RecentFiles::with_default_limit(&store);
        let stored = writer.add_with_cwd(Path::new(&tricky), &root);
        writer.save().unwrap();
        let mut reader = RecentFiles::with_default_limit(&store);
        assert_eq!(reader.load(), vec![stored]);

        // Oversized file (> MAX_STORE_BYTES) loads as empty without raising
        let oversized = vec![b' '; (MAX_STORE_BYTES as usize) + 16];
        fs::write(&store, oversized).unwrap();
        assert!(recent.load().is_empty());

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn atomic_save_leaves_no_temp_file_behind() {
        let root = scratch("atomic");
        let store = root.join("nested").join("recent.json");
        let mut recent = RecentFiles::with_default_limit(&store);
        recent.add_with_cwd(Path::new("first.3dm"), &root);
        recent.save().unwrap();
        recent.add_with_cwd(Path::new("second.3dm"), &root);
        recent.save().unwrap();

        let entries: Vec<String> = fs::read_dir(root.join("nested"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["recent.json"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn welcome_view_caps_at_eight_existing_regular_files() {
        let root = scratch("welcome_cap");
        let store = root.join("recent.json");
        let mut recent = RecentFiles::with_default_limit(&store);

        let dir_entry = root.join("not_a_file");
        fs::create_dir(&dir_entry).unwrap();
        recent.add_with_cwd(&dir_entry, &root);

        let mut files = Vec::new();
        for i in 0..10 {
            let p = root.join(format!("f{i}.3dm"));
            fs::write(&p, b"model").unwrap();
            recent.add_with_cwd(&p, &root);
            files.push(p);
        }
        recent.save().unwrap();

        let shown = read_welcome_recent(&store);
        assert_eq!(shown.len(), WELCOME_DISPLAY_LIMIT);
        assert_eq!(shown.len(), 8);
        assert_eq!(shown[0], files[9]);
        assert_eq!(shown[7], files[2]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn lexical_normalization_preserves_roots_and_prefixes() {
        assert_eq!(
            normalize_path(Path::new("/a/b/../c/./x.3dm"), Path::new("/cwd")),
            PathBuf::from("/a/c/x.3dm")
        );
        assert_eq!(
            normalize_path(Path::new("/../../x.3dm"), Path::new("/cwd")),
            PathBuf::from("/x.3dm")
        );
        #[cfg(windows)]
        {
            assert_eq!(
                normalize_path(Path::new(r"C:\a\..\a\x.3dm"), Path::new(r"D:\work")),
                PathBuf::from(r"C:\a\x.3dm")
            );
            assert_eq!(
                normalize_path(Path::new(r"C:\..\..\x.3dm"), Path::new(r"D:\work")),
                PathBuf::from(r"C:\x.3dm")
            );
            assert_eq!(
                normalize_path(
                    Path::new(r"\\server\share\dir\..\file.3dm"),
                    Path::new(r"C:\work")
                ),
                PathBuf::from(r"\\server\share\file.3dm")
            );
        }
    }
}
