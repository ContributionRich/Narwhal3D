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
}

const WIDTHS: [f64; 9] = [0.13, 0.18, 0.25, 0.35, 0.5, 0.7, 1.0, 1.4, 2.0];

fn source_label(source: u8, own: &str) -> String {
    match source {
        0 => "By Layer".into(),
        3 => "By Parent".into(),
        _ => own.to_string(),
    }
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
                let linetypes = d
                    .linetypes()
                    .iter()
                    .map(|l| (l.id, l.name.clone()))
                    .collect();
                let materials = d
                    .materials()
                    .iter()
                    .map(|m| (m.id, m.name.clone()))
                    .collect();
                let color = d.object_color(*id, None).map(rgb).unwrap_or_default();
                let report = d.what(*id);
                let exact_summary = match &report {
                    Ok(w) if matches!(w.facts.kind, 2..=4) => d
                        .exact_solid_summary(*id)
                        .unwrap_or_else(|e| format!("Exact summary unavailable: {e}")),
                    _ => String::new(),
                };
                Some(SelectedObject {
                    name: at.name.clone(),
                    type_name: report
                        .map(|w| w.type_name.to_string())
                        .unwrap_or_else(|e| e.to_string()),
                    exact_summary,
                    layer: d
                        .layer(at.layer)
                        .map(|l| l.name.clone())
                        .unwrap_or_default(),
                    color,
                    color_source: match at.color_source {
                        2 => "By Material".into(),
                        s => source_label(s, ""),
                    },
                    linetype: source_label(
                        at.linetype_source,
                        &named(linetypes, at.linetype, "Continuous"),
                    ),
                    material: source_label(
                        at.material_source,
                        &named(materials, at.material, "Default"),
                    ),
                    print_color: match at.print_color_source {
                        2 => color,
                        _ => rgb(at.print_color),
                    },
                    print_color_source: match at.print_color_source {
                        2 => "By Display".into(),
                        s => source_label(s, ""),
                    },
                    print_width: source_label(at.print_width_source, &width_label(at.print_width)),
                    geometry_note: crate::authority::geometry_note(o)
                        .unwrap_or_default()
                        .to_string(),
                    // openNURBS has no separate NoPlot flag: a print width below 0 is
                    // "do not print" (ON_3dmObjectAttributes::PlotWeight).
                    no_print: if at.print_width < 0.0 { "Yes" } else { "No" }.into(),
                    // Python shows the float as read (str(float): "1.0", "2.5").
                    linetype_scale: format!("{:?}", at.linetype_scale),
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
        assert_eq!(a.hud.chrome_state.selection[0].print_width, "0.35 mm");
        // Linetype By Parent; print colour By Display; material Default.
        row(&mut a, PropField::Linetype);
        pick(&mut a, 1);
        assert_eq!(attrs(&a).linetype_source, 3);
        assert_eq!(a.hud.chrome_state.selection[0].linetype, "By Parent");
        row(&mut a, PropField::PrintColor);
        pick(&mut a, 2);
        assert_eq!(attrs(&a).print_color_source, 2);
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
