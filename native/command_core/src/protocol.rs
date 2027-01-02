//! The base command protocol (#205): `Command.begin`, `feed`/`_feed` and the
//! option framework, ported from `narwhal3d/commands.py` and `options.py`.
//!
//! MEASURED behaviour is reproduced from those sources: option matching versus
//! numeric input (`2` is a radius, `2P` the option), pending option values, fixed
//! and variable steps, selection steps (confirm versus "Nothing selected"), empty
//! Enter cancelling a fixed step, invalid input re-prompting, zero-step commands and
//! unknown options. Command-specific hooks are NOT ported: `on_mode` keeps the base
//! "not implemented yet" answer, `on_option_set`/`on_point`/`_enter_default` have
//! their base behaviour, and `execute` becomes an effect the host must acknowledge.
//! A descriptor cannot request a hook this module does not implement.
//!
//! No document, selection or Undo state lives here; the selection is an input.
use crate::text;
use narwhal_pure_core::options_owned::{self as owned, EnumStatus, Name, Query, ResolveStatus};
use narwhal_pure_core::options_prompt;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    Point,
    Number,
    Distance,
    Text,
    Name,
    Objects,
    ObjectsMulti,
    /// A typed number (a signed distance) or a point, kept AS a point (MEASURED:
    /// `MoveCmd._parse_distance` under Vertical); a click is a point.
    DistanceOrPoint,
}

impl StepKind {
    fn selection(self) -> bool {
        matches!(self, Self::Objects | Self::ObjectsMulti)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum OptionKind {
    Mode,
    Toggle,
    Enum(Vec<String>),
    NumberValue,
    TextValue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Number(f64),
    Text(String),
}

/// An implemented MODE option that re-kinds the LAST step (MEASURED: `MoveCmd.on_mode`
/// "Vertical" turns "Point to move to:" into a distance) and answers with `message`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModeSwitch {
    pub option: String,
    pub last_step: StepKind,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OptionSpec {
    pub name: String,
    pub kind: OptionKind,
    /// Starting value; `None` for MODE options and for value options with no default.
    pub default: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Descriptor {
    pub name: String,
    pub steps: Vec<(String, StepKind)>,
    pub variable_points: bool,
    pub options: Vec<OptionSpec>,
    /// Leading NAME/selection steps the current selection may fill at `begin`.
    pub preselect_names: usize,
    pub cancel_on_empty_set: bool,
    pub silent_empty_cancel: bool,
    /// Implemented MODE options; every other MODE refuses as "not implemented yet".
    pub mode_switches: Vec<ModeSwitch>,
    /// Per-step option visibility: `step_options[s]` lists, in prompt order, the indices into
    /// `options` shown (and offered for completion) at step `s`. Empty, or a step past the end,
    /// shows every option in declaration order, so commands without the rule are unchanged.
    pub step_options: Vec<Vec<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescriptorError {
    /// Option names must be non-empty ASCII so case folding is exactly Python's.
    OptionName,
    /// A default whose type does not fit its option kind.
    Default,
    /// A `step_options` entry naming an option that does not exist, twice, or for a step that
    /// does not exist.
    StepOptions,
    /// Too many options/steps for the bounded engine.
    Bounds,
}

impl Descriptor {
    pub fn validate(&self) -> Result<(), DescriptorError> {
        if self.options.len() > 256 || self.steps.len() > 64 || self.name.len() > 256 {
            return Err(DescriptorError::Bounds);
        }
        if self.step_options.len() > self.steps.len() {
            return Err(DescriptorError::StepOptions);
        }
        for shown in &self.step_options {
            let mut seen = vec![false; self.options.len()];
            for &i in shown {
                if i >= self.options.len() || std::mem::replace(&mut seen[i], true) {
                    return Err(DescriptorError::StepOptions);
                }
            }
        }
        for o in &self.options {
            if o.name.is_empty() || !o.name.is_ascii() || o.name.len() > 256 {
                return Err(DescriptorError::OptionName);
            }
            let fits = match (&o.kind, &o.default) {
                (OptionKind::Mode, None) => true,
                (OptionKind::Mode, Some(_)) => false,
                (_, None) => true,
                (OptionKind::Toggle, Some(Value::Bool(_))) => true,
                (OptionKind::Enum(c), Some(Value::Text(t))) => c.contains(t),
                (OptionKind::NumberValue, Some(Value::Number(v))) => v.is_finite(),
                (OptionKind::TextValue, Some(Value::Text(_))) => true,
                _ => false,
            };
            if !fits {
                return Err(DescriptorError::Default);
            }
            if let OptionKind::Enum(choices) = &o.kind {
                if choices.is_empty() || choices.iter().any(|c| !c.is_ascii() || c.is_empty()) {
                    return Err(DescriptorError::OptionName);
                }
            }
        }
        Ok(())
    }
}

/// Commands whose later selection steps may take an object an earlier step took.
/// OURS: Trim's cutting objects may also be the objects trimmed; Fillet and Chamfer
/// take two picks on one polyline to round or bevel its corner. MEASURED (reference help,
/// commands/booleansplit.htm): BooleanSplit's cutting objects may be the objects to split.
pub const PICK_REUSE_ALLOWED: &[&str] = &["Trim", "Fillet", "Chamfer", "BooleanSplit"];

#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Point([f64; 3]),
    Number(f64),
    Text(String),
    Names(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlane {
    pub origin: [f64; 3],
    pub x: [f64; 3],
    pub y: [f64; 3],
    pub z: [f64; 3],
}

impl CPlane {
    pub const WORLD_TOP: Self = Self {
        origin: [0.0; 3],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 1.0, 0.0],
        z: [0.0, 0.0, 1.0],
    };

    /// `cplane.CPlane.to_world`, with Python's exact evaluation order.
    pub fn to_world(&self, u: f64, v: f64, w: f64) -> [f64; 3] {
        let (o, x, y, z) = (self.origin, self.x, self.y, self.z);
        [
            o[0] + x[0] * u + y[0] * v + z[0] * w,
            o[1] + x[1] * u + y[1] * v + z[1] * w,
            o[2] + x[2] * u + y[2] * v + z[2] * w,
        ]
    }

    /// `cplane.CPlane.from_world`, with Python's exact evaluation order.
    pub fn from_world(&self, point: [f64; 3]) -> [f64; 3] {
        let d = [
            point[0] - self.origin[0],
            point[1] - self.origin[1],
            point[2] - self.origin[2],
        ];
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        [dot(d, self.x), dot(d, self.y), dot(d, self.z)]
    }

    /// `cplane.CPlane.vector_to_world`.
    pub fn vector_to_world(&self, u: f64, v: f64, w: f64) -> [f64; 3] {
        let (x, y, z) = (self.x, self.y, self.z);
        [
            x[0] * u + y[0] * v + z[0] * w,
            x[1] * u + y[1] * v + z[1] * w,
            x[2] * u + y[2] * v + z[2] * w,
        ]
    }
}

/// Host facts at the time of one input. The selection is object names, the same
/// strings the Python protocol stores (stable IDs replace them with #207/#234).
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    pub cplane: CPlane,
    pub model_unit: &'a str,
    pub selection: &'a [String],
}

impl Default for Context<'_> {
    fn default() -> Self {
        Self {
            cplane: CPlane::WORLD_TOP,
            model_unit: "Millimeters",
            selection: &[],
        }
    }
}

/// What the host must do after a protocol step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Keep prompting.
    Continue,
    /// Run the command with the collected arguments (an acknowledged effect).
    Execute,
    /// The command is over without executing (cancel, unknown option, ...).
    Finish,
    /// The command completed cleanly without emitting a document effect.
    Done,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub message: Option<String>,
    pub next: Next,
    /// The host must clear the viewport selection (`ctx.select_by_names([])`).
    pub clear_selection: bool,
}

impl Step {
    pub(crate) fn stay(message: Option<String>) -> Self {
        Self {
            message,
            next: Next::Continue,
            clear_selection: false,
        }
    }
    pub(crate) fn finish(message: Option<String>) -> Self {
        Self {
            message,
            next: Next::Finish,
            clear_selection: false,
        }
    }
    pub(crate) fn done(message: Option<String>) -> Self {
        Self {
            message,
            next: Next::Done,
            clear_selection: false,
        }
    }
    pub(crate) fn execute() -> Self {
        Self {
            message: None,
            next: Next::Execute,
            clear_selection: false,
        }
    }
}

/// Option event emitted by `Protocol::feed_text_with_option_event` so command-specific
/// hooks (`on_option_set`, `on_mode`) can react without duplicating option parsing.
#[derive(Clone, Debug, PartialEq)]
pub enum OptionEvent {
    Set(String, Value),
    Mode(String),
}

/// The protocol state of one command instance (`Command.__init__` fields).
#[derive(Clone, Debug, PartialEq)]
pub struct Protocol {
    desc: Arc<Descriptor>,
    /// Instance-overridden steps (e.g. Circle's 2Point/3Point or Diameter label), when
    /// different from `desc.steps`.
    steps: Option<Vec<(String, StepKind)>>,
    pub args: Vec<Arg>,
    pub step_index: usize,
    values: Vec<Option<Value>>,
    pending_option: Option<usize>,
    mode: Option<usize>,
    pending_multi: Vec<String>,
    /// The last step's kind after an implemented mode switch.
    last_step_kind: Option<StepKind>,
    /// This instance's shown options, in place of `desc.step_options`.
    shown: Option<Vec<usize>>,
}

/// Python `str.strip()` whitespace: Unicode White_Space plus U+001C..U+001F.
pub fn strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// OURS (owner decision 2026-12-29): a prompt that takes a free-text NAME (an object,
/// layer, group, block, named view/CPlane/position, layer state, key or text). There a
/// typed single letter or word IS the name, never an option's activation letter or an
/// abbreviation: options are chosen by clicking, `Option=value`, or the full option word.
/// Read from the prompt's own words (before its ` ( options )` list): `name`/`names`/`key`
/// as a word, or a prompt that is a text answer (`Text:`, `New text <…>:`).
pub fn free_name_prompt(prompt: &str) -> bool {
    let base = strip(prompt.split(" ( ").next().unwrap_or(prompt));
    let words: Vec<&str> = base
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let first_text = words
        .first()
        .is_some_and(|w| w.eq_ignore_ascii_case("text"))
        && words.get(1).is_none_or(|w| w.eq_ignore_ascii_case("key"));
    let new_text = words.len() >= 2
        && words[0].eq_ignore_ascii_case("new")
        && words[1].eq_ignore_ascii_case("text");
    first_text
        || new_text
        || words.iter().any(|w| {
            ["name", "names", "key"]
                .iter()
                .any(|k| w.eq_ignore_ascii_case(k))
        })
}

fn ascii_name(name: &str) -> Name {
    let original: Vec<u32> = name.chars().map(u32::from).collect();
    let folded: Vec<u32> = name.to_ascii_lowercase().chars().map(u32::from).collect();
    let per_char = folded.iter().map(|c| vec![*c]).collect();
    let alphabetic = name.chars().map(|c| c.is_ascii_alphabetic()).collect();
    Name::new(original, folded, per_char, alphabetic).expect("parallel ASCII vectors")
}

fn query(text: &str) -> Option<Query> {
    let folded: Vec<u32> = text.to_lowercase().chars().map(u32::from).collect();
    let n = text.chars().count();
    // Only ASCII option names exist, so a non-ASCII digit cannot prefix-match one
    // either way; ASCII `isdigit` is therefore equivalent for resolution.
    let digit = !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    Query::new(folded, n, digit).ok()
}

fn parse_bool(text: &str) -> Option<bool> {
    match strip(text).to_lowercase().as_str() {
        "yes" | "y" | "on" | "true" | "1" => Some(true),
        "no" | "n" | "off" | "false" | "0" => Some(false),
        _ => None,
    }
}

fn format_value(v: &Value) -> String {
    match v {
        Value::Bool(true) => "Yes".into(),
        Value::Bool(false) => "No".into(),
        Value::Number(n) => text::format_g(*n),
        Value::Text(t) => t.clone(),
    }
}

pub(crate) enum OptionHit {
    None,
    Message(String),
    Set(usize, Value),
    NeedsValue(usize),
    Branch(usize),
}

impl Protocol {
    pub fn new(desc: Arc<Descriptor>) -> Self {
        let values = desc
            .options
            .iter()
            .map(|o| {
                if o.kind == OptionKind::Mode {
                    None
                } else {
                    o.default.clone()
                }
            })
            .collect();
        Self {
            desc,
            steps: None,
            args: Vec::new(),
            step_index: 0,
            values,
            pending_option: None,
            mode: None,
            pending_multi: Vec::new(),
            last_step_kind: None,
            shown: None,
        }
    }

    /// Show only these options from now on, whatever the steps are.
    pub(crate) fn show_options(&mut self, shown: Vec<usize>) {
        self.shown = Some(shown);
    }

    pub fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    pub(crate) fn active_steps(&self) -> &[(String, StepKind)] {
        self.steps.as_deref().unwrap_or(&self.desc.steps)
    }

    /// Replace this instance's steps (clearing back to `None` when equal to `desc.steps`).
    pub fn set_steps(&mut self, steps: Vec<(String, StepKind)>) {
        if steps == self.desc.steps {
            self.steps = None;
        } else {
            self.steps = Some(steps);
        }
    }

    /// Restore this instance's steps to `desc.steps`.
    pub fn reset_steps(&mut self) {
        self.steps = None;
    }

    /// Update the prompt label of step `index`, keeping its `StepKind`.
    pub fn set_step_label(&mut self, index: usize, label: String) {
        let mut steps = self.active_steps().to_vec();
        if let Some(slot) = steps.get_mut(index) {
            slot.0 = label;
            self.set_steps(steps);
        }
    }

    /// Set an option's stored value by name.
    pub fn set_option_value(&mut self, name: &str, value: Value) {
        if let Some(i) = self.desc.options.iter().position(|o| o.name == name) {
            self.values[i] = Some(value);
        }
    }

    /// Whether a value sub-prompt is currently open.
    pub fn has_pending_option(&self) -> bool {
        self.pending_option.is_some()
    }

    /// True when `line` matches any option (including errors/ambiguity), mirroring
    /// `opts.match(raw, self.options, self.opt).status != opts.NONE`.
    pub fn matches_any_option(&self, line: &str) -> bool {
        !matches!(self.match_option(line), OptionHit::None)
    }

    /// Replace the active descriptor while preserving collected args and step state
    /// (used when a command toggles an option/step label in place, such as Cylinder's
    /// Radius <-> Diameter mode).
    pub fn set_descriptor(&mut self, desc: Arc<Descriptor>) {
        debug_assert_eq!(self.desc.steps.len(), desc.steps.len());
        debug_assert_eq!(self.desc.options.len(), desc.options.len());
        self.desc = desc;
    }

    /// Advance the current step directly with a pre-resolved argument (such as a
    /// sticky default accepted by Enter).
    pub fn advance_arg(&mut self, arg: Arg) -> Step {
        self.advance(arg)
    }

    /// This instance's active steps (the descriptor's, or an override such as
    /// `Move Normal`'s replaced tail).
    pub fn steps(&self) -> &[(String, StepKind)] {
        self.active_steps()
    }

    /// Replace steps from `from` onward (e.g. `Move Normal` replacing `steps[1:]`).
    pub fn replace_steps_from(&mut self, from: usize, tail: Vec<(String, StepKind)>) {
        let mut steps = self.active_steps().to_vec();
        steps.truncate(from);
        steps.extend(tail);
        self.set_steps(steps);
    }

    /// If `line` is handled by option matching (pending option value, toggle/value set,
    /// mode branch, ambiguity, or option error), apply it and return `Some(step)`.
    pub fn try_feed_option(&mut self, line: &str, ctx: &Context) -> Option<Step> {
        let text = strip(line);
        let handled = self.pending_option.is_some()
            || (!self.desc.options.is_empty()
                && !text.is_empty()
                && !self.numeric_input_wins(text, ctx)
                && !matches!(self.match_option(text), OptionHit::None));
        handled.then(|| self.feed_text(line, ctx))
    }

    pub fn option_value(&self, name: &str) -> Option<&Value> {
        let i = self.desc.options.iter().position(|o| o.name == name)?;
        self.values[i].as_ref()
    }

    pub(crate) fn set_option_value_at(&mut self, index: usize, value: Value) {
        if let Some(slot) = self.values.get_mut(index) {
            *slot = Some(value);
        }
    }

    pub(crate) fn pending_option(&self) -> Option<usize> {
        self.pending_option
    }

    pub(crate) fn set_pending_option(&mut self, index: Option<usize>) {
        self.pending_option = index;
    }

    pub fn pending_multi(&self) -> &[String] {
        &self.pending_multi
    }

    pub fn extend_pending_multi(&mut self, names: &[String]) {
        self.pending_multi.extend(names.iter().cloned());
    }

    /// Takes the last name typed into the object set (Join's Undo option).
    pub fn pop_pending_multi(&mut self) -> Option<String> {
        self.pending_multi.pop()
    }

    pub(crate) fn clear_pending_multi(&mut self) {
        self.pending_multi.clear();
    }

    pub fn finish_pending_multi(&mut self) {
        let names = std::mem::take(&mut self.pending_multi);
        self.args = vec![Arg::Names(names)];
        self.step_index = self.desc.steps.len();
    }

    /// True when `line` matches an option in `feed_text` (including ambiguity or
    /// invalid value messages), matching Python's `opts.match(...).status != NONE`.
    pub fn matches_option(&self, line: &str, ctx: &Context) -> bool {
        let text = strip(line);
        if self.pending_option.is_some()
            || self.desc.options.is_empty()
            || text.is_empty()
            || self.numeric_input_wins(text, ctx)
        {
            return false;
        }
        !matches!(self.match_option(text), OptionHit::None)
    }

    /// The last successful MODE option (`active_modes`), if any.
    pub fn active_mode(&self) -> Option<&str> {
        self.mode.map(|i| self.desc.options[i].name.as_str())
    }

    /// The option indices shown at the current step, in prompt order.
    fn visible_options(&self) -> Vec<usize> {
        if let Some(shown) = &self.shown {
            return shown.clone();
        }
        // MEASURED (`CircleCmd._visible_options`): per-step narrowing applies only while
        // the instance still uses the command's default steps.
        if self.steps.is_some() {
            return (0..self.desc.options.len()).collect();
        }
        match self.desc.step_options.get(self.step_index) {
            Some(shown) if !self.desc.step_options.is_empty() => shown.clone(),
            _ => (0..self.desc.options.len()).collect(),
        }
    }

    fn format_option(&self, i: usize) -> String {
        let o = &self.desc.options[i];
        match (&o.kind, &self.values[i]) {
            (OptionKind::Mode, _) | (_, None) => o.name.clone(),
            (_, Some(v)) => format!("{}={}", o.name, format_value(v)),
        }
    }

    /// The prompt line (`Command.prompt`), assembled by the pure-core prompt engine.
    pub fn prompt(&self) -> String {
        self.prompt_with_base(None)
    }

    /// `prompt`, with `base` replacing the current step's prompt text (a command hook
    /// such as Line's "Middle of line"); a pending option sub-prompt still wins.
    pub fn prompt_with_base(&self, base: Option<&str>) -> String {
        self.prompt_with_base_and_options(base, None)
    }

    /// `prompt_with_base`, optionally overriding which option indices are formatted.
    pub(crate) fn prompt_with_base_and_options(
        &self,
        base: Option<&str>,
        shown_override: Option<&[usize]>,
    ) -> String {
        let cps = |s: &str| s.chars().map(u32::from).collect::<Vec<u32>>();
        let join = |segments: Vec<options_prompt::Segment>| {
            segments
                .iter()
                .flat_map(|s| s.text.iter().filter_map(|c| char::from_u32(*c)))
                .collect::<String>()
        };
        if let Some(i) = self.pending_option {
            let o = &self.desc.options[i];
            // NEW: measured V8 Shell value prompt, including the current default.
            if self.desc.name == "Shell" && o.name == "Thickness" {
                if let Some(Value::Number(t)) = self.option_value("Thickness") {
                    return format!("Thickness <{t:.3}>:");
                }
            }
            // The current value is the default an Enter keeps ("<name> unchanged").
            let ask = match &self.values[i] {
                Some(v) => format!("{} <{}>", o.name, format_value(v)),
                None => o.name.clone(),
            };
            return match &o.kind {
                OptionKind::Enum(choices) => {
                    let fields: Vec<Vec<u32>> = choices.iter().map(|c| cps(c)).collect();
                    options_prompt::assemble(&cps(&ask), &fields, 1)
                        .map(join)
                        .unwrap_or_default()
                }
                _ => format!("{ask}:"),
            };
        }
        let base = if let Some(base) = base {
            base.to_owned()
        } else if self.desc.variable_points {
            format!("{} Point {}:", self.desc.name, self.args.len() + 1)
        } else if let Some((prompt, _)) = self.active_steps().get(self.step_index) {
            prompt.clone()
        } else {
            return String::new();
        };
        let shown = match shown_override {
            Some(indices) => indices.to_vec(),
            None => self.visible_options(),
        };
        let fields: Vec<Vec<u32>> = shown
            .into_iter()
            .map(|i| cps(&self.format_option(i)))
            .collect();
        options_prompt::assemble(&cps(&base), &fields, 0)
            .map(join)
            .unwrap_or_default()
    }

    /// The kind of the step being prompted for (`None` past the last step). Hosts use
    /// it to route a viewport click: a point, or an object for a selection step.
    pub fn current_kind(&self) -> Option<StepKind> {
        self.kind()
    }

    /// The step being prompted for takes a free-text name (`free_name_prompt`).
    pub fn at_free_name_step(&self) -> bool {
        let Some(kind) = self.kind() else {
            return false;
        };
        !matches!(
            kind,
            StepKind::Point | StepKind::Number | StepKind::Distance | StepKind::DistanceOrPoint
        ) && self
            .active_steps()
            .get(self.step_index)
            .is_some_and(|s| free_name_prompt(&s.0))
    }

    fn kind(&self) -> Option<StepKind> {
        let steps = self.active_steps();
        let kind = steps.get(self.step_index).map(|s| s.1)?;
        Some(match self.last_step_kind {
            Some(k) if self.step_index + 1 == steps.len() => k,
            _ => kind,
        })
    }

    pub(crate) fn coerce(&self, i: usize, raw: &str) -> Result<Value, String> {
        let o = &self.desc.options[i];
        let t = strip(raw);
        let r = || text::repr(t);
        match &o.kind {
            OptionKind::Toggle => parse_bool(t)
                .map(Value::Bool)
                .ok_or_else(|| format!("{} expects Yes or No (got {})", o.name, r())),
            OptionKind::Enum(choices) => {
                let names: Vec<Name> = choices.iter().map(|c| ascii_name(c)).collect();
                let q = query(t).ok_or_else(|| {
                    format!(
                        "{} must be one of {} (got {})",
                        o.name,
                        choices.join(", "),
                        r()
                    )
                })?;
                let hit = owned::resolve_enum(&names, &q).map_err(|_| {
                    format!(
                        "{} must be one of {} (got {})",
                        o.name,
                        choices.join(", "),
                        r()
                    )
                })?;
                let hits: Vec<&str> = hit
                    .choice_indices
                    .iter()
                    .map(|&k| choices[k].as_str())
                    .collect();
                match hit.status {
                    EnumStatus::Set => Ok(Value::Text(hits[0].to_owned())),
                    EnumStatus::Ambiguous => Err(format!(
                        "{}={} is ambiguous ({})",
                        o.name,
                        r(),
                        hits.join(", ")
                    )),
                    EnumStatus::None => Err(format!(
                        "{} must be one of {} (got {})",
                        o.name,
                        choices.join(", "),
                        r()
                    )),
                }
            }
            OptionKind::NumberValue => text::python_float(t)
                .map(Value::Number)
                .ok_or_else(|| format!("{} expects a number (got {})", o.name, r())),
            OptionKind::TextValue => Ok(Value::Text(t.to_owned())),
            OptionKind::Mode => Err(format!("{} takes no value", o.name)),
        }
    }

    /// `options.match`.
    pub(crate) fn match_option(&self, text: &str) -> OptionHit {
        let raw = strip(text);
        if self.desc.options.is_empty() || raw.is_empty() {
            return OptionHit::None;
        }
        let (name_part, sep, value_part) = match raw.find('=') {
            Some(at) => (strip(&raw[..at]), true, strip(&raw[at + 1..])),
            None => (raw, false, ""),
        };
        if name_part.is_empty() {
            return OptionHit::None;
        }
        // Completion follows the options shown at this step; a hidden option is still reached
        // by its full name (so its refusal is unchanged) but never by an abbreviation.
        let shown = self.visible_options();
        let names: Vec<Name> = shown
            .iter()
            .map(|&k| ascii_name(&self.desc.options[k].name))
            .collect();
        let Some(q) = query(name_part) else {
            return OptionHit::None;
        };
        // At a free-text name step only an option's full word is the option: a letter
        // or an abbreviation is the name being typed (`free_name_prompt`).
        if self.pending_option.is_none()
            && self.at_free_name_step()
            && !self
                .desc
                .options
                .iter()
                .any(|o| o.name.eq_ignore_ascii_case(name_part))
        {
            return OptionHit::None;
        }
        let Ok(hit) = owned::resolve(&names, &q) else {
            return OptionHit::None;
        };
        let hidden_exact = || {
            (0..self.desc.options.len()).find(|k| {
                !shown.contains(k) && self.desc.options[*k].name.eq_ignore_ascii_case(name_part)
            })
        };
        let i = match hit.status {
            ResolveStatus::None => match hidden_exact() {
                Some(k) => k,
                None => return OptionHit::None,
            },
            ResolveStatus::Ambiguous => {
                let list: Vec<&str> = hit
                    .option_indices
                    .iter()
                    .map(|&k| self.desc.options[shown[k]].name.as_str())
                    .collect();
                return OptionHit::Message(format!(
                    "{} is ambiguous ({})",
                    text::repr(name_part),
                    list.join(", ")
                ));
            }
            ResolveStatus::Set => shown[hit.option_indices[0]],
        };
        let o = &self.desc.options[i];
        if o.kind == OptionKind::Mode {
            return if sep {
                OptionHit::Message(format!("{} does not take a value", o.name))
            } else {
                OptionHit::Branch(i)
            };
        }
        if sep {
            return match self.coerce(i, value_part) {
                Ok(v) => OptionHit::Set(i, v),
                Err(e) => OptionHit::Message(e),
            };
        }
        if o.kind == OptionKind::Toggle {
            let current = matches!(self.values[i], Some(Value::Bool(true)));
            return OptionHit::Set(i, Value::Bool(!current));
        }
        OptionHit::NeedsValue(i)
    }

    pub(crate) fn apply_option(&mut self, m: OptionHit) -> (Step, Option<OptionEvent>) {
        match m {
            OptionHit::Set(i, v) => {
                let name = self.desc.options[i].name.clone();
                self.values[i] = Some(v.clone());
                (
                    Step::stay(Some(self.format_option(i))),
                    Some(OptionEvent::Set(name, v)),
                )
            }
            OptionHit::NeedsValue(i) => {
                self.pending_option = Some(i);
                (Step::stay(None), None)
            }
            OptionHit::Branch(i) => {
                let name = self.desc.options[i].name.clone();
                if let Some(switch) = self.desc.mode_switches.iter().find(|m| m.option == name) {
                    self.mode = Some(i);
                    self.last_step_kind = Some(switch.last_step);
                    return (Step::stay(Some(switch.message.clone())), None);
                }
                // Base `on_mode`: an unimplemented mode never looks implemented, and a
                // refused mode is not recorded as active (`_note_mode`).
                (
                    Step::stay(Some(format!(
                        "{}: the {} option is not implemented yet",
                        self.desc.name, name
                    ))),
                    Some(OptionEvent::Mode(name)),
                )
            }
            OptionHit::Message(m) => (Step::stay(Some(m)), None),
            OptionHit::None => (Step::stay(None), None),
        }
    }

    /// `_numeric_input_wins`: a value prompt takes a value, even `2` beside `2Point`.
    fn numeric_input_wins(&self, text: &str, ctx: &Context) -> bool {
        self.pending_option.is_none()
            && matches!(
                self.kind(),
                Some(StepKind::Number | StepKind::Distance | StepKind::DistanceOrPoint)
            )
            && text::parse_number(text, ctx.model_unit).is_ok()
    }

    fn last_point(&self) -> Option<[f64; 3]> {
        self.args.iter().rev().find_map(|a| match a {
            Arg::Point(p) => Some(*p),
            _ => None,
        })
    }

    fn parse(&self, kind: StepKind, text: &str, ctx: &Context) -> Result<Arg, String> {
        match kind {
            StepKind::Point => {
                text::parse_point(text, &ctx.cplane, self.last_point(), ctx.model_unit)
                    .map(Arg::Point)
            }
            StepKind::Number => text::parse_number(text, ctx.model_unit).map(Arg::Number),
            StepKind::Distance => {
                let stripped = strip(text);
                if let Ok(v) = text::parse_number(stripped, ctx.model_unit) {
                    return Ok(Arg::Number(v));
                }
                let base = self.last_point().ok_or_else(|| {
                    "there is no reference point to measure that distance from".to_owned()
                })?;
                let p = text::parse_point(stripped, &ctx.cplane, Some(base), ctx.model_unit)?;
                Ok(Arg::Number(text::dist(base, p)))
            }
            StepKind::DistanceOrPoint => {
                let stripped = strip(text);
                if let Ok(v) = text::parse_number(stripped, ctx.model_unit) {
                    return Ok(Arg::Number(v));
                }
                text::parse_point(stripped, &ctx.cplane, self.last_point(), ctx.model_unit)
                    .map(Arg::Point)
            }
            _ => Ok(Arg::Text(strip(text).to_owned())),
        }
    }

    /// Drop the last answer and ask its step again (a command hook's re-prompt).
    pub fn retract(&mut self) {
        self.args.pop();
        self.step_index = self.args.len();
    }

    /// Override the last step's kind for a command family flow switch (e.g. `Arc`).
    pub(crate) fn set_last_step_kind(&mut self, kind: Option<StepKind>) {
        self.last_step_kind = kind;
    }

    pub(crate) fn pending_option_index(&self) -> Option<usize> {
        self.pending_option
    }

    pub(crate) fn set_option_slot(&mut self, index: usize, value: Option<Value>) {
        if let Some(slot) = self.values.get_mut(index) {
            *slot = value;
        }
    }

    pub(crate) fn option_spec(&self, index: usize) -> Option<&OptionSpec> {
        self.desc.options.get(index)
    }

    pub(crate) fn option_value_at(&self, index: usize) -> Option<&Value> {
        self.values.get(index).and_then(|v| v.as_ref())
    }

    pub(crate) fn format_option_at(&self, index: usize) -> String {
        self.format_option(index)
    }

    /// Match a MODE option (or return an ambiguity/value error message) without
    /// mutating protocol state, for command families with dynamic step lists.
    pub fn match_mode_option(&self, line: &str) -> Option<Result<&str, String>> {
        match self.match_option(line) {
            OptionHit::None => None,
            OptionHit::Branch(i) => Some(Ok(self.desc.options[i].name.as_str())),
            OptionHit::Message(msg) => Some(Err(msg)),
            OptionHit::Set(i, _) | OptionHit::NeedsValue(i) => {
                Some(Ok(self.desc.options[i].name.as_str()))
            }
        }
    }

    /// The option `line` would select in `feed_text` (a mode branch, a value set, or a
    /// value sub-prompt), without feeding it. Ambiguity and errors are not selections.
    pub fn peek_option(&self, line: &str, ctx: &Context) -> Option<&str> {
        let text = strip(line);
        if self.pending_option.is_some()
            || self.desc.options.is_empty()
            || text.is_empty()
            || self.numeric_input_wins(text, ctx)
        {
            return None;
        }
        match self.match_option(text) {
            OptionHit::Branch(i) | OptionHit::Set(i, _) | OptionHit::NeedsValue(i) => {
                Some(self.desc.options[i].name.as_str())
            }
            _ => None,
        }
    }

    /// The MODE option `line` would branch to in `feed_text`, without feeding it.
    pub fn peek_mode(&self, line: &str, ctx: &Context) -> Option<&str> {
        let text = strip(line);
        if self.pending_option.is_some()
            || self.desc.options.is_empty()
            || text.is_empty()
            || self.numeric_input_wins(text, ctx)
        {
            return None;
        }
        match self.match_option(text) {
            OptionHit::Branch(i) => Some(self.desc.options[i].name.as_str()),
            _ => None,
        }
    }

    /// If `line` matches an option (set, value sub-prompt, mode refusal, error or
    /// ambiguity), apply it and return `Some(step)`. Returns `None` otherwise.
    pub fn feed_option(&mut self, line: &str, ctx: &Context) -> Option<Step> {
        let text = strip(line);
        if self.pending_option.is_some()
            || self.desc.options.is_empty()
            || text.is_empty()
            || self.numeric_input_wins(text, ctx)
        {
            return None;
        }
        let m = self.match_option(text);
        if matches!(m, OptionHit::None) {
            return None;
        }
        Some(self.apply_option(m).0)
    }

    fn advance(&mut self, arg: Arg) -> Step {
        self.args.push(arg);
        self.step_index += 1;
        if self.step_index >= self.active_steps().len() {
            Step::execute()
        } else {
            Step::stay(None)
        }
    }

    /// `Command.begin` (selection-state bookkeeping and curve sub-objects excluded).
    pub fn begin(&mut self, ctx: &Context) -> Step {
        if self.active_steps().is_empty() && !self.desc.variable_points {
            return Step::execute();
        }
        let mut clear = self.take_preselection(ctx);
        clear |= self.take_objects_selection(ctx);
        if self.step_index >= self.active_steps().len() && !self.desc.variable_points {
            return Step {
                clear_selection: clear,
                ..Step::execute()
            };
        }
        Step {
            clear_selection: clear,
            ..Step::stay(None)
        }
    }

    fn take_preselection(&mut self, ctx: &Context) -> bool {
        let wanted = self.desc.preselect_names;
        if wanted == 0 || !self.args.is_empty() || ctx.selection.is_empty() {
            return false;
        }
        let mut taken = 0;
        while taken < wanted && taken < ctx.selection.len() && self.kind() == Some(StepKind::Name) {
            self.args.push(Arg::Text(ctx.selection[taken].clone()));
            self.step_index += 1;
            taken += 1;
        }
        false
    }

    fn take_objects_selection(&mut self, ctx: &Context) -> bool {
        let wanted = self.desc.preselect_names;
        if wanted == 0 || !self.args.is_empty() || ctx.selection.is_empty() {
            return false;
        }
        let mut taken = 0;
        while let Some(kind) = self.kind().filter(|k| k.selection()) {
            if taken >= wanted || taken >= ctx.selection.len() {
                break;
            }
            if kind == StepKind::ObjectsMulti {
                self.args.push(Arg::Names(ctx.selection.to_vec()));
                self.step_index += 1;
                // Only another selection step clears; a following point step acts
                // on this very selection.
                return self.kind().is_some_and(StepKind::selection);
            }
            self.args.push(Arg::Text(ctx.selection[taken].clone()));
            self.step_index += 1;
            taken += 1;
        }
        taken > 0 && taken >= ctx.selection.len() && self.kind().is_some_and(StepKind::selection)
    }

    /// A typed or clicked name is refused here; the host also drops these names from the
    /// selection it offers (Enter keeps each command's own duplicate handling).
    /// Object names earlier selection steps already took (OURS, owner bug 2026-12-30:
    /// Sweep1's rail must never also become a cross-section). Empty for commands whose
    /// later sets may reuse an earlier pick (`PICK_REUSE_ALLOWED`).
    pub fn consumed_names(&self) -> Vec<String> {
        if PICK_REUSE_ALLOWED.contains(&self.desc.name.as_str()) {
            return Vec::new();
        }
        let steps = self.active_steps();
        let mut names = Vec::new();
        for (i, arg) in self.args.iter().enumerate() {
            if !steps.get(i).is_some_and(|(_, k)| k.selection()) {
                continue;
            }
            match arg {
                // A rail made of several surface edges (Sweep1 / Sweep2 ChainEdges).
                Arg::Text(n) if n.contains("#edge") => {
                    names.extend(
                        n.split(crate::surface_cmds::EDGE_CHAIN_SEPARATOR)
                            .map(str::to_owned),
                    );
                }
                Arg::Text(n) => names.push(n.clone()),
                Arg::Names(ns) => names.extend(ns.iter().cloned()),
                _ => {}
            }
        }
        names
    }

    fn consumed_refusal(&self, name: &str) -> Option<Step> {
        self.consumed_names().iter().any(|n| n == name).then(|| {
            Step::stay(Some(format!(
                "{name} was already selected for an earlier prompt"
            )))
        })
    }

    /// `advance` at a selection step: the host clears the viewport selection when the
    /// next step is another selection step, so an earlier pick never preselects it.
    fn advance_selection(&mut self, arg: Arg) -> Step {
        let mut step = self.advance(arg);
        step.clear_selection |=
            step.next == Next::Continue && self.kind().is_some_and(StepKind::selection);
        step
    }

    fn feed_objects(&mut self, text: &str, ctx: &Context) -> Step {
        if text.is_empty() {
            return match ctx.selection.first() {
                Some(first) => self.advance_selection(Arg::Text(first.clone())),
                None => Step::stay(Some("Nothing selected".into())),
            };
        }
        if let Some(refused) = self.consumed_refusal(text) {
            return refused;
        }
        self.advance_selection(Arg::Text(text.to_owned()))
    }

    fn feed_objects_multi(
        &mut self,
        text: &str,
        ctx: &Context,
        single_typed_advances: bool,
    ) -> Step {
        if !text.is_empty() {
            if let Some(refused) = self.consumed_refusal(text) {
                return refused;
            }
            if single_typed_advances && self.pending_multi.is_empty() {
                return self.advance(Arg::Names(vec![text.to_owned()]));
            }
            self.pending_multi.push(text.to_owned());
            return Step::stay(Some(format!(
                "{text} added ({} so far) -- press Enter when done",
                self.pending_multi.len()
            )));
        }
        let mut names = self.pending_multi.clone();
        if names.is_empty() {
            names = ctx.selection.to_vec();
        }
        if names.is_empty() {
            if self.desc.cancel_on_empty_set {
                if self.desc.silent_empty_cancel {
                    return Step::finish(None);
                }
                return Step::finish(Some(format!("{} cancelled", self.desc.name)));
            }
            return Step::stay(Some("Nothing selected".into()));
        }
        self.pending_multi.clear();
        let mut step = self.advance(Arg::Names(names));
        step.clear_selection =
            step.next == Next::Continue && self.kind().is_some_and(StepKind::selection);
        step
    }

    /// `Command._feed` for one typed line.
    pub fn feed_text(&mut self, line: &str, ctx: &Context) -> Step {
        self.feed_text_with_option_event(line, ctx).0
    }

    /// `Command._feed` for one typed line, optionally advancing immediately on a single
    /// typed name at an `ObjectsMulti` step (MEASURED: `ExtrudeCmd._feed_objects_multi_step`).
    pub fn feed_text_with(&mut self, line: &str, ctx: &Context, single_typed_multi: bool) -> Step {
        self.feed_text_event_inner(line, ctx, single_typed_multi).0
    }

    /// `Command._feed` for one typed line, also returning any option set/mode event.
    pub fn feed_text_with_option_event(
        &mut self,
        line: &str,
        ctx: &Context,
    ) -> (Step, Option<OptionEvent>) {
        self.feed_text_event_inner(line, ctx, false)
    }

    fn feed_text_event_inner(
        &mut self,
        line: &str,
        ctx: &Context,
        single_typed_multi: bool,
    ) -> (Step, Option<OptionEvent>) {
        let text = strip(line);
        if let Some(i) = self.pending_option {
            let name = self.desc.options[i].name.clone();
            if text.is_empty() {
                self.pending_option = None;
                return (Step::stay(Some(format!("{name} unchanged"))), None);
            }
            return match self.coerce(i, text) {
                Err(e) => (Step::stay(Some(e)), None),
                Ok(v) => {
                    self.values[i] = Some(v.clone());
                    self.pending_option = None;
                    (
                        Step::stay(Some(self.format_option(i))),
                        Some(OptionEvent::Set(name, v)),
                    )
                }
            };
        }
        if !self.desc.options.is_empty() && !text.is_empty() && !self.numeric_input_wins(text, ctx)
        {
            let m = self.match_option(text);
            if !matches!(m, OptionHit::None) {
                return self.apply_option(m);
            }
        }
        if self.desc.variable_points {
            if text.is_empty() {
                return (Step::execute(), None);
            }
            return (
                match self.parse(StepKind::Point, text, ctx) {
                    Ok(arg) => {
                        self.args.push(arg);
                        Step::stay(None)
                    }
                    Err(e) => Step::stay(Some(e)),
                },
                None,
            );
        }
        if self.active_steps().is_empty() {
            if text.is_empty() {
                return (Step::execute(), None);
            }
            return (
                Step::finish(Some(format!(
                    "{}: unknown option {}",
                    self.desc.name,
                    text::repr(text)
                ))),
                None,
            );
        }
        match self.kind() {
            Some(StepKind::ObjectsMulti) => {
                return (self.feed_objects_multi(text, ctx, single_typed_multi), None)
            }
            Some(StepKind::Objects) => return (self.feed_objects(text, ctx), None),
            _ => {}
        }
        if text.is_empty() {
            return (
                Step::finish(Some(format!("{} cancelled", self.desc.name))),
                None,
            );
        }
        let Some(kind) = self.kind() else {
            return (Step::finish(None), None);
        };
        (
            match self.parse(kind, text, ctx) {
                Ok(arg) => self.advance(arg),
                Err(e) => Step::stay(Some(e)),
            },
            None,
        )
    }

    /// A host-resolved WORLD point, exactly what a viewport click feeds (the UI
    /// sends `coords.format_world(pt)`). Accepted only where a click is: point,
    /// distance and variable-point steps. Returns `None` elsewhere (refused).
    pub fn feed_point(&mut self, point: [f64; 3]) -> Option<Step> {
        if self.pending_option.is_some() {
            return None;
        }
        if self.desc.variable_points {
            self.args.push(Arg::Point(point));
            return Some(Step::stay(None));
        }
        match self.kind()? {
            StepKind::Point | StepKind::DistanceOrPoint => Some(self.advance(Arg::Point(point))),
            StepKind::Distance => {
                let base = self.last_point();
                match base {
                    Some(b) => Some(self.advance(Arg::Number(text::dist(b, point)))),
                    None => Some(Step::stay(Some(
                        "there is no reference point to measure that distance from".into(),
                    ))),
                }
            }
            _ => None,
        }
    }
}
