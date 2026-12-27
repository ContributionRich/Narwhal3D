//! Behaviour of the workspace layout document and its docking geometry.

use crate::workspace_layout::{
    dock_regions, dock_target, snap_rect, DockArea, DockMetrics, Pane, PanelPlacement, Rect,
    Screen, ToolbarPlacement, ViewportLayout, WorkspaceError, WorkspaceLayout, MAX_ID_BYTES,
    WORKSPACE_VERSION,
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
        screen: None,
    };
    let expected = "{\n  \"active_keymap\": null,\n  \"name\": \"T\",\n  \"panels\": [\n    {\n      \"dock\": \"left\",\n      \"floating\": null,\n      \"id\": \"tools\",\n      \"order\": 0,\n      \"tab_group\": 0,\n      \"visible\": true\n    }\n  ],\n  \"toolbars\": [],\n  \"version\": 1,\n  \"viewports\": \"one\"\n}";
    assert_eq!(layout.to_json().expect("serialize"), expected);
    assert_eq!(WorkspaceLayout::from_json(expected).expect("parse"), layout);
}

fn pane(view: &str, rect: [f64; 4]) -> Pane {
    Pane {
        view: view.to_string(),
        rect,
        mode: None,
    }
}

/// The panes, the tabs in front and the dock width come back as they were.
#[test]
fn the_screen_round_trips() {
    let mut layout = WorkspaceLayout::default_layout();
    let mut left = pane("Top", [0.0, 0.0, 0.3, 1.0]);
    left.mode = Some("Shaded".to_string());
    layout.screen = Some(Screen {
        active_panel: Some("display".to_string()),
        active_tab: Some("Curve Tools".to_string()),
        right_width: Some(312.5),
        panes: vec![left, pane("Perspective", [0.3, 0.0, 1.0, 1.0])],
        active_pane: 1,
        maximized: true,
    });
    let text = layout.to_json().expect("serialize");
    assert_eq!(WorkspaceLayout::from_json(&text).expect("parse"), layout);
    layout.screen = Some(Screen::default());
    let text = layout.to_json().expect("serialize");
    assert_eq!(WorkspaceLayout::from_json(&text).expect("parse"), layout);
}

/// Panes that do not fill the area, and every other bad value, are refused by name.
#[test]
fn the_screen_is_validated() {
    let refused = |screen: Screen| {
        let mut layout = WorkspaceLayout::default_layout();
        layout.screen = Some(screen);
        let text = layout.to_json().expect("serialize");
        WorkspaceLayout::from_json(&text)
            .expect_err("refused")
            .to_string()
    };
    let half = [0.0, 0.0, 0.5, 1.0];
    for (panes, active_pane, why) in [
        (vec![pane("Top", half)], 0, "they leave a gap"),
        (
            vec![pane("Top", [0.0, 0.0, 1.0, 1.0]), pane("Front", half)],
            0,
            "two overlap",
        ),
        (
            vec![pane("Top", half), pane("Front", [0.5, 0.0, 1.5, 1.0])],
            0,
            "one is empty or outside",
        ),
        (
            vec![pane("Top", [0.5, 0.0, 0.5, 1.0])],
            0,
            "one is empty or outside",
        ),
        (
            vec![pane("Top", [0.0, 0.0, 1.0, 1.0])],
            1,
            "the active one is not in the list",
        ),
        (
            vec![pane("", [0.0, 0.0, 1.0, 1.0])],
            0,
            "a view has no valid name",
        ),
        (vec![pane("Top", half); 33], 0, "there are too many"),
    ] {
        let text = refused(Screen {
            panes,
            active_pane,
            ..Screen::default()
        });
        assert!(text.contains(why), "{why}: {text}");
    }
    let text = refused(Screen {
        right_width: Some(3.0),
        ..Screen::default()
    });
    assert!(text.contains("right dock"), "{text}");
    let with = |screen: &str| {
        let head = r#"{"version":1,"name":"x","viewports":"four","panels":[],"toolbars":[]"#;
        WorkspaceLayout::from_json(&format!("{head},\"screen\":{screen}}}"))
    };
    assert_eq!(with("{}").unwrap().screen, Some(Screen::default()));
    assert_eq!(with("null").unwrap().screen, None);
    assert!(matches!(
        with(r#"{"camera":1}"#),
        Err(WorkspaceError::UnknownField { .. })
    ));
    for wrong in [
        "1",
        r#"{"panes":1}"#,
        r#"{"panes":[{"view":"Top","rect":[0,0,1]}]}"#,
        r#"{"right_width":"wide"}"#,
        r#"{"active_panel":3}"#,
        r#"{"maximized":"yes"}"#,
    ] {
        assert!(
            matches!(with(wrong), Err(WorkspaceError::WrongType { .. })),
            "{wrong}"
        );
    }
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
fn snap_rect_snaps_adjacent_edges_flush() {
    let target = rect(0.0, 0.0, 100.0, 100.0);
    // Right edge to the neighbour's left edge: side-by-side panels.
    assert_eq!(
        snap_rect(rect(105.0, 40.0, 20.0, 20.0), &[target], 12.0),
        rect(100.0, 40.0, 20.0, 20.0)
    );
    // Left edge to the neighbour's right edge.
    assert_eq!(
        snap_rect(rect(-25.0, 40.0, 20.0, 20.0), &[target], 12.0),
        rect(-20.0, 40.0, 20.0, 20.0)
    );
    // Bottom edge to the neighbour's top edge: stacked panels.
    assert_eq!(
        snap_rect(rect(40.0, 105.0, 20.0, 20.0), &[target], 12.0),
        rect(40.0, 100.0, 20.0, 20.0)
    );
    // Top edge to the neighbour's bottom edge.
    assert_eq!(
        snap_rect(rect(40.0, -25.0, 20.0, 20.0), &[target], 12.0),
        rect(40.0, -20.0, 20.0, 20.0)
    );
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

#[test]
fn dock_regions_lay_out_the_default_workspace() {
    let layout = WorkspaceLayout::default_layout();
    let area = rect(0.0, 0.0, 1600.0, 1000.0);
    let regions = dock_regions(&layout, area, DockMetrics::default()).expect("regions");
    assert_eq!(regions.left, Some(rect(0.0, 0.0, 240.0, 1000.0)));
    assert_eq!(regions.right, Some(rect(1320.0, 0.0, 280.0, 1000.0)));
    assert_eq!(regions.top, None);
    assert_eq!(regions.bottom, None);
    assert_eq!(regions.viewport, rect(240.0, 0.0, 1080.0, 1000.0));
}

#[test]
fn dock_regions_allocate_top_and_bottom_between_the_columns() {
    let mut layout = WorkspaceLayout::default_layout();
    layout.panels.push(panel("console", DockArea::Bottom, 0));
    layout.panels.push(panel("ribbon", DockArea::Top, 0));
    let regions = dock_regions(
        &layout,
        rect(0.0, 0.0, 1600.0, 1000.0),
        DockMetrics::default(),
    )
    .expect("regions");
    assert_eq!(regions.top, Some(rect(240.0, 0.0, 1080.0, 120.0)));
    assert_eq!(regions.bottom, Some(rect(240.0, 820.0, 1080.0, 180.0)));
    assert_eq!(regions.viewport, rect(240.0, 120.0, 1080.0, 700.0));
}

#[test]
fn dock_regions_skip_hidden_panels() {
    let mut layout = WorkspaceLayout::default_layout();
    for entry in &mut layout.panels {
        if entry.dock == DockArea::Right {
            entry.visible = false;
        }
    }
    let regions = dock_regions(
        &layout,
        rect(0.0, 0.0, 1000.0, 800.0),
        DockMetrics::default(),
    )
    .expect("regions");
    assert_eq!(regions.right, None);
    assert_eq!(regions.viewport, rect(240.0, 0.0, 760.0, 800.0));
}

#[test]
fn dock_regions_clamp_to_keep_the_viewport() {
    let layout = WorkspaceLayout::default_layout();
    let regions = dock_regions(
        &layout,
        rect(0.0, 0.0, 400.0, 300.0),
        DockMetrics::default(),
    )
    .expect("regions");
    // Left keeps only 160 of its 240 request; right has no room at all.
    assert_eq!(regions.left, Some(rect(0.0, 0.0, 160.0, 300.0)));
    assert_eq!(regions.right, None);
    assert_eq!(regions.viewport, rect(160.0, 0.0, 240.0, 300.0));
}

#[test]
fn dock_regions_omit_everything_in_a_tiny_area() {
    let layout = WorkspaceLayout::default_layout();
    let regions = dock_regions(
        &layout,
        rect(0.0, 0.0, 100.0, 100.0),
        DockMetrics::default(),
    )
    .expect("regions");
    assert_eq!(regions.left, None);
    assert_eq!(regions.right, None);
    assert_eq!(regions.viewport, rect(0.0, 0.0, 100.0, 100.0));
}

#[test]
fn dock_regions_refuse_invalid_areas_and_metrics() {
    let layout = WorkspaceLayout::default_layout();
    let invalid = Rect {
        x: f64::NAN,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    };
    assert_eq!(dock_regions(&layout, invalid, DockMetrics::default()), None);
    let metrics = DockMetrics {
        min_viewport: 1.0,
        ..DockMetrics::default()
    };
    assert_eq!(
        dock_regions(&layout, rect(0.0, 0.0, 1000.0, 800.0), metrics),
        None
    );
}
