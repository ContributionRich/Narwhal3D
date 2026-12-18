//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Clean-room STL importer with binary/ASCII auto-detection, unit scaling,
//! connected-component disjoint splitting, and crease-angle vertex welding.
//!
//! Imported objects are explicitly tagged as [`ImportedGeometryKind::Mesh`] and
//! are never converted into analytic or NURBS geometry.
//!
//! # OURS choices
//!
//! - Input files are bounded to `MAX_STL_INPUT_BYTES` (512 MiB) and
//!   `MAX_STL_TRIANGLES` (2,000,000 facets).
//! - Dialect detection checks the exact binary layout (`84 + 50 * tri_count ==
//!   bytes.len()`) before inspecting the ASCII `solid` keyword so a binary STL
//!   whose 80-byte header begins with `"solid"` is never misread as ASCII.
//! - Connected-component splitting (`split_disjoint`) groups triangles by
//!   shared canonical corner position rather than post-weld vertex index, so
//!   sharp creases (`weld_angle_deg < 90`) do not fracture a single solid into
//!   separate face meshes.
//! - `weld_angle_deg == 0.0` leaves triangles unwelded (`3 * faces` vertices);
//!   `0.0 < weld_angle_deg < 180.0` welds edge-adjacent corners at the same
//!   position whose unit face normals differ by at most `weld_angle_deg`;
//!   `weld_angle_deg == 180.0` welds all coincident positions into one vertex per
//!   unique position.

use crate::detmath::DetMath;
use crate::numparse::UNIT_SYSTEM_MM;
use std::collections::HashMap;

/// Maximum STL byte length accepted by the importer (512 MiB).
pub const MAX_STL_INPUT_BYTES: usize = 512 * 1024 * 1024;
/// Maximum facet count accepted by the importer.
pub const MAX_STL_TRIANGLES: usize = 2_000_000;
/// Maximum cross-normal pairwise comparisons permitted across edge fans during welding.
pub const MAX_WELD_EDGE_COMPARISONS: usize = 2_000_000;

const BIN_HEADER_LEN: usize = 80;
const BIN_MIN_LEN: usize = 84;
const BIN_FACET_LEN: usize = 50;

/// Canonical length units matching `UNIT_SYSTEM_MM` in `numparse`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StlUnit {
    Angstroms,
    Nanometers,
    Microns,
    Millimeters,
    Centimeters,
    Decimeters,
    Meters,
    Dekameters,
    Hectometers,
    Kilometers,
    Megameters,
    Gigameters,
    Microinches,
    Mils,
    Inches,
    Feet,
    Yards,
    Miles,
    PrinterPoints,
    PrinterPicas,
    NauticalMiles,
    AstronomicalUnits,
    LightYears,
    Parsecs,
}

impl StlUnit {
    fn table_index(self) -> usize {
        match self {
            Self::Angstroms => 0,
            Self::Nanometers => 1,
            Self::Microns => 2,
            Self::Millimeters => 3,
            Self::Centimeters => 4,
            Self::Decimeters => 5,
            Self::Meters => 6,
            Self::Dekameters => 7,
            Self::Hectometers => 8,
            Self::Kilometers => 9,
            Self::Megameters => 10,
            Self::Gigameters => 11,
            Self::Microinches => 12,
            Self::Mils => 13,
            Self::Inches => 14,
            Self::Feet => 15,
            Self::Yards => 16,
            Self::Miles => 17,
            Self::PrinterPoints => 18,
            Self::PrinterPicas => 19,
            Self::NauticalMiles => 20,
            Self::AstronomicalUnits => 21,
            Self::LightYears => 22,
            Self::Parsecs => 23,
        }
    }

    /// Canonical unit name from `UNIT_SYSTEM_MM`.
    pub fn name(self) -> &'static str {
        UNIT_SYSTEM_MM
            .get(self.table_index())
            .map(|entry| entry.0)
            .unwrap_or("Millimeters")
    }

    /// Millimetres per unit from `UNIT_SYSTEM_MM`.
    pub fn millimeters_per_unit(self) -> f64 {
        UNIT_SYSTEM_MM
            .get(self.table_index())
            .map(|entry| entry.1)
            .unwrap_or(1.0)
    }

    /// Parse a canonical unit name or common abbreviation (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        let all = [
            Self::Angstroms,
            Self::Nanometers,
            Self::Microns,
            Self::Millimeters,
            Self::Centimeters,
            Self::Decimeters,
            Self::Meters,
            Self::Dekameters,
            Self::Hectometers,
            Self::Kilometers,
            Self::Megameters,
            Self::Gigameters,
            Self::Microinches,
            Self::Mils,
            Self::Inches,
            Self::Feet,
            Self::Yards,
            Self::Miles,
            Self::PrinterPoints,
            Self::PrinterPicas,
            Self::NauticalMiles,
            Self::AstronomicalUnits,
            Self::LightYears,
            Self::Parsecs,
        ];
        for unit in all {
            let canonical = unit.name().to_ascii_lowercase();
            if lower == canonical || lower == canonical.trim_end_matches('s') {
                return Some(unit);
            }
        }
        match lower.as_str() {
            "um" => Some(Self::Microns),
            "mm" => Some(Self::Millimeters),
            "cm" => Some(Self::Centimeters),
            "dm" => Some(Self::Decimeters),
            "m" => Some(Self::Meters),
            "km" => Some(Self::Kilometers),
            "in" | "\"" => Some(Self::Inches),
            "ft" | "'" => Some(Self::Feet),
            "yd" => Some(Self::Yards),
            "mi" => Some(Self::Miles),
            "nm" => Some(Self::Nanometers),
            _ => None,
        }
    }
}

/// Detected STL file dialect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StlFormat {
    Ascii,
    Binary,
}

/// Explicit geometry tag ensuring imported STL data is always mesh geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportedGeometryKind {
    Mesh,
}

/// Import options for [`import_stl`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StlImportOptions {
    /// Crease weld threshold in degrees (`0.0..=180.0`).
    pub weld_angle_deg: f64,
    /// When true, split disconnected triangle components into separate meshes.
    pub split_disjoint: bool,
    /// Units of the STL file.
    pub file_units: StlUnit,
    /// Target document units.
    pub doc_units: StlUnit,
}

impl Default for StlImportOptions {
    fn default() -> Self {
        Self {
            weld_angle_deg: 45.0,
            split_disjoint: false,
            file_units: StlUnit::Millimeters,
            doc_units: StlUnit::Millimeters,
        }
    }
}

/// One imported mesh object produced from an STL file.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedStlMesh {
    /// Always [`ImportedGeometryKind::Mesh`], never analytic/NURBS.
    pub geometry_kind: ImportedGeometryKind,
    /// Welded vertex coordinates in document units.
    pub vertices: Vec<[f64; 3]>,
    /// Triangle face indices into `vertices`.
    pub faces: Vec<[u32; 3]>,
}

/// Complete result of importing an STL byte stream.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedStlResult {
    /// Detected file format (ASCII or binary).
    pub format: StlFormat,
    /// Imported mesh objects (empty when the valid STL contains zero facets).
    pub meshes: Vec<ImportedStlMesh>,
}

/// Typed failure modes for STL parsing, validation, and mesh construction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StlImportError {
    InvalidWeldAngle,
    LimitExceeded(&'static str),
    NonFiniteCoordinate,
    Malformed(&'static str),
}

impl StlImportError {
    /// Human-readable error message without proprietary CAD product names.
    pub fn message(&self) -> String {
        match self {
            Self::InvalidWeldAngle => {
                "STLImport: weld angle must be finite and within 0..=180 degrees".to_owned()
            }
            Self::LimitExceeded(detail) => format!("STLImport: limit exceeded ({detail})"),
            Self::NonFiniteCoordinate => {
                "STLImport: non-finite or overflowing vertex coordinate".to_owned()
            }
            Self::Malformed(detail) => format!("STLImport: malformed STL ({detail})"),
        }
    }
}

fn canonical_float_bits(v: f64) -> u64 {
    if v == 0.0 {
        0u64
    } else {
        v.to_bits()
    }
}

fn position_key(p: [f64; 3]) -> [u64; 3] {
    [
        canonical_float_bits(p[0]),
        canonical_float_bits(p[1]),
        canonical_float_bits(p[2]),
    ]
}

fn is_binary_layout(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < BIN_MIN_LEN {
        return None;
    }
    let payload_len = bytes.len().checked_sub(BIN_MIN_LEN)?;
    if !payload_len.is_multiple_of(BIN_FACET_LEN) {
        return None;
    }
    let count_bytes = bytes.get(BIN_HEADER_LEN..BIN_MIN_LEN)?;
    let count_arr: [u8; 4] = count_bytes.try_into().ok()?;
    let count = u32::from_le_bytes(count_arr) as usize;
    let expected = count
        .checked_mul(BIN_FACET_LEN)
        .and_then(|n| BIN_MIN_LEN.checked_add(n))?;
    if expected == bytes.len() {
        Some(count)
    } else {
        None
    }
}

fn starts_with_solid_keyword(bytes: &[u8]) -> bool {
    let mut idx = 0usize;
    while let Some(&b) = bytes.get(idx) {
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            idx += 1;
        } else {
            break;
        }
    }
    let Some(rest) = bytes.get(idx..) else {
        return false;
    };
    let Some(prefix) = rest.get(..5) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(b"solid") {
        return false;
    }
    match rest.get(5) {
        None => true,
        Some(&b) => matches!(b, b' ' | b'\t' | b'\n' | b'\r'),
    }
}

fn parse_binary_stl(bytes: &[u8], count: usize) -> Result<Vec<[[f64; 3]; 3]>, StlImportError> {
    if count > MAX_STL_TRIANGLES {
        return Err(StlImportError::LimitExceeded(
            "triangle count exceeds limit",
        ));
    }
    let payload = bytes
        .get(BIN_MIN_LEN..)
        .ok_or(StlImportError::Malformed("truncated binary STL header"))?;
    let mut tris = Vec::with_capacity(count);
    for facet in payload.chunks_exact(BIN_FACET_LEN) {
        let vert_bytes = facet
            .get(12..48)
            .ok_or(StlImportError::Malformed("truncated binary STL facet"))?;
        let mut corners = [[0.0_f64; 3]; 3];
        for (flat_idx, word) in vert_bytes.chunks_exact(4).enumerate() {
            let arr: [u8; 4] = word
                .try_into()
                .map_err(|_| StlImportError::Malformed("invalid binary vertex word"))?;
            let val = f32::from_le_bytes(arr) as f64;
            if !val.is_finite() {
                return Err(StlImportError::NonFiniteCoordinate);
            }
            let c = flat_idx / 3;
            let k = flat_idx % 3;
            if let Some(slot) = corners.get_mut(c).and_then(|pt| pt.get_mut(k)) {
                *slot = val;
            }
        }
        tris.push(corners);
    }
    Ok(tris)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoopStage {
    Before,
    Inside(u8),
    After,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AsciiParseState {
    BeforeSolid,
    BeforeFacet,
    InFacet(LoopStage),
    AfterSolid,
}

struct AsciiWordIter<'a> {
    line: &'a [u8],
    pos: usize,
}

impl<'a> AsciiWordIter<'a> {
    fn new(line: &'a [u8]) -> Self {
        Self { line, pos: 0 }
    }
}

impl<'a> Iterator for AsciiWordIter<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(&b) = self.line.get(self.pos) {
            if matches!(b, b' ' | b'\t') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let start = self.pos;
        if start >= self.line.len() {
            return None;
        }
        while let Some(&b) = self.line.get(self.pos) {
            if matches!(b, b' ' | b'\t') {
                break;
            }
            self.pos += 1;
        }
        self.line.get(start..self.pos)
    }
}

fn parse_ascii_f64(token: &[u8]) -> Result<f64, StlImportError> {
    let s = std::str::from_utf8(token)
        .map_err(|_| StlImportError::Malformed("non-UTF-8 numeric token"))?;
    let val = s
        .parse::<f64>()
        .map_err(|_| StlImportError::Malformed("invalid floating-point token"))?;
    if !val.is_finite() {
        return Err(StlImportError::NonFiniteCoordinate);
    }
    Ok(val)
}

fn parse_ascii_stl(bytes: &[u8]) -> Result<Vec<[[f64; 3]; 3]>, StlImportError> {
    if bytes.contains(&0) {
        return Err(StlImportError::Malformed(
            "unexpected NUL byte in ASCII STL",
        ));
    }
    let mut state = AsciiParseState::BeforeSolid;
    let mut tris = Vec::new();
    let mut current = [[0.0_f64; 3]; 3];

    for raw in bytes.split(|&b| b == b'\n' || b == b'\r') {
        let line = raw.trim_ascii();
        if line.is_empty() {
            continue;
        }
        let mut words = AsciiWordIter::new(line);
        let Some(kw) = words.next() else {
            continue;
        };
        match state {
            AsciiParseState::BeforeSolid => {
                if kw.eq_ignore_ascii_case(b"solid") {
                    state = AsciiParseState::BeforeFacet;
                } else {
                    return Err(StlImportError::Malformed("ASCII STL must begin with solid"));
                }
            }
            AsciiParseState::BeforeFacet => {
                if kw.eq_ignore_ascii_case(b"facet") {
                    if let Some(second) = words.next() {
                        if !second.eq_ignore_ascii_case(b"normal") {
                            return Err(StlImportError::Malformed("malformed facet header"));
                        }
                        for _ in 0..3 {
                            let tok = words.next().ok_or(StlImportError::Malformed(
                                "missing facet normal component",
                            ))?;
                            let _ = parse_ascii_f64(tok)?;
                        }
                        if words.next().is_some() {
                            return Err(StlImportError::Malformed("extra tokens in facet header"));
                        }
                    }
                    current = [[0.0_f64; 3]; 3];
                    state = AsciiParseState::InFacet(LoopStage::Before);
                } else if kw.eq_ignore_ascii_case(b"endsolid") {
                    state = AsciiParseState::AfterSolid;
                } else {
                    return Err(StlImportError::Malformed(
                        "unexpected keyword outside facet",
                    ));
                }
            }
            AsciiParseState::InFacet(loop_stage) => {
                if kw.eq_ignore_ascii_case(b"outer") {
                    if loop_stage != LoopStage::Before {
                        return Err(StlImportError::Malformed("unexpected outer loop"));
                    }
                    let second = words
                        .next()
                        .ok_or(StlImportError::Malformed("missing loop keyword"))?;
                    if !second.eq_ignore_ascii_case(b"loop") || words.next().is_some() {
                        return Err(StlImportError::Malformed("malformed outer loop"));
                    }
                    state = AsciiParseState::InFacet(LoopStage::Inside(0));
                } else if kw.eq_ignore_ascii_case(b"vertex") {
                    let LoopStage::Inside(nv) = loop_stage else {
                        return Err(StlImportError::Malformed(
                            "vertex must appear inside outer loop",
                        ));
                    };
                    if nv >= 3 {
                        return Err(StlImportError::Malformed("too many vertices in facet"));
                    }
                    let x = parse_ascii_f64(
                        words.next().ok_or(StlImportError::Malformed("missing x"))?,
                    )?;
                    let y = parse_ascii_f64(
                        words.next().ok_or(StlImportError::Malformed("missing y"))?,
                    )?;
                    let z = parse_ascii_f64(
                        words.next().ok_or(StlImportError::Malformed("missing z"))?,
                    )?;
                    if words.next().is_some() {
                        return Err(StlImportError::Malformed("extra tokens on vertex line"));
                    }
                    if let Some(slot) = current.get_mut(nv as usize) {
                        *slot = [x, y, z];
                    }
                    state = AsciiParseState::InFacet(LoopStage::Inside(nv + 1));
                } else if kw.eq_ignore_ascii_case(b"endloop") {
                    if loop_stage != LoopStage::Inside(3) || words.next().is_some() {
                        return Err(StlImportError::Malformed("malformed endloop"));
                    }
                    state = AsciiParseState::InFacet(LoopStage::After);
                } else if kw.eq_ignore_ascii_case(b"endfacet") {
                    if loop_stage != LoopStage::After || words.next().is_some() {
                        return Err(StlImportError::Malformed("incomplete facet at endfacet"));
                    }
                    if tris.len() >= MAX_STL_TRIANGLES {
                        return Err(StlImportError::LimitExceeded(
                            "triangle count exceeds limit",
                        ));
                    }
                    tris.push(current);
                    state = AsciiParseState::BeforeFacet;
                } else {
                    return Err(StlImportError::Malformed("unexpected keyword inside facet"));
                }
            }
            AsciiParseState::AfterSolid => {
                if kw.eq_ignore_ascii_case(b"solid") {
                    state = AsciiParseState::BeforeFacet;
                } else {
                    return Err(StlImportError::Malformed(
                        "unexpected trailing content after endsolid",
                    ));
                }
            }
        }
    }

    if state != AsciiParseState::AfterSolid {
        return Err(StlImportError::Malformed(
            "incomplete ASCII STL (missing endfacet or endsolid)",
        ));
    }

    Ok(tris)
}

fn scale_triangles(
    tris: &mut [[[f64; 3]; 3]],
    file_units: StlUnit,
    doc_units: StlUnit,
) -> Result<(), StlImportError> {
    if file_units == doc_units {
        return Ok(());
    }
    let sf = file_units.millimeters_per_unit();
    let st = doc_units.millimeters_per_unit();
    if !sf.is_finite() || !st.is_finite() || sf <= 0.0 || st <= 0.0 {
        return Err(StlImportError::NonFiniteCoordinate);
    }
    let ratio = sf / st;
    if !ratio.is_finite() || ratio <= 0.0 {
        return Err(StlImportError::NonFiniteCoordinate);
    }
    for tri in tris {
        for corner in tri {
            for coord in corner {
                let scaled = *coord * ratio;
                if !scaled.is_finite() {
                    return Err(StlImportError::NonFiniteCoordinate);
                }
                *coord = scaled;
            }
        }
    }
    Ok(())
}

struct DisjointSet {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl DisjointSet {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
            rank: vec![0; len],
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while let Some(&p) = self.parent.get(x) {
            if p == x {
                return x;
            }
            let gp = self.parent.get(p).copied().unwrap_or(p);
            if let Some(slot) = self.parent.get_mut(x) {
                *slot = gp;
            }
            x = gp;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        let rank_a = self.rank.get(ra).copied().unwrap_or(0);
        let rank_b = self.rank.get(rb).copied().unwrap_or(0);
        if rank_a < rank_b {
            if let Some(slot) = self.parent.get_mut(ra) {
                *slot = rb;
            }
        } else if rank_a > rank_b {
            if let Some(slot) = self.parent.get_mut(rb) {
                *slot = ra;
            }
        } else {
            if let Some(slot) = self.parent.get_mut(rb) {
                *slot = ra;
            }
            if let Some(slot) = self.rank.get_mut(ra) {
                *slot = slot.saturating_add(1);
            }
        }
    }
}

fn split_connected_components(tris: &[[[f64; 3]; 3]]) -> Vec<Vec<usize>> {
    if tris.is_empty() {
        return Vec::new();
    }
    let mut dsu = DisjointSet::new(tris.len());
    let mut first_tri_at_pos: HashMap<[u64; 3], usize> = HashMap::with_capacity(tris.len());
    for (tri_idx, tri) in tris.iter().enumerate() {
        for &corner in tri {
            let key = position_key(corner);
            if let Some(&other_tri) = first_tri_at_pos.get(&key) {
                dsu.union(tri_idx, other_tri);
            } else {
                first_tri_at_pos.insert(key, tri_idx);
            }
        }
    }

    let mut root_to_group: HashMap<usize, usize> = HashMap::new();
    let mut components: Vec<Vec<usize>> = Vec::new();
    for tri_idx in 0..tris.len() {
        let root = dsu.find(tri_idx);
        let group_idx = match root_to_group.get(&root) {
            Some(&idx) => idx,
            None => {
                let idx = components.len();
                root_to_group.insert(root, idx);
                components.push(Vec::new());
                idx
            }
        };
        if let Some(comp) = components.get_mut(group_idx) {
            comp.push(tri_idx);
        }
    }
    components
}

fn triangle_unit_normal(tri: &[[f64; 3]; 3]) -> Option<[f64; 3]> {
    let [a, b, c] = *tri;
    let mut u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let mut v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    if !u.iter().chain(&v).all(|val| val.is_finite()) {
        let max_coord = tri
            .iter()
            .flatten()
            .fold(0.0_f64, |acc, &val| acc.max(val.abs()));
        if !max_coord.is_finite() || max_coord == 0.0 {
            return None;
        }
        let sa = [a[0] / max_coord, a[1] / max_coord, a[2] / max_coord];
        let sb = [b[0] / max_coord, b[1] / max_coord, b[2] / max_coord];
        let sc = [c[0] / max_coord, c[1] / max_coord, c[2] / max_coord];
        u = [sb[0] - sa[0], sb[1] - sa[1], sb[2] - sa[2]];
        v = [sc[0] - sa[0], sc[1] - sa[1], sc[2] - sa[2]];
    }
    let max_abs = u
        .iter()
        .chain(&v)
        .fold(0.0_f64, |acc, &val| acc.max(val.abs()));
    if !max_abs.is_finite() || max_abs == 0.0 {
        return None;
    }
    let su = [u[0] / max_abs, u[1] / max_abs, u[2] / max_abs];
    let sv = [v[0] / max_abs, v[1] / max_abs, v[2] / max_abs];
    let nx = su[1] * sv[2] - su[2] * sv[1];
    let ny = su[2] * sv[0] - su[0] * sv[2];
    let nz = su[0] * sv[1] - su[1] * sv[0];
    let max_c = nx.abs().max(ny.abs()).max(nz.abs());
    if !max_c.is_finite() || max_c == 0.0 {
        return None;
    }
    let cnx = nx / max_c;
    let cny = ny / max_c;
    let cnz = nz / max_c;
    let len = (cnx * cnx + cny * cny + cnz * cnz).sqrt();
    if !len.is_finite() || len == 0.0 {
        return None;
    }
    Some([cnx / len, cny / len, cnz / len])
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normals_within_angle(ni: [f64; 3], nj: [f64; 3], max_rad: f64) -> bool {
    let dot = dot3(ni, nj);
    let cx = ni[1] * nj[2] - ni[2] * nj[1];
    let cy = ni[2] * nj[0] - ni[0] * nj[2];
    let cz = ni[0] * nj[1] - ni[1] * nj[0];
    let cross_mag = (cx * cx + cy * cy + cz * cz).sqrt();
    cross_mag.datan2(dot) <= max_rad + 1e-12
}

fn filter_non_repeated_position_facets(
    tris: &[[[f64; 3]; 3]],
    indices: &[usize],
) -> Result<Vec<usize>, StlImportError> {
    let mut valid = Vec::with_capacity(indices.len());
    for &tri_idx in indices {
        let Some(&tri) = tris.get(tri_idx) else {
            return Err(StlImportError::Malformed("triangle index out of range"));
        };
        let k0 = position_key(tri[0]);
        let k1 = position_key(tri[1]);
        let k2 = position_key(tri[2]);
        if k0 != k1 && k1 != k2 && k0 != k2 {
            valid.push(tri_idx);
        }
    }
    Ok(valid)
}

fn weld_component_by_angle(
    tris: &[[[f64; 3]; 3]],
    indices: &[usize],
    weld_angle_deg: f64,
    comparison_budget: &mut usize,
) -> Result<ImportedStlMesh, StlImportError> {
    let valid_indices = filter_non_repeated_position_facets(tris, indices)?;
    if valid_indices.is_empty() {
        return Ok(ImportedStlMesh {
            geometry_kind: ImportedGeometryKind::Mesh,
            vertices: Vec::new(),
            faces: Vec::new(),
        });
    }

    if weld_angle_deg == 0.0 {
        let mut vertices = Vec::with_capacity(valid_indices.len().saturating_mul(3));
        let mut faces = Vec::with_capacity(valid_indices.len());
        for &tri_idx in &valid_indices {
            let Some(&tri) = tris.get(tri_idx) else {
                return Err(StlImportError::Malformed("triangle index out of range"));
            };
            let base = u32::try_from(vertices.len())
                .map_err(|_| StlImportError::LimitExceeded("vertex count exceeds u32"))?;
            vertices.extend_from_slice(&tri);
            faces.push([base, base + 1, base + 2]);
        }
        return Ok(ImportedStlMesh {
            geometry_kind: ImportedGeometryKind::Mesh,
            vertices,
            faces,
        });
    }

    if weld_angle_deg == 180.0 {
        let mut pos_to_vert: HashMap<[u64; 3], u32> = HashMap::with_capacity(valid_indices.len());
        let mut vertices = Vec::with_capacity(valid_indices.len());
        let mut faces = Vec::with_capacity(valid_indices.len());
        for &tri_idx in &valid_indices {
            let Some(&tri) = tris.get(tri_idx) else {
                return Err(StlImportError::Malformed("triangle index out of range"));
            };
            let mut face = [0u32; 3];
            for (corner_idx, &pt) in tri.iter().enumerate() {
                let key = position_key(pt);
                let vid = match pos_to_vert.get(&key) {
                    Some(&id) => id,
                    None => {
                        let id = u32::try_from(vertices.len()).map_err(|_| {
                            StlImportError::LimitExceeded("vertex count exceeds u32")
                        })?;
                        vertices.push(pt);
                        pos_to_vert.insert(key, id);
                        id
                    }
                };
                if let Some(slot) = face.get_mut(corner_idx) {
                    *slot = vid;
                }
            }
            faces.push(face);
        }
        return Ok(ImportedStlMesh {
            geometry_kind: ImportedGeometryKind::Mesh,
            vertices,
            faces,
        });
    }

    // 0.0 < weld_angle_deg < 180.0:
    // Assign canonical position IDs, then union edge-adjacent corners at the same
    // position whenever the dihedral angle between their unit face normals is
    // within `weld_angle_deg`.
    let n_local = valid_indices.len();
    let mut pos_ids: HashMap<[u64; 3], u32> = HashMap::with_capacity(n_local);
    let mut tri_pos_ids: Vec<[u32; 3]> = Vec::with_capacity(n_local);
    let mut tri_normals: Vec<Option<[f64; 3]>> = Vec::with_capacity(n_local);
    let mut next_pos_id = 0u32;

    for &tri_idx in &valid_indices {
        let Some(&tri) = tris.get(tri_idx) else {
            return Err(StlImportError::Malformed("triangle index out of range"));
        };
        let mut pids = [0u32; 3];
        for (c, &pt) in tri.iter().enumerate() {
            let key = position_key(pt);
            let pid = match pos_ids.get(&key) {
                Some(&id) => id,
                None => {
                    let id = next_pos_id;
                    next_pos_id = next_pos_id
                        .checked_add(1)
                        .ok_or(StlImportError::LimitExceeded("position id exceeds u32"))?;
                    pos_ids.insert(key, id);
                    id
                }
            };
            if let Some(slot) = pids.get_mut(c) {
                *slot = pid;
            }
        }
        tri_pos_ids.push(pids);
        tri_normals.push(triangle_unit_normal(&tri));
    }

    let total_corners = n_local
        .checked_mul(3)
        .ok_or(StlImportError::LimitExceeded("corner count overflow"))?;
    let mut corner_dsu = DisjointSet::new(total_corners);

    #[derive(Clone, Copy)]
    struct EdgeUse {
        tri: usize,
        c_min: usize,
        c_max: usize,
    }

    // Map undirected edge `(min_pid, max_pid)` -> incident triangle corners.
    let mut edge_uses: HashMap<(u32, u32), Vec<EdgeUse>> =
        HashMap::with_capacity(n_local.saturating_mul(2));
    for (local_tri, pids) in tri_pos_ids.iter().enumerate() {
        for (c_a, c_b) in [(0usize, 1usize), (1, 2), (2, 0)] {
            let pa = pids[c_a];
            let pb = pids[c_b];
            if pa == pb {
                continue;
            }
            let (edge_key, c_min, c_max) = if pa < pb {
                ((pa, pb), c_a, c_b)
            } else {
                ((pb, pa), c_b, c_a)
            };
            edge_uses.entry(edge_key).or_default().push(EdgeUse {
                tri: local_tri,
                c_min,
                c_max,
            });
        }
    }

    let max_rad = weld_angle_deg.to_radians();
    for uses in edge_uses.values() {
        // First collapse identical unit normals in O(k) within this edge fan so
        // stacked duplicate facets never trigger quadratic comparisons.
        let mut by_normal: HashMap<[u64; 3], (EdgeUse, [f64; 3])> =
            HashMap::with_capacity(uses.len().min(8));
        let mut unique_reps: Vec<(EdgeUse, [f64; 3])> = Vec::new();
        for &u in uses {
            let Some(n) = tri_normals.get(u.tri).copied().flatten() else {
                continue;
            };
            let n_key = position_key(n);
            if let Some(&(rep, _)) = by_normal.get(&n_key) {
                corner_dsu.union(rep.tri * 3 + rep.c_min, u.tri * 3 + u.c_min);
                corner_dsu.union(rep.tri * 3 + rep.c_max, u.tri * 3 + u.c_max);
            } else {
                by_normal.insert(n_key, (u, n));
                unique_reps.push((u, n));
            }
        }

        let m = unique_reps.len();
        let pairs = m.saturating_mul(m.saturating_sub(1)) / 2;
        *comparison_budget = comparison_budget
            .checked_add(pairs)
            .filter(|&total| total <= MAX_WELD_EDGE_COMPARISONS)
            .ok_or(StlImportError::LimitExceeded(
                "edge fan weld comparison budget exceeded",
            ))?;

        for i in 0..m {
            let Some(&(ui, ni)) = unique_reps.get(i) else {
                continue;
            };
            for j in (i + 1)..m {
                let Some(&(uj, nj)) = unique_reps.get(j) else {
                    continue;
                };
                if normals_within_angle(ni, nj, max_rad) {
                    corner_dsu.union(ui.tri * 3 + ui.c_min, uj.tri * 3 + uj.c_min);
                    corner_dsu.union(ui.tri * 3 + ui.c_max, uj.tri * 3 + uj.c_max);
                }
            }
        }
    }

    let mut root_to_vert: HashMap<usize, u32> = HashMap::with_capacity(n_local);
    let mut vertices = Vec::with_capacity(n_local);
    let mut faces = Vec::with_capacity(n_local);

    for (local_tri, &global_tri) in valid_indices.iter().enumerate() {
        let Some(&tri) = tris.get(global_tri) else {
            return Err(StlImportError::Malformed("triangle index out of range"));
        };
        let mut face = [0u32; 3];
        for (c, &pt) in tri.iter().enumerate() {
            let root = corner_dsu.find(local_tri * 3 + c);
            let vid = match root_to_vert.get(&root) {
                Some(&id) => id,
                None => {
                    let id = u32::try_from(vertices.len())
                        .map_err(|_| StlImportError::LimitExceeded("vertex count exceeds u32"))?;
                    vertices.push(pt);
                    root_to_vert.insert(root, id);
                    id
                }
            };
            if let Some(slot) = face.get_mut(c) {
                *slot = vid;
            }
        }
        faces.push(face);
    }

    Ok(ImportedStlMesh {
        geometry_kind: ImportedGeometryKind::Mesh,
        vertices,
        faces,
    })
}

/// Parse and import an ASCII or binary STL byte stream into mesh objects.
///
/// Validates numeric bounds, applies exact `file_units -> doc_units` scaling,
/// optionally splits disjoint triangle components by shared position adjacency,
/// and welds vertices whose adjacent face normals lie within `weld_angle_deg`.
pub fn import_stl(
    bytes: &[u8],
    options: StlImportOptions,
) -> Result<ImportedStlResult, StlImportError> {
    if !options.weld_angle_deg.is_finite() || !(0.0..=180.0).contains(&options.weld_angle_deg) {
        return Err(StlImportError::InvalidWeldAngle);
    }
    if bytes.len() > MAX_STL_INPUT_BYTES {
        return Err(StlImportError::LimitExceeded("input exceeds 512 MiB limit"));
    }

    let (format, mut tris) = if let Some(count) = is_binary_layout(bytes) {
        (StlFormat::Binary, parse_binary_stl(bytes, count)?)
    } else if starts_with_solid_keyword(bytes) {
        (StlFormat::Ascii, parse_ascii_stl(bytes)?)
    } else {
        return Err(StlImportError::Malformed(
            "unrecognized STL header or truncated binary payload",
        ));
    };

    scale_triangles(&mut tris, options.file_units, options.doc_units)?;
    tris.retain(|tri| {
        let k0 = position_key(tri[0]);
        let k1 = position_key(tri[1]);
        let k2 = position_key(tri[2]);
        k0 != k1 && k1 != k2 && k0 != k2
    });

    if tris.is_empty() {
        return Ok(ImportedStlResult {
            format,
            meshes: Vec::new(),
        });
    }

    let components = if options.split_disjoint {
        split_connected_components(&tris)
    } else {
        vec![(0..tris.len()).collect()]
    };

    let mut meshes = Vec::with_capacity(components.len());
    let mut comparison_budget = 0usize;
    for comp in components {
        let mesh =
            weld_component_by_angle(&tris, &comp, options.weld_angle_deg, &mut comparison_budget)?;
        if !mesh.faces.is_empty() {
            meshes.push(mesh);
        }
    }

    Ok(ImportedStlResult { format, meshes })
}
