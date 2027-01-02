// SPDX-License-Identifier: GPL-3.0-or-later
//! Slide (#1991): picked vertices or edges of meshes move along the edges of their mesh
//! (`narwhal_pure_core::mesh_slide`), in the stored meshes and as ONE Undo step for all.
//!
//! Vertices or edges are picked first (`Select`), then Enter. Two points give the direction,
//! clicked or dragged, and their distance is how far to go. A number typed before the second
//! point sets the distance, or with `Percent=Yes` the share of each edge in percent.
//!
//! Faces, colours and texture data stay, and the normals are computed again.
//!
//! OURS: the wording; `Select`; vertices at one position move together; a vertex none of
//! whose edges goes that way stays and is counted.
use super::mesh_collapse::{by_object, plural, read_error};
use super::*;
use crate::app::meshcmds::{drawn, Edit};
use narwhal_host_select::PartKind;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_edit::edges;
use narwhal_pure_core::mesh_slide::{slide, Amount, Slid};

const NAME: &str = "Slide";

/// A picked edge, or a vertex as both of its ends.
type Pick = (hd::Id, [u32; 2]);

#[derive(Default)]
pub(super) struct Session {
    edges: bool,
    percent: bool,
    picks: Vec<Pick>,
    /// Enter was pressed after the picks.
    picked: bool,
    base: Option<P3>,
    /// Where the press that gave the base point was, while the button is down.
    press: Option<[f64; 2]>,
    /// The number typed: a distance, or a share in percent.
    number: Option<f64>,
}

impl Session {
    pub(super) fn wants_points(&self) -> bool {
        self.picked
    }

    pub(super) fn options(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.picked {
            let what = if self.edges { "Edges" } else { "Vertices" };
            out.push(format!("Select={what}"));
        }
        out.push(format!(
            "Percent={}",
            if self.percent { "Yes" } else { "No" }
        ));
        out
    }

    pub(super) fn prompt(&self) -> String {
        if !self.picked {
            let what = if self.edges { "edges" } else { "vertices" };
            return format!("Select mesh {what} to slide. Press Enter when done:");
        }
        let step = match self.base {
            None => "Point to slide from",
            Some(_) => "Point to slide towards",
        };
        match (self.number, self.percent) {
            (Some(n), true) => format!("{step}, for {} percent of each edge:", py_format_g(n)),
            (Some(n), false) => format!("{step}, for a distance of {}:", py_format_g(n)),
            (None, true) => format!("{step}, or type the percentage:"),
            (None, false) => format!("{step}, or type the distance:"),
        }
    }

    fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        if opt == "Percent" {
            let on = yes(value, self.percent).ok_or("Percent must be Yes or No")?;
            if on != self.percent {
                // The number meant something else.
                self.number = None;
            }
            self.percent = on;
            return Ok(());
        }
        self.edges = match value.as_deref().map(str::trim) {
            None => !self.edges,
            Some(v) if v.eq_ignore_ascii_case("Vertices") => false,
            Some(v) if v.eq_ignore_ascii_case("Edges") => true,
            Some(_) => return Err("Select must be Vertices or Edges".into()),
        };
        Ok(())
    }

    /// How far to go with the second point at `q`, and the direction.
    fn towards(&self, q: P3) -> Result<(P3, Amount), &'static str> {
        let base = self.base.ok_or("needs the point to slide from")?;
        let away = dist(base, q);
        if !(away.is_finite() && away > 1e-9) {
            return Err("the two points are at the same place");
        }
        let amount = match (self.number, self.percent) {
            (Some(n), true) => Amount::Share(n / 100.0),
            (Some(n), false) => Amount::Distance(n),
            (None, false) => Amount::Distance(away),
            (None, true) => return Err("type the percentage first"),
        };
        Ok(([0, 1, 2].map(|k| q[k] - base[k]), amount))
    }

    /// The picked vertices of each mesh.
    fn vertices(&self) -> Vec<(hd::Id, Vec<u32>)> {
        let by = by_object(&self.picks).into_iter();
        by.map(|(id, e)| (id, e.into_iter().flatten().collect()))
            .collect()
    }
}

impl App {
    fn slide(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").slide
    }

    /// Mesh vertices picked before the command answer the first prompt; a picked part of
    /// anything else is refused by name.
    pub(super) fn slide_begin(&mut self) -> Changed {
        let parts = self.sel_parts.clone();
        let mut picks = Vec::new();
        for (obj, kind, k) in parts {
            let id = hd::Id(obj.to_le_bytes());
            match self.geometry_of(id) {
                Some(Geometry::Mesh { .. }) if kind == PartKind::Vertex => picks.push((id, [k; 2])),
                Some(Geometry::Mesh { .. }) | None => {}
                Some(_) => {
                    let e = self.slide_not_a_mesh(id);
                    return self.curve_tool_end(format!("{e}; nothing changed"), false);
                }
            }
        }
        let s = self.slide();
        s.picked = !picks.is_empty();
        s.picks = picks;
        self.ask_curve_tool();
        quiet()
    }

    fn slide_not_a_mesh(&self, id: hd::Id) -> String {
        format!("{NAME}: '{}' is not a mesh", self.label_of(id))
    }

    /// An object named at the prompt: its vertices or edges are to be picked.
    pub(super) fn slide_objects(&mut self, ids: &[hd::Id]) -> Changed {
        self.scene.selected.clear();
        let other = ids
            .iter()
            .find(|id| !matches!(self.geometry_of(**id), Some(Geometry::Mesh { .. })));
        let said = match other {
            Some(id) => self.slide_not_a_mesh(*id),
            None => format!("{NAME}: click the vertices or edges of the mesh"),
        };
        self.curve_tool_say(said, false)
    }

    pub(super) fn slide_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        if let Err(e) = self.slide().set(opt, value) {
            return self.curve_tool_say(format!("{NAME}: {e}"), false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// Enter, or a number once the picks are made; `None` for any other answer.
    pub(super) fn slide_input(&mut self, text: &str) -> Option<Changed> {
        let s = self.slide();
        if text.is_empty() {
            let said = match (s.picks.is_empty(), s.picked) {
                (true, _) => return Some(self.curve_tool_cancel()),
                (_, true) => "click or type a point for the direction",
                _ => {
                    s.picked = true;
                    self.ask_curve_tool();
                    return Some(quiet());
                }
            };
            return Some(self.curve_tool_say(format!("{NAME}: {said}"), false));
        }
        let number = text.parse::<f64>().ok()?;
        let most = if s.percent { 100.0 } else { f64::MAX };
        let said = if !s.picked {
            "press Enter after the last pick, then type the number"
        } else if number > 0.0 && number <= most {
            s.number = Some(number);
            self.ask_curve_tool();
            return Some(quiet());
        } else if s.percent {
            "the percentage must be above 0 and at most 100"
        } else {
            "the distance must be a number above 0"
        };
        Some(self.curve_tool_say(format!("{NAME}: {said}"), false))
    }

    /// A press in a view: a vertex or an edge, then the points.
    pub(super) fn slide_click(&mut self, x: f64, y: f64) -> Changed {
        let s = self.slide();
        if s.picked {
            let first = s.base.is_none();
            let Some(p) = self.slide_target(x, y) else {
                return Changed::default();
            };
            let c = self.slide_put(p);
            if first {
                // Held and dragged, the release gives the second point.
                self.slide().press = Some([x, y]);
            }
            return c;
        }
        let edges = s.edges;
        let hit = if edges {
            self.mesh_edge_at(x, y)
        } else {
            self.mesh_vertex_at(x, y).map(|(id, k)| (id, [k; 2]))
        };
        let Some(hit) = hit else {
            let what = if edges { "edge" } else { "vertex" };
            let on = self.pick_object(x, y);
            let on = on.map(|k| &self.scene.doc.objects[k as usize]);
            let said = match on {
                Some(o) if !matches!(o.geometry, Geometry::Mesh { .. }) => {
                    self.slide_not_a_mesh(hd::Id(o.id))
                }
                _ => format!("{NAME}: there is no mesh {what} under the cursor"),
            };
            return self.curve_tool_say(said, false);
        };
        let s = self.slide();
        match s.picks.iter().position(|p| *p == hit) {
            Some(k) => {
                s.picks.remove(k);
            }
            None => s.picks.push(hit),
        }
        let edges = s.picks.iter().filter(|p| p.1[0] != p.1[1]).count();
        let vertices = s.picks.len() - edges;
        let mut said = Vec::new();
        if vertices > 0 || edges == 0 {
            said.push(plural(vertices, "vertex", "vertices"));
        }
        if edges > 0 {
            said.push(plural(edges, "edge", "edges"));
        }
        self.curve_tool_say(format!("{} picked", said.join(" and ")), false)
    }

    fn slide_put(&mut self, p: P3) -> Changed {
        let text = crate::app::world_pick_text(p);
        self.hud.cmd.message(format!("> {text}"));
        self.slide_point(p)
    }

    /// Where the cursor is: an object snap, else, after the first point, on the plane
    /// through it.
    fn slide_target(&self, x: f64, y: f64) -> Option<P3> {
        match self.crv_tool.as_ref()?.slide.base {
            Some(from) => self.held_target(from, x, y),
            None => self.snapped(x, y).map(|s| s.point),
        }
    }

    /// The button let go: away from where it gave the first point, that is the second.
    pub(crate) fn slide_release(&mut self, x: f64, y: f64) -> Option<Changed> {
        let r = self.crv_tool.as_mut().filter(|r| r.kind == Kind::Slide)?;
        let [px, py] = r.slide.press.take()?;
        if (x - px).hypot(y - py) <= 3.0 {
            return Some(quiet());
        }
        let c = match self.slide_target(x, y) {
            Some(p) => self.slide_put(p),
            None => quiet(),
        };
        self.sync();
        Some(c)
    }

    pub(super) fn slide_point(&mut self, q: P3) -> Changed {
        let s = self.slide();
        if s.base.is_none() {
            s.base = Some(q);
            self.ask_curve_tool();
            return quiet();
        }
        let (direction, amount) = match s.towards(q) {
            Ok(d) => d,
            Err(e) => return self.curve_tool_say(format!("{NAME}: {e}"), false),
        };
        let by = s.vertices();
        let ids: Vec<hd::Id> = by.iter().map(|o| o.0).collect();
        let done = self.edit_meshes_of(NAME, &ids, |doc, id, mesh| {
            let mine = &by.iter().find(|o| o.0 == id).expect("picked").1;
            let (v, f) = doc.mesh_faces(id).map_err(|e| read_error(mesh, e))?;
            let to = slide(&v, &f, mine, direction, amount);
            let line = report(&to, mesh);
            if to.moved == 0 {
                return Ok(Edit::Unchanged(line));
            }
            let archive = doc
                .mesh_archive_deformed(id, &to.vertices)
                .map_err(|e| read_error(mesh, e))?;
            let shown = hd::display::decode(&archive).map_err(|e| read_error(mesh, e))?;
            let hd::display::DisplayGeometry::Mesh { vertices, .. } = shown else {
                return Err(format!("'{mesh}' cannot be shown; not changed"));
            };
            Ok(Edit::Changed {
                line,
                archive,
                shown: Some(Geometry::Mesh {
                    vertices,
                    triangles: drawn(&f),
                }),
            })
        });
        match done {
            Ok((lines, changed)) => self.curve_tool_end(lines.join("\n"), changed),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    /// The picks, and the edges of the vertices that move as the cursor has them.
    pub(super) fn slide_wires(&self) -> Vec<Vec<P3>> {
        let Some(r) = self.crv_tool.as_ref() else {
            return Vec::new();
        };
        let camera = self.scene.camera();
        let [right, up, _] = camera.view_axes();
        let size = 4.0 / camera.pixels_per_unit();
        let way = (r.slide.base.and(self.cursor))
            .and_then(|(x, y)| self.slide_target(x, y))
            .and_then(|q| r.slide.towards(q).ok());
        let mine = r.slide.vertices();
        let mut out = Vec::new();
        for (id, v, f) in self.pickable_meshes() {
            let Some((_, picked)) = mine.iter().find(|o| o.0 == id) else {
                continue;
            };
            let to = match way {
                Some((direction, amount)) => slide(&v, &f, picked, direction, amount).vertices,
                None => v.clone(),
            };
            for e in edges(&f).into_keys() {
                let [a, b] = e.map(|k| k as usize);
                let whole = r.slide.picks.contains(&(id, e));
                if whole || to[a] != v[a] || to[b] != v[b] {
                    out.push(vec![to[a], to[b]]);
                }
            }
            for &k in picked {
                let p = to[k as usize];
                let corners = [(1., 1.), (-1., 1.), (-1., -1.), (1., -1.), (1., 1.)];
                let at = |(a, b)| [0, 1, 2].map(|c| p[c] + size * (a * right[c] + b * up[c]));
                out.push(corners.map(at).to_vec());
            }
        }
        out
    }
}

fn report(to: &Slid, mesh: &str) -> String {
    let count = |n| plural(n, "vertex", "vertices");
    let mut said = match to.moved {
        0 => format!("nothing of '{mesh}' moved"),
        n => format!("moved {} of '{mesh}'", count(n)),
    };
    if to.stopped > 0 {
        let n = count(to.stopped);
        said += &format!("; {n} stopped at the far end of a shorter edge");
    }
    if to.stuck > 0 {
        let n = count(to.stuck);
        said += &format!("; {n} stayed, without an edge that way");
    }
    said
}

#[cfg(test)]
#[path = "slide_tests.rs"]
mod tests;
