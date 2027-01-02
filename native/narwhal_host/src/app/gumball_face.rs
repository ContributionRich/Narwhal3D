// SPDX-License-Identifier: GPL-3.0-or-later
//! Ctrl-drag extrusion of ONE picked planar face with the Gumball (issue #70): the face is
//! swept by the drag as an exact prism, which is joined to its solid (outward) or cut from
//! it (inward). The solid stays the same object with its name and layer, airtight and with
//! a recipe when it had one, in ONE Undo step. `pure_core::gumball_extrude::plan_face_extrude`
//! gives the vector and the operation; this file reads the pick and runs the exact work.
//!
//! - Move arrow, or the extrude dot: along the arrow.
//! - Move-2D handle: along the drag in the handle's plane.
//! - Scale handle, whichever one: along the face's own outward normal, measured on that
//!   normal as it is drawn. An extrusion, not an offset: the sides stay straight.
//!
//! OURS: curved faces, several parts, a face picked together with objects, open
//! polysurfaces and meshes, directions in the face's plane, distances under the document
//! tolerance and results that are not one airtight solid are refused by name, and nothing
//! changes. The finished solid is selected; its faces are numbered anew, so none is picked.
use super::boolean_bg::{Built, Commit};
use super::push_pull::short;
use super::{App, Changed, GumDrag};
use crate::document::Geometry;
use crate::exact::{Prepared, Source, P3};
use narwhal_host_document as hd;
use narwhal_host_gumball::Mode;
use narwhal_host_select::PartKind;
use narwhal_pure_core::gumball_extrude as gx;
use serde_json::{json, Value};

/// A normal seen shorter than this (pixels for the Gumball's own length) gives no usable
/// distance on the screen.
const END_ON_PX: f64 = 4.0;
/// How exactly the Move-2D plane must match the face's for its handle to be refused.
const SAME_PLANE: f64 = 1e-9;

/// The picked face of a running extrude drag.
#[derive(Clone, Debug)]
pub(super) struct FaceDrag {
    id: [u8; 16],
    index: u32,
    normal: P3,
    /// The normal on the screen, from the Gumball's origin over `length` world units.
    on_screen: [[f64; 2]; 2],
    length: f64,
    /// The face as it is displayed, for the preview.
    triangles: Vec<[P3; 3]>,
}

/// The result, with a worker's prepared document object and display when it ran on one.
pub(super) type FaceMade = (Built, Vec<(Source, hd::PreparedObject)>, Option<Prepared>);

/// The last answer about the picked face: which pick, in which document revision.
pub(super) type Known = Option<((u128, u32, u64), Result<P3, String>)>;

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(v: P3) -> f64 {
    dot(v, v).sqrt()
}

/// What an extrude drag of a face goes along: the part of the command to change for other
/// readings of the Move-2D and Scale handles.
fn plan(mode: Mode, v: P3, normal: P3) -> Result<(P3, u32), String> {
    let mode = match mode {
        Mode::ExtrudePlane => gx::MODE_EXTRUDE_PLANE,
        Mode::ExtrudeScale => gx::MODE_EXTRUDE_SCALE,
        _ => gx::MODE_EXTRUDE_AXIS,
    };
    let tolerance = crate::commands::DOCUMENT_TOLERANCE;
    let distance = if mode == gx::MODE_EXTRUDE_SCALE {
        dot(v, normal)
    } else {
        length(v)
    };
    if distance.is_nan() || distance.abs() < tolerance {
        return Err("the distance must not be 0".into());
    }
    match gx::plan_face_extrude(mode, v, normal, distance) {
        Ok((v, op)) if dot(v, normal).abs() >= tolerance => Ok((v, op)),
        Ok(_) | Err(gx::ERR_IN_PLANE) => Err(in_plane()),
        Err(rc) => Err(format!("the drag gives no extrusion ({rc})")),
    }
}

fn in_plane() -> String {
    "the direction lies in the plane of the picked face".into()
}

impl App {
    /// The outward normal of the one picked face, or why it cannot be extruded. Read from
    /// the document's own master, once per pick and revision.
    pub(super) fn gumball_face_normal(&self) -> Result<P3, String> {
        let &[(obj, PartKind::Face, index)] = self.sel_parts.as_slice() else {
            return Err(if self.sel_parts.iter().all(|p| p.1 == PartKind::Face) {
                "extruding several faces at once is not implemented yet: pick one face".into()
            } else {
                "extruding edges and vertices is not implemented yet: pick one face".into()
            });
        };
        if !self.scene.selected.is_empty() {
            return Err("pick the face alone, without other objects".into());
        }
        let a = (self.history.authority.as_ref())
            .ok_or("no document: edits need the native document")?;
        let key = (obj, index, a.doc.revision());
        if let Some((k, known)) = self.gum_face.borrow().as_ref() {
            if *k == key {
                return known.clone();
            }
        }
        let read = || {
            let id = hd::Id(obj.to_le_bytes());
            let master = (a.doc.object(id))
                .and_then(|o| o.master.as_ref())
                .ok_or("only faces of exact solids can be extruded")?;
            if master.summary.get("airtight") != Some(&true.into()) {
                return Err("the polysurface is open: a closed solid is needed".to_string());
            }
            let plane = crate::exact::face_plane(&Source::Master(master.bintools.to_vec()), index)?;
            plane.map(|p| p[3]).ok_or_else(|| {
                "extruding a curved face is not implemented yet: pick a planar face".into()
            })
        };
        let answer = read();
        *self.gum_face.borrow_mut() = Some((key, answer.clone()));
        answer
    }

    /// The extrude dots show for a picked face that can be extruded.
    pub(super) fn gumball_face_available(&self) -> bool {
        self.sel_points.is_empty() && self.gumball_face_normal().is_ok()
    }

    /// An extrude press with sub-objects picked: the face it extrudes, or the refusal. None:
    /// another kind of drag, or whole objects.
    pub(super) fn gumball_face_press(
        &self,
        mode: Mode,
        axis: usize,
        view: usize,
        widget: &crate::gumball::Widget,
    ) -> Result<Option<FaceDrag>, String> {
        let extrudes = matches!(
            mode,
            Mode::ExtrudeAxis | Mode::ExtrudePlane | Mode::ExtrudeScale | Mode::ExtrudeOpen
        );
        if !extrudes || self.sel_parts.is_empty() {
            return Ok(None);
        }
        if mode == Mode::ExtrudeOpen {
            return Err("an open extrusion of a face is not implemented yet".into());
        }
        let normal = self.gumball_face_normal()?;
        let camera = &self.scene.views[view].camera;
        let (o, along) = (widget.frame.origin, widget.frame.axes[axis.min(2)]);
        let on = |p: P3| crate::snap::project(camera, p).map(|(x, y)| [x, y]);
        let tip = [0, 1, 2].map(|i| o[i] + normal[i] * widget.size);
        let behind = "the Gumball is behind the eye";
        let on_screen = [on(o).ok_or(behind)?, on(tip).ok_or(behind)?];
        match mode {
            Mode::ExtrudeAxis => {
                if dot(along, normal).abs() < SAME_PLANE {
                    return Err(in_plane());
                }
            }
            Mode::ExtrudePlane => {
                let across = [0, 1, 2].map(|i| along[i] - dot(along, normal) * normal[i]);
                if length(across) < SAME_PLANE {
                    return Err(in_plane());
                }
            }
            _ => {
                let [a, b] = on_screen;
                if (b[0] - a[0]).hypot(b[1] - a[1]) < END_ON_PX {
                    return Err("the face is seen straight on: turn the view to drag along \
                                its normal"
                        .into());
                }
            }
        }
        let (obj, _, index) = self.sel_parts[0];
        let parts = self.part_scene();
        let triangles = (self.part_object(obj))
            .and_then(|k| parts.objects.get(k))
            .and_then(|o| (o.parts.iter()).find(|p| p.kind == PartKind::Face && p.index == index))
            .map(|p| p.display.triangles.clone())
            .unwrap_or_default();
        Ok(Some(FaceDrag {
            id: obj.to_le_bytes(),
            index,
            normal,
            on_screen,
            length: widget.size,
            triangles,
        }))
    }

    /// The released drag: the exact work on the worker (inline outside a live session).
    pub(super) fn gumball_face_extrude(&mut self, g: GumDrag, face: FaceDrag) -> Changed {
        let planned = plan(g.drag.mode, g.extrude.unwrap_or_default(), face.normal);
        let (v, op) = match planned {
            Ok(p) => p,
            Err(e) => return self.gumball_face_refused(e),
        };
        let found = self.scene.doc.objects.iter().find(|o| o.id == face.id);
        let Some(Geometry::Solid(source)) = found.map(|o| &o.geometry) else {
            return self.gumball_face_refused("the picked object is gone".into());
        };
        let source = source.clone();
        let build = move || face_built(&source, face.index, v, op);
        if self.host_job_allowed()
            && self.spawn_exact_job(Box::new(build.clone()), Commit::GumballFace)
        {
            self.set_job_gumball(g);
            self.hud
                .cmd
                .message("Gumball: computing the exact extrusion... (Esc cancels)".to_string());
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        self.gumball_face_done(&g, build().map(|b| (b, Vec::new(), None)))
    }

    /// The exact work is done: the solid takes its new shape in ONE Undo step, with its
    /// name, layer and place in the document, or the refusal is said.
    pub(super) fn gumball_face_done(
        &mut self,
        g: &GumDrag,
        made: Result<FaceMade, String>,
    ) -> Changed {
        let Some(id) = g.face.as_ref().map(|f| f.id) else {
            return Changed::default();
        };
        let committed = made.and_then(|(built, prepared, display)| {
            let solid = built.made.into_iter().next().ok_or("no result")?;
            if let Some(d) = display {
                self.scene.exact.prefill(d);
            }
            let h = &mut self.history;
            let label = h.authority.as_ref().map(|a| a.edit_label.clone());
            if let Some(a) = h.authority.as_mut() {
                a.prepared_solids = prepared;
            }
            h.set_label(&format!("Gumball {}", g.label));
            let name = hd::Id(id);
            let names: Vec<String> = (self.scene.doc.objects.iter())
                .filter(|o| o.id == name.0)
                .map(|o| o.id_string())
                .collect();
            let n = h.modify(&mut self.scene.doc, &names, |g| {
                *g = solid.clone();
                Ok(())
            });
            if let Some(a) = h.authority.as_mut() {
                a.prepared_solids.clear();
            }
            if let Some(l) = label {
                h.set_label(&l);
            }
            match n? {
                0 => Err("the picked object is gone".to_string()),
                _ => Ok(built.extra.unwrap_or_default()),
            }
        });
        let report = match committed {
            Ok(r) => r,
            Err(e) => return self.gumball_face_refused(e),
        };
        self.sel_parts.clear();
        self.scene.rebuild();
        self.scene.selected = (0..self.scene.doc.objects.len() as u32)
            .filter(|&k| self.scene.doc.objects[k as usize].id == id)
            .collect();
        self.hud.cmd.message(report);
        self.sync();
        Changed {
            redraw: true,
            geometry: false,
            upload: true,
        }
    }

    fn gumball_face_refused(&mut self, why: String) -> Changed {
        self.hud
            .cmd
            .message(format!("Gumball: {why}. Nothing was changed."));
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }
}

impl FaceDrag {
    /// A Scale drag's vector: the pointer's travel along the normal as it is drawn.
    fn along_normal(&self, from: [f64; 2], to: [f64; 2], strength_percent: f64) -> P3 {
        let d = narwhal_host_gumball::move_distance(self.on_screen, self.length, from, to)
            * strength_percent
            / 100.0;
        self.normal.map(|c| c * d)
    }

    /// The extrusion vector of the drag at pointer `to`; `handle` is what the handle gives.
    pub(super) fn vector(
        &self,
        mode: Mode,
        handle: Option<P3>,
        from: [f64; 2],
        to: [f64; 2],
        strength_percent: f64,
    ) -> Option<P3> {
        match mode {
            Mode::ExtrudeScale => Some(self.along_normal(from, to, strength_percent)),
            _ => handle,
        }
    }

    pub(super) fn preview(&self, owner: u32, v: P3) -> crate::tess::Shaded {
        crate::preview::extruded_face(&self.triangles, owner, v)
    }

    pub(super) fn id(&self) -> [u8; 16] {
        self.id
    }
}

fn volume(summary: &serde_json::Map<String, Value>) -> Option<f64> {
    summary.get("volume").and_then(Value::as_f64)
}

/// The solid `source` with its face `index` (from 0) swept by `v`: joined or cut, one
/// airtight solid. A solid without a recipe gives one without a recipe, as the Booleans do.
/// The synchronous path and the worker both run this.
fn face_built(source: &Source, index: u32, v: P3, op: u32) -> Result<Built, String> {
    let measure = |s: &Source| {
        crate::exact::brep_bytes(s)
            .and_then(|b| hd::Master::measure(b.into()).map_err(|e| e.message().to_string()))
    };
    let as_node = |bytes: &[u8]| {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        json!({"kind": "native_master", "data": data})
    };
    let solid: Value = match source {
        Source::Recipe(j) => serde_json::from_str(j).map_err(|e| e.to_string())?,
        Source::Master(bytes) => as_node(bytes),
    };
    // The face goes into the recipe as its own exact bytes: with the solid's recipe a second
    // time in it, every further extrusion would double the recipe.
    let face = json!({"kind": "face", "a": solid, "index": index + 1});
    let face = crate::exact::brep_bytes(&Source::Recipe(face.to_string()))?;
    let swept = json!({"kind": "prism", "a": as_node(&face), "dir": v, "both": false,
        "solid": true});
    let (op, outward) = match op {
        gx::OP_UNION => ("UNION", true),
        _ => ("DIFFERENCE", false),
    };
    let result = crate::exact::boolean(op, &[source, &Source::Recipe(swept.to_string())])?;
    let not_one = || "the result is not one airtight solid".to_string();
    let (before, after) = (measure(source)?, measure(&result).map_err(|_| not_one())?);
    let (Some(before), Some(after)) = (volume(&before.summary), volume(&after.summary)) else {
        return Err(not_one());
    };
    if (after > before) != outward || after == before {
        return Err("the extrusion does not change the solid".into());
    }
    Ok(Built {
        made: vec![Geometry::Solid(result)],
        remove: Vec::new(),
        color: crate::edit::DEFAULT_COLOR,
        extra: Some(format!(
            "Gumball: face extruded by {}, volume {} to {}",
            short(length(v)),
            short(before),
            short(after)
        )),
        suffix: None,
    })
}
