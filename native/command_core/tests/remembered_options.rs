//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Remembered command defaults: Polygon's NumSides (kept only after a committed polygon)
//! and the Scale family's Enter factor (`set_scale_sticky` / `scale_remembers`), and
//! ExtrudeCrv's Solid (kept only after a committed extrusion).
use narwhal_command_core::engine::{
    CommandId, Error, Input, Outcome, Payload, Reply, Session, StickyStore, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context};

fn ctx(selection: &[String]) -> Context<'_> {
    Context {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters",
        selection,
    }
}

struct Drive<'a> {
    session: Session,
    request: u64,
    ctx: Context<'a>,
}

impl Drive<'_> {
    fn input(&mut self, input: Input) -> Reply {
        self.request += 1;
        let (s, r) = self
            .session
            .feed(self.request, 0, input, &self.ctx)
            .unwrap();
        self.session = s;
        r
    }
    fn line(&mut self, t: &str) -> Reply {
        self.input(Input::Text(t))
    }
    fn apply(&mut self, r: &Reply) -> Reply {
        let e = r.effect.as_ref().expect("an effect");
        let (s, done) = self
            .session
            .resolve(
                r.request,
                e.id,
                Outcome::Applied {
                    revision: 1,
                    text: "done",
                },
            )
            .unwrap();
        self.session = s;
        done
    }
}

fn start<'a>(command: CommandId, store: &StickyStore, sel: &'a [String]) -> (Drive<'a>, Reply) {
    let c = ctx(sel);
    let (session, reply) = Session::new(command, 0, &c);
    let (session, reply) = store.seed(session, reply);
    (
        Drive {
            session,
            request: 0,
            ctx: c,
        },
        reply,
    )
}

fn sides(r: &Reply) -> u32 {
    match r.effect.as_ref().map(|e| &e.payload) {
        Some(Payload::CreatePolygon { sides, .. }) => *sides,
        other => panic!("not a polygon: {other:?}"),
    }
}

#[test]
fn polygon_num_sides_is_remembered_after_a_committed_polygon_only() {
    let mut store = StickyStore::new();
    let (mut d, first) = start(CommandId::Polygon, &store, &[]);
    assert!(first.prompt.contains("NumSides=5"), "{}", first.prompt);
    d.line("NumSides=8");
    d.line("0,0,0");
    let r = d.line("2,0,0");
    assert_eq!(sides(&r), 8);
    let done = d.apply(&r);
    assert_eq!(done.transition, Transition::Done);
    store.record(StickyStore::completed(&d.session, &done));

    // The next polygon starts at 8 sides and builds 8 sides.
    let (mut d, first) = start(CommandId::Polygon, &store, &[]);
    assert!(first.prompt.contains("NumSides=8"), "{}", first.prompt);
    assert_eq!(d.session.polygon_state().unwrap().num_sides, 8);
    // Esc after changing NumSides leaves the remembered 8.
    d.line("NumSides=6");
    let r = d.input(Input::Cancel);
    store.record(StickyStore::completed(&d.session, &r));
    let (mut d, first) = start(CommandId::Polygon, &store, &[]);
    assert!(first.prompt.contains("NumSides=8"), "{}", first.prompt);
    d.line("0,0,0");
    let r = d.line("2,0,0");
    assert_eq!(sides(&r), 8);
    // Mode is not remembered.
    let (mut d, _) = start(CommandId::Polygon, &store, &[]);
    d.line("Mode=Circumscribed");
    d.line("0,0,0");
    let done = {
        let r = d.line("2,0,0");
        d.apply(&r)
    };
    store.record(StickyStore::completed(&d.session, &done));
    let (_, first) = start(CommandId::Polygon, &store, &[]);
    assert!(first.prompt.contains("Mode=Inscribed"), "{}", first.prompt);
}

fn diagonal(r: &Reply) -> [f64; 3] {
    match r.effect.as_ref().map(|e| &e.payload) {
        Some(Payload::TransformObjects(_, m, _)) => [m[0][0], m[1][1], m[2][2]],
        other => panic!("not a transform: {other:?}"),
    }
}

#[test]
fn scale_factor_default_is_shown_and_taken_by_enter() {
    let sel = vec!["P".to_owned()];
    let store = StickyStore::new();
    // Fresh: `<1>` shown (MEASURED reference), Enter is 1, the factor used is reported.
    let (mut d, _) = start(CommandId::Scale, &store, &sel);
    let r = d.line("0,0,0");
    assert_eq!(
        r.prompt,
        "Scale factor or first reference point <1> ( Copy=No  Rigid=No  SubCrv ):"
    );
    let r = d.input(Input::Enter);
    assert_eq!(diagonal(&r), [1.0; 3]);
    assert_eq!(d.session.scale_remembers(), Some(1.0));

    // A remembered factor is shown and used by Enter.
    let (mut d, _) = start(CommandId::Scale, &store, &sel);
    d.session = d.session.set_scale_sticky(2.5).unwrap();
    let r = d.line("0,0,0");
    assert_eq!(
        r.prompt,
        "Scale factor or first reference point <2.5> ( Copy=No  Rigid=No  SubCrv ):"
    );
    assert_eq!(d.session.scale_remembers(), None, "nothing built yet");
    let r = d.input(Input::Enter);
    assert_eq!(diagonal(&r), [2.5; 3]);
    assert_eq!(d.session.scale_remembers(), Some(2.5));

    // A typed factor replaces it; reference points report their ratio.
    let (mut d, _) = start(CommandId::Scale, &store, &sel);
    d.session = d.session.set_scale_sticky(2.5).unwrap();
    d.line("0,0,0");
    let r = d.line("4");
    assert_eq!(diagonal(&r), [4.0; 3]);
    assert_eq!(d.session.scale_remembers(), Some(4.0));
    let (mut d, _) = start(CommandId::Scale, &store, &sel);
    d.session = d.session.set_scale_sticky(2.5).unwrap();
    d.line("0,0,0");
    let r = d.line("1,0,0");
    assert_eq!(
        r.prompt,
        "Second reference point ( Copy=No  Rigid=No  SubCrv ):"
    );
    d.line("3,0,0");
    assert_eq!(d.session.scale_remembers(), Some(3.0));

    // Scale1D and Scale2D show the default too.
    for command in [CommandId::Scale2D, CommandId::Scale1D] {
        let (mut d, _) = start(command, &store, &sel);
        d.session = d.session.set_scale_sticky(0.5).unwrap();
        let r = d.line("0,0,0");
        assert!(
            r.prompt
                .starts_with("Scale factor or first reference point <0.5> ("),
            "{command:?} {}",
            r.prompt
        );
    }

    // Other commands and bad factors are refused.
    let (d, _) = start(CommandId::Rotate, &store, &sel);
    assert_eq!(
        d.session.set_scale_sticky(2.0).err(),
        Some(Error::Unsupported)
    );
    let (d, _) = start(CommandId::Scale, &store, &sel);
    assert_eq!(
        d.session.set_scale_sticky(0.0).err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        d.session.set_scale_sticky(f64::NAN).err(),
        Some(Error::Malformed)
    );
    // Rotate never reports a scale factor.
    let (mut d, _) = start(CommandId::Rotate, &store, &sel);
    d.line("0,0,0");
    let r = d.line("90");
    assert!(r.effect.is_some());
    assert_eq!(d.session.scale_remembers(), None);
}

#[test]
fn extrudecrv_solid_is_remembered_after_a_committed_extrusion_only() {
    let sel = ["C".to_owned()];
    let mut store = StickyStore::new();
    let (mut d, first) = start(CommandId::ExtrudeCrv, &store, &sel);
    assert!(first.prompt.contains("Solid=Yes"), "{}", first.prompt);
    // Esc after choosing Solid=No hands on nothing.
    d.line("Solid=No");
    let r = d.input(Input::Cancel);
    store.record(StickyStore::completed(&d.session, &r));
    let (mut d, first) = start(CommandId::ExtrudeCrv, &store, &sel);
    assert!(first.prompt.contains("Solid=Yes"), "{}", first.prompt);
    // Committed with Solid=No: the next ExtrudeCrv starts there, and back again.
    for (set, want) in [("Solid=No", "Solid=No"), ("Solid=Yes", "Solid=Yes")] {
        let r = d.line(set);
        assert!(r.prompt.contains(want), "{}", r.prompt);
        let r = d.line("5");
        let done = d.apply(&r);
        assert_eq!(done.transition, Transition::Done);
        store.record(StickyStore::completed(&d.session, &done));
        let (next, first) = start(CommandId::ExtrudeCrv, &store, &sel);
        assert!(first.prompt.contains(want), "{}", first.prompt);
        d = next;
    }
}
