// SPDX-License-Identifier: GPL-3.0-or-later
//! DXF Import parity with the app (import_commands._read_dxf / _dxf_from_dict): pure_core's
//! reader24 parses the file (the same typed result the app's ctypes glue unpacks), and each
//! entity becomes the EXACT curve the app builds through rhino3dm -- LINE, CIRCLE, ARC and
//! SPLINE as NURBS, POLYLINE / LWPOLYLINE as polyline curves (cpp/display.inc
//! `nhd_build_dxf_curve`, `nhd_nurbs_curve`). Layers, colours, unit scaling, notes and the
//! command-line message follow the app word for word.
use crate::{ffi, Document, Error, Result};
use std::path::Path;
use std::sync::Arc;

/// What a foreign file brought in (import_commands.Imported): the objects in order (geometry
/// archive, base name, source layer name), the source layers' colours in insertion order,
/// and the notes for the command line.
#[derive(Clone, Debug, Default)]
pub struct Imported {
    pub items: Vec<ImportedItem>,
    pub layers: Vec<(String, [u8; 3])>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ImportedItem {
    pub geometry: Arc<[u8]>,
    pub base: &'static str,
    pub layer: Option<String>,
}

impl Imported {
    /// Python `dict.get(name)` over `layers`.
    pub fn layer_color(&self, name: &str) -> Option<[u8; 3]> {
        self.layers.iter().find(|(n, _)| n == name).map(|(_, c)| *c)
    }
    /// Python `dict[name] = rgb`: updated in place, else appended.
    fn set_layer(&mut self, name: &str, rgb: [u8; 3]) {
        match self.layers.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = rgb,
            None => self.layers.push((name.to_string(), rgb)),
        }
    }
    /// import_commands._summary: "Imported N object(s) from <file>: 2 arcs, 1 line. notes".
    pub fn summary(&self, path: &Path, n: usize) -> String {
        let mut kinds: Vec<(&str, usize)> = Vec::new();
        for item in &self.items {
            match kinds.iter_mut().find(|(b, _)| *b == item.base) {
                Some(k) => k.1 += 1,
                None => kinds.push((item.base, 1)),
            }
        }
        kinds.sort();
        let what = kinds
            .iter()
            .map(|(b, c)| format!("{c} {}{}", b.to_lowercase(), if *c != 1 { "s" } else { "" }))
            .collect::<Vec<_>>()
            .join(", ");
        let mut msg = format!("Imported {n} object(s) from {}", basename(path));
        if !what.is_empty() {
            msg += &format!(": {what}");
        }
        if !self.notes.is_empty() {
            msg += &format!(". {}", self.notes.join("; "));
        }
        msg
    }
}

pub(crate) fn basename(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// DXF `$INSUNITS` codes -> unit names (import_commands.DXF_UNITS; 0 = unitless).
fn dxf_unit(code: i64) -> Option<&'static str> {
    Some(match code {
        1 => "Inches",
        2 => "Feet",
        3 => "Miles",
        4 => "Millimeters",
        5 => "Centimeters",
        6 => "Meters",
        7 => "Kilometers",
        8 => "Microinches",
        9 => "Mils",
        10 => "Yards",
        11 => "Angstroms",
        12 => "Nanometers",
        13 => "Microns",
        14 => "Decimeters",
        15 => "Dekameters",
        16 => "Hectometers",
        17 => "Gigameters",
        _ => return None,
    })
}

/// ON::LengthUnitSystem -> the rhino3dm UnitSystem member name (model.unit_system()).
pub(crate) fn on_unit_name(units: u32) -> &'static str {
    match units {
        0 => "None",
        1 => "Microns",
        2 => "Millimeters",
        3 => "Centimeters",
        4 => "Meters",
        5 => "Kilometers",
        6 => "Microinches",
        7 => "Mils",
        8 => "Inches",
        9 => "Feet",
        10 => "Miles",
        11 => "CustomUnits",
        12 => "Angstroms",
        13 => "Nanometers",
        14 => "Decimeters",
        15 => "Dekameters",
        16 => "Hectometers",
        17 => "Megameters",
        18 => "Gigameters",
        19 => "Yards",
        20 => "PrinterPoints",
        21 => "PrinterPicas",
        22 => "NauticalMiles",
        23 => "AstronomicalUnits",
        24 => "LightYears",
        25 => "Parsecs",
        _ => "Unset",
    }
}

/// import_commands._scale: model units per one `from` unit (1.0 when either has no scale).
pub(crate) fn unit_scale(from: &str, to: &str) -> f64 {
    use narwhal_pure_core::numparse::unit_system_mm as mm;
    match (mm(from), mm(to)) {
        (Some(a), Some(b)) => a / b,
        _ => 1.0,
    }
}

/// An import failure worded as the app words it: a ValueError reaches the command line as
/// it is; anything else as "could not import <file>: <error>" (import_commands.read_foreign).
pub(crate) enum Failure {
    Value(String),
    Other(String),
}
impl Failure {
    pub(crate) fn into_error(self, path: &Path) -> Error {
        match self {
            Failure::Value(m) => Error::new(m),
            Failure::Other(m) => Error::new(format!("could not import {}: {m}", basename(path))),
        }
    }
}

// --------------------------------------------------------------------------- typed result

/// The reader24 typed result (native_dxf_reader._unpack).
#[derive(Clone, Debug, PartialEq)]
enum V {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    List(Vec<V>),
    Point([f64; 3]),
    Floats(Vec<f64>),
    Points(Vec<[f64; 3]>),
    Dict(Vec<(String, V)>),
}
impl V {
    fn get(&self, key: &str) -> Option<&V> {
        match self {
            V::Dict(f) => f.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn points(&self) -> Option<Vec<[f64; 3]>> {
        match self {
            V::Points(p) => Some(p.clone()),
            V::Floats(f) if f.is_empty() => Some(Vec::new()),
            _ => None,
        }
    }
    fn floats(&self) -> Option<&[f64]> {
        match self {
            V::Floats(f) => Some(f),
            _ => None,
        }
    }
}

fn protocol(m: &str) -> Failure {
    Failure::Other(format!("DXF reader {m}"))
}

struct Typed<'a>(&'a [u8]);
impl Typed<'_> {
    fn take(&mut self, n: usize) -> std::result::Result<&[u8], Failure> {
        if n > self.0.len() {
            return Err(protocol("truncated typed result"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u64(&mut self) -> std::result::Result<usize, Failure> {
        let n = u64::from_le_bytes(self.take(8)?.try_into().expect("8"));
        usize::try_from(n).map_err(|_| protocol("excessive typed count"))
    }
    fn f64(&mut self) -> std::result::Result<f64, Failure> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().expect("8")))
    }
    fn point(&mut self) -> std::result::Result<[f64; 3], Failure> {
        Ok([self.f64()?, self.f64()?, self.f64()?])
    }
    fn node(&mut self, depth: usize) -> std::result::Result<V, Failure> {
        if depth > 16 {
            return Err(protocol("excessive typed nesting"));
        }
        let tag = self.take(1)?[0];
        Ok(match tag {
            0 => V::None,
            1 | 2 => V::Bool(tag == 2),
            3 => V::Int(i64::from_le_bytes(self.take(8)?.try_into().expect("8"))),
            // an integer beyond i64: no DXF field the import reads can use one
            4 => return Err(protocol("integer beyond the import's range")),
            5 => V::Float(self.f64()?),
            6 => {
                let n = self.u64()?;
                V::Text(self.take(n)?.iter().map(|&b| b as char).collect())
            }
            7 => {
                let n = self.u64()?;
                V::List(
                    (0..n)
                        .map(|_| self.node(depth + 1))
                        .collect::<std::result::Result<_, _>>()?,
                )
            }
            8 => V::Point(self.point()?),
            9 => {
                let n = self.u64()?;
                V::Floats(
                    (0..n)
                        .map(|_| self.f64())
                        .collect::<std::result::Result<_, _>>()?,
                )
            }
            10 => {
                let n = self.u64()?;
                V::Points(
                    (0..n)
                        .map(|_| self.point())
                        .collect::<std::result::Result<_, _>>()?,
                )
            }
            11 => {
                let n = self.u64()?;
                let mut fields = Vec::new();
                for _ in 0..n {
                    let V::Text(k) = self.node(depth + 1)? else {
                        return Err(protocol("invalid/duplicate typed key"));
                    };
                    let v = self.node(depth + 1)?;
                    fields.push((k, v));
                }
                V::Dict(fields)
            }
            t => return Err(protocol(&format!("invalid typed tag {t}"))),
        })
    }
}

/// Python `repr(str)` of a Latin-1 decoded token.
fn py_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (0x7f..=0xa0).contains(&(c as u32)) || c as u32 == 0xad => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

/// CPython's default `sys.get_int_max_str_digits()`.
const INT_MAX_STR_DIGITS: u32 = 4300;

/// native_dxf_reader.decode_dxf: the file's typed result, or the app's error.
fn decode(data: &[u8]) -> std::result::Result<V, Failure> {
    const MAX_INPUT: usize = 512 * 1024 * 1024;
    if data.len() > MAX_INPUT {
        return Err(protocol("input byte limit exceeded"));
    }
    let bytes = narwhal_pure_core::dxf::reader24_decode(data, INT_MAX_STR_DIGITS).map_err(|d| {
        let token = || -> String {
            data.get(d.start..d.start + d.len)
                .unwrap_or_default()
                .iter()
                .map(|&b| b as char)
                .collect()
        };
        let v = |m: &str| Failure::Value(m.to_string());
        match d.code {
            -100 => v("binary DXF (AutoCAD Binary DXF sentinel) -- this reader is ASCII R12 only"),
            -101 => v("truncated DXF: group code with no value"),
            -103 => v("DXF layer true color is outside 0x000000..0xFFFFFF"),
            -104 => v("DXF entity true color is outside 0x000000..0xFFFFFF"),
            -105 => v("periodic DXF SPLINE is not implemented exactly"),
            -106 => v("DXF SPLINE has an invalid degree/control count"),
            -107 => v("DXF SPLINE has inconsistent exact NURBS data"),
            -102 => Failure::Value(format!(
                "malformed ASCII DXF version ($ACADVER={})",
                token()
            )),
            -110 => Failure::Value(format!(
                "invalid literal for int() with base 10: {}",
                py_repr(&token()).chars().take(200).collect::<String>()
            )),
            -111 => Failure::Value(format!(
                "could not convert string to float: {}",
                py_repr(&token())
            )),
            -115 => Failure::Value(format!(
                "Exceeds the limit ({INT_MAX_STR_DIGITS} digits) for integer string conversion: \
                 value has {} digits; use sys.set_int_max_str_digits() to increase the limit",
                d.detail
            )),
            // KeyError(code): str() of a KeyError is the key
            -112 => Failure::Other(d.detail.to_string()),
            -113 => Failure::Other("cannot convert float infinity to integer".into()),
            -114 => v("cannot convert float NaN to integer"),
            -3 => protocol("resource limit exceeded"),
            rc => protocol(&format!("native protocol failure ({rc})")),
        }
    })?;
    let mut t = Typed(&bytes);
    if t.take(8)? != b"DXFR24\0\x01" {
        return Err(protocol("invalid result magic/version"));
    }
    let root = t.node(0)?;
    if !t.0.is_empty() {
        return Err(protocol("trailing typed bytes"));
    }
    Ok(root)
}

// --------------------------------------------------------------------------- conversion

fn rgb24(v: i64) -> [u8; 3] {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

/// Python `x % 360.0` (the result takes the divisor's sign).
fn py_mod360(x: f64) -> f64 {
    let r = x % 360.0;
    if r != 0.0 && r < 0.0 {
        r + 360.0
    } else if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// import_commands._arc_from: start, mid and end on the arc, counter-clockwise from `a0`.
fn arc_from(c: [f64; 3], r: f64, a0: f64, a1: f64) -> [[f64; 3]; 3] {
    let mut sweep = py_mod360(a1 - a0);
    if sweep <= 0.0 {
        sweep = 360.0;
    }
    [0.0, 0.5, 1.0].map(|f: f64| {
        let t = (a0 + sweep * f).to_radians();
        [c[0] + r * t.cos(), c[1] + r * t.sin(), c[2]]
    })
}

fn built(kind: i32, v: &[f64]) -> std::result::Result<Arc<[u8]>, Failure> {
    ffi::build_dxf_curve(kind, v)
        .map(Into::into)
        .map_err(|e| Failure::Other(e.message().to_string()))
}

/// bridge.make_arc: refused (ValueError) when the three points are collinear.
fn make_arc(p: [[f64; 3]; 3]) -> std::result::Result<Arc<[u8]>, Failure> {
    let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
    let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
    let cx = e1[1] * e2[2] - e1[2] * e2[1];
    let cy = e1[2] * e2[0] - e1[0] * e2[2];
    let cz = e1[0] * e2[1] - e1[1] * e2[0];
    if cx * cx + cy * cy + cz * cz < 1e-18 {
        return Err(Failure::Value(
            "the three points are collinear and cannot define an arc".into(),
        ));
    }
    built(2, p.as_flattened()).map_err(|f| match f {
        Failure::Other(m) => Failure::Value(m),
        v => v,
    })
}

/// import_commands._dxf_spline: the exact DXF NURBS (DXF stores the two outer knots).
fn spline(
    degree: i64,
    knots: &[f64],
    points: &[[f64; 3]],
    weights: &[f64],
    k: f64,
) -> std::result::Result<Arc<[u8]>, Failure> {
    let rational = !weights.is_empty();
    let order = degree + 1;
    let count = points.len() as i64;
    if order + count - 2 != knots.len() as i64 - 2 {
        return Err(Failure::Value(
            "DXF SPLINE knot count is incompatible with openNURBS".into(),
        ));
    }
    let mut cv = Vec::with_capacity(points.len() * 4);
    for (i, p) in points.iter().enumerate() {
        let w = if rational { weights[i] } else { 1.0 };
        cv.extend_from_slice(&[p[0] * k * w, p[1] * k * w, p[2] * k * w]);
        if rational {
            cv.push(w);
        }
    }
    ffi::nurbs_curve(
        3,
        rational,
        order as i32,
        count as i32,
        &cv,
        &knots[1..knots.len() - 1],
    )
    .map(Into::into)
    .map_err(|_| Failure::Value("DXF SPLINE did not form a valid exact NURBS curve".into()))
}

fn malformed() -> Failure {
    protocol("malformed entity value/arity")
}

/// import_commands._dxf_from_dict over the typed result, into a `model_unit` document.
fn from_typed(data: &V, model_unit: &str) -> std::result::Result<Imported, Failure> {
    let dict = |key: &str| -> std::result::Result<Vec<(String, i64)>, Failure> {
        match data.get(key) {
            Some(V::Dict(f)) => f
                .iter()
                .map(|(k, v)| match v {
                    V::Int(n) => Ok((k.clone(), *n)),
                    _ => Err(protocol("malformed metadata types")),
                })
                .collect(),
            _ => Err(protocol("malformed root types")),
        }
    };
    let layer_acis = dict("layers")?;
    let layer_true = dict("layer_true_colors")?;
    let skipped = dict("skipped")?;
    let insunits = match data.get("insunits") {
        Some(V::Int(n)) => *n,
        _ => 0,
    };
    let entities: &[V] = match data.get("entities") {
        Some(V::List(e)) => e,
        Some(V::Floats(f)) if f.is_empty() => &[],
        _ => return Err(protocol("malformed root types")),
    };
    let file_unit = dxf_unit(insunits);
    let k = file_unit.map_or(1.0, |u| unit_scale(u, model_unit));
    let mut out = Imported::default();
    let text = |e: &V, key: &str| match e.get(key) {
        Some(V::Text(t)) => Some(t.clone()),
        _ => None,
    };
    let true_color = |e: &V| match e.get("true_color") {
        Some(V::Int(n)) => Some(*n),
        _ => None,
    };

    // _dxf_layer_colors
    let mut by_layer: Vec<(String, Vec<i64>)> = Vec::new();
    for e in entities {
        if let (Some(layer), Some(tc)) = (text(e, "layer"), true_color(e)) {
            if layer.is_empty() {
                continue;
            }
            match by_layer.iter_mut().find(|(n, _)| *n == layer) {
                Some((_, set)) if !set.contains(&tc) => set.push(tc),
                Some(_) => {}
                None => by_layer.push((layer, vec![tc])),
            }
        }
    }
    let mut names: Vec<String> = layer_acis.iter().map(|(n, _)| n.clone()).collect();
    for e in entities {
        if let Some(layer) = text(e, "layer") {
            if !layer.is_empty() && !names.contains(&layer) {
                names.push(layer);
            }
        }
    }
    for name in &names {
        let mut explicit = layer_true.iter().find(|(n, _)| n == name).map(|(_, v)| *v);
        if explicit.is_none() {
            if let Some((_, set)) = by_layer.iter().find(|(n, _)| n == name) {
                if set.len() == 1 {
                    explicit = Some(set[0]);
                }
            }
        }
        let rgb = match explicit {
            Some(v) => rgb24(v),
            None => {
                let aci = layer_acis
                    .iter()
                    .find(|(n, _)| n == name)
                    .map_or(7, |(_, v)| *v);
                narwhal_pure_core::aci_colors::aci_display_rgb(aci).unwrap_or([128, 128, 128])
            }
        };
        out.set_layer(name, rgb);
    }

    let p = |q: &[f64; 3]| [q[0] * k, q[1] * k, q[2] * k];
    for e in entities {
        let Some(t) = text(e, "type") else {
            return Err(protocol("malformed entity type"));
        };
        // _dxf_entity_layer
        let layer = text(e, "layer");
        let layer = match (&layer, true_color(e)) {
            (Some(l), Some(tc)) if !l.is_empty() => {
                let rgb = rgb24(tc);
                if out.layer_color(l) == Some(rgb) {
                    layer
                } else {
                    let resolved = format!("{l} [#{:02X}{:02X}{:02X}]", rgb[0], rgb[1], rgb[2]);
                    out.set_layer(&resolved, rgb);
                    Some(resolved)
                }
            }
            _ => layer,
        };
        let point = |key: &str| match e.get(key) {
            Some(V::Point(q)) => Ok(*q),
            _ => Err(malformed()),
        };
        let float = |key: &str| match e.get(key) {
            Some(V::Float(x)) => Ok(*x),
            _ => Err(malformed()),
        };
        let (geometry, base) = match t.as_str() {
            "LINE" => {
                let (a, b) = (p(&point("p0")?), p(&point("p1")?));
                (built(0, &[a, b].concat())?, "Line")
            }
            "CIRCLE" => {
                let c = p(&point("center")?);
                (
                    built(1, &[c[0], c[1], c[2], float("radius")? * k])?,
                    "Circle",
                )
            }
            "ARC" => {
                let pts = arc_from(
                    p(&point("center")?),
                    float("radius")? * k,
                    float("start_deg")?,
                    float("end_deg")?,
                );
                (make_arc(pts)?, "Arc")
            }
            "SPLINE" => {
                let Some(V::Int(degree)) = e.get("degree") else {
                    return Err(malformed());
                };
                let knots = e.get("knots").and_then(V::floats).ok_or_else(malformed)?;
                let pts = e.get("points").and_then(V::points).ok_or_else(malformed)?;
                let w = e.get("weights").and_then(V::floats).ok_or_else(malformed)?;
                (spline(*degree, knots, &pts, w, k)?, "Curve")
            }
            "POLYLINE" | "LWPOLYLINE" => {
                let mut pts: Vec<[f64; 3]> = e
                    .get("points")
                    .and_then(V::points)
                    .ok_or_else(malformed)?
                    .iter()
                    .map(p)
                    .collect();
                if pts.len() < 2 {
                    continue;
                }
                if e.get("closed") == Some(&V::Bool(true)) && pts[0] != pts[pts.len() - 1] {
                    pts.push(pts[0]);
                }
                (built(3, pts.as_flattened())?, "Polyline")
            }
            _ => continue,
        };
        out.items.push(ImportedItem {
            geometry,
            base,
            layer,
        });
    }
    match file_unit {
        Some(u) if k != 1.0 => out.notes.push(format!(
            "file units {u} -> {model_unit} (x{})",
            narwhal_pure_core::coords_message::py_format_g(k)
        )),
        Some(_) => {}
        None => out
            .notes
            .push("the file declares no units; taken as model units".into()),
    }
    if !skipped.is_empty() {
        let mut sorted = skipped.clone();
        sorted.sort();
        let parts = sorted
            .iter()
            .map(|(kind, n)| format!("{n} {kind}"))
            .collect::<Vec<_>>()
            .join(", ");
        let bulge = skipped.iter().any(|(k, n)| k == "bulge" && *n != 0);
        out.notes.push(format!(
            "NOT imported: {parts}{}",
            if bulge {
                " (polyline bulges were dropped: those segments came in STRAIGHT)"
            } else {
                ""
            }
        ));
    }
    Ok(out)
}

impl Document {
    /// Read a DXF file as the app's Import reads it, scaled into this document's units.
    /// Errors carry the app's wording (without the "Import: " prefix).
    pub fn read_dxf(&self, path: &Path) -> Result<Imported> {
        let data = std::fs::read(path).map_err(|e| {
            Failure::Other(format!("[Errno {}] {e}", e.raw_os_error().unwrap_or(0)))
                .into_error(path)
        })?;
        decode(&data)
            .and_then(|v| from_typed(&v, on_unit_name(self.units().0)))
            .map_err(|f| f.into_error(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arcs_sweep_counter_clockwise_through_zero() {
        let p = arc_from([0.0; 3], 1.0, 300.0, 45.0);
        // 300 -> 45 sweeps 105 degrees: the middle is at 352.5 degrees
        let m = 352.5f64.to_radians();
        assert_eq!(p[1], [m.cos(), m.sin(), 0.0]);
        assert_eq!(py_mod360(-0.0), 0.0);
        assert_eq!(py_mod360(-90.0), 270.0);
    }
    #[test]
    fn tokens_repr_as_python() {
        assert_eq!(py_repr("ab"), "'ab'");
        assert_eq!(py_repr("a'b"), "\"a'b\"");
        assert_eq!(py_repr("a\tb\x01"), "'a\\tb\\x01'");
    }
}
