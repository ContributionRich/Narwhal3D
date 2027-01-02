// SPDX-License-Identifier: GPL-3.0-or-later
//! MoveFace / MoveEdge (command_core `surface_cmds`): one face or edge of an exact solid
//! moved, its neighbours following, through geometry_core's certified local move. MEASURED
//! from `solid_commands.py` `_MoveSubObjectCmd` / `MoveFaceCmd` / `MoveEdgeCmd` and
//! `bridge.move_subobject`: a recipe-backed solid becomes the `local_move` recipe (the
//! operand, the part's persisted target signature and the vector), so it replays exactly
//! after save + reload; a master-only solid is moved on its master. The object keeps its
//! name, in ONE Undo record; anything that cannot stay exact is refused by name.
use super::App;
use crate::document::Geometry;
use crate::exact::{self, Source};
use narwhal_command_core::engine::CommandId;
use narwhal_command_core::surface_cmds::{
    SurfaceRequest, SURFACE_DELETE_BOUNDARY, SURFACE_TO_BOUNDARY,
};
use narwhal_command_core::text::format_num;
use serde_json::{json, Value};

type P3 = [f64; 3];

/// MEASURED `bridge.FACE_PICK_AMBIGUITY`: a face pick this close to two faces is an edge.
const FACE_PICK_AMBIGUITY: f64 = 1e-6;

#[cfg(feature = "exact")]
mod ffi {
    extern "C" {
        pub fn narwhal_geometry_core_subshape_distances_v1(
            data: *const u8,
            length: usize,
            kind: u32,
            points: *const f64,
            count: usize,
            out: *mut f64,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_subshapes_v1(
            input: *const u8,
            input_length: usize,
            kind: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_face_plane_v1(
            input: *const u8,
            input_length: usize,
            output: *mut f64,
        ) -> i64;
        #[allow(clippy::too_many_arguments)]
        pub fn narwhal_geometry_core_subobject_signature_v1(
            brep: *const u8,
            brep_length: usize,
            component: u32,
            index: u64,
            output: *mut u8,
            capacity: usize,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
}

/// `occt_backend.part_distances`: the exact distance from `p` to every unique face (`kind`
/// 0) or edge (1), in `unique_faces` / `_unique_edges` order.
#[cfg(feature = "exact")]
pub(super) fn part_distances(bytes: &[u8], kind: u32, p: P3) -> Result<Vec<f64>, String> {
    let call = |out: *mut f64, cap: usize| unsafe {
        ffi::narwhal_geometry_core_subshape_distances_v1(
            bytes.as_ptr(),
            bytes.len(),
            kind,
            p.as_ptr(),
            1,
            out,
            cap,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n < 0 {
        return Err(format!("native part distances refused ({n})"));
    }
    let mut out = vec![0f64; n as usize];
    if n > 0 && call(out.as_mut_ptr(), out.len()) != n {
        return Err("native part distances changed".into());
    }
    Ok(out)
}

/// `occt_backend.unique_faces` (`kind` 1) / `_unique_edges` (2): each part's BinTools bytes.
#[cfg(feature = "exact")]
pub(super) fn subshapes(bytes: &[u8], kind: u32) -> Result<Vec<Vec<u8>>, String> {
    let call = |out: *mut u8, cap: usize| unsafe {
        ffi::narwhal_geometry_core_subshapes_v1(bytes.as_ptr(), bytes.len(), kind, out, cap)
    };
    let n = call(std::ptr::null_mut(), 0);
    if n < 0 {
        return Err(format!("the solid's parts cannot be read ({n})"));
    }
    let mut packed = vec![0u8; n as usize];
    if n > 0 && call(packed.as_mut_ptr(), packed.len()) != n {
        return Err("the part query changed size".into());
    }
    // `[u64 LE length][bytes]...`
    let mut parts = Vec::new();
    let mut at = 0usize;
    while at + 8 <= packed.len() {
        let len = u64::from_le_bytes(packed[at..at + 8].try_into().unwrap_or([0; 8])) as usize;
        at += 8;
        let end = at.checked_add(len).filter(|e| *e <= packed.len());
        let end = end.ok_or("the part list is malformed")?;
        parts.push(packed[at..end].to_vec());
        at = end;
    }
    Ok(parts)
}

/// `occt_backend.face_plane`: the OUTWARD unit normal of a planar face, None when curved.
#[cfg(feature = "exact")]
pub(super) fn face_plane(face: &[u8]) -> Result<Option<(P3, P3)>, String> {
    let mut out = [0f64; 12];
    let status = unsafe {
        ffi::narwhal_geometry_core_face_plane_v1(face.as_ptr(), face.len(), out.as_mut_ptr())
    };
    match status {
        1 => Ok(Some(([out[0], out[1], out[2]], [out[9], out[10], out[11]]))),
        0 => Ok(None),
        n => Err(format!("native face plane failed ({n})")),
    }
}

/// `occt_backend.local_subobject_signature` (component 1 face, 2 edge) or, component 5,
/// `edge_adjacent_face_indices` (1-based, ascending).
#[cfg(feature = "exact")]
pub(super) fn signature(bytes: &[u8], component: u32, index: u32) -> Result<Value, String> {
    let mut detail = [0u8; 1024];
    let mut call = |out: *mut u8, cap: usize| unsafe {
        ffi::narwhal_geometry_core_subobject_signature_v1(
            bytes.as_ptr(),
            bytes.len(),
            component,
            u64::from(index),
            out,
            cap,
            detail.as_mut_ptr(),
            detail.len(),
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        let why = String::from_utf8_lossy(&detail)
            .trim_end_matches('\0')
            .to_string();
        return Err(if why.is_empty() {
            format!("the part signature cannot be read ({n})")
        } else {
            why
        });
    }
    let mut out = vec![0u8; n as usize];
    if call(out.as_mut_ptr(), out.len()) != n {
        return Err("the part signature changed size".into());
    }
    serde_json::from_slice(&out).map_err(|e| e.to_string())
}

#[cfg(not(feature = "exact"))]
pub(super) fn part_distances(_: &[u8], _: u32, _: P3) -> Result<Vec<f64>, String> {
    Err("moving faces and edges needs the exact (OCCT) build".into())
}
#[cfg(not(feature = "exact"))]
pub(super) fn subshapes(_: &[u8], _: u32) -> Result<Vec<Vec<u8>>, String> {
    Err("moving faces and edges needs the exact (OCCT) build".into())
}
#[cfg(not(feature = "exact"))]
pub(super) fn face_plane(_: &[u8]) -> Result<Option<(P3, P3)>, String> {
    Err("moving faces and edges needs the exact (OCCT) build".into())
}
#[cfg(not(feature = "exact"))]
pub(super) fn signature(_: &[u8], _: u32, _: u32) -> Result<Value, String> {
    Err("moving faces and edges needs the exact (OCCT) build".into())
}

fn face_normal(face: &[u8]) -> Result<Option<P3>, String> {
    Ok(face_plane(face)?.map(|(_, normal)| normal))
}

fn rounded(p: P3) -> String {
    // Python `tuple(round(c, 4) for c in p)`.
    let r = |v: f64| {
        let v = (v * 1e4).round() / 1e4;
        let s = format!("{v:?}");
        if s == "-0.0" {
            "0.0".into()
        } else {
            s
        }
    };
    format!("({}, {}, {})", r(p[0]), r(p[1]), r(p[2]))
}

/// MEASURED `bridge.faces_at_points` for one pick: the face the point lies on.
pub(super) fn face_at_point(bytes: &[u8], p: P3) -> Result<u32, String> {
    let rows = part_distances(bytes, 0, p)?;
    let mut d: Vec<(f64, u32)> = rows.iter().zip(1..).map(|(v, i)| (*v, i)).collect();
    d.sort_by(|a, b| a.0.total_cmp(&b.0));
    let scale = p.iter().fold(1.0f64, |m, c| m.max(c.abs()));
    match d.as_slice() {
        [] => Err("that object has no exact solid".into()),
        [(best, _), ..] if *best > 1e-6 * scale => {
            Err(format!("the pick {} is not on the solid", rounded(p)))
        }
        [(best, _), (second, _), ..] if second - best <= FACE_PICK_AMBIGUITY => Err(format!(
            "the pick {} is on an EDGE -- pick inside a face",
            rounded(p)
        )),
        [(_, i), ..] => Ok(*i),
    }
}

/// MEASURED `solid_commands._edge_at`: within the document tolerance of an edge, then
/// `edgepick.pick` (pure_core `pick_from_ranked`, on the exact distances).
pub(super) fn edge_at_point(bytes: &[u8], p: P3) -> Result<u32, String> {
    use narwhal_pure_core::edgepick as ep;
    let rows = part_distances(bytes, 1, p)?;
    let near = rows.iter().copied().fold(f64::INFINITY, f64::min);
    if near > crate::commands::DOCUMENT_TOLERANCE {
        return Err(format!(
            "the pick {} is not on an edge of the solid ({} away)",
            rounded(p),
            narwhal_command_core::text::format_g(near)
        ));
    }
    let mut ranked: Vec<(f64, i64)> = rows.iter().zip(1..).map(|(v, i)| (*v, i)).collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
    match ep::pick_from_ranked(&ranked, ep::AMBIGUITY_RATIO) {
        Ok(o) => Ok(o.best_index as u32),
        Err((ep::PICK_ERR_ON_MULTIPLE_EDGES, Some(o))) => Err(format!(
            "the point lies on {} edges at once (it is a vertex or a seam) -- edges {} ({} \
             away) and {} ({} away) both pass through it; pick nearer the middle of the edge \
             you mean",
            o.on_edge_count,
            o.best_index,
            g6(o.best_distance),
            o.second_index,
            g6(o.second_distance)
        )),
        Err((ep::PICK_ERR_AMBIGUOUS, Some(o))) => Err(format!(
            "the point is ambiguous between edge {} ({} away) and edge {} ({} away); pick \
             nearer the middle of the edge you mean",
            o.best_index,
            g6(o.best_distance),
            o.second_index,
            g6(o.second_distance)
        )),
        Err((ep::PICK_ERR_NO_EDGES, _)) => Err("this object has no edges to pick from".into()),
        Err((code, _)) => Err(format!("native edge pick failed (code {code})")),
    }
}

/// Python `f"{v:.6g}"`.
fn g6(v: f64) -> String {
    narwhal_command_core::text::format_g(v)
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The solid with its face (`face`) or edge `id` (1-based) moved by `v`, exactly: a
/// recipe-backed solid becomes the `local_move` recipe, a master-only one is moved on its
/// master (MoveFace, MoveEdge, MoveUntrimmedFace, MoveUntrimmedEdge).
pub(super) fn moved_part(
    cmd: &str,
    source: &Source,
    bytes: &[u8],
    face: bool,
    id: u32,
    v: P3,
) -> Result<Geometry, String> {
    let (kind, component) = if face {
        ("face", exact::COMPONENT_FACE)
    } else {
        ("edge", exact::COMPONENT_EDGE)
    };
    Ok(match source {
        // MEASURED `bridge._move_modified_box_subobject`: the `local_move` recipe.
        Source::Recipe(j) => {
            let a: Value = serde_json::from_str(j).map_err(|e| e.to_string())?;
            let target = signature(bytes, component, id)?;
            super::exact_solid(
                cmd,
                json!({"kind": "local_move", "a": a, "component": kind, "index": id,
                    "vector": v, "target": target}),
            )?
        }
        Source::Master(_) => Geometry::Solid(exact::move_component(source, component, id - 1, v)?),
    })
}

impl App {
    /// MoveFace at "Select a face", MoveEdge at "Select edges" / "Select an edge": viewport
    /// clicks pick the part under the cursor, never the CPlane point behind it (MEASURED
    /// `MoveFaceCmd.pick_face`, `MoveEdgeCmd.pick_edge`). True for a face pick.
    pub(super) fn picking_move_part(&self) -> Option<bool> {
        let prompt = self.runner.prompt()?;
        match self.runner.active_name()? {
            "MoveFace" if prompt.starts_with("Select a face") => Some(true),
            "MoveEdge"
                if prompt.starts_with("Select edges") || prompt.starts_with("Select an edge") =>
            {
                Some(false)
            }
            // #1413, #1414: BlendSrf and MatchSrf pick their two edges the same way.
            "BlendSrf" | "MatchSrf" if prompt.starts_with("Select ") => Some(false),
            _ => None,
        }
    }

    pub(super) fn move_part_click(&mut self, x: f64, y: f64) -> super::Changed {
        use narwhal_command_core::surface_cmds::{EDGE_PICK, FACE_PICK};
        let face = self.picking_move_part() == Some(true);
        let hit = if face {
            self.face_at(x, y)
                .map(|(n, i)| format!("{FACE_PICK}{n} {i}"))
        } else {
            self.edge_at(x, y)
                .map(|(n, i)| format!("{EDGE_PICK}{n} {i}"))
        };
        match hit {
            Some(pick) => {
                let step = self
                    .runner
                    .feed(narwhal_command_core::engine::Input::Text(&pick));
                self.log(step)
            }
            None => {
                // MEASURED `pick_face`: "there is no face of the solid under the cursor".
                if face {
                    self.hud
                        .cmd
                        .message("MoveFace: there is no face of the solid under the cursor");
                }
                super::Changed::default()
            }
        }
    }

    // MATCH MoveFaceCmd._boundary_displacement: exact supporting planes, not display meshes.
    fn boundary_displacement(&self, face: &[u8], name: &str) -> Result<P3, String> {
        use narwhal_pure_core::solid_constraints as sc;
        let object = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .ok_or_else(|| format!("no object named '{name}'"))?;
        let Geometry::Solid(source) = &object.geometry else {
            return Err(format!("'{name}' is not an exact surface"));
        };
        let faces = subshapes(&exact::brep_bytes(source)?, exact::COMPONENT_FACE)?;
        // OURS: no boundary subface selector yet. Never guess a face on a polysurface.
        let [boundary] = faces.as_slice() else {
            return Err(format!(
                "'{name}': ToBoundary requires a single-face boundary"
            ));
        };
        let (origin, normal) =
            face_plane(face)?.ok_or("a curved face has no single normal for ToBoundary")?;
        let (target, axis) = face_plane(boundary)?.ok_or("the boundary face must be planar")?;
        sc::move_face_to_boundary(origin, Some(normal), target, Some(axis)).map_err(|code| {
            match code {
                sc::FACE_ERR_DEGENERATE_NORMAL => "the face or boundary normal is degenerate",
                sc::FACE_ERR_PARALLEL_BOUNDARY => {
                    "the boundary plane is parallel to the move direction (unreachable)"
                }
                sc::FACE_ERR_ZERO_MOVE => "the face already lies on the boundary plane",
                sc::FACE_ERR_TILTED_BOUNDARY => {
                    "ToBoundary with a tilted (non-parallel) boundary plane is not implemented yet"
                }
                _ => "invalid ToBoundary face plane",
            }
            .to_string()
        })
    }

    /// The effect of a completed MoveFace / MoveEdge session.
    pub(super) fn move_part_effect(&mut self, r: SurfaceRequest) -> Result<(String, bool), String> {
        let face = r.command == CommandId::MoveFace;
        let (cmd, kind, component) = if face {
            ("MoveFace", "face", exact::COMPONENT_FACE)
        } else {
            ("MoveEdge", "edge", exact::COMPONENT_EDGE)
        };
        let fail = |e: String| format!("{cmd}: {e}. Nothing was changed.");
        let name = r.names.first().cloned().unwrap_or_default();
        let Some(o) = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
        else {
            return Err(format!("{cmd}: nothing to move"));
        };
        let Geometry::Solid(source) = &o.geometry else {
            return Err(format!("{cmd}: '{name}' is not a polysurface"));
        };
        let source = source.clone();
        let bytes = exact::brep_bytes(&source).map_err(fail)?;
        let boundary = if face && r.flags & SURFACE_TO_BOUNDARY != 0 {
            Some(
                r.boundary
                    .as_deref()
                    .ok_or("MoveFace: no boundary surface selected")?,
            )
        } else {
            None
        };
        let (pick, points) = r
            .picks
            .split_at(usize::from(r.faces.is_empty()).min(r.picks.len()));
        let id = match (r.faces.as_slice(), pick) {
            ([id], []) => *id,
            ([], [p]) if face => face_at_point(&bytes, *p).map_err(|e| format!("{cmd}: {e}"))?,
            ([], [p]) => edge_at_point(&bytes, *p).map_err(|e| format!("{cmd}: {e}"))?,
            _ => return Err(format!("{cmd}: nothing to move")),
        };
        let parts = subshapes(&bytes, component).map_err(fail)?;
        if id == 0 || id as usize > parts.len() {
            return Err(fail(format!(
                "{kind} {id} is out of range; this solid has {} {kind}s numbered 1..{}",
                parts.len(),
                parts.len()
            )));
        }
        let v = match (boundary, points) {
            (Some(target), []) => self
                .boundary_displacement(&parts[id as usize - 1], target)
                .map_err(fail)?,
            (None, [from, to]) => [to[0] - from[0], to[1] - from[1], to[2] - from[2]],
            _ => return Err(format!("{cmd}: nothing to move")),
        };
        let v = self
            .constrain_part_move(face, &r, &bytes, id, v)
            .map_err(fail)?;
        if v.iter().all(|c| c.abs() <= 0.0) {
            return Err(format!("{cmd}: the move is zero -- nothing changed"));
        }
        let moved = moved_part(cmd, &source, &bytes, face, id, v).map_err(fail)?;
        self.history
            .modify(&mut self.scene.doc, std::slice::from_ref(&name), |g| {
                *g = moved.clone();
                Ok(())
            })?;
        // OURS: History records deletion separately; Undo restores the boundary first.
        let mut suffix = String::new();
        if let Some(target) =
            boundary.filter(|t| r.flags & SURFACE_DELETE_BOUNDARY != 0 && *t != name)
        {
            self.history
                .delete(&mut self.scene.doc, &[target.to_owned()])?;
            suffix = format!(" (deleted boundary {target})");
        }
        Ok((
            format!(
                "{id} of {name} by {},{},{}{suffix}",
                format_num(v[0]),
                format_num(v[1]),
                format_num(v[2])
            ),
            true,
        ))
    }

    /// MEASURED `MoveFaceCmd._constrain` / `MoveEdgeCmd._constrain`.
    fn constrain_part_move(
        &self,
        face: bool,
        r: &SurfaceRequest,
        bytes: &[u8],
        id: u32,
        v: P3,
    ) -> Result<P3, String> {
        use narwhal_pure_core::solid_constraints as sc;
        let mode = r.corners.as_str();
        if face {
            if mode != "Normal" {
                return Ok(v);
            }
            let faces = subshapes(bytes, exact::COMPONENT_FACE)?;
            let n = face_normal(&faces[id as usize - 1])?
                .ok_or("a curved face has no single normal")?;
            let d = dot(v, n);
            return Ok(n.map(|c| c * d));
        }
        let code = match mode {
            "Vertical" => {
                let z = r.cplane_z;
                let d = dot(v, z);
                return Ok(z.map(|c| c * d));
            }
            "FirstFaceNormal" => sc::EDGE_MODE_FIRST_FACE_NORMAL,
            "SecondFaceNormal" => sc::EDGE_MODE_SECOND_FACE_NORMAL,
            "AverageFacesNormal" => sc::EDGE_MODE_AVERAGE_FACES_NORMAL,
            _ => return Ok(v),
        };
        let ids: Vec<u32> = serde_json::from_value(signature(bytes, 5, id)?)
            .map_err(|e| format!("edge faces could not be read ({e})"))?;
        let faces = subshapes(bytes, exact::COMPONENT_FACE)?;
        let normals = ids
            .iter()
            .map(|i| match faces.get((*i as usize).wrapping_sub(1)) {
                Some(f) => face_normal(f),
                None => Err(format!("face {i} is out of range")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        // MEASURED `native_solid_constraints._EDGE_REFUSALS`.
        sc::move_edge_constrain(code, v, &normals).map_err(|e| {
            match e {
                sc::EDGE_ERR_NO_ADJACENT_FACES => "the selected edge has no adjacent faces",
                sc::EDGE_ERR_CURVED_FACE => "a curved adjacent face has no single normal",
                sc::EDGE_ERR_FEWER_THAN_TWO_FACES => {
                    "the selected edge has fewer than 2 adjacent faces"
                }
                sc::EDGE_ERR_DEGENERATE_OR_OPPOSING_NORMALS => {
                    "the adjacent face normals cancel or are degenerate"
                }
                sc::EDGE_ERR_AMBIGUOUS_FACES => "the selected edge has more than 2 adjacent faces",
                _ => "MoveEdge constraint native protocol failure",
            }
            .to_string()
        })
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use crate::app::tests::{app, last, typed};
    use crate::app::App;
    use crate::document::Geometry;

    /// The box's recipe JSON and (volume, airtight) of the exact replay.
    fn measured(a: &App, name: &str) -> (serde_json::Value, f64, bool) {
        #[repr(C)]
        #[derive(Default)]
        struct Inspection {
            struct_size: u32,
            abi_version: u32,
            valid: u32,
            airtight: u32,
            face_count: u64,
            edge_count: u64,
            vertex_count: u64,
            volume: f64,
            kinds: [u64; 11],
        }
        extern "C" {
            fn narwhal_geometry_core_inspect_brep(
                p: *const u8,
                n: usize,
                out: *mut Inspection,
            ) -> i32;
        }
        let o = a.scene.doc.objects.iter().find(|o| o.id_string() == name);
        let Some(Geometry::Solid(crate::exact::Source::Recipe(j))) = o.map(|o| &o.geometry) else {
            panic!("{name}: {:?}", a.hud.cmd.transcript())
        };
        let bytes = crate::exact::replay(j).unwrap();
        let mut i = Inspection {
            struct_size: std::mem::size_of::<Inspection>() as u32,
            abi_version: 1,
            ..Default::default()
        };
        assert_eq!(
            unsafe { narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut i) },
            0
        );
        (
            serde_json::from_str(j).unwrap(),
            i.volume.abs(),
            i.airtight == 1,
        )
    }

    fn boxed() -> (App, String) {
        let mut a = app();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":10,"dy":10,"dz":4}"#.into(),
                )),
            )
            .unwrap();
        a.sync();
        let n = a.scene.doc.objects[0].id_string();
        (a, n)
    }

    fn boundary(a: &mut App, z: i32, rise: i32) -> String {
        let h = z + rise;
        let recipe = serde_json::json!({"kind":"planar_face","loops":[[{"ctype":"polyline",
            "points":[[-1,-1,z],[11,-1,h],[11,11,h],[-1,11,z],[-1,-1,z]]}]]});
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(recipe.to_string())),
            )
            .unwrap();
        a.sync();
        a.scene.doc.objects.last().unwrap().id_string()
    }

    #[test]
    fn moveface_boundary_exact() {
        for option in ["", "DirectionConstraint\nNormal\n"] {
            let (mut a, n) = boxed();
            let b = boundary(&mut a, 6, 0);
            typed(
                &mut a,
                &format!("MoveFace\n{n}\n5,5,4\n{option}ToBoundary\n{b}\n"),
            );
            assert!(
                last(&a).ends_with(" by 0,0,2"),
                "{:?}",
                a.hud.cmd.transcript()
            );
            let (r, volume, tight) = measured(&a, &n);
            assert_eq!(r["kind"], "local_move");
            assert_eq!(r["vector"], serde_json::json!([0.0, 0.0, 2.0]));
            assert!(tight && (volume - 600.0).abs() < 1e-6);
            assert!(a.scene.doc.objects.iter().any(|o| o.id_string() == b));
        }
    }

    #[test]
    fn moveface_boundary_delete_undo() {
        let (mut a, n) = boxed();
        let b = boundary(&mut a, 6, 0);
        typed(
            &mut a,
            &format!("MoveFace\n{n}\n5,5,4\nDeleteBoundary\nToBoundary\n{b}\n"),
        );
        assert!(
            last(&a).ends_with(&format!(" (deleted boundary {b})")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.iter().any(|o| o.id_string() == b));
        assert_eq!(measured(&a, &n).0["kind"], "local_move");
        typed(&mut a, "Undo\n");
        assert_eq!(measured(&a, &n).0["kind"], "box");
    }

    #[test]
    fn moveface_boundary_refusals() {
        let (mut a, n) = boxed();
        typed(&mut a, "MoveFace\nToBoundary\n");
        assert_eq!(last(&a), "Unknown command: ToBoundary");
        assert_eq!(measured(&a, &n).0["kind"], "box");
        for (z, rise, reason) in [
            (6, 1, "tilted"),
            (4, 0, "already lies on the boundary plane"),
            (0, 0, "already selected for an earlier prompt"),
        ] {
            let (mut a, n) = boxed();
            let b = if z == 0 {
                n.clone()
            } else {
                boundary(&mut a, z, rise)
            };
            typed(&mut a, &format!("MoveFace\n{n}\n5,5,4\nToBoundary\n{b}\n"));
            assert!(last(&a).contains(reason), "{:?}", a.hud.cmd.transcript());
            assert_eq!(measured(&a, &n).0["kind"], "box");
        }
    }

    #[test]
    fn moveface_moves_the_exact_face_in_place_with_one_undo() {
        let (mut a, n) = boxed();
        // The top face raised 2: same object, `local_move` recipe, 10 x 10 x 6, airtight.
        typed(&mut a, &format!("MoveFace\n{n}\n5,5,4\n0,0,0\n0,0,2\n"));
        let (v, vol, tight) = measured(&a, &n);
        assert_eq!(v["kind"], "local_move", "{:?}", a.hud.cmd.transcript());
        assert_eq!(v["component"], "face");
        assert!(tight && (vol - 600.0).abs() < 1e-6, "{vol}");
        assert_eq!(a.scene.doc.objects.len(), 1);
        let id = v["index"].as_u64().unwrap();
        assert_eq!(last(&a), format!("Moved face {id} of {n} by 0,0,2"));
        // ONE Undo record: back to the box.
        typed(&mut a, "Undo\n");
        assert_eq!(measured(&a, &n).0["kind"], "box");
        // DirectionConstraint=Normal keeps only the move along the face's outward normal.
        typed(
            &mut a,
            &format!("MoveFace\n{n}\nDirectionConstraint\nNormal\n5,5,4\n0,0,0\n3,-1,2\n"),
        );
        assert!(last(&a).ends_with(" by 0,0,2"), "{}", last(&a));
        assert!((measured(&a, &n).1 - 600.0).abs() < 1e-6);
        // MEASURED messages: a zero move, and a pick off the solid.
        typed(&mut a, &format!("MoveFace\n{n}\n5,5,6\n1,1,1\n1,1,1\n"));
        assert!(
            last(&a).ends_with("MoveFace: the move is zero -- nothing changed"),
            "{}",
            last(&a)
        );
        typed(&mut a, &format!("MoveFace\n{n}\n5,5,9\n0,0,0\n0,0,1\n"));
        assert!(
            last(&a).ends_with("MoveFace: the pick (5.0, 5.0, 9.0) is not on the solid"),
            "{}",
            last(&a)
        );
    }

    /// A viewport click at "Select a face" picks the face under the cursor, never the CPlane
    /// point behind it (MEASURED `MoveFaceCmd.pick_face`).
    #[test]
    fn moveface_picks_the_face_under_a_viewport_click() {
        let (mut a, n) = boxed();
        typed(&mut a, &format!("MoveFace\n{n}\n"));
        a.scene.exact.update(&a.scene.doc, 0.01);
        let cam = *a.scene.camera();
        let (x, y) = crate::snap::project(&cam, [5.0, 5.0, 4.0]).unwrap();
        a.click(x, y);
        assert!(
            last(&a).ends_with(&format!(" of {n} selected")),
            "{}",
            last(&a)
        );
        typed(&mut a, "0,0,0\n0,0,-1\n");
        let (v, vol, tight) = measured(&a, &n);
        assert_eq!(v["kind"], "local_move", "{:?}", a.hud.cmd.transcript());
        assert!(tight && (vol - 300.0).abs() < 1e-6, "{vol}");
    }

    #[test]
    fn moveedge_vertical_raises_one_edge_exactly() {
        let (mut a, n) = boxed();
        // The top edge on y = 0 raised 2 (Vertical drops the x part of the move): the top
        // face tilts, volume 400 + 10 * 10 * 2 / 2.
        typed(
            &mut a,
            &format!("MoveEdge\n{n}\nDirectionConstraint\nVertical\n5,0,4\n0,0,0\n1,0,2\n"),
        );
        let (v, vol, tight) = measured(&a, &n);
        assert_eq!(v["kind"], "local_move", "{:?}", a.hud.cmd.transcript());
        assert_eq!(v["component"], "edge");
        assert!(tight && (vol - 500.0).abs() < 1e-6, "{vol}");
        assert!(last(&a).ends_with(" by 0,0,2"), "{}", last(&a));
        // A vertex pick is on two edges at once: refused by name, nothing changed.
        typed(
            &mut a,
            &format!("Undo\nMoveEdge\n{n}\n0,0,0\n0,0,0\n0,0,1\n"),
        );
        assert!(last(&a).contains("edges at once"), "{}", last(&a));
        assert_eq!(measured(&a, &n).0["kind"], "box");
    }
}
