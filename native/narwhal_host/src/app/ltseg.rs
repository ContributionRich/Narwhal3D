// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtractLineTypeSegments (#1888): each picked curve's dashed linetype becomes separate
//! curves, one per dash, and points, one per dot. A child of `curves1`, sharing its
//! running-tool state.
//!
//! MEASURED (help linetypes.htm, ExtractLineTypeSegments): "converts linetype patterns of
//! the selected curves to curve segments and points"; the extracted pieces' linetype is
//! "by object and continuous"; options DeleteInput, GroupOutput and
//! OutputLayer=CurrentLayer/InputLayer.
//!
//! Every dash is the EXACT sub-curve of the curve's own NURBS (knot insertion,
//! `effects_curves::cut`) between the parameters at its arc lengths
//! (`arclength::ArcLengthTable::param_at`); nothing is sampled or refitted. A pattern length
//! is in the linetype's own unit system (host_document `Document::linetype_to_model`:
//! millimetres unless it is AlwaysModelDistances), times the document's model space
//! linetype scale and the object's linetype pattern scale (DERIVED from the help's Model
//! space scale). The whole run is ONE Undo record.
//!
//! OURS (flagged): the pieces keep every other attribute of their curve (name, colour,
//! user text, groups...); defaults DeleteInput=No, GroupOutput=No, OutputLayer=InputLayer;
//! the pattern starts at the curve's start; a curve with a continuous linetype is reported
//! and left alone, and a non-curve is counted as skipped.
use super::{App, Changed, Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::arclength::ArcLengthTable;
use narwhal_pure_core::nearest::Nurbs;

pub(super) const NAME: &str = "ExtractLineTypeSegments";

/// The run's options.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Options {
    pub(super) delete_input: bool,
    pub(super) group_output: bool,
    /// `OutputLayer=CurrentLayer` (false: InputLayer).
    pub(super) current_layer: bool,
}

impl Options {
    pub(super) fn shown(&self) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        vec![
            format!("DeleteInput={}", yn(self.delete_input)),
            format!("GroupOutput={}", yn(self.group_output)),
            format!(
                "OutputLayer={}",
                if self.current_layer {
                    "CurrentLayer"
                } else {
                    "InputLayer"
                }
            ),
        ]
    }

    /// Sets option `opt` (the visible name) to `value` (None: toggles).
    pub(super) fn set(&mut self, opt: &str, value: Option<&str>) -> Result<(), String> {
        let yes = |now: bool| match value {
            None => Ok(!now),
            Some(v) => narwhal_pure_core::options_coerce::parse_bool(v)
                .ok_or_else(|| format!("{opt} must be Yes or No")),
        };
        match opt {
            "DeleteInput" => self.delete_input = yes(self.delete_input)?,
            "GroupOutput" => self.group_output = yes(self.group_output)?,
            "OutputLayer" => {
                self.current_layer = match value.map(str::to_ascii_lowercase).as_deref() {
                    None => !self.current_layer,
                    Some("currentlayer") | Some("current") => true,
                    Some("inputlayer") | Some("input") => false,
                    _ => return Err("OutputLayer must be CurrentLayer or InputLayer".into()),
                }
            }
            other => return Err(format!("{NAME}: the {other} option is not implemented yet")),
        }
        Ok(())
    }
}

/// One dash as a curve, or one dot as a point.
enum Piece {
    Dash(NurbsCurve),
    Dot([f64; 3]),
}

/// The pieces of `curve` for the dashes (model arc lengths, `linetype::model_dashes`).
fn pieces(curve: &NurbsCurve, dashes: &[(f64, f64)]) -> Result<Vec<Piece>, String> {
    let n = Nurbs::new(curve.order, &curve.knots, &curve.cvs, curve.rational)
        .ok_or("the curve has invalid data")?;
    let table = ArcLengthTable::new(&n).ok_or("the curve has no measurable length")?;
    let tol = 1e-12 * table.total().max(1.0);
    let at = |s: f64| {
        table
            .param_at(&n, s, tol)
            .ok_or_else(|| format!("no point at arc length {s} on the curve"))
    };
    let (t0, t1) = n.domain();
    let mut out = Vec::with_capacity(dashes.len());
    for &(a, b) in dashes {
        if b <= a {
            out.push(Piece::Dot(n.point(at(a)?)));
            continue;
        }
        let ta = if a <= 0.0 { t0 } else { at(a)? };
        let tb = if b >= table.total() { t1 } else { at(b)? };
        out.push(Piece::Dash(super::super::effects_curves::cut(
            curve, ta, tb,
        )?));
    }
    Ok(out)
}

impl App {
    /// The picked curves answered: every dashed curve's pieces, all in ONE Undo record.
    pub(super) fn extract_linetype_segments(&mut self, ids: &[hd::Id], opts: Options) -> Changed {
        match self.ltseg_run(ids, opts) {
            Ok((msg, changed)) => self.curve_tool_end(msg, changed),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn ltseg_run(&mut self, ids: &[hd::Id], opts: Options) -> Result<(String, bool), String> {
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("no document: edits need the native document")?;
        let doc = &a.doc;
        let current = a.layer()?;
        let mut lines = Vec::new();
        let (mut skipped, mut continuous) = (0usize, 0usize);
        // Per dashed curve: its id and its new objects.
        let mut made: Vec<(hd::Id, Vec<hd::Object>)> = Vec::new();
        let (mut curves, mut dots) = (0usize, 0usize);
        for &id in ids {
            let Some(Geometry::Curve(curve)) = self.geometry_of(id) else {
                skipped += 1;
                continue;
            };
            let label = self.label_of(id);
            let source = doc.object(id).ok_or("a picked curve is gone")?;
            let lt = doc
                .object_linetype(id, None)
                .map_err(|e| e.message().to_string())?;
            let Some(lt) = lt else {
                continuous += 1;
                continue;
            };
            let unit = doc
                .linetype_to_model(lt)
                .map_err(|e| format!("'{label}': {}", e.message()))?
                * doc.linetype_scale()
                * source.attributes.linetype_scale;
            let n = Nurbs::new(curve.order, &curve.knots, &curve.cvs, curve.rational)
                .ok_or_else(|| format!("'{label}' has invalid curve data"))?;
            let length = ArcLengthTable::new(&n)
                .ok_or_else(|| format!("'{label}' has no measurable length"))?
                .total();
            let Some(dashes) = crate::linetype::model_dashes(&lt.segments, unit, length)
                .map_err(|e| format!("'{label}': {e}"))?
            else {
                continuous += 1;
                continue;
            };
            let mut attributes = source.attributes.clone();
            // MEASURED (help): the pieces are by object and continuous.
            attributes.linetype_source = hd::SOURCE_OBJECT;
            attributes.linetype = hd::Id::NIL;
            if opts.current_layer {
                attributes.layer = current;
            }
            let mut objects = Vec::new();
            let mut kinds = Vec::new();
            for p in pieces(&curve, &dashes).map_err(|e| format!("'{label}': {e}"))? {
                let shown = match p {
                    Piece::Dash(c) => Geometry::Curve(c),
                    Piece::Dot(p) => Geometry::Point(p),
                };
                kinds.push(matches!(shown, Geometry::Point(_)));
                let archive = crate::authority::encode(&shown)?;
                let mut o = doc
                    .new_object(archive, attributes.layer)
                    .map_err(|e| e.message().to_string())?;
                o.attributes = attributes.clone();
                objects.push(o);
            }
            dots += kinds.iter().filter(|d| **d).count();
            curves += kinds.iter().filter(|d| !**d).count();
            made.push((id, objects));
        }
        if skipped > 0 {
            let s = if skipped == 1 {
                "object that is not a curve"
            } else {
                "objects that are not curves"
            };
            lines.push(format!("{NAME}: skipped {skipped} {s}"));
        }
        if continuous > 0 {
            let s = if continuous == 1 {
                "curve has"
            } else {
                "curves have"
            };
            lines.push(format!("{NAME}: {continuous} {s} a continuous linetype"));
        }
        if made.is_empty() {
            lines.push(format!("{NAME}: no dashed curve; nothing changed"));
            return Ok((lines.join("\n"), false));
        }
        let taken: Vec<String> = doc.groups().iter().map(|g| g.name.to_lowercase()).collect();
        let mut group_names = (1..)
            .map(|n| format!("Group{n:02}"))
            .filter(|n| !taken.contains(&n.to_lowercase()));
        let a = self.history.authority.as_mut().expect("checked");
        let mut tx = a.doc.begin(NAME);
        let done = (|| {
            for (id, objects) in made {
                let group = match opts.group_output {
                    true => Some(tx.add_group(&group_names.next().expect("unbounded"))?),
                    false => None,
                };
                if opts.delete_input {
                    tx.delete_object(id)?;
                }
                for mut o in objects {
                    if let Some(g) = group {
                        o.attributes.groups.push(g);
                    }
                    tx.add_object(o)?;
                }
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            tx.cancel();
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        self.scene.selected.clear();
        let mut said = format!("{NAME}: extracted {curves} curve segment(s)");
        if dots > 0 {
            said.push_str(&format!(" and {dots} point(s)"));
        }
        lines.push(said);
        Ok((lines.join("\n"), true))
    }
}

#[cfg(test)]
#[path = "ltseg_tests.rs"]
mod tests;
