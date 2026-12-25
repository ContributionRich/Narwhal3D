// SPDX-License-Identifier: GPL-3.0-or-later
//! What today's app does to a `.3dm` as it opens it (narwhal3d model.NarwhalModel.open):
//! unnamed or duplicate-named objects get app names (`assign_app_names`), written back as
//! the file's own by every writer (`file_names_written`, codec::save_plan), and plain breps and extrusions with no
//! master and no recipe are adopted as exact OCCT masters built from their own faces
//! (`bridge.adopt_brep`). The document object stays exactly as the file had it.
use crate::{ffi, Document, Id, Result, DOCUMENT_FORM_KEY, REPRESENTATION_KEY};

/// kernel.TESSELLATION_FACE_THRESHOLD / TESSELLATION_PLANAR_FRACTION.
const TESSELLATION_FACES: u64 = 24;
const TESSELLATION_PLANAR: f64 = 0.8;

/// Little-endian reader over `nhd_brep_data_raw`'s bytes.
struct Raw<'a>(&'a [u8]);
impl Raw<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        if self.0.len() < n {
            return Err(crate::Error::new("brep data: truncated"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize)
    }
    fn i32(&mut self) -> Result<i64> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()) as i64)
    }
    fn f64s(&mut self, n: usize) -> Result<Vec<f64>> {
        Ok(self
            .take(
                n.checked_mul(8)
                    .ok_or_else(|| crate::Error::new("brep data: too large"))?,
            )?
            .chunks_exact(8)
            .map(|c| f64::from_le_bytes(c.try_into().unwrap()))
            .collect())
    }
}

fn admission(e: impl std::fmt::Debug) -> crate::Error {
    crate::Error::new(format!("exact admission rejected: {e:?}"))
}

/// What `bridge._adoption_candidate` measures on a brep before converting it.
struct Shape {
    faces: usize,
    /// kernel.facet_like_summary: planar or bilinear faces.
    facet_like: usize,
    /// bridge._faces_are_mesh_facets: every face one loop of at most 4 trims.
    mesh_facets: bool,
}
impl Shape {
    /// kernel.looks_tessellated(brep) and bridge._faces_are_mesh_facets(brep).
    fn tessellated(&self) -> bool {
        self.faces >= TESSELLATION_FACES as usize
            && self.facet_like as f64 / self.faces as f64 >= TESSELLATION_PLANAR
            && self.mesh_facets
    }
}

/// `bridge.brep_data`: a brep's (or extrusion's BrepForm) own edges and faces, each
/// through pure_core exact admission, as the JSON `shape_from_brep_data` reads.
fn brep_data_json(geometry: &[u8]) -> Result<(Vec<u8>, Shape)> {
    use narwhal_pure_core::preview_compute_exact_admission::{
        prepare_curve_payload, prepare_face_payload,
    };
    use serde_json::{json, Value};
    let raw = ffi::brep_data_raw(geometry)?;
    let mut r = Raw(&raw);
    let ne = r.u32()?;
    let mut edges = Vec::with_capacity(ne);
    for _ in 0..ne {
        let degree = r.u32()? as u32;
        let rational = r.u8()? != 0;
        let periodic = r.u8()? != 0;
        let n = r.u32()?;
        let mut controls = r.f64s(n * 4)?;
        if !rational {
            controls.chunks_exact_mut(4).for_each(|c| c[3] = 1.0);
        }
        let nk = r.u32()?;
        let knots = r.f64s(nk)?;
        let p = prepare_curve_payload(degree, rational, periodic, &controls, &knots)
            .map_err(admission)?;
        let poles: Vec<Value> = p.poles.chunks_exact(3).map(|c| json!(c)).collect();
        edges.push(json!({"ctype": "nurbs", "degree": p.degree, "poles": poles,
            "weights": p.weights, "knots": p.knots, "periodic": p.periodic}));
    }
    let nf = r.u32()?;
    let mut faces = Vec::with_capacity(nf);
    let mut shape = Shape {
        faces: nf,
        facet_like: 0,
        mesh_facets: true,
    };
    for _ in 0..nf {
        let (du, dv, cu, cv) = (r.u32()? as u32, r.u32()? as u32, r.u32()?, r.u32()?);
        let rational = r.u8()? != 0;
        let reversed = r.u8()? != 0;
        let (planar, bilinear) = (r.u8()? != 0, r.u8()? != 0);
        shape.facet_like += usize::from(planar || bilinear);
        let mut controls = r.f64s(cu * cv * 4)?;
        if !rational {
            controls.chunks_exact_mut(4).for_each(|c| c[3] = 1.0);
        }
        let n = r.u32()?;
        let ku = r.f64s(n)?;
        let n = r.u32()?;
        let kv = r.f64s(n)?;
        let (mut outer, mut counts, mut eis, mut revs) = (vec![], vec![], vec![], vec![]);
        for _ in 0..r.u32()? {
            outer.push(r.u8()?);
            let t = r.u32()?;
            counts.push(t);
            for _ in 0..t {
                eis.push(r.i32()?);
                revs.push(r.u8()?);
            }
        }
        if counts.len() != 1 || counts[0] > 4 {
            shape.mesh_facets = false;
        }
        let p = prepare_face_payload(
            du, dv, cu, cv, rational, reversed, ne, &controls, &ku, &kv, &outer, &counts, &eis,
            &revs,
        )
        .map_err(admission)?;
        let poles: Vec<Value> = (0..cu)
            .map(|i| {
                json!((0..cv)
                    .map(|j| json!(&p.poles[(i * cv + j) * 3..(i * cv + j) * 3 + 3]))
                    .collect::<Vec<_>>())
            })
            .collect();
        let weights: Vec<Value> = (0..cu)
            .map(|i| json!(&p.weights[i * cv..(i + 1) * cv]))
            .collect();
        let loops: Vec<Value> = (0..p.loop_outer.len())
            .map(|li| {
                let trims: Vec<Value> = (p.loop_offsets[li]..p.loop_offsets[li + 1])
                    .map(|t| json!([p.trim_edge_indices[t], p.trim_reversed[t] != 0]))
                    .collect();
                json!({"outer": p.loop_outer[li] != 0, "trims": trims})
            })
            .collect();
        faces.push(
            json!({"surface": {"degree_u": p.degree_u, "degree_v": p.degree_v,
            "poles": poles, "weights": weights, "knots_u": p.knots_u, "knots_v": p.knots_v},
            "reversed": p.face_reversed, "loops": loops}),
        );
    }
    if !r.0.is_empty() {
        return Err(crate::Error::new("brep data: trailing bytes"));
    }
    let json = serde_json::to_vec(&json!({"edges": edges, "faces": faces}))
        .map_err(|e| crate::Error::new(format!("brep data: {e}")))?;
    Ok((json, shape))
}

/// model.NarwhalModel._BASE_BY_TYPE, keyed by openNURBS class.
fn base_by_class(class: &str) -> Option<&'static str> {
    Some(match class {
        "ON_LineCurve" => "Line",
        "ON_PolylineCurve" => "Polyline",
        "ON_ArcCurve" => "Arc",
        "ON_NurbsCurve" | "ON_PolyCurve" => "Curve",
        "ON_Extrusion" => "Extrusion",
        "ON_Mesh" => "Mesh",
        "ON_Point" => "Point",
        "ON_PointCloud" => "PointCloud",
        "ON_TextDot" => "TextDot",
        "ON_Text" => "Text",
        "ON_SubD" => "SubD",
        _ => return None,
    })
}

/// rhino3dm's Python class name for an openNURBS class (the fallback base name).
fn python_class(class: &str) -> String {
    match class {
        "ON_InstanceRef" => "InstanceReference".into(),
        c => c.strip_prefix("ON_").unwrap_or(c).to_string(),
    }
}

/// Split "Box12" into ("box", 12), as `re.match(r"^(.*?)(\\d+)$", n.lower())`.
fn numbered(lower: &str) -> Option<(&str, u64)> {
    let digits = lower.len() - lower.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    let (base, n) = lower.split_at(lower.len() - digits);
    n.parse().ok().map(|n| (base, n))
}

impl Document {
    /// model.NarwhalModel.assign_app_names: every object gets a UNIQUE name. Unnamed
    /// objects get `<Base><n>` past every number the file already uses for that base;
    /// a repeated name gets " (2)", " (3)". Returns how many were (re)named. The file's
    /// own names are written back on save ([`Document::with_file_names`]).
    pub fn assign_app_names(&mut self) -> usize {
        let mut used = std::collections::HashSet::new();
        let mut counters: std::collections::HashMap<String, u64> = Default::default();
        for id in &self.order {
            let n = self.objects[id].attributes.name.to_lowercase();
            if !n.is_empty() {
                if let Some((base, k)) = numbered(&n) {
                    let c = counters.entry(base.to_string()).or_insert(0);
                    *c = (*c).max(k);
                }
                used.insert(n);
            }
        }
        let mut taken = std::collections::HashSet::new();
        let mut renamed = 0;
        for id in self.order.clone() {
            let o = &self.objects[&id];
            let name = o.attributes.name.clone();
            let new = if name.is_empty() {
                let class = o.geometry.class.as_str();
                let base = if class == "ON_Brep" {
                    let faces = self.what(id).map(|w| w.facts.faces).unwrap_or(0);
                    if faces == 1 { "Surface" } else { "Polysurface" }.to_string()
                } else {
                    base_by_class(class)
                        .map(str::to_string)
                        .unwrap_or_else(|| python_class(class))
                };
                let base = if base.is_empty() {
                    "Object".into()
                } else {
                    base
                };
                let k = counters.entry(base.to_lowercase()).or_insert(0);
                let cand = loop {
                    *k += 1;
                    let cand = format!("{base}{k}");
                    let low = cand.to_lowercase();
                    if !used.contains(&low) && !taken.contains(&low) {
                        break cand;
                    }
                };
                Some(cand)
            } else if taken.contains(&name.to_lowercase()) {
                let mut k = 1;
                Some(loop {
                    k += 1;
                    let cand = format!("{name} ({k})");
                    let low = cand.to_lowercase();
                    if !used.contains(&low) && !taken.contains(&low) {
                        break cand;
                    }
                })
            } else {
                None
            };
            let fin = new.clone().unwrap_or_else(|| name.clone());
            taken.insert(fin.to_lowercase());
            if let Some(new) = new {
                self.app_names.insert(id, (name, new.clone()));
                if let Some(o) = self.objects.get_mut(&id) {
                    o.attributes.name = new;
                }
                renamed += 1;
            }
        }
        renamed
    }

    /// The file's own name for object `id` when Open gave it an app name
    /// ([`Document::assign_app_names`]); None when the object kept its file name.
    pub fn file_name_of(&self, id: Id) -> Option<&str> {
        self.app_names.get(&id).map(|(file, _)| file.as_str())
    }

    /// Record `file_name` as object `id`'s own name in the file (model.app_names): while
    /// the object keeps its current name, a save writes `file_name` back. 3DM Import
    /// records the source file's names this way (import_commands._merge_3dm).
    pub fn record_file_name(&mut self, id: Id, file_name: &str) {
        if let Some(o) = self.objects.get(&id) {
            self.app_names
                .insert(id, (file_name.to_owned(), o.attributes.name.clone()));
        }
    }

    /// model.NarwhalModel.file_names_written: the attributes a document writer stores --
    /// a name [`Document::assign_app_names`] generated is the file's own again (blank, or
    /// the shared duplicate) unless the user renamed it since.
    pub(crate) fn file_attributes<'a>(
        &self,
        id: &Id,
        a: &'a crate::Attributes,
    ) -> std::borrow::Cow<'a, crate::Attributes> {
        match self.app_names.get(id) {
            Some((orig, app)) if &a.name == app => {
                let mut c = a.clone();
                c.name = orig.clone();
                std::borrow::Cow::Owned(c)
            }
            _ => std::borrow::Cow::Borrowed(a),
        }
    }

    /// bridge.adopt_brep for every object of an opened file: a brep or extrusion with no
    /// master and no recipe -- not a Picture, not mesh-derived or triangulated, not a
    /// tessellation -- gets an exact OCCT master built from its own faces, and is tagged
    /// ANALYTIC_MASTER. Returns (adopted, why any were declined). A closed brep that does
    /// not convert airtight, or a shape the kernel checker rejects, is declined by name.
    /// A stored master that `restore_masters` could not restore is adopted the same way
    /// when the object has no recipe (bridge.rehydrate_document's fallback).
    pub fn adopt_exact_masters(&mut self) -> (Vec<Id>, Vec<String>) {
        let (mut adopted, mut declined) = (Vec::new(), Vec::new());
        for id in self.order.clone() {
            match self.adopt_one(id) {
                Ok(true) => adopted.push(id),
                Ok(false) => {}
                Err(e) => declined.push(e.message().to_string()),
            }
        }
        (adopted, declined)
    }

    fn adopt_one(&mut self, id: Id) -> Result<bool> {
        let o = &self.objects[&id];
        let g = &o.geometry;
        if !matches!(g.class.as_str(), "ON_Brep" | "ON_Extrusion")
            || o.master.is_some()
            || g.recipe().is_some()
            || g.user_string("Narwhal3D:Picture").is_some()
            || self.picture_image(id).ok().flatten().is_some()
            || g.user_string(REPRESENTATION_KEY) == Some(crate::io::MESH_DERIVED)
            || g.user_string(DOCUMENT_FORM_KEY) == Some("triangulated")
        {
            return Ok(false);
        }
        let solid = self.what(id)?.facts.solid;
        let (json, shape) = brep_data_json(&self.geometry_archive(id)?)?;
        let faces = shape.faces;
        if faces == 0 {
            return Ok(false);
        }
        // bridge._adoption_candidate: looks_tessellated and _faces_are_mesh_facets.
        if shape.tessellated() {
            return Err(crate::Error::new(format!(
                "a {faces}-face brep that measures as a tessellation was left as it is -- \
                 it is not analytic geometry"
            )));
        }
        // bridge._conversion_outcome: shape_from_brep_data(brep_data(brep), sew_tolerance
        // = max(file tolerance, 1e-6), analytic_tolerance = 1e-9).
        let (bintools, checked_airtight) =
            crate::occt::shape_from_brep_data(&json, self.units().1.max(1e-6), 1e-9).map_err(
                |e| {
                    crate::Error::new(format!(
                        "a {faces}-face brep could not be converted: {}",
                        e.message()
                    ))
                },
            )?;
        let master = crate::Master::measure(bintools.into())?;
        let airtight = checked_airtight;
        if solid && !airtight {
            return Err(crate::Error::new(format!(
                "a {faces}-face closed brep did not convert to an airtight solid"
            )));
        }
        // The file's object stays byte-for-byte as read (an unedited save rewrites
        // nothing); only the master is attached, as today's kernel.register_master does
        // in memory. Properties reads the master itself (props::describe).
        self.adopted.insert(id, master.sha256);
        self.objects.get_mut(&id).expect("checked above").master = Some(master);
        Ok(true)
    }
}
