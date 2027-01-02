//! The editable Properties panel: what it shows for the selection, and its edits.
//!
//! Name and Layer ask on the command line (SetObjectName / ChangeLayer). Colour,
//! linetype, material, print colour and print width open a picker; choosing a row edits
//! every selected object as ONE Undo step. Sources: 0 layer, 1 object, 2 material (colour)
//! or display colour (print colour), 3 parent. OURS: the print-width list (the reference
//! application offers a longer list of widths).
use super::{App, Changed};
use narwhal_host_chrome::{PropField, SelectedObject};
use narwhal_host_document as hd;
use narwhal_ui_core::layer_popup::PALETTE;

/// One picker row's edit.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Choice {
    Color(u8, [u8; 3]),
    Linetype(u8, hd::Id),
    Material(u8, hd::Id),
    PrintColor(u8, [u8; 3]),
    PrintWidth(u8, f64),
    /// A clipping plane's Objects Clipped (lists enabled, exclusion).
    ClipMode(bool, bool),
    /// Its Objects row: pick objects to add, or clear the list.
    ClipAddObjects,
    ClipClearObjects,
    /// Its Layers row: add or remove a layer (its index), or clear the list.
    ClipLayer(i32),
    ClipClearLayers,
    /// Its Views Clipped row: toggle pane `k`, or Reset Views.
    ClipView(usize),
    ClipResetViews,
    /// Its Label row: ON::SectionLabelStyle (0 None, 1 Dot, 2 Text).
    ClipLabel(u8),
    /// Its Section Style row: 0 By Layer, 1 None, 2 Viewport, 3 this solid colour, 4 a
    /// hatch pattern (refused: not implemented).
    ClipSection(u8, [u8; 3]),
}

/// What the display worker already knows of a selected solid (no UI-thread OCCT).
#[derive(Clone, Copy)]
pub(super) enum Known<'a> {
    /// Its exact facts, made from the shape [`hd::Document::exact_shape_of`] reads.
    #[cfg_attr(not(feature = "exact"), allow(dead_code))]
    Facts(&'a crate::exact::Facts),
    /// A live session whose worker has not measured it yet: the rows wait for it.
    Pending,
    /// Nothing kept: measured here, as before.
    Unknown,
}

const WIDTHS: [f64; 9] = [0.13, 0.18, 0.25, 0.35, 0.5, 0.7, 1.0, 1.4, 2.0];

fn source_label(source: u8, own: &str) -> String {
    match source {
        0 => "By Layer".into(),
        3 => "By Parent".into(),
        _ => own.to_string(),
    }
}

/// Today's source words (ui._enum_name): 0 layer, 1 custom, 2 `two`, 3 parent.
fn source_word(source: u8, two: &str) -> String {
    match source {
        0 => "layer".into(),
        1 => "custom".into(),
        2 if !two.is_empty() => two.into(),
        3 => "parent".into(),
        _ => String::new(),
    }
}

/// Today's kernel.describe for the object's representation tag.
fn describe(o: &hd::Object) -> &'static str {
    match o.geometry.user_string(hd::REPRESENTATION_KEY) {
        Some("analytic") => "analytic (exportable as surfaces)",
        Some("mesh-derived") => "mesh-derived (faceted; curved faces are approximated)",
        Some(hd::ANALYTIC_MASTER) if o.master.is_none() => {
            "BROKEN: claims an analytic master, but none is registered"
        }
        Some(hd::ANALYTIC_MASTER) => {
            if o.geometry.user_string(hd::DOCUMENT_FORM_KEY) == Some("triangulated") {
                "analytic, but FACETED in the file (no openNURBS brep writer: a saved \
                 .3dm holds triangles; STEP export is still exact)"
            } else {
                "analytic (exportable as surfaces; drawn via a display mesh)"
            }
        }
        // An opened brep adopted as an exact master (open_parity): today's
        // kernel.register_master tags it in memory; native leaves the file's bytes alone.
        None if o.master.is_some() => "analytic (exportable as surfaces; drawn via a display mesh)",
        _ => "representation unknown",
    }
}

/// MEASURED (help: commands/clippingplane, Objects Clipped): the three choices' names.
pub(super) fn objects_clipped_word(
    p: &narwhal_host_document::display::Participation,
) -> &'static str {
    match (p.enabled, p.exclusion) {
        (false, _) => "All",
        (true, false) => "Include Selected",
        (true, true) => "Exclude Selected",
    }
}

/// A pane's name, host viewport id and the opened file's id for it.
type PaneIds = (String, [u8; 16], Option<[u8; 16]>);

/// A clipping plane's Views Clipped row: the panes it clips (MEASURED help: "Lists all
/// the viewports in the model. The checkboxes toggle the clipping state"; OURS: one row
/// whose picker toggles each pane, so the panel keeps its height).
fn clip_views_row(c: &hd::display::ClippingPlane, views: &[PaneIds]) -> (String, String) {
    let on: Vec<&str> = views
        .iter()
        .filter(|(_, mine, file)| {
            c.viewports
                .iter()
                .any(|v| v.0 == *mine || Some(v.0) == *file)
        })
        .map(|(n, _, _)| n.as_str())
        .collect();
    let v = if on.is_empty() {
        "none".to_string()
    } else {
        on.join(", ")
    };
    ("Views Clipped".into(), v)
}

/// A clipping plane's Section Style row text. MEASURED (help: commands/clippingplane): By
/// Layer or Custom; OURS: Custom shows its fill (None, Viewport or the colour), and a hatch
/// pattern from a file says it is not drawn.
fn section_text(a: Option<&hd::Attributes>) -> String {
    let Some(a) = a.filter(|a| a.section_source == crate::special::SECTION_FROM_OBJECT) else {
        return "By Layer".into();
    };
    // Custom with no style of its own is the default style (special::section_style_for).
    let s = &a.section_style.clone().unwrap_or_default();
    let fill = match (s.fill, s.fill_color) {
        (crate::special::FILL_NONE, _) => "None".to_string(),
        (crate::special::FILL_SOLID, Some(c)) => format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]),
        _ => "Viewport".to_string(),
    };
    if s.hatch {
        format!("{fill} (hatch pattern not drawn)")
    } else {
        fill
    }
}

#[cfg(test)]
pub(super) fn special_rows_for_test(d: &hd::Document, id: hd::Id) -> Vec<(String, String)> {
    special_rows(d, id, &d.what(id).unwrap()).unwrap_or_default()
}

/// A clipping plane's or a light's rows (what it is, whether it is on, where it is).
fn special_rows(d: &hd::Document, id: hd::Id, w: &hd::WhatReport) -> Option<Vec<(String, String)>> {
    let yes = |b: bool| if b { "yes" } else { "no" }.to_string();
    let p3 = |p: [f64; 3]| {
        p.map(|c| narwhal_command_core::text::format_num((c * 1e6).round() / 1e6))
            .join(",")
    };
    let mut rows = vec![("Type".to_string(), w.type_name.to_string())];
    if let Some(c) = d.clipping_plane(id) {
        rows.push(("Enabled".into(), yes(c.enabled)));
        // help: commands/clippingplane, Clipping Plane properties.
        rows.push(("Custom Depth".into(), yes(c.depth_enabled)));
        if c.depth_enabled {
            rows.push((
                "Depth".into(),
                narwhal_command_core::text::format_num(c.depth),
            ));
        }
        rows.push(("Flip Direction".into(), "click to flip".into()));
        // help: Objects Clipped (All / Include Selected / Exclude Selected, Objects (n),
        // Layers (n)) as ONE row whose picker holds the choices and the lists' buttons
        // (OURS: the panel keeps its height); Views Clipped follows (`clip_views_row`).
        // The editable rows come before the plane's placement.
        let p = &c.participation;
        rows.push((
            "Objects Clipped".into(),
            format!(
                "{}, objects ({}), layers ({})",
                objects_clipped_word(p),
                p.objects.len(),
                p.layers.len()
            ),
        ));
        // MEASURED (help: Label): None / Dot / Text; a picker row (OURS).
        let label = d.object(id).map_or(0, |o| o.attributes.clip_label);
        rows.push((
            "Label".into(),
            match label {
                crate::special::LABEL_DOT => "Dot",
                crate::special::LABEL_TEXT => "Text",
                _ => "None",
            }
            .into(),
        ));
        rows.push((
            "Section Style".into(),
            section_text(d.object(id).map(|o| &o.attributes)),
        ));
        rows.push(("Origin".into(), p3(c.plane[0])));
        rows.push(("Normal".into(), p3(c.plane[3])));
        let [x0, x1, y0, y1] = c.extents;
        rows.push((
            "Size".into(),
            format!(
                "{} x {}",
                narwhal_command_core::text::format_num(x1 - x0),
                narwhal_command_core::text::format_num(y1 - y0)
            ),
        ));
        return Some(rows);
    }
    let l = d.light(id)?;
    rows.push(("On".into(), yes(l.on)));
    rows.push(("Location".into(), p3(l.location)));
    // A linear light shines all around (`cliplight`).
    if l.style != hd::display::LIGHT_LINEAR {
        rows.push(("Direction".into(), p3(l.direction)));
    }
    let side = |v: [f64; 3]| {
        narwhal_command_core::text::format_num(v.iter().map(|c| c * c).sum::<f64>().sqrt())
    };
    if matches!(
        l.style,
        hd::display::LIGHT_LINEAR | hd::display::LIGHT_RECTANGULAR
    ) {
        rows.push(("Length".into(), side(l.length)));
    }
    if l.style == hd::display::LIGHT_RECTANGULAR {
        rows.push(("Width".into(), side(l.width)));
    }
    if l.style == hd::display::LIGHT_SPOT {
        rows.push((
            "Spot angle".into(),
            narwhal_command_core::text::format_num(l.spot_angle.to_degrees()),
        ));
    }
    rows.push((
        "Intensity".into(),
        narwhal_command_core::text::format_num(l.intensity),
    ));
    Some(rows)
}

/// Today's bridge.object_details(measure=False) rows for one object, from the exact
/// kernel (the master, else the recipe's or the brep's exact shape; never the display
/// mesh). Curves and points: not implemented yet beyond the What facts.
fn geometry_rows(
    d: &hd::Document,
    id: hd::Id,
    o: &hd::Object,
    w: &hd::WhatReport,
    known: Known,
) -> Vec<(String, String)> {
    let f = &w.facts;
    let yes = |b: bool| if b { "yes" } else { "no" }.to_string();
    let words = |closed: bool| if closed { "Closed" } else { "Open" };
    // rhino3dm's Python class name: openNURBS minus "ON_" (ON_InstanceRef ->
    // InstanceReference).
    let class = match f.class.as_str() {
        "ON_InstanceRef" => "InstanceReference".to_string(),
        c => c.strip_prefix("ON_").unwrap_or(c).to_string(),
    };
    if let Some(rows) = special_rows(d, id, w) {
        return rows;
    }
    match f.kind {
        1 => {
            let Some(c) = &f.curve else {
                return vec![("Type".into(), "curve".into())];
            };
            let closed = f.closed[0];
            let desc = match f.class.as_str() {
                "ON_LineCurve" => "Line".to_string(),
                "ON_ArcCurve" => if c.circle { "Circle" } else { "Arc" }.to_string(),
                "ON_PolylineCurve" => {
                    format!(
                        "{} polyline with {} points.",
                        words(closed),
                        c.polyline_points
                    )
                }
                "ON_PolyCurve" => {
                    format!(
                        "{} polycurve with {} curve segments.",
                        words(closed),
                        c.segments
                    )
                }
                _ if c.circle => "NURBS circle".into(),
                _ if c.arc => "NURBS arc".into(),
                _ if f.periodic[0] => "Periodic NURBS curve".into(),
                _ => format!("{} NURBS curve", words(closed)),
            };
            let shape = if c.circle {
                "circle"
            } else if c.arc {
                "arc"
            } else if c.ellipse {
                "ellipse"
            } else if c.linear {
                "line"
            } else if c.polyline {
                "polyline"
            } else {
                "free-form"
            };
            let mut rows = vec![
                ("Type".into(), "curve".into()),
                ("Description".into(), desc),
                ("Shape".into(), shape.into()),
            ];
            if f.degree[0] >= 0 {
                rows.push(("Degree".into(), f.degree[0].to_string()));
                rows.push((
                    "Control points".into(),
                    format!(
                        "{}, count={}",
                        if c.rational {
                            "rational"
                        } else {
                            "non-rational"
                        },
                        f.control_points[0]
                    ),
                ));
            }
            if (c.circle || c.arc) && c.radius >= 0.0 {
                rows.push(("Center".into(), pt3(c.center)));
                rows.push(("Radius".into(), num(c.radius)));
            }
            rows.push(("Closed".into(), yes(closed)));
            rows
        }
        5 => vec![
            ("Type".into(), "mesh".into()),
            (
                "Description".into(),
                format!(
                    "{} polygon mesh: {} vertices, {} faces",
                    words(f.closed[0]),
                    f.vertices,
                    f.faces
                ),
            ),
            ("Closed".into(), yes(f.closed[0])),
        ],
        2..=4 => {
            let mut rows = solid_rows(d, id, o, f.kind == 4, known);
            if let Some(e) = &f.extrusion {
                let caps = match (e.capped_top, e.capped_bottom) {
                    (true, true) => "start and end capped",
                    (false, true) => "start capped",
                    (true, false) => "end capped",
                    _ => "not capped",
                };
                let mut ex = vec![("End caps".to_string(), caps.to_string())];
                if e.profiles >= 1 {
                    let pc = e
                        .profile_class
                        .strip_prefix("ON_")
                        .unwrap_or(&e.profile_class);
                    let desc = if pc == "PolyCurve" {
                        format!(
                            "{} polycurve with {} curve segments.",
                            words(e.profile_closed),
                            e.profile_segments
                        )
                    } else {
                        format!("{} {pc}", words(e.profile_closed))
                    };
                    ex.push(("Outer profile".into(), desc));
                }
                if e.profiles > 1 {
                    ex.push(("Inner profiles".into(), (e.profiles - 1).to_string()));
                }
                let p = e.path;
                ex.push((
                    "Path".into(),
                    format!("{} to {}", pt3([p[0], p[1], p[2]]), pt3([p[3], p[4], p[5]])),
                ));
                // today: after Type and Description, before Faces
                let at = rows
                    .iter()
                    .position(|(k, _)| k == "Faces")
                    .unwrap_or(rows.len());
                rows.splice(at..at, ex);
            }
            rows
        }
        6 => vec![
            ("Type".into(), "point".into()),
            (
                "Description".into(),
                format!(
                    "Point at {}.",
                    pt3([f.extents[0], f.extents[1], f.extents[2]])
                ),
            ),
        ],
        _ => vec![
            ("Type".into(), class),
            (
                "Description".into(),
                "details for this object type are not implemented yet".into(),
            ),
        ],
    }
}

/// bridge._num: 12 significant digits, -0 as 0 (Python `f"{v + 0.0:.12g}"`).
fn num(v: f64) -> String {
    narwhal_ui_core::statusbar::format_g(v + 0.0, 12)
}

/// bridge._pt3: "(x, y, z)".
fn pt3(p: [f64; 3]) -> String {
    format!("({}, {}, {})", num(p[0]), num(p[1]), num(p[2]))
}

#[cfg(feature = "exact")]
fn solid_rows(
    d: &hd::Document,
    id: hd::Id,
    o: &hd::Object,
    extrusion: bool,
    known: Known,
) -> Vec<(String, String)> {
    let source = if o.master.is_some() {
        "analytic master (OCCT)"
    } else if o.geometry.recipe().is_some() {
        "rebuilt from its recipe (OCCT)"
    } else {
        "its own faces (no master, no recipe)"
    };
    if o.master.is_none()
        && o.geometry.user_string(hd::REPRESENTATION_KEY) == Some(hd::ANALYTIC_MASTER)
    {
        let unknown = "unknown -- the analytic master is missing; this is only its display mesh";
        return vec![
            ("Type".into(), "polysurface".into()),
            ("Description".into(), unknown.into()),
            ("Faces".into(), unknown.into()),
            ("Edges".into(), unknown.into()),
            ("Vertices".into(), unknown.into()),
            ("Representation".into(), describe(o).into()),
        ];
    }
    let measured = match known {
        // The worker inspected the very shape exact_shape_of returns: the master, or a
        // recipe that rebuilds it byte-identically (display_of).
        Known::Facts(f) if o.master.is_some() => f.topology.clone(),
        Known::Pending if o.master.is_some() => {
            return vec![("Details".into(), "measuring...".into())];
        }
        _ => d
            .exact_shape_of(id)
            .map_err(|e| e.message().to_string())
            .and_then(|b| super::effects_surfaces::inspect_brep(&b)),
    };
    let i = match measured {
        Ok(i) => i,
        Err(e) => return vec![("Details".into(), format!("unavailable: {e}"))],
    };
    let (faces, closed) = (i.face_count, i.airtight != 0);
    let kind = if extrusion {
        "extrusion"
    } else if faces == 1 {
        "surface"
    } else {
        "polysurface"
    };
    let desc = if faces == 1 {
        if closed { "closed surface" } else { "surface" }.to_string()
    } else {
        let phrase = if closed {
            "closed solid polysurface"
        } else {
            "open polysurface"
        };
        format!("{phrase} with {faces} surfaces.")
    };
    const NAMES: [&str; 11] = [
        "PLANE",
        "CYLINDER",
        "CONE",
        "SPHERE",
        "TORUS",
        "BEZIER",
        "BSPLINE",
        "REVOLUTION",
        "EXTRUSION",
        "OFFSET",
        "OTHER",
    ];
    let mut types: Vec<(&str, u64)> = NAMES
        .iter()
        .zip(i.kinds)
        .filter(|(_, n)| *n > 0)
        .map(|(k, n)| (*k, n))
        .collect();
    types.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let types = types
        .iter()
        .map(|(k, n)| format!("{k} {n}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut rows = vec![
        ("Type".into(), kind.into()),
        ("Description".into(), desc),
        ("Faces".into(), faces.to_string()),
        ("Edges".into(), i.edge_count.to_string()),
        ("Vertices".into(), i.vertex_count.to_string()),
    ];
    // today classifies face types only on an OCCT shape (master or recipe), not on a
    // brep described from its own faces.
    if o.master.is_some() || o.geometry.recipe().is_some() {
        rows.push(("Face types".into(), types));
    }
    rows.push(("Airtight".into(), if closed { "yes" } else { "no" }.into()));
    rows.push(("Representation".into(), describe(o).into()));
    rows.push(("Source".into(), source.into()));
    rows
}

#[cfg(not(feature = "exact"))]
fn solid_rows(
    _: &hd::Document,
    _: hd::Id,
    o: &hd::Object,
    _: bool,
    _: Known,
) -> Vec<(String, String)> {
    vec![
        ("Type".into(), "polysurface".into()),
        (
            "Description".into(),
            "not implemented yet: this build has no exact kernel".into(),
        ),
        ("Representation".into(), describe(o).into()),
    ]
}

fn width_label(w: f64) -> String {
    if w == 0.0 {
        "Default".into()
    } else if w < 0.0 {
        "No Print".into()
    } else {
        format!("{w} mm")
    }
}

fn rgb(c: hd::Color) -> [u8; 3] {
    [c[0], c[1], c[2]]
}

impl App {
    /// The Properties panel's rows for the current selection.
    pub(super) fn sync_properties(&mut self) {
        let ids = self.selected_ids();
        // Details measured for another selection or an older document are stale.
        let key = (
            ids.clone(),
            self.history
                .authority
                .as_ref()
                .map_or(0, |a| a.doc.undo_count()),
        );
        if self.details_key.as_ref() != Some(&key) {
            self.details_key = None;
            self.hud.chrome_state.properties_details.clear();
        }
        let Some(a) = self.history.authority.as_ref() else {
            self.hud.chrome_state.selection.clear();
            self.selection_rows_key = None;
            return;
        };
        let d = &a.doc;
        // Every applied change bumps the revision, so unchanged ids at an unchanged
        // revision describe exactly the rows already built.
        let rows_key = (ids.clone(), d.revision());
        if self.selection_rows_key.as_ref() == Some(&rows_key) {
            return;
        }
        self.selection_rows_key = Some(rows_key);
        // The selected exact solids' sources, for the facts the display worker keeps.
        let wanted: std::collections::HashSet<[u8; 16]> = ids.iter().map(|i| i.0).collect();
        let sources: std::collections::HashMap<[u8; 16], &crate::exact::Source> = self
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| wanted.contains(&o.id))
            .filter_map(|o| match &o.geometry {
                crate::document::Geometry::Solid(s) => Some((o.id, s)),
                _ => None,
            })
            .collect();
        let views: Vec<PaneIds> = self
            .scene
            .views
            .iter()
            .enumerate()
            .map(|(k, v)| {
                (
                    v.name.clone(),
                    crate::special::view_id(k),
                    self.scene.doc.view_ids.get(k).copied(),
                )
            })
            .collect();
        let exact = &self.scene.exact;
        let background = self.scene.exact_in_background();
        let known = |id: hd::Id| match sources.get(&id.0) {
            Some(s) => match exact.facts(&id.0, s) {
                Some(f) => Known::Facts(f),
                None if background => Known::Pending,
                None => Known::Unknown,
            },
            None => Known::Unknown,
        };
        self.hud.chrome_state.document_info = format!(
            "Document: {} objects, units {}",
            d.object_ids().len(),
            d.units().0
        );
        self.hud.chrome_state.selection = ids
            .iter()
            .filter_map(|id| {
                let o = d.object(*id)?;
                let at = &o.attributes;
                let named = |list: Vec<(hd::Id, String)>, id: hd::Id, none: &str| {
                    list.into_iter()
                        .find(|(i, _)| *i == id && id != hd::Id::NIL)
                        .map_or(none.to_string(), |(_, n)| n)
                };
                let materials = d
                    .materials()
                    .iter()
                    .map(|m| (m.id, m.name.clone()))
                    .collect();
                let layer = d.layer(at.layer);
                // Linetype: the object's own, or its layer's when the source is layer.
                let lt_id = at.linetype;
                let linetype = named(
                    d.linetypes()
                        .iter()
                        .map(|l| (l.id, l.name.clone()))
                        .collect(),
                    lt_id,
                    "Continuous",
                );
                let color = d.object_color(*id, None).map(rgb).unwrap_or_default();
                let report = d.what(*id).ok();
                let mut geometry = report
                    .as_ref()
                    .map(|w| geometry_rows(d, *id, o, w, known(*id)))
                    .unwrap_or_default();
                if let Some(c) = d.clipping_plane(*id) {
                    let at = geometry
                        .iter()
                        .position(|(k, _)| k == "Objects Clipped")
                        .map_or(geometry.len(), |k| k + 1);
                    geometry.insert(at, clip_views_row(&c, &views));
                }
                let type_name = geometry
                    .iter()
                    .find(|(k, _)| k == "Type")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                Some(SelectedObject {
                    name: at.name.clone(),
                    type_name,
                    layer: layer.map(|l| l.name.clone()).unwrap_or_default(),
                    display_color_source: source_word(at.color_source, "material"),
                    color,
                    linetype,
                    linetype_source: match source_word(at.linetype_source, "") {
                        w if w == "custom" => "specified".into(),
                        w => w,
                    },
                    // Python shows the float as read (str(float): "1.0", "2.5").
                    linetype_scale: format!("{:?}", at.linetype_scale),
                    print_color_source: source_word(at.print_color_source, "display"),
                    print_width_source: source_word(at.print_width_source, ""),
                    print_color: rgb(at.print_color),
                    print_width: format!("{:?}", at.print_width),
                    // openNURBS has no separate NoPlot flag: a print width below 0 is
                    // "do not print" (ON_3dmObjectAttributes::PlotWeight).
                    no_print: if at.print_width < 0.0 { "Yes" } else { "No" }.into(),
                    material: source_label(
                        at.material_source,
                        &named(materials, at.material, "Default"),
                    ),
                    geometry,
                })
            })
            .collect();
    }

    /// A Properties row was clicked: Name and Layer ask on the command line; the others
    /// open their picker at `pointer`.
    pub(super) fn edit_property(&mut self, field: PropField, pointer: Option<[f64; 2]>) -> Changed {
        let quiet = Changed {
            redraw: true,
            ..Default::default()
        };
        match field {
            PropField::Name => return self.property_command("SetObjectName").unwrap_or(quiet),
            PropField::Layer => return self.property_command("ChangeLayer").unwrap_or(quiet),
            PropField::LightOn => return self.toggle_selected_lights(),
            PropField::ClipFlip => return self.edit_selected_clips("Flip Direction"),
            PropField::ClipDepth => return self.edit_selected_clips("Custom Depth"),
            _ => {}
        }
        let Some(a) = self.history.authority.as_ref() else {
            return quiet;
        };
        let by = |c: fn(u8) -> Choice| {
            vec![
                ("By Layer".to_string(), None, c(0)),
                ("By Parent".to_string(), None, c(3)),
            ]
        };
        let palette = |c: fn([u8; 3]) -> Choice| {
            PALETTE.iter().map(move |p| {
                (
                    format!("#{:02X}{:02X}{:02X}", p[0], p[1], p[2]),
                    Some(*p),
                    c(*p),
                )
            })
        };
        let mut rows: Vec<(String, Option<[u8; 3]>, Choice)> = match field {
            PropField::Color => {
                let mut v = by(|s| Choice::Color(s, [0; 3]));
                v.push(("By Material".into(), None, Choice::Color(2, [0; 3])));
                v.extend(palette(|p| Choice::Color(1, p)));
                v
            }
            PropField::PrintColor => {
                let mut v = by(|s| Choice::PrintColor(s, [0; 3]));
                v.push(("By Display".into(), None, Choice::PrintColor(2, [0; 3])));
                v.extend(palette(|p| Choice::PrintColor(1, p)));
                v
            }
            PropField::Linetype => {
                let mut v = by(|s| Choice::Linetype(s, hd::Id::NIL));
                v.push(("Continuous".into(), None, Choice::Linetype(1, hd::Id::NIL)));
                v.extend(
                    a.doc
                        .linetypes()
                        .iter()
                        .map(|l| (l.name.clone(), None, Choice::Linetype(1, l.id))),
                );
                v
            }
            // MEASURED (help: commands/clippingplane, Objects Clipped): the choices and
            // the lists' add / clear buttons, as a picker (OURS: the existing one).
            PropField::ClipObjectsMode => {
                let clips = self.selected_clips();
                let listed: Vec<i32> = clips
                    .iter()
                    .flat_map(|(_, c)| c.participation.layers.clone())
                    .collect();
                let objects: usize = clips
                    .iter()
                    .map(|(_, c)| c.participation.objects.len())
                    .sum();
                let mut v = vec![
                    ("All".to_string(), None, Choice::ClipMode(false, false)),
                    (
                        "Include Selected".into(),
                        None,
                        Choice::ClipMode(true, false),
                    ),
                    (
                        "Exclude Selected".into(),
                        None,
                        Choice::ClipMode(true, true),
                    ),
                    ("Add objects".into(), None, Choice::ClipAddObjects),
                    (
                        format!("Clear objects ({objects})"),
                        None,
                        Choice::ClipClearObjects,
                    ),
                ];
                v.extend(a.doc.layers().iter().enumerate().map(|(k, l)| {
                    let k = k as i32;
                    let verb = if listed.contains(&k) {
                        "Remove layer"
                    } else {
                        "Add layer"
                    };
                    (format!("{verb} {}", l.name), None, Choice::ClipLayer(k))
                }));
                v.push((
                    format!("Clear layers ({})", listed.len()),
                    None,
                    Choice::ClipClearLayers,
                ));
                v
            }
            // MEASURED (help): "The checkboxes toggle the clipping state of the selected
            // clipping plane in the viewports"; Reset Views "Disables the current Clipping
            // Plane in all viewports". OURS: a checkbox is a "[x] " / "[ ] " row.
            PropField::ClipViews => {
                let clips = self.selected_clips();
                let mut v: Vec<_> = self
                    .scene
                    .views
                    .iter()
                    .enumerate()
                    .map(|(k, view)| {
                        let mine = hd::Id(crate::special::view_id(k));
                        let file = self.scene.doc.view_ids.get(k).copied().map(hd::Id);
                        let on = clips.iter().any(|(_, c)| {
                            c.viewports.iter().any(|v| *v == mine || Some(*v) == file)
                        });
                        let mark = if on { "[x]" } else { "[ ]" };
                        (format!("{mark} {}", view.name), None, Choice::ClipView(k))
                    })
                    .collect();
                v.push(("Reset Views".into(), None, Choice::ClipResetViews));
                v
            }
            // MEASURED (help: commands/clippingplane, Section Style; popup sectionstyle,
            // Pattern: a hatch, solid or None; Background Viewport). OURS: one picker.
            PropField::ClipSection => {
                let mut v = vec![
                    ("By Layer".to_string(), None, Choice::ClipSection(0, [0; 3])),
                    ("None".to_string(), None, Choice::ClipSection(1, [0; 3])),
                    ("Viewport".to_string(), None, Choice::ClipSection(2, [0; 3])),
                ];
                v.extend(palette(|p| Choice::ClipSection(3, p)));
                v.push((
                    "Hatch pattern...".into(),
                    None,
                    Choice::ClipSection(4, [0; 3]),
                ));
                v
            }
            PropField::ClipLabel => ["None", "Dot", "Text"]
                .iter()
                .enumerate()
                .map(|(k, w)| (w.to_string(), None, Choice::ClipLabel(k as u8)))
                .collect(),
            PropField::Material => {
                let mut v = by(|s| Choice::Material(s, hd::Id::NIL));
                v.push(("Default".into(), None, Choice::Material(1, hd::Id::NIL)));
                v.extend(a.doc.materials().iter().map(|m| {
                    (
                        m.name.clone(),
                        Some(rgb(m.diffuse)),
                        Choice::Material(1, m.id),
                    )
                }));
                v
            }
            _ => {
                let mut v = by(|s| Choice::PrintWidth(s, 0.0));
                for w in [0.0, -1.0].into_iter().chain(WIDTHS) {
                    v.push((width_label(w), None, Choice::PrintWidth(1, w)));
                }
                v
            }
        };
        let at = self.popup_at(pointer);
        self.hud.prop_popup = Some((at, rows.iter().map(|(l, s, _)| (l.clone(), *s)).collect()));
        self.prop_choices = rows.drain(..).map(|(_, _, c)| c).collect();
        quiet
    }

    /// A picker row was chosen: edit the selection, ONE Undo step.
    pub(super) fn pick_property(&mut self, k: usize) -> Changed {
        let choices = std::mem::take(&mut self.prop_choices);
        let Some(choice) = choices.get(k).cloned() else {
            return Changed {
                redraw: true,
                ..Default::default()
            };
        };
        match choice {
            Choice::ClipMode(on, ex) => return self.set_objects_clipped(on, ex),
            Choice::ClipAddObjects => return self.begin_clip_objects(),
            Choice::ClipClearObjects => return self.clear_clip_list(false),
            Choice::ClipLayer(k) => return self.toggle_clip_layer(k),
            Choice::ClipClearLayers => return self.clear_clip_list(true),
            Choice::ClipView(k) => return self.toggle_clip_view(k),
            Choice::ClipResetViews => return self.reset_clip_views(),
            _ => {}
        }
        let ids = self.selected_ids();
        let done = match self.history.authority.as_mut() {
            None => Err("no document".to_string()),
            Some(a) => match choice {
                Choice::Color(s, c) => a.set_object_color(&ids, s, [c[0], c[1], c[2], 255]),
                Choice::PrintColor(s, c) => {
                    a.set_object_print_color(&ids, s, [c[0], c[1], c[2], 255])
                }
                Choice::Linetype(s, l) => a.set_object_linetype(&ids, s, l),
                Choice::Material(s, m) => a.set_object_material(&ids, s, m),
                Choice::PrintWidth(s, w) => a.set_object_print_width(&ids, s, w),
                Choice::ClipLabel(l) => a.set_object_clip_label(&ids, l),
                Choice::ClipSection(4, _) => Err(
                    "a hatch pattern section fill is not implemented yet (solid colour, Viewport or None)"
                        .to_string(),
                ),
                Choice::ClipSection(0, _) => a.set_object_section_style(&ids, 0, None),
                Choice::ClipSection(k, c) => {
                    // Onto the plane's own style (its boundary settings kept).
                    let mut s = ids
                        .first()
                        .and_then(|id| a.doc.object(*id))
                        .and_then(|o| o.attributes.section_style.clone())
                        .unwrap_or_default();
                    s.hatch = false;
                    (s.fill, s.fill_color) = match k {
                        1 => (crate::special::FILL_NONE, s.fill_color),
                        2 => (crate::special::FILL_VIEWPORT, s.fill_color),
                        _ => (crate::special::FILL_SOLID, Some([c[0], c[1], c[2], 255])),
                    };
                    a.set_object_section_style(&ids, crate::special::SECTION_FROM_OBJECT, Some(s))
                }
                _ => unreachable!("clipping plane choices are handled above"),
            },
        }
        .map(|n| format!("Properties: changed {n} object(s)"))
        .map_err(|e| format!("Properties: {e}"));
        let mut c = self.keep_selection_after_edit(done);
        c.geometry = true;
        c
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::typed;
    use super::*;
    use crate::document::Document;
    use crate::render::Mode;
    use crate::Scene;
    use narwhal_host_chrome::{DockTab, Target};

    fn mono(t: &str, _: f64) -> f64 {
        t.chars().count() as f64 * 7.0
    }

    /// Each Properties row edits the selection: Name asks on the command line; colour,
    /// linetype and print width pick from a list; each edit is ONE Undo step and the
    /// panel shows the result.
    #[test]
    fn properties_rows_edit_the_selection() {
        let dir = std::env::temp_dir().join(format!("nw-host-props-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("p.3dm");
        hd::testing::write_fixture(&src).unwrap();
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        typed(&mut a, &format!("Open {}\n", src.display()));
        a.hud.chrome_state.dock_tab = DockTab::Properties;
        a.scene.selected = vec![0];
        a.sync();
        let row = |a: &mut App, f: PropField| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let q = a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(&Target::Property(f))
                .expect("row");
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        };
        let pick = |a: &mut App, k: usize| {
            let (at, _) = a.hud.prop_popup.clone().expect("picker open");
            let q = narwhal_ui_core::layer_popup::menu_row(at, k);
            a.click(q[0] + 5.0, q[1] + q[3] / 2.0);
        };
        let id = a.history.authority.as_ref().unwrap().doc.object_ids()[0];
        let attrs = |a: &App| {
            a.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(id)
                .unwrap()
                .attributes
                .clone()
        };
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        // Colour: the 5th row is the palette's second colour (By Layer, By Parent, By Material first).
        let n = undos(&a);
        row(&mut a, PropField::Color);
        pick(&mut a, 4);
        assert_eq!(
            (attrs(&a).color_source, rgb(attrs(&a).color)),
            (1, PALETTE[1])
        );
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.hud.chrome_state.selection[0].color, PALETTE[1]);
        assert_eq!(a.scene.selected, vec![0], "still selected");
        // Print width 0.35 mm: By Layer, By Parent, Default, No Print, then the widths.
        row(&mut a, PropField::PrintWidth);
        pick(&mut a, 4 + 3);
        assert_eq!(
            (attrs(&a).print_width_source, attrs(&a).print_width),
            (1, 0.35)
        );
        // today shows the stored float (str(PlotWeight))
        assert_eq!(a.hud.chrome_state.selection[0].print_width, "0.35");
        // Linetype By Parent; print colour By Display; material Default.
        row(&mut a, PropField::Linetype);
        pick(&mut a, 1);
        assert_eq!(attrs(&a).linetype_source, 3);
        assert_eq!(a.hud.chrome_state.selection[0].linetype_source, "parent");
        row(&mut a, PropField::PrintColor);
        pick(&mut a, 2);
        assert_eq!(attrs(&a).print_color_source, 2);
        assert_eq!(
            a.hud.chrome_state.selection[0].print_color_source,
            "display"
        );
        row(&mut a, PropField::Material);
        pick(&mut a, 2);
        assert_eq!(attrs(&a).material_source, 1);
        assert_eq!(undos(&a), n + 5);
        // A click outside the picker closes it unchanged.
        row(&mut a, PropField::Color);
        a.click(1.0, 1.0);
        assert!(a.hud.prop_popup.is_none());
        assert_eq!(undos(&a), n + 5);
        // Name asks on the command line.
        let old = attrs(&a).name;
        row(&mut a, PropField::Name);
        typed(&mut a, "Bolt\n");
        assert_eq!(attrs(&a).name, "Bolt");
        typed(&mut a, "Undo\n");
        assert_eq!(attrs(&a).name, old);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A selected light's On row is clickable: each click turns it off or on, ONE Undo
    /// step, and Rendered's lights follow; Undo puts it back.
    #[test]
    fn the_light_on_row_toggles_the_light() {
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        typed(&mut a, "PointLight\n1,2,3\n");
        typed(&mut a, "SelLight\n");
        a.hud.chrome_state.dock_tab = DockTab::Properties;
        a.sync();
        let on = |a: &App| {
            let d = &a.history.authority.as_ref().unwrap().doc;
            d.lights()[0].1.on
        };
        let undo = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let click_on = |a: &mut App| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let q = a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(&Target::Property(PropField::LightOn))
                .expect("the light's On row");
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        };
        assert_eq!(a.scene.selected.len(), 1, "SelLight selects it");
        assert!(on(&a));
        let u0 = undo(&a);
        click_on(&mut a);
        assert!(!on(&a), "{:?}", a.hud.cmd.transcript());
        assert_eq!(undo(&a), u0 + 1);
        assert!(a.scene.doc.lights.is_empty(), "Rendered no longer uses it");
        assert_eq!(a.scene.selected.len(), 1, "the light stays selected");
        click_on(&mut a);
        assert!(on(&a));
        assert_eq!(undo(&a), u0 + 2);
        assert_eq!(a.scene.doc.lights.len(), 1);
        typed(&mut a, "Undo\n");
        assert!(!on(&a));
    }

    /// A clipping plane's Flip Direction row swaps its clipped side and its Custom Depth
    /// row turns custom depth on and off, each one Undo step (help: commands/clippingplane,
    /// Clipping Plane properties).
    #[test]
    fn clipping_plane_rows_flip_and_toggle_custom_depth() {
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        typed(&mut a, "ClippingPlane\n-5,-5,0\n5,5,0\n");
        typed(&mut a, "SelClippingPlane\n");
        a.hud.chrome_state.dock_tab = DockTab::Properties;
        a.sync();
        let clip = |a: &App| {
            let d = &a.history.authority.as_ref().unwrap().doc;
            d.clipping_planes()[0].1.clone()
        };
        let undo = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let click = |a: &mut App, f: PropField| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let q = a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(&Target::Property(f))
                .expect("the clipping plane row");
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        };
        // The Label row is a clickable row that opens its None / Dot / Text picker.
        click(&mut a, PropField::ClipLabel);
        let (_, rows) = a.hud.prop_popup.take().expect("label picker open");
        let words: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(words, ["None", "Dot", "Text"]);
        let before = clip(&a);
        assert!(before.clips([0.0, 0.0, 1.0]) && !before.clips([0.0, 0.0, -1.0]));
        let u0 = undo(&a);
        click(&mut a, PropField::ClipFlip);
        let flipped = clip(&a);
        assert!(
            !flipped.clips([0.0, 0.0, 1.0]) && flipped.clips([0.0, 0.0, -1.0]),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let same = |p: [f64; 3], q: [f64; 3]| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9);
        for c in before.corners() {
            assert!(
                flipped.corners().iter().any(|d| same(*d, c)),
                "same rectangle"
            );
        }
        assert_eq!(undo(&a), u0 + 1);
        assert_eq!(a.scene.selected.len(), 1, "the plane stays selected");
        click(&mut a, PropField::ClipDepth);
        assert!(clip(&a).depth_enabled);
        assert_eq!(undo(&a), u0 + 2);
        click(&mut a, PropField::ClipDepth);
        assert!(!clip(&a).depth_enabled);
        typed(&mut a, "Undo\n");
        assert!(clip(&a).depth_enabled);
        // Objects Clipped and Views Clipped rows are shown and editable.
        a.hud.encode(w, h, &mut mono).unwrap();
        let has = |a: &App, f: PropField| {
            a.hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(&Target::Property(f))
                .is_some()
        };
        for f in [PropField::ClipObjectsMode, PropField::ClipViews] {
            assert!(has(&a, f), "{f:?} row");
        }
        let n = clip(&a).viewports.len();
        click(&mut a, PropField::ClipViews);
        let (at, rows) = a.hud.prop_popup.clone().expect("views picker open");
        assert_eq!(
            rows.len(),
            a.scene.views.len() + 1,
            "each pane, then Reset Views"
        );
        assert!(rows[1].0.starts_with("[x] "), "{rows:?}");
        let q = narwhal_ui_core::layer_popup::menu_row(at, 1);
        a.click(q[0] + 5.0, q[1] + q[3] / 2.0);
        assert_eq!(
            clip(&a).viewports.len(),
            n - 1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        click(&mut a, PropField::ClipViews);
        let (_, rows) = a.hud.prop_popup.clone().expect("views picker open");
        assert!(rows[1].0.starts_with("[ ] "), "{rows:?}");
        a.hud.prop_popup = None;
        // Objects Clipped opens its three choices.
        click(&mut a, PropField::ClipObjectsMode);
        let (_, rows) = a.hud.prop_popup.clone().expect("picker open");
        let names: Vec<_> = rows.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(
            names[..5],
            [
                "All",
                "Include Selected",
                "Exclude Selected",
                "Add objects",
                "Clear objects (0)"
            ]
        );
        assert_eq!(names.last(), Some(&"Clear layers (0)"));
    }
    /// The Display panel's controls change the panes: a mode button sets the active
    /// pane only, or every pane with "Apply to: All"; a viewport row activates it.
    #[test]
    fn the_display_panel_changes_the_panes() {
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.chrome_state.dock_tab = DockTab::Display;
        a.sync();
        let n = a.scene.views.len();
        assert!(n >= 2);
        let press = |a: &mut App, t: Target| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let q = a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(&t)
                .unwrap_or_else(|| panic!("{t:?} drawn"));
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        };
        let modes = |a: &App| a.scene.views.iter().map(|v| v.mode).collect::<Vec<_>>();
        let start = modes(&a);
        press(&mut a, Target::DisplayViewport(0));
        assert_eq!(a.scene.active, 0);
        assert_eq!(a.hud.chrome_state.display.active, 0);
        press(&mut a, Target::DisplayMode("Wireframe".into()));
        let mut want = start.clone();
        want[0] = Mode::Wireframe;
        assert_eq!(modes(&a), want, "only the active pane");
        assert_eq!(a.hud.chrome_state.display.viewports[0].1, "Wireframe");
        press(&mut a, Target::DisplayScope(true));
        assert!(a.hud.chrome_state.display.all);
        press(&mut a, Target::DisplayMode("Wireframe".into()));
        assert_eq!(modes(&a), vec![Mode::Wireframe; n], "every pane");
        press(&mut a, Target::DisplayViewport(n - 1));
        assert_eq!(a.scene.active, n - 1);
        assert_eq!(a.mode, Mode::Wireframe);
    }
}

#[cfg(test)]
#[path = "props_acceptance.rs"]
mod acceptance;

impl App {
    /// The Properties Details button: measures the ONE selected object on its exact
    /// geometry (never the display mesh) -- Length, Area, Volume, Bounding box, Size, the
    /// Python app's MEASURE_ROWS -- each row a value or why it is not measured.
    pub(super) fn properties_details(&mut self) -> Changed {
        let quiet = Changed {
            redraw: true,
            ..Default::default()
        };
        let ids = self.selected_ids();
        let [id] = ids.as_slice() else {
            self.hud.cmd.message("Details: select one object");
            return quiet;
        };
        let id = *id;
        let Some(a) = self.history.authority.as_ref() else {
            return quiet;
        };
        let unit = super::measure::unit_name(a.doc.units().0);
        let bounds = a.doc.exact_bounds(id).map_err(|e| e.message().to_string());
        let g = |v: f64| super::measure::fmt_g(v, 6);
        let mut rows: Vec<(String, String)> = Vec::new();
        if let Some(crate::document::Geometry::Curve(c)) = self.geometry_of(id) {
            rows.push((
                "Length".into(),
                match super::measure::curve_length(&c) {
                    Ok(v) => format!("{} {unit}", g(v)),
                    Err(e) => format!("not measured: {e}"),
                },
            ));
        }
        for (label, volume, pow) in [("Area", false, "square"), ("Volume", true, "cubic")] {
            let v = match self.measure_one(id, volume) {
                Ok(m) => format!("{} {pow} {unit}", g(m[0])),
                Err(e) => format!("not measured: {e}"),
            };
            rows.push((label.into(), v));
        }
        match bounds {
            Ok(b) => {
                let p = |q: [f64; 3]| format!("({})", q.map(g).join(", "));
                rows.push((
                    "Bounding box".into(),
                    format!("{} to {}", p([b[0], b[1], b[2]]), p([b[3], b[4], b[5]])),
                ));
                rows.push((
                    "Size".into(),
                    format!(
                        "{} x {} x {} {unit}",
                        g(b[3] - b[0]),
                        g(b[4] - b[1]),
                        g(b[5] - b[2])
                    ),
                ));
            }
            Err(e) => rows.push(("Bounding box".into(), format!("not measured: {e}"))),
        }
        let undo = self
            .history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.undo_count());
        self.details_key = Some((ids, undo));
        self.hud.chrome_state.properties_details = rows;
        quiet
    }
}
