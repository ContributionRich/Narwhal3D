// SPDX-License-Identifier: GPL-3.0-or-later

//! Native PDF / PDF-compatible Illustrator vector import (no external programs).
//!
//! Parses the PDF file structure itself (classic xref tables, xref streams, object
//! streams, incremental updates, and a bounded object-scan recovery for a broken
//! xref), decodes Flate/LZW/ASCIIHex/ASCII85/RunLength streams, walks the page
//! tree (inherited Resources/MediaBox/CropBox/Rotate) and interprets the painting
//! path operators `m l c v y h re`, the CTM (`cm`, `q`/`Q`) and form XObjects.
//!
//! Geometry is EXACT: a PDF cubic segment becomes one degree-3 Bezier span whose
//! control points are the operand coordinates mapped through the affine CTM and the
//! page-to-model scale (an affine map of a Bezier is the Bezier of the mapped
//! points). Straight subpaths become polylines. Nothing is sampled or flattened.
//!
//! The result is the same `SVGI` import plan the SVG importer emits, prefixed by a
//! `PDFI` header carrying the page count, so the host adapter reuses one decoder.
//!
//! Semantics follow the former Inkscape/Poppler route (OURS where noted):
//! * text is not imported (`BT`..`ET` show operators are counted as skipped);
//! * filled paths import as their boundary paths; unpainted paths (`n`, clip-only)
//!   are not imported; clip operators are counted;
//! * page geometry is measured from the CropBox origin (MediaBox when absent),
//!   1 pt = 25.4/72 mm, y up; `/Rotate` is applied;
//! * every page is placed above the previous one (offset by the page height);
//! * encrypted PDFs are refused by name.

use std::collections::{HashMap, HashSet};

use crate::svg_import::{encode_plan, BaseNameId, PlanGeometry, PlanItem, SvgImportPlan};

const PDF_IMPORT_ABI_VERSION: u32 = 1;
const PDF_PLAN_MAGIC: &[u8; 8] = b"PDFI\0\0\0\x01";

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_NOT_PDF: i32 = -3;
pub const ERR_ENCRYPTED: i32 = -4;
pub const ERR_MALFORMED: i32 = -5;
pub const ERR_LIMIT: i32 = -6;
pub const ERR_NO_PAGES: i32 = -7;
pub const ERR_UNSUPPORTED: i32 = -8;
pub const ERR_LEGACY_POSTSCRIPT: i32 = -9;

const MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;
const MAX_STREAM_BYTES: usize = 256 * 1024 * 1024;
const MAX_TOTAL_DECODED: usize = 1024 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
const MAX_ITEMS: usize = 500_000;
const MAX_PAGES: usize = 10_000;
const MAX_DEPTH: usize = 64;
const MAX_OPERANDS: usize = 4096;

pub const PT_MM: f64 = 25.4 / 72.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfImportError {
    NotPdf,
    Encrypted,
    Malformed(&'static str),
    Limit,
    NoPages,
    Unsupported(&'static str),
    LegacyPostScript,
    Input,
}

impl PdfImportError {
    pub fn code(self) -> i32 {
        match self {
            Self::NotPdf => ERR_NOT_PDF,
            Self::Encrypted => ERR_ENCRYPTED,
            Self::Malformed(_) => ERR_MALFORMED,
            Self::Limit => ERR_LIMIT,
            Self::NoPages => ERR_NO_PAGES,
            Self::Unsupported(_) => ERR_UNSUPPORTED,
            Self::LegacyPostScript => ERR_LEGACY_POSTSCRIPT,
            Self::Input => ERR_INPUT,
        }
    }
}

type R<T> = Result<T, PdfImportError>;

fn bad<T>(why: &'static str) -> R<T> {
    Err(PdfImportError::Malformed(why))
}

// ---------------------------------------------------------------------------
// Objects and lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Obj {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Name(Vec<u8>),
    Str(Vec<u8>),
    Array(Vec<Obj>),
    Dict(Dict),
    Stream(Dict, usize, usize),
    Ref(u32, u16),
    /// A content-stream operator keyword (never produced by object parsing).
    Op(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Dict(pub Vec<(Vec<u8>, Obj)>);

impl Dict {
    pub fn get(&self, key: &[u8]) -> Option<&Obj> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

impl Obj {
    fn num(&self) -> Option<f64> {
        match *self {
            Obj::Int(i) => Some(i as f64),
            Obj::Real(r) => Some(r),
            _ => None,
        }
    }
    fn int(&self) -> Option<i64> {
        match *self {
            Obj::Int(i) => Some(i),
            Obj::Real(r) if r.fract() == 0.0 && r.abs() < 9e15 => Some(r as i64),
            _ => None,
        }
    }
    fn name(&self) -> Option<&[u8]> {
        match self {
            Obj::Name(n) => Some(n),
            _ => None,
        }
    }
}

fn is_ws(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}
fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}
fn is_regular(b: u8) -> bool {
    !is_ws(b) && !is_delim(b)
}

struct Lexer<'a> {
    s: &'a [u8],
    p: usize,
    /// Base offset of `s` within the file (streams are stored as file ranges).
    base: usize,
}

impl<'a> Lexer<'a> {
    fn new(s: &'a [u8], p: usize) -> Self {
        Lexer { s, p, base: 0 }
    }

    fn skip_ws(&mut self) {
        while self.p < self.s.len() {
            let b = self.s[self.p];
            if is_ws(b) {
                self.p += 1;
            } else if b == b'%' {
                while self.p < self.s.len() && !matches!(self.s[self.p], b'\r' | b'\n') {
                    self.p += 1;
                }
            } else {
                break;
            }
        }
    }

    fn regular_token(&mut self) -> &'a [u8] {
        let start = self.p;
        while self.p < self.s.len() && is_regular(self.s[self.p]) {
            self.p += 1;
        }
        &self.s[start..self.p]
    }

    fn peek_keyword(&mut self) -> &'a [u8] {
        self.skip_ws();
        let save = self.p;
        let t = self.regular_token();
        self.p = save;
        t
    }

    fn literal_string(&mut self) -> R<Vec<u8>> {
        // At '('.
        self.p += 1;
        let mut depth = 1usize;
        let mut out = Vec::new();
        while self.p < self.s.len() {
            let b = self.s[self.p];
            self.p += 1;
            match b {
                b'(' => {
                    depth += 1;
                    out.push(b);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(out);
                    }
                    out.push(b);
                }
                b'\\' => {
                    let Some(&e) = self.s.get(self.p) else { break };
                    self.p += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if self.s.get(self.p) == Some(&b'\n') {
                                self.p += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = u32::from(e - b'0');
                            for _ in 0..2 {
                                match self.s.get(self.p) {
                                    Some(&d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.p += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push((v & 0xFF) as u8);
                        }
                        other => out.push(other),
                    }
                }
                _ => out.push(b),
            }
        }
        bad("unterminated string")
    }

    fn hex_string(&mut self) -> R<Vec<u8>> {
        // At '<' (not '<<').
        self.p += 1;
        let mut out = Vec::new();
        let mut hi: Option<u8> = None;
        while self.p < self.s.len() {
            let b = self.s[self.p];
            self.p += 1;
            if b == b'>' {
                if let Some(h) = hi {
                    out.push(h << 4);
                }
                return Ok(out);
            }
            if is_ws(b) {
                continue;
            }
            let Some(v) = hexval(b) else {
                return bad("bad hex string");
            };
            match hi.take() {
                None => hi = Some(v),
                Some(h) => out.push((h << 4) | v),
            }
        }
        bad("unterminated hex string")
    }

    fn name(&mut self) -> Vec<u8> {
        // At '/'.
        self.p += 1;
        let raw = self.regular_token();
        let mut out = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'#' && i + 2 < raw.len() {
                if let (Some(h), Some(l)) = (hexval(raw[i + 1]), hexval(raw[i + 2])) {
                    out.push((h << 4) | l);
                    i += 3;
                    continue;
                }
            }
            out.push(raw[i]);
            i += 1;
        }
        out
    }

    /// Parse one object. `ops` makes bare keywords operators (content streams);
    /// otherwise `R` references and `stream` bodies are recognised.
    fn object(&mut self, ops: bool, depth: usize) -> R<Option<Obj>> {
        if depth > MAX_DEPTH {
            return Err(PdfImportError::Limit);
        }
        self.skip_ws();
        let Some(&b) = self.s.get(self.p) else {
            return Ok(None);
        };
        Ok(Some(match b {
            b'/' => Obj::Name(self.name()),
            b'(' => Obj::Str(self.literal_string()?),
            b'<' => {
                if self.s.get(self.p + 1) == Some(&b'<') {
                    self.p += 2;
                    let d = self.dict_body(ops, depth)?;
                    if !ops {
                        return self.maybe_stream(d).map(Some);
                    }
                    Obj::Dict(d)
                } else {
                    Obj::Str(self.hex_string()?)
                }
            }
            b'[' => {
                self.p += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    match self.s.get(self.p) {
                        None => return bad("unterminated array"),
                        Some(b']') => {
                            self.p += 1;
                            break;
                        }
                        _ => {}
                    }
                    match self.object(ops, depth + 1)? {
                        Some(o) => items.push(o),
                        None => return bad("unterminated array"),
                    }
                    if items.len() > 1_000_000 {
                        return Err(PdfImportError::Limit);
                    }
                }
                Obj::Array(items)
            }
            b']' | b'>' | b')' | b'{' | b'}' => {
                self.p += 1;
                if ops {
                    Obj::Op(vec![b])
                } else {
                    return bad("unexpected delimiter");
                }
            }
            _ => {
                let tok = self.regular_token();
                if tok.is_empty() {
                    self.p += 1;
                    return bad("unexpected byte");
                }
                if let Some(n) = parse_number(tok) {
                    if !ops {
                        if let Obj::Int(num) = n {
                            // Possible "num gen R".
                            let save = self.p;
                            self.skip_ws();
                            let gen_tok = self.regular_token();
                            if let Some(Obj::Int(g)) = parse_number(gen_tok) {
                                self.skip_ws();
                                if self.s.get(self.p) == Some(&b'R')
                                    && self.s.get(self.p + 1).is_none_or(|&c| !is_regular(c))
                                {
                                    self.p += 1;
                                    if (0..=u32::MAX as i64).contains(&num)
                                        && (0..=u16::MAX as i64).contains(&g)
                                    {
                                        return Ok(Some(Obj::Ref(num as u32, g as u16)));
                                    }
                                    return Ok(Some(Obj::Null));
                                }
                            }
                            self.p = save;
                        }
                    }
                    n
                } else {
                    match tok {
                        b"true" => Obj::Bool(true),
                        b"false" => Obj::Bool(false),
                        b"null" => Obj::Null,
                        _ if ops => Obj::Op(tok.to_vec()),
                        _ => return bad("unexpected keyword"),
                    }
                }
            }
        }))
    }

    fn dict_body(&mut self, ops: bool, depth: usize) -> R<Dict> {
        let mut d = Dict::default();
        loop {
            self.skip_ws();
            match self.s.get(self.p) {
                None => return bad("unterminated dictionary"),
                Some(b'>') => {
                    if self.s.get(self.p + 1) == Some(&b'>') {
                        self.p += 2;
                        return Ok(d);
                    }
                    return bad("bad dictionary end");
                }
                Some(b'/') => {
                    let k = self.name();
                    let v = match self.object(ops, depth + 1)? {
                        Some(v) => v,
                        None => return bad("unterminated dictionary"),
                    };
                    if d.0.len() > 100_000 {
                        return Err(PdfImportError::Limit);
                    }
                    d.0.push((k, v));
                }
                _ => {
                    // Tolerate junk: skip one object.
                    if self.object(ops, depth + 1)?.is_none() {
                        return bad("unterminated dictionary");
                    }
                }
            }
        }
    }

    fn maybe_stream(&mut self, d: Dict) -> R<Obj> {
        let save = self.p;
        if self.peek_keyword() != b"stream" {
            self.p = save;
            return Ok(Obj::Dict(d));
        }
        self.skip_ws();
        self.p += 6;
        if self.s.get(self.p) == Some(&b'\r') {
            self.p += 1;
        }
        if self.s.get(self.p) == Some(&b'\n') {
            self.p += 1;
        }
        // The body range; /Length may be indirect, resolved later by the document.
        let start = self.p;
        Ok(Obj::Stream(d, self.base + start, usize::MAX))
    }
}

fn hexval(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_number(t: &[u8]) -> Option<Obj> {
    if t.is_empty() {
        return None;
    }
    let first = t[0];
    if !(first.is_ascii_digit() || matches!(first, b'+' | b'-' | b'.')) {
        return None;
    }
    if !t[1..]
        .iter()
        .all(|&c| c.is_ascii_digit() || c == b'.' || c == b'-')
    {
        return None;
    }
    let s = std::str::from_utf8(t).ok()?;
    if !s.contains('.') {
        if let Ok(i) = s.parse::<i64>() {
            return Some(Obj::Int(i));
        }
    }
    // PDF reals have no exponent; tolerate "--5" / "5-" style junk as 0 like readers do.
    let cleaned: String = {
        let (sign, rest) = match s.as_bytes()[0] {
            b'-' => ("-", s.trim_start_matches(['-', '+'])),
            b'+' => ("", s.trim_start_matches(['-', '+'])),
            _ => ("", s),
        };
        let rest: String = rest.chars().filter(|c| *c != '-').collect();
        format!("{sign}{rest}")
    };
    match cleaned.parse::<f64>() {
        Ok(v) if v.is_finite() => Some(Obj::Real(v)),
        _ if cleaned.trim_start_matches('-') == "." || cleaned.is_empty() => Some(Obj::Real(0.0)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Filters
// ---------------------------------------------------------------------------

fn inflate(data: &[u8], limit: usize) -> R<Vec<u8>> {
    use flate2::{Decompress, FlushDecompress, Status};
    let mut d = Decompress::new(
        data.len() >= 2
            && (u16::from(data[0]) << 8 | u16::from(data[1])) % 31 == 0
            && data[0] & 0x0F == 8,
    );
    let mut out: Vec<u8> = Vec::with_capacity(data.len().saturating_mul(4).min(limit).max(64));
    loop {
        if out.len() == out.capacity() {
            if out.len() >= limit {
                return Err(PdfImportError::Limit);
            }
            out.reserve((out.len()).max(4096).min(limit - out.len()));
        }
        let before_in = d.total_in();
        let before_out = d.total_out();
        let consumed = before_in as usize;
        let status = d.decompress_vec(
            &data[consumed.min(data.len())..],
            &mut out,
            FlushDecompress::Finish,
        );
        match status {
            Ok(Status::StreamEnd) => return Ok(out),
            Ok(_) => {
                if d.total_in() == before_in
                    && d.total_out() == before_out
                    && out.len() < out.capacity()
                {
                    // Truncated stream (common in the wild): keep what decoded.
                    return Ok(out);
                }
            }
            // A corrupt tail after good data: readers keep the decoded prefix.
            Err(_) if !out.is_empty() => return Ok(out),
            Err(_) => return bad("corrupt Flate stream"),
        }
    }
}

fn lzw(data: &[u8], early: bool, limit: usize) -> R<Vec<u8>> {
    let mut out = Vec::new();
    let mut table: Vec<Vec<u8>> = Vec::new();
    let reset = |t: &mut Vec<Vec<u8>>| {
        t.clear();
        for i in 0..256u16 {
            t.push(vec![i as u8]);
        }
        t.push(Vec::new());
        t.push(Vec::new());
    };
    reset(&mut table);
    let mut width = 9u32;
    let mut buf = 0u32;
    let mut bits = 0u32;
    let mut prev: Option<Vec<u8>> = None;
    let mut i = 0;
    loop {
        while bits < width {
            let Some(&b) = data.get(i) else {
                return Ok(out);
            };
            i += 1;
            buf = (buf << 8) | u32::from(b);
            bits += 8;
        }
        let code = ((buf >> (bits - width)) & ((1 << width) - 1)) as usize;
        bits -= width;
        if code == 256 {
            reset(&mut table);
            width = 9;
            prev = None;
            continue;
        }
        if code == 257 {
            return Ok(out);
        }
        let entry = if code < table.len() {
            table[code].clone()
        } else if let Some(p) = &prev {
            let mut e = p.clone();
            e.push(p[0]);
            e
        } else {
            return bad("bad LZW code");
        };
        out.extend_from_slice(&entry);
        if out.len() > limit {
            return Err(PdfImportError::Limit);
        }
        if let Some(p) = prev {
            let mut e = p;
            e.push(entry[0]);
            if table.len() < 4096 {
                table.push(e);
            }
        }
        let next = table.len() + usize::from(early);
        width = if next >= 2048 {
            12
        } else if next >= 1024 {
            11
        } else if next >= 512 {
            10
        } else {
            9
        };
        prev = Some(entry);
    }
}

fn ascii_hex(data: &[u8]) -> R<Vec<u8>> {
    let mut out = Vec::new();
    let mut hi = None;
    for &b in data {
        if b == b'>' {
            break;
        }
        if is_ws(b) {
            continue;
        }
        let Some(v) = hexval(b) else {
            return bad("bad ASCIIHex");
        };
        match hi.take() {
            None => hi = Some(v),
            Some(h) => out.push((h << 4) | v),
        }
    }
    if let Some(h) = hi {
        out.push(h << 4);
    }
    Ok(out)
}

fn ascii85(data: &[u8]) -> R<Vec<u8>> {
    let mut out = Vec::new();
    let mut group = [0u8; 5];
    let mut n = 0;
    let mut i = 0;
    if data.starts_with(b"<~") {
        i = 2;
    }
    while i < data.len() {
        let b = data[i];
        i += 1;
        if is_ws(b) {
            continue;
        }
        if b == b'~' {
            break;
        }
        if b == b'z' && n == 0 {
            out.extend_from_slice(&[0; 4]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return bad("bad ASCII85");
        }
        group[n] = b - b'!';
        n += 1;
        if n == 5 {
            let v = group.iter().fold(0u64, |a, &d| a * 85 + u64::from(d));
            if v > u64::from(u32::MAX) {
                return bad("bad ASCII85");
            }
            out.extend_from_slice(&(v as u32).to_be_bytes());
            n = 0;
        }
    }
    if n > 1 {
        for g in group.iter_mut().skip(n) {
            *g = 84;
        }
        let v = group.iter().fold(0u64, |a, &d| a * 85 + u64::from(d));
        out.extend_from_slice(&(v as u32).to_be_bytes()[..n - 1]);
    }
    Ok(out)
}

fn run_length(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let l = data[i];
        i += 1;
        if l == 128 {
            break;
        }
        if l < 128 {
            let n = usize::from(l) + 1;
            out.extend_from_slice(&data[i..(i + n).min(data.len())]);
            i += n;
        } else if let Some(&b) = data.get(i) {
            out.extend(std::iter::repeat_n(b, 257 - usize::from(l)));
            i += 1;
        }
    }
    out
}

fn predictor(data: Vec<u8>, parms: Option<&Dict>) -> R<Vec<u8>> {
    let Some(p) = parms else { return Ok(data) };
    let pred = p.get(b"Predictor").and_then(Obj::int).unwrap_or(1);
    if pred <= 1 {
        return Ok(data);
    }
    let colors = p
        .get(b"Colors")
        .and_then(Obj::int)
        .unwrap_or(1)
        .clamp(1, 32) as usize;
    let bpc = p
        .get(b"BitsPerComponent")
        .and_then(Obj::int)
        .unwrap_or(8)
        .clamp(1, 16) as usize;
    let columns = p
        .get(b"Columns")
        .and_then(Obj::int)
        .unwrap_or(1)
        .clamp(1, 1 << 20) as usize;
    let bpp = (colors * bpc).div_ceil(8).max(1);
    let row = (colors * bpc * columns).div_ceil(8);
    if pred == 2 {
        if bpc != 8 {
            return Err(PdfImportError::Unsupported(
                "TIFF predictor with non-8-bit samples",
            ));
        }
        let mut out = data;
        for r in out.chunks_mut(row) {
            for i in bpp..r.len() {
                r[i] = r[i].wrapping_add(r[i - bpp]);
            }
        }
        return Ok(out);
    }
    // PNG predictors: each row is prefixed by its filter type byte.
    let mut out = Vec::with_capacity(data.len());
    let mut prev = vec![0u8; row];
    for chunk in data.chunks(row + 1) {
        if chunk.len() < 2 {
            break;
        }
        let ft = chunk[0];
        let mut cur = chunk[1..].to_vec();
        cur.resize(row, 0);
        for i in 0..row {
            let a = if i >= bpp { cur[i - bpp] } else { 0 };
            let b = prev[i];
            let c = if i >= bpp { prev[i - bpp] } else { 0 };
            cur[i] = match ft {
                0 => cur[i],
                1 => cur[i].wrapping_add(a),
                2 => cur[i].wrapping_add(b),
                3 => cur[i].wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => {
                    let p = i16::from(a) + i16::from(b) - i16::from(c);
                    let (pa, pb, pc) = (
                        (p - i16::from(a)).abs(),
                        (p - i16::from(b)).abs(),
                        (p - i16::from(c)).abs(),
                    );
                    let pr = if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    };
                    cur[i].wrapping_add(pr)
                }
                _ => return bad("bad PNG predictor"),
            };
        }
        out.extend_from_slice(&cur);
        prev = cur;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Document
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum XrefEntry {
    Offset(usize),
    InStream(u32, u32),
}

/// A decoded object stream and its (object number, offset) table.
type ObjStm = (Vec<u8>, Vec<(u32, usize)>);

pub struct Document<'a> {
    data: &'a [u8],
    xref: HashMap<u32, XrefEntry>,
    trailer: Dict,
    cache: HashMap<u32, Obj>,
    objstm_cache: HashMap<u32, ObjStm>,
    decoded_total: usize,
    resolving: HashSet<u32>,
}

fn find_last(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .rev()
        .find(|&i| &hay[i..i + needle.len()] == needle)
}

fn find_from(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from >= hay.len() || needle.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

impl<'a> Document<'a> {
    pub fn open(data: &'a [u8]) -> R<Self> {
        if data.len() > MAX_INPUT_BYTES {
            return Err(PdfImportError::Limit);
        }
        let head = &data[..data.len().min(1024)];
        let Some(hdr) = find_from(head, 0, b"%PDF-") else {
            if head.starts_with(b"%!PS") || find_from(head, 0, b"%!PS-Adobe").is_some() {
                return Err(PdfImportError::LegacyPostScript);
            }
            return Err(PdfImportError::NotPdf);
        };
        // Offsets are relative to the header when junk precedes it (as readers do).
        let data = &data[hdr..];
        let mut doc = Document {
            data,
            xref: HashMap::new(),
            trailer: Dict::default(),
            cache: HashMap::new(),
            objstm_cache: HashMap::new(),
            decoded_total: 0,
            resolving: HashSet::new(),
        };
        if doc.load_xref_chain().is_err() || doc.trailer.get(b"Root").is_none() {
            doc.reconstruct()?;
        }
        if doc.trailer.get(b"Encrypt").is_some_and(|e| *e != Obj::Null) {
            return Err(PdfImportError::Encrypted);
        }
        Ok(doc)
    }

    fn load_xref_chain(&mut self) -> R<()> {
        let tail_start = self.data.len().saturating_sub(4096);
        let Some(sx) = find_last(&self.data[tail_start..], b"startxref") else {
            return bad("no startxref");
        };
        let mut lx = Lexer::new(self.data, tail_start + sx + 9);
        let Some(Obj::Int(mut off)) = lx.object(true, 0)? else {
            return bad("bad startxref");
        };
        let mut seen = HashSet::new();
        let mut first = true;
        loop {
            if off < 0 || off as usize >= self.data.len() || !seen.insert(off) || seen.len() > 1000
            {
                if first {
                    return bad("bad xref offset");
                }
                break;
            }
            let trailer = self.load_xref_section(off as usize)?;
            if first {
                self.trailer = trailer.clone();
                first = false;
            }
            if let Some(x) = trailer.get(b"XRefStm").and_then(Obj::int) {
                if x >= 0 && (x as usize) < self.data.len() && seen.insert(x) {
                    let _ = self.load_xref_section(x as usize);
                }
            }
            match trailer.get(b"Prev").and_then(Obj::int) {
                Some(p) => off = p,
                None => break,
            }
        }
        Ok(())
    }

    fn set_entry(&mut self, num: u32, e: XrefEntry) {
        // Newer sections are read first, so the first entry wins.
        self.xref.entry(num).or_insert(e);
    }

    fn load_xref_section(&mut self, off: usize) -> R<Dict> {
        let mut lx = Lexer::new(self.data, off);
        if lx.peek_keyword() == b"xref" {
            lx.skip_ws();
            lx.p += 4;
            let mut free: HashSet<u32> = HashSet::new();
            loop {
                let kw = lx.peek_keyword();
                if kw == b"trailer" {
                    lx.skip_ws();
                    lx.p += 7;
                    let Some(Obj::Dict(t)) = lx.object(false, 0)? else {
                        return bad("bad trailer");
                    };
                    for n in free {
                        self.xref.entry(n).or_insert(XrefEntry::Offset(usize::MAX));
                    }
                    return Ok(t);
                }
                let (Some(Obj::Int(start)), Some(Obj::Int(count))) =
                    (lx.object(true, 0)?, lx.object(true, 0)?)
                else {
                    return bad("bad xref subsection");
                };
                if start < 0 || !(0..=10_000_000).contains(&count) {
                    return bad("bad xref subsection");
                }
                for i in 0..count {
                    lx.skip_ws();
                    let f1 = lx.regular_token();
                    lx.skip_ws();
                    let _gen = lx.regular_token();
                    lx.skip_ws();
                    let kind = lx.regular_token();
                    let n = (start + i) as u32;
                    let o: usize = std::str::from_utf8(f1)
                        .ok()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                    match kind {
                        b"n" if o > 0 => self.set_entry(n, XrefEntry::Offset(o)),
                        b"n" | b"f" => {
                            free.insert(n);
                        }
                        _ => return bad("bad xref entry"),
                    }
                }
            }
        }
        // Cross-reference stream: "N G obj << /Type /XRef ... >> stream".
        let (_, obj) = self.parse_indirect_at(off)?;
        let Obj::Stream(d, ..) = &obj else {
            return bad("xref is neither a table nor a stream");
        };
        let d = d.clone();
        let body = self.stream_data(&obj)?;
        let w: Vec<usize> = match d.get(b"W") {
            Some(Obj::Array(a)) if a.len() == 3 => a
                .iter()
                .map(|v| v.int().unwrap_or(-1).clamp(-1, 8) as usize)
                .collect(),
            _ => return bad("xref stream /W"),
        };
        if w.iter().any(|&x| x > 8) {
            return bad("xref stream /W");
        }
        let size = d.get(b"Size").and_then(Obj::int).unwrap_or(0);
        let index: Vec<i64> = match d.get(b"Index") {
            Some(Obj::Array(a)) => a.iter().filter_map(Obj::int).collect(),
            _ => vec![0, size],
        };
        let rec = w[0] + w[1] + w[2];
        if rec == 0 {
            return bad("xref stream /W");
        }
        let field = |b: &[u8]| b.iter().fold(0u64, |a, &x| (a << 8) | u64::from(x));
        let mut pos = 0usize;
        for pair in index.chunks(2) {
            if pair.len() != 2 || pair[0] < 0 || pair[1] < 0 {
                return bad("xref stream /Index");
            }
            for i in 0..pair[1] {
                if pos + rec > body.len() {
                    break;
                }
                let r = &body[pos..pos + rec];
                pos += rec;
                let t = if w[0] == 0 { 1 } else { field(&r[..w[0]]) };
                let f2 = field(&r[w[0]..w[0] + w[1]]);
                let f3 = field(&r[w[0] + w[1]..]);
                let n = (pair[0] + i) as u32;
                match t {
                    0 => {
                        self.xref.entry(n).or_insert(XrefEntry::Offset(usize::MAX));
                    }
                    1 => self.set_entry(n, XrefEntry::Offset(f2 as usize)),
                    2 => self.set_entry(n, XrefEntry::InStream(f2 as u32, f3 as u32)),
                    _ => {}
                }
            }
        }
        Ok(d)
    }

    /// Recover from a missing/broken xref by scanning for "N G obj".
    fn reconstruct(&mut self) -> R<()> {
        self.xref.clear();
        let d = self.data;
        let mut i = 0;
        let mut trailer: Option<Dict> = None;
        while let Some(at) = find_from(d, i, b"obj") {
            i = at + 3;
            if d.get(at + 3).is_some_and(|&c| is_regular(c)) {
                continue;
            }
            // Walk back over "N G ".
            let mut j = at;
            while j > 0 && is_ws(d[j - 1]) {
                j -= 1;
            }
            let ge = j;
            while j > 0 && d[j - 1].is_ascii_digit() {
                j -= 1;
            }
            if j == ge {
                continue;
            }
            while j > 0 && is_ws(d[j - 1]) {
                j -= 1;
            }
            let ne = j;
            while j > 0 && d[j - 1].is_ascii_digit() {
                j -= 1;
            }
            if j == ne || (j > 0 && is_regular(d[j - 1])) {
                continue;
            }
            let Ok(n) = std::str::from_utf8(&d[j..ne]).unwrap_or("x").parse::<u32>() else {
                continue;
            };
            self.xref.insert(n, XrefEntry::Offset(j));
        }
        // Trailers (classic) or xref streams supply /Root; else find a /Catalog.
        let mut k = 0;
        while let Some(at) = find_from(d, k, b"trailer") {
            k = at + 7;
            let mut lx = Lexer::new(d, k);
            if let Ok(Some(Obj::Dict(t))) = lx.object(false, 0) {
                if t.get(b"Root").is_some() {
                    trailer = Some(t);
                }
            }
        }
        let nums: Vec<u32> = self.xref.keys().copied().collect();
        for n in nums {
            if let Ok(Obj::Stream(sd, ..)) = self.get(n) {
                if sd.get(b"Type").and_then(Obj::name) == Some(b"ObjStm") {
                    if let Ok((_, list)) = self.objstm(n) {
                        for (on, idx) in list.iter().enumerate().map(|(i, (o, _))| (*o, i)) {
                            self.xref
                                .entry(on)
                                .or_insert(XrefEntry::InStream(n, idx as u32));
                        }
                    }
                }
                if sd.get(b"Type").and_then(Obj::name) == Some(b"XRef") && sd.get(b"Root").is_some()
                {
                    trailer.get_or_insert(sd);
                }
            }
        }
        self.cache.clear();
        if trailer.is_none() {
            let nums: Vec<u32> = self.xref.keys().copied().collect();
            for n in nums {
                if let Ok(Obj::Dict(dd)) = self.get(n) {
                    if dd.get(b"Type").and_then(Obj::name) == Some(b"Catalog") {
                        trailer = Some(Dict(vec![(b"Root".to_vec(), Obj::Ref(n, 0))]));
                        break;
                    }
                }
            }
        }
        match trailer {
            Some(t) => {
                self.trailer = t;
                Ok(())
            }
            None => bad("no document catalog"),
        }
    }

    fn parse_indirect_at(&mut self, off: usize) -> R<(u32, Obj)> {
        let mut lx = Lexer::new(self.data, off);
        let (Some(Obj::Int(n)), Some(Obj::Int(_g))) = (lx.object(true, 0)?, lx.object(true, 0)?)
        else {
            return bad("bad indirect object header");
        };
        if lx.peek_keyword() != b"obj" {
            return bad("missing obj keyword");
        }
        lx.skip_ws();
        lx.p += 3;
        let Some(o) = lx.object(false, 0)? else {
            return bad("empty object");
        };
        let o = match o {
            Obj::Stream(d, start, _) => {
                let len = self.length_of(&d);
                let end = match len {
                    Some(l)
                        if start.checked_add(l).is_some_and(|e| e <= self.data.len())
                            && Lexer::new(self.data, start + l)
                                .peek_keyword()
                                .starts_with(b"endstream") =>
                    {
                        start + l
                    }
                    _ => {
                        // Bad /Length: scan for endstream.
                        let Some(e) = find_from(self.data, start, b"endstream") else {
                            return bad("unterminated stream");
                        };
                        let mut e = e;
                        if e > start && self.data[e - 1] == b'\n' {
                            e -= 1;
                        }
                        if e > start && self.data[e - 1] == b'\r' {
                            e -= 1;
                        }
                        e
                    }
                };
                Obj::Stream(d, start, end)
            }
            other => other,
        };
        Ok((n as u32, o))
    }

    fn length_of(&mut self, d: &Dict) -> Option<usize> {
        match d.get(b"Length")? {
            Obj::Int(i) if *i >= 0 => Some(*i as usize),
            Obj::Ref(n, _) => {
                let n = *n;
                if self.resolving.contains(&n) {
                    return None;
                }
                match self.get(n).ok()? {
                    Obj::Int(i) if i >= 0 => Some(i as usize),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn objstm(&mut self, n: u32) -> R<ObjStm> {
        if let Some(c) = self.objstm_cache.get(&n) {
            return Ok(c.clone());
        }
        let s = self.get(n)?;
        let Obj::Stream(d, ..) = &s else {
            return bad("object stream is not a stream");
        };
        let count = d
            .get(b"N")
            .and_then(Obj::int)
            .unwrap_or(0)
            .clamp(0, 1_000_000) as usize;
        let first = d.get(b"First").and_then(Obj::int).unwrap_or(0).max(0) as usize;
        let body = self.stream_data(&s)?;
        let mut lx = Lexer::new(&body, 0);
        let mut list = Vec::with_capacity(count);
        for _ in 0..count {
            let (Some(Obj::Int(on)), Some(Obj::Int(o))) =
                (lx.object(true, 0)?, lx.object(true, 0)?)
            else {
                break;
            };
            list.push((on.max(0) as u32, first.saturating_add(o.max(0) as usize)));
        }
        self.objstm_cache.insert(n, (body.clone(), list.clone()));
        Ok((body, list))
    }

    pub fn get(&mut self, n: u32) -> R<Obj> {
        if let Some(o) = self.cache.get(&n) {
            return Ok(o.clone());
        }
        if !self.resolving.insert(n) || self.resolving.len() > MAX_DEPTH {
            self.resolving.remove(&n);
            return Ok(Obj::Null);
        }
        let r = self.get_uncached(n);
        self.resolving.remove(&n);
        let o = r?;
        self.cache.insert(n, o.clone());
        Ok(o)
    }

    fn get_uncached(&mut self, n: u32) -> R<Obj> {
        match self.xref.get(&n).copied() {
            None | Some(XrefEntry::Offset(usize::MAX)) => Ok(Obj::Null),
            Some(XrefEntry::Offset(off)) => match self.parse_indirect_at(off) {
                Ok((got, o)) if got == n => Ok(o),
                _ => Ok(Obj::Null),
            },
            Some(XrefEntry::InStream(s, idx)) => {
                if s == n {
                    return Ok(Obj::Null);
                }
                let (body, list) = self.objstm(s)?;
                let Some(&(on, off)) = list
                    .get(idx as usize)
                    .filter(|(on, _)| *on == n)
                    .or_else(|| list.iter().find(|(on, _)| *on == n))
                else {
                    return Ok(Obj::Null);
                };
                let _ = on;
                let mut lx = Lexer::new(&body, off.min(body.len()));
                Ok(lx.object(false, 0)?.unwrap_or(Obj::Null))
            }
        }
    }

    pub fn resolve(&mut self, o: &Obj) -> R<Obj> {
        let mut cur = o.clone();
        for _ in 0..MAX_DEPTH {
            match cur {
                Obj::Ref(n, _) => cur = self.get(n)?,
                other => return Ok(other),
            }
        }
        Ok(Obj::Null)
    }

    fn resolve_dict(&mut self, o: Option<&Obj>) -> R<Option<Dict>> {
        let Some(o) = o else { return Ok(None) };
        Ok(match self.resolve(o)? {
            Obj::Dict(d) | Obj::Stream(d, ..) => Some(d),
            _ => None,
        })
    }

    /// Decode a stream's data through its filter chain.
    pub fn stream_data(&mut self, s: &Obj) -> R<Vec<u8>> {
        let Obj::Stream(d, start, end) = s else {
            return bad("not a stream");
        };
        if *end == usize::MAX || *start > *end || *end > self.data.len() {
            return bad("stream range");
        }
        let mut data = self.data[*start..*end].to_vec();
        let filters: Vec<Obj> = match d.get(b"Filter").map(|f| self.resolve(f)).transpose()? {
            None | Some(Obj::Null) => vec![],
            Some(Obj::Array(a)) => a.iter().map(|x| self.resolve(x)).collect::<R<_>>()?,
            Some(other) => vec![other],
        };
        let parms: Vec<Option<Dict>> = match d
            .get(b"DecodeParms")
            .or_else(|| d.get(b"DP"))
            .map(|p| self.resolve(p))
            .transpose()?
        {
            Some(Obj::Array(a)) => a
                .iter()
                .map(|x| self.resolve_dict(Some(x)))
                .collect::<R<_>>()?,
            Some(Obj::Dict(pd)) => vec![Some(pd)],
            _ => vec![],
        };
        let remaining = MAX_TOTAL_DECODED
            .saturating_sub(self.decoded_total)
            .min(MAX_STREAM_BYTES);
        for (i, f) in filters.iter().enumerate() {
            let p = parms.get(i).and_then(Option::as_ref);
            data = match f.name().unwrap_or(b"") {
                b"FlateDecode" | b"Fl" => predictor(inflate(&data, remaining)?, p)?,
                b"LZWDecode" | b"LZW" => {
                    let early = p
                        .and_then(|p| p.get(b"EarlyChange"))
                        .and_then(Obj::int)
                        .unwrap_or(1)
                        != 0;
                    predictor(lzw(&data, early, remaining)?, p)?
                }
                b"ASCIIHexDecode" | b"AHx" => ascii_hex(&data)?,
                b"ASCII85Decode" | b"A85" => ascii85(&data)?,
                b"RunLengthDecode" | b"RL" => run_length(&data),
                b"Crypt" => return Err(PdfImportError::Encrypted),
                _ => return Err(PdfImportError::Unsupported("stream filter")),
            };
            if data.len() > remaining {
                return Err(PdfImportError::Limit);
            }
        }
        self.decoded_total += data.len();
        if self.decoded_total > MAX_TOTAL_DECODED {
            return Err(PdfImportError::Limit);
        }
        Ok(data)
    }

    /// The page dictionaries in document order, with inherited attributes merged.
    pub fn pages(&mut self) -> R<Vec<Dict>> {
        let root = self
            .resolve_dict(self.trailer.get(b"Root").cloned().as_ref())?
            .ok_or(PdfImportError::Malformed("no catalog"))?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(p) = root.get(b"Pages").cloned() {
            self.walk_pages(&p, &Dict::default(), &mut out, &mut seen, 0)?;
        }
        if out.is_empty() {
            return Err(PdfImportError::NoPages);
        }
        Ok(out)
    }

    fn walk_pages(
        &mut self,
        node: &Obj,
        inherited: &Dict,
        out: &mut Vec<Dict>,
        seen: &mut HashSet<u32>,
        depth: usize,
    ) -> R<()> {
        if depth > MAX_DEPTH {
            return Err(PdfImportError::Limit);
        }
        if let Obj::Ref(n, _) = node {
            if !seen.insert(*n) {
                return Ok(());
            }
        }
        let Some(d) = self.resolve_dict(Some(node))? else {
            return Ok(());
        };
        let mut inh = inherited.clone();
        for key in [&b"Resources"[..], b"MediaBox", b"CropBox", b"Rotate"] {
            if let Some(v) = d.get(key) {
                inh.0.retain(|(k, _)| k != key);
                inh.0.push((key.to_vec(), v.clone()));
            }
        }
        let is_tree = d.get(b"Type").and_then(Obj::name) == Some(b"Pages")
            || (d.get(b"Kids").is_some() && d.get(b"Type").and_then(Obj::name) != Some(b"Page"));
        if is_tree {
            let kids = match d.get(b"Kids").map(|k| self.resolve(k)).transpose()? {
                Some(Obj::Array(a)) => a,
                _ => vec![],
            };
            for k in kids {
                self.walk_pages(&k, &inh, out, seen, depth + 1)?;
                if out.len() > MAX_PAGES {
                    return Err(PdfImportError::Limit);
                }
            }
        } else {
            let mut page = d.clone();
            for (k, v) in inh.0 {
                if page.get(&k).is_none() {
                    page.0.push((k, v));
                }
            }
            out.push(page);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Content interpretation
// ---------------------------------------------------------------------------

pub type Mat = [f64; 6];
pub const IDENTITY: Mat = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `a` applied first, then `b` (PDF row-vector convention: p * a * b).
pub fn concat(a: Mat, b: Mat) -> Mat {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

pub fn apply(m: Mat, x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Seg {
    Line(f64, f64),
    Cubic([f64; 6]),
}

#[derive(Debug, Clone, Default)]
struct SubPath {
    start: (f64, f64),
    segs: Vec<Seg>,
    closed: bool,
}

#[derive(Clone)]
struct GState {
    ctm: Mat,
    stroke_rgb: (u8, u8, u8),
    fill_rgb: (u8, u8, u8),
    stroke_n: usize,
    fill_n: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counters {
    pub text_objects: u64,
    pub images: u64,
    pub clipped: u64,
    pub shadings: u64,
}

struct Interp<'d, 'a> {
    doc: &'d mut Document<'a>,
    /// Device (page user space) -> model.
    page_to_model: Mat,
    items: Vec<PlanItem>,
    layers: Vec<(String, (u8, u8, u8))>,
    layer_idx: HashMap<String, i32>,
    counters: Counters,
    form_stack: Vec<u32>,
}

fn to_u8(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn color_from(ops: &[f64], n: usize) -> Option<(u8, u8, u8)> {
    if ops.len() < n {
        return None;
    }
    let o = &ops[ops.len() - n..];
    Some(match n {
        1 => (to_u8(o[0]), to_u8(o[0]), to_u8(o[0])),
        3 => (to_u8(o[0]), to_u8(o[1]), to_u8(o[2])),
        // OURS: naive CMYK -> RGB (Poppler's DeviceCMYK default is the same formula).
        4 => {
            let k = o[3].clamp(0.0, 1.0);
            (
                to_u8((1.0 - o[0].clamp(0.0, 1.0)) * (1.0 - k)),
                to_u8((1.0 - o[1].clamp(0.0, 1.0)) * (1.0 - k)),
                to_u8((1.0 - o[2].clamp(0.0, 1.0)) * (1.0 - k)),
            )
        }
        _ => return None,
    })
}

impl Interp<'_, '_> {
    fn colorspace_n(&mut self, name: &[u8], res: &Dict) -> usize {
        match name {
            b"DeviceGray" | b"G" | b"CalGray" => 1,
            b"DeviceRGB" | b"RGB" | b"CalRGB" | b"Lab" => 3,
            b"DeviceCMYK" | b"CMYK" => 4,
            _ => {
                let cs = res.get(b"ColorSpace").cloned();
                let Ok(Some(csd)) = self.doc.resolve_dict(cs.as_ref()) else {
                    return 0;
                };
                let Some(entry) = csd.get(name).cloned() else {
                    return 0;
                };
                match self.doc.resolve(&entry) {
                    Ok(Obj::Name(n)) => self.colorspace_n(&n, &Dict::default()),
                    Ok(Obj::Array(a)) => match a.first().and_then(Obj::name) {
                        Some(b"ICCBased") => a
                            .get(1)
                            .and_then(|s| self.doc.resolve_dict(Some(s)).ok().flatten())
                            .and_then(|d| d.get(b"N").and_then(Obj::int))
                            .unwrap_or(0)
                            .clamp(0, 4) as usize,
                        Some(b"CalRGB") | Some(b"Lab") => 3,
                        Some(b"CalGray") => 1,
                        _ => 0, // Separation/DeviceN/Pattern/Indexed: colour not mapped (OURS)
                    },
                    _ => 0,
                }
            }
        }
    }

    fn layer_for(&mut self, rgb: (u8, u8, u8)) -> i32 {
        // Same rule as the SVG planner: black stays on the current layer.
        if rgb == (0, 0, 0) {
            return -1;
        }
        let name = format!("Vector #{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2);
        if let Some(&i) = self.layer_idx.get(&name) {
            return i;
        }
        let i = self.layers.len() as i32;
        self.layers.push((name.clone(), rgb));
        self.layer_idx.insert(name, i);
        i
    }

    fn emit(&mut self, path: &[SubPath], ctm: Mat, rgb: (u8, u8, u8)) -> R<()> {
        let page = self.page_to_model;
        for sp in path {
            if sp.segs.is_empty() {
                continue;
            }
            let mut segs = sp.segs.clone();
            if sp.closed {
                let last = match segs.last() {
                    Some(Seg::Line(x, y)) => (*x, *y),
                    Some(Seg::Cubic(c)) => (c[4], c[5]),
                    None => sp.start,
                };
                if last != sp.start {
                    segs.push(Seg::Line(sp.start.0, sp.start.1));
                }
            }
            // Device point first (operand x CTM), then the page-to-model scale: no
            // pre-multiplied matrix, so a scale-free CTM keeps operands bit-exact.
            let mp = |x: f64, y: f64| {
                let (dx, dy) = apply(ctm, x, y);
                apply(page, dx, dy)
            };
            let p0 = mp(sp.start.0, sp.start.1);
            let all_straight = {
                let mut c0 = sp.start;
                segs.iter().all(|s| match *s {
                    Seg::Line(x, y) => {
                        c0 = (x, y);
                        true
                    }
                    Seg::Cubic(c) => {
                        let b = [c0.0, c0.1, c[0], c[1], c[2], c[3], c[4], c[5]];
                        c0 = (c[4], c[5]);
                        crate::svg_import::cubic_is_straight(&b)
                    }
                })
            };
            let geom = if all_straight {
                let mut pts = Vec::with_capacity(segs.len() + 1);
                pts.push(p0);
                for s in &segs {
                    match *s {
                        Seg::Line(x, y) | Seg::Cubic([_, _, _, _, x, y]) => pts.push(mp(x, y)),
                    }
                }
                PlanGeometry::Polyline(pts)
            } else {
                let mut ctrl = Vec::with_capacity(segs.len() * 3 + 1);
                ctrl.push(p0);
                let mut cur = sp.start;
                for s in &segs {
                    match *s {
                        // An exact degree-3 span of a line: handles at 1/3 and 2/3.
                        Seg::Line(x, y) => {
                            let (dx, dy) = (x - cur.0, y - cur.1);
                            ctrl.push(mp(cur.0 + dx / 3.0, cur.1 + dy / 3.0));
                            ctrl.push(mp(cur.0 + 2.0 * dx / 3.0, cur.1 + 2.0 * dy / 3.0));
                            ctrl.push(mp(x, y));
                            cur = (x, y);
                        }
                        Seg::Cubic(c) => {
                            ctrl.push(mp(c[0], c[1]));
                            ctrl.push(mp(c[2], c[3]));
                            ctrl.push(mp(c[4], c[5]));
                            cur = (c[4], c[5]);
                        }
                    }
                }
                PlanGeometry::CubicBezier {
                    closed: sp.closed,
                    ctrl,
                }
            };
            let finite = match &geom {
                PlanGeometry::Polyline(p) | PlanGeometry::CubicBezier { ctrl: p, .. } => {
                    p.iter().all(|q| q.0.is_finite() && q.1.is_finite())
                }
                _ => true,
            };
            if !finite {
                return bad("non-finite coordinate");
            }
            if self.items.len() >= MAX_ITEMS {
                return Err(PdfImportError::Limit);
            }
            let layer_index = self.layer_for(rgb);
            self.items.push(PlanItem {
                geom,
                base_name: BaseNameId::Curve,
                layer_index,
            });
        }
        Ok(())
    }

    fn run(&mut self, content: &[u8], res: &Dict, base: Mat, depth: usize) -> R<()> {
        if depth > 32 {
            return Err(PdfImportError::Limit);
        }
        let mut gs = GState {
            ctm: base,
            stroke_rgb: (0, 0, 0),
            fill_rgb: (0, 0, 0),
            stroke_n: 1,
            fill_n: 1,
        };
        self.run_with(content, res, &mut gs, depth)
    }

    fn run_with(&mut self, content: &[u8], res: &Dict, gs: &mut GState, depth: usize) -> R<()> {
        let mut stack: Vec<GState> = Vec::new();
        let mut operands: Vec<Obj> = Vec::new();
        let mut path: Vec<SubPath> = Vec::new();
        let mut cur: Option<(f64, f64)> = None;
        let mut pending_clip = false;
        let mut in_text = false;
        let mut text_counted = false;
        let mut lx = Lexer::new(content, 0);
        loop {
            let o = match lx.object(true, 0) {
                Ok(Some(o)) => o,
                Ok(None) => break,
                // Malformed token: skip a byte and continue, as viewers do.
                Err(PdfImportError::Limit) => return Err(PdfImportError::Limit),
                Err(_) => {
                    lx.p += 1;
                    operands.clear();
                    continue;
                }
            };
            let Obj::Op(op) = o else {
                if operands.len() >= MAX_OPERANDS {
                    operands.clear();
                }
                operands.push(o);
                continue;
            };
            let nums: Vec<f64> = operands.iter().filter_map(Obj::num).collect();
            let n =
                |k: usize| -> Option<&[f64]> { (nums.len() >= k).then(|| &nums[nums.len() - k..]) };
            match op.as_slice() {
                b"q" if stack.len() < 4096 => stack.push(gs.clone()),
                b"Q" => {
                    if let Some(s) = stack.pop() {
                        *gs = s;
                    }
                }
                b"cm" => {
                    if let Some(v) = n(6) {
                        gs.ctm = concat([v[0], v[1], v[2], v[3], v[4], v[5]], gs.ctm);
                    }
                }
                b"m" => {
                    if let Some(v) = n(2) {
                        path.push(SubPath {
                            start: (v[0], v[1]),
                            segs: vec![],
                            closed: false,
                        });
                        cur = Some((v[0], v[1]));
                    }
                }
                b"l" => {
                    if let (Some(v), Some(_)) = (n(2), cur) {
                        if let Some(sp) = path.last_mut() {
                            sp.segs.push(Seg::Line(v[0], v[1]));
                        }
                        cur = Some((v[0], v[1]));
                    }
                }
                b"c" => {
                    if let (Some(v), Some(_)) = (n(6), cur) {
                        if let Some(sp) = path.last_mut() {
                            sp.segs
                                .push(Seg::Cubic([v[0], v[1], v[2], v[3], v[4], v[5]]));
                        }
                        cur = Some((v[4], v[5]));
                    }
                }
                b"v" => {
                    if let (Some(v), Some(c0)) = (n(4), cur) {
                        if let Some(sp) = path.last_mut() {
                            sp.segs
                                .push(Seg::Cubic([c0.0, c0.1, v[0], v[1], v[2], v[3]]));
                        }
                        cur = Some((v[2], v[3]));
                    }
                }
                b"y" => {
                    if let (Some(v), Some(_)) = (n(4), cur) {
                        if let Some(sp) = path.last_mut() {
                            sp.segs
                                .push(Seg::Cubic([v[0], v[1], v[2], v[3], v[2], v[3]]));
                        }
                        cur = Some((v[2], v[3]));
                    }
                }
                b"h" => {
                    if let Some(sp) = path.last_mut() {
                        if !sp.closed {
                            sp.closed = true;
                            cur = Some(sp.start);
                            // A later segment starts a new subpath at the same point.
                            let start = sp.start;
                            path.push(SubPath {
                                start,
                                segs: vec![],
                                closed: false,
                            });
                        }
                    }
                }
                b"re" => {
                    if let Some(v) = n(4) {
                        let (x, y, w, h) = (v[0], v[1], v[2], v[3]);
                        path.push(SubPath {
                            start: (x, y),
                            segs: vec![
                                Seg::Line(x + w, y),
                                Seg::Line(x + w, y + h),
                                Seg::Line(x, y + h),
                            ],
                            closed: true,
                        });
                        path.push(SubPath {
                            start: (x, y),
                            segs: vec![],
                            closed: false,
                        });
                        cur = Some((x, y));
                    }
                }
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                    let close = matches!(op.as_slice(), b"s" | b"b" | b"b*");
                    if close {
                        if let Some(sp) = path.last_mut() {
                            sp.closed = true;
                        }
                    }
                    let stroke = matches!(op.as_slice(), b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
                    let fill = matches!(
                        op.as_slice(),
                        b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*"
                    );
                    if pending_clip {
                        self.counters.clipped += 1;
                    }
                    if stroke || fill {
                        // Fills import as their boundary paths (closed only where the PDF closed them).
                        let rgb = if stroke { gs.stroke_rgb } else { gs.fill_rgb };
                        self.emit(&path, gs.ctm, rgb)?;
                    }
                    path.clear();
                    cur = None;
                    pending_clip = false;
                }
                b"W" | b"W*" => pending_clip = true,
                b"G" => {
                    if let Some(c) = color_from(&nums, 1) {
                        gs.stroke_rgb = c;
                        gs.stroke_n = 1;
                    }
                }
                b"g" => {
                    if let Some(c) = color_from(&nums, 1) {
                        gs.fill_rgb = c;
                        gs.fill_n = 1;
                    }
                }
                b"RG" => {
                    if let Some(c) = color_from(&nums, 3) {
                        gs.stroke_rgb = c;
                        gs.stroke_n = 3;
                    }
                }
                b"rg" => {
                    if let Some(c) = color_from(&nums, 3) {
                        gs.fill_rgb = c;
                        gs.fill_n = 3;
                    }
                }
                b"K" => {
                    if let Some(c) = color_from(&nums, 4) {
                        gs.stroke_rgb = c;
                        gs.stroke_n = 4;
                    }
                }
                b"k" => {
                    if let Some(c) = color_from(&nums, 4) {
                        gs.fill_rgb = c;
                        gs.fill_n = 4;
                    }
                }
                b"CS" | b"cs" => {
                    let name = operands.last().and_then(Obj::name).unwrap_or(b"").to_vec();
                    let k = self.colorspace_n(&name, res);
                    let initial = match k {
                        1 => Some((0, 0, 0)),
                        3 => Some((0, 0, 0)),
                        4 => Some((0, 0, 0)),
                        _ => None,
                    };
                    if op.as_slice() == b"CS" {
                        gs.stroke_n = k;
                        if let Some(c) = initial {
                            gs.stroke_rgb = c;
                        }
                    } else {
                        gs.fill_n = k;
                        if let Some(c) = initial {
                            gs.fill_rgb = c;
                        }
                    }
                }
                b"SC" | b"SCN" => {
                    if let Some(c) = color_from(&nums, gs.stroke_n) {
                        gs.stroke_rgb = c;
                    }
                }
                b"sc" | b"scn" => {
                    if let Some(c) = color_from(&nums, gs.fill_n) {
                        gs.fill_rgb = c;
                    }
                }
                b"BT" => {
                    in_text = true;
                    text_counted = false;
                }
                b"ET" => in_text = false,
                b"Tj" | b"TJ" | b"'" | b"\"" if in_text && !text_counted => {
                    self.counters.text_objects += 1;
                    text_counted = true;
                }
                b"sh" => self.counters.shadings += 1,
                b"BI" => {
                    // Skip an inline image: dictionary up to ID, data up to EI.
                    let Some(id) = find_from(content, lx.p, b"ID") else {
                        break;
                    };
                    let mut p = id + 2;
                    loop {
                        let Some(e) = find_from(content, p, b"EI") else {
                            p = content.len();
                            break;
                        };
                        let before_ws = e > 0 && is_ws(content[e - 1]);
                        let after_ok = content.get(e + 2).is_none_or(|&c| is_ws(c));
                        if before_ws && after_ok {
                            p = e + 2;
                            break;
                        }
                        p = e + 2;
                    }
                    lx.p = p;
                    self.counters.images += 1;
                }
                b"Do" => {
                    if let Some(name) = operands.last().and_then(Obj::name).map(<[u8]>::to_vec) {
                        self.do_xobject(&name, res, gs, depth)?;
                    }
                }
                _ => {}
            }
            operands.clear();
        }
        Ok(())
    }

    fn do_xobject(&mut self, name: &[u8], res: &Dict, gs: &GState, depth: usize) -> R<()> {
        let xo = res.get(b"XObject").cloned();
        let Some(xd) = self.doc.resolve_dict(xo.as_ref())? else {
            return Ok(());
        };
        let Some(r) = xd.get(name).cloned() else {
            return Ok(());
        };
        let refnum = if let Obj::Ref(n, _) = r {
            Some(n)
        } else {
            None
        };
        let obj = self.doc.resolve(&r)?;
        let Obj::Stream(d, ..) = &obj else {
            return Ok(());
        };
        match d.get(b"Subtype").and_then(Obj::name) {
            Some(b"Image") => {
                self.counters.images += 1;
                Ok(())
            }
            Some(b"Form") => {
                if let Some(n) = refnum {
                    if self.form_stack.contains(&n) {
                        return Ok(()); // recursive form: drawn once
                    }
                    self.form_stack.push(n);
                }
                let m = match d.get(b"Matrix").map(|v| self.doc.resolve(v)).transpose()? {
                    Some(Obj::Array(a)) if a.len() == 6 => {
                        let v: Vec<f64> = a.iter().filter_map(Obj::num).collect();
                        if v.len() == 6 {
                            [v[0], v[1], v[2], v[3], v[4], v[5]]
                        } else {
                            IDENTITY
                        }
                    }
                    _ => IDENTITY,
                };
                let form_res = self
                    .doc
                    .resolve_dict(d.get(b"Resources"))?
                    .unwrap_or_else(|| res.clone());
                let body = self.doc.stream_data(&obj)?;
                let mut inner = gs.clone();
                inner.ctm = concat(m, gs.ctm);
                let r = self.run_with(&body, &form_res, &mut inner, depth + 1);
                if refnum.is_some() {
                    self.form_stack.pop();
                }
                r
            }
            _ => Ok(()),
        }
    }
}

fn rect_of(doc: &mut Document<'_>, o: Option<&Obj>) -> R<Option<[f64; 4]>> {
    let Some(o) = o else { return Ok(None) };
    let Obj::Array(a) = doc.resolve(o)? else {
        return Ok(None);
    };
    let mut v = Vec::with_capacity(4);
    for x in &a {
        match doc.resolve(x)?.num() {
            Some(f) if f.is_finite() => v.push(f),
            _ => return Ok(None),
        }
    }
    if v.len() != 4 {
        return Ok(None);
    }
    Ok(Some([
        v[0].min(v[2]),
        v[1].min(v[3]),
        v[0].max(v[2]),
        v[1].max(v[3]),
    ]))
}

/// One page's import result, in model units.
pub struct PageResult {
    pub size: (f64, f64),
    pub items: Vec<PlanItem>,
}

/// Full plan for every page, placed bottom-to-top.
pub struct PdfPlan {
    pub page_count: u32,
    pub plan: SvgImportPlan,
    pub counters: Counters,
}

/// Parse a PDF (or PDF-compatible AI) and plan every page as exact curves.
pub fn plan_pdf(bytes: &[u8], model_unit_mm: f64, offset: (f64, f64)) -> R<PdfPlan> {
    if !model_unit_mm.is_finite()
        || model_unit_mm <= 0.0
        || !offset.0.is_finite()
        || !offset.1.is_finite()
    {
        return Err(PdfImportError::Input);
    }
    let mut doc = Document::open(bytes)?;
    let pages = doc.pages()?;
    let k = PT_MM / model_unit_mm;
    let mut items = Vec::new();
    let mut layers = Vec::new();
    let mut layer_idx = HashMap::new();
    let mut counters = Counters::default();
    let mut y = offset.1;
    let mut first_size = None;
    let mut first_width_pt = 0.0;
    for page in &pages {
        let media = rect_of(&mut doc, page.get(b"MediaBox"))?.unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let crop = rect_of(&mut doc, page.get(b"CropBox"))?
            .map(|c| {
                [
                    c[0].max(media[0]),
                    c[1].max(media[1]),
                    c[2].min(media[2]),
                    c[3].min(media[3]),
                ]
            })
            .filter(|c| c[2] > c[0] && c[3] > c[1])
            .unwrap_or(media);
        let (w, h) = (crop[2] - crop[0], crop[3] - crop[1]);
        let rot = page
            .get(b"Rotate")
            .and_then(Obj::int)
            .unwrap_or(0)
            .rem_euclid(360);
        // Page user space -> unrotated page-box origin -> rotated page (clockwise, as displayed).
        let to_origin = [1.0, 0.0, 0.0, 1.0, -crop[0], -crop[1]];
        let (rotm, pw, ph) = match rot {
            90 => ([0.0, -1.0, 1.0, 0.0, 0.0, w], h, w),
            180 => ([-1.0, 0.0, 0.0, -1.0, w, h], w, h),
            270 => ([0.0, 1.0, -1.0, 0.0, h, 0.0], h, w),
            _ => (IDENTITY, w, h),
        };
        let scale = [k, 0.0, 0.0, k, offset.0, y];
        let page_to_model = concat(concat(to_origin, rotm), scale);
        let res = doc
            .resolve_dict(page.get(b"Resources"))?
            .unwrap_or_default();
        let content = match page.get(b"Contents").map(|c| doc.resolve(c)).transpose()? {
            Some(s @ Obj::Stream(..)) => doc.stream_data(&s)?,
            Some(Obj::Array(parts)) => {
                let mut all = Vec::new();
                for p in parts {
                    let s = doc.resolve(&p)?;
                    if matches!(s, Obj::Stream(..)) {
                        all.extend_from_slice(&doc.stream_data(&s)?);
                        all.push(b'\n');
                    }
                }
                all
            }
            _ => Vec::new(),
        };
        let mut it = Interp {
            doc: &mut doc,
            page_to_model,
            items: std::mem::take(&mut items),
            layers: std::mem::take(&mut layers),
            layer_idx: std::mem::take(&mut layer_idx),
            counters,
            form_stack: Vec::new(),
        };
        it.run(&content, &res, IDENTITY, 0)?;
        items = it.items;
        layers = it.layers;
        layer_idx = it.layer_idx;
        counters = it.counters;
        let size = (pw * k, ph * k);
        if first_size.is_none() {
            first_size = Some(size);
            first_width_pt = pw;
        }
        y += size.1;
    }
    let plan = SvgImportPlan {
        has_explicit_unit_scale: true,
        user_unit_mm: PT_MM,
        width_val: first_width_pt,
        width_unit: "pt".into(),
        vb_width: first_width_pt,
        page_size: first_size,
        arcs: 0,
        skipped: counters.text_objects + counters.images + counters.shadings,
        clipped: counters.clipped,
        layers,
        items,
    };
    Ok(PdfPlan {
        page_count: pages.len() as u32,
        plan,
        counters,
    })
}

pub fn encode_pdf_plan(p: &PdfPlan) -> R<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(PDF_PLAN_MAGIC);
    out.extend_from_slice(&p.page_count.to_le_bytes());
    for v in [
        p.counters.text_objects,
        p.counters.images,
        p.counters.shadings,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&encode_plan(&p.plan).map_err(|_| PdfImportError::Limit)?);
    if out.len() > MAX_OUTPUT_BYTES {
        return Err(PdfImportError::Limit);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// C ABI
// ---------------------------------------------------------------------------

/// Return the stable PDF import ABI version (`1`).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_pdf_import_abi_version() -> u32 {
    PDF_IMPORT_ABI_VERSION
}

/// Parse PDF bytes and write the `PDFI` plan with a two-pass size query.
///
/// # Safety
///
/// - `out_len` must be non-null, aligned, and writable for one `usize`.
/// - `pdf_ptr` must be readable for `pdf_len` bytes (null only when `pdf_len == 0`).
/// - `out_ptr` must be writable for `out_cap` bytes (null only when `out_cap == 0`).
/// - The three regions must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pdf_import_plan_v1(
    pdf_ptr: *const u8,
    pdf_len: usize,
    model_unit_mm: f64,
    offset_x: f64,
    offset_y: f64,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if out_len.is_null() || !crate::raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_NULL;
    }
    if !crate::raw_span_is_valid(pdf_ptr, pdf_len)
        || !crate::raw_span_is_valid(out_ptr.cast_const(), out_cap)
    {
        return ERR_NULL;
    }
    let span = |p: usize, n: usize| (p, p.saturating_add(n));
    let overlap =
        |a: (usize, usize), b: (usize, usize)| a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1;
    let (r_in, r_out, r_len) = (
        span(pdf_ptr as usize, pdf_len),
        span(out_ptr as usize, out_cap),
        span(out_len as usize, size_of::<usize>()),
    );
    if overlap(r_in, r_out) || overlap(r_in, r_len) || overlap(r_out, r_len) {
        return ERR_NULL;
    }
    if pdf_len > MAX_INPUT_BYTES {
        return ERR_LIMIT;
    }
    let Some(bytes) = (unsafe { crate::checked_slice(pdf_ptr, pdf_len) }) else {
        return ERR_NULL;
    };
    let encoded = match plan_pdf(bytes, model_unit_mm, (offset_x, offset_y))
        .and_then(|p| encode_pdf_plan(&p))
    {
        Ok(e) => e,
        Err(e) => return e.code(),
    };
    unsafe { std::ptr::write(out_len, encoded.len()) };
    if out_cap < encoded.len() {
        return ERR_SHORT;
    }
    unsafe { std::ptr::copy_nonoverlapping(encoded.as_ptr(), out_ptr, encoded.len()) };
    OK
}
