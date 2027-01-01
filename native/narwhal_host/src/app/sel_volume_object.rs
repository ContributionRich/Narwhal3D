// SPDX-License-Identifier: GPL-3.0-or-later
//! SelVolumeObject (#1739), NEW in the native host: select the objects completely inside a
//! closed surface or polysurface. It runs in the `exactcmds` session; the document stays as
//! it is, so there is no Undo step.
//!
//! Every object is decided on its exact geometry (geometry_core `inside_solid_v1`: OCCT
//! point-in-solid, exact distances and, where it touches the boundary, an exact Boolean),
//! never on a display mesh, and on the exact worker in a live session. Mesh objects are
//! their own triangles, annotations the lines and text shown.
//!
//! OURS (reported): what touches the boundary from inside, within the document tolerance,
//! is inside; what is found is added to the selection, as SelBox does, and a group comes
//! whole; the closed object itself is not selected; locked and hidden objects stay out. A
//! mesh as the volume is not implemented yet and says so. Objects that have no exact form
//! here (hatches, SubD) or that the kernel cannot decide are left out and named.
use super::exactcmds::{quiet, Kind, Running, Step};
use super::facecmds::FaceEditMade;
use super::{App, Changed};
use crate::document::Geometry;
use hd::InsidePart as Part;
use narwhal_host_document as hd;
use serde_json::Value;

/// What lies inside `volume`.
#[derive(Debug)]
pub(super) struct Found {
    volume: hd::Id,
    inside: Vec<hd::Id>,
    /// What the report adds: the objects left out, or nothing.
    left_out: String,
}

/// One piece of an object, read without any OCCT work.
enum Piece {
    Exact(hd::ShapeInput),
    /// A solid kept as its recipe only.
    Recipe(String),
    /// A shape carried by a block's placement.
    Placed(Box<Piece>, [f64; 16]),
    Plain(Part),
}

impl Piece {
    /// The exact conversion (a WORKER runs it).
    fn part(self) -> Result<Part, String> {
        let err = |e: hd::Error| e.message().to_string();
        Ok(match self {
            Piece::Plain(p) => p,
            Piece::Exact(input) => Part::Shape(input.shape().map_err(err)?),
            Piece::Recipe(r) => {
                Part::Shape(crate::exact::brep_bytes(&crate::exact::Source::Recipe(r))?.into())
            }
            Piece::Placed(piece, m) => match piece.part()? {
                Part::Shape(b) => Part::Shape(hd::Document::shape_at(&b, &m).map_err(err)?),
                p => p,
            },
        })
    }
}

fn carried(m: &[f64; 16], p: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[4 * r] * p[0] + m[4 * r + 1] * p[1] + m[4 * r + 2] * p[2] + m[4 * r + 3])
}

/// The pieces of object `id`, all of which must be inside; or the kind of object that has
/// no exact form here.
fn pieces(doc: &hd::Document, id: hd::Id) -> Result<Vec<Piece>, String> {
    let o = doc.object(id).ok_or("missing object")?;
    if o.geometry.instance.is_none() {
        return own_pieces(doc, o, None);
    }
    let members = doc
        .instance_members(id)
        .map_err(|_| "block instance that cannot be read")?;
    let mut out = Vec::new();
    for (m, member, _) in members {
        let o = doc.object(member).ok_or("missing block member")?;
        out.extend(own_pieces(doc, o, Some(m))?);
    }
    if out.is_empty() {
        return Err("empty block instance".into());
    }
    Ok(out)
}

fn own_pieces(
    doc: &hd::Document,
    o: &hd::Object,
    at: Option<[f64; 16]>,
) -> Result<Vec<Piece>, String> {
    let shape = |p: Piece| match at {
        Some(m) => vec![Piece::Placed(Box::new(p), m)],
        None => vec![p],
    };
    let go = |p: [f64; 3]| at.map_or(p, |m| carried(&m, p));
    if let (None, Some(r)) = (&o.master, o.geometry.recipe()) {
        return Ok(shape(Piece::Recipe(r.into())));
    }
    if let Ok(input) = doc.exact_shape_input(o.id) {
        return Ok(shape(Piece::Exact(input)));
    }
    let class = o.geometry.class.as_str();
    let kind = || class.trim_start_matches("ON_").to_string();
    use hd::display::DisplayGeometry as D;
    let plain = match doc.display(o.id).map_err(|_| kind())? {
        D::Point(p) => vec![Part::Points(vec![go(p)])],
        // A SubD's mesh is only its picture.
        D::Mesh {
            vertices,
            triangles,
        } if class == "ON_Mesh" && !triangles.is_empty() => {
            let corner = |i: u32| vertices.get(i as usize).map(|p| go(*p));
            let corners = |t: &[u32; 3]| Some([corner(t[0])?, corner(t[1])?, corner(t[2])?]);
            let all: Option<Vec<_>> = triangles.iter().map(corners).collect();
            vec![Part::Triangles(all.ok_or_else(kind)?)]
        }
        D::Annotation(a) => {
            let Geometry::Annotation {
                lines,
                text,
                strokes,
                mask,
            } = crate::authority::annotation(&a)
            else {
                return Err(kind());
            };
            let drawn = lines.iter().chain(&strokes).filter(|l| !l.is_empty());
            let mut parts: Vec<Part> = drawn
                .map(|l| Part::Polyline(l.iter().map(|p| go(*p)).collect()))
                .collect();
            if let Some(m) = mask {
                parts.push(Part::Polyline(m.corners.map(go).to_vec()));
            }
            if let (Some((p, _)), true) = (text, strokes.is_empty()) {
                parts.push(Part::Points(vec![go(p)]));
            }
            parts
        }
        _ => Vec::new(),
    };
    if plain.is_empty() {
        return Err(kind());
    }
    Ok(plain.into_iter().map(Piece::Plain).collect())
}

/// `n` things, in words.
fn count(n: usize) -> String {
    format!("{n} object{}", if n == 1 { "" } else { "s" })
}

/// At most three of `names`, and how many more there are.
fn some(names: &[String]) -> String {
    let more = names.len().saturating_sub(3);
    let shown = names[..names.len() - more].join(", ");
    if more > 0 {
        format!("{shown} and {more} more")
    } else {
        shown
    }
}

type Asked = Vec<(hd::Id, String, Result<Vec<Piece>, String>)>;

/// The exact work (a WORKER runs it): which of `objects` are inside `volume`.
fn find(
    volume: (hd::Id, String, hd::ShapeInput),
    objects: Asked,
    tolerance: f64,
) -> Result<Found, String> {
    let (volume, label, input) = volume;
    let refused = |e: hd::Error| format!("{label}: {}", e.message());
    let solid = input.shape().map_err(refused)?;
    let (mut parts, mut owners) = (Vec::new(), Vec::new());
    let (mut kinds, mut unsure) = (Vec::new(), Vec::new());
    let mut asked = Vec::new();
    let mut unsupported = 0;
    for (id, name, pieces) in objects {
        let pieces = match pieces {
            Ok(p) => p,
            Err(kind) => {
                unsupported += 1;
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
                continue;
            }
        };
        match pieces
            .into_iter()
            .map(Piece::part)
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(p) => {
                owners.extend(p.iter().map(|_| asked.len()));
                parts.extend(p);
                asked.push((id, name));
            }
            Err(_) => unsure.push(name),
        }
    }
    let answers = hd::Document::inside_solid(&solid, &parts, tolerance).map_err(refused)?;
    // One piece outside settles it, whatever the others are.
    let mut all = vec![Some(true); asked.len()];
    for (k, answer) in owners.into_iter().zip(answers) {
        all[k] = match (all[k], answer) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        };
    }
    let mut inside = Vec::new();
    for ((id, name), answer) in asked.into_iter().zip(all) {
        match answer {
            Some(true) => inside.push(id),
            Some(false) => {}
            None => unsure.push(name),
        }
    }
    let mut left_out = String::new();
    if unsupported > 0 {
        let (n, kinds) = (count(unsupported), some(&kinds));
        left_out += &format!(" {n} left out: {kinds} is not implemented yet.");
    }
    if !unsure.is_empty() {
        let (n, names) = (count(unsure.len()), some(&unsure));
        left_out += &format!(" {n} left out, not decidable exactly: {names}.");
    }
    Ok(Found {
        volume,
        inside,
        left_out,
    })
}

impl App {
    /// One preselected object is the closed object.
    pub(super) fn sel_volume_object_start(&mut self, mut r: Running) -> Changed {
        let ids = self.selected_ids();
        r.step = Step::Volume;
        self.exc = Some(r);
        if let [id] = ids[..] {
            return self.sel_volume_object_pick(id);
        }
        self.sync();
        quiet()
    }

    pub(super) fn sel_volume_object_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.exc_cancel();
        }
        self.exc_say(format!(
            "SelVolumeObject: {text} -- typed objects are not implemented yet; pick the object"
        ))
    }

    pub(super) fn sel_volume_object_click(&mut self, x: f64, y: f64) -> Changed {
        let picked = self.pick_object(x, y);
        let object = picked.and_then(|k| self.scene.doc.objects.get(k as usize));
        match object.map(|o| hd::Id(o.id)) {
            Some(id) => self.sel_volume_object_pick(id),
            None => Changed::default(),
        }
    }

    fn sel_volume_object_pick(&mut self, id: hd::Id) -> Changed {
        let label = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end("SelVolumeObject: no document".into(), false);
        };
        let doc = &a.doc;
        let again = |why: &str| format!("SelVolumeObject: {label} {why} -- pick another");
        let o = doc.object(id);
        let mesh = o.is_some_and(|o| o.geometry.class == "ON_Mesh" && o.master.is_none());
        let curve = o.is_some_and(|o| o.geometry.class.contains("Curve"));
        let master = o.and_then(|o| o.master.as_ref());
        let open = master.is_some_and(|m| m.summary.get("airtight") != Some(&Value::Bool(true)));
        let refused = match doc.exact_shape_input(id) {
            _ if mesh => Err(again("is a mesh (meshes are not implemented yet)")),
            _ if open => Err(again("is not closed")),
            Ok(input) if !curve => Ok(input),
            _ => Err(again("is not a surface or polysurface")),
        };
        let input = match refused {
            Ok(input) => input,
            Err(why) => return self.exc_say(why),
        };
        let shown = self.scene.doc.objects.iter();
        let objects: Asked = shown
            .filter(|o| o.id != id.0 && !self.scene.doc.locked.contains(&o.id))
            .map(|o| hd::Id(o.id))
            .map(|o| (o, self.label_of(o), pieces(doc, o)))
            .collect();
        let tolerance = doc.units().1;
        self.face_edit_spawn(Kind::SelVolumeObject, move || {
            find((id, label, input), objects, tolerance).map(FaceEditMade::found)
        })
    }

    /// What was found joins the selection; the closed object leaves it.
    pub(super) fn sel_volume_object_finish(&mut self, found: &Found) -> Changed {
        let objects = &self.scene.doc.objects;
        let is = |k: usize, id: &hd::Id| objects[k].id == id.0;
        let inside: std::collections::HashSet<_> = found.inside.iter().map(|id| id.0).collect();
        let hits: Vec<u128> = (0..objects.len())
            .filter(|&k| inside.contains(&objects[k].id))
            .map(|k| k as u128)
            .collect();
        let mut now: Vec<u32> = self.whole_groups(&hits).iter().map(|&h| h as u32).collect();
        now.retain(|&k| !is(k as usize, &found.volume) && !self.scene.selected.contains(&k));
        let told = format!("{} added to selection.{}", count(now.len()), found.left_out);
        now.extend(&self.scene.selected);
        now.retain(|&k| !is(k as usize, &found.volume));
        now.sort_unstable();
        self.scene.selected = now;
        self.exc_end(told, false);
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }
}

#[cfg(all(test, feature = "exact"))]
#[path = "sel_volume_object_tests.rs"]
mod tests;
