// SPDX-License-Identifier: GPL-3.0-or-later
//! RebuildUV (#1712), FitSrf (#1711) and SetSurfaceTangent (#1715), run by the host itself
//! (NEW in the native host) on the selected untrimmed surfaces. The geometry is
//! [`narwhal_pure_core::surface_dir`]; this module reads the options and makes ONE Undo
//! record per run (none when nothing changes).
//!
//! OURS (intended, reported): the options are typed on the command line after the command
//! name (`RebuildUV Direction=V PointCount=8`) and a nothing-selected run first asks for the
//! surfaces. Defaults: RebuildUV Direction=U, PointCount and Degree the surface's own,
//! DeleteInput=Yes; FitSrf Tolerance = the document tolerance, degrees kept, DeleteInput=Yes,
//! ReTrim=Yes. SetSurfaceTangent names its edge `Edge=U0|U1|V0|V1` (u or v at the start or
//! end of its domain) and its direction `Direction=x,y,z`; picking the edge in a viewport is
//! not implemented yet. Trimmed surfaces, polysurfaces, solids, curves and meshes refuse the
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
            "RebuildUV" => &["direction", "pointcount", "degree", "deleteinput"],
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
            (_, "pointcount") => o.point_count = Some(count(v, "PointCount")?),
            (_, "degree") => o.degree = Some(count(v, "Degree")?),
            (_, "udegree") => o.degrees[0] = Some(count(v, "UDegree")?),
            (_, "vdegree") => o.degrees[1] = Some(count(v, "VDegree")?),
            (_, "deleteinput") => {
                o.delete_input = yes_no(v).map_err(|e| format!("DeleteInput {e}"))?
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
struct HeightOpts {
    path: String,
    c1: [f64; 3],
    c2: Option<[f64; 3]>,
    samples: [usize; 2],
    height: f64,
    points: bool,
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

fn parse_height(words: &[&str]) -> Result<HeightOpts, String> {
    let mut o = HeightOpts {
        path: String::new(),
        c1: [0.0; 3],
        c2: None,
        samples: [10, 10],
        height: 1.0,
        points: false,
    };
    let mut path = Vec::new();
    for w in words {
        let Some((k, v)) = w.split_once('=') else {
            path.push(*w);
            continue;
        };
        match k.to_ascii_lowercase().as_str() {
            "corner1" => o.c1 = triple(v, "Corner1")?,
            "corner2" => o.c2 = Some(triple(v, "Corner2")?),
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
            "output" => match v.to_ascii_lowercase().as_str() {
                "controlpoints" => o.points = false,
                "points" => o.points = true,
                "mesh" => return Err("Heightfield Output=Mesh is not implemented yet".into()),
                _ => return Err("Output is ControlPoints, Points or Mesh".into()),
            },
            _ => return Err(format!("\"{w}\" is not an option")),
        }
    }
    o.path = path.join(" ").trim_matches('"').to_string();
    if o.path.is_empty() {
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
        let bytes = std::fs::read(&o.path)
            .map_err(|e| format!("the image {:?} could not be read ({e})", o.path))?;
        let (w, h, rgba) = crate::document::decode_image(&bytes)
            .map_err(|e| format!("the image {:?}: {e}", o.path))?;
        let c2 =
            o.c2.unwrap_or([o.c1[0] + f64::from(w), o.c1[1] + f64::from(h), o.c1[2]]);
        let [nu, nv] = o.samples;
        let pts = hf::sample_grid(w as usize, h as usize, &rgba, nu, nv, o.c1, c2, o.height)?;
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
        let (pu, pv) = ((nu - 1).min(3), (nv - 1).min(3));
        let surface = NurbsSurface {
            order: [pu + 1, pv + 1],
            count: [nu, nv],
            knots: [hf::clamped_knots(nu, pu), hf::clamped_knots(nv, pv)],
            cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
            rational: false,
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
            "Heightfield: a {nu} x {nv} control point surface from a {w} x {h} image"
        ))
    }

    /// Runs this module's commands by name (the options follow on the line).
    pub(super) fn surface_dir_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-', '!']);
        let name = *NAMES.iter().find(|n| n.eq_ignore_ascii_case(word))?;
        let rest: Vec<&str> = words.collect();
        self.hud.cmd.set_last(name);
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
        let mut made: Vec<([u8; 16], Geometry)> = Vec::new();
        let mut lines = Vec::new();
        for id in &ids {
            let label = self.label_of(*id);
            let geometry = self.geometry_of(*id);
            let Some(Geometry::Brep { faces, edges }) = &geometry else {
                return Err(format!("'{label}' is not a surface"));
            };
            if !crate::authority::surface_object(faces, edges) {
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
            let at = |e: String| format!("'{label}' {e}");
            let new = match name {
                "RebuildUV" => {
                    let mut cur = s.clone();
                    let mut worst: f64 = 0.0;
                    for &d in &o.dirs {
                        let p = o.degree.unwrap_or(cur.order[d] - 1);
                        let n = o.point_count.unwrap_or(cur.count[d]);
                        let (r, dev) = sd::rebuild_one_direction(&cur, d, n, p).map_err(at)?;
                        worst = worst.max(dev);
                        cur = r;
                    }
                    lines.push(format!(
                        "RebuildUV: {label}: {} x {} control points, degree {} x {}; largest deviation {}",
                        cur.count[0],
                        cur.count[1],
                        cur.order[0] - 1,
                        cur.order[1] - 1,
                        g(worst)
                    ));
                    if cur == s {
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
                .map(|(id, _)| self.layer_id_of(hd::Id(*id)))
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
    use crate::document::Face;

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
        typed(&mut a, "SetSurfaceTangent\n");
        assert!(said(&a, "type the edge and the direction"), "{}", log(&a));
        assert_eq!(undos(&a), n);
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
        typed(
            &mut a,
            &format!("Heightfield {} Output=Mesh\n", file.display()),
        );
        assert!(said(&a, "Output=Mesh is not implemented yet"));
        assert_eq!(undos(&a), n + 1);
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
