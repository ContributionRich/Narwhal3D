// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtractConnectedMeshFaces (#1665), ExtractDuplicateMeshFaces (#1666) and
//! ExtractMeshFacesByArea / AspectRatio / DraftAngle / EdgeLength (#1667-#1670): which
//! faces is `narwhal_pure_core::mesh_extract`'s; they become a new mesh as ExtractMeshFaces
//! makes one (`take_mesh_faces`), ONE Undo step for every mesh.
//!
//! OURS: the defaults, the prompts, the option names' spelling and the messages. A value
//! is typed as `Name=value`; values are kept until the program closes.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_extract;

/// ExtractConnectedMeshFaces' options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct Connected {
    /// Degrees; 0 is the coplanar faces only.
    angle: f64,
    delete_input: bool,
    /// "Greater than" (MEASURED help: "Less than / Greater than ___ degrees").
    greater: bool,
    /// BorderOnly: polylines of the faces' outline; the mesh is not changed.
    pub(super) border: bool,
}

impl Default for Connected {
    fn default() -> Self {
        Self {
            angle: 0.0,
            delete_input: true,
            greater: false,
            border: false,
        }
    }
}

impl Connected {
    /// AngleTolerance, in degrees (0: coplanar only).
    pub(super) fn angle(&self) -> f64 {
        self.angle
    }

    pub(super) fn set_angle(&mut self, angle: f64) {
        self.angle = angle;
    }

    pub(super) fn options(&self) -> Vec<String> {
        vec![
            format!("AngleTolerance={}", py_format_g(self.angle)),
            format!(
                "Mode={}",
                if self.greater {
                    "GreaterThan"
                } else {
                    "LessThan"
                }
            ),
            "MeasureAngle".into(),
            format!("BorderOnly={}", if self.border { "Yes" } else { "No" }),
            // MakeCopy, the reference's "Extract a copy"; DeleteInput=No is still typed.
            format!("MakeCopy={}", if self.delete_input { "No" } else { "Yes" }),
        ]
    }

    pub(super) fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        const NAME: &str = "ExtractConnectedMeshFaces";
        if opt == "MakeCopy" {
            self.delete_input = !yes(value, !self.delete_input)
                .ok_or_else(|| format!("{NAME}: MakeCopy must be Yes or No"))?;
        } else if opt == "BorderOnly" {
            self.border = yes(value, self.border)
                .ok_or_else(|| format!("{NAME}: BorderOnly must be Yes or No"))?;
        } else if opt == "Mode" {
            self.greater = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                None => !self.greater,
                Some("lessthan" | "less") => false,
                Some("greaterthan" | "greater") => true,
                _ => return Err(format!("{NAME}: Mode must be LessThan or GreaterThan")),
            };
        } else if opt == "DeleteInput" {
            self.delete_input = yes(value, self.delete_input)
                .ok_or_else(|| format!("{NAME}: DeleteInput must be Yes or No"))?;
        } else {
            self.angle = number(NAME, opt, value, 0.0, 180.0)?;
        }
        Ok(())
    }
}

/// The values of the face commands, on the app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct Options {
    pub(super) connected: Connected,
    min_area: f64,
    max_area: f64,
    aspect: f64,
    /// `None`: toward the viewport camera (MEASURED help: "angle from the direction of the
    /// viewport camera").
    pull: Option<P3>,
    min_angle: f64,
    max_angle: f64,
    length: f64,
    longer: bool,
    /// MakeCopy ("Extract a copy"): the faces are copied, the meshes keep them.
    make_copy: bool,
    /// BorderOnly (MEASURED help): polylines of the faces' outline instead.
    border: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            connected: Connected::default(),
            min_area: 0.0,
            max_area: 1.0,
            aspect: 10.0,
            pull: None,
            min_angle: -5.0,
            max_angle: 5.0,
            length: 1.0,
            longer: false,
            make_copy: false,
            border: false,
        }
    }
}

/// ByArea's pick-a-face options (MEASURED help: "Select smallest face", "Select largest
/// face", "Select range from face").
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum FacePick {
    Smallest,
    Largest,
    Range,
}

/// A number from `low` to `high` given as `opt=value`.
fn number(
    name: &str,
    opt: &str,
    value: Option<String>,
    low: f64,
    high: f64,
) -> Result<f64, String> {
    let Some(v) = value else {
        return Err(format!("{name}: type {opt}=<number>"));
    };
    match v.parse::<f64>() {
        Ok(x) if x.is_finite() && (low..=high).contains(&x) => Ok(x),
        _ if high == f64::MAX => Err(format!("{name}: {opt} must be {low} or more")),
        _ => Err(format!("{name}: {opt} must be {low} to {high}")),
    }
}

/// A running face filter.
pub(super) struct Session {
    o: Options,
    /// DraftAngle: the objects picked, while it asks for the pull direction.
    pub(super) ids: Vec<hd::Id>,
    /// ByArea: a face is being picked for a value.
    pub(super) picking: Option<FacePick>,
}

impl Session {
    pub(super) fn new(o: Options) -> Self {
        Self {
            o,
            ids: Vec::new(),
            picking: None,
        }
    }

    pub(super) fn options(&self, kind: Kind) -> Vec<String> {
        if self.picking.is_some() {
            return Vec::new();
        }
        let o = &self.o;
        let g = py_format_g;
        let select = kind != kind.face_filter_base();
        let mut v = match kind.face_filter_base() {
            Kind::ExtractMeshFacesByArea => vec![
                format!("MinimumArea={}", g(o.min_area)),
                format!("MaximumArea={}", g(o.max_area)),
                "SelectSmallestFace".into(),
                "SelectLargestFace".into(),
                "RangeFromFace".into(),
            ],
            Kind::ExtractMeshFacesByAspectRatio => vec![format!("AspectRatio={}", g(o.aspect))],
            Kind::ExtractMeshFacesByDraftAngle => {
                let mut v = vec![
                    format!("MinAngle={}", g(o.min_angle)),
                    format!("MaxAngle={}", g(o.max_angle)),
                ];
                if o.pull.is_some() {
                    v.push("ViewDirection".into());
                }
                v
            }
            Kind::ExtractMeshFacesByEdgeLength => vec![
                format!("EdgeLength={}", g(o.length)),
                format!("Mode={}", if o.longer { "Longer" } else { "Shorter" }),
            ],
            _ => Vec::new(),
        };
        // SelMeshFacesBy*: only the values; nothing is extracted.
        if select {
            return v;
        }
        if kind != Kind::ExtractDuplicateMeshFaces {
            v.push(format!(
                "BorderOnly={}",
                if o.border { "Yes" } else { "No" }
            ));
        }
        v.push(format!(
            "MakeCopy={}",
            if o.make_copy { "Yes" } else { "No" }
        ));
        v
    }

    pub(super) fn prompt(&self, kind: Kind, points: usize) -> &'static str {
        match (kind, self.picking) {
            (_, Some(FacePick::Smallest)) => return "Select the smallest face:",
            (_, Some(FacePick::Largest)) => return "Select the largest face:",
            (_, Some(FacePick::Range)) => return "Select a face for the area range:",
            _ => {}
        }
        let select = kind != kind.face_filter_base();
        match kind.face_filter_base() {
            Kind::ExtractDuplicateMeshFaces => "Select meshes to extract duplicate faces from:",
            Kind::ExtractMeshFacesByDraftAngle if !self.ids.is_empty() => {
                match (points, self.o.pull) {
                    (0, None) => "Start of pull direction. Press Enter for the view direction:",
                    (0, Some(_)) => "Start of pull direction. Press Enter for the last one:",
                    _ => "End of pull direction:",
                }
            }
            // DERIVED (help step "Select a mesh object"), OURS wording.
            _ if select => "Select meshes to select faces of:",
            _ => "Select meshes to extract faces from:",
        }
    }

    fn set(&mut self, name: &str, opt: &str, value: Option<String>) -> Result<(), String> {
        let o = &mut self.o;
        match opt {
            "MinimumArea" => o.min_area = number(name, opt, value, 0.0, f64::MAX)?,
            "MaximumArea" => o.max_area = number(name, opt, value, 0.0, f64::MAX)?,
            "AspectRatio" => o.aspect = number(name, opt, value, 1.0, f64::MAX)?,
            "MinAngle" => o.min_angle = number(name, opt, value, -90.0, 90.0)?,
            "MaxAngle" => o.max_angle = number(name, opt, value, -90.0, 90.0)?,
            "ViewDirection" => o.pull = None,
            "BorderOnly" => {
                o.border = yes(value, o.border)
                    .ok_or_else(|| format!("{name}: BorderOnly must be Yes or No"))?;
            }
            "SelectSmallestFace" => self.picking = Some(FacePick::Smallest),
            "SelectLargestFace" => self.picking = Some(FacePick::Largest),
            "RangeFromFace" => self.picking = Some(FacePick::Range),
            "EdgeLength" => o.length = number(name, opt, value, 0.0, f64::MAX)?,
            "MakeCopy" => {
                o.make_copy = yes(value, o.make_copy)
                    .ok_or_else(|| format!("{name}: MakeCopy must be Yes or No"))?;
            }
            _ => {
                o.longer = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    None => !o.longer,
                    Some("shorter") => false,
                    Some("longer") => true,
                    _ => return Err(format!("{name}: Mode must be Shorter or Longer")),
                }
            }
        }
        Ok(())
    }
}

impl App {
    pub(super) fn mesh_filter_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let name = r.kind.name();
        if let Err(e) = r.mx.set(name, opt, value) {
            return self.curve_tool_say(e, false);
        }
        // Kept for the next run; Connected's are its own command's.
        let connected = self.mesh_extract.connected;
        self.mesh_extract = Options {
            connected,
            ..r.mx.o
        };
        self.ask_curve_tool();
        quiet()
    }

    /// ByArea `SelectSmallestFace` / `SelectLargestFace` / `RangeFromFace`: the face under the
    /// cursor sets MinimumArea, MaximumArea, or both to its area -10% and +10% (MEASURED help:
    /// "A range of ±10% of the area of the selected face is used").
    pub(super) fn mesh_filter_face_click(&mut self, x: f64, y: f64) -> Changed {
        let name = self.crv_tool.as_ref().expect("running").kind.name();
        let area = self.mesh_face_at(x, y).and_then(|(id, k)| {
            let (_, v, f) = self.pickable_meshes().into_iter().find(|m| m.0 == id)?;
            Some(mesh_extract::face_area(&v, &f[k]))
        });
        let Some(area) = area else {
            let said = format!("{name}: there is no mesh face under the cursor");
            return self.curve_tool_say(said, false);
        };
        let r = self.crv_tool.as_mut().expect("running");
        let o = &mut r.mx.o;
        let g = py_format_g;
        let said = match r.mx.picking.take() {
            Some(FacePick::Smallest) => {
                o.min_area = area;
                format!("{name}: MinimumArea={}", g(area))
            }
            Some(FacePick::Largest) => {
                o.max_area = area;
                format!("{name}: MaximumArea={}", g(area))
            }
            _ => {
                (o.min_area, o.max_area) = (area * 0.9, area * 1.1);
                format!(
                    "{name}: MinimumArea={}  MaximumArea={}",
                    g(o.min_area),
                    g(o.max_area)
                )
            }
        };
        let connected = self.mesh_extract.connected;
        self.mesh_extract = Options {
            connected,
            ..r.mx.o
        };
        self.curve_tool_say(said, false)
    }

    /// The meshes are picked: DraftAngle asks for the direction, the others run.
    pub(super) fn mesh_filter_objects(&mut self, ids: Vec<hd::Id>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let draft = r.kind.face_filter_base() == Kind::ExtractMeshFacesByDraftAngle;
        r.mx.ids = ids;
        if draft && self.pickable_meshes().iter().any(|m| self.mx_picked(m.0)) {
            self.ask_curve_tool();
            return quiet();
        }
        self.extract_filtered_faces()
    }

    fn mx_picked(&self, id: hd::Id) -> bool {
        self.crv_tool
            .as_ref()
            .is_some_and(|r| r.mx.ids.contains(&id))
    }

    /// DraftAngle: the pull direction from two points.
    pub(super) fn draft_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let name = r.kind.name();
        let Some(&a) = r.points.first() else {
            r.points.push(q);
            self.ask_curve_tool();
            return quiet();
        };
        let d = [q[0] - a[0], q[1] - a[1], q[2] - a[2]];
        if d == [0.0; 3] {
            return self.curve_tool_say(format!("{name}: the direction has no length"), false);
        }
        r.mx.o.pull = Some(d);
        self.mesh_extract.pull = Some(d);
        self.extract_filtered_faces()
    }

    pub(super) fn extract_filtered_faces(&mut self) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (kind, o, ids) = (r.kind, r.mx.o, r.mx.ids.clone());
        let name = kind.name();
        let tolerance = self.model_tolerance();
        // Toward the camera: a face looking at it is 90, one seen edge-on 0.
        let f = self.scene.camera().forward();
        let pull = o.pull.unwrap_or([-f[0], -f[1], -f[2]]);
        let meshes: Vec<_> = self
            .pickable_meshes()
            .into_iter()
            .filter(|(id, _, _)| ids.contains(id))
            .collect();
        let others = ids.len() - meshes.len();
        let mut notes = Vec::new();
        if others > 0 {
            notes.push(format!(
                "{name}: {others} object{} that {} not a mesh ignored",
                if others == 1 { "" } else { "s" },
                if others == 1 { "is" } else { "are" }
            ));
        }
        if meshes.is_empty() {
            notes.insert(0, format!("{name}: no mesh objects"));
            return self.curve_tool_end(notes.join("\n"), false);
        }
        let picked: Vec<(hd::Id, Vec<usize>)> = meshes
            .iter()
            .map(|(id, v, f)| {
                let take = match kind.face_filter_base() {
                    Kind::ExtractDuplicateMeshFaces => mesh_extract::duplicates(v, f, tolerance),
                    Kind::ExtractMeshFacesByArea => {
                        mesh_extract::by_area(v, f, o.min_area, o.max_area)
                    }
                    Kind::ExtractMeshFacesByAspectRatio => {
                        mesh_extract::by_aspect_ratio(v, f, o.aspect)
                    }
                    Kind::ExtractMeshFacesByDraftAngle => {
                        mesh_extract::by_draft_angle(v, f, pull, o.min_angle, o.max_angle)
                    }
                    _ => mesh_extract::by_edge_length(v, f, o.length, o.longer),
                };
                (*id, take)
            })
            .filter(|(_, take)| !take.is_empty())
            .collect();
        if picked.is_empty() {
            let none = if kind == Kind::ExtractDuplicateMeshFaces {
                "no duplicate faces"
            } else {
                "no faces match"
            };
            notes.insert(0, format!("{name}: {none}"));
            return self.curve_tool_end(notes.join("\n"), false);
        }
        if kind != kind.face_filter_base() {
            return self.select_filtered_faces(name, &picked, notes);
        }
        if o.border {
            return self.border_of_faces(name, &picked, false);
        }
        self.take_mesh_faces(name, &picked, o.make_copy, notes)
    }

    /// ExtractConnectedMeshFaces: the face clicked and all it connects to.
    pub(super) fn extract_connected_faces(&mut self, id: hd::Id, face: usize) -> Changed {
        let o = self.mesh_session().connected;
        let Some((_, v, f)) = self.pickable_meshes().into_iter().find(|m| m.0 == id) else {
            return quiet();
        };
        let take = mesh_extract::connected_by(&v, &f, face, o.angle, o.greater);
        if o.border {
            return self.border_of_faces("ExtractConnectedMeshFaces", &[(id, take)], false);
        }
        self.take_mesh_faces(
            "ExtractConnectedMeshFaces",
            &[(id, take)],
            !o.delete_input,
            Vec::new(),
        )
    }
}

#[cfg(test)]
#[path = "mesh_extract_tests.rs"]
mod tests;
