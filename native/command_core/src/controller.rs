//! Application command controller and nested sessions (#206).
//!
//! The policy of `narwhal3d/state.py`'s former `start_command`, `feed_line`,
//! `_run_nested` and `cancel`, as a returned-action state machine ([`Machine`]): the
//! scripted `-Name` form, alias inline options merged with the typed rest and fed
//! token by token, the never-repeat set, zero-step commands running exactly once,
//! nested zero-step commands that leave the outer command and its prompt untouched,
//! and cancellation. The host only performs each [`Action`] and reports an
//! [`Outcome`]; it never decides. Python drives it through `nc_controller_*`
//! (`src/controller_abi.rs`); [`Controller`] drives it over Rust [`Command`]s.
use crate::catalog::{Catalog, Entry, Executor};
use crate::protocol::strip;
use crate::text::repr;
use std::collections::VecDeque;

/// `state.NEVER_REPEAT`: these keep the PREVIOUS command as the repeat target.
/// MEASURED (options/general): the reference has a "Never repeat these commands"
/// list with undocumented defaults. OURS: the owner asked for Undo, Redo and Delete.
pub const NEVER_REPEAT: [&str; 3] = ["undo", "redo", "delete"];

/// What a command call returned: `(message, done)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub message: Option<String>,
    pub done: bool,
}

/// A command call that raised. `BadInput` is Python's `ValueError`; `Error` carries
/// the host's already formatted `repr` of any other exception.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    BadInput(String),
    Error(String),
}

/// The kind of the step a command is currently prompting for (`commands.TEXT`,
/// `commands.NAME`, a `SELECTION_KINDS` member, anything else, or past the end).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    Text,
    Name,
    Selection,
    Other,
    None,
}

/// Host facts for one nesting decision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateFacts {
    /// The active command has an option waiting for its value.
    pub pending_option: bool,
    /// The active step takes free text (`TEXT` or `NAME`).
    pub free_text: bool,
    /// The active step selects objects and an object has exactly this name.
    pub names_object: bool,
    /// The line matches one of the active command's options.
    pub option_match: bool,
    /// The candidate nested command declares steps.
    pub candidate_has_steps: bool,
}

/// One thing the host must do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Append a line to the command history.
    Log(String),
    /// Make this the Enter/Space repeat target.
    Repeat(String),
    /// Open the dialog registered for this key. Answer [`Outcome::Dialog`].
    Dialog(String),
    /// Make a fresh instance of `key` the active command, log `"<name>: <description>"`
    /// and clear the input buffer. `nested`: keep the current one to restore.
    Create {
        key: String,
        executor: Executor,
        nested: bool,
    },
    /// Call the active command's `begin`. Answer [`Outcome::Step`]; a raise is
    /// [`Outcome::Raised`] and propagates after the remaining actions.
    Begin,
    /// Call the active command's `feed`. Answer `Step` or `Failed`.
    Feed(String),
    /// Report [`GateFacts`] for this line and candidate key.
    Gate { raw: String, key: String },
    /// No active command; clear the input buffer.
    Clear,
    /// Restore the command a nested `Create` replaced.
    Restore,
    /// Nothing more for this request.
    Done,
}

/// The host's answer to the last action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Performed (every action that asks nothing).
    Ack,
    /// `Some(Ok(opened))`, `Some(Err(repr))` or `None` (no dialog registered).
    Dialog(Option<Result<bool, String>>),
    Step(Step),
    Failed(Failure),
    Gate(GateFacts),
    /// The action raised and the host will re-raise after draining.
    Raised,
}

/// The answer did not fit the action that asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtocolError;

#[derive(Debug)]
enum Stage {
    End,
    Dialog {
        entry: Entry,
        name: String,
        rest: String,
    },
    Lead {
        tokens: Vec<String>,
        next: usize,
        remainder: String,
    },
    Last,
    Active,
    Gate {
        explicit: bool,
        text: String,
        name: String,
        rest: Option<String>,
    },
}

/// One request (a line, a start or a cancel) as a resumable sequence of actions.
#[derive(Debug)]
pub struct Machine {
    queue: VecDeque<Action>,
    stage: Stage,
    nested: bool,
    /// The nested command was created and has not finished.
    nested_open: Option<String>,
    last: Option<Action>,
}

/// Python `str.split(None, 1)` on already stripped text.
fn split_first(text: &str) -> (&str, Option<&str>) {
    match text
        .char_indices()
        .find(|(_, c)| strip(c.encode_utf8(&mut [0; 4])).is_empty())
    {
        None => (text, None),
        Some((at, _)) => {
            let rest = strip(&text[at..]);
            (&text[..at], if rest.is_empty() { None } else { Some(rest) })
        }
    }
}

fn repeats(key: &str) -> bool {
    !NEVER_REPEAT.contains(&key)
}

impl Machine {
    fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            stage: Stage::End,
            nested: false,
            nested_open: None,
            last: None,
        }
    }

    /// `AppState.feed_line`: one submitted line; `active` is whether a command is.
    pub fn line(catalog: &Catalog, text: &str, active: bool) -> Self {
        let mut m = Self::new();
        if active {
            m.try_nest(catalog, text);
        } else {
            let text = strip(text);
            if !text.is_empty() {
                let (name, rest) = split_first(text);
                m.start(catalog, name, rest);
            }
        }
        m
    }

    /// `AppState.start_command(name, rest)`.
    pub fn start_command(catalog: &Catalog, name: &str, rest: Option<&str>) -> Self {
        let mut m = Self::new();
        m.start(catalog, name, rest);
        m
    }

    /// `AppState.cancel`: `active` is the active command's name, if any.
    pub fn cancel(active: Option<&str>) -> Self {
        let mut m = Self::new();
        if let Some(name) = active {
            m.queue.push_back(Action::Log(format!("{name} cancelled")));
            m.queue.push_back(Action::Clear);
        }
        m
    }

    /// The next action, given the outcome of the previous one (`Ack` for the first).
    pub fn next(&mut self, catalog: &Catalog, outcome: Outcome) -> Result<Action, ProtocolError> {
        if outcome == Outcome::Raised {
            return Ok(self.raised());
        }
        if !self.queue.is_empty() {
            if outcome != Outcome::Ack || self.asked() {
                return Err(ProtocolError);
            }
            return Ok(self.emit());
        }
        match (std::mem::replace(&mut self.stage, Stage::End), outcome) {
            (Stage::End, Outcome::Ack) if !self.asked() => {}
            (Stage::Dialog { entry, name, rest }, Outcome::Dialog(result)) => match result {
                Some(Ok(true)) => {
                    if repeats(&entry.key) && !self.nested {
                        self.queue.push_back(Action::Repeat(name));
                    }
                    self.finish();
                }
                Some(Err(error)) => {
                    self.queue.push_back(Action::Log(format!(
                        "{name}: the window could not open ({error}); using the command line"
                    )));
                    self.create(catalog, &entry, &name, &rest);
                }
                Some(Ok(false)) | None => self.create(catalog, &entry, &name, &rest),
            },
            (
                Stage::Lead {
                    tokens,
                    next,
                    remainder,
                },
                Outcome::Step(step),
            ) if !step.done => {
                if let Some(message) = step.message {
                    self.queue.push_back(Action::Log(message));
                }
                self.feed_lead(tokens, next, remainder);
            }
            (
                Stage::Lead { .. } | Stage::Last | Stage::Active,
                outcome @ (Outcome::Step(_) | Outcome::Failed(_)),
            ) => {
                self.settle(outcome);
                self.finish();
            }
            (
                Stage::Gate {
                    explicit,
                    text,
                    name,
                    rest,
                },
                Outcome::Gate(facts),
            ) => {
                let blocked = !explicit
                    && (facts.pending_option
                        || facts.free_text
                        || facts.names_object
                        || facts.option_match);
                if blocked || facts.candidate_has_steps {
                    self.feed_active(text);
                } else {
                    self.nested = true;
                    self.start(catalog, &name, rest.as_deref());
                }
            }
            (stage, _) => {
                // not an answer to the last action: nothing changes
                self.stage = stage;
                return Err(ProtocolError);
            }
        }
        Ok(self.emit())
    }

    fn asked(&self) -> bool {
        matches!(
            self.last,
            Some(Action::Dialog(_) | Action::Begin | Action::Feed(_) | Action::Gate { .. })
        )
    }

    fn emit(&mut self) -> Action {
        let action = self.queue.pop_front().unwrap_or(Action::Done);
        self.last = Some(action.clone());
        action
    }

    /// The host is re-raising: undo a half-run nested command, then stop.
    fn raised(&mut self) -> Action {
        // A raising Create left the outer command active: restore, say nothing.
        let created = !matches!(self.last, Some(Action::Create { .. }));
        self.queue.clear();
        self.stage = Stage::End;
        if let Some(name) = self.nested_open.take() {
            self.queue.push_back(Action::Restore);
            if created {
                self.queue.push_back(Action::Log(needs_more(&name)));
            }
        }
        self.emit()
    }

    /// A step, failure or begin result for the command being driven.
    fn settle(&mut self, outcome: Outcome) {
        let (message, done) = match outcome {
            Outcome::Step(step) => (step.message, step.done),
            Outcome::Failed(Failure::BadInput(e)) => (Some(format!("Bad input: {e}")), true),
            Outcome::Failed(Failure::Error(e)) => (Some(format!("Error: {e}")), true),
            _ => unreachable!("guarded by the caller"),
        };
        if let Some(message) = message {
            self.queue.push_back(Action::Log(message));
        }
        if done {
            self.queue.push_back(Action::Clear);
            if self.nested {
                self.nested_open = None;
                self.queue.push_back(Action::Restore);
            }
        }
    }

    fn finish(&mut self) {
        if let Some(name) = self.nested_open.take() {
            self.queue.push_back(Action::Restore);
            self.queue.push_back(Action::Log(needs_more(&name)));
        }
        self.stage = Stage::End;
    }

    fn feed_active(&mut self, text: String) {
        self.queue.push_back(Action::Feed(text));
        self.stage = Stage::Active;
    }

    /// `_run_nested`: does this line run a nestable zero-step command inside the
    /// active one? Otherwise the active command receives it.
    fn try_nest(&mut self, catalog: &Catalog, text: &str) {
        let raw = strip(text);
        let explicit = raw.starts_with('\'');
        let unquoted = strip(raw.trim_start_matches('\''));
        if unquoted.is_empty() {
            return self.feed_active(text.to_owned());
        }
        let (name, rest) = split_first(unquoted);
        let nestable_alias = catalog
            .resolve_alias(&name.to_lowercase())
            .is_some_and(|a| a.prefix.as_deref() == Some("'") && catalog.alias_implemented(a));
        let candidate = catalog
            .resolve(name)
            .filter(|e| !matches!(e.executor, Executor::Unavailable(_)));
        match candidate {
            Some(entry) if explicit || nestable_alias => {
                self.queue.push_back(Action::Gate {
                    raw: raw.to_owned(),
                    key: entry.key.clone(),
                });
                self.stage = Stage::Gate {
                    explicit,
                    text: text.to_owned(),
                    name: name.to_owned(),
                    rest: rest.map(str::to_owned),
                };
            }
            _ => self.feed_active(text.to_owned()),
        }
    }

    /// `start_command`.
    fn start(&mut self, catalog: &Catalog, name: &str, rest: Option<&str>) {
        let scripted = name.starts_with('-') && name.chars().count() > 1;
        let name = if scripted { &name[1..] } else { name };
        let Some(entry) = catalog.resolve(name).cloned() else {
            let line = catalog
                .alias_message(name)
                .unwrap_or_else(|| format!("Unknown command: {}  (type Help)", repr(name)));
            self.queue.push_back(Action::Log(line));
            return self.finish();
        };
        // OURS: a catalogued command whose module did not load is refused by name.
        if let Executor::Unavailable(reason) = &entry.executor {
            self.queue.push_back(Action::Log(format!(
                "{} is unavailable: {}",
                entry.name, reason
            )));
            return self.finish();
        }
        let rest = strip(rest.unwrap_or("")).to_owned();
        if !scripted && rest.is_empty() {
            self.queue.push_back(Action::Dialog(entry.key.clone()));
            self.stage = Stage::Dialog {
                entry,
                name: name.to_owned(),
                rest,
            };
            return;
        }
        self.create(catalog, &entry, name, &rest);
    }

    fn create(&mut self, catalog: &Catalog, entry: &Entry, name: &str, rest: &str) {
        let alias_opts = catalog.alias_inline_options(name);
        let alias_opts = strip(&alias_opts).to_owned();
        let rest = match (alias_opts.is_empty(), rest.is_empty()) {
            (false, false) => format!("{alias_opts} {rest}"),
            (false, true) => alias_opts.clone(),
            _ => rest.to_owned(),
        };
        self.queue.push_back(Action::Create {
            key: entry.key.clone(),
            executor: entry.executor.clone(),
            nested: self.nested,
        });
        if self.nested {
            self.nested_open = Some(entry.name.clone());
        }
        if repeats(&entry.key) && !self.nested {
            self.queue.push_back(Action::Repeat(entry.key.clone()));
        }
        if rest.is_empty() {
            // zero-step commands run immediately on the naming Enter
            self.queue.push_back(Action::Begin);
            self.stage = Stage::Last;
            return;
        }
        // An alias macro is a sequence of tokens answered in turn: every option but
        // the last is fed alone, then the last with the typed remainder.
        let tokens: Vec<String> = alias_opts
            .split(|c: char| strip(c.encode_utf8(&mut [0; 4])).is_empty())
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect();
        let lead = tokens[..tokens.len().saturating_sub(1)].to_vec();
        let skip = lead.join(" ").chars().count();
        let remainder = strip(&rest.chars().skip(skip).collect::<String>()).to_owned();
        self.feed_lead(lead, 0, remainder);
    }

    fn feed_lead(&mut self, tokens: Vec<String>, next: usize, remainder: String) {
        match tokens.get(next) {
            Some(token) => {
                self.queue.push_back(Action::Feed(token.clone()));
                self.stage = Stage::Lead {
                    tokens,
                    next: next + 1,
                    remainder,
                };
            }
            None => {
                self.queue.push_back(Action::Feed(remainder));
                self.stage = Stage::Last;
            }
        }
    }
}

fn needs_more(name: &str) -> String {
    format!("{name} needs more input than a nested command can take; it was not run")
}

/// One running command instance (a deep copy of a registry prototype).
pub trait Command {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn prompt(&self) -> String;
    /// `Command.begin(ctx)`: the naming Enter. A zero-step command runs here.
    fn begin(&mut self) -> Result<Step, Failure>;
    /// `Command.feed(text, ctx)`.
    fn feed(&mut self, text: &str) -> Result<Step, Failure>;
    /// `pending_option is not None`: an option is waiting for its value.
    fn pending_option(&self) -> bool {
        false
    }
    fn step_kind(&self) -> StepKind {
        StepKind::None
    }
    /// `options.match(raw, outer.options, outer.opt).status != NONE`.
    fn matches_option(&self, _raw: &str) -> bool {
        false
    }
}

/// The application side [`Controller`] drives.
pub trait Host {
    /// A fresh command instance for a resolved, available entry, built for exactly
    /// `entry.executor`.
    fn create(&mut self, entry: &Entry) -> Box<dyn Command>;
    /// Whether the entry's command declares steps (`cls.steps` is truthy).
    fn has_steps(&self, entry: &Entry) -> bool;
    /// A dialog registered for `key`: `None` when there is none, else the opener's
    /// result (`Ok(opened)` or `Err(repr of the exception)`).
    fn open_dialog(&mut self, _key: &str) -> Option<Result<bool, String>> {
        None
    }
    /// `ctx.object_by_name(raw) is not None`.
    fn object_named(&self, _raw: &str) -> bool {
        false
    }
}

/// Performs [`Machine`] actions over Rust [`Command`]s: the same host role Python's
/// `AppState._drive` plays, so these tests exercise the shipped policy.
pub struct Controller {
    catalog: Catalog,
    active: Option<Box<dyn Command>>,
    outer: Option<Box<dyn Command>>,
    last_command: Option<String>,
    input_buffer: String,
    history: Vec<String>,
}

impl Controller {
    pub fn new(catalog: Catalog) -> Self {
        Self {
            catalog,
            active: None,
            outer: None,
            last_command: None,
            input_buffer: String::new(),
            history: Vec::new(),
        }
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub fn active(&self) -> Option<&dyn Command> {
        self.active.as_deref()
    }

    /// The Enter/Space repeat target.
    pub fn last_command(&self) -> Option<&str> {
        self.last_command.as_deref()
    }

    pub fn input_buffer(&self) -> &str {
        &self.input_buffer
    }

    pub fn set_input_buffer(&mut self, text: &str) {
        self.input_buffer = text.to_owned();
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// `AppState.prompt`.
    pub fn prompt(&self) -> String {
        self.active
            .as_ref()
            .map(|c| c.prompt() + " ")
            .unwrap_or_default()
    }

    fn log(&mut self, line: String) {
        self.history.push(line);
        if self.history.len() > 200 {
            let excess = self.history.len() - 200;
            self.history.drain(..excess);
        }
    }

    /// `AppState.start_command`. `Err` only when `begin` itself raised: Python does
    /// not catch that, so the command stays active and the failure propagates.
    pub fn start_command(
        &mut self,
        host: &mut dyn Host,
        name: &str,
        rest: Option<&str>,
    ) -> Result<(), Failure> {
        let machine = Machine::start_command(&self.catalog, name, rest);
        self.drive(host, machine)
    }

    /// `AppState.feed_line`: one submitted line. `Err` as for [`Self::start_command`].
    pub fn feed_line(&mut self, host: &mut dyn Host, text: &str) -> Result<(), Failure> {
        let machine = Machine::line(&self.catalog, text, self.active.is_some());
        self.drive(host, machine)
    }

    /// `AppState.cancel`.
    pub fn cancel(&mut self) {
        let name = self.active.as_ref().map(|c| c.name().to_owned());
        let machine = Machine::cancel(name.as_deref());
        struct NoHost;
        impl Host for NoHost {
            fn create(&mut self, _: &Entry) -> Box<dyn Command> {
                unreachable!("cancel creates nothing")
            }
            fn has_steps(&self, _: &Entry) -> bool {
                false
            }
        }
        let _ = self.drive(&mut NoHost, machine);
    }

    fn drive(&mut self, host: &mut dyn Host, mut machine: Machine) -> Result<(), Failure> {
        let mut outcome = Outcome::Ack;
        let mut raised = None;
        loop {
            let action = machine
                .next(&self.catalog, outcome)
                .expect("the driver answers every action as asked");
            outcome = Outcome::Ack;
            match action {
                Action::Done => break,
                Action::Log(line) => self.log(line),
                Action::Repeat(key) => self.last_command = Some(key),
                Action::Dialog(key) => outcome = Outcome::Dialog(host.open_dialog(&key)),
                Action::Create { key, nested, .. } => {
                    let entry = self.catalog.get(&key).expect("catalogued").clone();
                    let command = host.create(&entry);
                    let replaced = self.active.replace(command);
                    if nested {
                        self.outer = replaced;
                    }
                    self.input_buffer.clear();
                    let active = self.active.as_ref().expect("just created");
                    let line = format!("{}: {}", active.name(), active.description());
                    self.log(line);
                }
                Action::Begin => match self.active.as_mut().expect("created").begin() {
                    Ok(step) => outcome = Outcome::Step(step),
                    Err(failure) => {
                        raised = Some(failure);
                        outcome = Outcome::Raised;
                    }
                },
                Action::Feed(text) => {
                    outcome = match self.active.as_mut().expect("active").feed(&text) {
                        Ok(step) => Outcome::Step(step),
                        Err(failure) => Outcome::Failed(failure),
                    }
                }
                Action::Gate { raw, key } => {
                    let outer = self.active.as_ref().expect("active");
                    let entry = self.catalog.get(&key).expect("catalogued");
                    let kind = outer.step_kind();
                    outcome = Outcome::Gate(GateFacts {
                        pending_option: outer.pending_option(),
                        free_text: matches!(kind, StepKind::Text | StepKind::Name),
                        names_object: kind == StepKind::Selection && host.object_named(&raw),
                        option_match: outer.matches_option(&raw),
                        candidate_has_steps: host.has_steps(entry),
                    });
                }
                Action::Clear => {
                    self.active = None;
                    self.input_buffer.clear();
                }
                Action::Restore => self.active = self.outer.take(),
            }
        }
        raised.map_or(Ok(()), Err)
    }
}
