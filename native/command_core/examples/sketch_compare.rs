// Differential scenario runner: drives Narwhal's Sketch session (MitCad
// SketchEdit underneath, driven through the interactive session API like a
// user at the keyboard/pointer) and prints JSON snapshots per scenario.
use narwhal_command_core::engine::Input;
use narwhal_command_core::protocol::CPlane;
use narwhal_command_core::protocol::{Context, Protocol};
use narwhal_command_core::sketch_session::{descriptor, SketchState};

fn ctx() -> Context<'static> {
    Context {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters",
        selection: &[],
    }
}

fn feed(s: &mut SketchState, input: Input) -> String {
    let mut p = Protocol::new(descriptor());
    let step = s.feed(&mut p, input, &ctx()).unwrap();
    step.message.unwrap_or_default()
}

fn pt(x: f64, y: f64) -> Input<'static> {
    Input::Point([x, y, 0.0])
}

fn scenario(name: &str, run: impl FnOnce(&mut SketchState) -> Vec<String>) -> serde_json::Value {
    let mut s = SketchState::new(CPlane::WORLD_TOP);
    s.set_pick_radius(0.25);
    let notes = run(&mut s);
    let mut d = s.diagnostics();
    d["name"] = serde_json::json!(name);
    d["notes"] = serde_json::json!(notes);
    d
}

fn main() {
    let mut out = Vec::new();

    // 1. circle_draw
    out.push(scenario("circle_draw", |s| {
        vec![
            feed(s, Input::Text("Circle")),
            feed(s, pt(0.0, 0.0)),
            feed(s, pt(5.0, 0.0)),
            feed(s, Input::Enter),
        ]
    }));

    // 2. rect_draw
    out.push(scenario("rect_draw", |s| {
        vec![
            feed(s, Input::Text("Rectangle")),
            feed(s, pt(0.0, 0.0)),
            feed(s, pt(20.0, 10.0)),
            feed(s, Input::Enter),
        ]
    }));

    // 3. polygon_hex
    out.push(scenario("polygon_hex", |s| {
        vec![
            feed(s, Input::Text("Polygon")),
            feed(s, pt(0.0, 0.0)),
            feed(s, pt(10.0, 0.0)),
            feed(s, Input::Text("6")),
            feed(s, Input::Enter),
        ]
    }));

    // 4. slot_center
    out.push(scenario("slot_center", |s| {
        vec![
            feed(s, Input::Text("Slot")),
            feed(s, pt(0.0, 0.0)),
            feed(s, pt(30.0, 0.0)),
            feed(s, pt(0.0, 5.0)),
            feed(s, Input::Enter),
        ]
    }));

    // 5. neg_h_dist (line (0,0)-(10,0), D on endpoints, place above -> H, type -20)
    out.push(scenario("neg_h_dist", |s| {
        vec![
            feed(s, Input::Text("Line")),
            feed(s, pt(0.0, 0.0)),
            feed(s, pt(10.0, 3.0)),
            feed(s, Input::Enter),
            feed(s, Input::Text("Dimension")),
            feed(s, pt(0.0, 0.0)),
            feed(s, pt(10.0, 3.0)),
            feed(s, pt(5.0, 25.0)),
            feed(s, Input::Text("-20")),
        ]
    }));

    // 6. neg_diam (-10 diameter refused, geometry unchanged)
    out.push(scenario("neg_diam", |s| {
        vec![
            feed(s, Input::Text("Circle")),
            feed(s, pt(0.0, 0.0)),
            feed(s, pt(5.0, 0.0)),
            feed(s, Input::Enter),
            feed(s, Input::Text("Dimension")),
            feed(s, pt(0.0, 5.0)),
            feed(s, pt(14.0, 6.0)),
            feed(s, Input::Text("-10")),
        ]
    }));

    // 7. trim_crossing (line (-10,0)-(10,0), vertical line through x=0, trim left piece (-5,0))
    out.push(scenario("trim_crossing", |s| {
        vec![
            feed(s, Input::Text("Line")),
            feed(s, pt(-10.0, 0.0)),
            feed(s, pt(10.0, 0.0)),
            feed(s, Input::Enter),
            feed(s, Input::Text("Line")),
            feed(s, pt(0.0, -10.0)),
            feed(s, pt(0.0, 10.0)),
            feed(s, Input::Enter),
            feed(s, Input::Text("Trim")),
            feed(s, pt(-5.0, 0.0)),
        ]
    }));

    // 8. implied_equal_rect (equal on top/bottom opposite sides of rectangle -> refused implied in full)
    out.push(scenario("implied_equal_rect", |s| {
        let mut msgs = Vec::new();
        feed(s, Input::Text("Rectangle"));
        feed(s, pt(0.0, 0.0));
        feed(s, pt(20.0, 10.0));
        feed(s, Input::Enter);
        // Select bottom line body (5,0) and top line body (15,10).
        feed(s, pt(5.0, 0.0));
        feed(s, pt(15.0, 10.0));
        msgs.push(format!("selection={}", s.selection_count()));
        msgs.push(feed(s, Input::Text("Equal")));
        msgs
    }));

    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}
