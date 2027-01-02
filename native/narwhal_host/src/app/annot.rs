//! Annotation creation: Text, Leader, Dim, DimAligned, DimRadius, DimDiameter, DimAngle
//! and Hatch, each with its prompts and ONE Undo step (host_document's annotation API).
//!
//! MEASURED (help): Leader picks the arrow end then more points, Enter ends, then the
//! text; Dim picks two points and the dimension-line location; DimRadius / DimDiameter
//! select a curve then the location; DimAngle selects two lines then the location.
//! MEASURED defaults: Text height 1 on the active CPlane; Hatch Solid, rotation 0,
//! scale 1. Balloon (#1843, OURS spec): an arrow point and a balloon location make a
//! leader whose text is the next balloon number of the document (`Number=` sets it).
//! OURS: Text asks for its point and the text on the command line (the
//! reference application opens a dialog); Dim measures along the CPlane x axis.
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document::annotation::{
    AnnotationPlane, DimensionKind, HatchSettings, SOLID_PATTERN,
};
use narwhal_pure_core::dim_ordinate::{
    select_ordinate_axis, CPlaneFrame, OrdinateAxis, OrdinateDatumMode,
};

/// DimOrdinate's kink offsets along the leader (OURS: the default text height, 1).
const ORDINATE_KINK: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Text,
    Leader,
    Dim,
    DimAligned,
    DimRadius,
    DimDiameter,
    DimAngle,
    DimCurveLength,
    DimArea,
    DimVolume,
    DimRotated,
    DimOrdinate,
    Paraboloid,
    Boolean2Objects,
    HatchBase,
    Balloon,
    Block,
    ExplodeBlock,
}

/// A running annotation command.
pub(super) struct Pending {
    kind: Kind,
    points: Vec<P3>,
    /// Picked curves (DimRadius / DimDiameter: one; DimAngle: two lines).
    curves: Vec<NurbsCurve>,
    /// Waiting for the text (Text, Leader).
    text: bool,
    plane: [P3; 4],
    /// DimCurveLength / DimArea `Type=Leader` (else `Type=Text`).
    leader: bool,
    /// The measured target as the annotation's text, once it is picked.
    value: Option<String>,
    /// DimArea: the picked object.
    target: Option<narwhal_host_document::Id>,
    /// DimRotated: the rotation angle (degrees, ccw from the CPlane x axis) once known,
    /// and the direction points picked instead of typing it.
    angle: Option<f64>,
    direction: Vec<P3>,
    /// DimOrdinate (#1429): `XDatum` / `YDatum` (else chosen by the leader), the base
    /// point (None: the CPlane origin, MEASURED: it reverts every run), and whether the
    /// next point is a new base point.
    datum: OrdinateDatumMode,
    base: Option<P3>,
    base_pick: bool,
    /// Paraboloid: the options (Vertex mode, MarkFocus, Solid).
    parab: super::paraboloid::Options,
    /// Boolean2Objects: the two solids, the result shown and DeleteInput.
    pub(super) objects: Vec<String>,
    pub(super) cycle: usize,
    delete: bool,
    /// Boolean2Objects: the preview wires of the result shown, for cycle `.0`
    /// (display only, never document geometry).
    pub(super) b2_preview: Option<(usize, Vec<Vec<P3>>)>,
    /// Text: the next typed answer is the text height (after the `Height` option).
    height_ask: bool,
    /// ExplodeBlock: GroupOutput (reference help) groups the resulting objects.
    group_output: bool,
}

const NAMES: &[(&str, Kind)] = &[
    ("Text", Kind::Text),
    ("Leader", Kind::Leader),
    ("Dim", Kind::Dim),
    ("DimAligned", Kind::DimAligned),
    ("DimRadius", Kind::DimRadius),
    ("DimDiameter", Kind::DimDiameter),
    ("DimAngle", Kind::DimAngle),
    ("DimCurveLength", Kind::DimCurveLength),
    ("DimArea", Kind::DimArea),
    ("DimVolume", Kind::DimVolume),
    ("DimRotated", Kind::DimRotated),
    ("DimOrdinate", Kind::DimOrdinate),
    ("Paraboloid", Kind::Paraboloid),
    ("Boolean2Objects", Kind::Boolean2Objects),
    ("HatchBase", Kind::HatchBase),
    ("Balloon", Kind::Balloon),
    ("Block", Kind::Block),
    ("ExplodeBlock", Kind::ExplodeBlock),
];

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn ends(c: &NurbsCurve) -> (P3, P3) {
    let p = |k: usize| {
        [
            c.cvs[k] / c.cvs[k + 3],
            c.cvs[k + 1] / c.cvs[k + 3],
            c.cvs[k + 2] / c.cvs[k + 3],
        ]
    };
    (p(0), p(c.cvs.len() - 4))
}

/// Whether a NURBS curve is a straight line: every control point lies on the segment
/// between its end points (so the curve is exactly that segment, whatever its degree).
fn is_line(c: &NurbsCurve) -> bool {
    let (a, b) = ends(c);
    let u = sub(b, a);
    let uu = dot(u, u);
    if uu < 1e-24 || c.cvs.len() < 8 {
        return false;
    }
    let tol = 1e-9 * uu.sqrt().max(1.0);
    c.cvs.chunks_exact(4).all(|q| {
        if q[3].abs() < 1e-300 {
            return false;
        }
        let p = [q[0] / q[3], q[1] / q[3], q[2] / q[3]];
        let w = sub(p, a);
        let t = dot(w, u) / uu;
        let x = cross(w, u);
        (-1e-9..=1.0 + 1e-9).contains(&t) && dot(x, x).sqrt() / uu.sqrt() <= tol
    })
}

/// Whether two lines lie in one plane (intersecting or parallel), not skew.
fn coplanar((a, b): (P3, P3), (c, d): (P3, P3)) -> bool {
    let (u, v, w) = (sub(b, a), sub(d, c), sub(c, a));
    let n = cross(u, v);
    let nl = dot(n, n).sqrt();
    if nl < 1e-12 * dot(u, u).sqrt().max(1.0) * dot(v, v).sqrt().max(1.0) {
        return true;
    }
    (dot(w, n) / nl).abs() <= 1e-9 * dot(w, w).sqrt().max(1.0)
}

fn block_ids(names: &[String]) -> Vec<narwhal_host_document::Id> {
    names
        .iter()
        .filter_map(|s| narwhal_host_document::Id::parse_uuid(s))
        .collect()
}

/// Reference help (ExplodeBlock): "reduces blocks into component objects (including any
/// nested blocks)". Each instance is exploded, and every instance that comes out of it
/// again, until none is left; GroupOutput puts the results in one new group. Returns how
/// many objects resulted. Runs inside ONE transaction (one Undo).
fn explode_nested(
    tx: &mut narwhal_host_document::Transaction<'_>,
    ids: &[narwhal_host_document::Id],
    group: bool,
) -> narwhal_host_document::Result<usize> {
    let is_instance = |tx: &narwhal_host_document::Transaction<'_>, id| {
        tx.document()
            .object(id)
            .is_some_and(|o| o.geometry.instance.is_some())
    };
    let mut todo: Vec<_> = ids.to_vec();
    let mut out = Vec::new();
    while let Some(id) = todo.pop() {
        for m in tx.explode(id)? {
            if is_instance(tx, m) {
                todo.push(m);
            } else {
                out.push(m);
            }
        }
    }
    if group && !out.is_empty() {
        let taken: std::collections::HashSet<String> = tx
            .document()
            .groups()
            .iter()
            .map(|g| g.name.to_lowercase())
            .collect();
        let name = (1..)
            .map(|n| format!("Group{n:02}"))
            .find(|n| !taken.contains(&n.to_lowercase()))
            .expect("unbounded");
        let g = tx.add_group(&name)?;
        for id in &out {
            if let Some(o) = tx.document().object(*id) {
                let mut o = o.clone();
                o.attributes.groups.push(g);
                tx.replace_object(o)?;
            }
        }
    }
    Ok(out.len())
}

/// Where two (infinite) lines in a plane meet.
fn line_meet((a, b): (P3, P3), (c, d): (P3, P3)) -> Option<P3> {
    let (u, v, w) = (sub(b, a), sub(d, c), sub(c, a));
    let n = cross(u, v);
    let nn = dot(n, n);
    if nn < 1e-24 {
        return None;
    }
    let t = dot(cross(w, v), n) / nn;
    Some([0, 1, 2].map(|i| a[i] + u[i] * t))
}

impl App {
    /// Starts an annotation command by name.
    pub(super) fn annotation_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        if word.eq_ignore_ascii_case("Hatch") {
            return Some(self.hatch());
        }
        let &(name, kind) = NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let plane = self.scene.views[self.scene.active].camera.cplane;
        self.annotating = Some(Pending {
            kind,
            points: Vec::new(),
            curves: Vec::new(),
            text: false,
            plane,
            // MEASURED: Type=Leader is the first listed; OURS default Leader.
            leader: matches!(kind, Kind::DimCurveLength | Kind::DimVolume),
            value: None,
            target: None,
            angle: None,
            direction: Vec::new(),
            datum: OrdinateDatumMode::Auto,
            base: None,
            base_pick: false,
            parab: Default::default(),
            objects: Vec::new(),
            cycle: 0,
            // OURS: DeleteInput=Yes.
            delete: true,
            b2_preview: None,
            height_ask: false,
            group_output: false,
        });
        // Block / ExplodeBlock: the preselection answers the first prompt.
        if matches!(kind, Kind::Block | Kind::ExplodeBlock) {
            let ids: Vec<String> = self
                .selection_names()
                .into_iter()
                .filter(|n| self.block_pick_ok(kind, n))
                .collect();
            let p = self.annotating.as_mut().expect("set");
            if !ids.is_empty() {
                p.value = Some(String::new());
            }
            p.objects = ids;
            self.scene.selected.clear();
            if kind == Kind::ExplodeBlock && !p.objects.is_empty() {
                return Some(self.annotation_finish(None));
            }
        }
        // A preselected object answers DimArea's first prompt.
        if matches!(kind, Kind::DimArea | Kind::DimVolume) {
            if let [id] = self.selected_ids()[..] {
                self.annotating.as_mut().expect("set").target = Some(id);
            }
        }
        // HatchBase (#1902): preselected hatches answer its first prompt.
        if kind == Kind::HatchBase {
            let ids = self.hatch_ids(&self.selected_ids());
            let p = self.annotating.as_mut().expect("set");
            if !ids.is_empty() {
                p.value = Some(String::new());
            }
            p.objects = ids;
            self.scene.selected.clear();
        }
        // Two preselected solids answer Boolean2Objects' first prompt.
        if kind == Kind::Boolean2Objects {
            let names = self.selection_names();
            if names.len() == 2 {
                if let Err(e) = names.iter().try_for_each(|n| self.b2_solid(n).map(|_| ())) {
                    self.annotating = None;
                    self.hud.cmd.message(format!("{name}: {e}"));
                    self.sync();
                    return Some(quiet());
                }
                self.annotating.as_mut().expect("set").objects = names;
            }
            self.scene.selected.clear();
        }
        // A preselected curve answers DimRadius / DimDiameter's first prompt.
        if matches!(
            kind,
            Kind::DimRadius | Kind::DimDiameter | Kind::DimCurveLength
        ) {
            if let [k] = self.scene.selected[..] {
                if let Some(Geometry::Curve(c)) = self
                    .scene
                    .doc
                    .objects
                    .get(k as usize)
                    .map(|o| o.geometry.clone())
                {
                    self.annotating.as_mut().expect("set").curves.push(c);
                }
            }
        }
        // Balloon (#1843): the next number of this document.
        if kind == Kind::Balloon {
            let n = self.next_balloon_number();
            self.annotating.as_mut().expect("set").value = Some(n.to_string());
        }
        if let Err(e) = self.resolve_annotation_target() {
            self.annotating = None;
            self.hud.cmd.message(format!("{name}: {e}"));
            self.sync();
            return Some(quiet());
        }
        self.ask_annotation();
        Some(quiet())
    }

    /// Boolean2Objects: show the next result (wrapping after the inverse intersection).
    pub(super) fn annotation_cycle(&mut self) {
        if let Some(p) = self.annotating.as_mut() {
            p.cycle = (p.cycle + 1) % super::boolean2::RESULTS.len();
        }
        self.ask_annotation();
    }

    /// The cursor's snapped point while Paraboloid's Focus mode waits for its end.
    fn parab_cursor_point(&self) -> Option<P3> {
        let p = self.annotating.as_ref()?;
        if p.kind != Kind::Paraboloid || p.parab.vertex || p.points.len() != 2 {
            return None;
        }
        let (x, y) = self.cursor?;
        self.snapped(x, y).map(|s| s.point)
    }

    /// Paraboloid Focus mode's live readout (OURS: the reference shows the distance as
    /// the end moves): as the cursor moves at the end step, the prompt line names the
    /// focal distance the cursor's point would give. Replaces the prompt line in place
    /// (never a new transcript line per motion).
    pub(super) fn parab_live(&mut self) {
        let Some(e) = self.parab_cursor_point() else {
            return;
        };
        let p = self.annotating.as_ref().expect("checked");
        let text = parab_focus_text(p.points[0], p.points[1], e);
        let t = self.hud.cmd.transcript();
        let Some(k) = t.len().checked_sub(1) else {
            return;
        };
        if t[k].starts_with("End of paraboloid") && t[k] != text {
            self.hud.cmd.replace_line(k, &text);
        }
    }

    fn ask_annotation(&mut self) {
        let Some(p) = &self.annotating else { return };
        let n = p.points.len();
        if p.kind == Kind::Boolean2Objects {
            self.b2_refresh_preview();
            let Some(p) = &self.annotating else { return };
            let yn = if p.delete { "Yes" } else { "No" };
            let t = match p.objects.len() {
                0 => format!("Select two solids ( DeleteInput={yn} ):"),
                1 => format!("Select the second solid ( DeleteInput={yn} ):"),
                _ => format!(
                    "Click to cycle the result, Enter accepts \
                     ( Result={}  DeleteInput={yn}  Next ):",
                    super::boolean2::RESULTS[p.cycle % super::boolean2::RESULTS.len()]
                ),
            };
            self.sync();
            self.hud.cmd.message(t);
            return;
        }
        if p.kind == Kind::Paraboloid {
            let mut t = App::parab_ask_text(n, p.parab);
            // Vertex mode knows the focal distance once the focus is picked.
            if p.parab.vertex && n == 2 {
                let d = [0, 1, 2].map(|i| p.points[1][i] - p.points[0][i]);
                let f = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                t = format!("End of paraboloid, focus to vertex {}:", fmt_num(f));
            }
            // Focus mode: the end fixes the focal distance, read live at the cursor.
            if !p.parab.vertex && n == 2 {
                if let Some(e) = self.parab_cursor_point() {
                    t = parab_focus_text(p.points[0], p.points[1], e);
                }
            }
            self.sync();
            self.hud.cmd.message(t);
            return;
        }
        let text = match (p.kind, p.text) {
            (Kind::Block, true) => "Block definition name:",
            (_, true) => "Text:",
            (Kind::Text, _) if p.height_ask => {
                let t = format!("Text height <{}>:", self.text_height);
                self.sync();
                self.hud.cmd.message(t);
                return;
            }
            (Kind::Text, _) => {
                let t = format!("Start point ( Height={} ):", self.text_height);
                self.sync();
                self.hud.cmd.message(t);
                return;
            }
            (Kind::Balloon, _) => {
                let num = p.value.clone().unwrap_or_default();
                let step = if n == 0 {
                    "Arrow point"
                } else {
                    "Balloon location"
                };
                let t = format!("{step} ( Number={num} ):");
                self.sync();
                self.hud.cmd.message(t);
                return;
            }
            (Kind::Leader, _) if n == 0 => "Start of leader (arrow end):",
            (Kind::Leader, _) => "Next point. Press Enter when done:",
            (Kind::Dim, _) => {
                // Help Dim: Horizontal / Vertical align the dimension with the CPlane
                // x / y axis; unforced, the dimension line's placement picks one.
                let (h, v) = match p.angle {
                    Some(0.0) => ("Horizontal=Yes", "Vertical"),
                    Some(_) => ("Horizontal", "Vertical=Yes"),
                    None => ("Horizontal", "Vertical"),
                };
                let step = match n {
                    0 => "First dimension point",
                    1 => "Second dimension point",
                    _ => "Dimension location",
                };
                let t = format!("{step} ( {h}  {v} ):");
                self.sync();
                self.hud.cmd.message(t);
                return;
            }
            (Kind::DimAligned, _) if n == 0 => "First dimension point:",
            (Kind::DimAligned, _) if n == 1 => "Second dimension point:",
            (Kind::DimRadius | Kind::DimDiameter, _) if p.curves.is_empty() => {
                "Select curve to dimension:"
            }
            (Kind::DimAngle, _) if p.curves.is_empty() => "Select first line:",
            (Kind::DimAngle, _) if p.curves.len() == 1 => "Select second line:",
            (Kind::DimCurveLength, _) if p.value.is_none() && p.leader => {
                "Select curve to dimension ( Type=Leader ):"
            }
            (Kind::DimCurveLength, _) if p.value.is_none() => {
                "Select curve to dimension ( Type=Text ):"
            }
            (Kind::DimCurveLength, _) if p.leader && n == 0 => "Start of leader (arrow end):",
            (Kind::DimCurveLength, _) if p.leader => "Next point. Press Enter when done:",
            (Kind::DimCurveLength, _) => "Text location:",
            (Kind::DimArea, _) if p.value.is_none() && p.leader => {
                "Select closed planar curve, surface, polysurface or mesh for area ( Type=Leader ):"
            }
            (Kind::DimArea, _) if p.value.is_none() => {
                "Select closed planar curve, surface, polysurface or mesh for area ( Type=Text ):"
            }
            (Kind::DimArea, _) if p.leader && n == 0 => "Start of leader (arrow end):",
            (Kind::DimArea, _) if p.leader => "Next point. Press Enter when done:",
            (Kind::DimArea, _) => "Text location:",
            (Kind::DimVolume, _) if p.value.is_none() && p.leader => {
                "Select closed surface, polysurface or solid for volume ( Type=Leader ):"
            }
            (Kind::DimVolume, _) if p.value.is_none() => {
                "Select closed surface, polysurface or solid for volume ( Type=Text ):"
            }
            (Kind::DimVolume, _) if p.leader && n == 0 => "Start of leader (arrow end):",
            (Kind::DimVolume, _) if p.leader => "Next point. Press Enter when done:",
            (Kind::DimVolume, _) => "Text location:",
            (Kind::DimRotated, _) if p.angle.is_none() && p.direction.is_empty() => {
                "Rotation angle, or pick two points for the direction <0>:"
            }
            (Kind::DimRotated, _) if p.angle.is_none() => "Second point of the direction:",
            (Kind::DimRotated, _) if n == 0 => "First dimension point:",
            (Kind::DimRotated, _) if n == 1 => "Second dimension point:",
            // DERIVED (help: "changes the starting point of the selected hatch objects").
            (Kind::HatchBase, _) if p.value.is_none() => "Select hatches. Press Enter when done:",
            (Kind::HatchBase, _) => "Base point:",
            // Reference help (Block): select the objects, pick a base point, type a name.
            (Kind::Block, _) if p.value.is_none() => {
                "Select objects to define block. Press Enter when done:"
            }
            (Kind::Block, _) => "Block base point:",
            (Kind::ExplodeBlock, _) => {
                let t = format!(
                    "Select blocks to explode. Press Enter when done ( AllBlocks  GroupOutput={} ):",
                    if p.group_output { "Yes" } else { "No" }
                );
                self.sync();
                self.hud.cmd.message(t);
                return;
            }
            (Kind::DimOrdinate, _) if p.base_pick => "Base point:",
            (Kind::DimOrdinate, _) if n == 0 => match p.datum {
                OrdinateDatumMode::Auto => {
                    "Pick dimension point ( AnnotationStyle  XDatum  YDatum  BasePoint  KinkOffset ):"
                }
                OrdinateDatumMode::XDatum => {
                    "Pick dimension point ( AnnotationStyle  XDatum=Yes  YDatum  BasePoint  KinkOffset ):"
                }
                OrdinateDatumMode::YDatum => {
                    "Pick dimension point ( AnnotationStyle  XDatum  YDatum=Yes  BasePoint  KinkOffset ):"
                }
            },
            (Kind::DimOrdinate, _) => "Pick leader endpoint:",
            _ => "Dimension location:",
        };
        self.sync();
        self.hud.cmd.message(text.to_string());
    }

    /// Block takes any document object; ExplodeBlock only block instances.
    fn block_pick_ok(&self, kind: Kind, name: &str) -> bool {
        let Some(a) = self.history.authority.as_ref() else {
            return false;
        };
        let Some(o) = narwhal_host_document::Id::parse_uuid(name).and_then(|id| a.doc.object(id))
        else {
            return false;
        };
        kind != Kind::ExplodeBlock || o.geometry.instance.is_some()
    }

    fn block_toggle(&mut self, s: String) {
        let p = self.annotating.as_mut().expect("running");
        match p.objects.iter().position(|o| *o == s) {
            Some(k) => {
                p.objects.remove(k);
            }
            None => p.objects.push(s),
        }
        let n = p.objects.len();
        self.hud.cmd.message(format!("{n} object(s) picked"));
        self.ask_annotation();
    }

    /// Block / ExplodeBlock object step: Enter ends it, a typed object name (or id)
    /// toggles it, ExplodeBlock's AllBlocks and GroupOutput options.
    fn block_objects_input(&mut self, line: &str) -> Changed {
        let t = line.trim();
        let p = self.annotating.as_mut().expect("running");
        let kind = p.kind;
        if t.is_empty() {
            if p.objects.is_empty() {
                return self.annotation_cancel();
            }
            p.value = Some(String::new());
            if kind == Kind::ExplodeBlock {
                return self.annotation_finish(None);
            }
            self.ask_annotation();
            return quiet();
        }
        if kind == Kind::ExplodeBlock {
            let low = t.to_ascii_lowercase().replace(' ', "");
            if low == "allblocks" {
                let all: Vec<String> = self
                    .history
                    .authority
                    .as_ref()
                    .map(|a| {
                        a.doc
                            .objects()
                            .filter(|o| o.geometry.instance.is_some())
                            .map(|o| o.id.to_uuid_string())
                            .collect()
                    })
                    .unwrap_or_default();
                if all.is_empty() {
                    return self.finish_annotation_edit(Err(
                        "ExplodeBlock: there are no block instances".into(),
                    ));
                }
                let p = self.annotating.as_mut().expect("running");
                p.objects = all;
                p.value = Some(String::new());
                return self.annotation_finish(None);
            }
            if let Some(v) = low
                .strip_prefix("groupoutput")
                .map(|v| v.trim_start_matches('='))
            {
                let p = self.annotating.as_mut().expect("running");
                p.group_output = match v {
                    "" => !p.group_output,
                    "yes" | "y" | "true" => true,
                    "no" | "n" | "false" => false,
                    _ => p.group_output,
                };
                self.ask_annotation();
                return quiet();
            }
        }
        let found = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == t || o.id_string().eq_ignore_ascii_case(t))
            .map(|o| o.id_string());
        match found {
            Some(s) if self.block_pick_ok(kind, &s) => self.block_toggle(s),
            _ => self.hud.cmd.message(format!("Unknown answer \"{t}\"")),
        }
        quiet()
    }

    /// HatchBase: those of `ids` that are hatches, as id strings.
    fn hatch_ids(&self, ids: &[narwhal_host_document::Id]) -> Vec<String> {
        let Some(a) = self.history.authority.as_ref() else {
            return Vec::new();
        };
        ids.iter()
            .filter(|id| {
                a.doc.annotation_info(**id).is_ok_and(|i| {
                    i.kind == narwhal_host_document::annotation::AnnotationKind::Hatch
                })
            })
            .map(|id| id.to_uuid_string())
            .collect()
    }

    fn hatch_ids_of_names(&self, names: &[String]) -> Vec<String> {
        let ids: Vec<_> = names
            .iter()
            .filter_map(|s| narwhal_host_document::Id::parse_uuid(s))
            .collect();
        self.hatch_ids(&ids)
    }

    /// Does the running annotation command want a curve (not a point) next?
    fn wants_curve(&self) -> bool {
        self.annotating.as_ref().is_some_and(|p| match p.kind {
            Kind::DimRadius | Kind::DimDiameter => p.curves.is_empty(),
            Kind::DimAngle => p.curves.len() < 2,
            Kind::DimCurveLength => p.value.is_none(),
            Kind::DimArea | Kind::DimVolume => p.value.is_none(),
            _ => false,
        })
    }

    /// A viewport click: a curve pick or a (snapped) point.
    pub(super) fn annotation_click(&mut self, x: f64, y: f64) -> Changed {
        if let Some(n) = self
            .annotating
            .as_ref()
            .filter(|p| p.kind == Kind::Boolean2Objects)
            .map(|p| p.objects.len())
        {
            if n >= 2 {
                return self.b2_next();
            }
            let name = self
                .pick_object(x, y)
                .and_then(|k| self.scene.doc.objects.get(k as usize))
                .map(|o| o.id_string());
            match name.map(|s| self.b2_solid(&s).map(|_| s)) {
                Some(Ok(s)) => {
                    let p = self.annotating.as_mut().expect("running");
                    if !p.objects.contains(&s) {
                        p.objects.push(s);
                    }
                    self.ask_annotation();
                }
                Some(Err(e)) => self.hud.cmd.message(e),
                None => self.hud.cmd.message("Select a solid".to_string()),
            }
            return quiet();
        }
        if let Some(kind) = self
            .annotating
            .as_ref()
            .filter(|p| matches!(p.kind, Kind::Block | Kind::ExplodeBlock) && p.value.is_none())
            .map(|p| p.kind)
        {
            let id = self
                .pick_object(x, y)
                .and_then(|k| self.scene.doc.objects.get(k as usize))
                .map(|o| o.id_string());
            match id {
                Some(s) if self.block_pick_ok(kind, &s) => self.block_toggle(s),
                _ if kind == Kind::ExplodeBlock => {
                    self.hud.cmd.message("Select a block instance".to_string())
                }
                _ => self.hud.cmd.message("Select an object".to_string()),
            }
            return quiet();
        }
        if self
            .annotating
            .as_ref()
            .is_some_and(|p| p.kind == Kind::HatchBase && p.value.is_none())
        {
            let id = self
                .pick_object(x, y)
                .and_then(|k| self.scene.doc.objects.get(k as usize))
                .map(|o| o.id_string());
            match id.filter(|s| !self.hatch_ids_of_names(std::slice::from_ref(s)).is_empty()) {
                Some(s) => {
                    let p = self.annotating.as_mut().expect("running");
                    match p.objects.iter().position(|o| *o == s) {
                        Some(k) => {
                            p.objects.remove(k);
                        }
                        None => p.objects.push(s),
                    }
                    let n = p.objects.len();
                    self.hud.cmd.message(format!(
                        "{n} hatch{} picked",
                        if n == 1 { "" } else { "es" }
                    ));
                    self.ask_annotation();
                }
                None => self.hud.cmd.message("Select a hatch".to_string()),
            }
            return quiet();
        }
        let area = self.annotating.as_ref().is_some_and(|p| {
            matches!(p.kind, Kind::DimArea | Kind::DimVolume) && p.value.is_none()
        });
        if area {
            let id = self
                .pick_object(x, y)
                .and_then(|k| self.scene.doc.objects.get(k as usize))
                .map(|o| narwhal_host_document::Id(o.id));
            match id {
                Some(id) => {
                    self.annotating.as_mut().expect("running").target = Some(id);
                    if let Err(e) = self.resolve_annotation_target() {
                        self.annotating.as_mut().expect("running").target = None;
                        self.hud.cmd.message(e);
                    }
                    self.ask_annotation();
                }
                None => self.hud.cmd.message("Select an object".to_string()),
            }
            return quiet();
        }
        if self.wants_curve() {
            let c = self
                .pick_object(x, y)
                .and_then(|k| self.scene.doc.objects.get(k as usize))
                .and_then(|o| match &o.geometry {
                    Geometry::Curve(c) => Some(c.clone()),
                    _ => None,
                });
            match c {
                Some(c) => {
                    self.annotating.as_mut().expect("running").curves.push(c);
                    if let Err(e) = self.resolve_annotation_target() {
                        // Only the refused pick is dropped (DimAngle keeps its first line).
                        self.annotating.as_mut().expect("running").curves.pop();
                        self.hud.cmd.message(e);
                    }
                    self.ask_annotation();
                }
                None => self.hud.cmd.message("Select a curve".to_string()),
            }
            return quiet();
        }
        match self.snapped(x, y) {
            Some(s) => self.annotation_point(s.point),
            None => Changed::default(),
        }
    }

    fn annotation_point(&mut self, q: P3) -> Changed {
        let wants_curve = self.wants_curve();
        let Some(p) = self.annotating.as_mut() else {
            return Changed::default();
        };
        if p.text
            || wants_curve
            || p.kind == Kind::Boolean2Objects
            || (p.kind == Kind::HatchBase && p.value.is_none())
            || (p.kind == Kind::Block && p.value.is_none())
            || p.kind == Kind::ExplodeBlock
        {
            return quiet();
        }
        if p.kind == Kind::DimRotated && p.angle.is_none() {
            p.direction.push(q);
            if let [a, b] = p.direction[..] {
                // The direction's angle in the CPlane (pure_core dim_rotated).
                let [o, x, y, _] = p.plane;
                let plane = narwhal_pure_core::dim_rotated::CPlane::new(o, x, y);
                let d = plane.and_then(|c| {
                    narwhal_pure_core::dim_rotated::resolve_direction(
                        &c,
                        narwhal_pure_core::dim_rotated::DirectionInput::TwoPoints {
                            start: a,
                            end: b,
                        },
                    )
                });
                match d {
                    Ok(d) => p.angle = Some(d.angle_deg),
                    Err(_) => {
                        p.direction.clear();
                        self.hud
                            .cmd
                            .message("The direction points must differ in the CPlane".to_string());
                    }
                }
            }
            self.ask_annotation();
            return quiet();
        }
        if p.kind == Kind::DimOrdinate && p.base_pick {
            p.base = Some(q);
            p.base_pick = false;
            self.ask_annotation();
            return quiet();
        }
        p.points.push(q);
        let n = p.points.len();
        if p.kind == Kind::Paraboloid {
            if n == 2 && super::paraboloid::coincident(p.points[0], p.points[1]) {
                p.points.pop();
                self.hud
                    .cmd
                    .message("The second point must differ from the first".to_string());
            } else if n == 3 {
                let mut p = self.annotating.take().expect("running");
                let pts = [p.points[0], p.points[1], p.points[2]];
                match self.parab_make(pts, p.parab) {
                    Ok(c) => return c,
                    Err(e) => {
                        // OURS: a bad end is asked for again.
                        p.points.pop();
                        self.annotating = Some(p);
                        self.hud.cmd.message(format!("Paraboloid: {e}"));
                    }
                }
            }
            self.ask_annotation();
            return quiet();
        }
        let done = match p.kind {
            Kind::Text => {
                p.text = true;
                false
            }
            Kind::Leader => false,
            Kind::DimCurveLength | Kind::DimArea | Kind::DimVolume => !p.leader,
            Kind::Balloon => n == 2,
            Kind::Dim | Kind::DimAligned | Kind::DimRotated => n == 3,
            Kind::DimOrdinate => n == 2,
            Kind::HatchBase => true,
            // Block: the base point, then the name.
            Kind::Block => {
                p.text = true;
                false
            }
            _ => true,
        };
        if done {
            return self.annotation_finish(None);
        }
        self.ask_annotation();
        quiet()
    }

    /// A typed answer: a point, the text, or Enter.
    pub(super) fn annotation_input(&mut self, line: &str) -> Changed {
        let Some(p) = self.annotating.as_mut() else {
            return Changed::default();
        };
        if p.text {
            if line.trim().is_empty() {
                return self.annotation_cancel();
            }
            return self.annotation_finish(Some(line.to_string()));
        }
        if p.kind == Kind::Text {
            // The Height option (OURS: a command-line stand-in for the dialog's Height,
            // remembered for the session). `Height` asks for it, `Height=v` sets it.
            let t = line.trim();
            let value = if p.height_ask {
                Some(t)
            } else {
                t.split_once('=')
                    .filter(|(k, _)| k.trim().eq_ignore_ascii_case("height"))
                    .map(|(_, v)| v.trim())
            };
            if p.height_ask || value.is_some() || t.eq_ignore_ascii_case("height") {
                match value {
                    // Enter keeps the current height.
                    Some("") => p.height_ask = false,
                    Some(v) => match v.parse::<f64>() {
                        Ok(h) if h.is_finite() && h > 0.0 => {
                            p.height_ask = false;
                            self.text_height = h;
                        }
                        _ => self
                            .hud
                            .cmd
                            .message("The text height must be a positive number".to_string()),
                    },
                    None => p.height_ask = true,
                }
                self.ask_annotation();
                return quiet();
            }
        }
        if p.kind == Kind::Balloon {
            let t = line.trim();
            let (word, value) = t.split_once('=').unwrap_or((t, ""));
            let (word, value) = (word.trim(), value.trim());
            if word.eq_ignore_ascii_case("number") {
                match value.parse::<u64>() {
                    Ok(v) if v > 0 => p.value = Some(v.to_string()),
                    _ => self
                        .hud
                        .cmd
                        .message("Balloon: the number must be a positive whole number"),
                }
                self.ask_annotation();
                return quiet();
            }
            if word.eq_ignore_ascii_case("shape") {
                // OURS: leaders have no text frame yet; said, nothing changes.
                self.hud.cmd.message(
                    "Balloon: the Circle and Square balloon frames are not implemented yet; \
                     the number is the leader's text",
                );
                return quiet();
            }
        }
        if p.kind == Kind::Dim {
            // Horizontal / Vertical force the axis (toggle off back to placement).
            let t = line.trim().to_ascii_lowercase().replace(' ', "");
            let (word, value) = t.split_once('=').unwrap_or((&t, ""));
            let want = match word {
                "horizontal" => Some(0.0),
                "vertical" => Some(90.0),
                _ => None,
            };
            if let Some(w) = want {
                let on = match value {
                    "yes" => true,
                    "no" => false,
                    _ => p.angle != Some(w),
                };
                p.angle = if on { Some(w) } else { None };
                self.ask_annotation();
                return quiet();
            }
        }
        if p.kind == Kind::DimRotated && p.angle.is_none() && p.direction.is_empty() {
            let t = line.trim();
            // OURS: Enter takes the default 0.
            let v = if t.is_empty() {
                Some(0.0)
            } else {
                t.parse::<f64>().ok()
            };
            if let Some(v) = v.filter(|v| v.is_finite()) {
                p.angle = Some(v);
                self.ask_annotation();
                return quiet();
            }
        }
        if p.kind == Kind::Boolean2Objects {
            let t = line.trim().to_ascii_lowercase().replace(' ', "");
            let (word, value) = t.split_once('=').unwrap_or((&t, ""));
            match word {
                "" if p.objects.len() == 2 => {
                    let mut p = self.annotating.take().expect("running");
                    let names = [p.objects[0].clone(), p.objects[1].clone()];
                    match self.b2_make(names, p.cycle, p.delete) {
                        Ok(c) => return c,
                        Err(e) => {
                            p.cycle = 0;
                            self.annotating = Some(p);
                            self.hud.cmd.message(format!("Boolean2Objects: {e}"));
                        }
                    }
                }
                // Enter before two solids are chosen ends the command.
                "" => {
                    self.annotating = None;
                    self.hud
                        .cmd
                        .message("Boolean2Objects cancelled".to_string());
                    self.sync();
                    return quiet();
                }
                "next" if p.objects.len() == 2 => return self.b2_next(),
                "deleteinput" => {
                    p.delete = match value {
                        "yes" => true,
                        "no" => false,
                        _ => !p.delete,
                    }
                }
                "result" => {
                    match super::boolean2::RESULTS
                        .iter()
                        .position(|r| r.eq_ignore_ascii_case(value))
                    {
                        Some(k) => p.cycle = k,
                        None => self.hud.cmd.message(format!("Unknown result \"{value}\"")),
                    }
                }
                _ => self
                    .hud
                    .cmd
                    .message(format!("Unknown answer \"{}\"", line.trim())),
            }
            self.ask_annotation();
            return quiet();
        }
        if p.kind == Kind::Paraboloid {
            let t = line.trim().to_ascii_lowercase().replace(' ', "");
            let (word, value) = t.split_once('=').unwrap_or((&t, ""));
            let flip = |b: bool| match value {
                "yes" => true,
                "no" => false,
                _ => !b,
            };
            let handled = match word {
                "vertex" if p.points.is_empty() => {
                    p.parab.vertex = true;
                    true
                }
                "focus" if p.points.is_empty() => {
                    p.parab.vertex = false;
                    true
                }
                "markfocus" => {
                    p.parab.mark_focus = flip(p.parab.mark_focus);
                    true
                }
                "solid" => {
                    p.parab.solid = flip(p.parab.solid);
                    true
                }
                _ => false,
            };
            if handled {
                self.ask_annotation();
                return quiet();
            }
        }
        if p.kind == Kind::DimOrdinate && p.points.is_empty() && !p.base_pick {
            let t = line.trim().to_ascii_lowercase();
            let (name, value) = t.split_once('=').unwrap_or((&t, ""));
            let on = value.is_empty() || value == "yes";
            let said = match name {
                "xdatum" => {
                    p.datum = if on {
                        OrdinateDatumMode::XDatum
                    } else {
                        OrdinateDatumMode::Auto
                    };
                    None
                }
                "ydatum" => {
                    p.datum = if on {
                        OrdinateDatumMode::YDatum
                    } else {
                        OrdinateDatumMode::Auto
                    };
                    None
                }
                "basepoint" => {
                    p.base_pick = true;
                    None
                }
                "kinkoffset" => Some("DimOrdinate: KinkOffset is not implemented yet"),
                "annotationstyle" => Some("DimOrdinate: AnnotationStyle is not implemented yet"),
                _ => Some(""),
            };
            match said {
                None => {
                    self.ask_annotation();
                    return quiet();
                }
                Some(m) if !m.is_empty() => {
                    self.hud.cmd.message(m.to_string());
                    self.ask_annotation();
                    return quiet();
                }
                _ => {}
            }
        }
        if (p.value.is_none() && p.kind == Kind::DimCurveLength)
            || (p.points.is_empty() && matches!(p.kind, Kind::DimVolume | Kind::DimArea))
        {
            let t = line.trim().to_ascii_lowercase().replace(' ', "");
            let t = t.strip_prefix("type=").unwrap_or(&t);
            if t == "leader" || t == "text" {
                p.leader = t == "leader";
                self.ask_annotation();
                return quiet();
            }
        }
        if matches!(p.kind, Kind::Block | Kind::ExplodeBlock) && p.value.is_none() {
            return self.block_objects_input(line);
        }
        if p.kind == Kind::HatchBase && p.value.is_none() && line.trim().is_empty() {
            if p.objects.is_empty() {
                return self.annotation_cancel();
            }
            p.value = Some(String::new());
            self.ask_annotation();
            return quiet();
        }
        if line.trim().is_empty() {
            // Paraboloid has no default point: Enter ends it rather than re-asking.
            if p.kind == Kind::Paraboloid {
                self.annotating = None;
                self.hud.cmd.message("Paraboloid cancelled".to_string());
                self.sync();
                return quiet();
            }
            if matches!(
                p.kind,
                Kind::DimCurveLength | Kind::DimVolume | Kind::DimArea
            ) && p.leader
                && p.points.len() >= 2
            {
                return self.annotation_finish(None);
            }
            if p.kind == Kind::DimOrdinate && p.points.is_empty() && !p.base_pick {
                self.annotating = None;
                self.sync();
                return quiet();
            }
            if p.kind == Kind::Leader && p.points.len() >= 2 {
                p.text = true;
                self.ask_annotation();
                return quiet();
            }
            self.ask_annotation();
            return quiet();
        }
        let v: Vec<f64> = line
            .split(',')
            .filter_map(|t| t.trim().parse().ok())
            .collect();
        if v.len() == line.split(',').count()
            && (v.len() == 2 || v.len() == 3)
            && !self.wants_curve()
        {
            return self.annotation_point([v[0], v[1], v.get(2).copied().unwrap_or(0.0)]);
        }
        self.hud
            .cmd
            .message(format!("Unknown answer \"{}\"", line.trim()));
        quiet()
    }

    pub(super) fn annotation_cancel(&mut self) -> Changed {
        self.annotating = None;
        self.hud.cmd.message("Cancelled".to_string());
        self.sync();
        quiet()
    }

    fn annotation_finish(&mut self, text: Option<String>) -> Changed {
        let Some(p) = self.annotating.take() else {
            return Changed::default();
        };
        let [o, x, y, _] = p.plane;
        let plane_at = |origin: P3| AnnotationPlane {
            origin,
            x_axis: x,
            y_axis: y,
        };
        let made: Result<String, String> = (|| {
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let pts = &p.points;
            match p.kind {
                Kind::Text => {
                    let t = text.unwrap_or_default();
                    let h = self.text_height;
                    a.step("Text", |tx| tx.add_text(&t, Some(h), &plane_at(pts[0])))
                        .map(|_| "Created text".into())
                }
                Kind::Leader => {
                    let t = text.unwrap_or_default();
                    a.step("Leader", |tx| tx.add_leader(pts, &t, &plane_at(o)))
                        .map(|_| "Created leader".into())
                }
                Kind::Balloon => {
                    let t = p.value.clone().unwrap_or_default();
                    a.step("Balloon", |tx| tx.add_leader(pts, &t, &plane_at(o)))
                        .map(|_| format!("Created balloon {t}"))
                }
                Kind::Dim => {
                    // Measured along the CPlane x (horizontal) or y (vertical) axis.
                    let vertical = match p.angle {
                        Some(a) => a != 0.0,
                        None => dim_placement_is_vertical(x, y, o, pts[0], pts[1], pts[2]),
                    };
                    let plane = if vertical {
                        AnnotationPlane {
                            origin: o,
                            x_axis: y,
                            y_axis: x.map(|c| -c),
                        }
                    } else {
                        plane_at(o)
                    };
                    let q = [pts[0], pts[1], pts[2], pts[2]];
                    a.step("Dimension", |tx| {
                        tx.add_dimension(DimensionKind::Linear, &q, &plane)
                    })
                    .map(|_| "Created dimension".into())
                }
                Kind::DimAligned => {
                    let kind = DimensionKind::Aligned;
                    let q = [pts[0], pts[1], pts[2], pts[2]];
                    a.step("Dimension", |tx| tx.add_dimension(kind, &q, &plane_at(o)))
                        .map(|_| "Created dimension".into())
                }
                Kind::DimRadius | Kind::DimDiameter => {
                    let c = p.curves.first().ok_or("no curve")?;
                    // The EXACT arc or circle of the NURBS; any other curve is refused.
                    let (r, centre) = super::curves1::try_get_arc(c)
                        .ok_or("refused: the curve is not an arc or circle")?;
                    let d = sub(pts[0], centre);
                    let l = dot(d, d).sqrt();
                    if l < 1e-12 {
                        return Err("refused: the location is the centre".into());
                    }
                    let on = [0, 1, 2].map(|i| centre[i] + d[i] / l * r);
                    let kind = if p.kind == Kind::DimRadius {
                        DimensionKind::Radius
                    } else {
                        DimensionKind::Diameter
                    };
                    let q = [centre, on, pts[0], pts[0]];
                    a.step("Dimension", |tx| {
                        tx.add_dimension(kind, &q, &plane_at(centre))
                    })
                    .map(|_| "Created dimension".into())
                }
                Kind::DimRotated => {
                    // A linear dimension measured along the CPlane x axis turned by the
                    // angle: its plane's x axis IS the rotated direction.
                    let r = p.angle.unwrap_or(0.0).to_radians();
                    let (c, s) = (r.cos(), r.sin());
                    let xr = [0, 1, 2].map(|i| c * x[i] + s * y[i]);
                    let yr = [0, 1, 2].map(|i| c * y[i] - s * x[i]);
                    let along = dot(sub(pts[1], pts[0]), xr).abs();
                    if along <= 1e-12 * (1.0 + dot(sub(pts[1], pts[0]), sub(pts[1], pts[0]))) {
                        return Err("refused: the points do not differ along the direction".into());
                    }
                    let plane = AnnotationPlane {
                        origin: o,
                        x_axis: xr,
                        y_axis: yr,
                    };
                    let q = [pts[0], pts[1], pts[2], pts[2]];
                    a.step("Dimension", |tx| {
                        tx.add_dimension(DimensionKind::Linear, &q, &plane)
                    })
                    .map(|_| "Created dimension".into())
                }
                Kind::Paraboloid => Err("Paraboloid builds when its end is picked".into()),
                Kind::Boolean2Objects => Err("Boolean2Objects builds when accepted".into()),
                Kind::Block => {
                    let name = text.unwrap_or_default().trim().to_string();
                    if a.doc
                        .blocks()
                        .iter()
                        .any(|b| b.name.eq_ignore_ascii_case(&name))
                    {
                        // Reference help: "re-use the same block name" redefines it.
                        return Err(format!(
                            "Block: redefining the existing block \"{name}\" is not implemented yet. Nothing changed."
                        ));
                    }
                    let ids = block_ids(&p.objects);
                    let n = ids.len();
                    a.step("Block", |tx| tx.create_block(&name, pts[0], &ids))
                        .map(|_| format!("Block: defined \"{name}\" from {n} object(s)"))
                        .map_err(|e| format!("Block: {e}. Nothing changed."))
                }
                Kind::ExplodeBlock => {
                    let ids = block_ids(&p.objects);
                    let group = p.group_output;
                    a.step("ExplodeBlock", |tx| {
                        explode_nested(tx, &ids, group).map(|n| (ids.len(), n))
                    })
                    .map(|(i, n)| {
                        format!("ExplodeBlock: exploded {i} block instance(s) into {n} object(s)")
                    })
                    .map_err(|e| format!("ExplodeBlock: {e}. Nothing changed."))
                }
                Kind::HatchBase => {
                    let ids: Vec<narwhal_host_document::Id> = p
                        .objects
                        .iter()
                        .filter_map(|s| narwhal_host_document::Id::parse_uuid(s))
                        .collect();
                    let n = ids.len();
                    a.step("HatchBase", |tx| {
                        ids.iter().try_for_each(|id| tx.set_hatch_base(*id, pts[0]))
                    })
                    .map(|_| {
                        format!(
                            "HatchBase: moved the pattern base of {n} hatch{}",
                            if n == 1 { "" } else { "es" }
                        )
                    })
                }
                Kind::DimOrdinate => {
                    // The X or Y distance of the feature from the base point in the
                    // CPlane, the axis chosen by the leader (pure_core dim_ordinate).
                    let base = p.base.unwrap_or(o);
                    let frame = CPlaneFrame {
                        origin: base,
                        x_axis: x,
                        y_axis: y,
                        z_axis: cross(x, y),
                    };
                    let uv = |q: P3| {
                        frame
                            .project_world_to_uv(q)
                            .map_err(|e| format!("refused: {e:?}"))
                    };
                    let axis = select_ordinate_axis(p.datum, uv(pts[0])?, uv(pts[1])?)
                        .map_err(|e| format!("refused: {e:?}"))?;
                    a.step("Dimension", |tx| {
                        tx.add_ordinate_dimension(
                            axis == OrdinateAxis::X,
                            [base, pts[0], pts[1]],
                            (ORDINATE_KINK, ORDINATE_KINK),
                            &plane_at(base),
                        )
                    })
                    .map(|_| "Created dimension".into())
                }
                Kind::DimCurveLength | Kind::DimArea | Kind::DimVolume => {
                    let t = p.value.clone().ok_or("nothing measured")?;
                    if p.leader {
                        a.step("Leader", |tx| tx.add_leader(pts, &t, &plane_at(o)))
                            .map(|_| "Created leader".into())
                    } else {
                        // Reference help: the text takes the current annotation style, so
                        // its height is the style's (no own height).
                        a.step("Text", |tx| tx.add_text(&t, None, &plane_at(pts[0])))
                            .map(|_| "Created text".into())
                    }
                }
                Kind::DimAngle => {
                    let (l1, l2) = (ends(&p.curves[0]), ends(&p.curves[1]));
                    let centre = line_meet(l1, l2).ok_or("refused: the lines are parallel")?;
                    let far = |(a, b): (P3, P3)| {
                        if dot(sub(a, centre), sub(a, centre)) > dot(sub(b, centre), sub(b, centre))
                        {
                            a
                        } else {
                            b
                        }
                    };
                    let q = [centre, far(l1), far(l2), pts[0]];
                    a.step("Dimension", |tx| {
                        tx.add_dimension(DimensionKind::Angular, &q, &plane_at(centre))
                    })
                    .map(|_| "Created dimension".into())
                }
            }
        })();
        // Reference help: DimOrdinate keeps placing dimensions from the same base
        // point until Enter; each dimension is its own Undo step.
        if p.kind == Kind::DimOrdinate && made.is_ok() {
            let mut p = p;
            p.points.clear();
            self.annotating = Some(p);
            let changed = self.finish_annotation_edit(made);
            self.ask_annotation();
            return changed;
        }
        self.finish_annotation_edit(made)
    }

    /// Balloon (#1843): one more than the largest whole number any leader of the
    /// document reads (1 in a document with none). OURS: the numbering lives in the
    /// document itself, so it continues after save and reopen.
    fn next_balloon_number(&self) -> u64 {
        let Some(a) = self.history.authority.as_ref() else {
            return 1;
        };
        let mut top = 0;
        for &id in a.doc.object_ids() {
            if let Ok(i) = a.doc.annotation_info(id) {
                if i.kind == narwhal_host_document::annotation::AnnotationKind::Leader {
                    if let Ok(v) = i.text.trim().parse::<u64>() {
                        top = top.max(v);
                    }
                }
            }
        }
        top + 1
    }

    /// The picked target measured exactly, as the annotation's text: DimCurveLength the
    /// curve's arc length (pure_core quadrature on the exact NURBS, never a polyline of
    /// it); DimArea the object's exact area, as the Area command measures it. OURS:
    /// static text in the document's unit -- live text fields are not implemented yet,
    /// so the text does not follow later edits of the target.
    fn resolve_annotation_target(&mut self) -> Result<(), String> {
        let unit = {
            let a = self.history.authority.as_ref().ok_or("no document")?;
            super::measure::unit_name(a.doc.units().0)
        };
        let Some(p) = self.annotating.as_ref() else {
            return Ok(());
        };
        if p.value.is_some() {
            return Ok(());
        }
        let (v, u) = match p.kind {
            Kind::DimAngle => {
                // Reference help (DimAngle): the dimension is between two LINES. A curve
                // that is not a straight line is refused by name rather than measured as
                // its chord, and two lines that do not lie in one plane (skew) have no
                // vertex, so they are refused too.
                let Some(c) = p.curves.last() else {
                    return Ok(());
                };
                if !is_line(c) {
                    return Err("refused: the curve is not a line".into());
                }
                if let [c1, c2] = &p.curves[..] {
                    if !coplanar(ends(c1), ends(c2)) {
                        return Err("refused: the lines are skew (not in one plane)".into());
                    }
                }
                return Ok(());
            }
            Kind::DimCurveLength => {
                let Some(c) = p.curves.first() else {
                    return Ok(());
                };
                let l = super::measure::curve_length(c)?;
                if l.is_nan() || l <= 0.0 {
                    return Err("refused: the curve has no length".into());
                }
                (l, format!(" {unit}"))
            }
            Kind::DimArea => {
                let Some(id) = p.target else {
                    return Ok(());
                };
                // The Area command's exact measurement (OCCT on the exact master or
                // surface, Green's theorem on a closed planar curve's NURBS).
                let r = self
                    .measure_one(id, false)
                    .map_err(|e| format!("refused: {e}"))?;
                (r[0], format!(" square {unit}"))
            }
            Kind::DimVolume => {
                let Some(id) = p.target else {
                    return Ok(());
                };
                // MEASURED (help DimVolume): "closed extrusion, surface, polysurface,
                // mesh, or SubD". A mesh's volume is exact for the mesh (tetrahedral
                // divergence, pure_core); a closed extrusion or solid is OCCT on the exact
                // master, airtight only (open or faceted input refused by name). OURS: SubD
                // is refused by name (no exact SubD limit surface here yet).
                let class = {
                    let a = self.history.authority.as_ref().ok_or("no document")?;
                    a.doc.object(id).map(|o| o.geometry.class.clone())
                };
                if let Some(e) = class.as_deref().and_then(dim_volume_refusal) {
                    return Err(format!("refused: {e}"));
                }
                let v = if let Some(Geometry::Mesh {
                    vertices,
                    triangles,
                }) = self.geometry_of(id)
                {
                    let v: Vec<f64> = vertices.iter().flatten().copied().collect();
                    let t: Vec<u32> = triangles.iter().flatten().copied().collect();
                    narwhal_pure_core::volume_moments::mesh_volume_moments(&v, &t)
                        .map_err(|e| format!("refused: not a closed mesh ({e:?})"))?
                        .volume
                        .abs()
                } else {
                    self.measure_one(id, true)
                        .map_err(|e| format!("refused: {e}"))?[0]
                };
                (v, format!(" cubic {unit}"))
            }
            _ => return Ok(()),
        };
        let u = if unit.is_empty() { String::new() } else { u };
        let p = self.annotating.as_mut().expect("running");
        p.value = Some(format!("{}{u}", super::measure::fmt_g(v, 6)));
        Ok(())
    }

    fn finish_annotation_edit(&mut self, made: Result<String, String>) -> Changed {
        let made = made.and_then(|m| self.history.refresh_all(&mut self.scene.doc).map(|_| m));
        self.scene.selected.clear();
        self.scene.rebuild();
        self.hud.cmd.message(made.unwrap_or_else(|e| e.to_string()));
        self.sync();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }

    /// Hatch: the selected closed planar curves, or with nothing preselected the prompt
    /// "Select closed planar curves:" (MEASURED help) and the curves picked there.
    fn hatch(&mut self) -> Changed {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return self.tool_command("Hatch").expect("a tool");
        }
        self.hud.cmd.set_last("Hatch");
        self.hatch_of(&ids)
    }

    /// The chosen curves: ask the hatch options (Enter accepts them).
    pub(super) fn hatch_of(&mut self, ids: &[narwhal_host_document::Id]) -> Changed {
        let any_curve = ids.iter().any(|id| {
            self.scene
                .doc
                .objects
                .iter()
                .any(|o| o.id == id.0 && matches!(o.geometry, Geometry::Curve(_)))
        });
        if !any_curve {
            self.hud
                .cmd
                .message("Hatch: select closed planar curves".to_string());
            self.sync();
            return quiet();
        }
        self.hatch_ask = Some(HatchAsk {
            ids: ids.to_vec(),
            ..HatchAsk::default()
        });
        self.prop_prompt = Some("Hatch");
        self.hatch_prompt();
        quiet()
    }

    fn hatch_prompt(&mut self) {
        let Some(h) = &self.hatch_ask else { return };
        let t = match h.pending {
            Some("scale") => format!("Pattern scale <{}>:", fmt_num(h.scale)),
            Some("rotation") => format!("Pattern rotation <{}>:", fmt_num(h.rotation)),
            _ if h.regions.is_some() => format!(
                "Select regions to fill{}. Press Enter when done ( AllRegions ):",
                match h.chosen.len() {
                    0 => String::new(),
                    n => format!(" ({n} picked)"),
                }
            ),
            _ => format!(
                "Hatch, Enter accepts ( Pattern={}  Scale={}  Rotation={}  CombineRegions={}  \
                 AllRegions={} ):",
                h.pattern_name,
                fmt_num(h.scale),
                fmt_num(h.rotation),
                if h.combine { "Yes" } else { "No" },
                if h.all_regions { "Yes" } else { "No" }
            ),
        };
        self.sync();
        self.hud.cmd.message(t);
    }

    /// A typed answer at the hatch options.
    pub(super) fn hatch_input(&mut self, line: &str) -> Changed {
        let t = line.trim().to_ascii_lowercase().replace(' ', "");
        let mut h = self.hatch_ask.take().expect("hatch options");
        let num = |v: &str| v.parse::<f64>().ok().filter(|v| v.is_finite());
        if let Some(which) = h.pending.take() {
            match (which, t.is_empty(), num(&t)) {
                (_, true, _) => {}
                ("scale", _, Some(v)) if v > 0.0 => h.scale = v,
                ("rotation", _, Some(v)) => h.rotation = v,
                _ => {
                    self.hud.cmd.message(format!(
                        "Hatch: {which} must be a number{}",
                        if which == "scale" { " above 0" } else { "" }
                    ));
                    h.pending = Some(which);
                }
            }
            self.hatch_ask = Some(h);
            self.hatch_prompt();
            return quiet();
        }
        if h.regions.is_some() {
            return self.hatch_region_input(h, &t);
        }
        if t.is_empty() && !h.all_regions {
            // AllRegions=No: the regions of the chosen curves, then which to fill.
            let samples = self.hatch_samples(&h);
            let regions = super::hatch_regions::regions(&samples);
            if regions.is_empty() {
                self.prop_prompt = None;
                self.hud
                    .cmd
                    .message("Hatch: a hatch boundary must be a closed planar curve".to_string());
                self.sync();
                return quiet();
            }
            h.regions = Some((regions, samples));
            self.hatch_ask = Some(h);
            self.hatch_prompt();
            return quiet();
        }
        if t.is_empty() {
            self.prop_prompt = None;
            return self.hatch_make(h);
        }
        let (word, value) = t.split_once('=').unwrap_or((&t, ""));
        let names = self.hatch_pattern_names();
        match word {
            "pattern" if value.is_empty() => {
                // Bare: the next pattern of the document (Solid first).
                let k = names
                    .iter()
                    .position(|(_, n)| *n == h.pattern_name)
                    .unwrap_or(0);
                let (id, n) = names[(k + 1) % names.len()].clone();
                (h.pattern, h.pattern_name) = (id, n);
            }
            "pattern" => match names.iter().find(|(_, n)| n.eq_ignore_ascii_case(value)) {
                Some((id, n)) => (h.pattern, h.pattern_name) = (*id, n.clone()),
                None => self
                    .hud
                    .cmd
                    .message(format!("Hatch: no hatch pattern named \"{value}\"")),
            },
            "scale" | "rotation" if value.is_empty() => {
                h.pending = Some(if word == "scale" { "scale" } else { "rotation" })
            }
            "scale" => match num(value).filter(|v| *v > 0.0) {
                Some(v) => h.scale = v,
                None => self
                    .hud
                    .cmd
                    .message("Hatch: scale must be a number above 0".to_string()),
            },
            "rotation" => match num(value) {
                Some(v) => h.rotation = v,
                None => self
                    .hud
                    .cmd
                    .message("Hatch: rotation must be a number".to_string()),
            },
            "combineregions" => {
                h.combine = match value {
                    "yes" => true,
                    "no" => false,
                    _ => !h.combine,
                }
            }
            "allregions" => {
                h.all_regions = match value {
                    "yes" => true,
                    "no" => false,
                    _ => !h.all_regions,
                }
            }
            _ => self
                .hud
                .cmd
                .message(format!("Unknown answer \"{}\"", line.trim())),
        }
        self.hatch_ask = Some(h);
        self.hatch_prompt();
        quiet()
    }

    /// The chosen curves of a hatch, in pick order.
    fn hatch_curves(&self, h: &HatchAsk) -> Vec<Geometry> {
        h.ids
            .iter()
            .filter_map(|id| self.scene.doc.objects.iter().find(|o| o.id == id.0))
            .filter(|o| matches!(o.geometry, Geometry::Curve(_)))
            .map(|o| o.geometry.clone())
            .collect()
    }

    /// Each chosen curve's display sampling (the containment test's input).
    fn hatch_samples(&self, h: &HatchAsk) -> Vec<Vec<P3>> {
        self.hatch_curves(h)
            .iter()
            .map(|g| match g {
                Geometry::Curve(c) => {
                    let mut p = crate::tess::sample_curve(c, 0.0);
                    p.pop();
                    p
                }
                _ => Vec::new(),
            })
            .collect()
    }

    /// AllRegions=No, at "Select regions to fill": a point inside a region picks it (a
    /// second pick drops it again), `AllRegions` takes every region, Enter fills the
    /// picked ones (none picked cancels). OURS (flagged): the region is the innermost
    /// one containing the point, by the loops' display sampling.
    fn hatch_region_input(&mut self, mut h: HatchAsk, t: &str) -> Changed {
        if t.is_empty() {
            self.prop_prompt = None;
            if h.chosen.is_empty() {
                self.hud
                    .cmd
                    .message("Hatch cancelled: no region picked".to_string());
                self.sync();
                return quiet();
            }
            return self.hatch_make(h);
        }
        if t == "allregions" {
            let n = h.regions.as_ref().map_or(0, |r| r.0.len());
            h.chosen = (0..n).collect();
            self.prop_prompt = None;
            return self.hatch_make(h);
        }
        let v: Vec<f64> = t
            .trim_start_matches('w')
            .split(',')
            .filter_map(|x| x.parse().ok())
            .collect();
        if v.len() == t.split(',').count() && (v.len() == 2 || v.len() == 3) {
            let q = [v[0], v[1], v.get(2).copied().unwrap_or(0.0)];
            return self.hatch_region_pick(h, q);
        }
        self.hud.cmd.message(format!("Unknown answer \"{t}\""));
        self.hatch_ask = Some(h);
        self.hatch_prompt();
        quiet()
    }

    /// Toggles the region at `q` (AllRegions=No).
    fn hatch_region_pick(&mut self, mut h: HatchAsk, q: P3) -> Changed {
        let hit = h
            .regions
            .as_ref()
            .and_then(|(r, s)| super::hatch_regions::region_at(s, r, q));
        match hit {
            Some(k) => match h.chosen.iter().position(|&c| c == k) {
                Some(i) => {
                    h.chosen.remove(i);
                }
                None => h.chosen.push(k),
            },
            None => self
                .hud
                .cmd
                .message("Hatch: that point is in no region".to_string()),
        }
        self.hatch_ask = Some(h);
        self.hatch_prompt();
        quiet()
    }

    /// A viewport click while the regions are being picked.
    pub(super) fn hatch_region_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(q) = self.snapped(x, y).map(|s| s.point) else {
            return Changed::default();
        };
        let h = self.hatch_ask.take().expect("picking regions");
        self.hatch_region_pick(h, q)
    }

    /// Whether Hatch is asking which regions to fill.
    pub(super) fn hatch_picking_regions(&self) -> bool {
        self.prop_prompt == Some("Hatch")
            && self.hatch_ask.as_ref().is_some_and(|h| h.regions.is_some())
    }

    /// The document's hatch patterns by name, Solid first.
    fn hatch_pattern_names(&self) -> Vec<(narwhal_host_document::Id, String)> {
        let mut v = vec![(SOLID_PATTERN, "Solid".to_string())];
        if let Some(a) = self.history.authority.as_ref() {
            for p in a.doc.hatch_patterns() {
                if p.id != SOLID_PATTERN {
                    v.push((p.id, p.name.replace(' ', "_")));
                }
            }
        }
        v
    }

    /// The hatch of the chosen curves, region by region (containment, any pick order);
    /// one hatch, or one per region, as ONE Undo step.
    fn hatch_make(&mut self, h: HatchAsk) -> Changed {
        let curves = self.hatch_curves(&h);
        let settings = HatchSettings {
            pattern: h.pattern,
            rotation: h.rotation.to_radians(),
            scale: h.scale,
        };
        let made = (|| {
            let samples: Vec<Vec<[f64; 3]>> = curves
                .iter()
                .map(|g| match g {
                    Geometry::Curve(c) => {
                        let mut p = crate::tess::sample_curve(c, 0.0);
                        p.pop();
                        p
                    }
                    _ => Vec::new(),
                })
                .collect();
            let mut regions = super::hatch_regions::regions(&samples);
            if regions.is_empty() {
                return Err("a hatch boundary must be a closed planar curve".to_string());
            }
            if h.regions.is_some() {
                // AllRegions=No: only the picked regions, in pick order.
                regions = h
                    .chosen
                    .iter()
                    .filter_map(|&k| regions.get(k).cloned())
                    .collect();
            }
            let archives = curves
                .iter()
                .map(crate::authority::encode)
                .collect::<Result<Vec<_>, _>>()?;
            let groups: Vec<Vec<(&[u8], bool)>> = regions
                .iter()
                .map(|(o, holes)| {
                    std::iter::once((&archives[*o][..], true))
                        .chain(holes.iter().map(|k| (&archives[*k][..], false)))
                        .collect()
                })
                .collect();
            let groups = if h.combine {
                vec![groups.concat()]
            } else {
                groups
            };
            self.ensure_authority()?;
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let n = groups.len();
            a.step("Hatch", |tx| {
                for g in &groups {
                    tx.add_hatch_loops(g, &settings)?;
                }
                Ok(())
            })
            .map(|_| format!("Created {n} hatch(es) ({})", h.pattern_name))
        })()
        .map_err(|e: String| format!("Hatch: {e}"));
        self.finish_annotation_edit(made)
    }
}

/// Dim without Horizontal/Vertical forced (OURS, the usual drafting rule): a
/// dimension line placed beside the two points (outside their CPlane x span and
/// within their y span) is vertical; anywhere else it is horizontal. Points that
/// share an x coordinate always give a vertical dimension, a shared y a horizontal one.
fn dim_placement_is_vertical(x: P3, y: P3, o: P3, a: P3, b: P3, at: P3) -> bool {
    let uv = |q: P3| (dot(sub(q, o), x), dot(sub(q, o), y));
    let ((ua, va), (ub, vb), (u, v)) = (uv(a), uv(b), uv(at));
    let tol = 1e-9 * (1.0 + (ua - ub).abs() + (va - vb).abs());
    if (ua - ub).abs() <= tol {
        return true;
    }
    if (va - vb).abs() <= tol {
        return false;
    }
    let outside_x = u < ua.min(ub) || u > ua.max(ub);
    let inside_y = v >= va.min(vb) && v <= va.max(vb);
    outside_x && inside_y
}

/// DimVolume: why an object class is refused by name before measuring (None: measure it).
fn dim_volume_refusal(class: &str) -> Option<&'static str> {
    (class == "ON_SubD").then_some("SubD volume is not implemented yet")
}

/// The document's annotation, for tests.
#[cfg(test)]
pub(super) fn info(
    a: &App,
    id: narwhal_host_document::Id,
) -> narwhal_host_document::annotation::AnnotationInfo {
    a.history
        .authority
        .as_ref()
        .unwrap()
        .doc
        .annotation_info(id)
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use narwhal_host_document::annotation::{AnnotationKind as K, ALIGN_LEFT, ALIGN_TOP};

    fn newest(a: &App) -> narwhal_host_document::Id {
        *a.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object_ids()
            .last()
            .unwrap()
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// Text: point then text, height 1, left/top on the CPlane; Leader: points, Enter,
    /// text; Esc creates nothing. ONE Undo step each.
    #[test]
    fn text_and_leader() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let n = undos(&a);
        typed(&mut a, "Text\n");
        assert_eq!(last(&a), "Start point ( Height=1 ):");
        typed(&mut a, "2,3,0\n");
        assert_eq!(last(&a), "Text:");
        typed(&mut a, "Hello {world}\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        let i = info(&a, newest(&a));
        assert_eq!((i.kind, i.text.as_str()), (K::Text, "Hello {world}"));
        assert_eq!(i.alignment, (ALIGN_LEFT, ALIGN_TOP));
        assert_eq!(i.text_height_override.unwrap_or(1.0), 1.0);
        typed(&mut a, "Leader\n0,0,0\n");
        assert_eq!(last(&a), "Next point. Press Enter when done:");
        typed(&mut a, "3,3,0\n5,3,0\n\nNote\n");
        let i = info(&a, newest(&a));
        assert_eq!((i.kind, i.text.as_str()), (K::Leader, "Note"));
        assert_eq!(undos(&a), n + 2);
        // The leader is drawn with an arrowhead at its first point, pointing back along it.
        let lines = a
            .scene
            .doc
            .objects
            .iter()
            .find_map(|o| match &o.geometry {
                Geometry::Annotation { lines, .. } if lines.len() == 2 => Some(lines.clone()),
                _ => None,
            })
            .expect("a leader with its arrowhead");
        assert_eq!(lines[1][1], [0.0, 0.0, 0.0], "the tip");
        let w = lines[1][0];
        assert!(
            (w[0] * w[0] + w[1] * w[1] - 1.0).abs() < 1e-9 && w[0] > 0.0 && w[1] > 0.0,
            "{w:?}"
        );
        typed(&mut a, "Text\n1,1,0\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.annotating.is_none());
        assert_eq!(undos(&a), n + 2);
    }

    /// Balloon (#1843): two balloons are numbered 1 and 2, each a leader from the arrow
    /// point to the balloon location in ONE Undo step; `Number=` sets the next one; Esc at
    /// the second point adds nothing; the frame shape says it is not implemented yet.
    #[test]
    fn balloons_are_numbered_in_turn() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let n = undos(&a);
        typed(&mut a, "Balloon\n");
        assert_eq!(last(&a), "Arrow point ( Number=1 ):");
        typed(&mut a, "0,0,0\n");
        assert_eq!(last(&a), "Balloon location ( Number=1 ):");
        typed(&mut a, "4,2,0\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        assert_eq!(last(&a), "Created balloon 1");
        let i = info(&a, newest(&a));
        assert_eq!((i.kind, i.text.as_str()), (K::Leader, "1"));
        typed(&mut a, "Balloon\n1,1,0\n5,3,0\n");
        let i = info(&a, newest(&a));
        assert_eq!((i.kind, i.text.as_str()), (K::Leader, "2"));
        assert_eq!(undos(&a), n + 2);
        // Esc at the second point adds nothing.
        typed(&mut a, "Balloon\n");
        assert_eq!(last(&a), "Arrow point ( Number=3 ):");
        typed(&mut a, "2,2,0\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.annotating.is_none());
        assert_eq!(undos(&a), n + 2);
        // Number= sets it; a bad number is refused; Shape says not implemented yet.
        typed(&mut a, "Balloon\nNumber=0\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("positive whole number")));
        typed(&mut a, "Shape=Square\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        typed(&mut a, "Number=7\n");
        assert_eq!(last(&a), "Arrow point ( Number=7 ):");
        typed(&mut a, "0,0,0\n3,0,0\n");
        assert_eq!(info(&a, newest(&a)).text, "7");
        typed(&mut a, "Balloon\n");
        assert_eq!(last(&a), "Arrow point ( Number=8 ):");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert_eq!(undos(&a), n + 3);
    }

    /// Text's Height option: `Height` asks for it (Enter keeps it, a bad value is
    /// refused), `Height=v` sets it directly; the text is made at that height and the
    /// height is remembered for the next Text. ONE Undo step.
    #[test]
    fn text_height_option() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let n = undos(&a);
        typed(&mut a, "Text\nHeight\n");
        assert_eq!(last(&a), "Text height <1>:");
        typed(&mut a, "-2\n");
        assert_eq!(last(&a), "Text height <1>:");
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Start point ( Height=1 ):");
        typed(&mut a, "Height=2.5\n");
        assert_eq!(last(&a), "Start point ( Height=2.5 ):");
        typed(&mut a, "0,0,0\nAb\n");
        assert_eq!(undos(&a), n + 1);
        let i = info(&a, newest(&a));
        assert_eq!(i.text_height_override, Some(2.5));
        typed(&mut a, "Text\n");
        assert_eq!(last(&a), "Start point ( Height=2.5 ):");
        typed(&mut a, "Height\n0.25\n1,0,0\nCd\n");
        assert_eq!(undos(&a), n + 2);
        assert_eq!(info(&a, newest(&a)).text_height_override, Some(0.25));
    }

    /// A hatch of a lines pattern draws its pattern, not a fill (display only): the
    /// exact boundary curve as an edge and the pattern's lines clipped to the region.
    /// The structures fixture's Grid is a continuous line at 0 degrees and a dashed one
    /// (0.5 on, 0.25 off) at 90 degrees, one unit apart: in the square 0..4 that is the
    /// full-width lines y = 1, 2, 3 and dashes no longer than 0.5 on the vertical lines
    /// inside -- every piece inside the square, none along its edges. A Solid hatch
    /// still fills.
    #[test]
    fn a_lines_pattern_hatch_draws_its_clipped_lines() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nw-hatch-lines-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("grid.3dm");
        narwhal_host_document::testing::write_structures_fixture(&path).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", path.display()));
        let n = a.scene.doc.objects.len();
        typed(&mut a, "Polyline\nw0,0,0\nw4,0,0\nw4,4,0\nw0,4,0\nC\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            n + 1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let square = a.scene.doc.objects[n].geometry.clone();
        a.scene.selected = vec![n as u32];
        typed(&mut a, "Hatch\nPattern=Grid\n\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("Created 1 hatch(es) (Grid)"), "{t}");
        let Some(Geometry::Brep { faces, edges }) =
            a.scene.doc.objects.last().map(|o| o.geometry.clone())
        else {
            panic!("{t}")
        };
        assert!(faces.is_empty(), "a lines pattern is not filled");
        assert_eq!(Geometry::Curve(edges[0].clone()), square, "the exact loop");
        let ends = |c: &NurbsCurve| {
            let p = |k: usize| [0, 1, 2].map(|i| c.cvs[4 * k + i] / c.cvs[4 * k + 3]);
            (p(0), p(c.cvs.len() / 4 - 1))
        };
        let segs: Vec<(P3, P3)> = edges[1..].iter().map(ends).collect();
        assert!(!segs.is_empty());
        for (p, q) in &segs {
            for v in [p, q] {
                assert!(
                    (-1e-9..=4.0 + 1e-9).contains(&v[0]) && (-1e-9..=4.0 + 1e-9).contains(&v[1]),
                    "outside the region: {p:?} {q:?}"
                );
            }
        }
        for y in [1.0, 2.0, 3.0] {
            let full = segs.iter().any(|(p, q)| {
                (p[1] - y).abs() < 1e-9
                    && (q[1] - y).abs() < 1e-9
                    && (p[0].min(q[0])).abs() < 1e-9
                    && (p[0].max(q[0]) - 4.0).abs() < 1e-9
            });
            assert!(full, "the line y = {y} across the square: {segs:?}");
        }
        // The dashed family: pieces on at least three vertical lines inside the square,
        // none longer than the 0.5 dash.
        let vertical: Vec<&(P3, P3)> = segs
            .iter()
            .filter(|(p, q)| (p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() > 1e-9)
            .collect();
        let mut xs: Vec<f64> = vertical.iter().map(|(p, _)| p[0]).collect();
        xs.sort_by(f64::total_cmp);
        xs.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
        assert!(xs.len() >= 3, "{xs:?}");
        assert!(xs.iter().all(|x| *x > 1e-6 && *x < 4.0 - 1e-6), "{xs:?}");
        assert!(
            vertical
                .iter()
                .all(|(p, q)| (p[1] - q[1]).abs() <= 0.5 + 1e-9),
            "{vertical:?}"
        );
        // Nothing runs along the boundary (the y = 0 and y = 4 grid lines).
        assert!(
            segs.iter().all(|(p, q)| !((p[1] - q[1]).abs() < 1e-9
                && (p[1].abs() < 1e-9 || (p[1] - 4.0).abs() < 1e-9))),
            "{segs:?}"
        );
        // Solid still fills.
        a.scene.selected = vec![n as u32];
        typed(&mut a, "Hatch\n\n");
        match a.scene.doc.objects.last().map(|o| &o.geometry) {
            Some(Geometry::Brep { faces, .. }) => assert_eq!(faces.len(), 1),
            g => panic!("{g:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Dim measures between two points; DimRadius / DimDiameter on a preselected circle
    /// measure its radius / diameter exactly; DimAngle of two picked lines their angle;
    /// Hatch of a selected circle is Solid, rotation 0, scale 1.
    #[test]
    fn dimensions_and_hatch() {
        let mut a = app();
        typed(&mut a, "DimAligned\n0,0,0\n3,4,0\n0,5,0\n");
        let i = info(&a, newest(&a));
        assert_eq!(
            i.kind,
            K::Dimension(DimensionKind::Aligned),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!((i.measurement - 5.0).abs() < 1e-9, "{}", i.measurement);
        typed(&mut a, "Circle\n10,0,0\n2\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        typed(&mut a, "DimRadius\n");
        assert_eq!(last(&a), "Dimension location:");
        typed(&mut a, "14,0,0\n");
        let i = info(&a, newest(&a));
        assert_eq!(i.kind, K::Dimension(DimensionKind::Radius));
        assert!((i.measurement - 2.0).abs() < 1e-9, "{}", i.measurement);
        // Drawn: radius point -> knee -> dimension line, an arrowhead of the style's
        // size at the radius point, and the text in its plane.
        let dist = |p: P3, q: P3| (0..3).map(|k| (p[k] - q[k]).powi(2)).sum::<f64>().sqrt();
        let Some(Geometry::Annotation { lines, strokes, .. }) =
            a.scene.doc.objects.last().map(|o| o.geometry.clone())
        else {
            panic!()
        };
        assert!(
            (dist(lines[0][0], [10.0, 0.0, 0.0]) - 2.0).abs() < 1e-9,
            "{lines:?}"
        );
        assert_eq!(lines[1][1], lines[0][0], "the arrowhead's tip");
        assert!((dist(lines[1][0], lines[1][1]) - i.arrow_size).abs() < 1e-9);
        assert!(!strokes.is_empty());
        a.scene.selected = vec![k];
        typed(&mut a, "DimDiameter\n14,2,0\n");
        assert!((info(&a, newest(&a)).measurement - 4.0).abs() < 1e-9);
        // DimAngle: two lines from the origin at 0 and 90 degrees, picked by click.
        typed(&mut a, "Line\n20,0,0\n24,0,0\n");
        typed(&mut a, "Line\n20,0,0\n20,4,0\n");
        typed(&mut a, "DimAngle\n");
        assert_eq!(last(&a), "Select first line:");
        let click = |a: &mut App, p: P3| {
            let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
            a.click(x, y);
        };
        click(&mut a, [23.0, 0.0, 0.0]);
        assert_eq!(last(&a), "Select second line:");
        click(&mut a, [20.0, 3.0, 0.0]);
        typed(&mut a, "22,2,0\n");
        let i = info(&a, newest(&a));
        assert_eq!(
            i.kind,
            K::Dimension(DimensionKind::Angular),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(
            (i.measurement - std::f64::consts::FRAC_PI_2).abs() < 1e-9,
            "{}",
            i.measurement
        );
        // Drawn: an arc about the vertex through the dimension-line point, from ray to
        // ray, with an arrowhead of the style's size at each end.
        let Some(Geometry::Annotation { lines, strokes, .. }) =
            a.scene.doc.objects.last().map(|o| o.geometry.clone())
        else {
            panic!()
        };
        let c = i.points[0];
        let r = dist(i.points[5], c);
        let arc = lines.iter().find(|l| l.len() > 3).expect("the arc");
        assert!(arc.iter().all(|p| (dist(*p, c) - r).abs() < 1e-9));
        let (s, e) = (arc[0], arc[arc.len() - 1]);
        assert!(
            s[1].abs() < 1e-9 && (e[0] - 20.0).abs() < 1e-9,
            "{s:?} {e:?}"
        );
        assert!(
            arc.iter().all(|p| p[0] >= 20.0 - 1e-9 && p[1] >= -1e-9),
            "the 90 degree side"
        );
        let heads: Vec<_> = lines.iter().filter(|l| l.len() == 3).collect();
        assert_eq!(heads.len(), 2);
        for h in heads {
            assert!(h[1] == s || h[1] == e);
            assert!((dist(h[0], h[1]) - i.arrow_size).abs() < 1e-9);
        }
        assert!(!strokes.is_empty());
        // Hatch: nothing preselected asks for the curves (MEASURED help prompt), and the
        // curve chosen there is hatched in ONE Undo step.
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| matches!(&o.geometry, Geometry::Curve(c) if c.order == 3))
            .unwrap() as u32;
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Hatch\n");
        assert_eq!(last(&a), "Select closed planar curves:");
        let circle = a.scene.doc.objects[k as usize].id_string();
        let n = undos(&a);
        typed(&mut a, &format!("{circle}\n\n"));
        // The options step (Pattern, Scale, Rotation, CombineRegions); Enter accepts.
        assert!(a
            .prompt()
            .starts_with("Hatch, Enter accepts ( Pattern=Solid"));
        typed(&mut a, "\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        assert_eq!(info(&a, newest(&a)).kind, K::Hatch);
        typed(&mut a, "Hatch\n\n");
        assert_eq!(last(&a), "Hatch cancelled");
        a.scene.selected = vec![k];
        let n = undos(&a);
        typed(&mut a, "Hatch\n\n");
        assert_eq!(undos(&a), n + 1, "{}", last(&a));
        let i = info(&a, newest(&a));
        assert_eq!(
            (i.kind, i.hatch),
            (K::Hatch, Some(HatchSettings::default()))
        );
    }

    /// DimRadius takes the EXACT arc of the NURBS: a free-form curve is refused by name
    /// and makes nothing (three samples always have a circumcircle, so a sampled centre
    /// would fabricate a radius for any curve); an arc is measured exactly.
    #[test]
    fn dimradius_refuses_a_curve_that_is_not_an_arc() {
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n3,2,0\n6,-1,0\n9,3,0\n\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        let n = undos(&a);
        a.scene.selected = vec![k];
        typed(&mut a, "DimRadius\n14,0,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("not an arc or circle"), "{t}");
        assert_eq!(undos(&a), n);
        typed(&mut a, "Arc\n0,0,0\n3,0,0\n0,3,0\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        typed(&mut a, "DimRadius\n5,5,0\n");
        let i = info(&a, newest(&a));
        assert_eq!(
            i.kind,
            K::Dimension(DimensionKind::Radius),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!((i.measurement - 3.0).abs() < 1e-12, "{}", i.measurement);
    }

    /// DimAngle takes two LINES: a degree-3 curve is refused by name (never read as its
    /// chord) and the first prompt repeats; two skew lines are refused by name; neither
    /// makes anything. A line of a higher degree (collinear CVs) still measures.
    #[test]
    fn dimangle_refuses_curves_and_skew_lines() {
        let mut a = app();
        let click = |a: &mut App, p: P3| {
            let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
            a.click(x, y);
        };
        typed(&mut a, "Curve\n0,0,0\n3,2,0\n6,-1,0\n9,3,0\n\n");
        let k = a.scene.doc.objects.len() - 1;
        let Some(Geometry::Curve(c)) = a.scene.doc.objects.get(k).map(|o| o.geometry.clone())
        else {
            panic!()
        };
        assert!(!is_line(&c));
        typed(&mut a, "DimAngle\n");
        click(&mut a, [0.0, 0.0, 0.0]);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("not a line"), "{t}");
        assert_eq!(last(&a), "Select first line:");
        a.annotation_cancel();
        // Skew lines picked in turn: the second is refused, the first stays picked.
        typed(&mut a, "Line\n20,0,0\n25,0,0\n");
        typed(&mut a, "Line\n20,0,3\n20,5,3\n");
        let n = undos(&a);
        typed(&mut a, "DimAngle\n");
        click(&mut a, [24.0, 0.0, 0.0]);
        assert_eq!(last(&a), "Select second line:");
        click(&mut a, [20.0, 4.0, 3.0]);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("skew"), "{t}");
        assert_eq!(last(&a), "Select second line:");
        a.annotation_cancel();
        assert_eq!(undos(&a), n);
        // Skew lines: (0,0,0)-(5,0,0) and (0,0,3)-(0,5,3).
        assert!(!coplanar(
            ([0.0; 3], [5.0, 0.0, 0.0]),
            ([0.0, 0.0, 3.0], [0.0, 5.0, 3.0])
        ));
        assert!(coplanar(
            ([0.0; 3], [5.0, 0.0, 0.0]),
            ([0.0, 0.0, 0.0], [0.0, 5.0, 0.0])
        ));
        let line = |order: usize, a: P3, b: P3| {
            let pts: Vec<P3> = (0..order)
                .map(|i| {
                    let t = i as f64 / (order - 1) as f64;
                    [0, 1, 2].map(|j| a[j] + (b[j] - a[j]) * t)
                })
                .collect();
            NurbsCurve {
                order,
                knots: [vec![0.0; order - 1], vec![1.0; order - 1]].concat(),
                cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
                rational: false,
            }
        };
        assert!(is_line(&line(4, [1.0, 2.0, 3.0], [4.0, -1.0, 7.0])));
        let mut bent = line(4, [0.0; 3], [9.0, 0.0, 0.0]);
        bent.cvs[5] = 1e-3;
        assert!(!is_line(&bent));
    }

    /// Reference help (Block): select objects, pick a base point, type a name -- the
    /// objects become ONE instance of the new definition, in ONE Undo step. ExplodeBlock
    /// (reference help: "including any nested blocks") leaves no instance at all.
    #[test]
    fn block_and_explode_block() {
        let instances = |a: &App| {
            let d = &a.history.authority.as_ref().unwrap().doc;
            d.objects()
                .filter(|o| o.attributes.mode == 0 && o.geometry.instance.is_some())
                .count()
        };
        let live = |a: &App| a.scene.doc.objects.len();
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "Block\n");
        assert_eq!(last(&a), "Block base point:");
        typed(&mut a, "0,0,0\n");
        assert_eq!(last(&a), "Block definition name:");
        typed(&mut a, "A\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        assert_eq!(instances(&a), 1, "{:?}", a.hud.cmd.transcript());
        let blocks = a.history.authority.as_ref().unwrap().doc.blocks().to_vec();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].name, "A");
        // The same name again is refused by name (redefinition not implemented yet).
        typed(&mut a, "Line\n0,1,0\n5,1,0\n");
        let k = live(&a) as u32 - 1;
        a.scene.selected = vec![k];
        let n2 = undos(&a);
        typed(&mut a, "Block\n0,0,0\nA\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        assert_eq!(undos(&a), n2);
        typed(&mut a, "Undo\nUndo\n");
        assert_eq!(instances(&a), 0);
        assert_eq!(live(&a), 1, "the line is back");
        // Nested: the line in A, A's instance in B; ExplodeBlock leaves no instance.
        a.scene.selected = vec![0];
        typed(&mut a, "Block\n0,0,0\nA\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Block\n1,0,0\nB\n");
        assert_eq!(instances(&a), 1);
        let n = undos(&a);
        typed(&mut a, "ExplodeBlock\nGroupOutput=Yes\nAllBlocks\n");
        assert_eq!(instances(&a), 0, "{:?}", a.hud.cmd.transcript());
        assert_eq!(undos(&a), n + 1);
        assert!(matches!(
            a.scene.doc.objects.last().map(|o| &o.geometry),
            Some(Geometry::Curve(_))
        ));
        let d = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(d.groups().len(), 1, "GroupOutput");
        // A non-block pick is refused.
        typed(&mut a, "ExplodeBlock\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [2.0, 0.0, 0.0]).unwrap();
        a.click(x, y);
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l == "Select a block instance"),
            "{:?}",
            a.hud.cmd.transcript()
        );
    }

    /// DimCurveLength: a preselected circle r=1 is measured exactly (2 pi, not a sampled
    /// polygon's perimeter) into a leader by default, or a text with Type=Text; each is
    /// ONE Undo step and saves as a real annotation; a picked curve answers the prompt.
    #[test]
    fn dim_curve_length() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        let n = undos(&a);
        typed(&mut a, "DimCurveLength\n");
        assert_eq!(last(&a), "Start of leader (arrow end):");
        typed(&mut a, "1,0,0\n3,2,0\n\n");
        assert_eq!(
            undos(&a),
            n + 1,
            "{:?} {:?}",
            a.hud.cmd.transcript(),
            a.history.authority.as_ref().unwrap().doc.history_steps().0
        );
        let i = info(&a, newest(&a));
        let want = super::super::measure::fmt_g(2.0 * std::f64::consts::PI, 6);
        assert_eq!(i.kind, K::Leader);
        assert!(i.text.starts_with(&want), "{} vs {want}", i.text);
        assert_eq!(want, "6.28319");
        // Type=Text at the curve prompt, the curve picked by click.
        typed(&mut a, "Line\n10,0,0\n13,4,0\n");
        typed(&mut a, "DimCurveLength\n");
        typed(&mut a, "Type=Text\n");
        assert_eq!(last(&a), "Select curve to dimension ( Type=Text ):");
        let (x, y) = crate::snap::project(a.scene.camera(), [11.5, 2.0, 0.0]).unwrap();
        a.click(x, y);
        assert_eq!(last(&a), "Text location:");
        typed(&mut a, "12,0,0\n");
        assert_eq!(undos(&a), n + 3, "the Line and the text");
        let i = info(&a, newest(&a));
        assert_eq!(i.kind, K::Text);
        assert!(i.text.starts_with("5"), "{}", i.text);
        // Saved and reopened, the leader and its measured text are still there.
        let dir = std::env::temp_dir().join(format!("nw-dcl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("d.3dm");
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        doc.save_3dm_copy(&path).unwrap();
        let back = narwhal_host_document::Document::open_3dm(&path).unwrap();
        let texts: Vec<String> = back
            .object_ids()
            .iter()
            .filter_map(|id| back.annotation_info(*id).ok())
            .map(|i| i.text)
            .collect();
        assert!(texts.iter().any(|t| t.starts_with(&want)), "{texts:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// DimVolume (#1901): a preselected 2x3x4 box reads exactly 24 (OCCT on the exact
    /// master) as a leader by default and as a text with Type=Text, ONE Undo step each;
    /// an open planar surface is refused by name and the prompt stays.
    #[cfg(feature = "exact")]
    #[test]
    fn dim_volume() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,3,0\n4\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        let n = undos(&a);
        typed(&mut a, "DimVolume\n");
        assert_eq!(
            last(&a),
            "Start of leader (arrow end):",
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "1,1,4\n5,5,4\n\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        let i = info(&a, newest(&a));
        assert_eq!(i.kind, K::Leader);
        assert!(
            i.text == "24" || i.text.starts_with("24 cubic "),
            "{}",
            i.text
        );
        a.scene.selected = vec![k];
        typed(&mut a, "DimVolume\nType=Text\n");
        assert_eq!(last(&a), "Text location:", "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "9,9,0\n");
        assert_eq!(undos(&a), n + 2);
        let i = info(&a, newest(&a));
        assert_eq!(i.kind, K::Text);
        assert!(
            i.text == "24" || i.text.starts_with("24 cubic "),
            "{}",
            i.text
        );
        typed(&mut a, "Plane\n20,0,0\n23,2,0\n");
        let p = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![p];
        typed(&mut a, "DimVolume\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter().any(|l| l.contains("refused: not a closed solid")),
            "{t:?}"
        );
        assert_eq!(undos(&a), n + 3, "the Plane, nothing more");
    }

    /// DimVolume (B40.10): MEASURED help "closed extrusion, surface, polysurface, mesh, or
    /// SubD". A closed 2x3x4 MeshBox reads 24 (the mesh's exact volume); a capped
    /// ExtrudeCrv of a radius-1 circle by 2 reads 2*pi (OCCT on the exact master); an open
    /// mesh is refused by name; SubD is refused by name (OURS). ONE Undo step each.
    #[cfg(feature = "exact")]
    #[test]
    fn dim_volume_meshes_and_extrusions() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=3\nZCount=4\n0,0,0\n2,3,0\n4\n",
        );
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        let n = undos(&a);
        typed(&mut a, "DimVolume\nType=Text\n9,9,0\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        let i = info(&a, newest(&a));
        assert!(
            i.text == "24" || i.text.starts_with("24 cubic "),
            "{}",
            i.text
        );
        typed(&mut a, "Circle\n20,0,0\n1\n");
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        typed(&mut a, "ExtrudeCrv\nSolid=Yes\n2\n");
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        let n = undos(&a);
        typed(&mut a, "DimVolume\nType=Text\n9,9,0\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        let i = info(&a, newest(&a));
        let want = super::super::measure::fmt_g(2.0 * std::f64::consts::PI, 6);
        assert!(i.text.starts_with(&want), "{} vs {want}", i.text);
        // An open mesh: the mesh plane.
        typed(&mut a, "MeshPlane\n30,0,0\n32,2,0\n");
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        let n = undos(&a);
        typed(&mut a, "DimVolume\nType=Text\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter().any(|l| l.contains("refused: not a closed mesh")),
            "{t:?}"
        );
        assert_eq!(undos(&a), n);
        assert_eq!(
            dim_volume_refusal("ON_SubD"),
            Some("SubD volume is not implemented yet")
        );
        assert_eq!(dim_volume_refusal("ON_Mesh"), None);
    }

    /// DimArea: a preselected 3x4 rectangle reads 12 as a text, ONE Undo step; an open
    /// curve is refused by name and the prompt stays.
    #[test]
    fn dim_area() {
        let mut a = app();
        typed(&mut a, "Rectangle\n0,0,0\n3,4,0\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        let n = undos(&a);
        typed(&mut a, "DimArea\n");
        assert_eq!(last(&a), "Text location:", "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "1,1,0\n");
        assert_eq!(
            undos(&a),
            n + 1,
            "{:?}",
            a.history.authority.as_ref().unwrap().doc.history_steps().0
        );
        let i = info(&a, newest(&a));
        assert_eq!(i.kind, K::Text);
        assert!(
            i.text == "12" || i.text.starts_with("12 square "),
            "{}",
            i.text
        );
        // Saved and reopened, the area text is still a real text object with its value.
        let dir = std::env::temp_dir().join(format!("nw-darea-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.3dm");
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        doc.save_3dm_copy(&path).unwrap();
        let back = narwhal_host_document::Document::open_3dm(&path).unwrap();
        let saved: Vec<_> = back
            .object_ids()
            .iter()
            .filter_map(|id| back.annotation_info(*id).ok())
            .filter(|s| s.kind == K::Text)
            .map(|s| s.text)
            .collect();
        assert_eq!(saved, vec![i.text.clone()], "the reopened area text");
        std::fs::remove_dir_all(&dir).ok();
        typed(&mut a, "Line\n10,0,0\n13,4,0\n");
        typed(&mut a, "DimArea\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [11.5, 2.0, 0.0]).unwrap();
        a.click(x, y);
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter().any(|l| l.starts_with("refused: open curve")),
            "{t:?}"
        );
        assert!(
            last(&a).starts_with("Select closed planar curve"),
            "{}",
            last(&a)
        );
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert_eq!(undos(&a), n + 2, "the Line, nothing more");
    }

    /// Reference help: DimArea Type=Leader makes a leader whose text is the area; Type=Text
    /// takes the current annotation style's text height (no fixed own height).
    #[test]
    fn dim_area_leader_and_style_height() {
        let mut a = app();
        typed(&mut a, "Rectangle\n0,0,0\n3,4,0\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        let n = undos(&a);
        typed(&mut a, "DimArea\nType=Leader\n");
        assert_eq!(
            last(&a),
            "Start of leader (arrow end):",
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "1,1,0\n");
        assert_eq!(last(&a), "Next point. Press Enter when done:");
        typed(&mut a, "5,6,0\n\n");
        assert_eq!(undos(&a), n + 1);
        let i = info(&a, newest(&a));
        assert_eq!(i.kind, K::Leader, "{:?}", a.hud.cmd.transcript());
        assert!(
            i.text == "12" || i.text.starts_with("12 square "),
            "{}",
            i.text
        );
        // The current style is one with text height 8: the area text is drawn at 8, with
        // no own height.
        let dir = std::env::temp_dir().join(format!("nw-darea-style-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mm.3dm");
        narwhal_host_document::testing::write_styles_fixture(&file, false).unwrap();
        typed(
            &mut a,
            &format!("ImportAnnotationStyles {}\n", file.display()),
        );
        std::fs::remove_dir_all(&dir).ok();
        let auth = a.history.authority.as_mut().unwrap();
        let mech = auth.doc.dim_styles()[0].clone();
        assert_eq!(mech.text_height, 8.0, "{}", mech.name);
        auth.step("Style", |t| t.set_current_dim_style(mech.id))
            .unwrap();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.selected = vec![k];
        typed(&mut a, "DimArea\n1,1,0\n");
        let i = info(&a, newest(&a));
        assert_eq!(i.kind, K::Text, "{:?}", a.hud.cmd.transcript());
        assert_eq!((i.text_height_override, i.text_height), (None, 8.0));
    }

    /// DimRotated: (0,0)-(10,0) at 60 degrees measures 10 cos 60 = 5 along the turned
    /// direction, which is the saved dimension plane's x axis; two picked direction
    /// points give the same angle; points that do not differ along it are refused.
    /// Dim draws horizontal or vertical linear dimensions (help Dim): the dimension
    /// line's placement picks the axis, Horizontal / Vertical force it. (0,0)-(3,4)
    /// measures 3 horizontally and 4 vertically; one Undo step each.
    #[test]
    fn dim_horizontal_or_vertical() {
        let mut a = app();
        let n = undos(&a);
        typed(&mut a, "Dim\n");
        assert_eq!(last(&a), "First dimension point ( Horizontal  Vertical ):");
        let made = |a: &mut App, keys: &str| {
            typed(a, keys);
            let i = info(a, newest(a));
            assert_eq!(i.kind, K::Dimension(DimensionKind::Linear));
            (i.measurement, i.plane.x_axis)
        };
        // Above the points: horizontal.
        let (m, xa) = made(&mut a, "0,0,0\n3,4,0\n1,6,0\n");
        assert!(
            (m - 3.0).abs() < 1e-9 && (xa[0] - 1.0).abs() < 1e-12,
            "{m} {xa:?}"
        );
        // Beside them: vertical.
        let (m, xa) = made(&mut a, "Dim\n0,0,0\n3,4,0\n5,2,0\n");
        assert!(
            (m - 4.0).abs() < 1e-9 && (xa[1] - 1.0).abs() < 1e-12,
            "{m} {xa:?}"
        );
        // Forced: Vertical above the points, Horizontal beside them.
        typed(&mut a, "Dim\nVertical\n");
        assert_eq!(
            last(&a),
            "First dimension point ( Horizontal  Vertical=Yes ):"
        );
        let (m, _) = made(&mut a, "0,0,0\n3,4,0\n1,6,0\n");
        assert!((m - 4.0).abs() < 1e-9, "{m}");
        let (m, _) = made(&mut a, "Dim\n0,0,0\nHorizontal\n3,4,0\n5,2,0\n");
        assert!((m - 3.0).abs() < 1e-9, "{m}");
        assert_eq!(undos(&a), n + 4);
    }

    #[test]
    fn dim_rotated() {
        let mut a = app();
        let n = undos(&a);
        typed(&mut a, "DimRotated\n");
        assert!(
            last(&a).starts_with("Rotation angle, or pick two points for the direction <0>"),
            "{}",
            last(&a)
        );
        typed(&mut a, "60\n0,0,0\n10,0,0\n5,5,0\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        let id = newest(&a);
        let i = info(&a, id);
        assert_eq!(i.kind, K::Dimension(DimensionKind::Linear));
        assert!((i.measurement - 5.0).abs() < 1e-9, "{}", i.measurement);
        let (c, s) = (60f64.to_radians().cos(), 60f64.to_radians().sin());
        let xa = i.plane.x_axis;
        assert!(
            (xa[0] - c).abs() < 1e-12 && (xa[1] - s).abs() < 1e-12,
            "{xa:?}"
        );
        // Saved and reopened: the same value and angle.
        let dir = std::env::temp_dir().join(format!("nw-drot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("d.3dm");
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        doc.save_3dm_copy(&path).unwrap();
        let back = narwhal_host_document::Document::open_3dm(&path).unwrap();
        let j = back.annotation_info(id).unwrap();
        assert!((j.measurement - 5.0).abs() < 1e-9, "{}", j.measurement);
        assert!((j.plane.x_axis[0] - c).abs() < 1e-9 && (j.plane.x_axis[1] - s).abs() < 1e-9);
        std::fs::remove_dir_all(&dir).ok();
        // The direction picked as two points: 45 degrees; (0,0)-(4,0) measures 4 cos 45.
        typed(&mut a, "DimRotated\n0,0,0\n1,1,0\n");
        assert_eq!(last(&a), "First dimension point:");
        typed(&mut a, "0,0,0\n4,0,0\n2,3,0\n");
        let i = info(&a, newest(&a));
        assert!(
            (i.measurement - 4.0 * 0.5f64.sqrt()).abs() < 1e-9,
            "{}",
            i.measurement
        );
        // (0,0)-(0,3) at 0 degrees has no extent along the direction.
        typed(&mut a, "DimRotated\n\n0,0,0\n0,3,0\n1,1,0\n");
        assert_eq!(undos(&a), n + 2);
        assert!(last(&a).starts_with("refused"), "{}", last(&a));
    }

    /// Reference help: DimOrdinate repeats from the same base point until Enter.
    #[test]
    fn dim_ordinate_repeats_until_enter() {
        let mut a = app();
        let n = undos(&a);
        typed(&mut a, "DimOrdinate\nBasePoint\n1,1,0\n8,4,0\n8,9,0\n");
        assert!(a.annotating.is_some(), "still placing dimensions");
        typed(&mut a, "5,6,0\n10,6,0\n");
        assert!(
            (info(&a, newest(&a)).measurement - 5.0).abs() < 1e-12,
            "second dimension from the same base"
        );
        typed(&mut a, "\n");
        assert!(a.annotating.is_none(), "Enter ends it");
        assert_eq!(undos(&a), n + 2);
    }

    /// DimOrdinate (#1429): the feature (8,4) from the CPlane origin reads 8 with the
    /// leader above (X) and 4 with it to the right (Y); a point on the negative side is
    /// still positive; XDatum forces X; BasePoint moves the datum. ONE Undo step each, and
    /// the ordinate kind survives save and reopen.
    #[test]
    fn dim_ordinate() {
        let mut a = app();
        let n = undos(&a);
        typed(&mut a, "DimOrdinate\n");
        assert!(
            last(&a).starts_with("Pick dimension point ( AnnotationStyle  XDatum"),
            "{}",
            last(&a)
        );
        typed(&mut a, "8,4,0\n");
        assert_eq!(last(&a), "Pick leader endpoint:");
        typed(&mut a, "8,9,0\n\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        let id = newest(&a);
        let i = info(&a, id);
        assert_eq!(i.kind, K::Dimension(DimensionKind::Ordinate));
        assert!((i.measurement - 8.0).abs() < 1e-12, "{}", i.measurement);
        typed(&mut a, "DimOrdinate\n8,4,0\n13,4,0\n\n");
        assert!((info(&a, newest(&a)).measurement - 4.0).abs() < 1e-12);
        typed(&mut a, "DimOrdinate\n-7,-3,0\n-7,-9,0\n\n");
        assert!(
            (info(&a, newest(&a)).measurement - 7.0).abs() < 1e-12,
            "positive"
        );
        // A 45 degree leader is an X ordinate (OURS tie); XDatum forces X sideways too.
        typed(&mut a, "DimOrdinate\n2,5,0\n4,7,0\n\n");
        assert!((info(&a, newest(&a)).measurement - 2.0).abs() < 1e-12);
        typed(&mut a, "DimOrdinate\nXDatum\n2,5,0\n9,5,0\n\n");
        let m = info(&a, newest(&a)).measurement;
        assert!((m - 2.0).abs() < 1e-12, "{m} {:?}", a.hud.cmd.transcript());
        typed(&mut a, "DimOrdinate\nBasePoint\n1,1,0\n8,4,0\n8,9,0\n\n");
        assert!(
            (info(&a, newest(&a)).measurement - 7.0).abs() < 1e-12,
            "from the base"
        );
        assert_eq!(undos(&a), n + 6);
        typed(&mut a, "DimOrdinate\nKinkOffset\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("KinkOffset is not implemented yet")));
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        let dir = std::env::temp_dir().join(format!("nw-dord-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("d.3dm");
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        doc.save_3dm_copy(&path).unwrap();
        let back = narwhal_host_document::Document::open_3dm(&path).unwrap();
        let j = back.annotation_info(id).unwrap();
        assert_eq!(j.kind, K::Dimension(DimensionKind::Ordinate));
        assert!((j.measurement - 8.0).abs() < 1e-12, "{}", j.measurement);
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// Hatch's options while it asks them (OURS defaults: Solid, scale 1, rotation 0,
/// CombineRegions=No -- one hatch per region).
/// A hatch region: its outer loop and its holes (indices into the chosen curves).
pub(super) type Region = (usize, Vec<usize>);

#[derive(Clone, Debug)]
pub(super) struct HatchAsk {
    pub ids: Vec<narwhal_host_document::Id>,
    pub pattern: narwhal_host_document::Id,
    pub pattern_name: String,
    pub scale: f64,
    /// Degrees.
    pub rotation: f64,
    pub combine: bool,
    /// AllRegions=Yes fills every region; No asks which regions to fill.
    pub all_regions: bool,
    /// AllRegions=No: the regions (outer loop, holes; indices into `ids`' curves) while
    /// the regions are being picked, with each loop's sampling for the containment test.
    pub regions: Option<(Vec<Region>, Vec<Vec<P3>>)>,
    /// The picked regions (indices into `regions`), in pick order.
    pub chosen: Vec<usize>,
    /// A bare Scale/Rotation asks its value next.
    pub pending: Option<&'static str>,
}

impl Default for HatchAsk {
    fn default() -> Self {
        HatchAsk {
            ids: Vec::new(),
            pattern: SOLID_PATTERN,
            pattern_name: "Solid".into(),
            scale: 1.0,
            rotation: 0.0,
            combine: false,
            all_regions: true,
            regions: None,
            chosen: Vec::new(),
            pending: None,
        }
    }
}

/// Focus mode's end prompt with the focal distance the end `e` gives (focus `f`,
/// direction point `d`); an end on the axis names none.
fn parab_focus_text(f: P3, d: P3, e: P3) -> String {
    match super::paraboloid::Shape::from_focus(f, d, e) {
        Ok(s) => format!("End of paraboloid, focus to vertex {}:", fmt_num(s.focal)),
        Err(_) => "End of paraboloid:".into(),
    }
}

fn fmt_num(v: f64) -> String {
    let s = format!("{v:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// `fmt_num` for the tests of sibling modules.
#[cfg(test)]
pub(super) fn fmt_num_for_tests(v: f64) -> String {
    fmt_num(v)
}
