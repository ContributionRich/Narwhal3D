//! Command sessions: the #205 protocol plus #203 effect acknowledgement.
//!
//! Every transition maps an immutable session to a NEW session and a reply. The
//! ABI layer publishes the new session only after the reply has been delivered,
//! so a refused or capacity-retried call never changes state.
//!
//! Compatibility source (MEASURED from `narwhal3d/commands.py` and `state.py`):
//! `Point` has one fixed POINT step "Location of point object:"; empty input on a
//! fixed step cancels with "<Name> cancelled"; Esc logs the same line; success
//! reports "Created <display name>"; an exception from the document ends the
//! command with "Error: <reason>". `Delete` (#234) has one OBJECTS_MULTI step
//! "Select objects to delete:" that a preselection fills (then runs at once); an
//! empty confirm cancels with "Delete cancelled"; success reports
//! "Deleted <n> object(s)". `Hide`/`Lock` (#234) take their OBJECTS_MULTI set the same
//! way but cancel silently and report nothing; `Show`/`Unlock` have no steps, act on
//! every Hidden/Locked object and report "Showing one hidden object." /
//! "Showing <n> hidden objects." / "No objects are hidden." (and the Unlocking/locked
//! forms), MEASURED Research13 #160/#161/#181. OURS: typed effect/acknowledgement records,
//! request ordering, revision binding and the explicit `Unsupported` refusals.
use crate::protocol::{
    Arg, Context, Descriptor, ModeSwitch, Next, OptionKind, OptionSpec, Protocol, Step, StepKind,
};
use std::sync::{Arc, OnceLock};

/// Typed, stable command identifiers. Values are part of the C ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CommandId {
    Point = 1,
    Delete = 2,
    Hide = 3,
    Lock = 4,
    Show = 5,
    Unlock = 6,
    Move = 7,
}

impl CommandId {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Point),
            2 => Some(Self::Delete),
            3 => Some(Self::Hide),
            4 => Some(Self::Lock),
            5 => Some(Self::Show),
            6 => Some(Self::Unlock),
            7 => Some(Self::Move),
            _ => None,
        }
    }

    /// The catalog descriptor, MEASURED from the Python class of the same name.
    pub fn descriptor(self) -> Arc<Descriptor> {
        static POINT: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static DELETE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static HIDE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static LOCK: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static SHOW: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static UNLOCK: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static MOVE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        // MEASURED: commands.py HideCmd/LockCmd (one OBJECTS_MULTI step, preselect 1,
        // cancel_on_empty_set, silent_empty_cancel) and ShowCmd/UnlockCmd (no steps).
        let set = |name: &str, prompt: &str| {
            Arc::new(Descriptor {
                name: name.into(),
                steps: vec![(prompt.into(), StepKind::ObjectsMulti)],
                variable_points: false,
                options: Vec::new(),
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: true,
                mode_switches: Vec::new(),
            })
        };
        let all = |name: &str| {
            Arc::new(Descriptor {
                name: name.into(),
                steps: Vec::new(),
                variable_points: false,
                options: Vec::new(),
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
            })
        };
        match self {
            Self::Point => POINT
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "Point".into(),
                        steps: vec![("Location of point object:".into(), StepKind::Point)],
                        variable_points: false,
                        options: Vec::new(),
                        preselect_names: 0,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                    })
                })
                .clone(),
            // MEASURED: commands.py DeleteCmd (steps, preselect_names = 1,
            // cancel_on_empty_set = True). Control-point deletion stays in the host.
            Self::Delete => DELETE
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "Delete".into(),
                        steps: vec![("Select objects to delete:".into(), StepKind::ObjectsMulti)],
                        variable_points: false,
                        options: Vec::new(),
                        preselect_names: 1,
                        cancel_on_empty_set: true,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                    })
                })
                .clone(),
            Self::Hide => HIDE
                .get_or_init(|| set("Hide", "Select objects to hide:"))
                .clone(),
            Self::Lock => LOCK
                .get_or_init(|| set("Lock", "Select objects to lock:"))
                .clone(),
            Self::Show => SHOW.get_or_init(|| all("Show")).clone(),
            Self::Unlock => UNLOCK.get_or_init(|| all("Unlock")).clone(),
            // MEASURED: commands.py MoveCmd (_FromToTransformCmd: preselect 1,
            // cancel_on_empty_set). Vertical is implemented (on_mode); Normal and SubCrv
            // are declared only, so the base refusal answers them.
            Self::Move => MOVE
                .get_or_init(|| {
                    let mode = |name: &str| OptionSpec {
                        name: name.into(),
                        kind: OptionKind::Mode,
                        default: None,
                    };
                    Arc::new(Descriptor {
                        name: "Move".into(),
                        steps: vec![
                            ("Select objects to move:".into(), StepKind::ObjectsMulti),
                            (
                                "Point to move from. Press Enter to use bounding box center:"
                                    .into(),
                                StepKind::Point,
                            ),
                            ("Point to move to:".into(), StepKind::Point),
                        ],
                        variable_points: false,
                        options: vec![mode("Vertical"), mode("Normal"), mode("SubCrv")],
                        preselect_names: 1,
                        cancel_on_empty_set: true,
                        silent_empty_cancel: false,
                        mode_switches: vec![ModeSwitch {
                            option: "Vertical".into(),
                            last_step: StepKind::DistanceOrPoint,
                            message: "Move: Vertical -- the move is along the CPlane normal".into(),
                        }],
                    })
                })
                .clone(),
        }
    }
}

/// Host-normalized input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input<'a> {
    /// Enter with nothing typed.
    Enter,
    /// Esc.
    Cancel,
    /// One typed command-line line.
    Text(&'a str),
    /// A host-resolved WORLD point (a viewport pick).
    Point([f64; 3]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Transition {
    /// Waiting for the next input; `prompt` is the current prompt.
    Prompt = 1,
    /// The host must perform `effect` and report its outcome before any input.
    Effect = 2,
    /// Finished after an acknowledged effect.
    Done = 3,
    /// Finished with no document change (Enter/Esc/unknown option/host-cancelled).
    Cancelled = 4,
    /// Finished because the host reported the effect failed; nothing published.
    Failed = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum EffectKind {
    CreatePoint = 1,
    /// Remove the named objects; the names are read with `nc_session_effect_names`.
    DeleteObjects = 2,
    /// Set Mode Hidden on the named objects (every object with that name).
    HideObjects = 3,
    /// Set Mode Locked on the named objects (every object with that name).
    LockObjects = 4,
    /// Set Mode Normal on every Hidden object.
    ShowHidden = 5,
    /// Set Mode Normal on every Locked object.
    UnlockLocked = 6,
    /// Translate the named objects (first object per name) by the effect's vector,
    /// carried in the reply/claim `point` field.
    TranslateObjects = 7,
    /// A non-catalog command's `execute`; Rust-level only, never on the C ABI.
    Execute = 1000,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    CreatePoint([f64; 3]),
    DeleteObjects(Vec<String>),
    HideObjects(Vec<String>),
    LockObjects(Vec<String>),
    ShowHidden,
    UnlockLocked,
    TranslateObjects(Vec<String>, [f64; 3]),
    Execute(Vec<Arg>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    /// Nonzero, unique within its session, never reused.
    pub id: u64,
    /// The input request that produced this effect.
    pub request: u64,
    /// The document revision the effect was computed against.
    pub base_revision: u64,
    pub payload: Payload,
}

impl Effect {
    pub fn kind(&self) -> EffectKind {
        match self.payload {
            Payload::CreatePoint(_) => EffectKind::CreatePoint,
            Payload::DeleteObjects(_) => EffectKind::DeleteObjects,
            Payload::HideObjects(_) => EffectKind::HideObjects,
            Payload::LockObjects(_) => EffectKind::LockObjects,
            Payload::ShowHidden => EffectKind::ShowHidden,
            Payload::UnlockLocked => EffectKind::UnlockLocked,
            Payload::TranslateObjects(..) => EffectKind::TranslateObjects,
            Payload::Execute(_) => EffectKind::Execute,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome<'a> {
    /// The host published exactly this effect. For CREATE_POINT the revision must
    /// advance and `text` is the display name. For DELETE_OBJECTS `text` is the
    /// removed count in canonical decimal (at most the effect's name count); the
    /// revision advances exactly when that count is nonzero. For EXECUTE it may stay
    /// (a non-document command) and `text` is the command's message.
    Applied { revision: u64, text: &'a str },
    /// The host published nothing; the document is still at the base revision.
    Failed { revision: u64, reason: &'a str },
    /// The host aborted before publication; the document is still at the base revision.
    Cancelled { revision: u64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub request: u64,
    pub revision: u64,
    pub transition: Transition,
    pub effect: Option<Effect>,
    pub prompt: String,
    pub message: String,
    pub clear_selection: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Contract violation: non-finite values, incoherent outcome revisions, bad text.
    Malformed,
    /// Revision older than one the session already observed, or an unknown effect.
    Stale,
    /// The same request or an already-resolved effect was delivered again.
    Duplicate,
    /// A request id lower than one already accepted.
    OutOfOrder,
    /// An effect is pending; only its outcome is accepted.
    Busy,
    /// A valid input this command does not implement. No state change.
    Unsupported,
    /// The session finished; it accepts nothing further.
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Active,
    Awaiting(Effect),
    Finished,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    command: Option<CommandId>,
    protocol: Protocol,
    state: State,
    last_request: u64,
    revision: u64,
    last_effect: u64,
    /// The pending effect was claimed by a native executor (`claim`); reset per effect.
    claimed: bool,
    /// The active CPlane's normal at the latest input (MEASURED: `_plane`, captured by
    /// the transforms' `begin`/`feed`).
    normal: [f64; 3],
}

pub const MAX_TEXT: usize = 4096;

impl Session {
    /// A catalog session, `begin` already run (reply request 0).
    pub fn new(command: CommandId, revision: u64, ctx: &Context) -> (Self, Reply) {
        Self::start(
            Some(command),
            Protocol::new(command.descriptor()),
            revision,
            ctx,
        )
    }

    /// A session for a validated non-catalog descriptor (Rust callers only).
    pub fn with_descriptor(desc: Arc<Descriptor>, revision: u64, ctx: &Context) -> (Self, Reply) {
        Self::start(None, Protocol::new(desc), revision, ctx)
    }

    fn start(
        command: Option<CommandId>,
        mut protocol: Protocol,
        revision: u64,
        ctx: &Context,
    ) -> (Self, Reply) {
        let step = protocol.begin(ctx);
        let session = Self {
            command,
            protocol,
            state: State::Active,
            last_request: 0,
            revision,
            last_effect: 0,
            claimed: false,
            normal: ctx.cplane.z,
        };
        session.after(0, step)
    }

    pub fn command(&self) -> Option<CommandId> {
        self.command
    }

    pub fn protocol(&self) -> &Protocol {
        &self.protocol
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn finished(&self) -> bool {
        self.state == State::Finished
    }

    fn name(&self) -> &str {
        &self.protocol.descriptor().name
    }

    fn reply(
        &self,
        request: u64,
        transition: Transition,
        message: Option<String>,
        clear: bool,
    ) -> Reply {
        let effect = match &self.state {
            State::Awaiting(e) if transition == Transition::Effect => Some(e.clone()),
            _ => None,
        };
        let prompt = if self.state == State::Active {
            self.protocol.prompt()
        } else {
            String::new()
        };
        Reply {
            request,
            revision: self.revision,
            transition,
            effect,
            prompt,
            message: message.unwrap_or_default(),
            clear_selection: clear,
        }
    }

    /// Turns a protocol step into the next session state and its reply.
    fn after(mut self, request: u64, step: Step) -> (Self, Reply) {
        let Step {
            message,
            next,
            clear_selection,
        } = step;
        let transition = match next {
            Next::Continue => Transition::Prompt,
            Next::Finish => {
                self.state = State::Finished;
                Transition::Cancelled
            }
            Next::Execute => {
                let payload = match self.command {
                    Some(CommandId::Point) => match self.protocol.args.first() {
                        Some(Arg::Point(p)) => Payload::CreatePoint(*p),
                        _ => unreachable!("Point's only step is a point"),
                    },
                    Some(CommandId::Delete) => Payload::DeleteObjects(self.object_set()),
                    Some(CommandId::Hide) => Payload::HideObjects(self.object_set()),
                    Some(CommandId::Lock) => Payload::LockObjects(self.object_set()),
                    Some(CommandId::Show) => Payload::ShowHidden,
                    Some(CommandId::Unlock) => Payload::UnlockLocked,
                    Some(CommandId::Move) => match self.move_vector() {
                        Some(delta) => Payload::TranslateObjects(self.object_set(), delta),
                        None => {
                            // Non-finite input cannot become an effect.
                            self.state = State::Finished;
                            let reply = self.reply(
                                request,
                                Transition::Cancelled,
                                Some("Move: the move is not a finite vector".into()),
                                clear_selection,
                            );
                            return (self, reply);
                        }
                    },
                    None => Payload::Execute(self.protocol.args.clone()),
                };
                let effect = Effect {
                    id: self.last_effect + 1,
                    request,
                    base_revision: self.revision,
                    payload,
                };
                self.last_effect = effect.id;
                self.claimed = false;
                self.state = State::Awaiting(effect);
                Transition::Effect
            }
        };
        let reply = self.reply(request, transition, message, clear_selection);
        (self, reply)
    }

    /// MEASURED `_FromToTransformCmd._delta_of`: `to - from`, or under Vertical the
    /// CPlane normal times a typed distance or the picked point's normal component.
    fn move_vector(&self) -> Option<[f64; 3]> {
        let from = match self.protocol.args.get(1) {
            Some(Arg::Point(p)) => *p,
            _ => return None,
        };
        let n = self.normal;
        let delta = match (self.protocol.active_mode(), self.protocol.args.get(2)) {
            (Some("Vertical"), Some(Arg::Number(d))) => [n[0] * d, n[1] * d, n[2] * d],
            (Some("Vertical"), Some(Arg::Point(to))) => {
                let d =
                    (to[0] - from[0]) * n[0] + (to[1] - from[1]) * n[1] + (to[2] - from[2]) * n[2];
                [n[0] * d, n[1] * d, n[2] * d]
            }
            (_, Some(Arg::Point(to))) => [to[0] - from[0], to[1] - from[1], to[2] - from[2]],
            _ => return None,
        };
        delta.iter().all(|v| v.is_finite()).then_some(delta)
    }

    /// The single OBJECTS_MULTI set a selection command collected.
    fn object_set(&self) -> Vec<String> {
        match self.protocol.args.first() {
            Some(Arg::Names(names)) => names.clone(),
            _ => unreachable!("a selection command's only step is an object set"),
        }
    }

    fn admit(&self, request: u64, revision: u64) -> Result<(), Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if request == 0 {
            return Err(Error::Malformed);
        }
        if request == self.last_request {
            return Err(Error::Duplicate);
        }
        if request < self.last_request {
            return Err(Error::OutOfOrder);
        }
        if let State::Awaiting(_) = self.state {
            return Err(Error::Busy);
        }
        if revision < self.revision {
            return Err(Error::Stale);
        }
        Ok(())
    }

    /// Feed one normalized input. Returns the next session and its reply; the
    /// caller publishes the session only if it delivers the reply.
    pub fn feed(
        &self,
        request: u64,
        revision: u64,
        input: Input,
        ctx: &Context,
    ) -> Result<(Self, Reply), Error> {
        self.admit(request, revision)?;
        match input {
            Input::Point(p) if !p.iter().all(|v| v.is_finite()) => return Err(Error::Malformed),
            Input::Text(t) if t.len() > MAX_TEXT || t.contains('\0') => {
                return Err(Error::Malformed)
            }
            _ => {}
        }
        let mut next = Self {
            last_request: request,
            revision,
            normal: ctx.cplane.z,
            ..self.clone()
        };
        let step = match input {
            Input::Cancel => Step {
                message: Some(format!("{} cancelled", self.name())),
                next: Next::Finish,
                clear_selection: false,
            },
            Input::Enter => next.protocol.feed_text("", ctx),
            Input::Text(t) => next.protocol.feed_text(t, ctx),
            Input::Point(p) => next.protocol.feed_point(p).ok_or(Error::Unsupported)?,
        };
        Ok(next.after(request, step))
    }

    /// A native executor takes exclusive charge of the pending effect before
    /// touching the document, so a repeated or stale delivery is refused BEFORE
    /// any publication rather than detected after it. Returns the session's own
    /// copy of the effect (never caller-supplied values). `revision` is the
    /// host's current document revision and must equal the effect's base.
    /// Refusals change nothing; the effect stays pending for `resolve`.
    pub fn claim(&self, request: u64, effect: u64, revision: u64) -> Result<(Self, Effect), Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending.clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            _ => return Err(Error::Stale),
        };
        if effect != pending.id || request != pending.request {
            return Err(if effect != 0 && effect < pending.id {
                Error::Duplicate
            } else {
                Error::Stale
            });
        }
        if self.claimed {
            return Err(Error::Duplicate);
        }
        if revision != pending.base_revision {
            return Err(Error::Stale);
        }
        let next = Self {
            claimed: true,
            ..self.clone()
        };
        Ok((next, pending))
    }

    pub fn claimed(&self) -> bool {
        self.claimed
    }

    /// The object names of the pending DELETE_OBJECTS effect `{request, effect}`
    /// (empty for an effect that carries none). Read-only; refusals as `resolve`.
    pub fn effect_names(&self, request: u64, effect: u64) -> Result<&[String], Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending,
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            _ => return Err(Error::Stale),
        };
        if effect != pending.id || request != pending.request {
            return Err(Error::Stale);
        }
        Ok(match &pending.payload {
            Payload::DeleteObjects(names)
            | Payload::HideObjects(names)
            | Payload::LockObjects(names)
            | Payload::TranslateObjects(names, _) => names,
            _ => &[],
        })
    }

    /// Accept the host's outcome for the pending effect.
    pub fn resolve(
        &self,
        request: u64,
        effect: u64,
        outcome: Outcome,
    ) -> Result<(Self, Reply), Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending.clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            _ => return Err(Error::Stale),
        };
        if effect != 0 && effect < pending.id {
            return Err(Error::Duplicate);
        }
        if effect != pending.id || request != pending.request {
            return Err(Error::Stale);
        }
        let mut next = Self {
            state: State::Finished,
            ..self.clone()
        };
        let creates = pending.kind() == EffectKind::CreatePoint;
        let (transition, message) = match outcome {
            Outcome::Applied { revision, text } if pending.kind() == EffectKind::DeleteObjects => {
                let Payload::DeleteObjects(names) = &pending.payload else {
                    unreachable!("kind matches payload")
                };
                let removed = canonical_count(text).ok_or(Error::Malformed)?;
                // Exactly one publication when anything was removed; none otherwise.
                let coherent = if removed == 0 {
                    revision == pending.base_revision
                } else {
                    revision > pending.base_revision
                };
                if removed > names.len() || !coherent {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                (Transition::Done, format!("Deleted {removed} object(s)"))
            }
            Outcome::Applied { revision, text } if pending.kind().sets_mode() => {
                // Attribute edits are journalled and published by the next observed
                // capture, so the revision may stay; a count bounds a named set.
                let changed = canonical_count(text).ok_or(Error::Malformed)?;
                let bound = match &pending.payload {
                    Payload::HideObjects(names)
                    | Payload::LockObjects(names)
                    | Payload::TranslateObjects(names, _) => names.len(),
                    _ => usize::MAX,
                };
                if changed > bound || revision < pending.base_revision {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                (Transition::Done, mode_message(pending.kind(), changed))
            }
            Outcome::Applied { revision, text } => {
                // A document creation publishes exactly once: the revision advances.
                let advanced = if creates {
                    revision > pending.base_revision
                } else {
                    revision >= pending.base_revision
                };
                if !advanced || !valid_text(text) || (creates && text.is_empty()) {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                let message = if creates {
                    format!("Created {text}")
                } else {
                    text.to_owned()
                };
                (Transition::Done, message)
            }
            Outcome::Failed { revision, reason } => {
                // No partial publication: a failed effect leaves the base revision.
                if revision != pending.base_revision || !valid_text(reason) {
                    return Err(Error::Malformed);
                }
                let reason = if reason.is_empty() {
                    "the document refused the change"
                } else {
                    reason
                };
                (Transition::Failed, format!("Error: {reason}"))
            }
            Outcome::Cancelled { revision } => {
                if revision != pending.base_revision {
                    return Err(Error::Malformed);
                }
                (Transition::Cancelled, format!("{} cancelled", self.name()))
            }
        };
        let reply = next.reply(pending.request, transition, Some(message), false);
        Ok((next, reply))
    }
}

impl EffectKind {
    /// The four visibility effects: an object `Mode` attribute change.
    pub fn sets_mode(self) -> bool {
        matches!(
            self,
            Self::HideObjects
                | Self::LockObjects
                | Self::ShowHidden
                | Self::UnlockLocked
                | Self::TranslateObjects
        )
    }
}

/// MEASURED (Research13 #160, #161, #181): Hide/Lock are silent; Show/Unlock count.
fn mode_message(kind: EffectKind, count: usize) -> String {
    let counted = |verb: &str, noun: &str| match count {
        1 => format!("{verb} one {noun}."),
        n => format!("{verb} {n} {noun}s."),
    };
    match kind {
        EffectKind::ShowHidden if count == 0 => "No objects are hidden.".into(),
        EffectKind::ShowHidden => counted("Showing", "hidden object"),
        EffectKind::UnlockLocked if count == 0 => "No objects are locked.".into(),
        EffectKind::UnlockLocked => counted("Unlocking", "object"),
        // MEASURED: MoveCmd.execute.
        EffectKind::TranslateObjects => format!("Moved {count} object(s)"),
        _ => String::new(),
    }
}

/// A decimal count with no sign, padding or leading zero ("0" itself allowed).
fn canonical_count(text: &str) -> Option<usize> {
    let canonical = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    canonical.then(|| text.parse().ok()).flatten()
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT && !text.contains('\0')
}
