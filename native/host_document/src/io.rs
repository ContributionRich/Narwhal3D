// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Import/Export: STEP of exact OCCT masters (geometry_core), binary STL of mesh
//! objects, and reading another .3dm/.narwhal for Insert.
use crate::display::DisplayGeometry;
use crate::{
    occt, Document, Error, Id, Master, Object, Result, ANALYTIC_MASTER, REPRESENTATION_KEY,
};
use std::path::{Path, PathBuf};

/// The app's mesh-derived representation tag (narwhal3d/kernel MESH_DERIVED).
pub const MESH_DERIVED: &str = "mesh-derived";
/// export_commands.DEFAULT_MESH_ANGLE_DEG: the export mesh's default angle.
pub const DEFAULT_MESH_ANGLE_DEG: f64 = 15.0;
/// bridge.PROXY_WELD_TOL: the export mesh is welded as the app welds it.
const EXPORT_WELD_TOL: f64 = 1e-7;

/// openNURBS classes with an exact brep form (faces on their own surfaces).
pub(crate) const EXACT_CLASSES: [&str; 6] = [
    "ON_Brep",
    "ON_Extrusion",
    "ON_NurbsSurface",
    "ON_PlaneSurface",
    "ON_RevSurface",
    "ON_SumSurface",
];

/// openNURBS curve and point classes STEP export writes as exact edges/wires and vertices.
pub(crate) const CURVE_CLASSES: [&str; 7] = [
    "ON_NurbsCurve",
    "ON_LineCurve",
    "ON_ArcCurve",
    "ON_PolylineCurve",
    "ON_PolyCurve",
    "ON_Point",
    "ON_PointCloud",
];

/// openNURBS unit system -> the OCCT STEP unit name (occt_backend.STEP_UNITS); refused for
/// units STEP cannot declare.
/// The OCCT STEP read [`crate::Transaction::import_step_with`] delegates: (path, STEP
/// unit) -> the file's top-level items as exact BinTools pieces.
pub type StepReader<'a> =
    &'a mut dyn FnMut(&Path, &str) -> std::result::Result<Vec<Vec<u8>>, String>;

/// The in-process OCCT STEP read: `path`'s top-level items, numbers in `unit`
/// ([`step_unit`]), each as exact BinTools bytes. A host should run this in a supervised
/// worker (a reader fault on a damaged file ends that process, not the caller).
pub fn read_step_pieces(path: &Path, unit: &str) -> Result<Vec<Vec<u8>>> {
    occt::step_import(path, unit)
}

pub fn step_unit(units: u32) -> Result<&'static str> {
    Ok(match units {
        1 => "UM",
        2 => "MM",
        3 => "CM",
        4 => "M",
        5 => "KM",
        6 => "UIN",
        7 => "MIL",
        8 => "INCH",
        9 => "FT",
        10 => "MI",
        u => {
            return Err(Error::new(format!(
                "refused: STEP cannot declare unit system {u}"
            )))
        }
    })
}

pub(crate) fn label(o: &Object) -> String {
    if o.attributes.name.is_empty() {
        o.id.to_uuid_string()
    } else {
        format!("\"{}\"", o.attributes.name)
    }
}

impl Document {
    /// Write the objects as one STEP file in the document's units, exactly. An object with an
    /// OCCT master writes the master. Plain openNURBS breps, extrusions and surfaces go through
    /// the exact conversion path: each face's own NURBS/revolution surface and trims are built
    /// in OCCT unchanged (an inexact NURBS form is refused), sharing the brep's own exact 3-D
    /// edge curves (OURS: only pcurves may be refitted, same-parameter within the document's tolerance; closed -> solid). Refused by name, writing nothing: a mesh-derived (faceted)
    /// object, a mesh, an object whose exact master is missing, and anything else (annotations,
    /// hatches, instances: not implemented yet). Curves export as a wire of one edge on their
    /// exact NURBS form, points as vertices. Nothing is ever faceted for STEP.
    pub fn export_step(&self, ids: &[Id], path: &Path) -> Result<()> {
        if ids.is_empty() {
            return Err(Error::new("refused: nothing to export"));
        }
        let unit = step_unit(self.units().0)?;
        let mut shapes: Vec<std::borrow::Cow<'_, [u8]>> = Vec::new();
        for id in ids {
            let o = self
                .object(*id)
                .ok_or_else(|| Error::new("no such object"))?;
            let tag = o.geometry.user_string(REPRESENTATION_KEY);
            if tag == Some(MESH_DERIVED) {
                return Err(Error::new(format!(
                    "refused: {} is mesh-derived (faceted); STEP export carries exact geometry only", label(o))));
            }
            if let Some(m) = o.master.as_ref() {
                shapes.push(std::borrow::Cow::Borrowed(m.bintools.as_ref()));
                continue;
            }
            if tag == Some(ANALYTIC_MASTER) {
                return Err(Error::new(format!(
                    "refused: {} names an exact OCCT master that is missing; its stand-in is not exported", label(o))));
            }
            match o.geometry.class.as_str() {
                "ON_Mesh" => {
                    return Err(Error::new(format!(
                        "refused: {} is a mesh; STEP export carries exact geometry only",
                        label(o)
                    )))
                }
                c if EXACT_CLASSES.contains(&c) => {
                    let exact = self.exact_shape(*id).map_err(|e| {
                        Error::new(format!(
                            "refused: {} has no exact STEP form: {}",
                            label(o),
                            e.message()
                        ))
                    })?;
                    shapes.push(std::borrow::Cow::Owned(exact));
                }
                c if CURVE_CLASSES.contains(&c) => {
                    let exact = crate::ffi::nhc(&self.geometry_archive(*id)?)
                        .and_then(|nhc| occt::exact_shape_from_nhc(&nhc))
                        .map_err(|e| {
                            Error::new(format!(
                                "refused: {} has no exact STEP form: {}",
                                label(o),
                                e.message()
                            ))
                        })?;
                    shapes.push(std::borrow::Cow::Owned(exact));
                }
                class => {
                    return Err(Error::new(format!(
                        "refused: STEP export of {} (a {class}) is not implemented yet",
                        label(o)
                    )))
                }
            }
        }
        let refs: Vec<&[u8]> = shapes.iter().map(|s| s.as_ref()).collect();
        let bytes = occt::step_export(&refs, unit)?;
        std::fs::write(path, bytes)
            .map_err(|e| Error::new(format!("cannot write {}: {e}", path.display())))
    }

    /// Export .3dm, as the app's `_export_3dm`: a NEW file holding the model unit system,
    /// every layer in order (so each object's layer still resolves) and the selected
    /// objects with their attributes, each carrying its exact bytes (`embed_recipe`), never
    /// a reference into this document. Written beside `path` and renamed into place.
    pub fn export_3dm(&self, ids: &[Id], path: &Path) -> Result<String> {
        if ids.is_empty() {
            return Err(Error::new("nothing to export"));
        }
        let mut out = Document::new()?;
        out.units = self.units;
        out.layers = self.layers.clone();
        out.ref_bytes = self.ref_bytes.clone();
        // Today's writers: open-time app names go out as the file's own, and an adopted
        // object is written as the file had it (no master snapshot).
        out.app_names = self.app_names.clone();
        out.adopted = self.adopted.clone();
        for id in ids {
            let o = self
                .object(*id)
                .ok_or_else(|| Error::new("no such object"))?;
            // The new file has no source to copy from: geometry and attributes as bytes.
            let mut copy = o.clone();
            copy.attributes.base = crate::Payload::Archive(self.attributes_archive(*id)?);
            copy.geometry.payload = crate::Payload::Archive(self.geometry_archive(*id)?);
            out.order.push(*id);
            out.objects.insert(*id, copy);
        }
        let (overrides, _) = out.save_overrides(false)?;
        out.write_3dm(path, &overrides).map_err(|e| {
            let e = e.message();
            Error::new(format!("could not export {}: {e}", path.display()))
        })?;
        Ok(format!(
            "Exported {} object(s) to {}",
            ids.len(),
            path.display()
        ))
    }

    /// A plain openNURBS brep, extrusion or surface as an exact OCCT master: the faces' own
    /// surfaces and the brep's own 3-D edge curves, shared; closed -> an outward solid.
    /// Refused by name when any part has no exact form (never approximated).
    pub fn exact_master(&self, id: Id) -> Result<Master> {
        let (nhf, tol) = self.exact_master_input(id)?;
        Master::measure(occt::exact_shape_from_nhf2(&nhf, tol)?.into())
    }
    /// The openNURBS topology and tolerance [`Document::exact_master`] converts (no OCCT
    /// work), refused by name when the object has no exact brep form.
    pub(crate) fn exact_master_input(&self, id: Id) -> Result<(Vec<u8>, f64)> {
        let o = self
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?;
        if !EXACT_CLASSES.contains(&o.geometry.class.as_str()) {
            return Err(Error::new(format!(
                "refused: {} (a {}) has no exact brep form",
                label(o),
                o.geometry.class
            )));
        }
        Ok((
            crate::ffi::nhf_topology(&self.geometry_archive(id)?)?,
            self.units().1,
        ))
    }
    pub(crate) fn exact_shape(&self, id: Id) -> Result<Vec<u8>> {
        let nhf = crate::ffi::nhf_topology(&self.geometry_archive(id)?)?;
        occt::exact_shape_from_nhf2(&nhf, self.units().1)
    }

    /// A STEP file's items as exact masters (numbers in the document's units), each with its
    /// document form (exact openNURBS form when it builds, else the app's proxy), on `layer`.
    pub(crate) fn objects_from_step(&self, path: &Path, layer: Id) -> Result<Vec<Object>> {
        self.objects_from_step_with(path, layer, &mut |p, u| {
            read_step_pieces(p, u).map_err(|e| e.message().to_string())
        })
    }

    /// [`Document::objects_from_step`] with the OCCT read done by `reader` (path, STEP
    /// unit -> exact BinTools pieces): the host runs it in a supervised worker process so a
    /// reader fault on a damaged file is a refusal by name, never a crash of the app.
    pub(crate) fn objects_from_step_with(
        &self,
        path: &Path,
        layer: Id,
        reader: StepReader<'_>,
    ) -> Result<Vec<Object>> {
        let unit = step_unit(self.units().0)?;
        let shapes = reader(path, unit).map_err(Error::new)?;
        shapes
            .into_iter()
            .map(|s| self.object_from_master(Master::measure(s.into())?, layer, None))
            .collect()
    }

    /// Export `ids` as STL (binary) or OBJ by `path`'s extension, as the app's
    /// `export_commands._export_stl` / `_export_obj` do: a mesh object as itself; a brep or
    /// extrusion meshed from its EXACT shape (its master, else its exact brep) by OCCT at
    /// `tolerance` (model units; default the document's absolute tolerance) and `angle_deg`
    /// (default 15), welded at 1e-7; anything else is skipped by name. A brep with no exact
    /// shape refuses the whole export, nothing written. Returns the app's message.
    pub fn export_mesh_file(
        &self,
        ids: &[Id],
        path: &Path,
        tolerance: Option<f64>,
        angle_deg: Option<f64>,
    ) -> Result<String> {
        let kind = mesh_format(path)
            .ok_or_else(|| Error::new("refused: mesh export writes .stl or .obj"))?;
        let tolerance = tolerance.unwrap_or(self.units().1);
        let angle = angle_deg.unwrap_or(DEFAULT_MESH_ANGLE_DEG);
        if tolerance.is_nan() || tolerance <= 0.0 {
            return Err(Error::new(
                "the export mesh tolerance must be greater than zero",
            ));
        }
        if ids.is_empty() {
            return Err(Error::new("nothing to export"));
        }
        let mut meshes: Vec<NamedMesh> = Vec::new();
        let (mut refused, mut skipped) = (Vec::new(), Vec::new());
        for id in ids {
            let o = self
                .object(*id)
                .ok_or_else(|| Error::new("no such object"))?;
            let name = if o.attributes.name.is_empty() {
                "object".to_string()
            } else {
                o.attributes.name.clone()
            };
            match o.geometry.class.as_str() {
                "ON_Mesh" => {
                    let DisplayGeometry::Mesh {
                        vertices,
                        triangles,
                    } = self.display(*id)?
                    else {
                        return Err(Error::new("the mesh did not decode as a mesh"));
                    };
                    meshes.push((name, vertices, triangles));
                }
                "ON_Brep" | "ON_Extrusion" => {
                    // Same as the app's `bridge._occt_operand`: the exact master only. A
                    // plain openNURBS brep with no master is refused, not meshed from its brep.
                    let Some(m) = &o.master else {
                        refused.push(name);
                        continue;
                    };
                    let shape = m.bintools.to_vec();
                    let (verts, tris) = occt::export_mesh(&shape, tolerance, angle.to_radians())?;
                    let welded = narwhal_pure_core::weld::weld_mesh(&verts, &tris, EXPORT_WELD_TOL)
                        .ok_or_else(|| Error::new("the export mesh could not be welded"))?;
                    let vertices = welded.verts.chunks_exact(3).map(|c| [c[0], c[1], c[2]]);
                    let triangles = welded.tris.chunks_exact(3).map(|t| [t[0], t[1], t[2]]);
                    meshes.push((name, vertices.collect(), triangles.collect()));
                }
                _ => skipped.push(name),
            }
        }
        if !refused.is_empty() {
            return Err(Error::new(format!(
                "mesh export REFUSED, nothing written: no exact shape behind {}",
                refused.join(", ")
            )));
        }
        if meshes.is_empty() {
            return Err(Error::new(
                "nothing to export -- STL and OBJ hold meshes, and no solid, surface or mesh was selected",
            ));
        }
        let triangle_count: usize = meshes.iter().map(|m| m.2.len()).sum();
        let bytes = if kind == "STL" {
            let mut coords = Vec::with_capacity(9 * triangle_count);
            for (_, v, t) in &meshes {
                for tri in t {
                    for &i in tri {
                        coords.extend_from_slice(&v[i as usize]);
                    }
                }
            }
            narwhal_pure_core::stl::encode_owned_stl(&coords, b"Narwhal 3D", true)
                .map_err(|c| Error::new(format!("the STL encoder refused the meshes ({c})")))?
        } else {
            let names = meshes
                .iter()
                .map(|(n, _, _)| latin1(n))
                .collect::<Result<Vec<_>>>()?;
            let faces: Vec<Vec<Vec<u32>>> = meshes
                .iter()
                .map(|(_, _, t)| t.iter().map(|f| f.to_vec()).collect())
                .collect();
            let refs: Vec<narwhal_pure_core::obj::ObjMeshRef<'_>> = meshes
                .iter()
                .zip(&names)
                .zip(&faces)
                .map(|(((_, v, _), n), f)| narwhal_pure_core::obj::ObjMeshRef {
                    name: n,
                    vertices: v,
                    faces: f,
                })
                .collect();
            narwhal_pure_core::obj::encode_obj_meshes(&refs).map_err(|_| {
                Error::new(
                    "OBJ invalid mesh: nonfinite vertex, invalid face arity or out-of-range index",
                )
            })?
        };
        write_replacing(path, &bytes)?;
        let mut message = format!(
            "Exported {} object(s) to {} ({kind}, {triangle_count} triangles, mesh tolerance {} {}, angle {} deg; the model keeps its exact geometry)",
            meshes.len(),
            path.display(),
            format_g(tolerance),
            unit_name(self.units().0).to_lowercase(),
            format_g(angle)
        );
        if !skipped.is_empty() {
            message += &format!(
                ". NOT written ({kind} holds meshes only): {}",
                skipped.join(", ")
            );
        }
        Ok(message)
    }

    /// The app's STL/OBJ Import (`import_commands._read_stl` / `_read_obj`): MESH objects
    /// on `layer` (STL: one welded mesh; OBJ: one per mesh with faces, n-gons fanned) and
    /// the app's note. The files carry no units: numbers are taken as model units.
    pub(crate) fn objects_from_mesh_file(
        &self,
        path: &Path,
        layer: Id,
    ) -> Result<(Vec<Object>, &'static str)> {
        let kind = mesh_format(path)
            .ok_or_else(|| Error::new("refused: mesh import reads .stl or .obj"))?;
        let data = std::fs::read(path)
            .map_err(|e| Error::new(format!("cannot read {}: {e}", path.display())))?;
        let mut objects = Vec::new();
        if kind == "STL" {
            let (verts, tris) = narwhal_pure_core::stl::import_stl_mesh(&data)
                .map_err(|c| Error::new(format!("the STL file was refused ({c})")))?;
            if !tris.is_empty() {
                let faces: Vec<Vec<u32>> = tris.iter().map(|t| t.to_vec()).collect();
                objects.push(self.mesh_object(&verts, &faces, layer)?);
            }
            return Ok((
                objects,
                "imported as a MESH object (STL carries no units: taken as model units)",
            ));
        }
        let meshes = narwhal_pure_core::obj::decode_obj_meshes(&data)
            .map_err(|c| Error::new(format!("the OBJ file was refused ({c})")))?;
        for mesh in meshes.iter().filter(|m| !m.faces.is_empty()) {
            objects.push(self.mesh_object(&mesh.vertices, &mesh.faces, layer)?);
        }
        Ok((
            objects,
            "imported as MESH objects (OBJ carries no units: taken as model units)",
        ))
    }

    /// `bridge.mesh_from_triangles`: triangles and quads as they are, an n-gon as a fan.
    fn mesh_object(&self, verts: &[[f64; 3]], faces: &[Vec<u32>], layer: Id) -> Result<Object> {
        let mut quads = Vec::with_capacity(4 * faces.len());
        for f in faces {
            match f.len() {
                3 => quads.extend_from_slice(&[f[0], f[1], f[2], f[2]]),
                4 => quads.extend_from_slice(&[f[0], f[1], f[2], f[3]]),
                n => {
                    for i in 1..n - 1 {
                        quads.extend_from_slice(&[f[0], f[i], f[i + 1], f[i + 1]]);
                    }
                }
            }
        }
        let flat: Vec<f64> = verts.iter().flatten().copied().collect();
        let bytes = crate::ffi::build_mesh(&flat, &quads)?;
        self.new_object(bytes.into(), layer)
    }
}

/// Open another document for Insert (.narwhal by extension, else .3dm).
pub(crate) fn open_any(path: &Path) -> Result<Document> {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("narwhal"))
    {
        Document::open_narwhal(path)
    } else {
        Document::open_3dm(path)
    }
}

/// One exported mesh: its object name, vertices and triangles.
type NamedMesh = (String, Vec<[f64; 3]>, Vec<[u32; 3]>);

/// "STL" / "OBJ" by extension, case-insensitively; None otherwise.
fn mesh_format(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "stl" => Some("STL"),
        "obj" => Some("OBJ"),
        _ => None,
    }
}

/// The name as Latin-1 bytes (obj_writer writes Latin-1); refused when it cannot be.
fn latin1(name: &str) -> Result<Vec<u8>> {
    name.chars()
        .map(|c| u8::try_from(u32::from(c)).ok())
        .collect::<Option<Vec<u8>>>()
        .ok_or_else(|| {
            Error::new(format!(
                "the name {name:?} is not Latin-1 (OBJ is written as Latin-1)"
            ))
        })
}

/// Removes the temporary file of a save that did not get to its end.
struct Unfinished(PathBuf);
impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `write` makes a new file beside `path`, which then takes its place in one step. When
/// anything fails, what was at `path` stays as it is and no other file is left.
pub(crate) fn replacing(path: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let failed = |e: std::io::Error| {
        Error::new(format!(
            "native write failed: {} could not be replaced: {e}",
            path.display()
        ))
    };
    // A link stays a link: the file it leads to is replaced.
    let target = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path).map_err(failed)?,
        _ => path.to_path_buf(),
    };
    let old = std::fs::metadata(&target).ok().filter(|m| m.is_file());
    let old = old.map(|m| m.permissions());
    // Another file could take the place of one that must not be written.
    if old.as_ref().is_some_and(|p| p.readonly()) {
        return Err(Error::new(
            "native write failed: the file cannot be opened for writing: it is read-only",
        ));
    }
    let mut name = target.clone().into_os_string();
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    name.push(format!(".saving-{}-{n}.tmp", std::process::id()));
    let new = Unfinished(name.into());
    write(&new.0)?;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&new.0)
        .map_err(failed)?;
    if let Some(p) = old {
        file.set_permissions(p).map_err(failed)?;
    }
    file.sync_all().map_err(failed)?;
    drop(file);
    std::fs::rename(&new.0, &target).map_err(failed)
}

/// The app writes into `<path>.saving-<pid>.tmp` and renames, so a failed export never
/// leaves a half-written file at `path`.
pub(crate) fn write_replacing(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = std::path::PathBuf::from(format!(
        "{}.saving-{}.tmp",
        path.display(),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            Error::new(format!("could not export {}: {e}", path.display()))
        })
}

/// Python's `format(x, "g")`: 6 significant digits, trailing zeros dropped.
fn format_g(x: f64) -> String {
    if x == 0.0 || !x.is_finite() {
        return format!("{x}");
    }
    let exp = x.abs().log10().floor() as i32;
    if (-4..6).contains(&exp) {
        let decimals = (5 - exp).max(0) as usize;
        let t = format!("{x:.decimals$}");
        if t.contains('.') {
            t.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            t
        }
    } else {
        let t = format!("{x:.5e}");
        let (m, e) = t.split_once('e').unwrap_or((&t, "0"));
        let m = if m.contains('.') {
            m.trim_end_matches('0').trim_end_matches('.')
        } else {
            m
        };
        let e: i32 = e.parse().unwrap_or(0);
        format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
    }
}

/// ON::LengthUnitSystem -> the rhino3dm UnitSystem name the app prints.
pub(crate) fn unit_name(units: u32) -> &'static str {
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
        _ => "Millimeters",
    }
}
