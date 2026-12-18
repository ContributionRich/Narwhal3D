//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Clean-room Wavefront OBJ + MTL importer for Narwhal 3D (`OBJImport`).
//!
//! Parses OBJ geometry (`v`, `vt`, `vn`, `f` with positive and negative
//! 1-based relative indices, `v`, `v/vt`, `v//vn`, `v/vt/vn`, triangles, quads,
//! and convex-fan n-gons), grouping (`g`, `o`), and material references
//! (`mtllib`, `usemtl`) alongside caller-supplied MTL libraries (`newmtl`,
//! `Kd`, `d`/`Tr`, `map_Kd`).
//!
//! Exact-geometry invariant: all imported results are explicitly tagged as
//! [`ImportedGeometryKind::Mesh`], never analytic/NURBS.
//!
//! OURS: `map_y_to_z` applies the right-handed +90 degree rotation around +X
//! `(x, y, z) -> (x, -z, y)` (mapping Y-up OBJ coordinates to Z-up CAD), which
//! is the exact mathematical inverse of the standard Z-up-to-Y-up OBJ export
//! mapping `(x, y, z) -> (x, z, -y)` (-90 degree rotation around +X, det = +1,
//! preserving triangle winding). When `map_y_to_z` is false, coordinates pass
//! through unchanged `(x, y, z)`, matching `crate::obj` direct export.

use std::collections::{BTreeMap, HashMap, HashSet};

/// Maximum OBJ input size in bytes (32 MiB).
pub const MAX_INPUT_BYTES: usize = 33_554_432;
/// Maximum MTL library size in bytes (4 MiB).
pub const MAX_MTL_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of vertices in one OBJ document.
pub const MAX_VERTICES: usize = 1_000_000;
/// Maximum number of texture coordinates in one OBJ document.
pub const MAX_TEXCOORDS: usize = 1_000_000;
/// Maximum number of normals in one OBJ document.
pub const MAX_NORMALS: usize = 1_000_000;
/// Maximum number of faces in one OBJ document.
pub const MAX_FACES: usize = 1_000_000;
/// Maximum number of vertices in a single polygon face.
pub const MAX_FACE_ARITY: usize = 65_536;
/// Maximum number of materials across loaded MTL libraries.
pub const MAX_MATERIALS: usize = 16_384;
/// Maximum number of imported mesh buckets / layers / groups.
pub const MAX_MESH_BUCKETS: usize = 65_536;
/// Maximum byte length of any single identifier or name field.
pub const MAX_NAME_BYTES: usize = 16_384;
/// Maximum aggregate output text bytes retained across all imported meshes.
pub const MAX_OUTPUT_TEXT_BYTES: usize = 33_554_432;
/// Maximum cumulative face-corner records across one OBJ import.
pub const MAX_TOTAL_FACE_CORNERS: usize = 4_000_000;
/// Maximum token excerpt length in error diagnostics.
const MAX_EXCERPT_BYTES: usize = 128;

/// Explicit geometry tag ensuring OBJ imports are never marked analytic/NURBS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportedGeometryKind {
    Mesh,
}

/// How OBJ `g` / `o` group directives map onto CAD document structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GroupsAs {
    /// Merge OBJ groups without creating layers, document groups, or per-group object names.
    Nothing,
    /// Map each OBJ group to a CAD document group.
    Groups,
    /// Map each OBJ group to a CAD document layer.
    #[default]
    Layers,
    /// Map each OBJ group to an imported object name.
    ObjectNames,
}

/// Options governing OBJ + MTL parsing and mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjImportOptions {
    pub groups_as: GroupsAs,
    pub ignore_textures: bool,
    pub color_from_material: bool,
    pub map_y_to_z: bool,
}

impl Default for ObjImportOptions {
    fn default() -> Self {
        Self {
            groups_as: GroupsAs::Layers,
            ignore_textures: false,
            color_from_material: true,
            map_y_to_z: false,
        }
    }
}

/// Parsed MTL material definition (`newmtl`, `Kd`, `d`/`Tr`, `map_Kd`).
#[derive(Clone, Debug, PartialEq)]
pub struct MtlMaterial {
    pub name: String,
    pub diffuse_rgb: Option<[f64; 3]>,
    pub alpha: f64,
    pub diffuse_texture: Option<String>,
}

/// Remapped 0-based local indices for one corner of a polygon face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaceCornerIndex {
    pub vertex: usize,
    pub texcoord: Option<usize>,
    pub normal: Option<usize>,
}

/// One imported mesh object, explicitly tagged as mesh-only geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedObjMesh {
    pub geometry_kind: ImportedGeometryKind,
    pub object_name: Option<String>,
    pub layer_name: Option<String>,
    pub group_name: Option<String>,
    pub group_names: Vec<String>,
    pub material_name: Option<String>,
    pub diffuse_rgb: Option<[f64; 3]>,
    pub color_rgb: Option<[u8; 3]>,
    pub alpha: f64,
    pub diffuse_texture: Option<String>,
    pub vertices: Vec<[f64; 3]>,
    pub texcoords: Vec<[f64; 2]>,
    pub normals: Vec<[f64; 3]>,
    /// Original polygon faces as 0-based local vertex indices (arity >= 3).
    pub faces: Vec<Vec<usize>>,
    /// Per-face corner indices preserving local vertex, UV, and normal assignments.
    pub face_corners: Vec<Vec<FaceCornerIndex>>,
    /// Convex-fan triangulated faces as 0-based local vertex indices.
    pub triangles: Vec<[usize; 3]>,
}

/// Complete imported OBJ + MTL document result.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedObjDocument {
    pub meshes: Vec<ImportedObjMesh>,
    pub layers: Vec<String>,
    pub groups: Vec<String>,
    pub mtllibs: Vec<String>,
    pub materials: BTreeMap<String, MtlMaterial>,
    pub textures_ignored: usize,
}

/// Typed errors returned by [`import_obj`] and [`parse_mtl`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjImportError {
    InputTooLarge {
        bytes: usize,
        limit: usize,
    },
    LimitExceeded {
        kind: &'static str,
        limit: usize,
    },
    NonFiniteCoordinate {
        line: usize,
        detail: String,
    },
    InvalidVertex {
        line: usize,
        detail: String,
    },
    InvalidTexCoord {
        line: usize,
        detail: String,
    },
    InvalidNormal {
        line: usize,
        detail: String,
    },
    MalformedFace {
        line: usize,
        detail: String,
    },
    OutOfRangeIndex {
        line: usize,
        kind: &'static str,
        index: i64,
        available: usize,
    },
    InvalidMaterial {
        line: usize,
        detail: String,
    },
    MtlNonFiniteCoordinate {
        line: usize,
        detail: String,
    },
    MtlNameTooLong {
        line: usize,
        bytes: usize,
        limit: usize,
    },
    NameTooLong {
        line: usize,
        bytes: usize,
        limit: usize,
    },
}

/// Right-handed Z-up CAD -> Y-up OBJ export mapping: `(x, y, z) -> (x, z, -y)`.
#[inline]
pub const fn map_z_to_y_export(p: [f64; 3]) -> [f64; 3] {
    [p[0], p[2], if p[1] == 0.0 { 0.0 } else { -p[1] }]
}

/// Exact mathematical inverse of [`map_z_to_y_export`]: `(x, y, z) -> (x, -z, y)`.
///
/// Right-handed +90 degree rotation around +X (determinant +1, preserves winding).
#[inline]
pub const fn map_y_to_z_import(p: [f64; 3]) -> [f64; 3] {
    [p[0], if p[2] == 0.0 { 0.0 } else { -p[2] }, p[1]]
}

fn rgb_to_u8(rgb: [f64; 3]) -> [u8; 3] {
    [
        (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

fn bounded_excerpt(bytes: &[u8]) -> String {
    let slice = if bytes.len() > MAX_EXCERPT_BYTES {
        &bytes[..MAX_EXCERPT_BYTES]
    } else {
        bytes
    };
    let s = decode_text(slice);
    if bytes.len() > MAX_EXCERPT_BYTES {
        format!("{s}...")
    } else {
        s
    }
}

/// Stream logical OBJ/MTL lines one at a time, coalescing `\r\n`/`\r`/`\n` and
/// joining `\` continuations in a single reusable buffer.
fn for_each_logical_line<F>(data: &[u8], mut f: F) -> Result<(), ObjImportError>
where
    F: FnMut(usize, &[u8]) -> Result<(), ObjImportError>,
{
    let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    let mut cont_buf: Vec<u8> = Vec::new();
    let mut in_cont = false;
    let mut logical_start = 0usize;
    let mut phys_line_no = 0usize;

    let mut pos = 0usize;
    loop {
        let line_start = pos;
        while pos < data.len() && data[pos] != b'\n' && data[pos] != b'\r' {
            pos += 1;
        }
        let raw = &data[line_start..pos];
        let at_eof = pos >= data.len();
        if !at_eof {
            if data[pos] == b'\r' {
                pos += 1;
                if pos < data.len() && data[pos] == b'\n' {
                    pos += 1;
                }
            } else {
                pos += 1;
            }
        }

        phys_line_no += 1;
        if !in_cont {
            if raw.last() == Some(&b'\\') {
                cont_buf.clear();
                let body = raw[..raw.len() - 1].trim_ascii_end();
                cont_buf.extend_from_slice(body);
                in_cont = true;
                logical_start = phys_line_no;
            } else {
                f(phys_line_no, raw)?;
            }
        } else {
            cont_buf.push(b' ');
            cont_buf.extend_from_slice(raw.trim_ascii());
            if cont_buf.last() == Some(&b'\\') {
                cont_buf.pop();
                let trimmed_len = cont_buf.trim_ascii_end().len();
                cont_buf.truncate(trimmed_len);
            } else {
                in_cont = false;
                f(logical_start, &cont_buf)?;
                cont_buf.clear();
            }
        }

        if at_eof {
            if in_cont {
                f(logical_start, &cont_buf)?;
            }
            break;
        }
    }
    Ok(())
}

/// Zero-allocation iterator over non-comment ASCII-whitespace-delimited tokens on one line.
struct TokenIter<'a> {
    rest: &'a [u8],
}

impl<'a> TokenIter<'a> {
    fn new(line: &'a [u8]) -> Self {
        Self { rest: line }
    }
}

impl<'a> Iterator for TokenIter<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        while let Some((&b, tail)) = self.rest.split_first() {
            if b.is_ascii_whitespace() {
                self.rest = tail;
            } else {
                break;
            }
        }
        if self.rest.is_empty() || self.rest.starts_with(b"#") {
            self.rest = &[];
            return None;
        }
        let end = self
            .rest
            .iter()
            .position(|b| b.is_ascii_whitespace())
            .unwrap_or(self.rest.len());
        let tok = &self.rest[..end];
        self.rest = &self.rest[end..];
        Some(tok)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FloatParseError {
    Malformed,
    NonFinite,
}

fn parse_coord_f64(tok: &[u8]) -> Result<f64, FloatParseError> {
    let s = std::str::from_utf8(tok)
        .map_err(|_| FloatParseError::Malformed)?
        .trim();
    let v = s.parse::<f64>().map_err(|_| FloatParseError::Malformed)?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(FloatParseError::NonFinite)
    }
}

fn parse_i64(tok: &[u8]) -> Option<i64> {
    std::str::from_utf8(tok).ok()?.trim().parse::<i64>().ok()
}

fn check_name_len(line: usize, name: &str) -> Result<(), ObjImportError> {
    if name.len() > MAX_NAME_BYTES {
        return Err(ObjImportError::NameTooLong {
            line,
            bytes: name.len(),
            limit: MAX_NAME_BYTES,
        });
    }
    Ok(())
}

fn resolve_index(
    line: usize,
    kind: &'static str,
    raw: i64,
    available: usize,
) -> Result<usize, ObjImportError> {
    if raw == 0 {
        return Err(ObjImportError::OutOfRangeIndex {
            line,
            kind,
            index: raw,
            available,
        });
    }
    let idx = if raw > 0 {
        (raw - 1) as i128
    } else {
        (available as i128) + (raw as i128)
    };
    if idx < 0 || idx >= available as i128 {
        return Err(ObjImportError::OutOfRangeIndex {
            line,
            kind,
            index: raw,
            available,
        });
    }
    Ok(idx as usize)
}

#[derive(Clone, Copy, Debug)]
struct FaceCorner {
    v: usize,
    vt: Option<usize>,
    vn: Option<usize>,
}

fn parse_face_corner(
    line: usize,
    tok: &[u8],
    v_count: usize,
    vt_count: usize,
    vn_count: usize,
) -> Result<FaceCorner, ObjImportError> {
    let mut parts = tok.split(|&b| b == b'/');
    let Some(v_tok) = parts.next() else {
        return Err(ObjImportError::MalformedFace {
            line,
            detail: "empty face token".to_owned(),
        });
    };
    let part2 = parts.next();
    let part3 = parts.next();
    if parts.next().is_some() {
        return Err(ObjImportError::MalformedFace {
            line,
            detail: format!("malformed face token '{}'", bounded_excerpt(tok)),
        });
    }

    match (part2, part3) {
        (None, None) => {
            let v_raw = parse_i64(v_tok).ok_or_else(|| ObjImportError::MalformedFace {
                line,
                detail: format!("invalid vertex index '{}'", bounded_excerpt(tok)),
            })?;
            let v = resolve_index(line, "vertex", v_raw, v_count)?;
            Ok(FaceCorner {
                v,
                vt: None,
                vn: None,
            })
        }
        (Some(vt_tok), None) => {
            if vt_tok.is_empty() {
                return Err(ObjImportError::MalformedFace {
                    line,
                    detail: format!("missing texture index in '{}'", bounded_excerpt(tok)),
                });
            }
            let v_raw = parse_i64(v_tok).ok_or_else(|| ObjImportError::MalformedFace {
                line,
                detail: format!("invalid vertex index '{}'", bounded_excerpt(tok)),
            })?;
            let vt_raw = parse_i64(vt_tok).ok_or_else(|| ObjImportError::MalformedFace {
                line,
                detail: format!("invalid texture index '{}'", bounded_excerpt(tok)),
            })?;
            let v = resolve_index(line, "vertex", v_raw, v_count)?;
            let vt = resolve_index(line, "texcoord", vt_raw, vt_count)?;
            Ok(FaceCorner {
                v,
                vt: Some(vt),
                vn: None,
            })
        }
        (Some(vt_tok), Some(vn_tok)) => {
            if vn_tok.is_empty() {
                return Err(ObjImportError::MalformedFace {
                    line,
                    detail: format!("missing normal index in '{}'", bounded_excerpt(tok)),
                });
            }
            let v_raw = parse_i64(v_tok).ok_or_else(|| ObjImportError::MalformedFace {
                line,
                detail: format!("invalid vertex index '{}'", bounded_excerpt(tok)),
            })?;
            let v = resolve_index(line, "vertex", v_raw, v_count)?;
            let vt = if vt_tok.is_empty() {
                None
            } else {
                let vt_raw = parse_i64(vt_tok).ok_or_else(|| ObjImportError::MalformedFace {
                    line,
                    detail: format!("invalid texture index '{}'", bounded_excerpt(tok)),
                })?;
                Some(resolve_index(line, "texcoord", vt_raw, vt_count)?)
            };
            let vn_raw = parse_i64(vn_tok).ok_or_else(|| ObjImportError::MalformedFace {
                line,
                detail: format!("invalid normal index '{}'", bounded_excerpt(tok)),
            })?;
            let vn = resolve_index(line, "normal", vn_raw, vn_count)?;
            Ok(FaceCorner {
                v,
                vt,
                vn: Some(vn),
            })
        }
        (None, Some(_)) => unreachable!("second iterator call returned None before third"),
    }
}

fn extract_map_kd_path(toks: &[&[u8]], line: usize) -> Result<Option<String>, ObjImportError> {
    if toks.is_empty() {
        return Err(ObjImportError::InvalidMaterial {
            line,
            detail: "map_Kd requires a texture path".to_owned(),
        });
    }
    let mut i = 0usize;
    while i < toks.len() {
        let tok = toks[i];
        if tok == b"-s" || tok == b"-o" || tok == b"-t" {
            // Vector options take 1 required numeric component plus up to 2 optional
            // numeric components, leaving at least 1 trailing token for the filename.
            i += 1;
            let Some(req) = toks.get(i) else {
                return Err(ObjImportError::InvalidMaterial {
                    line,
                    detail: "map_Kd option missing required numeric value".to_owned(),
                });
            };
            if parse_coord_f64(req).is_err() {
                return Err(ObjImportError::InvalidMaterial {
                    line,
                    detail: "map_Kd option value must be a finite number".to_owned(),
                });
            }
            i += 1;
            let mut opt = 0;
            while opt < 2 && i + 1 < toks.len() {
                if parse_coord_f64(toks[i]).is_ok() {
                    i += 1;
                    opt += 1;
                } else {
                    break;
                }
            }
        } else if tok == b"-mm" {
            i += 1;
            for _ in 0..2 {
                let Some(val) = toks.get(i) else {
                    return Err(ObjImportError::InvalidMaterial {
                        line,
                        detail: "map_Kd -mm requires 2 finite numeric operands".to_owned(),
                    });
                };
                if parse_coord_f64(val).is_err() {
                    return Err(ObjImportError::InvalidMaterial {
                        line,
                        detail: "map_Kd -mm operand must be a finite number".to_owned(),
                    });
                }
                i += 1;
            }
        } else if tok == b"-bm" || tok == b"-boost" || tok == b"-texres" {
            i += 1;
            let Some(val) = toks.get(i) else {
                return Err(ObjImportError::InvalidMaterial {
                    line,
                    detail: "map_Kd numeric option missing operand".to_owned(),
                });
            };
            if parse_coord_f64(val).is_err() {
                return Err(ObjImportError::InvalidMaterial {
                    line,
                    detail: "map_Kd numeric option operand must be a finite number".to_owned(),
                });
            }
            i += 1;
        } else if tok == b"-clamp" || tok == b"-blendu" || tok == b"-blendv" || tok == b"-cc" {
            i += 1;
            let Some(val) = toks.get(i) else {
                return Err(ObjImportError::InvalidMaterial {
                    line,
                    detail: "map_Kd switch option missing on/off operand".to_owned(),
                });
            };
            if !val.eq_ignore_ascii_case(b"on") && !val.eq_ignore_ascii_case(b"off") {
                return Err(ObjImportError::InvalidMaterial {
                    line,
                    detail: "map_Kd switch operand must be 'on' or 'off'".to_owned(),
                });
            }
            i += 1;
        } else if tok == b"-imfchan" {
            i += 1;
            let Some(val) = toks.get(i) else {
                return Err(ObjImportError::InvalidMaterial {
                    line,
                    detail: "map_Kd -imfchan missing channel operand".to_owned(),
                });
            };
            if !matches!(
                val.to_ascii_lowercase().as_slice(),
                b"r" | b"g" | b"b" | b"m" | b"l" | b"z"
            ) {
                return Err(ObjImportError::InvalidMaterial {
                    line,
                    detail: "map_Kd -imfchan operand must be r, g, b, m, l, or z".to_owned(),
                });
            }
            i += 1;
        } else {
            let mut joined = Vec::new();
            for (k, part) in toks[i..].iter().enumerate() {
                if k > 0 {
                    joined.push(b' ');
                }
                joined.extend_from_slice(part);
            }
            let path = decode_text(&joined);
            check_name_len(line, &path)?;
            return Ok((!path.is_empty()).then_some(path));
        }
    }
    Err(ObjImportError::InvalidMaterial {
        line,
        detail: "map_Kd missing texture filename after options".to_owned(),
    })
}

fn join_iter_tokens<'a>(
    iter: impl Iterator<Item = &'a [u8]>,
    line: usize,
) -> Result<String, ObjImportError> {
    let mut bytes = Vec::new();
    for (idx, tok) in iter.enumerate() {
        if idx > 0 {
            bytes.push(b' ');
        }
        if bytes.len().saturating_add(tok.len()) > MAX_NAME_BYTES {
            return Err(ObjImportError::NameTooLong {
                line,
                bytes: bytes.len().saturating_add(tok.len()),
                limit: MAX_NAME_BYTES,
            });
        }
        bytes.extend_from_slice(tok);
    }
    let decoded = decode_text(&bytes);
    check_name_len(line, &decoded)?;
    Ok(decoded)
}

/// Parse an MTL material library (`newmtl`, `Kd`, `d`/`Tr`, `map_Kd`).
///
/// When `ignore_textures` is true, `map_Kd` texture references are stripped and
/// counted in the returned ignored-texture count.
pub fn parse_mtl(
    data: &[u8],
    ignore_textures: bool,
) -> Result<(BTreeMap<String, MtlMaterial>, usize), ObjImportError> {
    parse_mtl_inner(data, ignore_textures).map_err(|err| match err {
        ObjImportError::NonFiniteCoordinate { line, detail } => {
            ObjImportError::MtlNonFiniteCoordinate { line, detail }
        }
        ObjImportError::NameTooLong { line, bytes, limit } => {
            ObjImportError::MtlNameTooLong { line, bytes, limit }
        }
        other => other,
    })
}

fn parse_mtl_inner(
    data: &[u8],
    ignore_textures: bool,
) -> Result<(BTreeMap<String, MtlMaterial>, usize), ObjImportError> {
    if data.len() > MAX_MTL_BYTES {
        return Err(ObjImportError::InputTooLarge {
            bytes: data.len(),
            limit: MAX_MTL_BYTES,
        });
    }
    let mut materials: BTreeMap<String, MtlMaterial> = BTreeMap::new();
    let mut current: Option<MtlMaterial> = None;
    let mut textures_ignored = 0usize;

    let flush = |current: &mut Option<MtlMaterial>,
                 materials: &mut BTreeMap<String, MtlMaterial>|
     -> Result<(), ObjImportError> {
        if let Some(mat) = current.take() {
            if !materials.contains_key(&mat.name) && materials.len() >= MAX_MATERIALS {
                return Err(ObjImportError::LimitExceeded {
                    kind: "materials",
                    limit: MAX_MATERIALS,
                });
            }
            materials.insert(mat.name.clone(), mat);
        }
        Ok(())
    };

    for_each_logical_line(data, |line_no, line| {
        let mut iter = TokenIter::new(line);
        let Some(cmd_bytes) = iter.next() else {
            return Ok(());
        };
        if cmd_bytes.eq_ignore_ascii_case(b"newmtl") {
            flush(&mut current, &mut materials)?;
            let name = join_iter_tokens(iter, line_no)?;
            if name.is_empty() {
                return Err(ObjImportError::InvalidMaterial {
                    line: line_no,
                    detail: "newmtl requires a material name".to_owned(),
                });
            }
            current = Some(MtlMaterial {
                name,
                diffuse_rgb: None,
                alpha: 1.0,
                diffuse_texture: None,
            });
        } else if cmd_bytes.eq_ignore_ascii_case(b"kd") {
            let Some(mat) = current.as_mut() else {
                return Err(ObjImportError::InvalidMaterial {
                    line: line_no,
                    detail: "Kd appeared before newmtl".to_owned(),
                });
            };
            let (Some(rt), Some(gt), Some(bt)) = (iter.next(), iter.next(), iter.next()) else {
                return Err(ObjImportError::InvalidMaterial {
                    line: line_no,
                    detail: "Kd requires 3 RGB components".to_owned(),
                });
            };
            let r = parse_mtl_float(rt, line_no, "Kd red")?;
            let g = parse_mtl_float(gt, line_no, "Kd green")?;
            let b = parse_mtl_float(bt, line_no, "Kd blue")?;
            mat.diffuse_rgb = Some([r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]);
        } else if cmd_bytes.eq_ignore_ascii_case(b"d") {
            let Some(mat) = current.as_mut() else {
                return Err(ObjImportError::InvalidMaterial {
                    line: line_no,
                    detail: "d appeared before newmtl".to_owned(),
                });
            };
            let Some(vt) = iter.next() else {
                return Err(ObjImportError::InvalidMaterial {
                    line: line_no,
                    detail: "d requires an opacity factor".to_owned(),
                });
            };
            let val = parse_mtl_float(vt, line_no, "d opacity")?;
            mat.alpha = val.clamp(0.0, 1.0);
        } else if cmd_bytes.eq_ignore_ascii_case(b"tr") {
            let Some(mat) = current.as_mut() else {
                return Err(ObjImportError::InvalidMaterial {
                    line: line_no,
                    detail: "Tr appeared before newmtl".to_owned(),
                });
            };
            let Some(vt) = iter.next() else {
                return Err(ObjImportError::InvalidMaterial {
                    line: line_no,
                    detail: "Tr requires a transparency factor".to_owned(),
                });
            };
            let val = parse_mtl_float(vt, line_no, "Tr transparency")?;
            mat.alpha = (1.0 - val).clamp(0.0, 1.0);
        } else if cmd_bytes.eq_ignore_ascii_case(b"map_kd") {
            let Some(mat) = current.as_mut() else {
                return Err(ObjImportError::InvalidMaterial {
                    line: line_no,
                    detail: "map_Kd appeared before newmtl".to_owned(),
                });
            };
            let mut rest = Vec::new();
            for tok in iter {
                if rest.len() >= MAX_NAME_BYTES {
                    return Err(ObjImportError::InvalidMaterial {
                        line: line_no,
                        detail: "map_Kd has too many option tokens".to_owned(),
                    });
                }
                rest.push(tok);
            }
            if let Some(tex) = extract_map_kd_path(&rest, line_no)? {
                if ignore_textures {
                    textures_ignored = textures_ignored.saturating_add(1);
                    mat.diffuse_texture = None;
                } else {
                    mat.diffuse_texture = Some(tex);
                }
            }
        }
        Ok(())
    })?;
    flush(&mut current, &mut materials)?;
    Ok((materials, textures_ignored))
}

fn parse_mtl_float(tok: &[u8], line: usize, label: &str) -> Result<f64, ObjImportError> {
    match parse_coord_f64(tok) {
        Ok(v) => Ok(v),
        Err(FloatParseError::NonFinite) => Err(ObjImportError::NonFiniteCoordinate {
            line,
            detail: format!("{label} value '{}' is not finite", bounded_excerpt(tok)),
        }),
        Err(FloatParseError::Malformed) => Err(ObjImportError::InvalidMaterial {
            line,
            detail: format!("{label} value '{}' is invalid", bounded_excerpt(tok)),
        }),
    }
}

fn normalize_lib_key(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

fn resolve_mtl_library<'a>(
    lib_name: &str,
    mtl_libraries: &'a [(&'a str, &'a [u8])],
) -> Option<(usize, &'a [u8])> {
    if let Some((idx, (_, bytes))) = mtl_libraries
        .iter()
        .enumerate()
        .find(|(_, (k, _))| *k == lib_name)
    {
        return Some((idx, bytes));
    }
    let lib_is_qualified = lib_name.contains(['/', '\\']);
    let target_base = normalize_lib_key(lib_name);
    let mut candidate: Option<(usize, &'a [u8])> = None;
    for (idx, (k, bytes)) in mtl_libraries.iter().enumerate() {
        let key_is_qualified = k.contains(['/', '\\']);
        if lib_is_qualified && key_is_qualified {
            // Do not substitute one qualified path for a different qualified path.
            continue;
        }
        if normalize_lib_key(k) == target_base {
            if candidate.is_some() {
                // Ambiguous basename fallback: refuse to guess.
                return None;
            }
            candidate = Some((idx, bytes));
        }
    }
    candidate
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BucketKey {
    section_id: usize,
    bucket_groups: Vec<String>,
    material_name: Option<String>,
}

struct MeshBucketBuilder {
    object_name: Option<String>,
    layer_name: Option<String>,
    group_name: Option<String>,
    group_names: Vec<String>,
    material_name: Option<String>,
    faces: Vec<Vec<FaceCorner>>,
}

/// Import a Wavefront OBJ document and optional caller-supplied MTL libraries.
///
/// `mtl_libraries` maps referenced `mtllib` filenames (or basenames) to raw
/// MTL bytes so `pure_core` performs zero filesystem I/O.
pub fn import_obj(
    obj_bytes: &[u8],
    mtl_libraries: &[(&str, &[u8])],
    options: &ObjImportOptions,
) -> Result<ImportedObjDocument, ObjImportError> {
    if obj_bytes.len() > MAX_INPUT_BYTES {
        return Err(ObjImportError::InputTooLarge {
            bytes: obj_bytes.len(),
            limit: MAX_INPUT_BYTES,
        });
    }

    let mut global_verts: Vec<[f64; 3]> = Vec::new();
    let mut global_texcoords: Vec<[f64; 2]> = Vec::new();
    let mut global_normals: Vec<[f64; 3]> = Vec::new();

    let mut mtllibs: Vec<String> = Vec::new();
    let mut mtllib_seen: HashSet<String> = HashSet::new();
    let mut cur_object: Option<String> = None;
    let mut cur_groups: Vec<String> = Vec::new();
    let mut cur_material: Option<String> = None;
    let mut object_section: usize = 0;
    let mut total_faces = 0usize;
    let mut total_corners = 0usize;
    let mut retained_bucket_text_bytes = 0usize;

    let mut buckets: Vec<MeshBucketBuilder> = Vec::new();
    let mut bucket_index: HashMap<BucketKey, usize> = HashMap::new();
    let mut active_bucket: Option<usize> = None;

    for_each_logical_line(obj_bytes, |line_no, line| {
        let mut iter = TokenIter::new(line);
        let Some(cmd_bytes) = iter.next() else {
            return Ok(());
        };
        if cmd_bytes.eq_ignore_ascii_case(b"v") {
            if global_verts.len() >= MAX_VERTICES {
                return Err(ObjImportError::LimitExceeded {
                    kind: "vertices",
                    limit: MAX_VERTICES,
                });
            }
            let (Some(xt), Some(yt), Some(zt)) = (iter.next(), iter.next(), iter.next()) else {
                return Err(ObjImportError::InvalidVertex {
                    line: line_no,
                    detail: "v requires 3 (or 4 with w) finite coordinates".to_owned(),
                });
            };
            let wt = iter.next();
            if iter.next().is_some() {
                return Err(ObjImportError::InvalidVertex {
                    line: line_no,
                    detail: "v has too many coordinate tokens".to_owned(),
                });
            }
            let x = parse_obj_coord(xt, line_no, "x", false)?;
            let y = parse_obj_coord(yt, line_no, "y", false)?;
            let z = parse_obj_coord(zt, line_no, "z", false)?;
            if let Some(w_tok) = wt {
                let _ = parse_obj_coord(w_tok, line_no, "w", false)?;
            }
            let pos = if options.map_y_to_z {
                map_y_to_z_import([x, y, z])
            } else {
                [x, y, z]
            };
            global_verts.push(pos);
        } else if cmd_bytes.eq_ignore_ascii_case(b"vt") {
            if global_texcoords.len() >= MAX_TEXCOORDS {
                return Err(ObjImportError::LimitExceeded {
                    kind: "texcoords",
                    limit: MAX_TEXCOORDS,
                });
            }
            let Some(ut) = iter.next() else {
                return Err(ObjImportError::InvalidTexCoord {
                    line: line_no,
                    detail: "vt requires 1 to 3 finite coordinates".to_owned(),
                });
            };
            let vt_tok = iter.next();
            let wt = iter.next();
            if iter.next().is_some() {
                return Err(ObjImportError::InvalidTexCoord {
                    line: line_no,
                    detail: "vt has too many coordinate tokens".to_owned(),
                });
            }
            let u = parse_obj_tex_or_norm(ut, line_no, "u", true)?;
            let v = match vt_tok {
                Some(tok) => parse_obj_tex_or_norm(tok, line_no, "v", true)?,
                None => 0.0,
            };
            if let Some(w_tok) = wt {
                let _ = parse_obj_tex_or_norm(w_tok, line_no, "w", true)?;
            }
            global_texcoords.push([u, v]);
        } else if cmd_bytes.eq_ignore_ascii_case(b"vn") {
            if global_normals.len() >= MAX_NORMALS {
                return Err(ObjImportError::LimitExceeded {
                    kind: "normals",
                    limit: MAX_NORMALS,
                });
            }
            let (Some(nxt), Some(nyt), Some(nzt)) = (iter.next(), iter.next(), iter.next()) else {
                return Err(ObjImportError::InvalidNormal {
                    line: line_no,
                    detail: "vn requires 3 finite components".to_owned(),
                });
            };
            if iter.next().is_some() {
                return Err(ObjImportError::InvalidNormal {
                    line: line_no,
                    detail: "vn requires exactly 3 finite components".to_owned(),
                });
            }
            let nx = parse_obj_tex_or_norm(nxt, line_no, "nx", false)?;
            let ny = parse_obj_tex_or_norm(nyt, line_no, "ny", false)?;
            let nz = parse_obj_tex_or_norm(nzt, line_no, "nz", false)?;
            let normal = if options.map_y_to_z {
                map_y_to_z_import([nx, ny, nz])
            } else {
                [nx, ny, nz]
            };
            global_normals.push(normal);
        } else if cmd_bytes.eq_ignore_ascii_case(b"f") {
            if total_faces >= MAX_FACES {
                return Err(ObjImportError::LimitExceeded {
                    kind: "faces",
                    limit: MAX_FACES,
                });
            }
            let mut corners = Vec::new();
            for tok in iter {
                if corners.len() >= MAX_FACE_ARITY {
                    return Err(ObjImportError::LimitExceeded {
                        kind: "face_arity",
                        limit: MAX_FACE_ARITY,
                    });
                }
                corners.push(parse_face_corner(
                    line_no,
                    tok,
                    global_verts.len(),
                    global_texcoords.len(),
                    global_normals.len(),
                )?);
            }
            if corners.len() < 3 {
                return Err(ObjImportError::MalformedFace {
                    line: line_no,
                    detail: "face requires at least 3 vertices".to_owned(),
                });
            }
            total_corners = total_corners
                .checked_add(corners.len())
                .filter(|&n| n <= MAX_TOTAL_FACE_CORNERS)
                .ok_or(ObjImportError::LimitExceeded {
                    kind: "face_corners",
                    limit: MAX_TOTAL_FACE_CORNERS,
                })?;
            total_faces += 1;

            let idx = if let Some(cached) = active_bucket {
                cached
            } else {
                let effective_groups: Vec<String> = if !cur_groups.is_empty() {
                    cur_groups.clone()
                } else if let Some(ref obj) = cur_object {
                    vec![obj.clone()]
                } else {
                    Vec::new()
                };
                let first_group = effective_groups.first().cloned();
                let (section_id, bucket_groups) = match options.groups_as {
                    GroupsAs::Nothing => (0, Vec::new()),
                    GroupsAs::Groups => (0, effective_groups),
                    GroupsAs::Layers => (0, first_group.clone().into_iter().collect()),
                    GroupsAs::ObjectNames => {
                        (object_section, first_group.clone().into_iter().collect())
                    }
                };
                let key = BucketKey {
                    section_id,
                    bucket_groups: bucket_groups.clone(),
                    material_name: cur_material.clone(),
                };
                let found = if let Some(&existing) = bucket_index.get(&key) {
                    existing
                } else {
                    if buckets.len() >= MAX_MESH_BUCKETS {
                        return Err(ObjImportError::LimitExceeded {
                            kind: "mesh_buckets",
                            limit: MAX_MESH_BUCKETS,
                        });
                    }
                    let (object_name, layer_name, group_name, group_names) = match options.groups_as
                    {
                        GroupsAs::Nothing => (None, None, None, Vec::new()),
                        GroupsAs::Groups => (first_group.clone(), None, first_group, bucket_groups),
                        GroupsAs::Layers => (first_group.clone(), first_group, None, Vec::new()),
                        GroupsAs::ObjectNames => (first_group, None, None, Vec::new()),
                    };
                    for text_len in object_name
                        .iter()
                        .chain(layer_name.iter())
                        .chain(group_name.iter())
                        .chain(group_names.iter())
                        .chain(cur_material.iter())
                        .map(|s| s.len())
                    {
                        retained_bucket_text_bytes = retained_bucket_text_bytes
                            .checked_add(text_len)
                            .filter(|&n| n <= MAX_OUTPUT_TEXT_BYTES)
                            .ok_or(ObjImportError::LimitExceeded {
                                kind: "output_text_bytes",
                                limit: MAX_OUTPUT_TEXT_BYTES,
                            })?;
                    }
                    let idx = buckets.len();
                    buckets.push(MeshBucketBuilder {
                        object_name,
                        layer_name,
                        group_name,
                        group_names,
                        material_name: cur_material.clone(),
                        faces: Vec::new(),
                    });
                    bucket_index.insert(key, idx);
                    idx
                };
                active_bucket = Some(found);
                found
            };
            if let Some(bucket) = buckets.get_mut(idx) {
                bucket.faces.push(corners);
            }
        } else if cmd_bytes.eq_ignore_ascii_case(b"o") {
            let name = join_iter_tokens(iter, line_no)?;
            cur_object = (!name.is_empty()).then_some(name);
            object_section = object_section.saturating_add(1);
            active_bucket = None;
        } else if cmd_bytes.eq_ignore_ascii_case(b"g") {
            cur_groups.clear();
            let mut seen_in_line: HashSet<String> = HashSet::new();
            for tok in iter {
                let g = decode_text(tok);
                check_name_len(line_no, &g)?;
                if !g.is_empty() && g != "default" && seen_in_line.insert(g.clone()) {
                    cur_groups.push(g);
                }
            }
            active_bucket = None;
        } else if cmd_bytes.eq_ignore_ascii_case(b"mtllib") {
            for lib_tok in iter {
                let name = decode_text(lib_tok);
                check_name_len(line_no, &name)?;
                if !name.is_empty() && mtllib_seen.insert(name.clone()) {
                    if mtllibs.len() >= MAX_MATERIALS {
                        return Err(ObjImportError::LimitExceeded {
                            kind: "mtllibs",
                            limit: MAX_MATERIALS,
                        });
                    }
                    mtllibs.push(name);
                }
            }
        } else if cmd_bytes.eq_ignore_ascii_case(b"usemtl") {
            let name = join_iter_tokens(iter, line_no)?;
            cur_material = (!name.is_empty()).then_some(name);
            active_bucket = None;
        }
        Ok(())
    })?;

    let mut materials: BTreeMap<String, MtlMaterial> = BTreeMap::new();
    let mut textures_ignored = 0usize;
    let mut parsed_lib_indices: HashSet<usize> = HashSet::new();
    for lib_name in &mtllibs {
        if let Some((lib_idx, bytes)) = resolve_mtl_library(lib_name, mtl_libraries) {
            if !parsed_lib_indices.insert(lib_idx) {
                continue;
            }
            let (parsed, ignored_count) = parse_mtl(bytes, options.ignore_textures)?;
            textures_ignored = textures_ignored.saturating_add(ignored_count);
            for (k, v) in parsed {
                if !materials.contains_key(&k) && materials.len() >= MAX_MATERIALS {
                    return Err(ObjImportError::LimitExceeded {
                        kind: "materials",
                        limit: MAX_MATERIALS,
                    });
                }
                materials.entry(k).or_insert(v);
            }
        }
    }

    let mut layers: Vec<String> = Vec::new();
    let mut layer_seen: HashSet<String> = HashSet::new();
    let mut groups: Vec<String> = Vec::new();
    let mut group_seen: HashSet<String> = HashSet::new();
    let mut meshes: Vec<ImportedObjMesh> = Vec::with_capacity(buckets.len());
    let mut total_output_text_bytes: usize = 0;

    let mut account_text = |s: &Option<String>| -> Result<(), ObjImportError> {
        if let Some(val) = s {
            total_output_text_bytes = total_output_text_bytes.checked_add(val.len()).ok_or(
                ObjImportError::LimitExceeded {
                    kind: "output_text_bytes",
                    limit: MAX_OUTPUT_TEXT_BYTES,
                },
            )?;
            if total_output_text_bytes > MAX_OUTPUT_TEXT_BYTES {
                return Err(ObjImportError::LimitExceeded {
                    kind: "output_text_bytes",
                    limit: MAX_OUTPUT_TEXT_BYTES,
                });
            }
        }
        Ok(())
    };

    for bucket in buckets {
        if let Some(ref layer) = bucket.layer_name {
            if layer_seen.insert(layer.clone()) {
                layers.push(layer.clone());
            }
        }
        for group in &bucket.group_names {
            if group_seen.insert(group.clone()) {
                groups.push(group.clone());
            }
        }

        // Remap referenced global vertices/texcoords/normals in ascending global index
        // order so vertex ordering from the source file is preserved deterministically.
        let mut used_v: BTreeMap<usize, usize> = BTreeMap::new();
        let mut used_vt: BTreeMap<usize, usize> = BTreeMap::new();
        let mut used_vn: BTreeMap<usize, usize> = BTreeMap::new();
        for face in &bucket.faces {
            for c in face {
                used_v.entry(c.v).or_insert(0);
                if let Some(vt) = c.vt {
                    used_vt.entry(vt).or_insert(0);
                }
                if let Some(vn) = c.vn {
                    used_vn.entry(vn).or_insert(0);
                }
            }
        }

        let mut local_verts = Vec::with_capacity(used_v.len());
        for (global_idx, slot) in &mut used_v {
            if let Some(&pos) = global_verts.get(*global_idx) {
                *slot = local_verts.len();
                local_verts.push(pos);
            }
        }
        let mut local_texcoords = Vec::with_capacity(used_vt.len());
        for (global_idx, slot) in &mut used_vt {
            if let Some(&uv) = global_texcoords.get(*global_idx) {
                *slot = local_texcoords.len();
                local_texcoords.push(uv);
            }
        }
        let mut local_normals = Vec::with_capacity(used_vn.len());
        for (global_idx, slot) in &mut used_vn {
            if let Some(&n) = global_normals.get(*global_idx) {
                *slot = local_normals.len();
                local_normals.push(n);
            }
        }

        let mut local_faces = Vec::with_capacity(bucket.faces.len());
        let mut local_corners = Vec::with_capacity(bucket.faces.len());
        let mut triangles = Vec::new();
        for face in &bucket.faces {
            let mut mapped_verts = Vec::with_capacity(face.len());
            let mut mapped_corners = Vec::with_capacity(face.len());
            for c in face {
                if let Some(&lv) = used_v.get(&c.v) {
                    let lvt = c.vt.and_then(|idx| used_vt.get(&idx).copied());
                    let lvn = c.vn.and_then(|idx| used_vn.get(&idx).copied());
                    mapped_verts.push(lv);
                    mapped_corners.push(FaceCornerIndex {
                        vertex: lv,
                        texcoord: lvt,
                        normal: lvn,
                    });
                }
            }
            if mapped_verts.len() >= 3 {
                triangulate_polygon(&mapped_verts, &local_verts, &mut triangles);
                local_faces.push(mapped_verts);
                local_corners.push(mapped_corners);
            }
        }

        let mat = bucket
            .material_name
            .as_deref()
            .and_then(|name| materials.get(name));
        let (diffuse_rgb, color_rgb, alpha, diffuse_texture) = match mat {
            Some(m) => {
                let (drgb, crgb) = if options.color_from_material {
                    match m.diffuse_rgb {
                        Some(rgb) => (Some(rgb), Some(rgb_to_u8(rgb))),
                        None => (None, None),
                    }
                } else {
                    (None, None)
                };
                let tex = if options.ignore_textures {
                    None
                } else {
                    m.diffuse_texture.clone()
                };
                (drgb, crgb, m.alpha, tex)
            }
            None => (None, None, 1.0, None),
        };

        account_text(&bucket.object_name)?;
        account_text(&bucket.layer_name)?;
        account_text(&bucket.group_name)?;
        account_text(&bucket.material_name)?;
        for g in &bucket.group_names {
            account_text(&Some(g.clone()))?;
        }
        account_text(&diffuse_texture)?;

        meshes.push(ImportedObjMesh {
            geometry_kind: ImportedGeometryKind::Mesh,
            object_name: bucket.object_name,
            layer_name: bucket.layer_name,
            group_name: bucket.group_name,
            group_names: bucket.group_names,
            material_name: bucket.material_name,
            diffuse_rgb,
            color_rgb,
            alpha,
            diffuse_texture,
            vertices: local_verts,
            texcoords: local_texcoords,
            normals: local_normals,
            faces: local_faces,
            face_corners: local_corners,
            triangles,
        });
    }

    Ok(ImportedObjDocument {
        meshes,
        layers,
        groups,
        mtllibs,
        materials,
        textures_ignored,
    })
}

fn parse_obj_coord(
    tok: &[u8],
    line: usize,
    axis: &str,
    _unused: bool,
) -> Result<f64, ObjImportError> {
    match parse_coord_f64(tok) {
        Ok(v) => Ok(v),
        Err(FloatParseError::NonFinite) => Err(ObjImportError::NonFiniteCoordinate {
            line,
            detail: format!("non-finite {axis} coordinate '{}'", bounded_excerpt(tok)),
        }),
        Err(FloatParseError::Malformed) => Err(ObjImportError::InvalidVertex {
            line,
            detail: format!("invalid {axis} coordinate '{}'", bounded_excerpt(tok)),
        }),
    }
}

fn parse_obj_tex_or_norm(
    tok: &[u8],
    line: usize,
    axis: &str,
    is_tex: bool,
) -> Result<f64, ObjImportError> {
    match parse_coord_f64(tok) {
        Ok(v) => Ok(v),
        Err(FloatParseError::NonFinite) => Err(ObjImportError::NonFiniteCoordinate {
            line,
            detail: format!("non-finite {axis} coordinate '{}'", bounded_excerpt(tok)),
        }),
        _ => {
            if is_tex {
                Err(ObjImportError::InvalidTexCoord {
                    line,
                    detail: format!("invalid {axis} coordinate '{}'", bounded_excerpt(tok)),
                })
            } else {
                Err(ObjImportError::InvalidNormal {
                    line,
                    detail: format!("invalid {axis} component '{}'", bounded_excerpt(tok)),
                })
            }
        }
    }
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn triangulate_polygon(poly: &[usize], verts: &[[f64; 3]], out: &mut Vec<[usize; 3]>) {
    match poly {
        [a, b, c] => out.push([*a, *b, *c]),
        [ia, ib, ic, id] => {
            if let (Some(&a), Some(&b), Some(&c), Some(&d)) = (
                verts.get(*ia),
                verts.get(*ib),
                verts.get(*ic),
                verts.get(*id),
            ) {
                // Normalize coordinates relative to `a` by max edge extent so tiny/huge
                // coordinates never underflow or overflow the orientation dot products.
                let da = [0.0, 0.0, 0.0];
                let db = sub3(b, a);
                let dc = sub3(c, a);
                let dd = sub3(d, a);
                let scale = [db, dc, dd]
                    .into_iter()
                    .flatten()
                    .fold(0.0_f64, |acc, v| acc.max(v.abs()));
                if scale > 0.0 && scale.is_finite() {
                    let inv = 1.0 / scale;
                    let sa = da;
                    let sb = [db[0] * inv, db[1] * inv, db[2] * inv];
                    let sc = [dc[0] * inv, dc[1] * inv, dc[2] * inv];
                    let sd = [dd[0] * inv, dd[1] * inv, dd[2] * inv];
                    let pts = [sa, sb, sc, sd];
                    let mut normal = [0.0f64; 3];
                    for k in 0..4 {
                        let p0 = pts[k];
                        let p1 = pts[(k + 1) % 4];
                        normal[0] += (p0[1] - p1[1]) * (p0[2] + p1[2]);
                        normal[1] += (p0[2] - p1[2]) * (p0[0] + p1[0]);
                        normal[2] += (p0[0] - p1[0]) * (p0[1] + p1[1]);
                    }
                    let ac_s0 = dot3(cross3(sb, sc), normal);
                    let ac_s1 = dot3(cross3(sc, sd), normal);
                    if ac_s0 >= 0.0 && ac_s1 >= 0.0 {
                        out.push([*ia, *ib, *ic]);
                        out.push([*ia, *ic, *id]);
                        return;
                    }
                    let bd_s0 = dot3(cross3(sub3(sc, sb), sub3(sd, sb)), normal);
                    let bd_s1 = dot3(cross3(sub3(sd, sb), sub3(sa, sb)), normal);
                    if bd_s0 >= 0.0 && bd_s1 >= 0.0 {
                        out.push([*ib, *ic, *id]);
                        out.push([*ib, *id, *ia]);
                        return;
                    }
                }
            }
            out.push([*ia, *ib, *ic]);
            out.push([*ia, *ic, *id]);
        }
        [first, rest @ ..] => {
            for win in rest.windows(2) {
                if let [b, c] = *win {
                    out.push([*first, b, c]);
                }
            }
        }
        _ => {}
    }
}
