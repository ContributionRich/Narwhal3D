// SPDX-License-Identifier: GPL-3.0-or-later
//! Pipe's rails (#60): which exact curve each pipe follows, and its recipe.
//!
//! * A joined rail travels as its pieces, so each line gives a cylinder face and each arc a
//!   torus face. OCCT refuses a smooth polycurve sent as one NURBS curve.
//! * OURS: `FitRail=Yes` fits the rail to one smooth cubic within the document's absolute
//!   tolerance, as Sweep2's RefitRails does, so the tube is ONE surface. The rail in the
//!   document stays as it is. A rail with a corner has no such surface and is refused; a
//!   single line, arc or circle already gives one surface and is left exact.
//! * A ChainEdges rail is the exact join of its surface edges (`sweep_chain`); no curve is
//!   added to the document.
use super::effects_surfaces::typed_profile;
use super::effects_sweeps::Picked;
use super::nurbs_profile;
use crate::authority::Authority;
use crate::document::{Document, NurbsCurve};
use narwhal_command_core::pipe::PipeRequest;
use narwhal_pure_core::pipe_options::{PipeBlendMode, PipeCapMode};
use serde_json::{json, Value};

/// A sharper turn than this is a corner (1e-3 radians, as in the kernel's `pipe_rail_has_corner`).
const CORNER_DEGREES: f64 = 0.0573;

/// The recipe of the pipe along the named rail; `picked` holds the surface edges by name.
pub(super) fn recipe(
    auth: Option<&Authority>,
    doc: &Document,
    picked: &Picked,
    name: &str,
    r: &PipeRequest,
) -> Result<Value, String> {
    let c = &super::effects_sweeps::curve(doc, name, picked)?;
    // The kernel mitres a corner only for a section that stays the same along the rail.
    let changes = r.plan.tapered || !r.stations.is_empty();
    if changes && super::selcmds::has_kink(&closed_exactly(c), CORNER_DEGREES) {
        return Err(
            "Pipe: a rail with a corner takes one radius along its whole length. Use the same \
             radius at both ends and no radius at a point, or a smooth rail."
                .into(),
        );
    }
    let rail = if r.fit_rail {
        fitted(auth, c).map_err(|e| format!("Pipe: {e}"))?
    } else {
        let object = doc.objects.iter().find(|o| o.id_string() == name);
        exact(
            object.and_then(|o| super::polycurve_pieces(auth, o.id, c)),
            c,
        )
    };
    let p = &r.plan;
    let cap = match p.cap {
        PipeCapMode::None => "None",
        PipeCapMode::Flat => "Flat",
        PipeCapMode::Round => "Round",
    };
    let blend = match p.blend {
        PipeBlendMode::Local => "Local",
        PipeBlendMode::Global => "Global",
    };
    let mut j = json!({"kind": "pipe", "rail": rail, "radius": p.outer_start, "cap": cap,
        "blend": blend});
    if p.tapered {
        j["end_radius"] = p.outer_end.into();
    }
    if p.thick {
        j["inner_radius"] = p.inner_start.into();
        j["inner_end_radius"] = p.inner_end.into();
    }
    if !r.stations.is_empty() {
        j["stations"] = r.stations.iter().map(|(t, rad)| json!([t, rad])).collect();
    }
    if !r.inner_stations.is_empty() {
        let at = r.stations.iter().zip(&r.inner_stations);
        j["inner_stations"] = at.map(|((t, _), rad)| json!([t, rad])).collect();
    }
    Ok(j)
}

impl super::App {
    /// Whether a chosen rail is closed, so that Pipe asks for one radius. A chain of picked
    /// edges is no object of its own: it is joined to tell.
    pub(super) fn pipe_rail_closed(&self, name: &str) -> bool {
        if name.contains("#edge") {
            let chain =
                super::effects_sweeps::curve(&self.scene.doc, name, &self.picked_edge_curves);
            return chain.is_ok_and(|c| super::effects_sweeps::is_closed(&c));
        }
        let data = self.curve_data(name);
        data.is_curve() && data.closed()
    }
}

/// A curve by its type. A straight one is a line whatever its degree: joining edges to an arc
/// raises theirs, and the kernel makes a cylinder only round a real line.
fn profile(c: &NurbsCurve) -> Value {
    match super::fillet_to_rail::straight(c) {
        Some(ends) => json!({"ctype": "polyline", "points": ends}),
        None => typed_profile(c),
    }
}

/// The rail itself: a polycurve's pieces, each by its type, else the curve by its type.
fn exact(pieces: Option<Vec<NurbsCurve>>, c: &NurbsCurve) -> Value {
    let whole = profile(c);
    if whole["ctype"] != "nurbs" {
        return whole;
    }
    match pieces.unwrap_or_else(|| at_full_knots(c)) {
        p if p.len() > 1 => {
            let segments: Vec<Value> = p.iter().map(profile).collect();
            json!({"ctype": "polycurve", "segments": segments})
        }
        _ => whole,
    }
}

/// A NURBS curve cut at its full-multiplicity knots, where it is only known to be continuous.
fn at_full_knots(c: &NurbsCurve) -> Vec<NurbsCurve> {
    let mut out = Vec::new();
    let mut rest = c.clone();
    for u in crate::geom::full_knots(c) {
        if let Some((l, r)) = crate::geom::split_at_full_knot(&rest, u) {
            out.push(l);
            rest = r;
        }
    }
    out.push(rest);
    out
}

/// `FitRail=Yes`: the rail as one smooth curve.
fn fitted(auth: Option<&Authority>, c: &NurbsCurve) -> Result<Value, String> {
    let whole = profile(c);
    let one_line = whole["points"].as_array().is_some_and(|p| p.len() == 2);
    if one_line || whole["ctype"] == "arc" || whole["ctype"] == "circle" {
        return Ok(whole);
    }
    let angle = auth.map_or(1.0, |a| a.doc.angle_tolerance_degrees());
    if super::selcmds::has_kink(&closed_exactly(c), angle) {
        return Err(
            "FitRail=Yes needs a smooth rail, and this one has a corner. Use FitRail=No.".into(),
        );
    }
    let tolerance = super::effects_sweeps::refit_tolerance(auth);
    super::effects_sweeps::refit_rail(c, tolerance).map(|c| nurbs_profile(&c))
}

/// A closed curve whose ends meet within rounding, with the last control point on the first.
fn closed_exactly(c: &NurbsCurve) -> NurbsCurve {
    let mut c = c.clone();
    if super::effects_surfaces::closed(&c) {
        let n = c.cvs.len();
        let scale = c.cvs[n - 1] / c.cvs[3];
        for k in 0..3 {
            c.cvs[n - 4 + k] = c.cvs[k] * scale;
        }
    }
    c
}
