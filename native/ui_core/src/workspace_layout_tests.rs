//! Behaviour of the workspace layout document and its docking geometry.

use crate::workspace_layout::{
    dock_target, snap_rect, DockArea, PanelPlacement, Rect, ToolbarPlacement, ViewportLayout,
    WorkspaceError, WorkspaceLayout, MAX_ID_BYTES, WORKSPACE_VERSION,
};

fn panel(id: &str, dock: DockArea, order: u32) -> PanelPlacement {
    PanelPlacement {
        id: id.to_string(),
        dock,
        order,
        tab_group: 0,
        floating: None,
        visible: true,
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect::new(x, y, width, height).expect("valid rect")
}

#[test]
fn default_layout_is_valid_and_round_trips() {
    let layout = WorkspaceLayout::default_layout();
    assert_eq!(layout.validate(), Vec::new());
    let text = layout.to_json().expect("serialize");
    let parsed = WorkspaceLayout::from_json(&text).expect("parse");
    assert_eq!(parsed, layout);
    assert_eq!(parsed.viewports, ViewportLayout::Four);
    assert_eq!(parsed.active_keymap.as_deref(), Some("narwhal-default"));
}

#[test]
fn exported_json_is_stable() {
    let layout = WorkspaceLayout {
        version: WORKSPACE_VERSION,
        name: "T".to_string(),
        viewports: ViewportLayout::One,
        active_keymap: None,
        panels: vec![panel("tools", DockArea::Left, 0)],
        toolbars: Vec::new(),
    };
    let expected = "{\n  \"active_keymap\": null,\n  \"name\": \"T\",\n  \"panels\": [\n    {\n      \"dock\": \"left\",\n      \"floating\": null,\n      \"id\": \"tools\",\n      \"order\": 0,\n      \"tab_group\": 0,\n      \"visible\": true\n    }\n  ],\n  \"toolbars\": [],\n  \"version\": 1,\n  \"viewports\": \"one\"\n}";
    assert_eq!(layout.to_json().expect("serialize"), expected);
    assert_eq!(WorkspaceLayout::from_json(expected).expect("parse"), layout);
}

#[test]
fn parser_names_structural_errors() {
    assert!(matches!(
        WorkspaceLayout::from_json("nope"),
        Err(WorkspaceError::InvalidJson { .. })
    ));
    assert_eq!(
        WorkspaceLayout::from_json("[]"),
        Err(WorkspaceError::NotAnObject)
    );
    assert_eq!(
        WorkspaceLayout::from_json(r#"{"version":1,"viewports":"four","panels":[],"toolbars":[]}"#),
        Err(WorkspaceError::MissingField { field: "name" })
    );
    assert_eq!(
        WorkspaceLayout::from_json(
            r#"{"version":9,"name":"x","viewports":"four","panels":[],"toolbars":[]}"#
        ),
        Err(WorkspaceError::UnsupportedVersion { found: 9 })
    );
    assert!(matches!(
        WorkspaceLayout::from_json(
            r#"{"version":1,"name":"x","viewports":"four","panels":[],"toolbars":[],"extra":1}"#
        ),
        Err(WorkspaceError::UnknownField { .. })
    ));
    assert_eq!(
        WorkspaceLayout::from_json(
            r#"{"version":1,"name":"x","viewports":"weird","panels":[],"toolbars":[]}"#
        ),
        Err(WorkspaceError::InvalidValue {
            field: "viewports",
            value: "weird".to_string()
        })
    );
}

#[test]
fn parser_names_panel_errors() {
    let bad_dock = r#"{"version":1,"name":"x","viewports":"four","panels":[{"id":"a","dock":"middle","order":0}],"toolbars":[]}"#;
    assert!(matches!(
        WorkspaceLayout::from_json(bad_dock),
        Err(WorkspaceError::InvalidValue { field: "dock", .. })
    ));
    let bad_rect = r#"{"version":1,"name":"x","viewports":"four","panels":[{"id":"a","dock":"floating","order":0,"floating":{"x":0,"y":0,"width":1,"height":100}}],"toolbars":[]}"#;
    assert!(matches!(
        WorkspaceLayout::from_json(bad_rect),
        Err(WorkspaceError::InvalidRect { .. })
    ));
    let floating_without_rect = r#"{"version":1,"name":"x","viewports":"four","panels":[{"id":"a","dock":"floating","order":0}],"toolbars":[]}"#;
    assert!(matches!(
        WorkspaceLayout::from_json(floating_without_rect),
        Err(WorkspaceError::FloatingPanelNeedsRect { .. })
    ));
    let unknown = r#"{"version":1,"name":"x","viewports":"four","panels":[{"id":"a","dock":"left","order":0,"pinned":true}],"toolbars":[]}"#;
    assert!(matches!(
        WorkspaceLayout::from_json(unknown),
        Err(WorkspaceError::UnknownField { .. })
    ));
}

#[test]
fn validate_catches_duplicates_and_order_conflicts() {
    let mut layout = WorkspaceLayout::default_layout();
    layout.panels.push(panel("display", DockArea::Bottom, 0));
    assert!(layout.validate().contains(&WorkspaceError::DuplicatePanel {
        id: "display".to_string()
    }));
    layout.panels.pop();

    let mut layout = WorkspaceLayout::default_layout();
    layout.panels.push(panel("other", DockArea::Right, 0));
    assert!(layout.validate().iter().any(|error| matches!(
        error,
        WorkspaceError::OrderConflict {
            dock: DockArea::Right,
            tab_group: 0,
            order: 0
        }
    )));

    let mut layout = WorkspaceLayout::default_layout();
    layout.toolbars.push(ToolbarPlacement {
        id: "second".to_string(),
        tab: "Standard".to_string(),
        order: 0,
        visible: false,
    });
    assert!(layout
        .validate()
        .contains(&WorkspaceError::ToolbarOrderConflict {
            tab: "Standard".to_string(),
            order: 0
        }));
}

#[test]
fn ids_and_rectangles_are_validated() {
    let mut layout = WorkspaceLayout::default_layout();
    layout.panels[0].id = String::new();
    assert!(layout
        .validate()
        .contains(&WorkspaceError::InvalidPanelId { id: String::new() }));

    let mut layout = WorkspaceLayout::default_layout();
    layout.panels[0].id = "x".repeat(MAX_ID_BYTES + 1);
    assert!(layout
        .validate()
        .iter()
        .any(|error| matches!(error, WorkspaceError::InvalidPanelId { .. })));

    assert!(
        Rect::new(0.0, 0.0, 10.0, 10.0).is_none(),
        "below the minimum"
    );
    assert!(Rect::new(f64::NAN, 0.0, 100.0, 100.0).is_none());
    assert!(Rect::new(0.0, 0.0, 100.0, 100.0).is_some());
}

#[test]
fn floating_rectangles_are_stored_in_logical_pixels() {
    // The same logical rectangle is what a 100%, 150% and 200% display reads:
    // scaling is the host's per-monitor job, never part of the document.
    let logical = rect(120.0, 80.0, 320.0, 240.0);
    let mut layout = WorkspaceLayout::default_layout();
    layout.panels.push(PanelPlacement {
        id: "floating-panel".to_string(),
        dock: DockArea::Floating,
        order: 0,
        tab_group: 0,
        floating: Some(logical),
        visible: true,
    });
    let text = layout.to_json().expect("serialize");
    let parsed = WorkspaceLayout::from_json(&text).expect("parse");
    let stored = parsed
        .panels
        .iter()
        .find(|panel| panel.id == "floating-panel")
        .and_then(|panel| panel.floating)
        .expect("rect");
    assert_eq!(stored, logical);
}

#[test]
fn snap_rect_snaps_each_edge_within_the_threshold() {
    let target = rect(0.0, 0.0, 100.0, 100.0);
    let near_top_left = rect(5.0, 4.0, 20.0, 20.0);
    assert_eq!(
        snap_rect(near_top_left, &[target], 12.0),
        rect(0.0, 0.0, 20.0, 20.0)
    );
    let near_bottom_right = rect(83.0, 82.0, 20.0, 20.0);
    assert_eq!(
        snap_rect(near_bottom_right, &[target], 12.0),
        rect(80.0, 80.0, 20.0, 20.0)
    );
    let far = rect(300.0, 300.0, 20.0, 20.0);
    assert_eq!(snap_rect(far, &[target], 12.0), far);
}

#[test]
fn snap_rect_refuses_invalid_inputs() {
    let target = rect(0.0, 0.0, 100.0, 100.0);
    let dragged = rect(5.0, 5.0, 20.0, 20.0);
    assert_eq!(snap_rect(dragged, &[target], 0.0), dragged);
    assert_eq!(snap_rect(dragged, &[target], f64::NAN), dragged);
}

#[test]
fn dock_target_picks_the_nearest_viewport_edge() {
    let viewport = rect(0.0, 0.0, 1000.0, 800.0);
    let threshold = 40.0;
    assert_eq!(
        dock_target(rect(5.0, 300.0, 50.0, 50.0), viewport, threshold),
        Some(DockArea::Left)
    );
    assert_eq!(
        dock_target(rect(960.0, 300.0, 50.0, 50.0), viewport, threshold),
        Some(DockArea::Right)
    );
    assert_eq!(
        dock_target(rect(400.0, 5.0, 50.0, 50.0), viewport, threshold),
        Some(DockArea::Top)
    );
    assert_eq!(
        dock_target(rect(400.0, 740.0, 50.0, 50.0), viewport, threshold),
        Some(DockArea::Bottom)
    );
    assert_eq!(
        dock_target(rect(400.0, 300.0, 50.0, 50.0), viewport, threshold),
        None
    );
    // A corner prefers the smaller distance: left edge 35 beats top edge 45.
    assert_eq!(
        dock_target(rect(10.0, 20.0, 50.0, 50.0), viewport, threshold),
        Some(DockArea::Left)
    );
}

#[test]
fn docked_panels_are_filtered_and_sorted() {
    let layout = WorkspaceLayout::default_layout();
    let right: Vec<&str> = layout
        .docked(DockArea::Right)
        .iter()
        .map(|panel| panel.id.as_str())
        .collect();
    assert_eq!(
        right,
        vec!["display", "library", "report", "bug-report", "ai"]
    );
    assert_eq!(layout.docked(DockArea::Bottom).len(), 0);
}

#[test]
fn reset_restores_the_default_but_keeps_the_name() {
    let mut layout = WorkspaceLayout::default_layout();
    layout.name = "My Space".to_string();
    layout.panels.clear();
    layout.viewports = ViewportLayout::One;
    layout.reset();
    assert_eq!(layout.name, "My Space");
    assert_eq!(layout.viewports, ViewportLayout::Four);
    assert_eq!(layout.panels, WorkspaceLayout::default_layout().panels);
}

#[test]
fn enums_round_trip_through_their_ids() {
    for dock in [
        DockArea::Left,
        DockArea::Right,
        DockArea::Bottom,
        DockArea::Top,
        DockArea::Floating,
    ] {
        assert_eq!(DockArea::parse(dock.id()), Some(dock));
    }
    for viewports in [
        ViewportLayout::One,
        ViewportLayout::Two,
        ViewportLayout::Four,
    ] {
        assert_eq!(ViewportLayout::parse(viewports.id()), Some(viewports));
    }
    assert_eq!(ViewportLayout::Two.panes(), 2);
    assert_eq!(DockArea::parse("middle"), None);
}
