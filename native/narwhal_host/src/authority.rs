// SPDX-License-Identifier: GPL-3.0-or-later
//! The document AUTHORITY: `narwhal_host_document` holds the exact objects that Save
//! writes, and its one Undo history. The host's own decoded [`crate::document::Document`]
//! is the DISPLAY CACHE, keyed by the same object ids. Every edit record is applied to
//! both, so Undo and Redo step both together.
//!
//! What host_document cannot build yet is refused by name, and the edit does not happen
//! (rule 4: never approximate).
//! * New curves and points are stored exactly through its builders.
//! * Boxes are stored as exact `brep_box` breps: the command sets
//!   [`Authority::pending_archive`].
//! * Move of any object, including breps and meshes read from a file, uses
//!   `transformed_object` on the authority's own archive.
//! * New meshes and OCCT solids are refused while a document is authoritative.
//! * The opened file is displayed from host_document's own decoder
//!   ([`hd::Document::display`]), not from a second reader.

use crate::document::{Face, Geometry, NurbsCurve, NurbsSurface, Object, TextMask};
use narwhal_host_document as hd;

mod import_3dm;
use std::path::{Path, PathBuf};

/// Attributes for one NEW object of the next edit (Python `add_geometry`'s name and
/// layer index, and a group it joins).
#[derive(Clone, Debug, Default)]
pub struct NewAttrs {
    pub layer: Option<hd::Id>,
    pub name: Option<String>,
    /// Index into [`Authority::pending_groups`].
    pub group: Option<usize>,
}

pub struct Authority {
    pub doc: hd::Document,
    /// An Untitled document opened from an interchange file: the project name its first
    /// Save proposes (file_commands.OpenCmd: `app.suggested_name = root + EXT`).
    pub suggested: Option<PathBuf>,
    /// A row-major affine transform applied by the next record to the objects it
    /// MODIFIES (Move, Rotate, Scale, Mirror): breps and meshes from a file are
    /// transformed exactly in the authority, not re-encoded.
    pub pending_xform: Option<[f64; 16]>,
    /// [`Self::pending_xform`] per modified object (Distribute: a different move each),
    /// taking precedence over it.
    pub pending_xforms: Vec<([u8; 16], [f64; 16])>,
    /// For the next edit's ADDED objects, in order: the authority object each one copies
    /// and the row-major affine transform applied to it (Copy, arrays, copied
    /// transforms), so a copy keeps the source's exact archive, trims included.
    pub pending_copies: Vec<(hd::Id, [f64; 16])>,
    /// The exact archive for the next NEW object (a Box's `brep_box`).
    pub pending_archive: Option<std::sync::Arc<[u8]>>,
    /// Exact archives for the next NEW objects in order, after `pending_archive` (a
    /// Join's polycurves, which the display's NURBS form cannot rebuild).
    pub pending_archives: std::collections::VecDeque<std::sync::Arc<[u8]>>,
    /// Exact archives for objects the next edit modifies IN PLACE, by id (Dir's flipped
    /// breps: the display cache has no face orientation to encode).
    pub pending_edits: Vec<([u8; 16], std::sync::Arc<[u8]>)>,
    /// For the next edit's NEW objects in order: an explicit layer (`OutputLayer=Input`)
    /// and/or object name (Python's `attrs.Name`), in the same Undo step.
    pub pending_attrs: std::collections::VecDeque<NewAttrs>,
    /// New groups made by the next edit (indexed by [`NewAttrs::group`]), same Undo step.
    pub pending_groups: Vec<String>,
    /// Solids the next edit ADDS whose document objects a worker already made
    /// ([`prepare_solid`]): taken by their exact source instead of replaying and
    /// measuring here (the background Boolean).
    pub prepared_solids: Vec<(crate::exact::Source, hd::PreparedObject)>,
    /// Objects the next edit MOVES whose moved document objects a worker already made
    /// ([`hd::MoveSource::transformed`]), by id and transform: taken instead of
    /// transforming and measuring here (the background Gumball move).
    pub prepared_moves: Vec<([u8; 16], [f64; 16], hd::Object)>,
    /// The Undo name of plain edits (the running command's; empty: "Edit").
    pub edit_label: String,
    /// LayerBook (#1546): only the objects on this layer are displayed, whatever is on.
    pub page: Option<hd::Id>,
}

fn err(e: hd::Error) -> String {
    e.message().to_string()
}

/// A surface object as the display decodes one: a single face with no trim loops and
/// no edges (not a polysurface, not a trimmed brep face).
pub fn surface_object(faces: &[crate::document::Face], edges: &[NurbsCurve]) -> bool {
    faces.len() == 1
        && edges.is_empty()
        && faces[0].outer_loop.is_empty()
        && faces[0].inner_loops.is_empty()
        && faces[0].uv_loops.is_empty()
}

/// A host curve or surface as an exact openNURBS archive; anything else is refused by
/// name.
pub fn encode(g: &Geometry) -> Result<std::sync::Arc<[u8]>, String> {
    match g {
        Geometry::Curve(c) => {
            let count = c.cvs.len() / 4;
            let cv: Vec<f64> = if c.rational {
                c.cvs.clone()
            } else {
                c.cvs.chunks(4).flat_map(|p| p[..3].to_vec()).collect()
            };
            hd::build::nurbs_curve(3, c.rational, c.order as i32, count as i32, &cv, &c.knots)
                .map_err(err)
        }
        Geometry::Point(p) => hd::build::point(*p).map_err(err),
        Geometry::Points(ps) => hd::build::point_cloud(ps, None, None).map_err(err),
        // A mesh object (#1223): stored as its triangles (a triangle repeats
        // its last index in the four-wide face record).
        Geometry::Mesh {
            vertices,
            triangles,
        } => {
            let faces: Vec<[u32; 4]> = triangles.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect();
            hd::build::mesh(vertices, &faces).map_err(err)
        }
        // A surface object (one untrimmed face, no edges): its exact NURBS surface.
        Geometry::Brep { faces, edges } if surface_object(faces, edges) => {
            let s = &faces[0].surface;
            let cv: Vec<f64> = if s.rational {
                s.cvs.clone()
            } else {
                s.cvs.chunks(4).flat_map(|p| p[..3].to_vec()).collect()
            };
            hd::build::nurbs_surface(
                s.rational,
                [s.order[0] as i32, s.order[1] as i32],
                [s.count[0] as i32, s.count[1] as i32],
                &cv,
                &s.knots[0],
                &s.knots[1],
            )
            .map_err(err)
        }
        other => Err(format!(
            "{}: the native document cannot store it yet (host_document builds curves, \
             points, meshes and boxes only)",
            match other {
                Geometry::Point(_) | Geometry::Points(_) => unreachable!(),
                Geometry::Brep { .. } => "a brep",
                Geometry::Mesh { .. } => "a mesh",
                Geometry::SubD(_) => "a SubD",
                Geometry::Solid(_) => "an exact OCCT solid",
                Geometry::Instance(_) => "a block instance (Insert is not wired yet)",
                Geometry::Annotation { .. } => "an annotation (not created by the host yet)",
                Geometry::Curve(_) => unreachable!(),
            }
        )),
    }
}

impl Authority {
    /// A new empty authoritative document (default layer).
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            doc: hd::Document::new().map_err(err)?,
            pending_xform: None,
            pending_xforms: Vec::new(),
            pending_copies: Vec::new(),
            pending_archive: None,
            pending_archives: Default::default(),
            pending_edits: Vec::new(),
            pending_attrs: Default::default(),
            pending_groups: Vec::new(),
            prepared_solids: Vec::new(),
            prepared_moves: Vec::new(),
            edit_label: String::new(),
            page: None,
            suggested: None,
        })
    }

    /// Opens `path` as the authority, plus its display cache. Every displayed object
    /// must be an authority object (same ids).
    pub fn open(path: &Path) -> Result<(Self, crate::document::Document), String> {
        Self::open_reported(path).map(|(a, shown, _)| (a, shown))
    }

    /// [`Authority::open`] plus one line per object whose exact master could not be
    /// rebuilt from its `.3dm` recipe (it keeps its brep). `.3dm` Open replays every stored
    /// recipe with geometry_core, as the app's Open does (`bridge.rehydrate_document`), so a
    /// fillet or boolean reopens as an exact master; `.narwhal` carries its masters.
    pub fn open_reported(
        path: &Path,
    ) -> Result<(Self, crate::document::Document, Vec<String>), String> {
        Self::open_staged(path, path)
    }

    /// Hydration of a staged load payload (#1310): reads `stage` with the reader `path`'s
    /// kind selects (exactly [`Authority::open_reported`]'s reader and recipe replay) and
    /// rehomes the document to `path`, the file the user asked for.
    pub fn open_staged(
        stage: &Path,
        path: &Path,
    ) -> Result<(Self, crate::document::Document, Vec<String>), String> {
        let mut lost = Vec::new();
        let doc = if is_narwhal(path) {
            hd::Document::open_narwhal(stage)
        } else {
            hd::Document::open_3dm(stage).map(|mut d| {
                let mut built = std::collections::HashMap::new();
                lost = d.restore_masters(|recipe| {
                    let bytes = crate::exact::replay(recipe)?;
                    built.insert(
                        recipe.to_string(),
                        narwhal_document_core::sha256::digest(&bytes),
                    );
                    Ok(bytes)
                });
                // The display need not replay a recipe again to compare it with the
                // master that was just built from it.
                for o in d.objects() {
                    let (Some(m), Some(recipe)) = (&o.master, o.geometry.recipe()) else {
                        continue;
                    };
                    if built.get(recipe) == Some(&m.sha256) {
                        rebuilds_seen(recipe, m, Some(true));
                    }
                }
                d
            })
        }
        .map_err(err)?;
        let mut doc = doc;
        // MEASURED narwhal3d model.NarwhalModel.open: unnamed objects get app names, and a
        // .3dm's plain breps and extrusions are adopted as exact masters (see
        // host_document open_parity).
        doc.assign_app_names();
        // Only an `exact` host can edit an OCCT master, so without it a plain brep
        // stays a drawn brep (moved and saved as before) instead of a frozen master.
        if !is_narwhal(path) && cfg!(feature = "exact") {
            let (adopted, declined) = doc.adopt_exact_masters();
            // bridge.rehydrate_document: a recorded master that could not be restored
            // but whose own faces adopt is restored, not lost.
            lost.retain(|line| {
                !adopted.iter().any(|id| {
                    line.contains(&format!("{id:?})")) || line.contains(&format!("object {id:?} "))
                })
            });
            lost.extend(declined);
        }
        // MEASURED file_commands.OpenCmd._open: an interchange (.3dm) file opens as a NEW
        // Untitled model; only a .narwhal project is adopted as the document's own file.
        if is_narwhal(path) {
            doc.rehome_loaded(path);
        } else {
            doc.rehome_untitled();
        }
        let shown = display_cache(&doc)?;
        for &id in doc.object_ids() {
            let subd = doc
                .object(id)
                .is_some_and(|o| o.geometry.class == "ON_SubD");
            if subd && !shown.objects.iter().any(|o| o.id == id.0) {
                if let Err(why) = subd_display(&doc, id) {
                    lost.push(format!("SubD object {id:?} is not drawn: {why}"));
                }
            }
        }
        Ok((
            Self {
                doc,
                pending_xform: None,
                pending_xforms: Vec::new(),
                pending_copies: Vec::new(),
                pending_archive: None,
                pending_archives: Default::default(),
                pending_edits: Vec::new(),
                pending_attrs: Default::default(),
                pending_groups: Vec::new(),
                prepared_solids: Vec::new(),
                prepared_moves: Vec::new(),
                edit_label: String::new(),
                page: None,
                suggested: (!is_narwhal(path)).then(|| path.with_extension("narwhal")),
            },
            shown,
            lost,
        ))
    }

    /// The authority over an already-read document (e.g. a recovery file).
    pub fn from_document(doc: hd::Document) -> Self {
        Self {
            doc,
            pending_xform: None,
            pending_xforms: Vec::new(),
            pending_copies: Vec::new(),
            pending_archive: None,
            pending_archives: Default::default(),
            pending_edits: Vec::new(),
            pending_attrs: Default::default(),
            pending_groups: Vec::new(),
            prepared_solids: Vec::new(),
            prepared_moves: Vec::new(),
            edit_label: String::new(),
            page: None,
            suggested: None,
        }
    }

    /// The current layer (where new objects go).
    pub fn layer(&self) -> Result<hd::Id, String> {
        Some(self.doc.current_layer())
            .filter(|id| self.doc.layer(*id).is_some())
            .or_else(|| self.doc.layers().first().map(|l| l.id))
            .ok_or_else(|| "the document has no layer".to_string())
    }

    /// Make the document layer current as one persisted, undoable transaction.
    pub fn set_current_layer(&mut self, id: hd::Id) -> Result<(), String> {
        if self.doc.current_layer() == id {
            return Ok(());
        }
        let mut tx = self.doc.begin("Current layer");
        tx.set_current_layer(id).map_err(err)?;
        tx.commit();
        Ok(())
    }

    /// Sets a layer's visible/locked flags as ONE Undo step (reference application: layer changes undo).
    pub fn set_layer_flags(
        &mut self,
        id: hd::Id,
        visible: Option<bool>,
        locked: Option<bool>,
    ) -> Result<(), String> {
        let mut layer = self.doc.layer(id).ok_or("no such layer")?.clone();
        layer.visible = visible.unwrap_or(layer.visible);
        layer.locked = locked.unwrap_or(layer.locked);
        let mut t = self.doc.begin("Layer");
        t.set_layer(layer).map_err(err)?;
        t.commit();
        Ok(())
    }

    /// Replaces a layer's record (colour, name) as ONE Undo step.
    pub fn edit_layer(&mut self, layer: hd::Layer) -> Result<(), String> {
        let mut t = self.doc.begin("Layer");
        t.set_layer(layer).map_err(err)?;
        t.commit();
        Ok(())
    }

    /// Adds a layer named `Layer NN` (the first unused number, case-insensitive;
    /// MEASURED from the Python app's `new_layer`) under `parent` (NIL = top level),
    /// black, on and unlocked, as ONE Undo step.
    pub fn new_layer(&mut self, parent: hd::Id) -> Result<hd::Id, String> {
        let names: std::collections::BTreeSet<String> = self
            .doc
            .layers()
            .iter()
            .map(|l| l.name.to_lowercase())
            .collect();
        let k = (1..)
            .find(|k| !names.contains(&format!("layer {k:02}")))
            .unwrap();
        let layer = hd::Layer {
            id: hd::Id::new_random(),
            name: format!("Layer {k:02}"),
            parent,
            color: [0, 0, 0, 255],
            visible: true,
            locked: false,
            plot_color: None,
            plot_weight: 0.0,
        };
        let mut t = self.doc.begin("Layer");
        let id = t.add_layer(layer).map_err(err)?;
        t.commit();
        Ok(id)
    }

    /// Deletes an empty layer as ONE Undo step. host_document refuses a layer that holds
    /// objects or sublayers, or the last layer; the host's current layer is refused too
    /// (the reference application cannot delete the current layer).
    pub fn delete_layer(&mut self, id: hd::Id) -> Result<String, String> {
        let name = self.doc.layer(id).ok_or("no such layer")?.name.clone();
        if self.layer().ok() == Some(id) {
            return Err(format!("refused: layer \"{name}\" is the current layer"));
        }
        let mut t = self.doc.begin("Layer");
        if let Err(e) = t.delete_layer(id) {
            t.cancel();
            return Err(e.message().to_string());
        }
        t.commit();
        Ok(format!("Deleted layer {name:?}"))
    }

    /// Group: the objects `ids` join one new group ("GroupNN", OURS naming), as ONE
    /// Undo step. Returns the group's name.
    pub fn group(&mut self, ids: &[hd::Id]) -> Result<String, String> {
        if ids.is_empty() {
            return Err("nothing to group".into());
        }
        let taken: Vec<String> = self
            .doc
            .groups()
            .iter()
            .map(|g| g.name.to_lowercase())
            .collect();
        let name = (1..)
            .map(|n| format!("Group{n:02}"))
            .find(|n| !taken.contains(&n.to_lowercase()))
            .expect("unbounded");
        let objects: Vec<hd::Object> = ids
            .iter()
            .filter_map(|id| self.doc.object(*id).cloned())
            .collect();
        let mut t = self.doc.begin("Group");
        let done = (|| {
            let g = t.add_group(&name)?;
            for mut o in objects {
                o.attributes.groups.push(g);
                t.replace_object(o)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            t.cancel();
            return Err(e.message().to_string());
        }
        t.commit();
        Ok(name)
    }

    /// Ungroup: one level. Each of `ids` leaves its OUTERMOST group (the one added last;
    /// UngroupAll removes the nested ones too), which is dissolved (its members leave it
    /// and the group is deleted), as ONE Undo step. Returns how many groups went.
    pub fn ungroup(&mut self, ids: &[hd::Id]) -> Result<usize, String> {
        let mut groups: Vec<hd::Id> = Vec::new();
        for id in ids {
            let outer = self
                .doc
                .object(*id)
                .and_then(|o| o.attributes.groups.last().copied());
            if let Some(g) = outer {
                if !groups.contains(&g) {
                    groups.push(g);
                }
            }
        }
        if groups.is_empty() {
            return Ok(0);
        }
        let mut members: Vec<hd::Object> = Vec::new();
        for g in &groups {
            for m in self.doc.group_members(*g) {
                if members.iter().all(|o| o.id != m) {
                    members.extend(self.doc.object(m).cloned());
                }
            }
        }
        let mut t = self.doc.begin("Ungroup");
        let done = (|| {
            for mut o in members {
                o.attributes.groups.retain(|g| !groups.contains(g));
                t.replace_object(o)?;
            }
            for g in &groups {
                t.delete_group(*g)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            t.cancel();
            return Err(e.message().to_string());
        }
        t.commit();
        Ok(groups.len())
    }

    /// Explode (block instances, one level) as ONE Undo step: returns how many instances
    /// were exploded and how many objects they became. Other objects are left alone.
    pub fn explode(&mut self, ids: &[hd::Id]) -> Result<(usize, usize), String> {
        let instances: Vec<hd::Id> = ids
            .iter()
            .copied()
            .filter(|id| {
                self.doc
                    .object(*id)
                    .is_some_and(|o| o.geometry.instance.is_some())
            })
            .collect();
        if instances.is_empty() {
            return Ok((0, 0));
        }
        let mut t = self.doc.begin("Explode");
        let mut made = 0;
        for id in &instances {
            match t.explode(*id) {
                Ok(v) => made += v.len(),
                Err(e) => {
                    t.cancel();
                    return Err(e.message().to_string());
                }
            }
        }
        t.commit();
        Ok((instances.len(), made))
    }

    /// The object's most recently joined group (the outermost; selection acts on it).
    pub fn last_group(&self, id: hd::Id) -> Option<hd::Id> {
        self.doc.object(id)?.attributes.groups.last().copied()
    }

    /// Renames a layer as ONE Undo step; names are unique, case-insensitive.
    pub fn rename_layer(&mut self, id: hd::Id, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a layer name cannot be empty".into());
        }
        if self
            .doc
            .layers()
            .iter()
            .any(|l| l.id != id && l.name.to_lowercase() == name.to_lowercase())
        {
            return Err(format!(
                "a layer named {name:?} already exists (names must be unique)"
            ));
        }
        let mut layer = self.doc.layer(id).ok_or("no such layer")?.clone();
        layer.name = name.to_string();
        self.edit_layer(layer)
    }

    /// Sets the object mode (ON::object_mode: 0 normal, 1 hidden, 2 locked) of the
    /// objects `ids` whose mode differs, as ONE Undo step; returns how many changed.
    /// `only_from`: change only objects currently in that mode (Show, Unlock).
    pub fn set_modes(
        &mut self,
        ids: &[hd::Id],
        mode: u8,
        only_from: Option<u8>,
        name: &str,
    ) -> Result<usize, String> {
        let mut changed = Vec::new();
        for id in ids {
            let Some(o) = self.doc.object(*id) else {
                continue;
            };
            if o.attributes.mode == mode || only_from.is_some_and(|m| o.attributes.mode != m) {
                continue;
            }
            let mut o = o.clone();
            set_mode(&mut o, mode);
            changed.push(o);
        }
        if changed.is_empty() {
            return Ok(0);
        }
        let n = changed.len();
        let mut t = self.doc.begin(name);
        for o in changed {
            t.replace_object(o).map_err(err)?;
        }
        t.commit();
        Ok(n)
    }

    /// Sets each `(object, mode)` whose mode differs, as ONE Undo step named `name`;
    /// returns how many changed.
    pub fn set_mode_map(&mut self, modes: &[(hd::Id, u8)], name: &str) -> Result<usize, String> {
        let changed: Vec<hd::Object> = modes
            .iter()
            .filter_map(|(id, m)| {
                let o = self.doc.object(*id)?;
                (o.attributes.mode != *m).then(|| {
                    let mut o = o.clone();
                    set_mode(&mut o, *m);
                    o
                })
            })
            .collect();
        if changed.is_empty() {
            return Ok(0);
        }
        let n = changed.len();
        let mut t = self.doc.begin(name);
        for o in changed {
            if let Err(e) = t.replace_object(o) {
                t.cancel();
                return Err(e.message().to_string());
            }
        }
        t.commit();
        Ok(n)
    }

    /// A new document object for an exact OCCT solid: the master is the replayed recipe
    /// (or the given BinTools bytes), measured by OCCT; host_document builds the app's
    /// triangulated proxy and tags it, and keeps the recipe so it replays and composes.
    /// [`Authority::master_object`]'s heavy half for a WORKER: the exact source replayed
    /// (a recipe) and measured into a master, and its document object made, all as
    /// `master_object` makes them; the commit takes it from [`Authority::prepared_solids`].
    pub fn prepare_solid(source: &crate::exact::Source) -> Result<hd::PreparedObject, String> {
        let (bytes, recipe) = match source {
            crate::exact::Source::Recipe(json) => {
                (crate::exact::replay(json)?, Some(json.as_str()))
            }
            crate::exact::Source::Master(b) => (b.clone(), None),
        };
        let master = hd::Master::measure(bytes.into()).map_err(err)?;
        if let Some(r) = recipe {
            rebuilds_seen(r, &master, Some(true));
        }
        hd::Document::prepare_master_object(master, recipe).map_err(err)
    }

    pub fn master_object(
        &self,
        source: &crate::exact::Source,
        layer: hd::Id,
    ) -> Result<hd::Object, String> {
        let (bytes, recipe) = match source {
            crate::exact::Source::Recipe(json) => {
                (crate::exact::replay(json)?, Some(json.as_str()))
            }
            crate::exact::Source::Master(b) => (b.clone(), None),
        };
        let master = hd::Master::measure(bytes.into()).map_err(err)?;
        self.doc
            .object_from_master(master, layer, recipe)
            .map_err(err)
    }

    /// Applies one edit record (objects out, objects in) as ONE authority transaction.
    /// An object that is both removed and added (same id) is a modification. Nothing
    /// changes on failure.
    pub fn apply(&mut self, removed: &[Object], added: &[Object]) -> Result<(), String> {
        let all = self.pending_xform.take();
        let each = std::mem::take(&mut self.pending_xforms);
        let mut copies = std::mem::take(&mut self.pending_copies).into_iter();
        let mut archive = self.pending_archive.take();
        let mut queued = std::mem::take(&mut self.pending_archives);
        let mut edits = std::mem::take(&mut self.pending_edits);
        let mut attrs = std::mem::take(&mut self.pending_attrs);
        let groups = std::mem::take(&mut self.pending_groups);
        let mut prepared = std::mem::take(&mut self.prepared_solids);
        let mut moves = std::mem::take(&mut self.prepared_moves);
        let layer = self.layer()?;
        let mut objects = Vec::new();
        // Copies (by `objects` index) with the transform that made them: their source's
        // groups are swapped for NEW groups, one per (source group, transform) (OURS spec,
        // as the reference application: a copy of a group is a new group).
        let mut regroup: Vec<(usize, [u64; 16])> = Vec::new();
        // Objects moved whole, for the construction planes that go with them (MPlane).
        let mut moved: Vec<(hd::Id, [f64; 16])> = Vec::new();
        for o in added {
            let id = hd::Id(o.id);
            let shift = each
                .iter()
                .find(|(k, _)| *k == o.id)
                .map(|(_, m)| *m)
                .or(all);
            if let (Some(_), Some(m)) = (self.doc.object(id), shift) {
                moved.push((id, m));
            }
            let mut object = match (self.doc.object(id), shift) {
                // A recipe solid moves by its recipe: replayed under the composed
                // transform into a fresh master and proxy (the old proxy is not
                // transformed: host_document refuses the app's mesh proxy as invalid).
                (Some(old), Some(_))
                    if matches!(o.geometry, Geometry::Solid(crate::exact::Source::Recipe(_))) =>
                {
                    let Geometry::Solid(source) = &o.geometry else {
                        unreachable!()
                    };
                    let attributes = old.attributes.clone();
                    // A worker may have replayed and measured it (the Gumball move).
                    let mut new = match prepared.iter().position(|(s, _)| s == source) {
                        Some(k) => {
                            let p = prepared.swap_remove(k).1;
                            self.doc.place_prepared(p, attributes.layer).map_err(err)?
                        }
                        None => self.master_object(source, attributes.layer)?,
                    };
                    new.attributes = attributes;
                    self.doc.with_geometry_user_text_of(new, old).map_err(err)?
                }
                (Some(_), Some(m)) => {
                    match moves.iter().position(|(k, t, _)| *k == o.id && *t == m) {
                        Some(k) => moves.swap_remove(k).2,
                        None => self.doc.transformed_object(id, &m).map_err(err)?,
                    }
                }
                // A solid rebuilt in place (a face or edge moved): the new exact master,
                // with the object's attributes.
                (Some(old), None) if matches!(o.geometry, Geometry::Solid(_)) => {
                    let Geometry::Solid(source) = &o.geometry else {
                        unreachable!()
                    };
                    let attributes = old.attributes.clone();
                    // A worker may have prepared it (Dir's flip): placed, not replayed.
                    let mut new = match prepared.iter().position(|(s, _)| s == source) {
                        Some(k) => {
                            let p = prepared.swap_remove(k).1;
                            self.doc.place_prepared(p, attributes.layer).map_err(err)?
                        }
                        None => self.master_object(source, attributes.layer)?,
                    };
                    new.attributes = attributes;
                    self.doc.with_geometry_user_text_of(new, old).map_err(err)?
                }
                (None, _) if copies.len() > 0 => {
                    let (from, m) = copies.next().expect("non-empty");
                    regroup.push((objects.len(), m.map(f64::to_bits)));
                    // A copy keeps its source's attributes (layer included), as the reference application's.
                    match &o.geometry {
                        // A solid copy: its transformed recipe/master, with ITS source's
                        // attributes (not the current layer's defaults).
                        Geometry::Solid(source) => {
                            let original =
                                self.doc.object(from).ok_or("a copy's source is gone")?;
                            let attributes = original.attributes.clone();
                            let mut new = match prepared.iter().position(|(s, _)| s == source) {
                                Some(k) => {
                                    let p = prepared.swap_remove(k).1;
                                    self.doc.place_prepared(p, attributes.layer).map_err(err)?
                                }
                                None => self.master_object(source, attributes.layer)?,
                            };
                            new.attributes = attributes;
                            self.doc
                                .with_geometry_user_text_of(new, original)
                                .map_err(err)?
                        }
                        _ => self.doc.transformed_object(from, &m).map_err(err)?,
                    }
                }
                (None, _) if matches!(o.geometry, Geometry::Solid(_)) => {
                    let Geometry::Solid(source) = &o.geometry else {
                        unreachable!()
                    };
                    match prepared.iter().position(|(s, _)| s == source) {
                        Some(k) => {
                            let p = prepared.swap_remove(k).1;
                            self.doc.place_prepared(p, layer).map_err(err)?
                        }
                        None => self.master_object(source, layer)?,
                    }
                }
                // The same object edited in place (control points, Flip...): its new
                // exact geometry with ALL its attributes (name, layer, colour, groups).
                (Some(old), None) => {
                    let attributes = old.attributes.clone();
                    let edit = edits.iter().position(|(k, _)| *k == o.id);
                    let bytes = match edit
                        .map(|k| edits.swap_remove(k).1)
                        .or_else(|| archive.take())
                    {
                        Some(a) => a,
                        None => encode(&o.geometry)?,
                    };
                    let mut new = self.doc.new_object(bytes, attributes.layer).map_err(err)?;
                    new.attributes = attributes;
                    self.doc.with_geometry_user_text_of(new, old).map_err(err)?
                }
                _ => {
                    let bytes = match archive.take().or_else(|| queued.pop_front()) {
                        Some(a) => a,
                        None => encode(&o.geometry)?,
                    };
                    self.doc.new_object(bytes, layer).map_err(err)?
                }
            };
            object.id = id;
            objects.push(object);
        }
        let label = if self.edit_label.is_empty() {
            "Edit".to_string()
        } else {
            self.edit_label.clone()
        };
        let mut t = self.doc.begin(&label);
        for o in removed {
            if !added.iter().any(|a| a.id == o.id) {
                t.delete_object(hd::Id(o.id)).map_err(err)?;
            }
        }
        let mut gids = Vec::new();
        for g in &groups {
            gids.push(t.add_group(g).map_err(err)?);
        }
        let mut fresh: std::collections::HashMap<(hd::Id, [u64; 16]), hd::Id> = Default::default();
        let mut taken: std::collections::HashSet<String> = t
            .document()
            .groups()
            .iter()
            .map(|g| g.name.to_lowercase())
            .collect();
        for (k, mut object) in objects.into_iter().enumerate() {
            if let Some((_, m)) = regroup.iter().find(|(i, _)| *i == k) {
                let mut groups = Vec::new();
                for g in std::mem::take(&mut object.attributes.groups) {
                    let id = match fresh.get(&(g, *m)) {
                        Some(id) => *id,
                        None => {
                            let name = (1..)
                                .map(|n| format!("Group{n:02}"))
                                .find(|n| !taken.contains(&n.to_lowercase()))
                                .expect("unbounded");
                            taken.insert(name.to_lowercase());
                            let id = t.add_group(&name).map_err(err)?;
                            fresh.insert((g, *m), id);
                            id
                        }
                    };
                    groups.push(id);
                }
                object.attributes.groups = groups;
            }
            if t.document().object(object.id).is_some() {
                t.replace_object(object).map_err(err)?;
            } else {
                if let Some(a) = attrs.pop_front() {
                    if let Some(l) = a.layer {
                        object.attributes.layer = l;
                    }
                    if let Some(n) = a.name {
                        object.attributes.name = n;
                    }
                    if let Some(g) = a.group.and_then(|g| gids.get(g)) {
                        object.attributes.groups.push(*g);
                    }
                }
                t.add_object(object).map_err(err)?;
            }
        }
        for (id, m) in &moved {
            t.object_moved(*id, m).map_err(err)?;
        }
        t.commit();
        Ok(())
    }

    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        if is_narwhal(path) {
            self.doc.save_narwhal(path)
        } else {
            self.doc.save_3dm(path)
        }
        .map_err(err)
    }

    /// RT-07: once the document is a `.narwhal` project, a `.3dm` target is an
    /// interchange copy -- the project keeps its own file and saved state, so a later
    /// Save still goes to the project (the app's `file_commands.write_document` `.3dm`
    /// route). An Untitled or opened-`.3dm` document still saves as that `.3dm`
    /// (native policy kept: an open owner decision). Returns whether it was a copy.
    pub fn save_or_copy(&mut self, path: &Path) -> Result<bool, String> {
        if is_narwhal(path) {
            self.doc.save_narwhal(path).map_err(err)?;
            Ok(false)
        } else {
            self.doc.save_3dm_copy(path).map_err(err)?;
            Ok(true)
        }
    }

    /// Import a file as ONE Undo step: STEP (.step/.stp) as exact OCCT masters on the
    /// current layer, or another .3dm/.narwhal as loose objects keeping their layer paths
    /// (host_document's Insert rules). Returns how many objects arrived.
    pub fn import(&mut self, path: &Path) -> Result<usize, String> {
        self.import_named(path, &mut |_| String::new())
    }

    /// [`Authority::import`] naming each foreign or mesh object `name(base)` (the app's
    /// `next_name`: "Line1", "Arc2", "Mesh1", ...).
    pub fn import_named(
        &mut self,
        path: &Path,
        name: &mut dyn FnMut(&str) -> String,
    ) -> Result<usize, String> {
        let layer = self.layer()?;
        let step = has_ext(path, &["step", "stp"]);
        let mesh = has_ext(path, &["stl", "obj"]);
        let vector = has_ext(path, &["dxf", "svg", "pdf", "ai", "cdr"]);
        if !step && !mesh && !vector && !has_ext(path, &["3dm", "narwhal"]) {
            return Err(format!(
                "refused: importing {} is not implemented yet (STEP, STL, OBJ, DXF, SVG, PDF, AI, CDR v15 curve subset, .3dm and .narwhal are)",
                path.display()
            ));
        }
        let mut t = self.doc.begin("Import");
        let made = if step {
            t.import_step_with(path, layer, &mut crate::supervised::step_import)
        } else if mesh {
            t.import_mesh_file_named(path, layer, name)
                .map(|(ids, _note)| ids)
        } else if vector {
            t.import_foreign_named(path, layer, name)
                .map(|(ids, _message)| ids)
        } else {
            t.insert_file(path, None)
        };
        match made {
            Ok(ids) => {
                t.commit();
                Ok(ids.len())
            }
            Err(e) => {
                t.cancel();
                Err(e.message().to_string())
            }
        }
    }

    /// Import as the app's Import command words it: a foreign vector file (.dxf, .svg, .pdf, .ai, .cdr subset) through
    /// host_document's `import_foreign`, ONE Undo step, returning the app's message; every
    /// other format through [`Authority::import`].
    pub fn import_message(&mut self, path: &Path) -> Result<String, String> {
        self.import_message_named(path, &mut |_| String::new())
    }

    /// [`Authority::import_message`] naming the new objects as [`Authority::import_named`].
    pub fn import_message_named(
        &mut self,
        path: &Path,
        name: &mut dyn FnMut(&str) -> String,
    ) -> Result<String, String> {
        if has_ext(path, &["3dm"]) {
            // today's _read_3dm/_merge_3dm, the preflight deciding used sets and names
            return self.import_3dm_message(path);
        }
        if !has_ext(path, &["dxf", "svg", "pdf", "ai", "cdr"]) {
            let n = self.import_named(path, name)?;
            return Ok(import_summary(path, n));
        }
        let layer = self.layer()?;
        let mut t = self.doc.begin("Import");
        match t.import_foreign_named(path, layer, name) {
            Ok((_, message)) => {
                t.commit();
                Ok(message)
            }
            Err(e) => {
                t.cancel();
                Err(e.message().to_string())
            }
        }
    }

    /// A Library asset inserted as Python `library_geometry._insert_prepared` places it:
    /// the bottom-centre of its bounding box (x/y centre, lowest z) is mapped
    /// plane-to-plane onto `plane` (`[origin, x, y, z]`, the view's construction plane)
    /// with its origin moved to `point` when given. ONE Undo step; exact objects move
    /// exactly (host_document transforms; a uniform scale is a similarity for masters). A
    /// .3dm/.narwhal asset whose unit system differs from the document's is scaled by the
    /// unit factor about the origin BEFORE the base is placed (Python scales the source
    /// numbers into the destination units, then places). The box is the union of the
    /// arrived objects' bounds in the file's own numbers: exact where an exact shape
    /// exists, the vertex box for a mesh or point.
    pub fn import_placed(
        &mut self,
        path: &Path,
        point: Option<[f64; 3]>,
        plane: [[f64; 3]; 4],
    ) -> Result<usize, String> {
        let layer = self.layer()?;
        let step = has_ext(path, &["step", "stp"]);
        if !step && !has_ext(path, &["3dm", "narwhal"]) {
            return Err(format!(
                "refused: importing {} is not implemented yet (STEP, .3dm and .narwhal are)",
                path.display()
            ));
        }
        let mut t = self.doc.begin("Insert library asset");
        let doc_units = t.document().units().0;
        let made = if step {
            // STEP is read straight into the document's units
            t.import_step_with(path, layer, &mut crate::supervised::step_import)
                .map(|ids| (ids, 1.0))
        } else {
            t.insert_file_with_units(path, None)
                .and_then(|(ids, from)| {
                    let factor = if from == doc_units {
                        1.0
                    } else {
                        hd::Document::unit_scale(from, doc_units)?
                    };
                    Ok((ids, factor))
                })
        };
        let moved = made.and_then(|(ids, factor)| {
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for id in &ids {
                if let Ok(b) = t.document().placement_bounds(*id) {
                    for k in 0..3 {
                        lo[k] = lo[k].min(b[k]);
                        hi[k] = hi[k].max(b[k + 3]);
                    }
                }
            }
            let base = if lo[0].is_finite() {
                [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, lo[2]]
            } else {
                [0.0; 3]
            };
            let base = [base[0] * factor, base[1] * factor, base[2] * factor];
            let mut m = placement(base, point.unwrap_or(plane[0]), plane);
            if factor != 1.0 {
                // placement * Scale(factor): scale the linear part, translation unchanged
                for i in 0..3 {
                    for j in 0..3 {
                        m[i * 4 + j] *= factor;
                    }
                }
            }
            for id in &ids {
                let o = t.document().transformed_object(*id, &m)?;
                t.replace_object(o)?;
            }
            Ok(ids.len())
        });
        match moved {
            Ok(n) => {
                t.commit();
                Ok(n)
            }
            Err(e) => {
                t.cancel();
                Err(e.message().to_string())
            }
        }
    }

    /// What a worker needs to place an asset for this document: its unit system and the
    /// BinTools format its masters encode at.
    pub fn placement_target(&self) -> (u32, u32) {
        (self.doc.units().0, self.doc.master_format())
    }

    /// The Library drop's heavy half, for a WORKER thread: [`Self::import_placed`]'s read,
    /// exact placement bounds, transform and fresh OCCT measure of each moved master, for
    /// a document in `units` at `format`. Commit with [`Self::insert_prepared`]. A .3dm or
    /// .narwhal with blocks, and STEP, are refused ("not prepared"): those insert
    /// synchronously through `import_placed`.
    pub fn prepare_placed(
        path: &Path,
        (units, format): (u32, u32),
        point: Option<[f64; 3]>,
        plane: [[f64; 3]; 4],
    ) -> Result<hd::PreparedInsert, String> {
        if !has_ext(path, &["3dm", "narwhal"]) {
            return Err("not prepared: only .3dm and .narwhal place on a worker".into());
        }
        hd::Document::prepare_placed_insert(path, units, format, |base| {
            placement(base, point.unwrap_or(plane[0]), plane)
        })
        .map_err(|e| e.message().to_string())
    }

    /// Commit a [`Self::prepare_placed`] result as ONE Undo step ("Insert library asset",
    /// as [`Self::import_placed`]). Returns how many objects it inserted.
    pub fn insert_prepared(&mut self, prepared: hd::PreparedInsert) -> Result<usize, String> {
        let mut t = self.doc.begin("Insert library asset");
        match t.insert_prepared(prepared) {
            Ok(ids) => {
                t.commit();
                Ok(ids.len())
            }
            Err(e) => {
                t.cancel();
                Err(e.message().to_string())
            }
        }
    }

    /// Insert a .3dm/.narwhal as a new block definition named after the file, with one
    /// instance placed by `xform` (row-major 4x4: the Insert prompts' point, scale and
    /// rotation). ONE Undo step. Returns the block name.
    pub fn insert(&mut self, path: &Path, xform: [f64; 16]) -> Result<String, String> {
        if !has_ext(path, &["3dm", "narwhal"]) {
            return Err(format!(
                "refused: Insert reads .3dm and .narwhal files, not {}",
                path.display()
            ));
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("refused: the file name is not text")?
            .to_string();
        let mut t = self.doc.begin("Insert");
        match t.insert_file(path, Some((&name, xform))) {
            Ok(_) => {
                t.commit();
                Ok(name)
            }
            Err(e) => {
                t.cancel();
                Err(e.message().to_string())
            }
        }
    }

    /// Insert as a group or as individual objects (the Insert prompt's InsertAs=Group /
    /// Individual): the file's objects (`path`) or an existing block definition's members
    /// (`block`), each moved EXACTLY by `xform` (openNURBS / OCCT transform of the geometry
    /// itself), no block definition left behind for a file. Group puts them in one new
    /// group "GroupNN". ONE Undo step. Returns how many objects it placed.
    pub fn insert_loose(
        &mut self,
        path: Option<&Path>,
        block: Option<hd::Id>,
        xform: [f64; 16],
        group: bool,
    ) -> Result<usize, String> {
        if let Some(p) = path {
            if !has_ext(p, &["3dm", "narwhal"]) {
                return Err(format!(
                    "refused: Insert reads .3dm and .narwhal files, not {}",
                    p.display()
                ));
            }
        }
        let layer = self.layer()?;
        let taken: Vec<String> = self
            .doc
            .groups()
            .iter()
            .map(|g| g.name.to_lowercase())
            .collect();
        let name = (1..)
            .map(|n| format!("Group{n:02}"))
            .find(|n| !taken.contains(&n.to_lowercase()))
            .expect("unbounded");
        let mut t = self.doc.begin("Insert");
        let e = |e: hd::Error| e.message().to_string();
        let done = (|| {
            let ids = match (path, block) {
                (_, Some(def)) => {
                    let one = t.insert(def, &xform, layer).map_err(e)?;
                    t.explode(one).map_err(e)?
                }
                (Some(p), None) => {
                    let ids = t.insert_file(p, None).map_err(e)?;
                    for id in &ids {
                        let moved = t.document().transformed_object(*id, &xform).map_err(e)?;
                        t.replace_object(moved).map_err(e)?;
                    }
                    ids
                }
                (None, None) => return Err("nothing to insert".to_string()),
            };
            if group && !ids.is_empty() {
                let g = t.add_group(&name).map_err(e)?;
                for id in &ids {
                    let mut o = t.document().object(*id).ok_or("no such object")?.clone();
                    o.attributes.groups.push(g);
                    t.replace_object(o).map_err(e)?;
                }
            }
            Ok::<_, String>(ids.len())
        })();
        match done {
            Ok(n) => {
                t.commit();
                Ok(n)
            }
            Err(m) => {
                t.cancel();
                Err(m)
            }
        }
    }

    /// Insert one more instance of the existing block definition `def` placed by `xform`.
    /// ONE Undo step.
    pub fn insert_block(&mut self, def: hd::Id, xform: [f64; 16]) -> Result<(), String> {
        let layer = self.layer()?;
        self.step("Insert", |t| t.insert(def, &xform, layer).map(|_| ()))
    }

    /// Export `ids` by extension: STEP (exact masters only; faceted or master-less objects
    /// are refused by name), or binary STL / OBJ meshed as the app meshes them (document
    /// tolerance, 15 degrees). Returns the app's message for the mesh formats.
    pub fn export(&self, ids: &[hd::Id], path: &Path) -> Result<Option<String>, String> {
        if has_ext(path, &["3dm"]) {
            self.doc.export_3dm(ids, path).map(Some).map_err(err)
        } else if has_ext(path, &["step", "stp"]) {
            self.doc.export_step(ids, path).map(|()| None).map_err(err)
        } else if has_ext(path, &["stl", "obj"]) {
            self.doc
                .export_mesh_file(ids, path, None, None)
                .map(Some)
                .map_err(err)
        } else if has_ext(path, &["cdr"]) {
            self.doc.export_cdr_exact(ids, path).map(Some).map_err(err)
        } else if has_ext(path, &["svg", "pdf", "ai"]) {
            self.doc
                .export_vector_exact(ids, path)
                .map(Some)
                .map_err(err)
        } else if has_ext(path, &["dxf"]) {
            self.doc.export_dxf_exact(ids, path).map(Some).map_err(err)
        } else {
            Err(format!(
                "refused: exporting {} is not implemented yet (.3dm, STEP, IGES, STL, OBJ, DXF, SVG/PDF/AI polynomial curves and CDR v15 fixed-grid curves are)",
                path.display()
            ))
        }
    }

    /// Purge the chosen tables' unused block definitions, layers, materials, linetypes
    /// and empty groups as ONE Undo step.
    pub fn purge(&mut self, tables: hd::PurgeTables) -> Result<String, String> {
        let mut t = self.doc.begin("Purge");
        match t.purge_tables(tables) {
            Ok(r) => {
                t.commit();
                Ok(format!(
                    "Purged {} block definition(s), {} layer(s), {} material(s), {} \
                     linetype(s), {} group(s)",
                    r.blocks.len(),
                    r.layers.len(),
                    r.materials.len(),
                    r.linetypes.len(),
                    r.groups.len()
                ))
            }
            Err(e) => {
                t.cancel();
                Err(e.message().to_string())
            }
        }
    }
}

impl Authority {
    /// Runs `f` as ONE Undo step named `title`: committed when it succeeds, cancelled
    /// (nothing recorded) when it fails.
    pub fn step<T>(
        &mut self,
        title: &str,
        f: impl FnOnce(&mut hd::Transaction<'_>) -> hd::Result<T>,
    ) -> Result<T, String> {
        let mut t = self.doc.begin(title);
        match f(&mut t) {
            Ok(v) => {
                t.commit();
                Ok(v)
            }
            Err(e) => {
                t.cancel();
                Err(e.message().to_string())
            }
        }
    }
}

impl Authority {
    /// Properties edits on `ids` as ONE Undo step: `name` (SetObjectName) and/or `layer`
    /// (ChangeLayer / ChangeToCurrentLayer). Returns how many objects changed.
    /// Names each object its own name (`names[i]` for `ids[i]`) as ONE Undo step.
    pub fn set_object_names(&mut self, ids: &[hd::Id], names: &[String]) -> Result<usize, String> {
        if ids.is_empty() {
            return Err("select objects first".into());
        }
        let mut t = self.doc.begin("Properties");
        let done = (|| {
            for (id, n) in ids.iter().zip(names) {
                t.set_object_name(*id, n)?;
            }
            Ok::<_, hd::Error>(())
        })();
        match done {
            Ok(()) => {
                t.commit();
                Ok(ids.len())
            }
            Err(e) => {
                t.cancel();
                Err(e.message().to_string())
            }
        }
    }

    pub fn set_properties(
        &mut self,
        ids: &[hd::Id],
        name: Option<&str>,
        layer: Option<hd::Id>,
    ) -> Result<usize, String> {
        if ids.is_empty() {
            return Err("select objects first".into());
        }
        let mut t = self.doc.begin("Properties");
        let done = (|| {
            for id in ids {
                if let Some(n) = name {
                    t.set_object_name(*id, n)?;
                }
                if let Some(l) = layer {
                    t.set_object_layer(*id, l)?;
                }
            }
            Ok::<_, hd::Error>(())
        })();
        match done {
            Ok(()) => {
                t.commit();
                Ok(ids.len())
            }
            Err(e) => {
                t.cancel();
                Err(e.message().to_string())
            }
        }
    }

    fn each(
        &mut self,
        ids: &[hd::Id],
        f: impl Fn(&mut hd::Transaction<'_>, hd::Id) -> hd::Result<()>,
    ) -> Result<usize, String> {
        if ids.is_empty() {
            return Err("select objects first".into());
        }
        self.step("Properties", |t| {
            for id in ids {
                f(t, *id)?;
            }
            Ok(ids.len())
        })
    }

    /// Properties: display colour and its source (0 layer, 1 object, 2 material, 3
    /// parent) on `ids`, ONE Undo step.
    pub fn set_object_color(
        &mut self,
        ids: &[hd::Id],
        source: u8,
        color: hd::Color,
    ) -> Result<usize, String> {
        self.each(ids, |t, id| t.set_object_color(id, source, color))
    }
    /// Properties: linetype (Id::NIL continuous) and its source, ONE Undo step.
    pub fn set_object_linetype(
        &mut self,
        ids: &[hd::Id],
        source: u8,
        linetype: hd::Id,
    ) -> Result<usize, String> {
        self.each(ids, |t, id| t.set_object_linetype(id, source, linetype))
    }
    /// Properties: render material (Id::NIL none) and its source, ONE Undo step.
    pub fn set_object_material(
        &mut self,
        ids: &[hd::Id],
        source: u8,
        material: hd::Id,
    ) -> Result<usize, String> {
        self.each(ids, |t, id| t.set_object_material(id, source, material))
    }
    /// Properties: print colour and its source (2: the display colour), ONE Undo step.
    pub fn set_object_print_color(
        &mut self,
        ids: &[hd::Id],
        source: u8,
        color: hd::Color,
    ) -> Result<usize, String> {
        self.each(ids, |t, id| t.set_object_print_color(id, source, color))
    }
    /// Properties: print width in mm (0 default, below 0 not printed) and its source,
    /// ONE Undo step.
    pub fn set_object_print_width(
        &mut self,
        ids: &[hd::Id],
        source: u8,
        width: f64,
    ) -> Result<usize, String> {
        self.each(ids, |t, id| t.set_object_print_width(id, source, width))
    }

    /// Section Style: ON::SectionAttributesSource and the custom ON_SectionStyle.
    pub fn set_object_section_style(
        &mut self,
        ids: &[hd::Id],
        source: u8,
        style: Option<hd::SectionStyle>,
    ) -> Result<usize, String> {
        self.each(ids, |t, id| {
            t.set_object_section_style(id, source, style.clone())
        })
    }

    /// A clipping plane's Label (ON::SectionLabelStyle: 0 none, 1 dot, 2 text).
    pub fn set_object_clip_label(&mut self, ids: &[hd::Id], style: u8) -> Result<usize, String> {
        self.each(ids, |t, id| t.set_object_clip_label(id, style))
    }

    /// The layer named by a full path ("A::B") or, if unique, a bare name.
    pub fn find_layer(&self, text: &str) -> Result<hd::Id, String> {
        let text = text.trim();
        if let Some(id) = self.doc.layer_by_path(text) {
            return Ok(id);
        }
        let hits: Vec<hd::Id> = self
            .doc
            .layers()
            .iter()
            .filter(|l| l.name.eq_ignore_ascii_case(text))
            .map(|l| l.id)
            .collect();
        match hits.as_slice() {
            [one] => Ok(*one),
            [] => Err(format!("no layer named {text:?}")),
            _ => Err(format!(
                "{text:?} names several layers; type its full path (A::B)"
            )),
        }
    }

    /// the reference application's What, one paragraph per object (host_document's report).
    pub fn what(&self, id: hd::Id) -> Result<String, String> {
        let r = self.doc.what(id).map_err(err)?;
        let f = &r.facts;
        let o = self.doc.object(id).ok_or("no such object")?;
        let layer = self
            .doc
            .layer_full_path(o.attributes.layer)
            .unwrap_or_default();
        let mut out = format!("{} on layer {layer:?}", r.type_name);
        if !o.attributes.name.is_empty() {
            out.push_str(&format!(", named {:?}", o.attributes.name));
        }
        if f.degree[0] >= 0 {
            out.push_str(&format!(", degree {}", f.degree[0]));
            if f.degree[1] >= 0 {
                out.push_str(&format!(" x {}", f.degree[1]));
            }
        }
        if f.control_points[0] >= 0 {
            out.push_str(&format!(", {} control points", f.control_points[0]));
            if f.control_points[1] >= 0 {
                out.push_str(&format!(" x {}", f.control_points[1]));
            }
        }
        if f.faces > 0 {
            out.push_str(&format!(", {} faces", f.faces));
        }
        if f.closed[0] {
            out.push_str(", closed");
        }
        if f.solid {
            out.push_str(", solid");
        }
        let e = f.extents;
        out.push_str(&format!(
            ", extents ({:.3}, {:.3}, {:.3}) to ({:.3}, {:.3}, {:.3}); {}",
            e[0],
            e[1],
            e[2],
            e[3],
            e[4],
            e[5],
            match r.representation {
                hd::properties::Representation::ExactMaster => "exact (OCCT master)",
                hd::properties::Representation::Exact => "exact",
                hd::properties::Representation::Mesh => "mesh",
                hd::properties::Representation::MeshDerived => "faceted (mesh-derived)",
                hd::properties::Representation::MissingMaster =>
                    "its exact master is missing: the display is not the geometry \
                     (SaveAs a .3dm keeps it as it is; a .narwhal save refuses it)",
                hd::properties::Representation::Instance => "block instance",
                hd::properties::Representation::Other => "not geometry",
            }
        ));
        if let Some(note) = geometry_note(o) {
            out.push_str(&format!(
                "; {note} (a triangulated stand-in, no exact form)"
            ));
        }
        Ok(out)
    }
}

/// A note on what an object's geometry IS when the display is not the whole story:
/// a legacy stand-in (display triangles with no master to be the geometry) is
/// "faceted legacy geometry". None for ordinary geometry.
pub fn geometry_note(o: &hd::Object) -> Option<&'static str> {
    (o.master.is_none() && o.geometry.user_string(hd::DOCUMENT_FORM_KEY) == Some("triangulated"))
        .then_some("faceted legacy geometry")
}

/// The save refusals the user can act on, with the way out (OURS wording).
pub fn save_hint(error: &str, path: &Path) -> String {
    if error.contains("save it as .narwhal") {
        return format!(
            "{error}. To keep the exact solid, type: SaveAs {}",
            path.with_extension("narwhal").display()
        );
    }
    if error.contains("claims an exact master but none is registered") {
        return format!(
            "{error}. Its exact master is missing (What shows it): type SaveAs {} to keep it as it is, or delete it",
            path.with_extension("3dm").display()
        );
    }
    error.to_string()
}

fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// `.narwhal` (the app's package: OCCT masters byte for byte) or else `.3dm` (masters
/// travel as their recipe and the triangulated proxy, as the app writes them).
pub(crate) fn is_narwhal(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("narwhal"))
}

fn curve(c: &hd::display::NurbsCurve) -> NurbsCurve {
    NurbsCurve {
        order: c.order,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
        rational: c.rational,
    }
}

/// The same curve run backwards (exact: reversed CVs, mirrored knots).
pub fn reversed(c: &NurbsCurve) -> NurbsCurve {
    let (a, b) = (c.knots[0], c.knots[c.knots.len() - 1]);
    let cvs = c.cvs.chunks(4).rev().flatten().copied().collect();
    NurbsCurve {
        order: c.order,
        knots: c.knots.iter().rev().map(|k| a + b - k).collect(),
        cvs,
        rational: c.rational,
    }
}

fn surface(s: &hd::display::NurbsSurface) -> NurbsSurface {
    NurbsSurface {
        order: s.order,
        count: s.count,
        knots: s.knots.clone(),
        cvs: s.cvs.clone(),
        rational: s.rational,
    }
}

/// The display geometry of one authority object, from host_document's decoder. `None`
/// for what the host does not draw (point clouds, unsupported classes).
pub fn display_of(doc: &hd::Document, id: hd::Id) -> Result<Option<Geometry>, String> {
    // An OCCT master is the geometry: when an object has one it is what is drawn. Its
    // recipe (how it was built, which the edit commands compose) is the display source
    // only while it rebuilds exactly that master; a recipe that disagrees with the master
    // loses. Without a master, the recipe; never the triangulated proxy.
    if let Some(o) = doc.object(id) {
        match (&o.master, o.geometry.recipe()) {
            (Some(m), Some(recipe)) if rebuilds_cached(recipe, m) => {
                return Ok(Some(Geometry::Solid(crate::exact::Source::Recipe(
                    recipe.to_string(),
                ))));
            }
            (Some(m), _) => {
                return Ok(Some(Geometry::Solid(crate::exact::Source::Master(
                    m.bintools.to_vec(),
                ))));
            }
            (None, Some(recipe)) => {
                return Ok(Some(Geometry::Solid(crate::exact::Source::Recipe(
                    recipe.to_string(),
                ))));
            }
            (None, None) => {}
        }
    }
    if doc
        .object(id)
        .is_some_and(|o| o.geometry.instance.is_some())
    {
        let mut parts = Vec::new();
        // A member with an exact OCCT master (or recipe) is carried as that exact solid,
        // transformed exactly by the placement: its snaps and sub-objects are its real
        // topology, never the triangulated proxy's.
        for (m, member, color) in doc.instance_members(id).map_err(err)? {
            if let Some(mut g) = display_of(doc, member)? {
                crate::geom::transform(&mut g, &m)?;
                parts.push((g, color));
            }
        }
        return Ok(Some(Geometry::Instance(parts)));
    }
    if doc
        .object(id)
        .is_some_and(|o| o.geometry.class == "ON_SubD")
    {
        // openNURBS gives a SubD no brep form: it is drawn from its control cage. One the
        // cage cannot hold is not drawn; `Authority::open_reported` says why.
        return Ok(subd_display(doc, id).ok());
    }
    let d = doc.display(id).map_err(err)?;
    if let hd::display::DisplayGeometry::Hatch { plane, loops } = &d {
        if let Some(g) = hatch_pattern_display(doc, id, *plane, loops) {
            return Ok(Some(g));
        }
    }
    // A clipping plane shows its name as its Label attribute says (None / Dot / Text).
    if let (hd::display::DisplayGeometry::ClippingPlane(c), Some(o)) = (&d, doc.object(id)) {
        return Ok(Some(crate::special::labelled_clipping_plane_widget(
            c,
            &o.attributes.name,
            o.attributes.clip_label,
        )));
    }
    Ok(from_display(d))
}

/// SubD object `id` as drawn: its cage's limit surface.
fn subd_display(doc: &hd::Document, id: hd::Id) -> Result<Geometry, String> {
    let read = doc.subd_cage(id).map_err(err)?;
    let mesh = narwhal_subd_core::display_mesh(&read.cage).map_err(|e| e.to_string())?;
    Ok(Geometry::SubD(std::sync::Arc::new(mesh)))
}

/// A hatch whose pattern is a lines pattern, as drawn (display only): its boundary loops
/// as the exact curves, and the pattern's lines clipped to the hatch's regions
/// (narwhal_pure_core `generate_pattern_lines`: exact line/boundary intersections, the
/// regions by even-odd parity) as straight edges -- no fill. None: a Solid (or
/// unreadable) pattern, drawn filled by `from_display`. The document keeps only the exact
/// loops and the pattern's settings; these lines are never saved or measured.
fn hatch_pattern_display(
    doc: &hd::Document,
    id: hd::Id,
    plane: [[f64; 3]; 3],
    loops: &[(bool, hd::display::NurbsCurve)],
) -> Option<Geometry> {
    use narwhal_pure_core::hatch as ph;
    let info = doc.annotation_info(id).ok()?;
    let settings = info.hatch?;
    // The pattern's base point (HatchBase), else the plane origin.
    let base = info.points.first().copied().unwrap_or(plane[0]);
    let pattern = doc
        .hatch_patterns()
        .iter()
        .find(|p| p.id == settings.pattern)?;
    if pattern.solid || pattern.lines.is_empty() || loops.is_empty() {
        return None;
    }
    let curves: Vec<NurbsCurve> = loops.iter().map(|(_, c)| curve(c)).collect();
    let segments = hatch_pattern_lines(
        plane,
        &curves,
        &pattern
            .lines
            .iter()
            .map(|l| ph::HatchLineDefinition {
                angle_radians: l.angle,
                base_point: l.base,
                offset: l.offset,
                dashes: l.dashes.clone(),
            })
            .collect::<Vec<_>>(),
        // MEASURED (commands/hatch.htm#HatchScale): model viewports draw the pattern at
        // the document's model space hatch scale when hatch scaling is enabled.
        settings.scale * doc.model_hatch_scale(),
        settings.rotation,
        base,
    )
    .ok()?;
    // A pattern line that runs ALONG a boundary (a grid line on a square's edge) is
    // dropped: the clip leaves stray pieces of it, and the boundary is drawn anyway.
    let rims: Vec<Vec<[f64; 3]>> = curves
        .iter()
        .map(|c| crate::tess::sample_curve(c, 0.0))
        .collect();
    let on_rim = |q: [f64; 3]| {
        rims.iter().any(|r| {
            r.windows(2).any(|w| {
                let (a, b) = (w[0], w[1]);
                let ab = [0, 1, 2].map(|i| b[i] - a[i]);
                let aq = [0, 1, 2].map(|i| q[i] - a[i]);
                let l2: f64 = ab.iter().map(|v| v * v).sum();
                let t = if l2 > 0.0 {
                    ((0..3).map(|i| ab[i] * aq[i]).sum::<f64>() / l2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let d2: f64 = (0..3).map(|i| (aq[i] - t * ab[i]).powi(2)).sum();
                d2 <= 1e-18 * (1.0 + l2)
            })
        })
    };
    let mut edges = curves.clone();
    edges.extend(
        segments
            .into_iter()
            .filter(|(a, b)| !on_rim([0, 1, 2].map(|i| (a[i] + b[i]) / 2.0)))
            .map(|(a, b)| crate::edit::line_curve(a, b)),
    );
    Some(Geometry::Brep {
        faces: Vec::new(),
        edges,
    })
}

/// The pattern lines (`lines`, at `scale` and `rotation` radians about the pattern base
/// point `base`, world, on the plane) clipped to the region the exact loops bound in `plane` (origin, x, y).
pub(crate) fn hatch_pattern_lines(
    plane: [[f64; 3]; 3],
    loops: &[NurbsCurve],
    lines: &[narwhal_pure_core::hatch::HatchLineDefinition],
    scale: f64,
    rotation: f64,
    base: [f64; 3],
) -> Result<Vec<narwhal_pure_core::hatch::PatternLineSegment3d>, String> {
    use narwhal_pure_core::hatch as ph;
    let [o, x, y] = plane;
    let z = [
        x[1] * y[2] - x[2] * y[1],
        x[2] * y[0] - x[0] * y[2],
        x[0] * y[1] - x[1] * y[0],
    ];
    let frame = ph::PlaneFrame {
        origin: o,
        x_axis: x,
        y_axis: y,
        z_axis: z,
    };
    let hl = |c: &NurbsCurve| ph::HatchLoop {
        curve: ph::ExactCurve3d::nurbs(c.order, c.rational, c.knots.clone(), c.cvs.clone()),
        plane: frame,
    };
    let (first, rest) = loops.split_first().ok_or("a hatch has no loops")?;
    let name = "display";
    let mut table = ph::HatchPatternTable::new_empty();
    let mut id = [0u8; 16];
    id[0] = 1;
    table
        .add_pattern(
            id,
            ph::HatchPattern {
                name: name.into(),
                description: String::new(),
                fill_kind: ph::HatchFillKind::Pattern,
                lines: lines.to_vec(),
            },
        )
        .map_err(|e| format!("{e:?}"))?;
    let hatch = ph::HatchObject {
        plane: frame,
        // One region of every loop: the clipping is even-odd over all the boundaries,
        // so disjoint loops, holes and islands all clip as the fill would.
        regions: vec![ph::HatchRegion {
            outer: hl(first),
            holes: rest.iter().map(hl).collect(),
        }],
        pattern_name: name.into(),
        fill_kind: ph::HatchFillKind::Pattern,
        pattern_scale: scale,
        pattern_rotation: rotation,
        base_point: base,
        show_boundary: false,
    };
    hatch
        .generate_pattern_lines(&table)
        .map_err(|e| format!("{e:?}"))
}

/// OURS: dimension text precision (decimal places) until DimStyle precision is read.
pub const DIMENSION_DECIMALS: usize = 2;

/// An annotation's line work and text (host_document's decoded annotation):
/// a leader is its polyline with the text at its last point; a linear dimension draws
/// its two extension lines (definition point to arrow point) and the dimension line,
/// its "<>" text replaced by the measurement at the text point; text and other
/// dimensions are text at the plane origin / text point; a text dot at its centre.
pub fn annotation(a: &hd::display::Annotation) -> Geometry {
    use hd::annotation::{AnnotationKind as I, DimensionKind as D};
    use hd::display::AnnotationKind as K;
    type P3 = crate::tess::P3;
    let p = &a.points;
    let info = a.info.as_ref();
    let text = match (info, a.measurement) {
        // The document's displayed text (a dimension's measurement in its units).
        (Some(i), _) if !i.display_text.is_empty() || i.text.is_empty() => i.display_text.clone(),
        (_, Some(m)) if a.text.contains("<>") || a.text.is_empty() => {
            let v = format!("{m:.DIMENSION_DECIMALS$}");
            if a.text.is_empty() {
                v
            } else {
                a.text.replace("<>", &v)
            }
        }
        _ => a.text.clone(),
    };
    let sub = |a: P3, b: P3| [0, 1, 2].map(|i| a[i] - b[i]);
    let len = |d: P3| (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let unit = |d: P3| {
        let l = len(d);
        (l > 1e-12).then(|| d.map(|v| v / l))
    };
    let cross = |x: P3, y: P3| {
        [
            x[1] * y[2] - x[2] * y[1],
            x[2] * y[0] - x[0] * y[2],
            x[0] * y[1] - x[1] * y[0],
        ]
    };
    let n = cross(a.plane[1], a.plane[2]);
    // OURS when the document gives no size: 1 unit.
    let size = info.map_or(1.0, |i| i.arrow_size * i.model_scale);
    // An open arrowhead at `tip` pointing away from `from`, in the annotation plane,
    // `size` long, 15 degrees each side. OURS: the open shape.
    let arrow = |tip: P3, from: P3| -> Vec<P3> {
        let Some(d) = unit(sub(from, tip)) else {
            return Vec::new();
        };
        let side = cross(n, d);
        let (c, s) = (15f64.to_radians().cos(), 15f64.to_radians().sin());
        let wing = |k: f64| [0, 1, 2].map(|i| tip[i] + (d[i] * c + side[i] * s * k) * size);
        vec![wing(1.0), tip, wing(-1.0)]
    };
    // The arc about `c` of radius `r` in the (u, v) plane from angle t0 to t1.
    let arc = |c: P3, r: f64, u: P3, v: P3, t0: f64, t1: f64| -> Vec<P3> {
        let k = ((t1 - t0).abs() / 5f64.to_radians()).ceil().max(2.0) as usize;
        (0..=k)
            .map(|j| {
                let t = t0 + (t1 - t0) * j as f64 / k as f64;
                [0, 1, 2].map(|i| c[i] + r * (u[i] * t.cos() + v[i] * t.sin()))
            })
            .collect()
    };
    let kind = info.map(|i| i.kind);
    let (lines, at) = match (a.kind, kind) {
        (K::Leader, _) if p.len() >= 2 => (vec![p.clone(), arrow(p[0], p[1])], p.last().copied()),
        (K::Leader, _) => (vec![p.clone()], p.last().copied()),
        (K::LinearDimension, _) if p.len() >= 6 => (
            vec![
                vec![p[0], p[2]],
                vec![p[1], p[3]],
                vec![p[2], p[3]],
                arrow(p[2], p[3]),
                arrow(p[3], p[2]),
            ],
            Some(p[5]),
        ),
        // centre, ray points, arrow points (on the arc), dimension-line point, text.
        (_, Some(I::Dimension(D::Angular))) => {
            let q = &info.expect("kind").points;
            match (q.len() >= 7).then(|| unit(sub(q[3], q[0]))).flatten() {
                Some(u) => {
                    let c = q[0];
                    let r = len(sub(q[5], c));
                    let v = cross(n, u);
                    let ang = |p: P3| {
                        let d = sub(p, c);
                        let (x, y) = (
                            d[0] * u[0] + d[1] * u[1] + d[2] * u[2],
                            d[0] * v[0] + d[1] * v[1] + d[2] * v[2],
                        );
                        y.atan2(x)
                    };
                    let (t1, tm) = (ang(q[4]), ang(q[5]));
                    // Sweep from the first arrow (angle 0) to the second through the
                    // dimension-line point.
                    let norm = |t: f64| t.rem_euclid(std::f64::consts::TAU);
                    let t1 = if norm(tm) <= norm(t1) {
                        norm(t1)
                    } else {
                        norm(t1) - std::f64::consts::TAU
                    };
                    let arc_pts = arc(c, r, u, v, 0.0, t1);
                    let m = arc_pts.len();
                    let mut l = vec![vec![q[1], q[3]], vec![q[2], q[4]]];
                    l.push(arrow(arc_pts[0], arc_pts[1]));
                    l.push(arrow(arc_pts[m - 1], arc_pts[m - 2]));
                    l.push(arc_pts);
                    (l, Some(q[6]))
                }
                _ => (Vec::new(), q.last().copied()),
            }
        }
        // centre, radius point, dimension-line point, knee.
        (_, Some(I::Dimension(d @ (D::Radius | D::Diameter)))) => {
            let q = &info.expect("kind").points;
            if q.len() >= 4 {
                let (c, r, dl, knee) = (q[0], q[1], q[2], q[3]);
                // Without a knee (it sits on the radius point) the arrow follows the
                // dimension line.
                let from = if len(sub(knee, r)) > 1e-9 { knee } else { dl };
                let mut l = vec![vec![r, knee, dl], arrow(r, from)];
                if d == D::Diameter {
                    let opp = [0, 1, 2].map(|i| 2.0 * c[i] - r[i]);
                    l.push(vec![opp, r]);
                    l.push(arrow(opp, r));
                }
                (l, Some(dl))
            } else {
                (Vec::new(), q.last().copied())
            }
        }
        // base, defining point, leader point, kink 1, kink 2.
        (_, Some(I::Dimension(D::Ordinate))) => {
            let q = &info.expect("kind").points;
            if q.len() >= 5 {
                (vec![vec![q[1], q[3], q[4], q[2]]], Some(q[2]))
            } else {
                (Vec::new(), q.last().copied())
            }
        }
        (K::Text, _) => (Vec::new(), Some(a.plane[0])),
        (K::LinearDimension | K::OtherDimension | K::TextDot, _) => (Vec::new(), p.last().copied()),
    };
    // The text in its plane at its height: a text or leader left/top at its anchor,
    // a dimension's centred on its text point along the dimension. OURS: the placement.
    let (strokes, mask) = match (info, at) {
        (Some(i), Some(q)) if !text.is_empty() && i.text_height > 0.0 => {
            let h = i.text_height * i.model_scale;
            let mut x = unit(i.plane.x_axis).unwrap_or([1.0, 0.0, 0.0]);
            if a.kind == K::LinearDimension && p.len() >= 4 {
                if let Some(d) = unit(sub(p[3], p[2])) {
                    // Read left to right along the dimension line.
                    x = if d[0] + d[1] + d[2] < 0.0 {
                        d.map(|v| -v)
                    } else {
                        d
                    };
                }
            }
            let y = unit(cross(n, x)).unwrap_or(i.plane.y_axis);
            let rows = text.lines().count().max(1) as f64;
            let w = text
                .lines()
                .map(|l| crate::strokefont::width(l, h))
                .fold(0.0, f64::max);
            let (du, dv) = match i.kind {
                I::Text => (0.0, -h),
                I::Leader => (h * 0.5, -h * 0.5),
                _ => (
                    -w / 2.0,
                    ((rows - 1.0) * crate::strokefont::LINE_SPACING * h - h) / 2.0,
                ),
            };
            let start = [0, 1, 2].map(|k| q[k] + x[k] * du + y[k] * dv);
            let strokes = crate::strokefont::strokes(&text, start, x, y, h);
            // The letters stand on their baselines: the text is `h` over the first one and
            // ends at the last one.
            let mask = (i.mask.on && !strokes.is_empty()).then(|| {
                let m = i.mask.margin;
                let (left, right) = (-m, w + m);
                let bottom = -(rows - 1.0) * crate::strokefont::LINE_SPACING * h - m;
                let top = h + m;
                let corner = |u: f64, v: f64| [0, 1, 2].map(|k| start[k] + x[k] * u + y[k] * v);
                Box::new(TextMask {
                    corners: [
                        corner(left, bottom),
                        corner(right, bottom),
                        corner(right, top),
                        corner(left, top),
                    ],
                    color: i.mask.color,
                })
            });
            (strokes, mask)
        }
        _ => (Vec::new(), None),
    };
    Geometry::Annotation {
        lines: lines.into_iter().filter(|l| l.len() >= 2).collect(),
        text: at.filter(|_| !text.is_empty()).map(|q| (q, text)),
        strokes,
        mask,
    }
}

/// host_document's display geometry as the host draws it (None: not drawn yet).
pub(crate) fn from_display(d: hd::display::DisplayGeometry) -> Option<Geometry> {
    use hd::display::{DisplayGeometry as D, LoopKind};
    match d {
        D::Curve(c) => Some(Geometry::Curve(curve(&c))),
        D::Point(p) => Some(Geometry::Point(p)),
        // Drawn on its page (`crate::page_view`).
        D::Detail(_) => None,
        D::Mesh {
            vertices,
            triangles,
        } => Some(Geometry::Mesh {
            vertices,
            triangles,
        }),
        D::Surface(s) => Some(Geometry::Brep {
            faces: vec![Face {
                surface: surface(&s),
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }),
        D::Brep { faces, edges } => {
            let edges: Vec<NurbsCurve> = edges.iter().map(curve).collect();
            // A face's loops of one kind, each as its 3-D edges in trim order.
            let lp = |f: &hd::display::Face, kind: LoopKind| -> Vec<Vec<NurbsCurve>> {
                f.loops
                    .iter()
                    .filter(|l| l.kind == kind)
                    .map(|l| {
                        l.trims
                            .iter()
                            .filter_map(|t| {
                                let e = edges.get(t.edge?)?;
                                Some(if t.edge_reversed {
                                    reversed(e)
                                } else {
                                    e.clone()
                                })
                            })
                            .collect()
                    })
                    .collect()
            };
            let faces = faces
                .iter()
                .map(|f| Face {
                    surface: surface(&f.surface),
                    planar: f.planar,
                    outer_loop: lp(f, LoopKind::Outer).into_iter().flatten().collect(),
                    inner_loops: lp(f, LoopKind::Inner),
                    uv_loops: f
                        .loops
                        .iter()
                        .filter(|l| l.kind == LoopKind::Outer)
                        .chain(f.loops.iter().filter(|l| l.kind == LoopKind::Inner))
                        .map(|l| l.trims.iter().map(|t| curve(&t.curve)).collect())
                        .collect(),
                })
                .collect();
            Some(Geometry::Brep { faces, edges })
        }
        // Annotations (text, dimensions, leaders) are not drawn by the host yet.
        D::Annotation(a) => Some(annotation(&a)),
        D::Hatch { plane, loops } => Some(hatch(plane, &loops)),
        D::Points(p) => Some(Geometry::Points(p)),
        D::ClippingPlane(c) => Some(crate::special::clipping_plane_widget(&c)),
        D::Light(l) => Some(crate::special::light_widget(&l)),
        D::Unsupported(_) => None,
    }
}

/// A hatch as drawn: one planar face per outer loop with the inner loops inside it
/// as holes (the fill), and every loop as an edge. The loops stay the exact curves;
/// the face's degree-1 surface only spans them so the renderer can fill it.
fn hatch(plane: [[f64; 3]; 3], loops: &[(bool, hd::display::NurbsCurve)]) -> Geometry {
    let [o, x, y] = plane;
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let uv = |p: [f64; 3]| {
        let d = [p[0] - o[0], p[1] - o[1], p[2] - o[2]];
        [dot(d, x), dot(d, y)]
    };
    let curves: Vec<(bool, NurbsCurve)> = loops.iter().map(|(b, c)| (*b, curve(c))).collect();
    // A loop's control polygon in the plane (it bounds the curve: convex hull).
    let poly = |c: &NurbsCurve| -> Vec<[f64; 2]> {
        c.cvs
            .chunks_exact(4)
            .map(|h| uv([h[0] / h[3], h[1] / h[3], h[2] / h[3]]))
            .collect()
    };
    let inside = |q: [f64; 2], pg: &[[f64; 2]]| {
        let mut odd = false;
        for i in 0..pg.len() {
            let (a, b) = (pg[i], pg[(i + 1) % pg.len()]);
            if (a[1] > q[1]) != (b[1] > q[1])
                && q[0] < a[0] + (q[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
            {
                odd = !odd;
            }
        }
        odd
    };
    let mut faces = Vec::new();
    for (_, c) in curves.iter().filter(|(b, _)| *b) {
        let pg = poly(c);
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for q in &pg {
            for i in 0..2 {
                lo[i] = lo[i].min(q[i]);
                hi[i] = hi[i].max(q[i]);
            }
        }
        let at = |u: f64, v: f64| [0, 1, 2].map(|i| o[i] + u * x[i] + v * y[i]);
        let mut cvs = Vec::new();
        for (u, v) in [
            (lo[0], lo[1]),
            (lo[0], hi[1]),
            (hi[0], lo[1]),
            (hi[0], hi[1]),
        ] {
            let p = at(u, v);
            cvs.extend([p[0], p[1], p[2], 1.0]);
        }
        let inner_loops = curves
            .iter()
            .filter(|(b, h)| !*b && poly(h).first().is_some_and(|q| inside(*q, &pg)))
            .map(|(_, h)| vec![h.clone()])
            .collect();
        faces.push(Face {
            surface: NurbsSurface {
                order: [2, 2],
                count: [2, 2],
                knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
                cvs,
                rational: false,
            },
            planar: true,
            outer_loop: vec![c.clone()],
            inner_loops,
            uv_loops: Vec::new(),
        });
    }
    Geometry::Brep {
        faces,
        edges: curves.into_iter().map(|(_, c)| c).collect(),
    }
}

/// MEASURED (Layers help: turning a parent layer off turns off its sublayers):
/// a layer shows only when it and every parent layer are on.
pub fn layer_shown(doc: &hd::Document, mut id: hd::Id) -> bool {
    for _ in 0..64 {
        match doc.layer(id) {
            None => return true,
            Some(l) if !l.visible => return false,
            Some(l) if l.parent == hd::Id::NIL => return true,
            Some(l) => id = l.parent,
        }
    }
    true
}

/// [`crate::exact::rebuilds`], remembered per (master digest, recipe) so the replay runs
/// once per change, not on every decode. Bounded: cleared past 4096 entries.
fn rebuilds_cached(recipe: &str, m: &hd::Master) -> bool {
    rebuilds_seen(recipe, m, None)
}

/// [`rebuilds_cached`]; `known`: the answer is already known (a master just replayed
/// from this very recipe rebuilds it by construction) and is only recorded.
fn rebuilds_seen(recipe: &str, m: &hd::Master, known: Option<bool>) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Seen = HashMap<([u8; 32], String), bool>;
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    if let Some(v) = known {
        if let Ok(mut g) = SEEN.get_or_init(Default::default).lock() {
            if g.len() >= 4096 {
                g.clear();
            }
            g.insert((m.sha256, recipe.to_string()), v);
        }
        return v;
    }
    let key = (m.sha256, recipe.to_string());
    let seen = SEEN.get_or_init(Default::default);
    if let Some(&v) = seen.lock().ok().and_then(|g| g.get(&key).copied()).as_ref() {
        return v;
    }
    let v = crate::exact::rebuilds(recipe, &m.bintools);
    if let Ok(mut g) = seen.lock() {
        if g.len() >= 4096 {
            g.clear();
        }
        g.insert(key, v);
    }
    REPLAYS.with(|n| n.set(n.get() + 1));
    v
}

/// The display cache for a whole authority document, in document order.
pub fn display_cache(doc: &hd::Document) -> Result<crate::document::Document, String> {
    display_cache_of(doc, None)
}

/// [`display_cache`], with only the objects on `page` ([`Authority::page`]).
pub fn display_cache_of(
    doc: &hd::Document,
    page: Option<hd::Id>,
) -> Result<crate::document::Document, String> {
    display_cache_swapped(doc, page, false)
}

/// [`display_cache_of`]; with `swap_hidden` the hidden objects are displayed and the
/// normally visible ones are not. DOCS (reference help ShowSelected: "All hidden objects
/// temporarily display and normally visible objects are hidden") -- the display while
/// ShowSelected asks for objects, so a hidden object can be clicked.
pub fn display_cache_swapped(
    doc: &hd::Document,
    page: Option<hd::Id>,
    swap_hidden: bool,
) -> Result<crate::document::Document, String> {
    let mut out = crate::document::Document::default();
    let mut masters = std::collections::HashMap::new();
    for &id in doc.object_ids() {
        let Some(shown) = display_object_swapped(doc, id, page, swap_hidden)? else {
            continue;
        };
        // `display_of` gives the recipe of an object with a master only when the recipe
        // builds that very master.
        if let Geometry::Solid(crate::exact::Source::Recipe(recipe)) = &shown.geometry {
            if let Some(m) = doc.object(id).and_then(|o| o.master.as_ref()) {
                masters.insert(recipe.clone(), m.bintools.clone());
            }
        }
        out.objects.push(shown);
    }
    out.masters = std::sync::Arc::new(masters);
    out.locked = locked_ids(doc, &out);
    out.pictures = pictures(doc, &out, &Default::default(), &Default::default());
    out.render_colors = render_colors(doc, &out);
    out.draw_order = draw_orders(doc, &out);
    crate::special::collect(doc, &mut out);
    out.display_modes = display_modes(doc, &out);
    Ok(out)
}

/// The Picture objects among `shown`: the image each object's material names (embedded
/// in the document) on its rectangle. Unchanged objects keep `before`'s decode. An image
/// the host cannot decode (not PNG or JPEG) is left out; its rectangle draws in its material.
pub fn pictures(
    doc: &hd::Document,
    shown: &crate::document::Document,
    before: &std::collections::BTreeMap<[u8; 16], std::sync::Arc<crate::document::Picture>>,
    changed: &std::collections::HashSet<[u8; 16]>,
) -> std::collections::BTreeMap<[u8; 16], std::sync::Arc<crate::document::Picture>> {
    let mut out = std::collections::BTreeMap::new();
    for o in &shown.objects {
        if let Some(p) = before.get(&o.id).filter(|_| !changed.contains(&o.id)) {
            out.insert(o.id, p.clone());
            continue;
        }
        let Geometry::Brep { faces, .. } = &o.geometry else {
            continue;
        };
        let [f] = faces.as_slice() else { continue };
        let s = &f.surface;
        if s.count != [2, 2] || s.order != [2, 2] {
            continue;
        }
        let Ok(Some((_, bytes))) = doc.picture_image(hd::Id(o.id)) else {
            continue;
        };
        let Ok((width, height, rgba)) = crate::document::decode_image(bytes) else {
            continue;
        };
        let cv = |k: usize| {
            let h = &s.cvs[k * 4..k * 4 + 4];
            [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
        };
        // u-major: (s, t) = (0,0), (0,1), (1,0), (1,1) are CVs 0, 1, 2, 3.
        let corners = [cv(0), cv(2), cv(3), cv(1)];
        out.insert(
            o.id,
            std::sync::Arc::new(crate::document::Picture {
                corners,
                width,
                height,
                rgba,
            }),
        );
    }
    out
}

/// MEASURED (Layers help: locking a parent layer locks its sublayers): a layer is
/// locked when it or any parent layer is.
pub fn layer_locked(doc: &hd::Document, mut id: hd::Id) -> bool {
    for _ in 0..64 {
        match doc.layer(id) {
            None => return false,
            Some(l) if l.locked => return true,
            Some(l) if l.parent == hd::Id::NIL => return false,
            Some(l) => id = l.parent,
        }
    }
    false
}

/// The displayed objects that are locked: object mode locked (openNURBS
/// `ON::locked_object` = 2) or on a locked layer.
pub fn locked_ids(
    doc: &hd::Document,
    shown: &crate::document::Document,
) -> std::collections::BTreeSet<[u8; 16]> {
    shown
        .objects
        .iter()
        .filter(|o| {
            doc.object(hd::Id(o.id))
                .is_some_and(|x| x.attributes.mode == 2 || layer_locked(doc, x.attributes.layer))
        })
        .map(|o| o.id)
        .collect()
}

thread_local! {
    /// Objects decoded for display on this thread (tests measure incremental refresh).
    pub static DECODED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Recipe-vs-master replays run on this thread (the check is cached).
    pub static REPLAYS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Shown objects the host cannot draw yet, by openNURBS class, each by name (see
    /// [`take_undrawn`]).
    static UNDRAWN: std::cell::RefCell<std::collections::BTreeMap<String, Vec<String>>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// The objects decoded on this thread since the last call that could not be drawn
/// (point clouds, unsupported classes), by class, each by name (its id when unnamed).
/// Never silently dropped: the app reports them.
pub fn take_undrawn() -> Vec<(String, Vec<String>)> {
    UNDRAWN.with(|u| std::mem::take(&mut *u.borrow_mut()).into_iter().collect())
}

/// How many undrawn objects of one class the report names (OURS: a readable line).
pub const UNDRAWN_NAMED: usize = 5;

/// The report for [`take_undrawn`]: count and class, then the objects by name (the
/// first [`UNDRAWN_NAMED`] of each class). None: everything was drawn.
pub fn undrawn_message(counts: &[(String, Vec<String>)]) -> Option<String> {
    (!counts.is_empty()).then(|| {
        let list: Vec<String> = counts
            .iter()
            .map(|(c, names)| {
                let mut shown: Vec<&str> = names
                    .iter()
                    .take(UNDRAWN_NAMED)
                    .map(String::as_str)
                    .collect();
                let more = names.len().saturating_sub(UNDRAWN_NAMED);
                let tail = format!("{more} more");
                if more > 0 {
                    shown.push(&tail);
                }
                format!("{} {c} ({})", names.len(), shown.join(", "))
            })
            .collect();
        format!(
            "Not drawn (not supported by the native host yet): {}",
            list.join(", ")
        )
    })
}

/// One object as displayed: `None` when hidden (itself or its layers) or not drawable.
pub fn display_object(doc: &hd::Document, id: hd::Id) -> Result<Option<Object>, String> {
    display_object_of(doc, id, None)
}

/// [`display_object`]; with a `page` ([`Authority::page`]) an object is displayed when it is
/// on that layer, and not by what is on or off.
fn display_object_of(
    doc: &hd::Document,
    id: hd::Id,
    page: Option<hd::Id>,
) -> Result<Option<Object>, String> {
    display_object_swapped(doc, id, page, false)
}

/// [`display_object_of`]; with `swap_hidden` a hidden object is displayed and a
/// normally visible one is not ([`display_cache_swapped`]).
fn display_object_swapped(
    doc: &hd::Document,
    id: hd::Id,
    page: Option<hd::Id>,
    swap_hidden: bool,
) -> Result<Option<Object>, String> {
    let Some(o) = doc.object(id) else {
        return Ok(None);
    };
    let a = &o.attributes;
    // Hidden objects (ON::hidden_object mode or not visible) and objects on hidden
    // layers are not displayed.
    // Block definition members (ON::idef_object) draw only through their instances.
    let hidden = !a.visible || a.mode == hd::MODE_HIDDEN;
    if hidden != swap_hidden
        || a.mode == hd::MODE_BLOCK_MEMBER
        || !page.map_or_else(|| layer_shown(doc, a.layer), |p| p == a.layer)
    {
        return Ok(None);
    }
    // What is on a layout page is not in the model: a detail is drawn on its page.
    let on_page = doc.page_of(o).is_some();
    if on_page && o.geometry.class == "ON_DetailView" {
        return Ok(None);
    }
    DECODED.with(|n| n.set(n.get() + 1));
    let geometry = if on_page { None } else { display_of(doc, id)? };
    let Some(geometry) = geometry else {
        let name = if o.attributes.name.is_empty() {
            id.to_uuid_string()
        } else {
            format!("\"{}\"", o.attributes.name)
        };
        UNDRAWN.with(|u| {
            u.borrow_mut()
                .entry(match on_page {
                    true => "object on a layout page".to_string(),
                    false => o.geometry.class.clone(),
                })
                .or_default()
                .push(name)
        });
        return Ok(None);
    };
    // By layer / object / material / parent (host_document `object_color`; "by
    // parent" outside a block draws by layer).
    let mut color = doc.object_color(id, None).map_err(err)?;
    // OURS: shaded faces carry the render material's transparency as alpha.
    let clear = doc.object_transparency(id, None).map_err(err)?;
    color[3] = ((1.0 - clear) * 255.0).round() as u8;
    Ok(Some(Object {
        id: id.0,
        color,
        geometry,
    }))
}

/// Brings `shown` up to date by re-decoding only the objects the document reports
/// changed (`take_changed`); everything else is reused, in document order. Solids the
/// document does not hold (the history's overlay) are kept.
pub fn refresh_changed(
    doc: &mut hd::Document,
    shown: &mut crate::document::Document,
    page: Option<hd::Id>,
) -> Result<(), String> {
    let changed: std::collections::HashSet<[u8; 16]> =
        doc.take_changed().into_iter().map(|id| id.0).collect();
    let mut by: std::collections::HashMap<[u8; 16], Object> =
        shown.objects.drain(..).map(|o| (o.id, o)).collect();
    let mut out = Vec::with_capacity(doc.object_ids().len());
    for &id in doc.object_ids() {
        match by.remove(&id.0) {
            Some(o) if !changed.contains(&id.0) => out.push(o),
            _ if !changed.contains(&id.0) => {}
            _ => out.extend(display_object_of(doc, id, page)?),
        }
    }
    shown.objects = out;
    shown.locked = locked_ids(doc, shown);
    let before = std::mem::take(&mut shown.pictures);
    shown.pictures = pictures(doc, shown, &before, &changed);
    shown.render_colors = render_colors(doc, shown);
    shown.draw_order = draw_orders(doc, shown);
    crate::special::collect(doc, shown);
    shown.display_modes = display_modes(doc, shown);
    Ok(())
}

/// The draw order of each shown object that has one (not the default 0).
pub fn draw_orders(
    doc: &hd::Document,
    shown: &crate::document::Document,
) -> std::collections::BTreeMap<[u8; 16], i32> {
    shown
        .objects
        .iter()
        .filter_map(|o| {
            let order = doc.object(hd::Id(o.id))?.attributes.draw_order;
            (order != 0).then_some((o.id, order))
        })
        .collect()
}

/// The display modes of each shown object that has any of its own.
pub fn display_modes(
    doc: &hd::Document,
    shown: &crate::document::Document,
) -> std::collections::BTreeMap<[u8; 16], Vec<crate::document::ViewMode>> {
    (shown.objects.iter())
        .filter_map(|o| {
            let modes = &doc.object(hd::Id(o.id))?.attributes.display_modes;
            let modes: Vec<_> = modes.iter().map(|(v, m)| (v.0, m.0)).collect();
            (!modes.is_empty()).then_some((o.id, modes))
        })
        .collect()
}

/// The Rendered colour of each shown object with a render material (by its material
/// source): the material's diffuse colour with the display alpha. OURS (owner report:
/// Rendered ignored the object's colour).
pub fn render_colors(
    doc: &hd::Document,
    shown: &crate::document::Document,
) -> std::collections::BTreeMap<[u8; 16], [u8; 4]> {
    shown
        .objects
        .iter()
        .filter_map(|o| {
            let m = doc.object_material(hd::Id(o.id), None).ok().flatten()?;
            let [r, g, b, _] = m.diffuse;
            Some((o.id, [r, g, b, o.color[3]]))
        })
        .collect()
}

/// Stable document indices in tree preorder, with indentation depth. Row IDs remain
/// document indices, so rearranging the tree cannot retarget a panel edit.
pub fn layer_tree(doc: &hd::Document) -> Vec<(usize, usize)> {
    let layers = doc.layers();
    let ids: std::collections::HashSet<_> = layers.iter().map(|l| l.id).collect();
    let mut children: std::collections::HashMap<hd::Id, Vec<usize>> = Default::default();
    let mut roots = Vec::new();
    for (i, l) in layers.iter().enumerate() {
        if l.parent == hd::Id::NIL || !ids.contains(&l.parent) {
            roots.push(i);
        } else {
            children.entry(l.parent).or_default().push(i);
        }
    }
    let mut stack: Vec<_> = roots.into_iter().rev().map(|i| (i, 0)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::with_capacity(layers.len());
    while let Some((i, depth)) = stack.pop() {
        if !seen.insert(i) {
            continue;
        }
        rows.push((i, depth));
        if let Some(sub) = children.get(&layers[i].id) {
            stack.extend(sub.iter().rev().map(|i| (*i, depth + 1)));
        }
    }
    // Malformed imported cycles stay visible rather than disappearing from the panel.
    rows.extend(
        (0..layers.len())
            .filter(|i| !seen.contains(i))
            .map(|i| (i, 0)),
    );
    rows
}

/// Gives `o` an object mode. A file keeps hidden and not visible as one, so an object
/// that was hidden when it was read has to become visible again as well.
fn set_mode(o: &mut hd::Object, mode: u8) {
    o.attributes.mode = mode;
    o.attributes.visible = mode != hd::MODE_HIDDEN;
}

/// Row-major 4x4 taking world-XY at `base` onto `plane`'s axes at `to`
/// (rhino3dm `Transform.PlaneToPlane(Plane(base, Z), destination)`).
pub(crate) fn placement(base: [f64; 3], to: [f64; 3], plane: [[f64; 3]; 4]) -> [f64; 16] {
    let [_, x, y, z] = plane;
    let mut m = [0.0; 16];
    for i in 0..3 {
        m[i * 4] = x[i];
        m[i * 4 + 1] = y[i];
        m[i * 4 + 2] = z[i];
        m[i * 4 + 3] = to[i] - (x[i] * base[0] + y[i] * base[1] + z[i] * base[2]);
    }
    m[15] = 1.0;
    m
}

/// MEASURED import_commands.py `_summary`: "Imported <n> object(s) from <file name>", and
/// for a .3dm ": <count> <name lowercased>[s]" over the names its Open gives the file's
/// objects (`assign_app_names`), sorted by name.
pub fn import_summary(path: &Path, n: usize) -> String {
    let file = path.file_name().map_or_else(
        || path.display().to_string(),
        |f| f.to_string_lossy().into_owned(),
    );
    let mut msg = format!("Imported {n} object(s) from {file}");
    if has_ext(path, &["3dm"]) {
        if let Ok(mut source) = hd::Document::open_3dm(path) {
            source.assign_app_names();
            let mut kinds = std::collections::BTreeMap::<String, usize>::new();
            for id in source.object_ids() {
                if let Some(o) = source.object(*id) {
                    *kinds.entry(o.attributes.name.clone()).or_default() += 1;
                }
            }
            let what: Vec<String> = kinds
                .iter()
                .map(|(b, c)| format!("{c} {}{}", b.to_lowercase(), if *c != 1 { "s" } else { "" }))
                .collect();
            if !what.is_empty() {
                msg.push_str(": ");
                msg.push_str(&what.join(", "));
            }
        }
    }
    msg
}

#[cfg(test)]
mod import_tests {
    /// Import <file>.3dm prints today's message: the file's name (not its path) and the
    /// names the file's Open gives its objects, counted (import_commands `_summary`).
    #[test]
    fn import_3dm_reports_the_apps_summary() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nw-host-import-sum-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sum.3dm");
        narwhal_host_document::testing::write_fixture(&path).unwrap();
        let mut a = super::Authority::new().unwrap();
        let msg = a.import_message(&path).unwrap();
        let n = a.doc.object_ids().len();
        let head = format!("Imported {n} object(s) from sum.3dm: ");
        assert!(msg.starts_with(&head), "{msg}");
        assert!(
            msg.contains("1 box, 1 circle"),
            "sorted and lowercased: {msg}"
        );
        let mut total = 0;
        // the kinds end where `_summary` appends the notes (". " + "; ".join(notes))
        let kinds = msg[head.len()..].split(". ").next().unwrap();
        for part in kinds.split(", ") {
            let (c, name) = part.split_once(' ').unwrap();
            total += c.parse::<usize>().unwrap();
            assert_eq!(name, name.to_lowercase(), "{msg}");
        }
        assert_eq!(total, n, "{msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Import <file>.dxf goes through host_document's DXF import, ONE Undo step, and
    /// prints the app's message.
    #[test]
    fn dxf_import_reports_the_apps_message() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../host_document/tests/fixtures/dxf_import/mixed.dxf");
        let mut a = super::Authority::new().unwrap();
        let msg = a.import_message(&path).unwrap();
        assert!(
            msg.starts_with("Imported 7 object(s) from mixed.dxf: 2 arcs, 1 circle"),
            "{msg}"
        );
        assert_eq!(a.doc.object_ids().len(), 7);
        assert_eq!(a.doc.undo_count(), 1);
    }

    /// Imported objects take the app's `next_name(base)`: the base names the app's
    /// read_foreign planned (stored as names in the app fixtures) numbered per base for the
    /// session, so a second import continues the count (Line1 .. Line2).
    #[test]
    fn imports_name_objects_like_the_apps_next_name() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let fx = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../host_document/tests/fixtures");
        let mut h = crate::edit::History::default();
        h.authority = Some(super::Authority::new().unwrap());
        let mut want = Vec::new();
        let mut count = std::collections::HashMap::<String, u32>::new();
        for (file, app) in [
            ("dxf_import/mixed.dxf", "dxf_import/mixed.app.3dm"),
            ("vector_import/mixed.svg", "vector_import/mixed_svg.app.3dm"),
            ("dxf_import/mixed.dxf", "dxf_import/mixed.app.3dm"),
        ] {
            let app = narwhal_host_document::Document::open_3dm(&fx.join(app)).unwrap();
            for &id in app.object_ids() {
                let base = app.object(id).unwrap().attributes.name.clone();
                let n = count.entry(base.clone()).or_default();
                *n += 1;
                want.push(format!("{base}{n}"));
            }
            h.import_message(&fx.join(file)).unwrap();
        }
        // STL / OBJ: the app's read_foreign plans base "Mesh" (import_commands._read_stl/_obj)
        let dir = std::env::temp_dir().join(format!("nw-import-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stl = dir.join("t.stl");
        std::fs::write(&stl, "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid t\n").unwrap();
        let obj = dir.join("t.obj");
        std::fs::write(&obj, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        h.import_message(&stl).unwrap();
        h.import_message(&obj).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        want.extend(["Mesh1".to_string(), "Mesh2".to_string()]);
        let a = h.authority.as_ref().unwrap();
        let got: Vec<String> = a
            .doc
            .object_ids()
            .iter()
            .map(|id| a.doc.object(*id).unwrap().attributes.name.clone())
            .collect();
        assert!(want.contains(&"Line2".to_string()), "{want:?}");
        assert_eq!(got, want);
    }
}
