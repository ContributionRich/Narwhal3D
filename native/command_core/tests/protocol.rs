//! #205 protocol traces. Every expected prompt and message below was MEASURED by
//! driving the real Python `narwhal3d.commands.Command` (`begin`/`_feed`) with the
//! same descriptors on the bundled interpreter (2026-12-01); none is derived from
//! the Rust implementation.
use narwhal_command_core::engine::{Input, Outcome, Payload, Session, Transition};
use narwhal_command_core::protocol::{
    Arg, CPlane, Context, Descriptor, Next, OptionKind, OptionSpec, Protocol, StepKind, Value,
};
use std::sync::Arc;

use StepKind::{
    Distance as D, Name as NM, Number as N, Objects as OB, ObjectsMulti as OM, Point as P,
    Text as T,
};

fn desc(
    name: &str,
    steps: &[(&str, StepKind)],
    variable: bool,
    options: Vec<OptionSpec>,
) -> Descriptor {
    Descriptor {
        name: name.into(),
        steps: steps.iter().map(|(p, k)| (p.to_string(), *k)).collect(),
        variable_points: variable,
        options,
        preselect_names: 0,
        cancel_on_empty_set: false,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }
}

fn opt(name: &str, kind: OptionKind, default: Option<Value>) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind,
        default,
    }
}

fn circle_options() -> Vec<OptionSpec> {
    vec![
        opt("2Point", OptionKind::Mode, None),
        opt("3Point", OptionKind::Mode, None),
        opt("Diameter", OptionKind::Toggle, Some(Value::Bool(false))),
        opt(
            "Style",
            OptionKind::Enum(vec!["Round".into(), "Square".into(), "Rough".into()]),
            Some(Value::Text("Round".into())),
        ),
        opt("Scale", OptionKind::NumberValue, Some(Value::Number(1.5))),
        opt(
            "Label",
            OptionKind::TextValue,
            Some(Value::Text("a".into())),
        ),
    ]
}

fn circle() -> Descriptor {
    desc(
        "Circle",
        &[("Center of circle", P), ("Radius", D)],
        false,
        circle_options(),
    )
}

/// One expected row: input, message, next, prompt-after (ignored on Execute), clear.
type Row<'a> = (&'a str, Option<&'a str>, Next, &'a str, bool);
type OwnedRow = (
    Option<&'static [&'static str]>,
    (String, Option<String>, Next, String),
);

fn trace(
    d: Descriptor,
    begin_selection: &[&str],
    begin: Row,
    rows: &[(Option<&[&str]>, Row)],
) -> Protocol {
    d.validate().expect("valid descriptor");
    let mut p = Protocol::new(Arc::new(d));
    let mut sel: Vec<String> = begin_selection.iter().map(|s| s.to_string()).collect();
    let check = |p: &Protocol, step: narwhal_command_core::protocol::Step, row: &Row| {
        let (input, message, next, prompt, clear) = *row;
        assert_eq!(step.message.as_deref(), message, "message after {input:?}");
        assert_eq!(step.next, next, "next after {input:?}");
        if next != Next::Execute {
            assert_eq!(p.prompt(), prompt, "prompt after {input:?}");
        }
        assert_eq!(step.clear_selection, clear, "clear after {input:?}");
    };
    let ctx = Context {
        selection: &sel,
        ..Context::default()
    };
    let step = p.begin(&ctx);
    check(&p, step, &begin);
    for (change, row) in rows {
        if let Some(names) = change {
            sel = names.iter().map(|s| s.to_string()).collect();
        }
        let ctx = Context {
            selection: &sel,
            ..Context::default()
        };
        let step = p.feed_text(row.0, &ctx);
        check(&p, step, row);
    }
    p
}

const CIRCLE_PROMPT: &str =
    "Center of circle ( 2Point  3Point  Diameter=No  Style=Round  Scale=1.5  Label=a )";

fn radius(diameter: &str, style: &str, scale: &str, label: &str) -> String {
    format!("Radius ( 2Point  3Point  Diameter={diameter}  Style={style}  Scale={scale}  Label={label} )")
}

#[test]
fn two_is_a_radius_but_2p_is_the_2point_option() {
    let bare = "a bare number is a distance constraint in the reference CAD application (it locks the next pick's distance from the last point), not a coordinate; type x,y or x,y,z for a point";
    let r = |d: &str, s: &str, sc: &str, l: &str| radius(d, s, sc, l);
    let rows: Vec<OwnedRow> = vec![
        (
            None,
            (
                "2".into(),
                Some(bare.into()),
                Next::Continue,
                CIRCLE_PROMPT.into(),
            ),
        ),
        (
            None,
            (
                "0,0,0".into(),
                None,
                Next::Continue,
                r("No", "Round", "1.5", "a"),
            ),
        ),
        (
            None,
            (
                "2P".into(),
                Some("Circle: the 2Point option is not implemented yet".into()),
                Next::Continue,
                r("No", "Round", "1.5", "a"),
            ),
        ),
        (
            None,
            (
                "2Point=5".into(),
                Some("2Point does not take a value".into()),
                Next::Continue,
                r("No", "Round", "1.5", "a"),
            ),
        ),
        (
            None,
            (
                "2po".into(),
                Some("Circle: the 2Point option is not implemented yet".into()),
                Next::Continue,
                r("No", "Round", "1.5", "a"),
            ),
        ),
        (
            None,
            (
                "D".into(),
                Some("Diameter=Yes".into()),
                Next::Continue,
                r("Yes", "Round", "1.5", "a"),
            ),
        ),
        (
            None,
            (
                "Diameter=no".into(),
                Some("Diameter=No".into()),
                Next::Continue,
                r("No", "Round", "1.5", "a"),
            ),
        ),
        (
            None,
            (
                "Style".into(),
                None,
                Next::Continue,
                "Style <Round> ( Round  Square  Rough ):".into(),
            ),
        ),
        (
            None,
            (
                "R".into(),
                Some("Style='R' is ambiguous (Round, Rough)".into()),
                Next::Continue,
                "Style <Round> ( Round  Square  Rough ):".into(),
            ),
        ),
        (
            None,
            (
                "Squ".into(),
                Some("Style=Square".into()),
                Next::Continue,
                r("No", "Square", "1.5", "a"),
            ),
        ),
        (
            None,
            (
                "Style=Ro".into(),
                Some("Style='Ro' is ambiguous (Round, Rough)".into()),
                Next::Continue,
                r("No", "Square", "1.5", "a"),
            ),
        ),
        (
            None,
            ("Scale".into(), None, Next::Continue, "Scale <1.5>:".into()),
        ),
        (
            None,
            (
                "x".into(),
                Some("Scale expects a number (got 'x')".into()),
                Next::Continue,
                "Scale <1.5>:".into(),
            ),
        ),
        (
            None,
            (
                "".into(),
                Some("Scale unchanged".into()),
                Next::Continue,
                r("No", "Square", "1.5", "a"),
            ),
        ),
        (
            None,
            (
                "Scale=2.25".into(),
                Some("Scale=2.25".into()),
                Next::Continue,
                r("No", "Square", "2.25", "a"),
            ),
        ),
        (
            None,
            (
                "Label=hello".into(),
                Some("Label=hello".into()),
                Next::Continue,
                r("No", "Square", "2.25", "hello"),
            ),
        ),
        (
            None,
            (
                "ro".into(),
                Some("'o' is not a number (unknown name: o)".into()),
                Next::Continue,
                r("No", "Square", "2.25", "hello"),
            ),
        ),
        (None, ("2".into(), None, Next::Execute, String::new())),
    ];
    let owned: Vec<(Option<&[&str]>, Row)> = rows
        .iter()
        .map(|(c, (i, m, n, p))| (*c, (i.as_str(), m.as_deref(), *n, p.as_str(), false)))
        .collect();
    let p = trace(
        circle(),
        &[],
        ("", None, Next::Continue, CIRCLE_PROMPT, false),
        &owned,
    );
    assert_eq!(p.args, vec![Arg::Point([0.0; 3]), Arg::Number(2.0)]);
    assert_eq!(p.option_value("Style"), Some(&Value::Text("Square".into())));
    assert_eq!(
        p.active_mode(),
        None,
        "a refused mode is never recorded as active"
    );
}

#[test]
fn a_typed_point_at_a_distance_step_measures_from_the_base() {
    let p = trace(
        circle(),
        &[],
        ("", None, Next::Continue, CIRCLE_PROMPT, false),
        &[
            (
                None,
                (
                    "1,1,0",
                    None,
                    Next::Continue,
                    &radius("No", "Round", "1.5", "a"),
                    false,
                ),
            ),
            (None, ("4,5,0", None, Next::Execute, "", false)),
        ],
    );
    assert_eq!(p.args, vec![Arg::Point([1.0, 1.0, 0.0]), Arg::Number(5.0)]);
}

#[test]
fn invalid_input_re_prompts_and_units_and_text_are_read() {
    let p = trace(
        desc("Num", &[("Size", N), ("Name", T)], false, vec![]),
        &[],
        ("", None, Next::Continue, "Size", false),
        &[
            (
                None,
                (
                    "abc",
                    Some("'abc' is not a number (unknown name: abc)"),
                    Next::Continue,
                    "Size",
                    false,
                ),
            ),
            (
                None,
                (
                    "1/0",
                    Some("'1/0' is not a number (bad number: '1/0')"),
                    Next::Continue,
                    "Size",
                    false,
                ),
            ),
            (None, ("3mm", None, Next::Continue, "Name", false)),
            (None, ("  spaced name  ", None, Next::Execute, "", false)),
        ],
    );
    assert_eq!(
        p.args,
        vec![Arg::Number(3.0), Arg::Text("spaced name".into())]
    );
}

#[test]
fn empty_enter_on_a_fixed_step_cancels() {
    trace(
        desc("Line", &[("Start", P), ("End", P)], false, vec![]),
        &[],
        ("", None, Next::Continue, "Start", false),
        &[
            (None, ("0,0", None, Next::Continue, "End", false)),
            (
                None,
                ("", Some("Line cancelled"), Next::Finish, "End", false),
            ),
        ],
    );
}

#[test]
fn variable_points_complete_on_enter_and_read_relative_forms() {
    let d = desc(
        "Polyline",
        &[],
        true,
        vec![opt(
            "Diameter",
            OptionKind::Toggle,
            Some(Value::Bool(false)),
        )],
    );
    let p = trace(
        d,
        &[],
        (
            "",
            None,
            Next::Continue,
            "Polyline Point 1 ( Diameter=No ):",
            false,
        ),
        &[
            (
                None,
                (
                    "0,0",
                    None,
                    Next::Continue,
                    "Polyline Point 2 ( Diameter=No ):",
                    false,
                ),
            ),
            (
                None,
                (
                    "r1,0",
                    None,
                    Next::Continue,
                    "Polyline Point 3 ( Diameter=No ):",
                    false,
                ),
            ),
            (
                None,
                (
                    "bad",
                    Some("'bad' is not a number (unknown name: bad)"),
                    Next::Continue,
                    "Polyline Point 3 ( Diameter=No ):",
                    false,
                ),
            ),
            (
                None,
                (
                    "w1,1,1",
                    None,
                    Next::Continue,
                    "Polyline Point 4 ( Diameter=No ):",
                    false,
                ),
            ),
            (
                None,
                (
                    "r@1,0,0",
                    Some("'@1' is not a number (unexpected character: '@')"),
                    Next::Continue,
                    "Polyline Point 4 ( Diameter=No ):",
                    false,
                ),
            ),
            (None, ("", None, Next::Execute, "", false)),
        ],
    );
    assert_eq!(
        p.args,
        vec![
            Arg::Point([0.0; 3]),
            Arg::Point([1.0, 0.0, 0.0]),
            Arg::Point([1.0, 1.0, 1.0])
        ]
    );
    trace(
        desc("Polyline", &[], true, vec![]),
        &[],
        ("", None, Next::Continue, "Polyline Point 1:", false),
        &[(
            None,
            (
                "r1,0",
                Some("there is no previous point for a relative coordinate"),
                Next::Continue,
                "Polyline Point 1:",
                false,
            ),
        )],
    );
}

#[test]
fn zero_step_commands_run_at_begin_and_refuse_unknown_options() {
    let d = desc(
        "Zoom",
        &[],
        false,
        vec![opt(
            "Diameter",
            OptionKind::Toggle,
            Some(Value::Bool(false)),
        )],
    );
    let mut p = trace(d, &[], ("", None, Next::Execute, "", false), &[]);
    let step = p.feed_text("Extents", &Context::default());
    assert_eq!(
        step.message.as_deref(),
        Some("Zoom: unknown option 'Extents'")
    );
    assert_eq!(step.next, Next::Finish);
    let mut p = Protocol::new(Arc::new(desc("Zoom", &[], false, vec![])));
    assert_eq!(p.feed_text("", &Context::default()).next, Next::Execute);
}

#[test]
fn selection_sets_confirm_accumulate_and_clear_only_before_another_set() {
    let empty: &[&str] = &[];
    let p = trace(
        desc(
            "Bool",
            &[("Select first set", OM), ("Select second set", OM)],
            false,
            vec![],
        ),
        &[],
        ("", None, Next::Continue, "Select first set", false),
        &[
            (
                None,
                (
                    "",
                    Some("Nothing selected"),
                    Next::Continue,
                    "Select first set",
                    false,
                ),
            ),
            (
                None,
                (
                    "a",
                    Some("a added (1 so far) -- press Enter when done"),
                    Next::Continue,
                    "Select first set",
                    false,
                ),
            ),
            (
                None,
                (
                    "b",
                    Some("b added (2 so far) -- press Enter when done"),
                    Next::Continue,
                    "Select first set",
                    false,
                ),
            ),
            (None, ("", None, Next::Continue, "Select second set", true)),
            (Some(&["c"]), ("", None, Next::Execute, "", false)),
        ],
    );
    assert_eq!(
        p.args,
        vec![
            Arg::Names(vec!["a".into(), "b".into()]),
            Arg::Names(vec!["c".into()])
        ]
    );
    let _ = empty;
    let p = trace(
        desc(
            "Move",
            &[("Select objects", OM), ("Point to move from", P)],
            false,
            vec![],
        ),
        &[],
        ("", None, Next::Continue, "Select objects", false),
        &[(
            Some(&["x", "y"]),
            ("", None, Next::Continue, "Point to move from", false),
        )],
    );
    assert_eq!(p.args, vec![Arg::Names(vec!["x".into(), "y".into()])]);
    let mut hide = desc("Hide", &[("Select objects", OM)], false, vec![]);
    hide.cancel_on_empty_set = true;
    trace(
        hide,
        &[],
        ("", None, Next::Continue, "Select objects", false),
        &[(
            None,
            (
                "",
                Some("Hide cancelled"),
                Next::Finish,
                "Select objects",
                false,
            ),
        )],
    );
}

#[test]
fn single_object_steps_take_the_first_selected_or_a_typed_name() {
    let extrude = || {
        desc(
            "Extrude",
            &[("Select curve", OB), ("Distance", D)],
            false,
            vec![],
        )
    };
    let p = trace(
        extrude(),
        &[],
        ("", None, Next::Continue, "Select curve", false),
        &[
            (
                None,
                (
                    "",
                    Some("Nothing selected"),
                    Next::Continue,
                    "Select curve",
                    false,
                ),
            ),
            (
                Some(&["c1", "c2"]),
                ("", None, Next::Continue, "Distance", false),
            ),
            (None, ("5", None, Next::Execute, "", false)),
        ],
    );
    assert_eq!(p.args, vec![Arg::Text("c1".into()), Arg::Number(5.0)]);
    let p = trace(
        extrude(),
        &[],
        ("", None, Next::Continue, "Select curve", false),
        &[
            (None, ("Curve 07", None, Next::Continue, "Distance", false)),
            (None, ("7", None, Next::Execute, "", false)),
        ],
    );
    assert_eq!(p.args, vec![Arg::Text("Curve 07".into()), Arg::Number(7.0)]);
}

#[test]
fn preselection_fills_leading_steps_at_begin() {
    let mut delete = desc("Delete", &[("Select objects", OM)], false, vec![]);
    delete.preselect_names = 1;
    let p = trace(
        delete,
        &["a", "b"],
        ("", None, Next::Execute, "", false),
        &[],
    );
    assert_eq!(p.args, vec![Arg::Names(vec!["a".into(), "b".into()])]);

    let mut diff = desc("Diff", &[("From", OM), ("With", OM)], false, vec![]);
    diff.preselect_names = 2;
    trace(
        diff,
        &["a"],
        ("", None, Next::Continue, "With", true),
        &[(
            Some(&[]),
            ("", Some("Nothing selected"), Next::Continue, "With", false),
        )],
    );

    let mut rename = desc("Rename", &[("Object", NM), ("New name", T)], false, vec![]);
    rename.preselect_names = 1;
    let p = trace(
        rename,
        &["Box 01"],
        ("", None, Next::Continue, "New name", false),
        &[(None, ("New", None, Next::Execute, "", false))],
    );
    assert_eq!(
        p.args,
        vec![Arg::Text("Box 01".into()), Arg::Text("New".into())]
    );
}

#[test]
fn pending_values_ambiguity_and_mode_values() {
    trace(
        circle(),
        &[],
        ("", None, Next::Continue, CIRCLE_PROMPT, false),
        &[
            (
                None,
                (
                    "Style",
                    None,
                    Next::Continue,
                    "Style <Round> ( Round  Square  Rough ):",
                    false,
                ),
            ),
            (
                None,
                (
                    "",
                    Some("Style unchanged"),
                    Next::Continue,
                    CIRCLE_PROMPT,
                    false,
                ),
            ),
        ],
    );
    let amb = desc(
        "Amb",
        &[("Size", N)],
        false,
        vec![
            opt("Alpha", OptionKind::Mode, None),
            opt("Alps", OptionKind::Mode, None),
        ],
    );
    trace(
        amb,
        &[],
        ("", None, Next::Continue, "Size ( Alpha  Alps )", false),
        &[
            (
                None,
                (
                    "Alp",
                    Some("'Alp' is ambiguous (Alpha, Alps)"),
                    Next::Continue,
                    "Size ( Alpha  Alps )",
                    false,
                ),
            ),
            (
                None,
                (
                    "'q",
                    Some("\"'q\" is not a number (bad number at: \"'q\")"),
                    Next::Continue,
                    "Size ( Alpha  Alps )",
                    false,
                ),
            ),
            (
                None,
                (
                    "Alpha=1",
                    Some("Alpha does not take a value"),
                    Next::Continue,
                    "Size ( Alpha  Alps )",
                    false,
                ),
            ),
        ],
    );
    trace(
        desc("Dist", &[("Distance", D)], false, vec![]),
        &[],
        ("", None, Next::Continue, "Distance", false),
        &[
            (
                None,
                (
                    "1,2,3",
                    Some("there is no reference point to measure that distance from"),
                    Next::Continue,
                    "Distance",
                    false,
                ),
            ),
            (None, ("4", None, Next::Execute, "", false)),
        ],
    );
}

#[test]
fn typed_points_are_read_in_the_active_cplane() {
    // OURS expectation from cplane.CPlane.to_world: Front CPlane maps (u, v) to (u, 0, v).
    let front = CPlane {
        origin: [10.0, 0.0, 0.0],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [0.0, -1.0, 0.0],
    };
    let mut p = Protocol::new(Arc::new(desc(
        "Line",
        &[("Start", P), ("End", P)],
        false,
        vec![],
    )));
    let ctx = Context {
        cplane: front,
        ..Context::default()
    };
    p.feed_text("1,2", &ctx);
    p.feed_text("w5,6,7", &ctx);
    assert_eq!(
        p.args,
        vec![Arg::Point([11.0, 0.0, 2.0]), Arg::Point([5.0, 6.0, 7.0])]
    );
    // The third coordinate runs along the CPlane normal (Front: -Y), and relative
    // CPlane offsets rotate without translating to the origin.
    let mut p = Protocol::new(Arc::new(desc("Polyline", &[], true, vec![])));
    p.feed_text("1,2,3", &ctx);
    p.feed_text("r1,1,1", &ctx);
    assert_eq!(
        p.args,
        vec![Arg::Point([11.0, -3.0, 2.0]), Arg::Point([12.0, -4.0, 3.0])]
    );
}

#[test]
fn picks_are_exact_world_points_and_refused_where_a_click_is_not_an_answer() {
    let mut p = Protocol::new(Arc::new(circle()));
    assert!(p.feed_point([0.1, 0.2, 0.3]).is_some());
    let step = p
        .feed_point([0.1, 3.2, 4.3])
        .expect("distance accepts a pick");
    assert_eq!(step.next, Next::Execute);
    assert_eq!(p.args[1], Arg::Number((9.0f64 + 16.0).sqrt()));
    let mut p = Protocol::new(Arc::new(desc("Num", &[("Size", N)], false, vec![])));
    assert!(
        p.feed_point([0.0; 3]).is_none(),
        "a NUMBER step is not answered by a click"
    );
    let mut p = Protocol::new(Arc::new(circle()));
    p.feed_text("Style", &Context::default());
    assert!(
        p.feed_point([0.0; 3]).is_none(),
        "a pending option value is not a click"
    );
}

#[test]
fn sessions_are_isolated_and_execute_through_an_acknowledged_effect() {
    let d = Arc::new(circle());
    let ctx = Context::default();
    let (a, _) = Session::with_descriptor(d.clone(), 1, &ctx);
    let (b, _) = Session::with_descriptor(d, 1, &ctx);
    let (a, r) = a.feed(1, 1, Input::Text("D"), &ctx).unwrap();
    assert_eq!(r.message, "Diameter=Yes");
    let (b, r) = b.feed(1, 1, Input::Text("Scale=3"), &ctx).unwrap();
    assert_eq!(r.message, "Scale=3");
    assert_eq!(
        a.protocol().option_value("Diameter"),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        a.protocol().option_value("Scale"),
        Some(&Value::Number(1.5))
    );
    assert_eq!(
        b.protocol().option_value("Diameter"),
        Some(&Value::Bool(false))
    );
    let (a, _) = a.feed(2, 1, Input::Text("0,0,0"), &ctx).unwrap();
    let (a, r) = a.feed(3, 1, Input::Text("2"), &ctx).unwrap();
    assert_eq!(r.transition, Transition::Effect);
    let effect = r.effect.expect("execute is an effect");
    assert_eq!(
        effect.payload,
        Payload::Execute(vec![Arg::Point([0.0; 3]), Arg::Number(2.0)])
    );
    assert_eq!(
        r.message, "",
        "nothing reports success before acknowledgement"
    );
    let (_, done) = a
        .resolve(
            3,
            effect.id,
            Outcome::Applied {
                revision: 2,
                text: "Created Circle 01",
            },
        )
        .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (Transition::Done, "Created Circle 01")
    );
}

#[test]
fn descriptors_refuse_what_the_engine_cannot_represent_exactly() {
    let mut d = circle();
    d.options[0].name = "Ünder".into();
    assert!(
        d.validate().is_err(),
        "non-ASCII option names would need Python case folding"
    );
    let mut d = circle();
    d.options[2].default = Some(Value::Number(1.0));
    assert!(d.validate().is_err());
    let mut d = circle();
    d.options[3].default = Some(Value::Text("Oval".into()));
    assert!(d.validate().is_err());
}

#[test]
fn step_options_choose_what_each_step_lists_in_the_given_order() {
    // Options: 0 2Point, 1 3Point, 2 Diameter, 3 Style, 4 Scale, 5 Label (see `circle_options`).
    let mut d = circle();
    d.step_options = vec![vec![3, 0], vec![5, 2]];
    d.validate().expect("valid per-step options");
    let ctx = Context::default();
    let mut p = Protocol::new(Arc::new(d));
    p.begin(&ctx);
    assert_eq!(p.prompt(), "Center of circle ( Style=Round  2Point )");
    // Shown options complete as usual; a hidden one is not completed from an abbreviation...
    let step = p.feed_text("3p", &ctx);
    assert!(
        !step
            .message
            .as_deref()
            .unwrap_or("")
            .contains("not implemented yet"),
        "hidden abbreviation branched: {step:?}"
    );
    assert_eq!(p.prompt(), "Center of circle ( Style=Round  2Point )");
    let step = p.feed_text("sc", &ctx);
    assert_ne!(
        step.message.as_deref(),
        Some("Scale=1.5"),
        "hidden abbreviation completed"
    );
    // ...but a hidden option is still reached by its full name.
    let step = p.feed_text("Scale=2", &ctx);
    assert_eq!(step.message.as_deref(), Some("Scale=2"));
    let step = p.feed_text("0,0,0", &ctx);
    assert_eq!(step.next, Next::Continue);
    assert_eq!(p.prompt(), "Radius ( Label=a  Diameter=No )");
}

#[test]
fn step_options_refuse_bad_indices_duplicates_and_extra_steps() {
    for bad in [
        vec![vec![6]],
        vec![vec![0, 0]],
        vec![vec![], vec![], vec![]],
    ] {
        let mut d = circle();
        d.step_options = bad;
        assert!(d.validate().is_err());
    }
    let mut d = circle();
    d.step_options = vec![vec![], vec![0]];
    assert!(
        d.validate().is_ok(),
        "an empty list shows no options at that step"
    );
}
