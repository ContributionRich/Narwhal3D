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
//! command with "Error: <reason>". OURS: typed effect/acknowledgement records,
//! request ordering, revision binding and the explicit `Unsupported` refusals.
use crate::protocol::{Arg, Context, Descriptor, Next, Protocol, Step, StepKind};
use std::sync::{Arc, OnceLock};

/// Typed, stable command identifiers. Values are part of the C ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CommandId {
    Point = 1,
}

impl CommandId {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Point),
            _ => None,
        }
    }

    /// The catalog descriptor, MEASURED from the Python class of the same name.
    pub fn descriptor(self) -> Arc<Descriptor> {
        static POINT: OnceLock<Arc<Descriptor>> = OnceLock::new();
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
    /// A non-catalog command's `execute`; Rust-level only, never on the C ABI.
    Execute = 1000,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    CreatePoint([f64; 3]),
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
            Payload::Execute(_) => EffectKind::Execute,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome<'a> {
    /// The host published exactly this effect. For CREATE_POINT the revision must
    /// advance and `text` is the display name; for EXECUTE it may stay (a
    /// non-document command) and `text` is the command's message.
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
                    None => Payload::Execute(self.protocol.args.clone()),
                };
                let effect = Effect {
                    id: self.last_effect + 1,
                    request,
                    base_revision: self.revision,
                    payload,
                };
                self.last_effect = effect.id;
                self.state = State::Awaiting(effect);
                Transition::Effect
            }
        };
        let reply = self.reply(request, transition, message, clear_selection);
        (self, reply)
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

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT && !text.contains('\0')
}
