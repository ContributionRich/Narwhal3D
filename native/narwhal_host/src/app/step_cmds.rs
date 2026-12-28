// SPDX-License-Identifier: GPL-3.0-or-later
//! ArraySrf (#1523), Bounce (#1524), ContinueCurve (#1525) and MoveCrv (#1526): stepped
//! commands run by the host inside `shape_cmds` (its `Stage::Step`); the exact geometry is
//! `step_geom`. Every run that changes the document is ONE Undo record.
//!
//! OURS (flagged): ArraySrf's source X is the CPlane X made perpendicular to the up
//! direction; Bounce's Reflections start at 10 and ArrowLength at 0; ContinueCurve and
//! MoveCrv take a typed object name optionally followed by a point ("name x,y,z") in place
//! of a click near the curve; MoveCrv's segment is the one nearest the move-from point.
//! Options without an implementation say "not implemented yet" and change nothing.
use super::step_geom as sg;
use super::{App, Changed};
use crate::document::{Face, Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_command_core::protocol::StepKind;
use narwhal_host_document as hd;

pub(super) const NAMES: [&str; 4] = ["ArraySrf", "Bounce", "ContinueCurve", "MoveCrv"];

/// Does `name` run here (`ArraySrf` / `Bounce` first take objects through `Objects`)?
pub(super) fn is_step(name: &str) -> bool {
    NAMES.contains(&name)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Ask {
    /// ArraySrf: base point, up point, target surface, U count, V count.
    Base,
    Up,
    Surface,
    CountU,
    CountV,
    /// Bounce: ray start, then a point on its direction.
    Start,
    Direction,
    /// ContinueCurve / MoveCrv: the curve.
    Curve,
    /// ContinueCurve: the next control point.
    Next,
    /// MoveCrv: the point to move from, then to.
    From,
    To,
}

#[derive(Clone, Debug)]
pub(super) struct State {
    pub ask: Ask,
    base: P3,
    up: Option<P3>,
    surface: Option<String>,
    count_u: usize,
    start: P3,
    curve: Option<(String, NurbsCurve)>,
    at_start: bool,
    points: Vec<P3>,
    from: P3,
}

impl Default for State {
    fn default() -> Self {
        Self {
            ask: Ask::Base,
            base: [0.0; 3],
            up: None,
            surface: None,
            count_u: 0,
            start: [0.0; 3],
            curve: None,
            at_start: false,
            points: Vec::new(),
            from: [0.0; 3],
        }
    }
}

/// Sticky options between runs.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sticky {
    count_u: usize,
    count_v: usize,
    reflections: usize,
    arrow: f64,
    end_only: bool,
    copy: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        // OURS: the first values offered.
        Self {
            count_u: 3,
            count_v: 3,
            reflections: 10,
            arrow: 0.0,
            end_only: false,
            copy: false,
        }
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

fn py_g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(if v == 0.0 { 0.0 } else { v })
}

/// The first step after the objects (`ArraySrf`, `Bounce`) or at the start (the others).
pub(super) fn first_ask(name: &str) -> Ask {
    match name {
        "ArraySrf" => Ask::Base,
        "Bounce" => Ask::Start,
        _ => Ask::Curve,
    }
}

pub(super) fn objects_prompt(name: &str, s: &Sticky) -> String {
    match name {
        "ArraySrf" => "Select objects to array on the surface. Press Enter when done".into(),
        _ => format!(
            "Select surfaces to reflect from ( InfinitePlane  Reflections={}  ArrowLength={} ). \
             Press Enter when done",
            s.reflections,
            py_g(s.arrow)
        ),
    }
}

pub(super) fn prompt(name: &str, st: &State, s: &Sticky) -> String {
    let move_opts = || format!("( End={}  Copy={} )", yes(s.end_only), yes(s.copy));
    match st.ask {
        Ask::Base => "Base point for the objects ( Mode=UV  Preview )".into(),
        Ask::Up => "Up direction for the objects. Press Enter for the CPlane Z axis".into(),
        Ask::Surface => "Select the target surface".into(),
        Ask::CountU => format!("Number in the u direction <{}>:", s.count_u),
        Ask::CountV => format!("Number in the v direction <{}>:", s.count_v),
        Ask::Start => format!(
            "Ray start point ( Reflections={}  ArrowLength={}  Object )",
            s.reflections,
            py_g(s.arrow)
        ),
        Ask::Direction => "Ray direction".into(),
        Ask::Curve if name == "MoveCrv" => {
            format!("Select the polyline segment to move {}", move_opts())
        }
        Ask::Curve => "Select an open curve near an end ( SubCrv )".into(),
        Ask::Next => {
            "Next point ( Sharp  Close  AutoClose  PersistentClose  Undo ). Press Enter when done"
                .into()
        }
        Ask::From => format!("Point to move from {}", move_opts()),
        Ask::To => format!("Point to move to {}", move_opts()),
    }
}

pub(super) fn kind(ask: &Ask) -> StepKind {
    match ask {
        Ask::Surface | Ask::Curve => StepKind::Objects,
        Ask::CountU | Ask::CountV => StepKind::Number,
        _ => StepKind::Point,
    }
}

/// A typed `name=value` option.
fn split_option(word: &str) -> (&str, Option<&str>) {
    match word.split_once('=') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (word, None),
    }
}

/// An option word of `name`'s current step: `Ok(true)` handled, `Ok(false)` not an option.
pub(super) fn option(name: &str, ask: &Ask, word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = split_option(word);
    let is = |k: &str| key.eq_ignore_ascii_case(k);
    let not_yet = |k: &str| Err(format!("{name}: {k} is not implemented yet"));
    match name {
        "ArraySrf" => {
            if is("Mode") {
                return match value {
                    Some(v) if v.eq_ignore_ascii_case("UV") => Ok(true),
                    _ => not_yet("Mode=Isocurve"),
                };
            }
            if is("Preview") {
                return not_yet("Preview");
            }
        }
        "Bounce" if matches!(ask, Ask::Start) || value.is_some() => {
            if is("InfinitePlane") || is("IP") {
                return not_yet("InfinitePlane");
            }
            if is("Object") {
                return not_yet("Object");
            }
            if is("Reflections") {
                let v = value.ok_or("Bounce: type Reflections=<count>")?;
                match v.parse::<usize>() {
                    Ok(n) if n >= 1 => s.reflections = n,
                    _ => {
                        return Err("Bounce: Reflections must be a whole number of 1 or more".into())
                    }
                }
                return Ok(true);
            }
            if is("ArrowLength") {
                let v = value.ok_or("Bounce: type ArrowLength=<length>")?;
                match v.parse::<f64>() {
                    Ok(a) if a.is_finite() && a >= 0.0 => s.arrow = a,
                    _ => return Err("Bounce: ArrowLength must be 0 or a positive length".into()),
                }
                return Ok(true);
            }
        }
        "ContinueCurve" => {
            for k in ["Close", "AutoClose", "PersistentClose", "SubCrv"] {
                if is(k) {
                    return not_yet(k);
                }
            }
        }
        "MoveCrv" => {
            if is("End") {
                s.end_only = value.map_or(!s.end_only, |v| v.eq_ignore_ascii_case("Yes"));
                return Ok(true);
            }
            if is("Copy") {
                s.copy = value.map_or(!s.copy, |v| v.eq_ignore_ascii_case("Yes"));
                return Ok(true);
            }
        }
        _ => {}
    }
    Ok(false)
}

fn typed_point(word: &str) -> Option<P3> {
    super::round_hole::typed_point(word)
}

impl App {
    fn step_state(&mut self) -> Option<(&'static str, &mut State)> {
        let r = self.shapec.as_mut()?;
        Some((r.name, &mut r.step))
    }

    fn step_say(&mut self, msg: String) -> Changed {
        if !msg.is_empty() {
            self.hud.cmd.message(msg);
        }
        self.shapec_ask();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    fn step_faces(&self, name: &str, id: &str) -> Result<Vec<Face>, String> {
        let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == id) else {
            return Err(format!("{name}: {id} is no longer in the document"));
        };
        let label = self.label_of(hd::Id(o.id));
        match &o.geometry {
            Geometry::Brep { faces, .. } if !faces.is_empty() => Ok(faces.clone()),
            Geometry::Solid(_) => Err(format!(
                "{name}: '{label}' is an exact solid; its faces are not implemented yet here"
            )),
            _ => Err(format!("{name}: '{label}' is not a surface")),
        }
    }

    /// Typed text at a step.
    pub(super) fn step_input(&mut self, word: &str) -> Changed {
        let Some((name, st)) = self.step_state() else {
            return Changed::default();
        };
        let ask = st.ask.clone();
        if !word.is_empty() {
            match option(name, &ask, word, &mut self.shapec_sticky.step) {
                Ok(true) => return self.step_say(String::new()),
                Ok(false) => {}
                Err(e) => return self.step_say(e),
            }
        }
        match ask {
            Ask::Up if word.is_empty() => {
                self.step_state().expect("running").1.ask = Ask::Surface;
                self.scene.selected.clear();
                self.step_say(String::new())
            }
            Ask::CountU | Ask::CountV => {
                let sticky = &mut self.shapec_sticky.step;
                let old = if ask == Ask::CountU {
                    sticky.count_u
                } else {
                    sticky.count_v
                };
                let n = if word.is_empty() {
                    old
                } else {
                    match word.parse::<usize>() {
                        Ok(n) if n >= 1 => n,
                        _ => {
                            return self
                                .step_say(format!("{name}: type a whole number of 1 or more"))
                        }
                    }
                };
                if ask == Ask::CountU {
                    sticky.count_u = n;
                    let st = self.step_state().expect("running").1;
                    st.count_u = n;
                    st.ask = Ask::CountV;
                    self.step_say(String::new())
                } else {
                    sticky.count_v = n;
                    self.array_srf_run(n)
                }
            }
            Ask::Surface | Ask::Curve => {
                if word.is_empty() {
                    return self.shapec_end(format!("{name} cancelled"), false);
                }
                let (id, near) = match word.split_once(' ') {
                    Some((a, b)) => (a.trim(), typed_point(b)),
                    None => (word, None),
                };
                if !self.scene.doc.objects.iter().any(|o| o.id_string() == id) {
                    return self.step_say(format!("{name}: pick an object, or type its name"));
                }
                self.step_object(id.to_string(), near)
            }
            Ask::Next if word.is_empty() => self.continue_finish(false),
            Ask::Next if word.eq_ignore_ascii_case("Sharp") => self.continue_finish(true),
            Ask::Next if word.eq_ignore_ascii_case("Undo") => {
                let st = self.step_state().expect("running").1;
                let msg = if st.points.pop().is_some() {
                    String::new()
                } else {
                    "ContinueCurve: no point to undo".to_string()
                };
                self.step_say(msg)
            }
            _ if word.is_empty() => self.shapec_end(format!("{name} cancelled"), false),
            _ => match typed_point(word) {
                Some(p) => self.step_point(p),
                None => self.step_say(format!("{name}: {word}: type a point, as 1,2,0")),
            },
        }
    }

    /// A click at a step.
    pub(super) fn step_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(ask) = self.shapec.as_ref().map(|r| r.step.ask.clone()) else {
            return Changed::default();
        };
        match ask {
            Ask::Surface | Ask::Curve => {
                let Some(k) = self.pick_object(x, y) else {
                    return Changed::default();
                };
                let id = self.scene.doc.objects[k as usize].id_string();
                let near = self.snapped(x, y).map(|s| s.point);
                self.step_object(id, near)
            }
            Ask::CountU | Ask::CountV => Changed::default(),
            _ => match self.snapped(x, y) {
                Some(p) => self.step_point(p.point),
                None => Changed::default(),
            },
        }
    }

    fn step_object(&mut self, id: String, near: Option<P3>) -> Changed {
        let (name, st) = self.step_state().expect("running");
        let ask = st.ask.clone();
        if ask == Ask::Surface {
            let faces = match self.step_faces(name, &id) {
                Ok(f) => f,
                Err(e) => return self.step_say(e),
            };
            if faces.len() != 1 {
                return self.step_say(format!(
                    "{name}: select one surface -- a polysurface target is not implemented yet"
                ));
            }
            let st = self.step_state().expect("running").1;
            st.surface = Some(id);
            st.ask = Ask::CountU;
            return self.step_say(String::new());
        }
        let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == id) else {
            return Changed::default();
        };
        let label = self.label_of(hd::Id(o.id));
        let Geometry::Curve(c) = &o.geometry else {
            return self.step_say(format!("{name}: '{label}' is not a curve"));
        };
        let c = c.clone();
        if name == "ContinueCurve" && sg::is_closed(&c) {
            return self.step_say(format!("{name}: '{label}' is closed; select an open curve"));
        }
        if name == "MoveCrv" && c.order != 2 {
            return self.step_say(format!(
                "{name}: '{label}' has curved segments; moving them is not implemented yet"
            ));
        }
        let at_start = match (
            near,
            narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational),
        ) {
            (Some(q), Some(n)) => {
                let (a, b) = n.domain();
                let d = |p: P3| (0..3).map(|i| (p[i] - q[i]).powi(2)).sum::<f64>();
                d(n.point(a)) < d(n.point(b))
            }
            _ => false,
        };
        let st = self.step_state().expect("running").1;
        st.curve = Some((id, c));
        st.at_start = at_start;
        st.ask = if name == "MoveCrv" {
            Ask::From
        } else {
            Ask::Next
        };
        self.step_say(String::new())
    }

    fn step_point(&mut self, p: P3) -> Changed {
        let st = self.step_state().expect("running").1;
        match st.ask {
            Ask::Base => {
                st.base = p;
                st.ask = Ask::Up;
            }
            Ask::Up => {
                st.up = Some(p);
                st.ask = Ask::Surface;
                self.scene.selected.clear();
            }
            Ask::Start => {
                st.start = p;
                st.ask = Ask::Direction;
            }
            Ask::Direction => return self.bounce_run(p),
            Ask::Next => st.points.push(p),
            Ask::From => {
                st.from = p;
                st.ask = Ask::To;
            }
            Ask::To => return self.move_crv_run(p),
            _ => {}
        }
        self.step_say(String::new())
    }

    fn step_finish(&mut self, made: Result<String, String>) -> Changed {
        match made {
            Ok(msg) => {
                self.scene.rebuild();
                self.scene.selected.clear();
                self.shapec_end(msg, true)
            }
            Err(e) => self.shapec_end(format!("{e}; nothing changed"), false),
        }
    }

    fn array_srf_run(&mut self, count_v: usize) -> Changed {
        let made = self.array_srf_make(count_v);
        self.step_finish(made)
    }

    fn array_srf_make(&mut self, count_v: usize) -> Result<String, String> {
        const CMD: &str = "ArraySrf";
        let r = self.shapec.as_ref().ok_or("not running")?;
        let (names, st) = (r.picked.clone(), r.step.clone());
        let id = st.surface.clone().ok_or("no surface")?;
        let face = self.step_faces(CMD, &id)?.remove(0);
        let cplane = self.scene.camera().cplane;
        let z = match st.up {
            Some(u) => sg::unit([u[0] - st.base[0], u[1] - st.base[1], u[2] - st.base[2]])
                .ok_or(format!("{CMD}: the up point is the base point"))?,
            None => sg::unit(cplane[3]).ok_or(format!("{CMD}: the CPlane has no normal"))?,
        };
        let x = sg::unit_across(cplane[1], z)
            .or_else(|| sg::unit_across(cplane[2], z))
            .ok_or(format!("{CMD}: the up direction gives no frame"))?;
        let y = [
            z[1] * x[2] - z[2] * x[1],
            z[2] * x[0] - z[0] * x[2],
            z[0] * x[1] - z[1] * x[0],
        ];
        let source = [st.base, x, y, z];
        let frames = sg::array_frames(&face.surface, st.count_u, count_v)
            .map_err(|e| format!("{CMD}: {e}"))?;
        let mut geometry = Vec::new();
        let mut layers = Vec::new();
        for t in &frames {
            let m = sg::frame_map(&source, t);
            for n in &names {
                let o = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .find(|o| &o.id_string() == n)
                    .ok_or(format!("{CMD}: {n} is no longer in the document"))?;
                let mut g = o.geometry.clone();
                crate::geom::transform(&mut g, &m).map_err(|e| format!("{CMD}: {n}: {e}"))?;
                layers.push(self.layer_id_of(hd::Id(o.id)));
                geometry.push(g);
            }
        }
        let k = geometry.len();
        let attrs = layers
            .into_iter()
            .map(|layer| crate::authority::NewAttrs {
                layer,
                name: None,
                group: None,
            })
            .collect();
        self.history.set_new_attrs(attrs, Vec::new());
        self.history
            .replace(
                &mut self.scene.doc,
                &[],
                geometry,
                crate::edit::DEFAULT_COLOR,
            )
            .map_err(|e| format!("{CMD}: {e}"))?;
        Ok(format!(
            "{CMD}: {k} cop{} on a {} x {count_v} grid",
            if k == 1 { "y" } else { "ies" },
            st.count_u
        ))
    }

    fn bounce_run(&mut self, toward: P3) -> Changed {
        let made = self.bounce_make(toward);
        self.step_finish(made)
    }

    fn bounce_make(&mut self, toward: P3) -> Result<String, String> {
        const CMD: &str = "Bounce";
        let r = self.shapec.as_ref().ok_or("not running")?;
        let (names, start) = (r.picked.clone(), r.step.start);
        let mut faces = Vec::new();
        for n in &names {
            faces.extend(self.step_faces(CMD, n)?);
        }
        let s = self.shapec_sticky.step;
        let d = [
            toward[0] - start[0],
            toward[1] - start[1],
            toward[2] - start[2],
        ];
        let refs: Vec<&Face> = faces.iter().collect();
        let path = sg::bounce_path(&refs, start, d, s.reflections, s.arrow)
            .ok_or(format!("{CMD}: the ray hits no selected surface"))?;
        let hits = path.len() - 1 - usize::from(s.arrow > 0.0);
        let line = Geometry::Curve(crate::geom::polyline(&path));
        let made = self.publish_curves("Polyline", vec![line], vec![None], &[])?;
        Ok(format!(
            "{CMD}: created {} with {hits} reflection{}",
            made[0],
            if hits == 1 { "" } else { "s" }
        ))
    }

    fn continue_finish(&mut self, sharp: bool) -> Changed {
        let made = self.continue_make(sharp);
        self.step_finish(made)
    }

    fn continue_make(&mut self, sharp: bool) -> Result<String, String> {
        const CMD: &str = "ContinueCurve";
        let st = self.shapec.as_ref().ok_or("not running")?.step.clone();
        let (id, c) = st.curve.clone().ok_or("no curve")?;
        let mut points = st.points.clone();
        if sharp {
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .ok_or(format!("{CMD}: the curve has invalid data"))?;
            let (a, b) = n.domain();
            // The far end of the continued curve meets the other end with a kink.
            points.push(n.point(if st.at_start { b } else { a }));
        }
        if points.is_empty() {
            return Err(format!("{CMD}: no point was added"));
        }
        let out = sg::continue_curve(&c, st.at_start, &points);
        self.history
            .modify(&mut self.scene.doc, std::slice::from_ref(&id), |g| {
                *g = Geometry::Curve(out.clone());
                Ok(())
            })
            .map_err(|e| format!("{CMD}: {e}"))?;
        Ok(format!(
            "{CMD}: {} control point{} added{}",
            points.len(),
            if points.len() == 1 { "" } else { "s" },
            if sharp { "; the curve is closed" } else { "" }
        ))
    }

    fn move_crv_run(&mut self, to: P3) -> Changed {
        let made = self.move_crv_make(to);
        self.step_finish(made)
    }

    fn move_crv_make(&mut self, to: P3) -> Result<String, String> {
        const CMD: &str = "MoveCrv";
        let st = self.shapec.as_ref().ok_or("not running")?.step.clone();
        let (id, c) = st.curve.clone().ok_or("no curve")?;
        let s = self.shapec_sticky.step;
        let delta = [to[0] - st.from[0], to[1] - st.from[1], to[2] - st.from[2]];
        let out =
            sg::move_segment(&c, st.from, delta, s.end_only).map_err(|e| format!("{CMD}: {e}"))?;
        if s.copy {
            let layer = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == id)
                .and_then(|o| self.layer_id_of(hd::Id(o.id)));
            let made =
                self.publish_curves("Polyline", vec![Geometry::Curve(out)], vec![layer], &[])?;
            return Ok(format!("{CMD}: copied as {}", made[0]));
        }
        self.history
            .modify(&mut self.scene.doc, std::slice::from_ref(&id), |g| {
                *g = Geometry::Curve(out.clone());
                Ok(())
            })
            .map_err(|e| format!("{CMD}: {e}"))?;
        Ok(format!(
            "{CMD}: {} moved",
            if s.end_only {
                "the segment end"
            } else {
                "the segment"
            }
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use crate::document::{Face, Geometry, NurbsCurve, NurbsSurface};
    use crate::tess::P3;

    fn said(a: &App, s: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(s))
    }

    fn add(a: &mut App, g: Geometry) -> String {
        let n = a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        n
    }

    /// The plane z = `z` over [0, `a`] x [0, `b`] as a one-face surface.
    fn plane(z: f64, a: f64, b: f64) -> Geometry {
        let cvs = [[0.0, 0.0], [0.0, b], [a, 0.0], [a, b]]
            .iter()
            .flat_map(|p| [p[0], p[1], z, 1.0])
            .collect();
        Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order: [2, 2],
                    count: [2, 2],
                    knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
                    cvs,
                    rational: false,
                },
                planar: true,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    fn points(a: &App) -> Vec<P3> {
        a.scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect()
    }

    fn curve(a: &App, name: &str) -> NurbsCurve {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .unwrap();
        match &o.geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        }
    }

    fn cvs(c: &NurbsCurve) -> Vec<P3> {
        c.cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect()
    }

    fn close(p: P3, q: P3) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() <= 1e-12)
    }

    fn select(a: &mut App, names: &[&String]) {
        a.scene.selected = names
            .iter()
            .map(|n| {
                a.scene
                    .doc
                    .objects
                    .iter()
                    .position(|o| &o.id_string() == *n)
                    .unwrap() as u32
            })
            .collect();
        a.sync();
    }

    /// A point 1 above the base point lands 1 along the exact normal over each grid point;
    /// all six copies are ONE Undo record; Mode=Isocurve says not implemented yet.
    #[test]
    fn array_srf_places_copies_on_the_grid_along_the_normal() {
        let mut a = app();
        let srf = add(&mut a, plane(2.0, 4.0, 6.0));
        let p = add(&mut a, Geometry::Point([1.0, 1.0, 1.0]));
        select(&mut a, &[&p]);
        typed(&mut a, "ArraySrf\nMode=Isocurve\n1,1,0\n\n");
        assert!(said(&a, "ArraySrf: Mode=Isocurve is not implemented yet"));
        typed(&mut a, &format!("{srf}\n3\n2\n"));
        assert!(
            said(&a, "ArraySrf: 6 copies on a 3 x 2 grid"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let got = points(&a);
        assert_eq!(got.len(), 7);
        for (k, (x, y)) in [(0., 0.), (0., 6.), (2., 0.), (2., 6.), (4., 0.), (4., 6.)]
            .iter()
            .enumerate()
        {
            assert!(close(got[k + 1], [*x, *y, 3.0]), "{k}: {:?}", got[k + 1]);
        }
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(points(&a).len(), 1, "one Undo removes every copy");
        // A typed up direction pointing down: the point, 1 above the base, is 1 against
        // it, so it lands 1 BELOW the surface.
        select(&mut a, &[&p]);
        typed(&mut a, &format!("ArraySrf\n1,1,0\n1,1,-1\n{srf}\n1\n1\n"));
        let got = points(&a);
        assert_eq!(got.len(), 2);
        assert!(close(got[1], [2.0, 3.0, 1.0]), "{:?}", got[1]);
    }

    /// Between z = 0 and z = 4: start (1,5,2) heading down at 45 degrees hits (3,5,0), then
    /// (7,5,4); Reflections=2 stops there. One polyline, one Undo record.
    #[test]
    fn bounce_makes_the_exact_reflected_path() {
        let mut a = app();
        let lo = add(&mut a, plane(0.0, 100.0, 10.0));
        let hi = add(&mut a, plane(4.0, 100.0, 10.0));
        select(&mut a, &[&lo, &hi]);
        typed(
            &mut a,
            "Bounce\nInfinitePlane\nReflections=0\nReflections=2\n1,5,2\n2,5,1\n",
        );
        assert!(said(&a, "Bounce: InfinitePlane is not implemented yet"));
        assert!(said(
            &a,
            "Bounce: Reflections must be a whole number of 1 or more"
        ));
        assert!(
            said(&a, "with 2 reflections"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        };
        let p = cvs(&c);
        assert_eq!(p.len(), 3);
        for (p, q) in p
            .iter()
            .zip([[1.0, 5.0, 2.0], [3.0, 5.0, 0.0], [7.0, 5.0, 4.0]])
        {
            assert!(close(*p, q), "{p:?}");
        }
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 2);
        // A ray that misses adds nothing.
        select(&mut a, &[&lo]);
        typed(&mut a, "Bounce\n1,5,2\n1,5,3\n");
        assert!(said(
            &a,
            "Bounce: the ray hits no selected surface; nothing changed"
        ));
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    #[test]
    fn continue_curve_appends_points_at_the_picked_end_in_one_undo() {
        let mut a = app();
        let l = add(
            &mut a,
            Geometry::Curve(crate::geom::polyline(&[[0.0; 3], [1.0, 0.0, 0.0]])),
        );
        typed(
            &mut a,
            &format!("ContinueCurve\n{l} 0.1,0,0\nClose\n0,1,0\n5,5,5\nUndo\n-1,1,0\n\n"),
        );
        assert!(said(&a, "ContinueCurve: Close is not implemented yet"));
        assert!(
            said(&a, "ContinueCurve: 2 control points added"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(
            cvs(&curve(&a, &l)),
            vec![
                [-1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0]
            ]
        );
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(cvs(&curve(&a, &l)), vec![[0.0; 3], [1.0, 0.0, 0.0]]);
        // Sharp closes at the other end.
        typed(
            &mut a,
            &format!("ContinueCurve\n{l} 0.9,0,0\n1,1,0\nSharp\n"),
        );
        assert_eq!(
            cvs(&curve(&a, &l)),
            vec![[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0; 3]]
        );
        assert!(super::super::step_geom::is_closed(&curve(&a, &l)));
    }

    #[test]
    fn move_crv_moves_a_segment_or_its_end_and_copies() {
        let mut a = app();
        let pts = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
        ];
        let l = add(&mut a, Geometry::Curve(crate::geom::polyline(&pts)));
        typed(&mut a, &format!("MoveCrv\n{l}\n1.4,0.1,0\n1.4,2.1,0\n"));
        assert_eq!(
            cvs(&curve(&a, &l)),
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 2.0, 0.0],
                [2.0, 2.0, 0.0],
                [3.0, 0.0, 0.0]
            ]
        );
        assert!(a.history.undo(&mut a.scene.doc));
        typed(
            &mut a,
            &format!("MoveCrv\nEnd=Yes\nCopy=Yes\n{l}\n1.8,0,0\n1.8,2,0\n"),
        );
        assert_eq!(cvs(&curve(&a, &l)), pts.to_vec(), "Copy keeps the original");
        assert_eq!(a.scene.doc.objects.len(), 2);
        let made = a.scene.doc.objects[1].id_string();
        let p = cvs(&curve(&a, &made));
        assert_eq!(
            p,
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [2.0, 2.0, 0.0],
                [3.0, 0.0, 0.0]
            ]
        );
    }
}
