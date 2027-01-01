// SPDX-License-Identifier: GPL-3.0-or-later
//! RebuildUV (#1712), FitSrf (#1711) and SetSurfaceTangent (#1715), run by the host itself
//! (NEW in the native host) on the selected untrimmed surfaces. The geometry is
//! [`narwhal_pure_core::surface_dir`]; this module reads the options and makes ONE Undo
//! record per run (none when nothing changes).
//!
//! OURS (intended, reported): the options are typed on the command line after the command
//! name (`RebuildUV Direction=V PointCount=8`) and a nothing-selected run first asks for the
//! surfaces. Defaults: RebuildUV Direction=U, PointCount the surface's own, Degree 3 (MEASURED),
//! Type=Normal (the others refused by name), ReTrim=Yes (trimmed refused; No drops the trims),
//! DeleteInput=Yes; FitSrf Tolerance = the document tolerance, degrees kept, DeleteInput=Yes,
//! ReTrim=Yes. SetSurfaceTangent names its edge `Edge=U0|U1|V0|V1` (u or v at the start or
//! end of its domain) and its direction `Direction=x,y,z`; typed with no options it picks the edge, the base point
//! and the direction point instead (B38.14, MEASURED). Heightfield with no typed corner
//! chooses the image and picks the two corners on the CPlane (B38.15, MEASURED); Output=Mesh
//! makes a quad mesh with its vertices at the samples, and a surface takes at most 10000
//! samples (MEASURED); Output=Interpolate passes the surface through the samples and VertexColors=Yes colours the mesh's vertices from the image (B38.15, MEASURED; typed names OURS); the image as a texture is not implemented yet. Trimmed surfaces, polysurfaces, solids, curves and meshes refuse the
//! whole run by name and nothing changes.
use super::{App, Changed};
use crate::document::{Geometry, NurbsSurface};
use narwhal_host_document as hd;
use narwhal_pure_core::surface_dir::{self as sd, Edge, Srf};

pub(super) const NAMES: [&str; 4] = ["RebuildUV", "FitSrf", "SetSurfaceTangent", "Heightfield"];

fn to_srf(s: &NurbsSurface) -> Srf {
    Srf {
        order: s.order,
        count: s.count,
        knots: s.knots.clone(),
        cvs: s.cvs.clone(),
        rational: s.rational,
    }
}

/// RebuildUV's rebuild of `s` in the chosen directions, with its largest deviation.
fn rebuilt(o: &Opts, s: &Srf) -> Result<(Srf, f64), String> {
    let mut cur = s.clone();
    let mut worst: f64 = 0.0;
    for &d in &o.dirs {
        let n = o.point_count.unwrap_or(cur.count[d]);
        // MEASURED (rebuild.htm#RebuildUV): "to degree 3". DERIVED: fewer
        // points than 4 take the highest degree they allow.
        let p = o.degree.unwrap_or(3.min(n.saturating_sub(1)).max(1));
        let (r, dev) = sd::rebuild_one_direction(&cur, d, n, p)?;
        worst = worst.max(dev);
        cur = r;
    }
    Ok((cur, worst))
}

fn rebuilt_line(label: &str, cur: &Srf, worst: f64) -> String {
    format!(
        "RebuildUV: {label}: {} x {} control points, degree {} x {}; largest deviation {}",
        cur.count[0],
        cur.count[1],
        cur.order[0] - 1,
        cur.order[1] - 1,
        g(worst)
    )
}

fn from_srf(s: Srf) -> NurbsSurface {
    NurbsSurface {
        order: s.order,
        count: s.count,
        knots: s.knots,
        cvs: s.cvs,
        rational: s.rational,
    }
}

fn g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(v)
}

/// The run's options.
#[derive(Clone, Debug, PartialEq)]
struct Opts {
    dirs: Vec<usize>,
    point_count: Option<usize>,
    degree: Option<usize>,
    delete_input: bool,
    tolerance: Option<f64>,
    degrees: [Option<usize>; 2],
    retrim: bool,
    edge: Option<Edge>,
    direction: Option<[f64; 3]>,
    /// RebuildUV CurrentLayer (MEASURED "The output will be on the current layer").
    current_layer: bool,
}

fn yes_no(v: &str) -> Result<bool, String> {
    match v.to_ascii_lowercase().as_str() {
        "yes" | "y" => Ok(true),
        "no" | "n" => Ok(false),
        _ => Err("is Yes or No".into()),
    }
}

fn parse(name: &str, words: &[&str]) -> Result<Opts, String> {
    let mut o = Opts {
        dirs: vec![0],
        point_count: None,
        degree: None,
        delete_input: true,
        tolerance: None,
        degrees: [None, None],
        retrim: true,
        edge: None,
        direction: None,
        current_layer: false,
    };
    let count = |v: &str, what: &str| {
        v.parse::<usize>()
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| format!("{what} must be a whole number"))
    };
    for w in words {
        let (k, v) = w.split_once('=').unwrap_or((w, ""));
        let key = k.to_ascii_lowercase();
        let allowed: &[&str] = match name {
            "RebuildUV" => &[
                "direction",
                "pointcount",
                "degree",
                "deleteinput",
                "currentlayer",
                "type",
                "retrim",
            ],
            "FitSrf" => &["tolerance", "udegree", "vdegree", "deleteinput", "retrim"],
            _ => &["edge", "direction"],
        };
        if !allowed.contains(&key.as_str()) {
            return Err(format!("\"{w}\" is not an option"));
        }
        match (name, key.as_str()) {
            ("RebuildUV", "direction") => {
                o.dirs = match v.to_ascii_lowercase().as_str() {
                    "u" => vec![0],
                    "v" => vec![1],
                    "both" => vec![0, 1],
                    _ => return Err("Direction is U, V or Both".into()),
                }
            }
            // MEASURED (rebuild.htm#RebuildUV): Type=Loose|Normal|Straight|Tight|Uniform.
            // OURS: the least-squares rebuild here is offered as Normal; the others are
            // refused by name.
            ("RebuildUV", "type") => match v.to_ascii_lowercase().as_str() {
                "normal" => {}
                "loose" | "straight" | "tight" | "uniform" => {
                    return Err(format!("Type={v} is not implemented yet (Type=Normal is)"))
                }
                _ => return Err("Type is Loose, Normal, Straight, Tight or Uniform".into()),
            },
            (_, "pointcount") => o.point_count = Some(count(v, "PointCount")?),
            (_, "degree") => o.degree = Some(count(v, "Degree")?),
            (_, "udegree") => o.degrees[0] = Some(count(v, "UDegree")?),
            (_, "vdegree") => o.degrees[1] = Some(count(v, "VDegree")?),
            (_, "deleteinput") => {
                o.delete_input = yes_no(v).map_err(|e| format!("DeleteInput {e}"))?
            }
            (_, "currentlayer") => {
                o.current_layer = yes_no(v).map_err(|e| format!("CurrentLayer {e}"))?
            }
            (_, "retrim") => o.retrim = yes_no(v).map_err(|e| format!("ReTrim {e}"))?,
            (_, "tolerance") => match v.parse::<f64>() {
                // Help MEASURED: "Type 0 (zero) to use the current absolute tolerance."
                Ok(0.0) => o.tolerance = None,
                Ok(t) if t.is_finite() && t > 0.0 => o.tolerance = Some(t),
                _ => return Err("Tolerance must be 0 (document tolerance) or positive".into()),
            },
            (_, "edge") => {
                o.edge = Some(
                    Edge::ALL
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(v))
                        .map(|(_, e)| *e)
                        .ok_or("Edge is U0, U1, V0 or V1")?,
                )
            }
            (_, "direction") => {
                let p: Vec<f64> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                match p[..] {
                    [x, y, z] if x.is_finite() && y.is_finite() && z.is_finite() => {
                        o.direction = Some([x, y, z])
                    }
                    _ => return Err("Direction is x,y,z".into()),
                }
            }
            _ => return Err(format!("\"{w}\" is not an option")),
        }
    }
    Ok(o)
}

/// Heightfield's typed line: the image path (the words before the first option), then
/// `Corner1=x,y[,z]` (default 0,0,0), `Corner2=x,y` (default the image's pixel size),
/// `SamplePoints=U,V` (default 10,10), `Height=h` (default 1) and
/// `Output=ControlPoints|Points|Mesh`.
#[derive(Clone, Debug)]
pub(super) struct HeightOpts {
    path: String,
    c1: [f64; 3],
    c2: Option<[f64; 3]>,
    samples: [usize; 2],
    height: f64,
    points: bool,
    /// Output=Mesh (MEASURED "Mesh with vertexes at sample locations").
    mesh: bool,
    /// A corner was typed: the surface is made at once, with no picks.
    typed_corner: bool,
    /// Output=Interpolate (MEASURED "Interpolate surface through samples": the surface
    /// passes through each sample; the typed name is OURS).
    interpolate: bool,
    /// VertexColors=Yes (MEASURED "Create vertex colors (mesh only)"; the typed name OURS).
    colors: bool,
}

fn triple(v: &str, what: &str) -> Result<[f64; 3], String> {
    let p: Vec<f64> = v
        .split(',')
        .map(|x| x.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .map_err(|_| format!("{what} is x,y or x,y,z"))?;
    match p[..] {
        [x, y] => Ok([x, y, 0.0]),
        [x, y, z] => Ok([x, y, z]),
        _ => Err(format!("{what} is x,y or x,y,z")),
    }
}

/// MEASURED (heightfield.htm): a surface samples at most 10000 points.
const SURFACE_SAMPLES: usize = 10_000;

fn parse_height(words: &[&str]) -> Result<HeightOpts, String> {
    let mut o = HeightOpts {
        path: String::new(),
        c1: [0.0; 3],
        c2: None,
        samples: [10, 10],
        height: 1.0,
        points: false,
        mesh: false,
        typed_corner: false,
        interpolate: false,
        colors: false,
    };
    let mut path = Vec::new();
    for w in words {
        let Some((k, v)) = w.split_once('=') else {
            path.push(*w);
            continue;
        };
        match k.to_ascii_lowercase().as_str() {
            "corner1" => {
                o.c1 = triple(v, "Corner1")?;
                o.typed_corner = true;
            }
            "corner2" => {
                o.c2 = Some(triple(v, "Corner2")?);
                o.typed_corner = true;
            }
            "height" => {
                o.height = v
                    .parse()
                    .ok()
                    .filter(|h: &f64| h.is_finite())
                    .ok_or("Height must be a number")?
            }
            "samplepoints" => {
                let n: Vec<usize> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                o.samples = match n[..] {
                    [u, v] if u >= 2 && v >= 2 => [u, v],
                    _ => return Err("SamplePoints is U,V, each at least 2".into()),
                }
            }
            "output" => {
                (o.points, o.mesh, o.interpolate) = match v.to_ascii_lowercase().as_str() {
                    "controlpoints" => (false, false, false),
                    "points" => (true, false, false),
                    "mesh" => (false, true, false),
                    "interpolate" => (false, false, true),
                    _ => return Err("Output is ControlPoints, Interpolate, Points or Mesh".into()),
                }
            }
            "vertexcolors" => o.colors = yes_no(v).map_err(|e| format!("VertexColors {e}"))?,
            _ => return Err(format!("\"{w}\" is not an option")),
        }
    }
    o.path = path.join(" ").trim_matches('"').to_string();
    if o.colors && !o.mesh {
        return Err("VertexColors=Yes is for Output=Mesh only".into());
    }
    // MEASURED (heightfield.htm): "Sample count is ___ of 10000 (surface only)".
    let count = o.samples[0] * o.samples[1];
    if !o.mesh && !o.points && count > SURFACE_SAMPLES {
        return Err(format!(
            "SamplePoints gives a sample count of {count}; a surface takes at most \
             {SURFACE_SAMPLES} (Output=Mesh takes more)"
        ));
    }
    if o.path.is_empty() && o.typed_corner {
        return Err(
            "type the image file: Heightfield <file.png> Corner2=x,y SamplePoints=U,V Height=h"
                .into(),
        );
    }
    Ok(o)
}

impl App {
    /// Heightfield: one surface (or points) from the image, ONE Undo record.
    fn heightfield_run(&mut self, words: &[&str]) -> Result<String, String> {
        use narwhal_pure_core::heightfield as hf;
        let o = parse_height(words)?;
        let (w, h, rgba) = heightfield_image(&o)?;
        let c2 =
            o.c2.unwrap_or([o.c1[0] + f64::from(w), o.c1[1] + f64::from(h), o.c1[2]]);
        let [nu, nv] = o.samples;
        let pts = hf::sample_grid(w as usize, h as usize, &rgba, nu, nv, o.c1, c2, o.height)?;
        self.heightfield_add(&o, w, h, pts)
    }

    /// Heightfield from picked corners: `first`, and the second's CPlane offset `d` made
    /// the image's aspect ratio. The base is parallel to the CPlane (MEASURED), heights
    /// along its z; every control point is an exact affine image of the sampled grid.
    fn heightfield_place(
        &mut self,
        o: &HeightOpts,
        first: [f64; 3],
        [x, y, z]: [[f64; 3]; 3],
        d: [f64; 2],
    ) -> Result<String, String> {
        use narwhal_pure_core::heightfield as hf;
        let (w, h, rgba) = heightfield_image(o)?;
        let c = aspect_corner(d, w, h);
        let [nu, nv] = o.samples;
        let local = hf::sample_grid(
            w as usize,
            h as usize,
            &rgba,
            nu,
            nv,
            [0.0; 3],
            [c[0], c[1], 0.0],
            o.height,
        )?;
        let pts = local
            .iter()
            .map(|l| [0, 1, 2].map(|k| first[k] + l[0] * x[k] + l[1] * y[k] + l[2] * z[k]))
            .collect();
        self.heightfield_add(o, w, h, pts)
    }

    fn heightfield_add(
        &mut self,
        o: &HeightOpts,
        w: u32,
        h: u32,
        pts: Vec<[f64; 3]>,
    ) -> Result<String, String> {
        use narwhal_pure_core::heightfield as hf;
        let [nu, nv] = o.samples;
        self.ensure_authority()?;
        if o.points {
            let geometry = pts.iter().map(|p| Geometry::Point(*p)).collect();
            self.add_named("Point", geometry, Vec::new())?;
            self.scene.selected.clear();
            return Ok(format!(
                "Heightfield: {} points from a {w} x {h} image",
                nu * nv
            ));
        }
        if o.mesh {
            // One quad per sample cell, its vertices exactly the samples.
            let at = |i: usize, j: usize| (i * nv + j) as u32;
            let faces = (0..nu - 1)
                .flat_map(|i| {
                    (0..nv - 1)
                        .map(move |j| [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)])
                })
                .collect();
            let (mut archive, shown) = super::curves1::mesh_prims::Mesh {
                vertices: pts,
                faces,
            }
            .stored()?;
            if o.colors {
                let (w, h, rgba) = heightfield_image(o)?;
                let rgb = hf::sample_colors(w as usize, h as usize, &rgba, nu, nv);
                archive = hd::build::mesh_with_vertex_colors(&archive, &rgb)
                    .map_err(|e| e.message().trim().to_string())?;
            }
            if let Some(a) = self.history.authority.as_mut() {
                a.pending_archives = vec![archive].into();
            }
            let made = self.add_named("Mesh", vec![shown], Vec::new());
            if let Some(a) = self.history.authority.as_mut() {
                a.pending_archives.clear();
            }
            made?;
            self.scene.selected.clear();
            return Ok(format!(
                "Heightfield: a {nu} x {nv} vertex mesh from a {w} x {h} image"
            ));
        }
        let (pu, pv) = ((nu - 1).min(3), (nv - 1).min(3));
        let surface = if o.interpolate {
            // interpolate_grid takes point (i, j) at j * nu + i.
            let rows: Vec<[f64; 3]> = (0..nv)
                .flat_map(|j| (0..nu).map(move |i| (i, j)))
                .map(|(i, j)| pts[i * nv + j])
                .collect();
            let g = narwhal_pure_core::srf_pt_grid::interpolate_grid(
                &rows,
                [nu, nv],
                [pu, pv],
                [false; 2],
            )
            .map_err(|e| format!("the surface through the samples cannot be made ({e:?})"))?;
            NurbsSurface {
                order: [g.degree[0] + 1, g.degree[1] + 1],
                count: g.count,
                // openNURBS form: without the first and last knot.
                knots: g.knots.map(|k| k[1..k.len() - 1].to_vec()),
                cvs: g
                    .poles
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2], 1.0])
                    .collect(),
                rational: false,
            }
        } else {
            NurbsSurface {
                order: [pu + 1, pv + 1],
                count: [nu, nv],
                knots: [hf::clamped_knots(nu, pu), hf::clamped_knots(nv, pv)],
                cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
                rational: false,
            }
        };
        let face = crate::document::Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let g = Geometry::Brep {
            faces: vec![face],
            edges: Vec::new(),
        };
        self.add_named("Surface", vec![g], Vec::new())?;
        self.scene.selected.clear();
        Ok(format!(
            "Heightfield: a {nu} x {nv} {} surface from a {w} x {h} image (sample \
             count {} of {SURFACE_SAMPLES})",
            if o.interpolate {
                "interpolated"
            } else {
                "control point"
            },
            nu * nv
        ))
    }

    /// Runs this module's commands by name (the options follow on the line).
    pub(super) fn surface_dir_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-', '!']);
        let name = *NAMES.iter().find(|n| n.eq_ignore_ascii_case(word))?;
        let rest: Vec<&str> = words.collect();
        self.hud.cmd.set_last(name);
        if name == "SetSurfaceTangent" && rest.is_empty() {
            // MEASURED (setsurfacetangent.htm): pick the edge, base point, direction point.
            return Some(self.surface_pick_begin(name, None));
        }
        if name == "Heightfield" {
            match parse_height(&rest) {
                Ok(o) if !o.typed_corner => return Some(self.heightfield_begin(o)),
                _ => {}
            }
        }
        let run = if name == "Heightfield" {
            self.heightfield_run(&rest)
        } else {
            self.surface_dir_run(name, &rest)
        };
        let (message, changed) = match run {
            Ok(m) => (m, true),
            Err(e) => (format!("{name}: {e}; nothing changed"), false),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        })
    }

    /// RebuildUV ReTrim=Yes (MEASURED rebuild.htm#RebuildUV "Trims the rebuilt surface with
    /// the original trimming curves"): when the selection holds trimmed surfaces or
    /// single-face masters, each is rebuilt and keeps its trims in (u, v) on the rebuilt
    /// surface (OURS: the edges move with the surface, by at most the deviation reported),
    /// all in ONE Undo record. None: nothing selected is trimmed (the ordinary run).
    fn rebuild_uv_retrim(&mut self, o: &Opts, ids: &[hd::Id]) -> Option<Result<String, String>> {
        use hd::display::DisplayGeometry as D;
        let a = self.history.authority.as_ref()?;
        let mut trimmed = Vec::new();
        for id in ids {
            let untrimmed = match self.geometry_of(*id) {
                Some(Geometry::Brep { faces, edges }) => {
                    crate::authority::surface_object(&faces, &edges) || faces.len() != 1
                }
                Some(Geometry::Solid(_)) => false,
                _ => true,
            };
            if untrimmed {
                continue;
            }
            match a.doc.display(*id) {
                Ok(D::Brep { faces, .. }) if faces.len() == 1 => {
                    trimmed.push((*id, faces[0].surface.clone()))
                }
                _ => {}
            }
        }
        if trimmed.is_empty() {
            return None;
        }
        Some((|| {
            if trimmed.len() != ids.len() {
                return Err("select the trimmed surfaces on their own -- rebuilding trimmed                      and untrimmed surfaces in one ReTrim=Yes run is not implemented yet"
                    .into());
            }
            let mut lines = Vec::new();
            let mut new = Vec::new();
            for (id, surface) in &trimmed {
                let label = self.label_of(*id);
                let s = Srf {
                    order: surface.order,
                    count: surface.count,
                    knots: surface.knots.clone(),
                    cvs: surface.cvs.clone(),
                    rational: surface.rational,
                };
                let (r, worst) = rebuilt(o, &s).map_err(|e| format!("'{label}' {e}"))?;
                lines.push(rebuilt_line(&label, &r, worst) + "; trims kept");
                let r = hd::display::NurbsSurface {
                    order: r.order,
                    count: r.count,
                    knots: r.knots,
                    cvs: r.cvs,
                    rational: r.rational,
                };
                let a = self.history.authority.as_ref().ok_or("no document")?;
                let p = a
                    .doc
                    .retrimmed_surface(*id, &r)
                    .map_err(|e| format!("'{label}' {}", e.message().trim()))?;
                new.push((*id, p));
            }
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let err = |e: hd::Error| e.message().trim().to_string();
            let current = a.layer()?;
            let mut placed = Vec::new();
            for (id, p) in new {
                placed.push(if o.delete_input {
                    a.doc.place_replacement(id, p).map_err(err)?
                } else {
                    let layer = match (o.current_layer, a.doc.object(id)) {
                        (false, Some(s)) => s.attributes.layer,
                        _ => current,
                    };
                    a.doc.place_prepared(p, layer).map_err(err)?
                });
            }
            let replace = o.delete_input;
            a.step("RebuildUV", |t| {
                for p in placed {
                    if replace {
                        t.replace_object(p)?;
                    } else {
                        t.add_object(p)?;
                    }
                }
                Ok(())
            })?;
            self.history.refresh_all(&mut self.scene.doc)?;
            self.scene.rebuild();
            if !replace {
                self.scene.selected.clear();
            }
            Ok(lines.join("\n"))
        })())
    }

    fn surface_dir_run(&mut self, name: &str, words: &[&str]) -> Result<String, String> {
        let o = parse(name, words)?;
        if name == "FitSrf" && o.tolerance.is_none() {
            // The document tolerance, which must be positive too.
            let t = self.fit_tolerance();
            if !(t.is_finite() && t > 0.0) {
                return Err("Tolerance must be a positive number".into());
            }
        }
        let tolerance = o.tolerance.unwrap_or_else(|| self.fit_tolerance());
        if name == "SetSurfaceTangent" && (o.edge.is_none() || o.direction.is_none()) {
            return Err(
                "type the edge and the direction: SetSurfaceTangent Edge=U0|U1|V0|V1 \
                 Direction=x,y,z (picking the edge is not implemented yet)"
                    .into(),
            );
        }
        self.ensure_authority()?;
        let ids: Vec<hd::Id> = (self.scene.selected.iter())
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| hd::Id(o.id))
            .collect();
        if ids.is_empty() {
            return Err("select untrimmed surfaces first".into());
        }
        if name == "RebuildUV" && o.retrim {
            if let Some(r) = self.rebuild_uv_retrim(&o, &ids) {
                return r;
            }
        }
        let mut made: Vec<([u8; 16], Geometry)> = Vec::new();
        let mut lines = Vec::new();
        for id in &ids {
            let label = self.label_of(*id);
            let geometry = self.geometry_of(*id);
            let Some(Geometry::Brep { faces, edges }) = &geometry else {
                return Err(format!("'{label}' is not a surface"));
            };
            // RebuildUV ReTrim (MEASURED "Trims the rebuilt surface with the original
            // trimming curves"): with No a trimmed single surface is rebuilt whole, its
            // trims dropped. OURS: Yes first.
            let untrim = name == "RebuildUV" && !o.retrim && faces.len() == 1;
            if untrim {
                // The underlying surface is rebuilt below; its trims are dropped.
            } else if name == "RebuildUV"
                && faces.len() == 1
                && !crate::authority::surface_object(faces, edges)
            {
                return Err(format!(
                    "'{label}' is trimmed -- RebuildUV ReTrim=Yes of trimmed surfaces is not \
                     implemented yet (ReTrim=No rebuilds the whole surface without its trims)"
                ));
            } else if !crate::authority::surface_object(faces, edges) {
                return Err(if name == "FitSrf" && o.retrim {
                    format!("'{label}' is trimmed or a polysurface -- FitSrf ReTrim=Yes of trimmed surfaces is not implemented yet")
                } else if name == "FitSrf" {
                    format!("'{label}' is trimmed and ReTrim=No would lose its trims")
                } else {
                    format!("'{label}' is trimmed or a polysurface -- not implemented yet")
                });
            }
            let s = to_srf(&faces[0].surface);
            let mut face = faces[0].clone();
            if untrim {
                face.outer_loop.clear();
                face.inner_loops.clear();
                face.uv_loops.clear();
            }
            let at = |e: String| format!("'{label}' {e}");
            let new = match name {
                "RebuildUV" => {
                    let (cur, worst) = rebuilt(&o, &s).map_err(at)?;
                    lines.push(rebuilt_line(&label, &cur, worst));
                    if cur == s && !untrim {
                        continue;
                    }
                    cur
                }
                "FitSrf" => {
                    let f = sd::fit_surface(&s, tolerance, o.degrees).map_err(at)?;
                    lines.push(format!(
                        "FitSrf: {label}: {} x {} control points (from {} x {}); approximate: largest deviation {}",
                        f.surface.count[0],
                        f.surface.count[1],
                        s.count[0],
                        s.count[1],
                        g(f.deviation)
                    ));
                    face.planar = false;
                    f.surface
                }
                _ => {
                    let (edge, dir) = (o.edge.expect("checked"), o.direction.expect("checked"));
                    let r = sd::set_edge_tangent(&s, edge, dir).map_err(at)?;
                    if r == s {
                        lines.push(format!("SetSurfaceTangent: {label}: already that tangent"));
                        continue;
                    }
                    lines.push(format!(
                        "SetSurfaceTangent: {label}: tangent set along the edge"
                    ));
                    face.planar = false;
                    r
                }
            };
            face.surface = from_srf(new);
            made.push((
                id.0,
                Geometry::Brep {
                    faces: vec![face],
                    edges: Vec::new(),
                },
            ));
        }
        if made.is_empty() {
            return Err(format!("{}; the surfaces are unchanged", lines.join("; ")));
        }
        let names: Vec<String> = made
            .iter()
            .filter_map(|(id, _)| self.display_name(hd::Id(*id)))
            .collect();
        // SetSurfaceTangent always edits in place; the others follow DeleteInput.
        if o.delete_input || name == "SetSurfaceTangent" {
            let keep = self.selection_names();
            let res = self
                .history
                .modify_each(&mut self.scene.doc, &names, |id, g| {
                    let (_, n) = made.iter().find(|(k, _)| k == id).ok_or("lost")?;
                    *g = n.clone();
                    Ok(())
                });
            self.scene.rebuild();
            self.select_names(&keep);
            res?;
        } else {
            let layers = made
                .iter()
                .map(|(id, _)| {
                    if o.current_layer {
                        None
                    } else {
                        self.layer_id_of(hd::Id(*id))
                    }
                })
                .collect();
            let geometry = made.into_iter().map(|(_, g)| g).collect();
            self.add_named("Surface", geometry, layers)?;
            self.scene.selected.clear();
        }
        Ok(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::{Face, NurbsCurve};

    fn knots(n: usize, p: usize, a: f64, b: f64) -> Vec<f64> {
        let spans = n - p;
        let mut k = vec![a; p];
        k.extend((1..spans).map(|i| a + (b - a) * i as f64 / spans as f64));
        k.extend(std::iter::repeat_n(b, p));
        k
    }

    /// A bicubic `nu` x `nv` surface over [0, 9] x [0, 6] with height `h`.
    fn grid(nu: usize, nv: usize, h: impl Fn(usize, usize) -> f64) -> Geometry {
        let mut cvs = Vec::new();
        for i in 0..nu {
            for j in 0..nv {
                let x = 9.0 * i as f64 / (nu - 1) as f64;
                let y = 6.0 * j as f64 / (nv - 1) as f64;
                cvs.extend([x, y, h(i, j), 1.0]);
            }
        }
        Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order: [4, 4],
                    count: [nu, nv],
                    knots: [knots(nu, 3, 0.0, 9.0), knots(nv, 3, 0.0, 6.0)],
                    cvs,
                    rational: false,
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    fn surface(a: &App, k: usize) -> NurbsSurface {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Brep { faces, .. } => faces[0].surface.clone(),
            g => panic!("not a surface: {g:?}"),
        }
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn log(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }
    fn said(a: &App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
    }
    fn with(g: Geometry) -> App {
        let mut a = app();
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a
    }

    /// RebuildUV in U to 8 points: V knots and count exactly the input's, one Undo record,
    /// Undo restores the input; fewer points than Degree + 1 is refused with no record.
    #[test]
    fn rebuild_uv_changes_u_only_with_one_undo() {
        let src = grid(4, 4, |i, j| ((i * 3 + j * 5) % 4) as f64 * 0.7);
        let Geometry::Brep { faces, .. } = &src else {
            unreachable!()
        };
        let before = faces[0].surface.clone();
        let mut a = with(src.clone());
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "RebuildUV Direction=U PointCount=8\n");
        let s = surface(&a, 0);
        assert_eq!(s.count, [8, 4], "{}", log(&a));
        assert_eq!(s.knots[1], before.knots[1]);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(surface(&a, 0), before);
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "RebuildUV PointCount=3 Degree=3\n");
        assert!(said(&a, "less than Degree + 1"), "{}", log(&a));
        assert_eq!(undos(&a), n);
        assert_eq!(surface(&a, 0), before);
    }

    /// B38.16 Type and ReTrim (MEASURED rebuild.htm#RebuildUV): Type=Normal is the rebuild,
    /// the other types are refused by name; a trimmed surface is refused with ReTrim=Yes
    /// and with ReTrim=No is rebuilt whole, its trims dropped, in one Undo record.
    #[test]
    fn rebuild_uv_type_and_retrim() {
        let src = grid(4, 4, |i, j| ((i * 3 + j * 5) % 4) as f64 * 0.7);
        let mut a = with(src);
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "RebuildUV Type=Tight PointCount=6\n");
        assert!(said(&a, "Type=Tight is not implemented yet"), "{}", log(&a));
        assert_eq!(undos(&a), n);
        typed(&mut a, "RebuildUV Type=Normal PointCount=6\n");
        assert_eq!(surface(&a, 0).count, [6, 4], "{}", log(&a));
        // The surface as a decoded trimmed face: a square trim inside its domain.
        let square = |a: [f64; 3], b: [f64; 3]| NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
            rational: false,
        };
        if let Geometry::Brep { faces, .. } = &mut a.scene.doc.objects[0].geometry {
            faces[0].outer_loop = vec![square([1., 1., 0.], [8., 1., 0.])];
            faces[0].uv_loops = vec![vec![square([1., 1., 0.], [8., 1., 0.])]];
        }
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "RebuildUV PointCount=5\n");
        assert!(
            said(&a, "ReTrim=Yes of trimmed surfaces is not implemented yet"),
            "{}",
            log(&a)
        );
        assert_eq!(undos(&a), n);
        a.scene.selected = vec![0];
        typed(&mut a, "RebuildUV PointCount=5 ReTrim=No\n");
        assert_eq!(undos(&a), n + 1, "{}", log(&a));
        match &a.scene.doc.objects[0].geometry {
            Geometry::Brep { faces, .. } => {
                assert_eq!(faces[0].surface.count, [5, 4]);
                assert!(faces[0].uv_loops.is_empty() && faces[0].outer_loop.is_empty());
            }
            g => panic!("{g:?}"),
        }
    }

    /// B38.16 (MEASURED rebuild.htm#RebuildUV "to degree 3"): a degree-1 surface rebuilt
    /// with no Degree typed becomes degree 3 in that direction only; CurrentLayer=Yes with
    /// DeleteInput=No puts the copy on the current layer.
    #[test]
    fn rebuild_uv_defaults_to_degree_three_and_current_layer() {
        let mut g = grid(6, 4, |i, j| ((i + 2 * j) % 3) as f64 * 0.5);
        if let Geometry::Brep { faces, .. } = &mut g {
            let s = &mut faces[0].surface;
            s.order = [2, 4];
            s.knots[0] = knots(6, 1, 0.0, 9.0);
        }
        let mut a = with(g);
        a.scene.selected = vec![0];
        typed(&mut a, "RebuildUV Direction=U PointCount=6\n");
        let s = surface(&a, 0);
        assert_eq!((s.order, s.count), ([4, 4], [6, 4]), "{}", log(&a));
        let src_layer = a.layer_id_of(hd::Id(a.scene.doc.objects[0].id));
        let authority = a.history.authority.as_mut().unwrap();
        let other = hd::Layer {
            id: hd::Id::new_random(),
            name: "Other".into(),
            ..authority.doc.layers()[0].clone()
        };
        let other = authority.step("Layer", |t| t.add_layer(other)).unwrap();
        authority.set_current_layer(other).unwrap();
        a.scene.selected = vec![0];
        typed(
            &mut a,
            "RebuildUV PointCount=7 DeleteInput=No CurrentLayer=Yes\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 2, "{}", log(&a));
        let copy = a.layer_id_of(hd::Id(a.scene.doc.objects[1].id));
        let current = a.history.authority.as_ref().unwrap().doc.current_layer();
        assert_eq!(copy, Some(current));
        assert_ne!(copy, src_layer);
    }

    /// FitSrf at 0.01 of a bumpy 10 x 10: fewer control points, the deviation reported;
    /// Tolerance=-1 refused with nothing changed; Tolerance=0 is the document tolerance
    /// (help MEASURED: "Type 0 (zero) to use the current absolute tolerance").
    #[test]
    fn fit_srf_reduces_points_within_tolerance() {
        let mut a = with(grid(10, 10, |i, j| {
            let (x, y) = (i as f64 / 9.0, j as f64 / 9.0);
            (3.0 * x).sin() * (2.0 * y).cos()
        }));
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "FitSrf Tolerance=-1\n");
        assert!(
            said(&a, "Tolerance must be 0 (document tolerance) or positive"),
            "{}",
            log(&a)
        );
        assert_eq!(undos(&a), n);
        a.scene.selected = vec![0];
        typed(&mut a, "FitSrf Tolerance=0.01\n");
        let s = surface(&a, 0);
        assert!(s.count[0] * s.count[1] < 100, "{}", log(&a));
        assert!(said(&a, "approximate: largest deviation"), "{}", log(&a));
        assert_eq!(undos(&a), n + 1);
    }

    /// FitSrf Tolerance=0 fits at the document tolerance instead of refusing.
    #[test]
    fn fit_srf_tolerance_zero_is_the_document_tolerance() {
        let mut a = with(grid(10, 10, |i, j| {
            let (x, y) = (i as f64 / 9.0, j as f64 / 9.0);
            (3.0 * x).sin() * (2.0 * y).cos()
        }));
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "FitSrf Tolerance=0\n");
        assert!(said(&a, "approximate: largest deviation"), "{}", log(&a));
        assert_eq!(undos(&a), n + 1);
    }

    /// SetSurfaceTangent Edge=V0 at 45 degrees: the edge row is exact, the second row
    /// moved; one Undo record. Without the options it asks for them by name.
    #[test]
    fn set_surface_tangent_moves_the_second_row_only() {
        let src = grid(5, 4, |_, _| 0.0);
        let mut a = with(src);
        let before = surface(&a, 0);
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "SetSurfaceTangent Edge=V0 Direction=0,1,1\n");
        let s = surface(&a, 0);
        assert_eq!(undos(&a), n + 1, "{}", log(&a));
        for i in 0..5 {
            let e = (i * 4) * 4;
            assert_eq!(s.cvs[e..e + 4], before.cvs[e..e + 4], "edge row exact");
            let q = (i * 4 + 1) * 4;
            let d = [
                s.cvs[q] - s.cvs[e],
                s.cvs[q + 1] - s.cvs[e + 1],
                s.cvs[q + 2] - s.cvs[e + 2],
            ];
            assert!(d[0].abs() < 1e-12 && (d[1] - d[2]).abs() < 1e-12 && d[1] > 0.0);
        }
    }

    /// A 4 x 4 checker PNG: the surface's CV heights are 0 and Height exactly; a missing
    /// image is refused with no Undo record.
    #[test]
    fn heightfield_checker_heights_exact() {
        let dir = std::env::temp_dir().join(format!("nw-hf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("checker.png");
        {
            let f = std::fs::File::create(&file).unwrap();
            let mut e = png::Encoder::new(std::io::BufWriter::new(f), 4, 4);
            e.set_color(png::ColorType::Grayscale);
            let mut w = e.write_header().unwrap();
            let data: Vec<u8> = (0..16)
                .map(|k| if (k / 4 + k % 4) % 2 == 0 { 255 } else { 0 })
                .collect();
            w.write_image_data(&data).unwrap();
        }
        let mut a = app();
        let n = undos(&a);
        typed(&mut a, "Heightfield /no/such/image.png\n");
        assert!(said(&a, "could not be read"), "{}", log(&a));
        assert_eq!(undos(&a), n);
        typed(
            &mut a,
            &format!(
                "Heightfield {} SamplePoints=4,4 Height=2.5 Corner2=3,3\n",
                file.display()
            ),
        );
        assert_eq!(undos(&a), n + 1, "{}", log(&a));
        let s = surface(&a, 0);
        assert_eq!(s.count, [4, 4]);
        let zs: Vec<f64> = s.cvs.chunks_exact(4).map(|c| c[2]).collect();
        assert!(zs.iter().all(|z| *z == 0.0 || *z == 2.5), "{zs:?}");
        assert_eq!(zs.iter().filter(|z| **z == 2.5).count(), 8);
        assert!(said(&a, "(sample count 16 of 10000)"), "{}", log(&a));
        // B38.15 (MEASURED "Mesh with vertexes at sample locations"): the same samples as
        // the vertices of a 3 x 3 quad mesh, exactly; one Undo record.
        typed(
            &mut a,
            &format!(
                "Heightfield {} SamplePoints=4,4 Height=2.5 Corner2=3,3 Output=Mesh\n",
                file.display()
            ),
        );
        assert_eq!(undos(&a), n + 2, "{}", log(&a));
        let k = a.scene.doc.objects.len() - 1;
        match &a.scene.doc.objects[k].geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => {
                assert_eq!((vertices.len(), triangles.len()), (16, 18));
                let want: Vec<[f64; 3]> =
                    s.cvs.chunks_exact(4).map(|c| [c[0], c[1], c[2]]).collect();
                assert_eq!(vertices, &want);
            }
            g => panic!("not a mesh: {g:?}"),
        }
        // MEASURED "Sample count is ___ of 10000 (surface only)".
        typed(
            &mut a,
            &format!(
                "Heightfield {} SamplePoints=101,100 Corner2=3,3\n",
                file.display()
            ),
        );
        assert!(
            said(&a, "a sample count of 10100; a surface takes at most 10000"),
            "{}",
            log(&a)
        );
        assert_eq!(undos(&a), n + 2);
        // B38.15 (MEASURED "Interpolate surface through samples"): the surface passes
        // through every sample exactly (at the interpolation parameters).
        typed(
            &mut a,
            &format!(
                "Heightfield {} SamplePoints=4,4 Height=2.5 Corner2=3,3 Output=Interpolate\n",
                file.display()
            ),
        );
        assert!(said(&a, "4 x 4 interpolated surface"), "{}", log(&a));
        let k = a.scene.doc.objects.len() - 1;
        let srf = surface(&a, k);
        let samples: Vec<[f64; 3]> = s.cvs.chunks_exact(4).map(|c| [c[0], c[1], c[2]]).collect();
        assert_ne!(srf, s, "not the control point surface");
        let rows: Vec<[f64; 3]> = (0..16).map(|k| samples[(k % 4) * 4 + k / 4]).collect();
        let g = narwhal_pure_core::srf_pt_grid::interpolate_grid(&rows, [4, 4], [3, 3], [false; 2])
            .unwrap();
        let on = crate::tess::surface_grid(&srf, &g.params[0], &g.params[1]).unwrap();
        for i in 0..4 {
            for j in 0..4 {
                let (p, q) = (on[i][j], samples[i * 4 + j]);
                let d = (0..3).map(|c| (p[c] - q[c]).powi(2)).sum::<f64>().sqrt();
                assert!(d < 1e-9, "sample {i},{j} missed by {d}");
            }
        }
        // MEASURED "Create vertex colors (mesh only)": each vertex takes its sample's colour.
        typed(
            &mut a,
            &format!(
                "Heightfield {} SamplePoints=4,4 Height=2.5 Corner2=3,3 VertexColors=Yes\n",
                file.display()
            ),
        );
        assert!(
            said(&a, "VertexColors=Yes is for Output=Mesh only"),
            "{}",
            log(&a)
        );
        typed(
            &mut a,
            &format!(
                "Heightfield {} SamplePoints=4,4 Height=2.5 Corner2=3,3 Output=Mesh VertexColors=Yes\n",
                file.display()
            ),
        );
        let k = a.scene.doc.objects.len() - 1;
        let id = hd::Id(a.scene.doc.objects[k].id);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let rgb = hd::build::mesh_vertex_colors(&doc.geometry_archive(id).unwrap()).unwrap();
        let want: Vec<[u8; 3]> = samples
            .iter()
            .map(|p| if p[2] > 1.0 { [255; 3] } else { [0; 3] })
            .collect();
        assert_eq!(rgb, want);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// B38.14 (MEASURED setsurfacetangent.htm): pick the edge, then the base and the
    /// direction points -- the same exact result as the typed options.
    #[test]
    fn set_surface_tangent_picks_the_edge_and_two_points() {
        let mut a = with(grid(5, 4, |_, _| 0.0));
        let before = surface(&a, 0);
        let n = undos(&a);
        a.scene.selected.clear();
        typed(&mut a, "SetSurfaceTangent\n");
        assert!(a.crv_tool.is_some(), "{}", log(&a));
        let (x, y) = crate::snap::project(a.scene.camera(), [4.5, 0.0, 0.0]).unwrap();
        a.click(x, y);
        assert_eq!(
            a.crv_tool.as_ref().unwrap().sdc_edge_name(),
            Some("V0"),
            "{}",
            log(&a)
        );
        typed(&mut a, "1,1,1\n1,2,2\n");
        assert!(a.crv_tool.is_none(), "{}", log(&a));
        assert_eq!(undos(&a), n + 1, "{}", log(&a));
        let s = surface(&a, 0);
        for i in 0..5 {
            let e = (i * 4) * 4;
            assert_eq!(s.cvs[e..e + 4], before.cvs[e..e + 4], "edge row exact");
            let q = (i * 4 + 1) * 4;
            let d = [
                s.cvs[q] - s.cvs[e],
                s.cvs[q + 1] - s.cvs[e + 1],
                s.cvs[q + 2] - s.cvs[e + 2],
            ];
            assert!(
                d[0].abs() < 1e-12 && (d[1] - d[2]).abs() < 1e-12 && d[1] > 0.0,
                "{d:?}"
            );
        }
        // A click off every edge picks nothing.
        typed(&mut a, "SetSurfaceTangent\n");
        a.click(1.0, 1.0);
        assert!(
            said(&a, "no untrimmed surface edge under the cursor"),
            "{}",
            log(&a)
        );
    }

    #[test]
    fn the_heightfield_rectangle_keeps_the_image_aspect() {
        assert_eq!(aspect_corner([4.0, 9.0], 4, 2), [4.0, 2.0]);
        assert_eq!(aspect_corner([-4.0, -1.0], 4, 2), [-4.0, -2.0]);
        assert_eq!(aspect_corner([6.0, 6.0], 2, 4), [6.0, 12.0]);
    }

    fn chooser_cancels(
        _: bool,
        _: &str,
        _: &std::path::Path,
        _: &[(&str, &[&str])],
    ) -> crate::app::Chosen {
        crate::app::Chosen::Cancelled
    }

    /// B38.15 (MEASURED heightfield.htm): choose the image, pick the first corner, the
    /// second corner (the rectangle takes the image's aspect) or type a length.
    #[test]
    fn heightfield_picks_the_image_and_two_corners() {
        let dir = std::env::temp_dir().join(format!("nw-hf2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("wide.png");
        {
            let f = std::fs::File::create(&file).unwrap();
            let mut e = png::Encoder::new(std::io::BufWriter::new(f), 4, 2);
            e.set_color(png::ColorType::Grayscale);
            let mut w = e.write_header().unwrap();
            w.write_image_data(&[0, 255, 0, 255, 255, 0, 255, 0])
                .unwrap();
        }
        let mut a = app();
        a.file_chooser = chooser_cancels;
        let n = undos(&a);
        typed(&mut a, "Heightfield\n");
        assert!(said(&a, "Heightfield cancelled"), "{}", log(&a));
        assert!(a.crv_tool.is_none());
        typed(
            &mut a,
            &format!("Heightfield {} SamplePoints=4,2\n", file.display()),
        );
        assert!(a.crv_tool.is_some(), "{}", log(&a));
        typed(&mut a, "1,1,0\n5,9,0\n");
        assert_eq!(undos(&a), n + 1, "{}", log(&a));
        let s = surface(&a, 0);
        let xs: Vec<f64> = s.cvs.chunks_exact(4).map(|c| c[0]).collect();
        let ys: Vec<f64> = s.cvs.chunks_exact(4).map(|c| c[1]).collect();
        let span = |v: &[f64]| {
            (
                v.iter().cloned().fold(f64::INFINITY, f64::min),
                v.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
            )
        };
        assert_eq!((span(&xs), span(&ys)), ((1.0, 5.0), (1.0, 3.0)));
        // A typed length: 8 wide, 4 high.
        typed(
            &mut a,
            &format!(
                "Heightfield {} SamplePoints=4,2\n0,0,0\n8\n",
                file.display()
            ),
        );
        assert_eq!(undos(&a), n + 2, "{}", log(&a));
        let s = surface(&a, 1);
        let ys: Vec<f64> = s.cvs.chunks_exact(4).map(|c| c[1]).collect();
        assert_eq!(span(&ys), (0.0, 4.0));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A curve in the selection refuses the run by name.
    #[test]
    fn a_curve_refuses_the_run() {
        let mut a = with(grid(4, 4, |_, _| 0.0));
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        let n = undos(&a);
        a.scene.selected = vec![0, 1];
        typed(&mut a, "RebuildUV PointCount=6\n");
        assert!(said(&a, "is not a surface; nothing changed"), "{}", log(&a));
        assert_eq!(undos(&a), n);
    }
}

/// SetSurfaceTangent and Heightfield picked in the viewport (B38.14, B38.15).
#[derive(Clone, Debug, Default)]
pub(super) struct Pick {
    /// SetSurfaceTangent: the picked edge.
    edge: Option<(hd::Id, Edge)>,
    /// The picked points: the tangent's base and direction points, or the two corners.
    points: Vec<[f64; 3]>,
    /// Heightfield: the chosen image and the typed options.
    height: Option<Box<HeightOpts>>,
}

/// The second Heightfield corner, in CPlane x/y offsets from the first: the picked offset
/// `d` (or a typed length along x), its rectangle made the image's aspect ratio
/// (MEASURED heightfield.htm "The shape of the pick rectangle will match the aspect ratio
/// of the image file"; DERIVED: the width is kept and the height follows).
pub(super) fn aspect_corner(d: [f64; 2], w: u32, h: u32) -> [f64; 2] {
    let width = d[0];
    let sy = if d[1] < 0.0 { -1.0 } else { 1.0 };
    [width, sy * width.abs() * f64::from(h) / f64::from(w)]
}

impl App {
    /// Heightfield or SetSurfaceTangent started with nothing typed: pick in the viewport.
    fn surface_pick_begin(&mut self, name: &str, height: Option<HeightOpts>) -> Changed {
        let c = self.curve_tool_command(name).unwrap_or_default();
        if let Some(r) = self.crv_tool.as_mut() {
            r.sdc.height = height.map(Box::new);
        }
        c
    }

    pub(super) fn surface_pick_prompt(&self) -> Option<String> {
        let r = self.crv_tool.as_ref()?;
        let p = &r.sdc;
        // MEASURED step texts (setsurfacetangent.htm, heightfield.htm).
        Some(
            match (r.kind, p.edge.is_some(), p.points.len()) {
                (super::curves1::Kind::SetSurfaceTangent, false, _) => {
                    "Select an untrimmed surface edge:"
                }
                (super::curves1::Kind::SetSurfaceTangent, true, 0) => {
                    "Base point for tangent direction:"
                }
                (super::curves1::Kind::SetSurfaceTangent, true, _) => "Second direction point:",
                (super::curves1::Kind::Heightfield, _, 0) => "First corner:",
                (super::curves1::Kind::Heightfield, _, _) => "Second corner or length:",
                _ => return None,
            }
            .to_string(),
        )
    }

    /// The untrimmed surface edge drawn nearest window pixel (x, y), within the curve pick
    /// radius.
    fn surface_edge_at(&self, x: f64, y: f64) -> Option<(hd::Id, Edge)> {
        let cam = self.view_camera(x, y)?;
        let mut best: Option<(f64, hd::Id, Edge)> = None;
        for o in &self.scene.doc.objects {
            if self.scene.doc.locked.contains(&o.id) {
                continue;
            }
            let Geometry::Brep { faces, edges } = &o.geometry else {
                continue;
            };
            if !crate::authority::surface_object(faces, edges) {
                continue;
            }
            let s = &faces[0].surface;
            let dom = |d: usize| [s.knots[d][s.order[d] - 2], s.knots[d][s.count[d] - 1]];
            for (_, e) in Edge::ALL {
                let (d, end) = match e {
                    Edge::U0 => (0, 0),
                    Edge::U1 => (0, 1),
                    Edge::V0 => (1, 0),
                    Edge::V1 => (1, 1),
                };
                let [a, b] = dom(1 - d);
                let along: Vec<f64> = (0..=32).map(|k| a + (b - a) * k as f64 / 32.0).collect();
                let at = [dom(d)[end]];
                let (us, vs) = if d == 0 {
                    (&at[..], &along[..])
                } else {
                    (&along[..], &at[..])
                };
                let pts = crate::tess::surface_grid(s, us, vs)
                    .unwrap_or_default()
                    .concat();
                let screen: Vec<[f64; 2]> = pts
                    .iter()
                    .filter_map(|p| crate::snap::project(cam, *p).map(|(a, b)| [a, b]))
                    .collect();
                let away = screen
                    .windows(2)
                    .map(|w| seg_dist(w[0], w[1], [x, y]))
                    .fold(f64::INFINITY, f64::min);
                if away <= crate::pick::CURVE_PICK_PX && best.is_none_or(|b| away < b.0) {
                    best = Some((away, hd::Id(o.id), e));
                }
            }
        }
        best.map(|(_, id, e)| (id, e))
    }

    pub(super) fn surface_pick_click(&mut self, x: f64, y: f64) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        if r.kind == super::curves1::Kind::SetSurfaceTangent && r.sdc.edge.is_none() {
            let Some(hit) = self.surface_edge_at(x, y) else {
                return self.curve_tool_say(
                    "SetSurfaceTangent: there is no untrimmed surface edge under the cursor".into(),
                    false,
                );
            };
            self.crv_tool.as_mut().expect("running").sdc.edge = Some(hit);
            self.ask_curve_tool();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        match self.snapped(x, y) {
            Some(s) => self.surface_pick_point(s.point),
            None => Changed::default(),
        }
    }

    pub(super) fn surface_pick_input(&mut self, text: &str) -> Changed {
        let kind = self.crv_tool.as_ref().expect("running").kind;
        let name = if kind == super::curves1::Kind::Heightfield {
            "Heightfield"
        } else {
            "SetSurfaceTangent"
        };
        if text.is_empty() {
            return self.curve_tool_end(format!("{name} cancelled"), false);
        }
        if let Some(p) = super::curves1::typed_point(text) {
            return self.surface_pick_point(p);
        }
        let r = self.crv_tool.as_ref().expect("running");
        if kind == super::curves1::Kind::Heightfield && r.sdc.points.len() == 1 {
            if let Ok(len) = text.parse::<f64>() {
                if len.is_finite() && len != 0.0 {
                    return self.heightfield_corners(None, Some(len));
                }
            }
        }
        self.curve_tool_say(format!("Unknown answer \"{text}\""), false)
    }

    fn surface_pick_point(&mut self, q: [f64; 3]) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if r.kind == super::curves1::Kind::SetSurfaceTangent && r.sdc.edge.is_none() {
            return quiet_redraw();
        }
        r.sdc.points.push(q);
        if r.sdc.points.len() < 2 {
            self.ask_curve_tool();
            return quiet_redraw();
        }
        if r.kind == super::curves1::Kind::Heightfield {
            return self.heightfield_corners(Some(q), None);
        }
        let ((id, edge), [p, q]) = (r.sdc.edge.expect("picked"), [r.sdc.points[0], q]);
        let d = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
        if d == [0.0; 3] {
            r.sdc.points.pop();
            return self.curve_tool_say(
                "SetSurfaceTangent: the direction point is the base point".into(),
                false,
            );
        }
        let Some(k) = self.scene.doc.objects.iter().position(|o| o.id == id.0) else {
            return self.curve_tool_end("SetSurfaceTangent: the surface is gone".into(), false);
        };
        let keep = std::mem::replace(&mut self.scene.selected, vec![k as u32]);
        let edge_name = Edge::ALL.iter().find(|(_, e)| *e == edge).expect("named").0;
        let words = [
            format!("Edge={edge_name}"),
            format!("Direction={},{},{}", d[0], d[1], d[2]),
        ];
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let run = self.surface_dir_run("SetSurfaceTangent", &words);
        self.surface_pick_end("SetSurfaceTangent", run, keep)
    }

    fn surface_pick_end(
        &mut self,
        name: &str,
        run: Result<String, String>,
        keep: Vec<u32>,
    ) -> Changed {
        let (msg, changed) = match run {
            Ok(m) => (m, true),
            Err(e) => {
                self.scene.selected = keep;
                (format!("{name}: {e}; nothing changed"), false)
            }
        };
        self.curve_tool_end(msg, changed);
        Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        }
    }

    /// Heightfield's second corner: a picked point, or a typed length along the CPlane x.
    fn heightfield_corners(&mut self, picked: Option<[f64; 3]>, length: Option<f64>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let first = r.sdc.points[0];
        let Some(o) = r.sdc.height.as_deref().cloned() else {
            return self.curve_tool_end("Heightfield: no image chosen".into(), false);
        };
        let [_, x, y, z] = self.scene.camera().cplane;
        let along = |p: [f64; 3], a: [f64; 3]| {
            (p[0] - first[0]) * a[0] + (p[1] - first[1]) * a[1] + (p[2] - first[2]) * a[2]
        };
        let d = match (picked, length) {
            (Some(p), _) => [along(p, x), along(p, y)],
            (None, Some(l)) => [l, l],
            _ => [0.0, 0.0],
        };
        let run = self.heightfield_place(&o, first, [x, y, z], d);
        let keep = self.scene.selected.clone();
        if run.is_err() {
            if let Some(r) = self.crv_tool.as_mut() {
                r.sdc.points.truncate(1);
            }
        }
        match run {
            Err(e) => self.curve_tool_say(format!("Heightfield: {e}"), false),
            ok => self.surface_pick_end("Heightfield", ok, keep),
        }
    }
}

fn quiet_redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn seg_dist(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
    };
    (a[0] + t * dx - p[0]).hypot(a[1] + t * dy - p[1])
}

fn heightfield_image(o: &HeightOpts) -> Result<(u32, u32, Vec<u8>), String> {
    let bytes = std::fs::read(&o.path)
        .map_err(|e| format!("the image {:?} could not be read ({e})", o.path))?;
    crate::document::decode_image(&bytes).map_err(|e| format!("the image {:?}: {e}", o.path))
}

impl App {
    /// Heightfield with no typed corner: choose the image (MEASURED "Select an image
    /// file.") unless one was typed, then pick the two corners.
    fn heightfield_begin(&mut self, mut o: HeightOpts) -> Changed {
        if o.path.is_empty() {
            let start = super::start_dir(None);
            match (self.file_chooser)(
                false,
                "Select an image file",
                &start,
                &[("Image files", &["png", "jpg", "jpeg"])],
            ) {
                super::Chosen::Path(p) => o.path = p.to_string_lossy().into_owned(),
                super::Chosen::Cancelled => {
                    self.hud.cmd.message(String::from("Heightfield cancelled"));
                    self.sync();
                    return quiet_redraw();
                }
                super::Chosen::Unavailable => {
                    self.hud
                        .cmd
                        .message(format!("Heightfield: {}", super::typed_hint("Heightfield")));
                    self.sync();
                    return quiet_redraw();
                }
            }
        }
        if let Err(e) = heightfield_image(&o) {
            self.hud
                .cmd
                .message(format!("Heightfield: {e}; nothing changed"));
            self.sync();
            return quiet_redraw();
        }
        self.surface_pick_begin("Heightfield", Some(o))
    }
}

#[cfg(test)]
impl Pick {
    pub(super) fn edge_name(&self) -> Option<&'static str> {
        let (_, e) = self.edge?;
        Edge::ALL.iter().find(|(_, x)| *x == e).map(|(n, _)| *n)
    }
}

#[cfg(all(test, feature = "exact"))]
mod retrim_tests {
    use super::super::boolean_bg_tests::doc;
    use super::super::facecmds::tests::with_fixture;
    use super::super::tests::typed;
    use super::*;
    use hd::display::DisplayGeometry as D;

    extern "C" {
        fn narwhal_geometry_core_surface_properties_v1(
            input: *const u8,
            length: usize,
            epsilon: f64,
            output: *mut f64,
        ) -> i32;
    }

    fn area(a: &App, id: hd::Id) -> f64 {
        let b = doc(a).object(id).unwrap().master.clone().unwrap().bintools;
        let mut out = [0.0; 5];
        let p = out.as_mut_ptr();
        let s =
            unsafe { narwhal_geometry_core_surface_properties_v1(b.as_ptr(), b.len(), 1e-9, p) };
        assert_eq!(s, 0);
        out[0]
    }

    fn face(a: &App, id: hd::Id) -> hd::display::Face {
        match doc(a).display(id).unwrap() {
            D::Brep { mut faces, .. } if faces.len() == 1 => faces.remove(0),
            g => panic!("{g:?}"),
        }
    }

    /// B38.16 (MEASURED rebuild.htm#RebuildUV ReTrim "Trims the rebuilt surface with the
    /// original trimming curves"): a single-face master (a bicubic B-spline face with a
    /// round hole, an exact solid in the document) is rebuilt to 6 points in U and keeps
    /// its outer boundary and its hole, in ONE Undo record; Undo restores it.
    #[test]
    fn rebuild_uv_retrim_keeps_the_hole_of_a_single_face_master() {
        let (mut a, id) = with_fixture(20, false);
        let before = face(&a, id);
        assert_eq!((before.surface.count, before.loops.len()), ([5, 4], 2));
        let (a0, n) = (area(&a, id), doc(&a).undo_count());
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id == id.0)
            .unwrap();
        a.scene.selected = vec![k as u32];
        typed(&mut a, "RebuildUV PointCount=6\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("6 x 4 control points") && t.contains("trims kept"),
            "{t}"
        );
        assert_eq!(doc(&a).undo_count(), n + 1, "{t}");
        let after = face(&a, id);
        assert_eq!(after.surface.count, [6, 4]);
        assert_eq!(after.loops.len(), 2, "outer boundary and hole kept");
        let a1 = area(&a, id);
        // The hole (area about 7) is still out of it; the rebuild moves the rest little.
        assert!((a1 - a0).abs() < 0.02 * a0, "area {a0} -> {a1}");
        typed(&mut a, "Undo\n");
        assert_eq!(face(&a, id).surface, before.surface);
    }
}
