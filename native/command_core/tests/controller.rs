//! #206 controller contract: the `state.py` start_command / feed_line / _run_nested /
//! cancel policy, against recording fake commands. Expected lines are the Python
//! host's format strings.
use narwhal_command_core::catalog::{Catalog, Entry, HostFacts, Provider};
use narwhal_command_core::controller::*;
use std::cell::RefCell;
use std::rc::Rc;

type Journal = Rc<RefCell<Vec<String>>>;

#[derive(Default, Clone)]
struct Behaviour {
    pending_option: bool,
    step_kind: Option<StepKind>,
    options: Vec<&'static str>,
    /// tokens on which a feed finishes the command
    finish_on: Vec<&'static str>,
    fail_feed: Option<Failure>,
    fail_begin: Option<Failure>,
    /// a zero-step command whose begin does not finish
    begin_incomplete: bool,
}

struct Fake {
    name: String,
    steps: bool,
    journal: Journal,
    how: Behaviour,
}

impl Command for Fake {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "does a thing"
    }
    fn prompt(&self) -> String {
        format!("{} prompt", self.name)
    }
    fn begin(&mut self) -> Result<Step, Failure> {
        self.journal
            .borrow_mut()
            .push(format!("begin {}", self.name));
        if let Some(f) = self.how.fail_begin.clone() {
            return Err(f);
        }
        let done = !self.steps && !self.how.begin_incomplete;
        Ok(Step {
            message: done.then(|| format!("{} ran", self.name)),
            done,
        })
    }
    fn feed(&mut self, text: &str) -> Result<Step, Failure> {
        self.journal
            .borrow_mut()
            .push(format!("feed {} {text:?}", self.name));
        if let Some(f) = self.how.fail_feed.clone() {
            return Err(f);
        }
        let done = !self.steps && !self.how.finish_on.contains(&"never")
            || self.how.finish_on.contains(&text);
        Ok(Step {
            message: Some(format!("{} got {text}", self.name)),
            done,
        })
    }
    fn pending_option(&self) -> bool {
        self.how.pending_option
    }
    fn step_kind(&self) -> StepKind {
        self.how.step_kind.unwrap_or(StepKind::Other)
    }
    fn matches_option(&self, raw: &str) -> bool {
        self.how.options.iter().any(|o| o.eq_ignore_ascii_case(raw))
    }
}

#[derive(Default)]
struct FakeHost {
    journal: Journal,
    with_steps: Vec<&'static str>,
    behaviour: Vec<(&'static str, Behaviour)>,
    dialogs: Vec<(&'static str, Result<bool, String>)>,
    objects: Vec<&'static str>,
}

impl FakeHost {
    fn new() -> Self {
        Self {
            with_steps: vec!["move", "line", "units"],
            ..Self::default()
        }
    }
    fn journal(&self) -> Vec<String> {
        self.journal.borrow().clone()
    }
}

impl Host for FakeHost {
    fn create(&mut self, entry: &Entry) -> Box<dyn Command> {
        self.journal
            .borrow_mut()
            .push(format!("create {}", entry.key));
        let how = self
            .behaviour
            .iter()
            .find(|(k, _)| *k == entry.key)
            .map(|(_, b)| b.clone())
            .unwrap_or_default();
        Box::new(Fake {
            name: entry.name.clone(),
            steps: self.has_steps(entry),
            journal: self.journal.clone(),
            how,
        })
    }
    fn has_steps(&self, entry: &Entry) -> bool {
        self.with_steps.contains(&entry.key.as_str())
    }
    fn open_dialog(&mut self, key: &str) -> Option<Result<bool, String>> {
        let found = self
            .dialogs
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, r)| r.clone());
        if found.is_some() {
            self.journal.borrow_mut().push(format!("dialog {key}"));
        }
        found
    }
    fn object_named(&self, raw: &str) -> bool {
        self.objects.contains(&raw)
    }
}

fn controller() -> Controller {
    Controller::new(Catalog::build(&HostFacts::default()))
}

#[test]
fn a_zero_step_command_executes_exactly_once_and_finishes() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    c.feed_line(&mut h, "  show  ").unwrap();
    assert_eq!(h.journal(), ["create show", "begin Show"]);
    assert!(c.active().is_none());
    assert_eq!(c.last_command(), Some("show"));
    assert_eq!(c.history(), ["Show: does a thing", "Show ran"]);
}

#[test]
fn a_command_with_steps_stays_active_and_takes_the_next_line() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.behaviour.push((
        "move",
        Behaviour {
            finish_on: vec!["4,5,6"],
            ..Behaviour::default()
        },
    ));
    c.feed_line(&mut h, "Move  1,2,3 ").unwrap();
    assert_eq!(h.journal(), ["create move", "feed Move \"1,2,3\""]);
    assert_eq!(c.prompt(), "Move prompt ");
    c.feed_line(&mut h, " 4,5,6").unwrap(); // the active command receives the raw line
    assert!(c.active().is_some());
    c.feed_line(&mut h, "4,5,6").unwrap();
    assert!(c.active().is_none());
    assert_eq!(c.prompt(), "");
}

#[test]
fn the_scripted_form_skips_the_dialog_and_the_plain_form_opens_it() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.dialogs.push(("units", Ok(true)));
    c.feed_line(&mut h, "-Units").unwrap();
    assert_eq!(h.journal(), ["create units", "begin Units"]);
    assert_eq!(c.last_command(), Some("units"));
    c.cancel();
    h.journal.borrow_mut().clear();
    c.feed_line(&mut h, "UNITS").unwrap();
    assert_eq!(h.journal(), ["dialog units"]);
    // MEASURED quirk: the dialog path stores the typed name, not the key.
    assert_eq!(c.last_command(), Some("UNITS"));
    assert!(c.active().is_none());
    // a lone '-' is not the scripted form
    c.feed_line(&mut h, "-").unwrap();
    assert_eq!(
        c.history().last().unwrap(),
        "Unknown command: '-'  (type Help)"
    );
}

#[test]
fn a_dialog_that_fails_falls_back_to_the_command_line_and_inline_rest_skips_it() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.dialogs.push(("units", Err("OSError('x')".into())));
    c.feed_line(&mut h, "Units").unwrap();
    assert_eq!(h.journal(), ["dialog units", "create units", "begin Units"]);
    assert_eq!(
        c.history()[0],
        "Units: the window could not open (OSError('x')); using the command line"
    );
    c.cancel();
    h.journal.borrow_mut().clear();
    h.dialogs[0].1 = Ok(true);
    c.feed_line(&mut h, "Units Inches").unwrap();
    assert_eq!(h.journal(), ["create units", "feed Units \"Inches\""]);
}

#[test]
fn alias_options_merge_with_the_typed_rest_and_feed_token_by_token() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.behaviour.push((
        "zoom",
        Behaviour {
            finish_on: vec!["never"],
            ..Behaviour::default()
        },
    ));
    c.feed_line(&mut h, "zsa").unwrap();
    assert_eq!(
        h.journal(),
        ["create zoom", "feed Zoom \"All\"", "feed Zoom \"Selected\""]
    );
    c.cancel();
    h.journal.borrow_mut().clear();
    c.feed_line(&mut h, "ZSA  Extra words ").unwrap();
    assert_eq!(
        h.journal(),
        [
            "create zoom",
            "feed Zoom \"All\"",
            "feed Zoom \"Selected Extra words\""
        ]
    );
    c.cancel();
    h.journal.borrow_mut().clear();
    c.feed_line(&mut h, "ZS Extra").unwrap();
    assert_eq!(h.journal(), ["create zoom", "feed Zoom \"Selected Extra\""]);
    // the lead token's message is logged before the last token is fed
    assert!(c.history().iter().any(|l| l == "Zoom got All"));
}

#[test]
fn a_lead_token_that_finishes_the_command_stops_the_macro() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.behaviour.push((
        "zoom",
        Behaviour {
            finish_on: vec!["All"],
            ..Behaviour::default()
        },
    ));
    h.with_steps.push("zoom");
    c.feed_line(&mut h, "ZEA").unwrap();
    assert_eq!(h.journal(), ["create zoom", "feed Zoom \"All\""]);
    assert!(c.active().is_none());
    assert_eq!(c.history().last().unwrap(), "Zoom got All");
}

#[test]
fn never_repeat_commands_keep_the_previous_repeat_target() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    c.feed_line(&mut h, "Move").unwrap();
    c.cancel();
    for name in ["Undo", "redo", "DELETE", "u"] {
        c.feed_line(&mut h, name).unwrap();
        c.cancel();
        assert_eq!(c.last_command(), Some("move"), "{name}");
    }
    c.feed_line(&mut h, "Show").unwrap();
    assert_eq!(c.last_command(), Some("show"));
}

#[test]
fn unknown_unbuilt_and_unavailable_commands_are_refused_by_name() {
    let mut c = Controller::new(Catalog::build(&HostFacts {
        failed_providers: vec![(Provider::Solid, "ImportError: OCP".into())],
        ..HostFacts::default()
    }));
    let mut h = FakeHost::new();
    c.feed_line(&mut h, "Show").unwrap();
    c.feed_line(&mut h, "Bogus thing").unwrap();
    c.feed_line(&mut h, "Break").unwrap();
    c.feed_line(&mut h, "P").unwrap();
    c.feed_line(&mut h, "filletedge 2").unwrap();
    assert_eq!(
        &c.history()[2..],
        [
            "Unknown command: 'Bogus'  (type Help)",
            "Break -> DeleteSubCrv is not implemented yet (the target command is not built)",
            "P -> Planar is not implemented yet (the target command is not built)",
            "FilletEdge is unavailable: ImportError: OCP",
        ]
    );
    assert_eq!(
        h.journal(),
        ["create show", "begin Show"],
        "nothing else was created"
    );
    assert_eq!(c.last_command(), Some("show"));
}

#[test]
fn a_nested_alias_runs_once_and_restores_the_outer_command_and_prompt() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    c.feed_line(&mut h, "Move").unwrap();
    let prompt = c.prompt();
    h.journal.borrow_mut().clear();
    c.feed_line(&mut h, "ze").unwrap();
    assert_eq!(h.journal(), ["create zoom", "feed Zoom \"Extents\""]);
    assert_eq!(c.active().unwrap().name(), "Move");
    assert_eq!(c.prompt(), prompt);
    assert_eq!(
        c.last_command(),
        Some("move"),
        "Enter still repeats the outer command"
    );
    // explicit quote nests any zero-step command; one with steps is the outer's input
    h.journal.borrow_mut().clear();
    c.feed_line(&mut h, "'Show").unwrap();
    c.feed_line(&mut h, "'Line").unwrap();
    assert_eq!(
        h.journal(),
        ["create show", "begin Show", "feed Move \"'Line\""]
    );
    // a non-nestable alias (M is `!`) is the outer's input
    h.journal.borrow_mut().clear();
    c.feed_line(&mut h, "M").unwrap();
    assert_eq!(h.journal(), ["feed Move \"M\""]);
}

#[test]
fn the_current_prompt_keeps_input_it_can_take() {
    let cases: Vec<(Behaviour, Vec<&'static str>)> = vec![
        (
            Behaviour {
                pending_option: true,
                ..Behaviour::default()
            },
            vec![],
        ),
        (
            Behaviour {
                step_kind: Some(StepKind::Text),
                ..Behaviour::default()
            },
            vec![],
        ),
        (
            Behaviour {
                step_kind: Some(StepKind::Name),
                ..Behaviour::default()
            },
            vec![],
        ),
        (
            Behaviour {
                step_kind: Some(StepKind::Selection),
                ..Behaviour::default()
            },
            vec!["ZE"],
        ),
        (
            Behaviour {
                options: vec!["ze"],
                ..Behaviour::default()
            },
            vec![],
        ),
    ];
    for (how, objects) in cases {
        let (mut c, mut h) = (controller(), FakeHost::new());
        h.behaviour.push(("move", how));
        h.objects = objects;
        c.feed_line(&mut h, "Move").unwrap();
        h.journal.borrow_mut().clear();
        c.feed_line(&mut h, "ZE").unwrap();
        assert_eq!(h.journal(), ["feed Move \"ZE\""]);
    }
    // a selection step with no object of that name lets the alias nest
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.behaviour.push((
        "move",
        Behaviour {
            step_kind: Some(StepKind::Selection),
            ..Behaviour::default()
        },
    ));
    c.feed_line(&mut h, "Move").unwrap();
    h.journal.borrow_mut().clear();
    c.feed_line(&mut h, "ZE").unwrap();
    assert_eq!(h.journal(), ["create zoom", "feed Zoom \"Extents\""]);
}

#[test]
fn a_nested_command_that_needs_more_input_is_not_left_running() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.behaviour.push((
        "zoom",
        Behaviour {
            begin_incomplete: true,
            ..Behaviour::default()
        },
    ));
    c.feed_line(&mut h, "Move").unwrap();
    c.feed_line(&mut h, "z").unwrap();
    assert_eq!(c.active().unwrap().name(), "Move");
    assert_eq!(
        c.history().last().unwrap(),
        "Zoom needs more input than a nested command can take; it was not run"
    );
}

#[test]
fn cancel_ends_the_active_command_and_clears_the_buffer() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    c.cancel();
    assert!(
        c.history().is_empty(),
        "cancel with nothing active says nothing"
    );
    c.feed_line(&mut h, "Move").unwrap();
    c.set_input_buffer("1,2");
    c.cancel();
    assert!(c.active().is_none());
    assert_eq!(c.input_buffer(), "");
    assert_eq!(c.history().last().unwrap(), "Move cancelled");
    assert_eq!(c.last_command(), Some("move"));
}

#[test]
fn failures_are_reported_like_the_python_host() {
    // an inline argument that raises ValueError: reported, nothing left running
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.behaviour.push((
        "move",
        Behaviour {
            fail_feed: Some(Failure::BadInput("nope".into())),
            ..Behaviour::default()
        },
    ));
    c.feed_line(&mut h, "Move 1").unwrap();
    assert!(c.active().is_none());
    assert_eq!(c.history().last().unwrap(), "Bad input: nope");
    // the active command raising anything else ends it with its repr
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.behaviour.push((
        "move",
        Behaviour {
            fail_feed: Some(Failure::Error("RuntimeError('x')".into())),
            ..Behaviour::default()
        },
    ));
    c.feed_line(&mut h, "Move").unwrap();
    c.feed_line(&mut h, "1").unwrap();
    assert!(c.active().is_none());
    assert_eq!(c.history().last().unwrap(), "Error: RuntimeError('x')");
    // `begin` is not guarded in Python: the failure propagates, the command stays
    let (mut c, mut h) = (controller(), FakeHost::new());
    h.behaviour.push((
        "show",
        Behaviour {
            fail_begin: Some(Failure::Error("E".into())),
            ..Behaviour::default()
        },
    ));
    assert_eq!(c.feed_line(&mut h, "Show"), Err(Failure::Error("E".into())));
    assert_eq!(c.active().unwrap().name(), "Show");
}

#[test]
fn empty_lines_do_nothing_and_history_keeps_the_newest_200() {
    let (mut c, mut h) = (controller(), FakeHost::new());
    c.feed_line(&mut h, "   ").unwrap();
    assert!(h.journal().is_empty() && c.history().is_empty());
    // 301 lines: an odd total, so a cap that trims late cannot land on 200 by chance
    for _ in 0..150 {
        c.feed_line(&mut h, "Show").unwrap();
    }
    c.feed_line(&mut h, "Bogus").unwrap();
    assert_eq!(c.history().len(), 200);
    assert_eq!(c.history()[0], "Show ran");
    assert_eq!(
        c.history().last().unwrap(),
        "Unknown command: 'Bogus'  (type Help)"
    );
}
