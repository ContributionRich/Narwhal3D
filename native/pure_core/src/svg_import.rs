//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Native SVG import document walk (`#319`).
//!
//! Walks an SVG XML document in Rust: `viewBox`/`width`/`height` unit scaling
//! into model units, nested `transform` parsing, style and colour inheritance,
//! `<use>` resolution with cycle protection, `path`/`rect`/`circle`/`ellipse`/
//! `line`/`polyline`/`polygon` elements, and layer naming from Inkscape labels
//! and paint colours. Circles and ellipses are emitted as exact 9-point
//! degree-2 rational NURBS control nets (never faceted).
//!
//! The module is dependency-free (bounded XML 1.0 tokenizer + tree builder)
//! and returns a packed little-endian binary import plan (`SVGI\0\0\0\x01`)
//! through a two-pass caller-owned C ABI buffer.
use crate::detmath::DetMath;

use std::collections::HashMap;
use std::f64::consts::FRAC_1_SQRT_2;
use std::mem::size_of;
use std::ptr;

const SVG_IMPORT_ABI_VERSION: u32 = 1;
const PLAN_MAGIC: &[u8; 8] = b"SVGI\0\0\0\x01";

/// Return codes for `narwhal_pure_core_svg_import_plan_v1`.
pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_XML: i32 = -3;
pub const ERR_PARSE: i32 = -4;
pub const ERR_LIMIT: i32 = -5;

/// Practical resource ceilings (OURS: bounded against malformed/hostile SVGs).
const SVG_IMPORT_MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const SVG_IMPORT_MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
const SVG_IMPORT_MAX_ELEMENTS: usize = 200_000;
const SVG_IMPORT_MAX_XML_DEPTH: usize = 256;
const SVG_IMPORT_MAX_USE_DEPTH: usize = 64;
const SVG_IMPORT_MAX_ITEMS: usize = 500_000;

const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

const PX_MM: f64 = 25.4 / 96.0;

const IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Exact 9-point degree-2 rational NURBS unit circle control points `(x, y, w)`.
const UNIT_CIRCLE_NET: [(f64, f64, f64); 9] = [
    (1.0, 0.0, 1.0),
    (1.0, 1.0, FRAC_1_SQRT_2),
    (0.0, 1.0, 1.0),
    (-1.0, 1.0, FRAC_1_SQRT_2),
    (-1.0, 0.0, 1.0),
    (-1.0, -1.0, FRAC_1_SQRT_2),
    (0.0, -1.0, 1.0),
    (1.0, -1.0, FRAC_1_SQRT_2),
    (1.0, 0.0, 1.0),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvgImportError {
    Input,
    Xml,
    Parse,
    Limit,
}

impl SvgImportError {
    fn code(self) -> i32 {
        match self {
            Self::Input => ERR_INPUT,
            Self::Xml => ERR_XML,
            Self::Parse => ERR_PARSE,
            Self::Limit => ERR_LIMIT,
        }
    }
}

// ---------------------------------------------------------------------------
// Bounded XML 1.0 parser (dependency-free)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct XmlAttr {
    ns: Option<String>,
    local: String,
    value: String,
}

#[derive(Debug, Clone)]
struct XmlNode {
    local_tag: String,
    attrs: Vec<XmlAttr>,
    children: Vec<usize>,
}

impl XmlNode {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.ns.is_none() && a.local == name)
            .map(|a| a.value.as_str())
    }

    fn attr_ns(&self, ns_uri: &str, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.ns.as_deref() == Some(ns_uri) && a.local == local)
            .map(|a| a.value.as_str())
    }

    fn attr_any_ns(&self, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.ns.is_some() && a.local == local)
            .map(|a| a.value.as_str())
    }
}

struct XmlDoc {
    nodes: Vec<XmlNode>,
    root: usize,
}

struct XmlParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    nodes: Vec<XmlNode>,
}

fn is_xml_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn is_name_start(c: char) -> bool {
    c == ':' || c == '_' || c.is_alphabetic()
}

fn is_name_char(c: char) -> bool {
    is_name_start(c) || c == '-' || c == '.' || c.is_ascii_digit()
}

impl<'a> XmlParser<'a> {
    fn new(src: &'a str) -> Self {
        let trimmed = src.strip_prefix('\u{FEFF}').unwrap_or(src);
        Self {
            src: trimmed,
            bytes: trimmed.as_bytes(),
            pos: 0,
            nodes: Vec::new(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn starts_with(&self, s: &str) -> bool {
        self.src[self.pos..].starts_with(s)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if is_xml_ws(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_comment(&mut self) -> Result<(), SvgImportError> {
        // Caller verified starts_with("<!--")
        self.pos += 4;
        let rest = &self.src[self.pos..];
        let Some(end) = rest.find("-->") else {
            return Err(SvgImportError::Xml);
        };
        if rest[..end].contains("--") {
            return Err(SvgImportError::Xml);
        }
        self.pos += end + 3;
        Ok(())
    }

    fn skip_pi(&mut self) -> Result<(), SvgImportError> {
        // Caller verified starts_with("<?")
        self.pos += 2;
        let rest = &self.src[self.pos..];
        let Some(end) = rest.find("?>") else {
            return Err(SvgImportError::Xml);
        };
        if end == 0 {
            return Err(SvgImportError::Xml);
        }
        self.pos += end + 2;
        Ok(())
    }

    fn skip_cdata(&mut self) -> Result<(), SvgImportError> {
        // Caller verified starts_with("<![CDATA[")
        self.pos += 9;
        let rest = &self.src[self.pos..];
        let Some(end) = rest.find("]]>") else {
            return Err(SvgImportError::Xml);
        };
        self.pos += end + 3;
        Ok(())
    }

    fn skip_doctype(&mut self) -> Result<(), SvgImportError> {
        // Caller verified starts_with("<!DOCTYPE")
        self.pos += 9;
        let mut in_subset = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' || b == b'\'' {
                let quote = b;
                self.pos += 1;
                while self.pos < self.bytes.len() && self.bytes[self.pos] != quote {
                    self.pos += 1;
                }
                if self.pos >= self.bytes.len() {
                    return Err(SvgImportError::Xml);
                }
                self.pos += 1;
            } else if in_subset {
                if self.starts_with("<!ENTITY") {
                    // Refuse DTD entity declarations (entity-expansion DoS).
                    return Err(SvgImportError::Xml);
                }
                if self.starts_with("<!--") {
                    self.skip_comment()?;
                } else if b == b']' {
                    in_subset = false;
                    self.pos += 1;
                } else {
                    self.pos += 1;
                }
            } else if b == b'[' {
                in_subset = true;
                self.pos += 1;
            } else if b == b'>' {
                self.pos += 1;
                return Ok(());
            } else {
                self.pos += 1;
            }
        }
        Err(SvgImportError::Xml)
    }

    fn read_name(&mut self) -> Result<&'a str, SvgImportError> {
        let start = self.pos;
        let mut chars = self.src[self.pos..].chars();
        let Some(first) = chars.next() else {
            return Err(SvgImportError::Xml);
        };
        if !is_name_start(first) {
            return Err(SvgImportError::Xml);
        }
        self.pos += first.len_utf8();
        for c in chars {
            if is_name_char(c) {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
        Ok(&self.src[start..self.pos])
    }

    fn decode_entity(ent: &str) -> Result<char, SvgImportError> {
        match ent {
            "amp" => Ok('&'),
            "lt" => Ok('<'),
            "gt" => Ok('>'),
            "quot" => Ok('"'),
            "apos" => Ok('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                let hex = &ent[2..];
                if hex.is_empty() || hex.len() > 6 {
                    return Err(SvgImportError::Xml);
                }
                let cp = u32::from_str_radix(hex, 16).map_err(|_| SvgImportError::Xml)?;
                if cp == 0 {
                    return Err(SvgImportError::Xml);
                }
                char::from_u32(cp).ok_or(SvgImportError::Xml)
            }
            _ if ent.starts_with('#') => {
                let dec = &ent[1..];
                if dec.is_empty() || dec.len() > 7 {
                    return Err(SvgImportError::Xml);
                }
                let cp = dec.parse::<u32>().map_err(|_| SvgImportError::Xml)?;
                if cp == 0 {
                    return Err(SvgImportError::Xml);
                }
                char::from_u32(cp).ok_or(SvgImportError::Xml)
            }
            _ => Err(SvgImportError::Xml),
        }
    }

    fn read_attr_value(&mut self) -> Result<String, SvgImportError> {
        let quote = match self.peek() {
            Some(b'"') => b'"',
            Some(b'\'') => b'\'',
            _ => return Err(SvgImportError::Xml),
        };
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == quote {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'<' {
                return Err(SvgImportError::Xml);
            }
            if b == b'&' {
                self.pos += 1;
                let rest = &self.src[self.pos..];
                let Some(semi) = rest.find(';') else {
                    return Err(SvgImportError::Xml);
                };
                let ch = Self::decode_entity(&rest[..semi])?;
                out.push(ch);
                self.pos += semi + 1;
            } else if b == b'\r' {
                self.pos += 1;
                if self.peek() == Some(b'\n') {
                    self.pos += 1;
                }
                out.push(' ');
            } else if b == b'\n' || b == b'\t' {
                self.pos += 1;
                out.push(' ');
            } else {
                let ch = self.src[self.pos..]
                    .chars()
                    .next()
                    .ok_or(SvgImportError::Xml)?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(SvgImportError::Xml)
    }

    fn skip_text_content(&mut self) -> Result<(), SvgImportError> {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'<' {
                return Ok(());
            }
            if b == b'&' {
                self.pos += 1;
                let rest = &self.src[self.pos..];
                let Some(semi) = rest.find(';') else {
                    return Err(SvgImportError::Xml);
                };
                let _ = Self::decode_entity(&rest[..semi])?;
                self.pos += semi + 1;
            } else {
                self.pos += 1;
            }
        }
        Ok(())
    }

    fn parse_document(mut self) -> Result<XmlDoc, SvgImportError> {
        let mut seen_doctype = false;
        let mut root: Option<usize> = None;

        // Prolog before root element
        loop {
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                break;
            }
            if self.starts_with("<!--") {
                self.skip_comment()?;
            } else if self.starts_with("<?") {
                self.skip_pi()?;
            } else if self.starts_with("<!DOCTYPE") {
                if seen_doctype || root.is_some() {
                    return Err(SvgImportError::Xml);
                }
                seen_doctype = true;
                self.skip_doctype()?;
            } else if self.peek() == Some(b'<') {
                if root.is_some() || self.starts_with("</") || self.starts_with("<!") {
                    return Err(SvgImportError::Xml);
                }
                let mut ns_stack: Vec<HashMap<String, String>> = vec![HashMap::new()];
                root = Some(self.parse_element(&mut ns_stack, 0)?);
                break;
            } else {
                return Err(SvgImportError::Xml);
            }
        }

        let Some(root_idx) = root else {
            return Err(SvgImportError::Xml);
        };

        // Epilog after root element: only whitespace, comments, PIs allowed
        loop {
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                break;
            }
            if self.starts_with("<!--") {
                self.skip_comment()?;
            } else if self.starts_with("<?") {
                self.skip_pi()?;
            } else {
                return Err(SvgImportError::Xml);
            }
        }

        Ok(XmlDoc {
            nodes: self.nodes,
            root: root_idx,
        })
    }

    fn lookup_ns(ns_stack: &[HashMap<String, String>], prefix: &str) -> Option<String> {
        if prefix == "xml" {
            return Some(XML_NS.to_string());
        }
        if prefix == "xmlns" {
            return Some(XMLNS_NS.to_string());
        }
        for scope in ns_stack.iter().rev() {
            if let Some(uri) = scope.get(prefix) {
                return Some(uri.clone());
            }
        }
        None
    }

    fn parse_element(
        &mut self,
        ns_stack: &mut Vec<HashMap<String, String>>,
        depth: usize,
    ) -> Result<usize, SvgImportError> {
        if depth >= SVG_IMPORT_MAX_XML_DEPTH {
            return Err(SvgImportError::Limit);
        }
        if self.nodes.len() >= SVG_IMPORT_MAX_ELEMENTS {
            return Err(SvgImportError::Limit);
        }

        // Consume '<'
        if self.peek() != Some(b'<') {
            return Err(SvgImportError::Xml);
        }
        self.pos += 1;

        let raw_tag = self.read_name()?;
        let mut raw_attrs: Vec<(&str, String)> = Vec::new();
        let mut local_ns: HashMap<String, String> = HashMap::new();
        let self_closing: bool;

        loop {
            let ws_before = self.pos;
            self.skip_ws();
            if self.starts_with("/>") {
                self.pos += 2;
                self_closing = true;
                break;
            }
            if self.peek() == Some(b'>') {
                self.pos += 1;
                self_closing = false;
                break;
            }
            // Attributes must be separated by whitespace from tag name / previous attr
            if self.pos == ws_before {
                return Err(SvgImportError::Xml);
            }
            let attr_name = self.read_name()?;
            self.skip_ws();
            if self.peek() != Some(b'=') {
                return Err(SvgImportError::Xml);
            }
            self.pos += 1;
            self.skip_ws();
            let attr_val = self.read_attr_value()?;
            if attr_name == "xmlns" {
                local_ns.insert(String::new(), attr_val.clone());
            } else if let Some(prefix) = attr_name.strip_prefix("xmlns:") {
                if prefix.is_empty() || prefix.contains(':') {
                    return Err(SvgImportError::Xml);
                }
                local_ns.insert(prefix.to_string(), attr_val.clone());
            }
            raw_attrs.push((attr_name, attr_val));
        }

        ns_stack.push(local_ns);

        // Validate element tag namespace prefix if present
        let local_tag = if let Some((prefix, local)) = raw_tag.split_once(':') {
            if prefix.is_empty() || local.is_empty() || local.contains(':') {
                ns_stack.pop();
                return Err(SvgImportError::Xml);
            }
            if Self::lookup_ns(ns_stack, prefix).is_none() {
                ns_stack.pop();
                return Err(SvgImportError::Xml);
            }
            local.to_string()
        } else {
            raw_tag.to_string()
        };

        // Resolve attribute namespaces and reject duplicate expanded attributes
        let mut attrs: Vec<XmlAttr> = Vec::with_capacity(raw_attrs.len());
        let mut seen_raw: Vec<&str> = Vec::with_capacity(raw_attrs.len());
        for (name, value) in raw_attrs {
            if seen_raw.contains(&name) {
                ns_stack.pop();
                return Err(SvgImportError::Xml);
            }
            seen_raw.push(name);
            if name == "xmlns" || name.starts_with("xmlns:") {
                continue;
            }
            let (ns, local) = if let Some((prefix, local)) = name.split_once(':') {
                if prefix.is_empty() || local.is_empty() || local.contains(':') {
                    ns_stack.pop();
                    return Err(SvgImportError::Xml);
                }
                let Some(uri) = Self::lookup_ns(ns_stack, prefix) else {
                    ns_stack.pop();
                    return Err(SvgImportError::Xml);
                };
                (Some(uri), local.to_string())
            } else {
                (None, name.to_string())
            };
            if attrs.iter().any(|a| a.ns == ns && a.local == local) {
                ns_stack.pop();
                return Err(SvgImportError::Xml);
            }
            attrs.push(XmlAttr { ns, local, value });
        }

        let node_idx = self.nodes.len();
        self.nodes.push(XmlNode {
            local_tag,
            attrs,
            children: Vec::new(),
        });

        if !self_closing {
            loop {
                self.skip_text_content()?;
                if self.pos >= self.bytes.len() {
                    ns_stack.pop();
                    return Err(SvgImportError::Xml);
                }
                if self.starts_with("</") {
                    self.pos += 2;
                    let close_name = self.read_name()?;
                    self.skip_ws();
                    if self.peek() != Some(b'>') || close_name != raw_tag {
                        ns_stack.pop();
                        return Err(SvgImportError::Xml);
                    }
                    self.pos += 1;
                    break;
                } else if self.starts_with("<!--") {
                    self.skip_comment()?;
                } else if self.starts_with("<![CDATA[") {
                    self.skip_cdata()?;
                } else if self.starts_with("<?") {
                    self.skip_pi()?;
                } else if self.starts_with("<!") {
                    ns_stack.pop();
                    return Err(SvgImportError::Xml);
                } else {
                    let child_idx = self.parse_element(ns_stack, depth + 1)?;
                    self.nodes[node_idx].children.push(child_idx);
                }
            }
        }

        ns_stack.pop();
        Ok(node_idx)
    }
}

// ---------------------------------------------------------------------------
// SVG units, transforms, styles, and colours
// ---------------------------------------------------------------------------

fn svg_unit_mm(unit: &str) -> Option<f64> {
    match unit {
        "mm" => Some(1.0),
        "cm" => Some(10.0),
        "in" => Some(25.4),
        "pt" => Some(25.4 / 72.0),
        "pc" => Some(25.4 / 6.0),
        "px" | "" => Some(PX_MM),
        "q" => Some(0.25),
        _ => None,
    }
}

/// Match Python `_num_unit(text)`: `\s*([-+]?[\d.]+(?:[eE][-+]?\d+)?)\s*([a-zA-Z%]*)`.
fn num_unit(text: Option<&str>) -> (Option<f64>, String) {
    let Some(s) = text else {
        return (None, String::new());
    };
    let s = s.trim_start();
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
        i += 1;
    }
    if i == digits_start {
        return (None, String::new());
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    let Ok(val) = s[..i].parse::<f64>() else {
        return (None, String::new());
    };
    if !val.is_finite() {
        return (None, String::new());
    }
    let rest = s[i..].trim_start();
    let u_end = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphabetic() || *b == b'%')
        .count();
    let unit = rest[..u_end].to_ascii_lowercase();
    (Some(val), unit)
}

fn mat_mul(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

fn apply_mat(m: [f64; 6], p: (f64, f64)) -> (f64, f64) {
    (
        m[0] * p.0 + m[2] * p.1 + m[4],
        m[1] * p.0 + m[3] * p.1 + m[5],
    )
}

fn extract_numbers(text: &str) -> Result<Vec<f64>, SvgImportError> {
    let b = text.as_bytes();
    let n = b.len();
    let mut i = 0;
    let mut out = Vec::new();
    while i < n {
        let starts_num = b[i].is_ascii_digit()
            || (b[i] == b'.' && i + 1 < n && b[i + 1].is_ascii_digit())
            || ((b[i] == b'+' || b[i] == b'-')
                && i + 1 < n
                && (b[i + 1].is_ascii_digit()
                    || (b[i + 1] == b'.' && i + 2 < n && b[i + 2].is_ascii_digit())));
        if !starts_num {
            i += 1;
            continue;
        }
        let start = i;
        if b[i] == b'+' || b[i] == b'-' {
            i += 1;
        }
        let mut has_digits = false;
        while i < n && b[i].is_ascii_digit() {
            has_digits = true;
            i += 1;
        }
        if i < n && b[i] == b'.' {
            i += 1;
            while i < n && b[i].is_ascii_digit() {
                has_digits = true;
                i += 1;
            }
        }
        if !has_digits {
            continue;
        }
        if i < n && (b[i] == b'e' || b[i] == b'E') {
            let mut j = i + 1;
            if j < n && (b[j] == b'+' || b[j] == b'-') {
                j += 1;
            }
            let exp_start = j;
            while j < n && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > exp_start {
                i = j;
            }
        }
        let v = text[start..i]
            .parse::<f64>()
            .map_err(|_| SvgImportError::Parse)?;
        if !v.is_finite() {
            return Err(SvgImportError::Parse);
        }
        out.push(v);
    }
    Ok(out)
}

fn parse_transform(text: Option<&str>) -> Result<[f64; 6], SvgImportError> {
    let Some(s) = text else {
        return Ok(IDENTITY);
    };
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    let mut m = IDENTITY;
    while i < n {
        if !bytes[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let name_start = i;
        while i < n && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let name = s[name_start..i].to_ascii_lowercase();
        while i < n && is_xml_ws(bytes[i]) {
            i += 1;
        }
        if i >= n || bytes[i] != b'(' {
            continue;
        }
        i += 1;
        let args_start = i;
        while i < n && bytes[i] != b')' {
            i += 1;
        }
        if i >= n {
            break;
        }
        let args = &s[args_start..i];
        i += 1;
        let v = extract_numbers(args)?;
        let t = match name.as_str() {
            "matrix" if v.len() == 6 => [v[0], v[1], v[2], v[3], v[4], v[5]],
            "translate" if !v.is_empty() => [1.0, 0.0, 0.0, 1.0, v[0], *v.get(1).unwrap_or(&0.0)],
            "scale" if !v.is_empty() => [v[0], 0.0, 0.0, *v.get(1).unwrap_or(&v[0]), 0.0, 0.0],
            "rotate" if !v.is_empty() => {
                let rad = v[0].to_radians();
                let (sa, ca) = rad.dsin_cos();
                let rot = [ca, sa, -sa, ca, 0.0, 0.0];
                if v.len() == 3 {
                    mat_mul(
                        mat_mul([1.0, 0.0, 0.0, 1.0, v[1], v[2]], rot),
                        [1.0, 0.0, 0.0, 1.0, -v[1], -v[2]],
                    )
                } else {
                    rot
                }
            }
            "skewx" if !v.is_empty() => [1.0, 0.0, v[0].to_radians().dtan(), 1.0, 0.0, 0.0],
            "skewy" if !v.is_empty() => [1.0, v[0].to_radians().dtan(), 0.0, 1.0, 0.0, 0.0],
            _ => continue,
        };
        m = mat_mul(m, t);
        if m.iter().any(|c| !c.is_finite()) {
            return Err(SvgImportError::Parse);
        }
    }
    Ok(m)
}

#[derive(Debug, Clone, Default)]
struct Style {
    stroke: Option<String>,
    fill: Option<String>,
    display: Option<String>,
    visibility: Option<String>,
}

impl Style {
    fn derive(&self, node: &XmlNode) -> Self {
        let mut out = self.clone();
        if let Some(style_str) = node.attr("style") {
            for part in style_str.split(';') {
                if let Some((key, val)) = part.split_once(':') {
                    let k = key.trim().to_ascii_lowercase();
                    let v = val.trim().to_string();
                    match k.as_str() {
                        "stroke" => out.stroke = Some(v),
                        "fill" => out.fill = Some(v),
                        "display" => out.display = Some(v),
                        "visibility" => out.visibility = Some(v),
                        _ => {}
                    }
                }
            }
        }
        if let Some(v) = node.attr("stroke") {
            out.stroke = Some(v.trim().to_string());
        }
        if let Some(v) = node.attr("fill") {
            out.fill = Some(v.trim().to_string());
        }
        if let Some(v) = node.attr("display") {
            out.display = Some(v.trim().to_string());
        }
        if let Some(v) = node.attr("visibility") {
            out.visibility = Some(v.trim().to_string());
        }
        out
    }

    fn is_hidden(&self) -> bool {
        if let Some(d) = &self.display {
            if d.eq_ignore_ascii_case("none") {
                return true;
            }
        }
        if let Some(v) = &self.visibility {
            if v.eq_ignore_ascii_case("hidden") || v.eq_ignore_ascii_case("collapse") {
                return true;
            }
        }
        false
    }

    fn is_unpainted(&self) -> bool {
        self.fill
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("none"))
            && self
                .stroke
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("none"))
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn svg_rgb(value: Option<&str>) -> Option<(u8, u8, u8)> {
    let text = value?.trim().to_ascii_lowercase();
    if text.is_empty()
        || text == "none"
        || text == "transparent"
        || text == "currentcolor"
        || text.starts_with("url(")
    {
        return None;
    }
    match text.as_str() {
        "black" => return Some((0, 0, 0)),
        "white" => return Some((255, 255, 255)),
        "red" => return Some((255, 0, 0)),
        "green" => return Some((0, 128, 0)),
        "blue" => return Some((0, 0, 255)),
        "yellow" => return Some((255, 255, 0)),
        "cyan" | "aqua" => return Some((0, 255, 255)),
        "magenta" | "fuchsia" => return Some((255, 0, 255)),
        "gray" | "grey" => return Some((128, 128, 128)),
        _ => {}
    }
    let b = text.as_bytes();
    if b.len() == 4 && b[0] == b'#' {
        let r = hex_nibble(b[1])?;
        let g = hex_nibble(b[2])?;
        let bl = hex_nibble(b[3])?;
        return Some((r * 17, g * 17, bl * 17));
    }
    if b.len() == 7 && b[0] == b'#' {
        let r = hex_nibble(b[1])? * 16 + hex_nibble(b[2])?;
        let g = hex_nibble(b[3])? * 16 + hex_nibble(b[4])?;
        let bl = hex_nibble(b[5])? * 16 + hex_nibble(b[6])?;
        return Some((r, g, bl));
    }
    if let Some(rest) = text.strip_prefix("rgb") {
        let rest = rest.trim_start();
        if let Some(inner) = rest.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            if inner.contains(')') {
                return None;
            }
            let bits: Vec<&str> = inner.split(',').map(|x| x.trim()).collect();
            if bits.len() == 3 {
                let all_pct = bits.iter().all(|x| x.ends_with('%'));
                let mut out = [0u8; 3];
                for (slot, bit) in out.iter_mut().zip(bits.iter()) {
                    let num_str = if all_pct { bit.strip_suffix('%')? } else { bit };
                    let val: f64 = num_str.parse().ok()?;
                    if !val.is_finite() {
                        return None;
                    }
                    let scaled = if all_pct { val * 2.55 } else { val };
                    let rounded = scaled.round_ties_even().clamp(0.0, 255.0);
                    *slot = rounded as u8;
                }
                return Some((out[0], out[1], out[2]));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Import plan data structures & planner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BaseNameId {
    Curve = 0,
    Circle = 1,
    Ellipse = 2,
    Rectangle = 3,
    Line = 4,
    Polyline = 5,
}

#[derive(Debug, Clone)]
pub enum PlanGeometry {
    Line([f64; 4]),
    Polyline(Vec<(f64, f64)>),
    CubicBezier {
        closed: bool,
        ctrl: Vec<(f64, f64)>,
    },
    Conic([(f64, f64, f64); 9]),
    /// [`plan_svg_exact`] only: a path with elliptical arcs as ONE exact
    /// piecewise rational cubic (euclidean poles, one weight per pole; spans
    /// share end poles). Never produced by [`plan_svg`] or the legacy ABI.
    RationalCubic {
        closed: bool,
        ctrl: Vec<(f64, f64)>,
        weights: Vec<f64>,
    },
}

#[derive(Debug, Clone)]
pub struct PlanItem {
    pub geom: PlanGeometry,
    pub base_name: BaseNameId,
    pub layer_index: i32,
}

#[derive(Debug, Clone)]
pub struct SvgImportPlan {
    pub has_explicit_unit_scale: bool,
    pub user_unit_mm: f64,
    pub width_val: f64,
    pub width_unit: String,
    pub vb_width: f64,
    pub page_size: Option<(f64, f64)>,
    pub arcs: u64,
    pub skipped: u64,
    pub clipped: u64,
    pub layers: Vec<(String, (u8, u8, u8))>,
    pub items: Vec<PlanItem>,
}

pub(crate) fn cubic_is_straight(b: &[f64; 8]) -> bool {
    let (p0x, p0y) = (b[0], b[1]);
    let (c1x, c1y) = (b[2], b[3]);
    let (c2x, c2y) = (b[4], b[5]);
    let (p1x, p1y) = (b[6], b[7]);
    let e1x = p0x + (p1x - p0x) / 3.0;
    let e1y = p0y + (p1y - p0y) / 3.0;
    let e2x = p0x + 2.0 * (p1x - p0x) / 3.0;
    let e2y = p0y + 2.0 * (p1y - p0y) / 3.0;
    let len = (p1x - p0x).dhypot(p1y - p0y).max(1e-300);
    let d1 = (c1x - e1x).dhypot(c1y - e1y);
    let d2 = (c2x - e2x).dhypot(c2y - e2y);
    d1 <= 1e-12 * len && d2 <= 1e-12 * len
}

fn attr_f64(node: &XmlNode, name: &str, default: f64) -> Result<f64, SvgImportError> {
    let Some(raw) = node.attr(name) else {
        return Ok(default);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(default);
    }
    let val = trimmed.parse::<f64>().map_err(|_| SvgImportError::Parse)?;
    if !val.is_finite() {
        return Err(SvgImportError::Parse);
    }
    Ok(val)
}

fn build_conic_net(
    cx: f64,
    cy: f64,
    rx: f64,
    ry: f64,
    m: [f64; 6],
) -> Result<[(f64, f64, f64); 9], SvgImportError> {
    let mut pts = [(0.0, 0.0, 1.0); 9];
    for (slot, &(ux, uy, w)) in pts.iter_mut().zip(UNIT_CIRCLE_NET.iter()) {
        let (x, y) = apply_mat(m, (cx + rx * ux, cy + ry * uy));
        if !x.is_finite() || !y.is_finite() {
            return Err(SvgImportError::Parse);
        }
        *slot = (x, y, w);
    }
    Ok(pts)
}

struct Planner<'a> {
    doc: &'a XmlDoc,
    ids: HashMap<&'a str, usize>,
    root_local_tag: String,
    layer_colors: HashMap<String, (u8, u8, u8)>,
    layer_indices: HashMap<String, i32>,
    layers: Vec<(String, (u8, u8, u8))>,
    items: Vec<PlanItem>,
    arcs: u64,
    skipped: u64,
    clipped: u64,
    exact_arcs: bool,
}

impl<'a> Planner<'a> {
    fn item_layer(&mut self, label: Option<&str>, style: &Style) -> i32 {
        let rgb = svg_rgb(style.stroke.as_deref())
            .or_else(|| svg_rgb(style.fill.as_deref()))
            .unwrap_or((0, 0, 0));
        let chosen_name = if let Some(lbl) = label {
            if let Some(&prior) = self.layer_colors.get(lbl) {
                if prior != rgb {
                    Some(format!("{lbl} [#{:02X}{:02X}{:02X}]", rgb.0, rgb.1, rgb.2))
                } else {
                    Some(lbl.to_string())
                }
            } else {
                Some(lbl.to_string())
            }
        } else if rgb != (0, 0, 0) {
            Some(format!("Vector #{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2))
        } else {
            None
        };

        let Some(name) = chosen_name else {
            return -1;
        };
        self.layer_colors.insert(name.clone(), rgb);
        if let Some(&idx) = self.layer_indices.get(&name) {
            self.layers[idx as usize].1 = rgb;
            idx
        } else {
            let idx = self.layers.len() as i32;
            self.layers.push((name.clone(), rgb));
            self.layer_indices.insert(name, idx);
            idx
        }
    }

    fn push_item(
        &mut self,
        geom: PlanGeometry,
        base_name: BaseNameId,
        label: Option<&str>,
        style: &Style,
    ) -> Result<(), SvgImportError> {
        if self.items.len() >= SVG_IMPORT_MAX_ITEMS {
            return Err(SvgImportError::Limit);
        }
        let layer_index = self.item_layer(label, style);
        self.items.push(PlanItem {
            geom,
            base_name,
            layer_index,
        });
        Ok(())
    }

    fn add_path_data(
        &mut self,
        d: &str,
        m: [f64; 6],
        label: Option<&str>,
        style: &Style,
        force_closed: Option<bool>,
    ) -> Result<(), SvgImportError> {
        let subs = crate::svgpath::parse_svg_path_str(d).map_err(|_| SvgImportError::Parse)?;
        for sub in subs {
            if sub.beziers.is_empty() {
                continue;
            }
            let closed = force_closed.unwrap_or(sub.closed);
            if self.exact_arcs && !sub.rational.is_empty() {
                let mut segs: Vec<([f64; 8], [f64; 4])> =
                    sub.beziers.iter().map(|b| (*b, [1.0; 4])).collect();
                for (i, b, w) in &sub.rational {
                    *segs.get_mut(*i).ok_or(SvgImportError::Parse)? = (*b, *w);
                }
                let mut ctrl = Vec::with_capacity(3 * segs.len() + 1);
                let mut weights = Vec::with_capacity(3 * segs.len() + 1);
                for (k, (b, w)) in segs.iter().enumerate() {
                    for j in usize::from(k != 0)..4 {
                        let tp = apply_mat(m, (b[2 * j], b[2 * j + 1]));
                        if !tp.0.is_finite() || !tp.1.is_finite() || !w[j].is_finite() {
                            return Err(SvgImportError::Parse);
                        }
                        ctrl.push(tp);
                        weights.push(w[j]);
                    }
                }
                self.push_item(
                    PlanGeometry::RationalCubic {
                        closed,
                        ctrl,
                        weights,
                    },
                    BaseNameId::Curve,
                    label,
                    style,
                )?;
                continue;
            }
            if sub.beziers.iter().all(cubic_is_straight) {
                let mut pts = Vec::with_capacity(sub.beziers.len() + 1);
                let first = apply_mat(m, (sub.beziers[0][0], sub.beziers[0][1]));
                if !first.0.is_finite() || !first.1.is_finite() {
                    return Err(SvgImportError::Parse);
                }
                pts.push(first);
                for bez in &sub.beziers {
                    let pt = apply_mat(m, (bez[6], bez[7]));
                    if !pt.0.is_finite() || !pt.1.is_finite() {
                        return Err(SvgImportError::Parse);
                    }
                    pts.push(pt);
                }
                self.push_item(PlanGeometry::Polyline(pts), BaseNameId::Curve, label, style)?;
            } else {
                let mut ctrl = Vec::with_capacity(3 * sub.beziers.len() + 1);
                let p0 = apply_mat(m, (sub.beziers[0][0], sub.beziers[0][1]));
                if !p0.0.is_finite() || !p0.1.is_finite() {
                    return Err(SvgImportError::Parse);
                }
                ctrl.push(p0);
                for bez in &sub.beziers {
                    for (qx, qy) in [(bez[2], bez[3]), (bez[4], bez[5]), (bez[6], bez[7])] {
                        let tp = apply_mat(m, (qx, qy));
                        if !tp.0.is_finite() || !tp.1.is_finite() {
                            return Err(SvgImportError::Parse);
                        }
                        ctrl.push(tp);
                    }
                }
                self.push_item(
                    PlanGeometry::CubicBezier { closed, ctrl },
                    BaseNameId::Curve,
                    label,
                    style,
                )?;
            }
        }
        Ok(())
    }

    fn walk(
        &mut self,
        node_idx: usize,
        parent_m: [f64; 6],
        parent_layer: Option<&'a str>,
        inherited_style: &Style,
        resolving: &mut Vec<usize>,
    ) -> Result<(), SvgImportError> {
        let node = &self.doc.nodes[node_idx];
        let style = inherited_style.derive(node);
        if style.is_hidden() {
            return Ok(());
        }
        let local_m = parse_transform(node.attr("transform"))?;
        let m = mat_mul(parent_m, local_m);
        if m.iter().any(|c| !c.is_finite()) {
            return Err(SvgImportError::Parse);
        }

        let tag = node.local_tag.as_str();
        let mut layer = parent_layer;
        if tag == "g" {
            let groupmode = node.attr_any_ns("groupmode");
            let label = node.attr_any_ns("label");
            if groupmode == Some("layer") {
                if let Some(lbl) = label {
                    if !lbl.is_empty() {
                        layer = Some(lbl);
                    }
                }
            }
        }
        if node.attr("clip-path").is_some_and(|v| !v.is_empty()) {
            self.clipped += 1;
        }

        let is_geom = matches!(
            tag,
            "path" | "circle" | "ellipse" | "rect" | "line" | "polyline" | "polygon"
        );
        if is_geom && style.is_unpainted() {
            return Ok(());
        }

        match tag {
            "path" => {
                let d = node.attr("d").unwrap_or("");
                if d.as_bytes().iter().any(|&b| b == b'A' || b == b'a') {
                    self.arcs += 1;
                }
                self.add_path_data(d, m, layer, &style, None)?;
            }
            "circle" | "ellipse" => {
                let (rx, ry) = if tag == "circle" {
                    let r = attr_f64(node, "r", 0.0)?;
                    (r, r)
                } else {
                    (attr_f64(node, "rx", 0.0)?, attr_f64(node, "ry", 0.0)?)
                };
                if rx > 0.0 && ry > 0.0 {
                    let cx = attr_f64(node, "cx", 0.0)?;
                    let cy = attr_f64(node, "cy", 0.0)?;
                    let net = build_conic_net(cx, cy, rx, ry, m)?;
                    let base = if tag == "circle" {
                        BaseNameId::Circle
                    } else {
                        BaseNameId::Ellipse
                    };
                    self.push_item(PlanGeometry::Conic(net), base, layer, &style)?;
                }
            }
            "rect" => {
                let x = attr_f64(node, "x", 0.0)?;
                let y = attr_f64(node, "y", 0.0)?;
                let ww = attr_f64(node, "width", 0.0)?;
                let hh = attr_f64(node, "height", 0.0)?;
                let rx_raw = attr_f64(node, "rx", 0.0)?;
                let ry_raw = attr_f64(node, "ry", 0.0)?;
                if rx_raw != 0.0 || ry_raw != 0.0 {
                    let rx = if rx_raw != 0.0 { rx_raw } else { ry_raw };
                    let ry = if ry_raw != 0.0 { ry_raw } else { rx };
                    let d = format!(
                        "M{x_rx},{y} H{x_w_rx} A{rx},{ry} 0 0 1 {x_w},{y_ry} \
                         V{y_h_ry} A{rx},{ry} 0 0 1 {x_w_rx},{y_h} H{x_rx} \
                         A{rx},{ry} 0 0 1 {x},{y_h_ry} V{y_ry} \
                         A{rx},{ry} 0 0 1 {x_rx},{y} Z",
                        x_rx = x + rx,
                        x_w_rx = x + ww - rx,
                        x_w = x + ww,
                        y_ry = y + ry,
                        y_h_ry = y + hh - ry,
                        y_h = y + hh,
                    );
                    self.arcs += 1;
                    self.add_path_data(&d, m, layer, &style, Some(true))?;
                } else if ww > 0.0 && hh > 0.0 {
                    let raw_pts = [(x, y), (x + ww, y), (x + ww, y + hh), (x, y + hh), (x, y)];
                    let mut pts = Vec::with_capacity(5);
                    for p in raw_pts {
                        let tp = apply_mat(m, p);
                        if !tp.0.is_finite() || !tp.1.is_finite() {
                            return Err(SvgImportError::Parse);
                        }
                        pts.push(tp);
                    }
                    self.push_item(
                        PlanGeometry::Polyline(pts),
                        BaseNameId::Rectangle,
                        layer,
                        &style,
                    )?;
                }
            }
            "line" => {
                let p0 = apply_mat(m, (attr_f64(node, "x1", 0.0)?, attr_f64(node, "y1", 0.0)?));
                let p1 = apply_mat(m, (attr_f64(node, "x2", 0.0)?, attr_f64(node, "y2", 0.0)?));
                if !p0.0.is_finite() || !p0.1.is_finite() || !p1.0.is_finite() || !p1.1.is_finite()
                {
                    return Err(SvgImportError::Parse);
                }
                self.push_item(
                    PlanGeometry::Line([p0.0, p0.1, p1.0, p1.1]),
                    BaseNameId::Line,
                    layer,
                    &style,
                )?;
            }
            "polyline" | "polygon" => {
                let nums = extract_numbers(node.attr("points").unwrap_or(""))?;
                let pairs = nums.len() / 2;
                let mut pts = Vec::with_capacity(pairs + usize::from(tag == "polygon"));
                for k in 0..pairs {
                    let tp = apply_mat(m, (nums[2 * k], nums[2 * k + 1]));
                    if !tp.0.is_finite() || !tp.1.is_finite() {
                        return Err(SvgImportError::Parse);
                    }
                    pts.push(tp);
                }
                if tag == "polygon" && !pts.is_empty() {
                    pts.push(pts[0]);
                }
                if pts.len() >= 2 {
                    self.push_item(
                        PlanGeometry::Polyline(pts),
                        BaseNameId::Polyline,
                        layer,
                        &style,
                    )?;
                }
            }
            "use" => {
                let href = node
                    .attr("href")
                    .filter(|s| !s.is_empty())
                    .or_else(|| node.attr_ns(XLINK_NS, "href"))
                    .unwrap_or("");
                let target_id = href.strip_prefix('#').unwrap_or("");
                let target = if target_id.is_empty() {
                    None
                } else {
                    self.ids.get(target_id).copied()
                };
                match target {
                    Some(target_idx)
                        if target_idx != node_idx
                            && !resolving.contains(&target_idx)
                            && resolving.len() < SVG_IMPORT_MAX_USE_DEPTH =>
                    {
                        let ux = attr_f64(node, "x", 0.0)?;
                        let uy = attr_f64(node, "y", 0.0)?;
                        let use_m = mat_mul(m, [1.0, 0.0, 0.0, 1.0, ux, uy]);
                        resolving.push(target_idx);
                        let res = self.walk(target_idx, use_m, layer, &style, resolving);
                        resolving.pop();
                        res?;
                    }
                    _ => {
                        self.skipped += 1;
                    }
                }
                return Ok(());
            }
            "text" | "image" | "tspan" => {
                self.skipped += 1;
                return Ok(());
            }
            _ => {}
        }

        if matches!(tag, "svg" | "g" | "a" | "switch" | "symbol")
            || tag == self.root_local_tag.as_str()
        {
            for &child_idx in &node.children {
                self.walk(child_idx, m, layer, &style, resolving)?;
            }
        }
        Ok(())
    }
}

/// Parse an SVG UTF-8 document and return the complete import plan.
pub fn plan_svg(
    xml_bytes: &[u8],
    model_unit_mm: f64,
    offset: (f64, f64),
) -> Result<SvgImportPlan, SvgImportError> {
    plan_svg_with(xml_bytes, model_unit_mm, offset, false)
}

/// [`plan_svg`], except that every path with elliptical arcs (`A`/`a`, and a
/// rounded `rect`) is ONE exact [`PlanGeometry::RationalCubic`] instead of the
/// legacy cubic approximation. The native host's Import uses this.
pub fn plan_svg_exact(
    xml_bytes: &[u8],
    model_unit_mm: f64,
    offset: (f64, f64),
) -> Result<SvgImportPlan, SvgImportError> {
    plan_svg_with(xml_bytes, model_unit_mm, offset, true)
}

fn plan_svg_with(
    xml_bytes: &[u8],
    model_unit_mm: f64,
    offset: (f64, f64),
    exact_arcs: bool,
) -> Result<SvgImportPlan, SvgImportError> {
    if xml_bytes.len() > SVG_IMPORT_MAX_INPUT_BYTES
        || !model_unit_mm.is_finite()
        || model_unit_mm <= 0.0
        || !offset.0.is_finite()
        || !offset.1.is_finite()
    {
        return Err(SvgImportError::Input);
    }
    let src = std::str::from_utf8(xml_bytes).map_err(|_| SvgImportError::Input)?;
    let doc = XmlParser::new(src).parse_document()?;
    let root = &doc.nodes[doc.root];

    // Parse viewBox: whitespace and/or comma separated numbers.
    let mut vb: Vec<f64> = Vec::new();
    if let Some(vb_raw) = root.attr("viewBox") {
        for tok in vb_raw.split(|c: char| c.is_ascii_whitespace() || c == ',') {
            if !tok.is_empty() {
                let v = tok.parse::<f64>().map_err(|_| SvgImportError::Parse)?;
                if !v.is_finite() {
                    return Err(SvgImportError::Parse);
                }
                vb.push(v);
            }
        }
    }

    let (w, wu) = num_unit(root.attr("width"));
    let (h, hu) = num_unit(root.attr("height"));

    let (has_explicit_unit_scale, s, width_val, width_unit, vb_width) = if vb.len() == 4
        && w.is_some_and(|wv| wv != 0.0)
        && svg_unit_mm(&wu).is_some()
        && wu != "%"
    {
        if vb[2] == 0.0 {
            return Err(SvgImportError::Parse);
        }
        let wv = w.unwrap_or(0.0);
        let s = wv * svg_unit_mm(&wu).unwrap_or(PX_MM) / vb[2];
        if !s.is_finite() {
            return Err(SvgImportError::Parse);
        }
        (true, s, wv, wu.clone(), vb[2])
    } else {
        (false, PX_MM, w.unwrap_or(0.0), wu.clone(), 0.0)
    };

    let (left, top) = if vb.len() == 4 {
        (vb[0], vb[1] + vb[3])
    } else {
        let top = if let Some(hv) = h {
            if hv != 0.0 {
                hv * svg_unit_mm(&hu).unwrap_or(PX_MM) / s
            } else {
                0.0
            }
        } else {
            0.0
        };
        (0.0, top)
    };

    let k = s / model_unit_mm;
    let base = [k, 0.0, 0.0, -k, -k * left + offset.0, k * top + offset.1];
    if base.iter().any(|c| !c.is_finite()) {
        return Err(SvgImportError::Parse);
    }

    let page_size = if vb.len() == 4 {
        Some(((vb[2] * k).abs(), (vb[3] * k).abs()))
    } else if let (Some(wv), Some(hv)) = (w, h) {
        if wv != 0.0 && hv != 0.0 {
            Some((
                (wv * svg_unit_mm(&wu).unwrap_or(PX_MM) / model_unit_mm).abs(),
                (hv * svg_unit_mm(&hu).unwrap_or(PX_MM) / model_unit_mm).abs(),
            ))
        } else {
            None
        }
    } else {
        None
    };

    let mut ids: HashMap<&str, usize> = HashMap::new();
    for (idx, node) in doc.nodes.iter().enumerate() {
        if let Some(id) = node.attr("id") {
            if !id.is_empty() {
                ids.insert(id, idx);
            }
        }
    }

    let mut planner = Planner {
        doc: &doc,
        ids,
        root_local_tag: root.local_tag.clone(),
        layer_colors: HashMap::new(),
        layer_indices: HashMap::new(),
        layers: Vec::new(),
        items: Vec::new(),
        arcs: 0,
        skipped: 0,
        clipped: 0,
        exact_arcs,
    };

    let empty_style = Style::default();
    let mut resolving = Vec::new();
    for &child_idx in &root.children {
        planner.walk(child_idx, base, None, &empty_style, &mut resolving)?;
    }

    Ok(SvgImportPlan {
        has_explicit_unit_scale,
        user_unit_mm: s,
        width_val,
        width_unit,
        vb_width,
        page_size,
        arcs: planner.arcs,
        skipped: planner.skipped,
        clipped: planner.clipped,
        layers: planner.layers,
        items: planner.items,
    })
}

// ---------------------------------------------------------------------------
// Binary wire encoding (`SVGI\0\0\0\x01`)
// ---------------------------------------------------------------------------

fn encode_str(out: &mut Vec<u8>, s: &str) -> Result<(), SvgImportError> {
    let len = u32::try_from(s.len()).map_err(|_| SvgImportError::Limit)?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

pub fn encode_plan(plan: &SvgImportPlan) -> Result<Vec<u8>, SvgImportError> {
    let mut out = Vec::with_capacity(256 + plan.items.len().saturating_mul(64));
    out.extend_from_slice(PLAN_MAGIC);
    out.push(u8::from(plan.has_explicit_unit_scale));
    out.extend_from_slice(&plan.user_unit_mm.to_le_bytes());
    out.extend_from_slice(&plan.width_val.to_le_bytes());
    out.extend_from_slice(&plan.vb_width.to_le_bytes());
    encode_str(&mut out, &plan.width_unit)?;

    match plan.page_size {
        Some((pw, ph)) => {
            out.push(1);
            out.extend_from_slice(&pw.to_le_bytes());
            out.extend_from_slice(&ph.to_le_bytes());
        }
        None => {
            out.push(0);
            out.extend_from_slice(&0.0_f64.to_le_bytes());
            out.extend_from_slice(&0.0_f64.to_le_bytes());
        }
    }

    out.extend_from_slice(&plan.arcs.to_le_bytes());
    out.extend_from_slice(&plan.skipped.to_le_bytes());
    out.extend_from_slice(&plan.clipped.to_le_bytes());

    let layer_count = u32::try_from(plan.layers.len()).map_err(|_| SvgImportError::Limit)?;
    out.extend_from_slice(&layer_count.to_le_bytes());
    for (name, (r, g, b)) in &plan.layers {
        encode_str(&mut out, name)?;
        out.push(*r);
        out.push(*g);
        out.push(*b);
    }

    let item_count = u32::try_from(plan.items.len()).map_err(|_| SvgImportError::Limit)?;
    out.extend_from_slice(&item_count.to_le_bytes());
    for item in &plan.items {
        let kind: u8 = match &item.geom {
            PlanGeometry::Line(_) => 1,
            PlanGeometry::Polyline(_) => 2,
            PlanGeometry::CubicBezier { .. } => 3,
            PlanGeometry::Conic(_) => 4,
            // The legacy wire format has no exact rational path.
            PlanGeometry::RationalCubic { .. } => return Err(SvgImportError::Input),
        };
        out.push(kind);
        out.push(item.base_name as u8);
        out.extend_from_slice(&item.layer_index.to_le_bytes());
        match &item.geom {
            PlanGeometry::Line(coords) => {
                for v in coords {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            PlanGeometry::Polyline(pts) => {
                let n = u32::try_from(pts.len()).map_err(|_| SvgImportError::Limit)?;
                out.extend_from_slice(&n.to_le_bytes());
                for &(x, y) in pts {
                    out.extend_from_slice(&x.to_le_bytes());
                    out.extend_from_slice(&y.to_le_bytes());
                }
            }
            PlanGeometry::CubicBezier { closed, ctrl } => {
                out.push(u8::from(*closed));
                let n = u32::try_from(ctrl.len()).map_err(|_| SvgImportError::Limit)?;
                out.extend_from_slice(&n.to_le_bytes());
                for &(x, y) in ctrl {
                    out.extend_from_slice(&x.to_le_bytes());
                    out.extend_from_slice(&y.to_le_bytes());
                }
            }
            PlanGeometry::Conic(pts) => {
                for &(x, y, w) in pts {
                    out.extend_from_slice(&x.to_le_bytes());
                    out.extend_from_slice(&y.to_le_bytes());
                    out.extend_from_slice(&w.to_le_bytes());
                }
            }
            PlanGeometry::RationalCubic { .. } => return Err(SvgImportError::Input),
        }
        if out.len() > SVG_IMPORT_MAX_OUTPUT_BYTES {
            return Err(SvgImportError::Limit);
        }
    }

    if out.len() > SVG_IMPORT_MAX_OUTPUT_BYTES {
        return Err(SvgImportError::Limit);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// C ABI exports (strictly sound over uninitialized caller buffers)
// ---------------------------------------------------------------------------

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Return the stable SVG import ABI version (`1`).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_svg_import_abi_version() -> u32 {
    SVG_IMPORT_ABI_VERSION
}

/// Parse an SVG UTF-8 byte buffer and encode the binary import plan into a
/// caller-owned buffer using a checked two-pass size query.
///
/// # Safety
///
/// - `out_len` must be non-null, aligned, and writable for one `usize`.
/// - `xml_ptr` must be readable for `xml_len` bytes (null allowed only when `xml_len == 0`).
/// - `out_ptr` must be writable for `out_cap` bytes (null allowed only when `out_cap == 0`).
/// - No two non-empty buffers among `xml_ptr`, `out_ptr`, and `out_len` may overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_svg_import_plan_v1(
    xml_ptr: *const u8,
    xml_len: usize,
    model_unit_mm: f64,
    offset_x: f64,
    offset_y: f64,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    // 1. Validate ALL pointer regions and check ALL pairwise byte-range overlaps
    //    STRICTLY BEFORE any memory reads or writes.
    if out_len.is_null() {
        return ERR_NULL;
    }
    let Some(r_out_len) = byte_range(out_len.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(r_xml) = byte_range(xml_ptr, xml_len) else {
        return ERR_NULL;
    };
    let Some(r_out) = byte_range(out_ptr.cast_const(), out_cap) else {
        return ERR_NULL;
    };
    if ranges_overlap(r_xml, r_out)
        || ranges_overlap(r_xml, r_out_len)
        || ranges_overlap(r_out, r_out_len)
    {
        return ERR_NULL;
    }

    // 2. Validate scalar inputs and size bounds before reading XML memory.
    if xml_len > SVG_IMPORT_MAX_INPUT_BYTES
        || !model_unit_mm.is_finite()
        || model_unit_mm <= 0.0
        || !offset_x.is_finite()
        || !offset_y.is_finite()
    {
        return ERR_INPUT;
    }

    let Some(xml_bytes) = (unsafe { crate::checked_slice(xml_ptr, xml_len) }) else {
        return ERR_NULL;
    };

    // 3. Parse and encode plan.
    let plan = match plan_svg(xml_bytes, model_unit_mm, (offset_x, offset_y)) {
        Ok(p) => p,
        Err(e) => return e.code(),
    };
    let encoded = match encode_plan(&plan) {
        Ok(b) => b,
        Err(e) => return e.code(),
    };

    // 4. Write required length via ptr::write (safe over MaybeUninit<usize>).
    unsafe { ptr::write(out_len, encoded.len()) };

    if out_cap < encoded.len() {
        return ERR_SHORT;
    }
    if !encoded.is_empty() {
        unsafe { ptr::copy_nonoverlapping(encoded.as_ptr(), out_ptr, encoded.len()) };
    }
    OK
}

// ---------------------------------------------------------------------------
// Hand-derived unit tests & FFI MaybeUninit soundness tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn eval_rational_quad_bezier(
        p0: (f64, f64, f64),
        p1: (f64, f64, f64),
        p2: (f64, f64, f64),
        t: f64,
    ) -> (f64, f64) {
        let u = 1.0 - t;
        let b0 = u * u * p0.2;
        let b1 = 2.0 * u * t * p1.2;
        let b2 = t * t * p2.2;
        let denom = b0 + b1 + b2;
        (
            (b0 * p0.0 + b1 * p1.0 + b2 * p2.0) / denom,
            (b0 * p0.1 + b1 * p1.1 + b2 * p2.1) / denom,
        )
    }

    #[test]
    fn viewbox_and_physical_mm_width_scales_exact_user_units() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="50mm" viewBox="0 0 200 100">
            <line x1="20" y1="10" x2="120" y2="60"/>
        </svg>"#;
        // s = 100mm / 200 = 0.5 mm/user-unit; in mm model (model_unit_mm = 1.0): k = 0.5
        // x' = 0.5 * x, y' = 0.5 * (100 - y)
        let plan = plan_svg(svg, 1.0, (0.0, 0.0)).expect("plan");
        assert!(plan.has_explicit_unit_scale);
        assert!((plan.user_unit_mm - 0.5).abs() < 1e-12);
        assert_eq!(plan.page_size, Some((100.0, 50.0)));
        assert_eq!(plan.items.len(), 1);
        match &plan.items[0].geom {
            PlanGeometry::Line(c) => {
                assert!((c[0] - 10.0).abs() < 1e-12);
                assert!((c[1] - 45.0).abs() < 1e-12);
                assert!((c[2] - 60.0).abs() < 1e-12);
                assert!((c[3] - 20.0).abs() < 1e-12);
            }
            other => panic!("expected Line, got {other:?}"),
        }

        // Same SVG into an Inch model (model_unit_mm = 25.4) with page offset (5, 10)
        let plan_in = plan_svg(svg, 25.4, (5.0, 10.0)).expect("plan_in");
        let (pw, ph) = plan_in.page_size.expect("page_size");
        assert!((pw - 100.0 / 25.4).abs() < 1e-12);
        assert!((ph - 50.0 / 25.4).abs() < 1e-12);
        match &plan_in.items[0].geom {
            PlanGeometry::Line(c) => {
                assert!((c[0] - (10.0 / 25.4 + 5.0)).abs() < 1e-12);
                assert!((c[1] - (45.0 / 25.4 + 10.0)).abs() < 1e-12);
            }
            other => panic!("expected Line, got {other:?}"),
        }
    }

    #[test]
    fn percent_and_missing_units_fall_back_to_css_px() {
        // Percent width with viewBox -> falls back to CSS px = 25.4/96 mm
        let svg_pct = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%" viewBox="0 0 96 96">
            <line x1="0" y1="96" x2="96" y2="0"/>
        </svg>"#;
        let p_pct = plan_svg(svg_pct, 1.0, (0.0, 0.0)).expect("pct");
        assert!(!p_pct.has_explicit_unit_scale);
        assert!((p_pct.user_unit_mm - PX_MM).abs() < 1e-15);
        let (pw, ph) = p_pct.page_size.expect("page_size");
        assert!((pw - 25.4).abs() < 1e-12);
        assert!((ph - 25.4).abs() < 1e-12);

        // Missing width/height and no viewBox -> CSS px = 25.4/96 mm, top = 0
        let svg_missing = br#"<svg xmlns="http://www.w3.org/2000/svg">
            <line x1="96" y1="0" x2="96" y2="-96"/>
        </svg>"#;
        let p_miss = plan_svg(svg_missing, 1.0, (0.0, 0.0)).expect("missing");
        assert!(!p_miss.has_explicit_unit_scale);
        assert!((p_miss.user_unit_mm - PX_MM).abs() < 1e-15);
        assert_eq!(p_miss.page_size, None);
        match &p_miss.items[0].geom {
            PlanGeometry::Line(c) => {
                assert!((c[0] - 25.4).abs() < 1e-12);
                assert!((c[1] - 0.0).abs() < 1e-12);
                assert!((c[2] - 25.4).abs() < 1e-12);
                assert!((c[3] - 25.4).abs() < 1e-12);
            }
            other => panic!("expected Line, got {other:?}"),
        }
    }

    #[test]
    fn nested_transforms_compose_in_svg_parent_then_child_order() {
        // Non-commuting nested transforms:
        // Outer group: translate(10, 20) scale(2, 3)
        // Inner group: rotate(90)
        // Element: matrix(1, 0, 0, 1, 5, 0) on point (1, 0)
        // Hand derivation in SVG user coords:
        //   matrix(1,0,0,1,5,0) * (1, 0) = (6, 0)
        //   rotate(90) * (6, 0)          = (0, 6)
        //   scale(2, 3) * (0, 6)         = (0, 18)
        //   translate(10, 20) * (0, 18)  = (10, 38)
        // With width="100mm" viewBox="0 0 100 100" (k = 1, top = 100):
        //   model point = (10, 100 - 38) = (10, 62).
        // (If parent/child order were reversed, translate would be rotated/scaled -> completely different!)
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
            <g transform="translate(10, 20) scale(2, 3)">
                <g transform="rotate(90)">
                    <line x1="1" y1="0" x2="2" y2="0" transform="matrix(1, 0, 0, 1, 5, 0)"/>
                </g>
            </g>
        </svg>"#;
        let plan = plan_svg(svg, 1.0, (0.0, 0.0)).expect("nested");
        assert_eq!(plan.items.len(), 1);
        match &plan.items[0].geom {
            PlanGeometry::Line(c) => {
                // p0: (1,0) -> (6,0) -> (0,6) -> (0,18) -> (10,38) -> model (10, 62)
                assert!((c[0] - 10.0).abs() < 1e-12, "x0={}", c[0]);
                assert!((c[1] - 62.0).abs() < 1e-12, "y0={}", c[1]);
                // p1: (2,0) -> (7,0) -> (0,7) -> (0,21) -> (10,41) -> model (10, 59)
                assert!((c[2] - 10.0).abs() < 1e-12, "x1={}", c[2]);
                assert!((c[3] - 59.0).abs() < 1e-12, "y1={}", c[3]);
            }
            other => panic!("expected Line, got {other:?}"),
        }
    }

    #[test]
    fn use_self_reference_and_indirect_cycle_refused_without_recursion() {
        let svg =
            br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
            width="100mm" height="100mm" viewBox="0 0 100 100">
            <defs>
                <g id="cycle_a"><use href="#cycle_b"/></g>
                <g id="cycle_b"><use xlink:href="#cycle_a"/></g>
                <line id="good" x1="0" y1="0" x2="10" y2="0"/>
            </defs>
            <use id="self_loop" href="#self_loop" x="5" y="5"/>
            <use href="#cycle_a"/>
            <use href="#missing_id"/>
            <use xlink:href="#good" x="20" y="30"/>
        </svg>"##;
        let plan = plan_svg(svg, 1.0, (0.0, 0.0)).expect("use cycles");
        // self_loop skipped (1), cycle_a->cycle_b->cycle_a skipped (1), missing_id skipped (1)
        assert_eq!(plan.skipped, 3);
        assert_eq!(plan.items.len(), 1);
        match &plan.items[0].geom {
            PlanGeometry::Line(c) => {
                // (20, 30) -> (30, 30) flipped in y=100 => (20, 70) -> (30, 70)
                assert!((c[0] - 20.0).abs() < 1e-12);
                assert!((c[1] - 70.0).abs() < 1e-12);
                assert!((c[2] - 30.0).abs() < 1e-12);
                assert!((c[3] - 70.0).abs() < 1e-12);
            }
            other => panic!("expected Line, got {other:?}"),
        }
    }

    #[test]
    fn stroke_versus_fill_layer_colour_and_inkscape_layer_disambiguation() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg"
            xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape"
            width="100mm" height="100mm" viewBox="0 0 100 100">
            <g inkscape:groupmode="layer" inkscape:label="Cut" style="stroke:#ff0000;fill:#0000ff">
                <line x1="0" y1="0" x2="10" y2="0"/>
                <line x1="0" y1="10" x2="10" y2="10" stroke="none" fill="#00ff00"/>
            </g>
            <line x1="0" y1="20" x2="10" y2="20" fill="rgb(0%, 50%, 100%)" stroke="none"/>
            <line x1="0" y1="30" x2="10" y2="30" stroke="#000000" fill="none"/>
            <rect x="0" y="0" width="100" height="100" stroke="none" fill="none"/>
        </svg>"##;
        let plan = plan_svg(svg, 1.0, (0.0, 0.0)).expect("layers");
        assert_eq!(plan.items.len(), 4); // unpainted rect skipped
        assert_eq!(
            plan.layers,
            vec![
                ("Cut".to_string(), (255, 0, 0)),
                ("Cut [#00FF00]".to_string(), (0, 255, 0)),
                // IEEE-754: 50.0 * 2.55 == 127.49999999999999 -> rounds to 127 (0x7F)
                ("Vector #007FFF".to_string(), (0, 127, 255)),
            ]
        );
        assert_eq!(plan.items[0].layer_index, 0); // stroke wins over fill
        assert_eq!(plan.items[1].layer_index, 1); // fill-only disambiguates layer
        assert_eq!(plan.items[2].layer_index, 2); // unlabelled non-black -> Vector #RRGGBB
        assert_eq!(plan.items[3].layer_index, -1); // unlabelled black -> None
    }

    #[test]
    fn circle_imports_as_exact_rational_circle_under_transform() {
        // Matches spike/test_import.py: no viewBox (px = 25.4/96), scale(2), cx=48, cy=48, r=24
        // Expected exact circle: centre (96 px, (96 - 96) px) = (25.4, 0.0), radius = 48 px = 12.7 mm
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96">
            <circle cx="48" cy="48" r="24" transform="scale(2)"/>
        </svg>"#;
        let plan = plan_svg(svg, 1.0, (0.0, 0.0)).expect("circle");
        assert_eq!(plan.arcs, 0);
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].base_name, BaseNameId::Circle);
        let PlanGeometry::Conic(net) = &plan.items[0].geom else {
            panic!("expected exact rational Conic");
        };
        let expected_c = (25.4_f64, 0.0_f64);
        let expected_r = 12.7_f64;
        // Verify exact rational weights
        for (i, pt) in net.iter().enumerate() {
            let expected_w = if i % 2 == 0 { 1.0 } else { FRAC_1_SQRT_2 };
            assert!((pt.2 - expected_w).abs() < 1e-15);
        }
        // Evaluate all 4 rational quadratic arcs at 20 points each and verify exact radius!
        for span in 0..4 {
            let p0 = net[2 * span];
            let p1 = net[2 * span + 1];
            let p2 = net[2 * span + 2];
            for step in 0..=20 {
                let t = step as f64 / 20.0;
                let (x, y) = eval_rational_quad_bezier(p0, p1, p2, t);
                let dist = (x - expected_c.0).dhypot(y - expected_c.1);
                assert!(
                    (dist - expected_r).abs() < 1e-12,
                    "span {span} t={t}: dist={dist} expected={expected_r}"
                );
            }
        }
    }

    #[test]
    fn malformed_xml_and_oversized_inputs_refused_cleanly() {
        // Mismatched tag
        assert_eq!(
            plan_svg(b"<svg><g></svg>", 1.0, (0.0, 0.0)).unwrap_err(),
            SvgImportError::Xml
        );
        // Unclosed tag
        assert_eq!(
            plan_svg(b"<svg><line x1=\"0\"", 1.0, (0.0, 0.0)).unwrap_err(),
            SvgImportError::Xml
        );
        // Empty input
        assert_eq!(
            plan_svg(b"   ", 1.0, (0.0, 0.0)).unwrap_err(),
            SvgImportError::Xml
        );
        // DTD entity expansion attempt
        assert_eq!(
            plan_svg(
                b"<!DOCTYPE svg [<!ENTITY lol \"lol\">]><svg/>",
                1.0,
                (0.0, 0.0)
            )
            .unwrap_err(),
            SvgImportError::Xml
        );
        // Unknown entity
        assert_eq!(
            plan_svg(b"<svg id=\"&unknown;\"/>", 1.0, (0.0, 0.0)).unwrap_err(),
            SvgImportError::Xml
        );
        // Invalid UTF-8
        assert_eq!(
            plan_svg(&[0xFF, 0xFE], 1.0, (0.0, 0.0)).unwrap_err(),
            SvgImportError::Input
        );
        // Invalid model_unit_mm
        assert_eq!(
            plan_svg(b"<svg/>", 0.0, (0.0, 0.0)).unwrap_err(),
            SvgImportError::Input
        );
        assert_eq!(
            plan_svg(b"<svg/>", f64::NAN, (0.0, 0.0)).unwrap_err(),
            SvgImportError::Input
        );
        // Excessive XML nesting depth
        let mut deep = String::new();
        for _ in 0..(SVG_IMPORT_MAX_XML_DEPTH + 4) {
            deep.push_str("<g>");
        }
        for _ in 0..(SVG_IMPORT_MAX_XML_DEPTH + 4) {
            deep.push_str("</g>");
        }
        assert_eq!(
            plan_svg(deep.as_bytes(), 1.0, (0.0, 0.0)).unwrap_err(),
            SvgImportError::Limit
        );
    }

    #[test]
    fn ffi_maybe_uninit_short_ok_and_overlap_rejection() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
            <rect x="10" y="20" width="30" height="40"/>
            <text>ignored</text>
        </svg>"#;

        // 1. Two-pass size query with MaybeUninit<usize> and null out_ptr -> ERR_SHORT
        let mut required = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_svg_import_plan_v1(
                svg.as_ptr(),
                svg.len(),
                1.0,
                0.0,
                0.0,
                ptr::null_mut(),
                0,
                required.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SHORT);
        let req_len = unsafe { required.assume_init() };
        assert!(req_len >= PLAN_MAGIC.len());

        // 2. Undersized MaybeUninit output buffer -> ERR_SHORT without writing
        let mut small_buf = [MaybeUninit::<u8>::uninit(); 4];
        let mut required2 = MaybeUninit::<usize>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_svg_import_plan_v1(
                svg.as_ptr(),
                svg.len(),
                1.0,
                0.0,
                0.0,
                small_buf.as_mut_ptr().cast::<u8>(),
                small_buf.len(),
                required2.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { required2.assume_init() }, req_len);

        // 3. Exact MaybeUninit output buffer -> OK and valid magic header
        let mut out_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); req_len];
        let mut written = MaybeUninit::<usize>::uninit();
        let rc_ok = unsafe {
            narwhal_pure_core_svg_import_plan_v1(
                svg.as_ptr(),
                svg.len(),
                1.0,
                0.0,
                0.0,
                out_buf.as_mut_ptr().cast::<u8>(),
                out_buf.len(),
                written.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(unsafe { written.assume_init() }, req_len);
        let initialized: Vec<u8> = out_buf.iter().map(|b| unsafe { b.assume_init() }).collect();
        assert_eq!(&initialized[..8], PLAN_MAGIC);

        // 4. Overlap rejection: xml overlaps out
        let mut shared = svg.to_vec();
        let mut out_len_val = MaybeUninit::<usize>::uninit();
        let rc_ov1 = unsafe {
            narwhal_pure_core_svg_import_plan_v1(
                shared.as_ptr(),
                shared.len(),
                1.0,
                0.0,
                0.0,
                shared.as_mut_ptr(),
                shared.len(),
                out_len_val.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ov1, ERR_NULL);

        // 5. Overlap rejection: out overlaps out_len
        let mut len_slot = MaybeUninit::<usize>::uninit();
        let rc_ov2 = unsafe {
            narwhal_pure_core_svg_import_plan_v1(
                svg.as_ptr(),
                svg.len(),
                1.0,
                0.0,
                0.0,
                len_slot.as_mut_ptr().cast::<u8>(),
                size_of::<usize>(),
                len_slot.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ov2, ERR_NULL);

        // 6. Overlap rejection: xml overlaps out_len
        let mut xml_and_len = [0usize; 4];
        let rc_ov3 = unsafe {
            narwhal_pure_core_svg_import_plan_v1(
                xml_and_len.as_ptr().cast::<u8>(),
                size_of::<usize>(),
                1.0,
                0.0,
                0.0,
                ptr::null_mut(),
                0,
                xml_and_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ov3, ERR_NULL);

        // 7. Oversized xml_len rejected cleanly before reading memory
        let rc_huge = unsafe {
            narwhal_pure_core_svg_import_plan_v1(
                svg.as_ptr(),
                SVG_IMPORT_MAX_INPUT_BYTES + 1,
                1.0,
                0.0,
                0.0,
                ptr::null_mut(),
                0,
                out_len_val.as_mut_ptr(),
            )
        };
        assert_eq!(rc_huge, ERR_INPUT);
    }

    #[test]
    fn shape_elements_visibility_clip_and_inkscape_paths() {
        let svg = br##"<?xml version="1.0" encoding="UTF-8" standalone="no"?>
        <svg width="210mm" height="297mm" viewBox="0 0 210 297"
             xmlns="http://www.w3.org/2000/svg"
             xmlns:svg="http://www.w3.org/2000/svg">
          <g id="g1" transform="translate(10,5)" clip-path="url(#cp1)">
            <path id="c1" style="fill:none;stroke:#000000"
                  d="m 125,100 a 25,25 0 0 1 -25,25 25,25 0 0 1 -25,-25 25,25 0 0 1 25,-25 25,25 0 0 1 25,25 z"/>
            <path id="r1" style="fill:none;stroke:#000000"
                  d="M 20,30 H 60 V 50 H 20 Z"/>
          </g>
          <rect x="0" y="0" width="20" height="10" rx="2"/>
          <ellipse cx="50" cy="50" rx="12" ry="6"/>
          <polyline points="0,0 10,0 10,10"/>
          <polygon points="0,0 10,0 10,10"/>
          <g display="none"><line x1="0" y1="0" x2="100" y2="100"/></g>
          <line x1="0" y1="0" x2="10" y2="10" visibility="hidden"/>
          <image href="a.png"/>
        </svg>"##;
        let plan = plan_svg(svg, 1.0, (0.0, 0.0)).expect("shapes");
        assert_eq!(plan.clipped, 1);
        assert_eq!(plan.arcs, 2); // c1 path + rounded rect
        assert_eq!(plan.skipped, 1); // <image>
        assert_eq!(plan.items.len(), 6);

        // 0: c1 -> 4 cubic spans = 13 control points, closed
        match &plan.items[0].geom {
            PlanGeometry::CubicBezier { closed, ctrl } => {
                assert!(*closed);
                assert_eq!(ctrl.len(), 13);
            }
            other => panic!("expected CubicBezier for c1, got {other:?}"),
        }
        // 1: r1 -> straight path -> 5-point closed polyline
        match &plan.items[1].geom {
            PlanGeometry::Polyline(pts) => {
                assert_eq!(pts.len(), 5);
                assert!((pts[0].0 - 30.0).abs() < 1e-12);
                assert!((pts[0].1 - 262.0).abs() < 1e-12);
                assert_eq!(pts[0], pts[4]);
            }
            other => panic!("expected Polyline for r1, got {other:?}"),
        }
        // 2: rounded rect -> CubicBezier, closed
        match &plan.items[2].geom {
            PlanGeometry::CubicBezier { closed, .. } => assert!(*closed),
            other => panic!("expected CubicBezier for rounded rect, got {other:?}"),
        }
        // 3: ellipse -> exact rational Conic with base_name Ellipse
        assert_eq!(plan.items[3].base_name, BaseNameId::Ellipse);
        assert!(matches!(plan.items[3].geom, PlanGeometry::Conic(_)));
        // 4: polyline (3 pts)
        match &plan.items[4].geom {
            PlanGeometry::Polyline(pts) => assert_eq!(pts.len(), 3),
            other => panic!("expected Polyline, got {other:?}"),
        }
        // 5: polygon (4 pts, closed back to first)
        match &plan.items[5].geom {
            PlanGeometry::Polyline(pts) => {
                assert_eq!(pts.len(), 4);
                assert_eq!(pts[0], pts[3]);
            }
            other => panic!("expected closed polygon Polyline, got {other:?}"),
        }
    }

    /// Independent witness: the rational Bernstein form of one cubic span.
    fn rational_cubic_at(p: &[(f64, f64)], w: &[f64], t: f64) -> (f64, f64) {
        let u = 1.0 - t;
        let b = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        let (mut x, mut y, mut d) = (0.0, 0.0, 0.0);
        for k in 0..4 {
            x += b[k] * w[k] * p[k].0;
            y += b[k] * w[k] * p[k].1;
            d += b[k] * w[k];
        }
        (x / d, y / d)
    }

    /// Path arcs import EXACTLY (exact plan only): a full circle written as two
    /// `A` half arcs, a rotated elliptical arc and a rounded rect. Every point
    /// of every span lies on the true conic to 1e-12 -- the legacy cubic
    /// approximation is ~2.7e-4 r off and fails this -- and the legacy plan
    /// is unchanged (still approximate cubics).
    #[test]
    fn path_arcs_import_as_exact_rational_cubics() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
<path d="M 60 50 A 10 10 0 0 1 40 50 A 10 10 0 0 1 60 50 Z"/>
<path d="M 70 20 a 20 12 30 1 0 -15 10"/>
<rect x="5" y="5" width="30" height="20" rx="4"/>
</svg>"#;
        let legacy = plan_svg(svg, 1.0, (0.0, 0.0)).unwrap();
        assert!(legacy
            .items
            .iter()
            .all(|i| matches!(i.geom, PlanGeometry::CubicBezier { .. })));
        let plan = plan_svg_exact(svg, 1.0, (0.0, 0.0)).unwrap();
        assert_eq!(plan.items.len(), 3);
        // Model frame: y up, page height 100 (the plan flips y).
        let on = |i: usize, f: &dyn Fn(f64, f64) -> f64| {
            let PlanGeometry::RationalCubic { ctrl, weights, .. } = &plan.items[i].geom else {
                panic!("item {i} is not exact: {:?}", plan.items[i].geom);
            };
            assert_eq!(ctrl.len(), weights.len());
            assert_eq!((ctrl.len() - 1) % 3, 0);
            let mut worst = 0.0f64;
            for s in 0..(ctrl.len() - 1) / 3 {
                for k in 0..=32 {
                    let (x, y) = rational_cubic_at(
                        &ctrl[3 * s..3 * s + 4],
                        &weights[3 * s..3 * s + 4],
                        f64::from(k) / 32.0,
                    );
                    worst = worst.max(f(x, y).abs());
                }
            }
            worst
        };
        // Circle centre (50, 50) radius 10.
        let e = on(0, &|x, y| ((x - 50.0).dhypot(y - 50.0)) - 10.0);
        assert!(e < 1e-12, "circle error {e}");
        // Ellipse rx 20, ry 12, rotated 30 deg in SVG (y down) => -30 deg in
        // model (y up): recover the centre independently by the SVG spec.
        let PlanGeometry::RationalCubic { ctrl, .. } = &plan.items[1].geom else {
            panic!()
        };
        let (start, end) = (ctrl[0], *ctrl.last().unwrap());
        assert!((start.0 - 70.0).abs() < 1e-12 && (start.1 - 80.0).abs() < 1e-12);
        assert!((end.0 - 55.0).abs() < 1e-12 && (end.1 - 70.0).abs() < 1e-12);
        // Any ellipse with these axes through both ends: implicit form about the
        // F.6 centre computed here from scratch.
        let phi = (30.0f64).to_radians();
        let (x1, y1, x2, y2) = (70.0, 20.0, 55.0, 30.0);
        let (dx, dy) = ((x1 - x2) / 2.0, (y1 - y2) / 2.0);
        let (x1p, y1p) = (
            phi.dcos() * dx + phi.dsin() * dy,
            -phi.dsin() * dx + phi.dcos() * dy,
        );
        let (rx, ry) = (20.0f64, 12.0f64);
        assert!(
            x1p * x1p / (rx * rx) + y1p * y1p / (ry * ry) < 0.9,
            "radii not rescaled"
        );
        let lam = x1p * x1p / (rx * rx) + y1p * y1p / (ry * ry);
        let (rx, ry) = if lam > 1.0 {
            (rx * lam.sqrt(), ry * lam.sqrt())
        } else {
            (rx, ry)
        };
        let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
        let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
        // large=1, sweep=0: the sign is +.
        let co = (num.max(0.0) / den).sqrt();
        let (cxp, cyp) = (co * rx * y1p / ry, -co * ry * x1p / rx);
        let cx = phi.dcos() * cxp - phi.dsin() * cyp + (x1 + x2) / 2.0;
        let cy = phi.dsin() * cxp + phi.dcos() * cyp + (y1 + y2) / 2.0;
        let e = on(1, &|x, y| {
            let (xs, ys) = (x - cx, (100.0 - y) - cy);
            let u = phi.dcos() * xs + phi.dsin() * ys;
            let v = -phi.dsin() * xs + phi.dcos() * ys;
            (u / rx).dpowi(2) + (v / ry).dpowi(2) - 1.0
        });
        assert!(e < 1e-12, "ellipse error {e}");
        // Rounded rect: corner (9, 9) in SVG => model (9, 91), radius 4; the
        // first corner span after "H" is an arc.
        let PlanGeometry::RationalCubic {
            ctrl,
            weights,
            closed,
        } = &plan.items[2].geom
        else {
            panic!()
        };
        assert!(*closed);
        let arcs = weights.iter().filter(|w| **w != 1.0).count();
        assert_eq!(arcs, 8, "four exact corner arcs, two inner weights each");
        let corners = [(31.0, 91.0), (31.0, 79.0), (9.0, 79.0), (9.0, 91.0)];
        let mut worst = 0.0f64;
        for s in 0..(ctrl.len() - 1) / 3 {
            if weights[3 * s + 1] == 1.0 {
                continue;
            }
            for k in 0..=16 {
                let (x, y) = rational_cubic_at(
                    &ctrl[3 * s..3 * s + 4],
                    &weights[3 * s..3 * s + 4],
                    f64::from(k) / 16.0,
                );
                let d = corners
                    .iter()
                    .map(|c| ((x - c.0).dhypot(y - c.1) - 4.0).abs())
                    .fold(f64::INFINITY, f64::min);
                worst = worst.max(d);
            }
        }
        assert!(worst < 1e-12, "corner error {worst}");
    }
}
