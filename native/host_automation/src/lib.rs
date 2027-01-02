// SPDX-License-Identifier: GPL-3.0-or-later
//! AI/MCP host-side service for the native host (OURS).
//!
//! `automation_core::host_service::Service` owns the private automation channel (framing,
//! envelope validation, replay protection, readiness) and hands every admitted request to
//! ONE execute callback on the host's main thread. In the Blender host that callback is
//! Python (`narwhal3d/automation_host.py` `_execute` -> `automation_tools.ApplicationReader`
//! / `ai_modeling.ModelingReader`). This crate is the same callback for the native host,
//! written against `native/host_document` (the document, one Undo history) and
//! `native/command_core` sessions (the command engine the host's command line runs).
//!
//! Wiring (the host owns everything; nothing here owns a window or a thread):
//!
//! ```ignore
//! let mut auto = HostAutomation::new(version, &session_nonce, /*modeling*/ true)?;
//! let mut service = Service::new(channel, &session_nonce, auto.tools(), Instant::now())?;
//! // every frame, on the main thread:
//! let facts = HostFacts { ui_ready, document_generation, current_layer, .. };
//! service.tick(Instant::now(), facts.ui_ready, &mut |tool, args| auto.execute(&mut doc, &facts, tool, args));
//! // approval card: show auto.pending_review(); on the person's click:
//! auto.decide(&mut doc, &facts, allow);
//! ```
//!
//! Tool names, argument schemas, result shapes and refusal codes are MEASURED from the
//! Blender path (`automation_tools.py`, `ai_modeling.py`, `automation_core` validators) and
//! reuse `automation_core` itself wherever it decides (argument validation, the modeling
//! Gate's stage/decide/consume/publication/lookup, receipt checks, retry guidance,
//! capability manifest). Where the native host differs it refuses BY NAME; see
//! `native/host_automation/README.md` for the list. Extensions the Blender path does not have yet
//! (delete / redo / command ops, `narwhal.save`) follow the specs in issues #1037, #1038,
//! #1044 and #1047 and are marked `EXTENSION` below.

mod exec;
mod extension;
mod feed;
mod reads;
pub use reads::object_summary_row;
mod ui;

use narwhal_automation::conversation::{Binding, Config, Conversation};
use narwhal_automation::host_service::Outcome;
use narwhal_automation::modeling::{self, Batch, Context, Ticket};
use narwhal_host_document::{Document, Id};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub use exec::{Bevel, BooleanKind, NoSolids, Op, Produced, Producer, Solid};
pub use extension::COMMAND_ALLOWLIST;
pub use feed::{MAX_EVENTS, MAX_EVENTS_PER_REPLY};

/// MEASURED: `automation_tools.TOOLS`.
pub const READ_TOOLS: [&str; 10] = [
    "narwhal.application_info",
    "narwhal.document_summary",
    "narwhal.selection_summary",
    "narwhal.object_summary",
    "narwhal.objects",
    "narwhal.layers",
    "narwhal.groups",
    "narwhal.workspace",
    "narwhal.components",
    "narwhal.capabilities",
];
/// The modeling tools this host serves (a subset of `ModelingReader.modeling_tools`; the
/// rest stay out of the allowlist until implemented, so the service never admits them).
pub const MODELING_TOOLS: [&str; 4] = [
    "narwhal.model",
    "narwhal.model_result",
    "narwhal.model_cancel",
    "narwhal.receipt_timeline",
];
/// EXTENSION (#1047): save with local consent, polled like `narwhal.export_result`.
pub const SAVE_TOOLS: [&str; 2] = ["narwhal.save", "narwhal.save_result"];
/// EXTENSION (#1049): read-only UI state; served in every scope like the other reads.
pub const UI_READ_TOOLS: [&str; 1] = ["narwhal.ui_state"];
/// EXTENSION (#1259): attribute reads for a list of object UUIDs (name, layer, colour, user text).
pub const ATTRIBUTE_READ_TOOLS: [&str; 1] = ["narwhal.object_attributes"];
/// EXTENSION (#1261): faces, edges and vertices of one object with stable indices.
pub const SUB_OBJECT_READ_TOOLS: [&str; 1] = ["narwhal.sub_objects"];
/// EXTENSION (#1258): read the Undo/Redo history.
pub const HISTORY_READ_TOOLS: [&str; 1] = ["narwhal.history"];
/// EXTENSION (#1260): block definitions and instances.
pub const BLOCK_READ_TOOLS: [&str; 2] = ["narwhal.blocks", "narwhal.block_instances"];
/// EXTENSION (#1262): the change feed, now or after a wait.
pub const EVENT_READ_TOOLS: [&str; 2] = ["narwhal.events_since", "narwhal.events_wait"];
/// The exact measurement of one object by UUID (`narwhal.inspect`), modeling scope.
pub const INSPECT_TOOLS: [&str; 1] = ["narwhal.inspect"];
/// Reads the MCP server advertises in every scope that this host does not serve yet:
/// admitted so a call is refused by name (`tool_not_implemented`) at once. A tool
/// outside the allowlist would close the session instead.
pub const UNIMPLEMENTED_READ_TOOLS: [&str; 3] = [
    "narwhal.commands",
    "narwhal.context_pack",
    "narwhal.operations",
];

/// EXTENSION (#1046/#1049): view-only actions (no geometry, no Undo), modeling scope like
/// `narwhal.frame`. Queued as [`HostAction`]s the host drains.
pub const VIEW_TOOLS: [&str; 2] = ["narwhal.view", "narwhal.show_panel"];

/// A view-only request the host performs on its next frame ([`HostAutomation::take_actions`]).
#[derive(Clone, Debug, PartialEq)]
pub enum HostAction {
    /// top|bottom|front|back|left|right|perspective
    StandardView(String),
    NamedView(String),
    /// perspective|parallel
    Projection(String),
    DisplayMode(String),
    ShowPanel(String),
    SetCurrentLayer(Id),
}

/// One dock panel as the host shows it (#1049).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Panel {
    pub id: String,
    pub open: bool,
    pub tabs: Vec<String>,
    pub active_tab: Option<String>,
}

/// MEASURED: `automation_tools.SAFE_ERRORS`; anything else crosses as `read_failed`.
pub const SAFE_ERRORS: [&str; 10] = [
    "tool_not_allowed",
    "invalid_arguments",
    "scan_limit",
    "object_not_found",
    "selection_unavailable",
    "application_unavailable",
    "read_failed",
    "result_too_large",
    "capability_manifest_unsupported_version",
    "tool_not_implemented",
];

/// The host's exact inspection of one object (`narwhal.inspect`): the same facts as the
/// in-app agent's `narwhal_inspect` (bounds, closure, planarity, airtightness, volume,
/// face types, NURBS data, edges). `revision` is the object's revision witness.
pub trait Inspector {
    fn inspect(
        &self,
        doc: &Document,
        object_id: &str,
        revision: Option<String>,
    ) -> Result<Value, &'static str>;
}

/// No exact kernel: `narwhal.inspect` is refused by name, never approximated.
pub struct NoInspector;
impl Inspector for NoInspector {
    fn inspect(&self, _: &Document, _: &str, _: Option<String>) -> Result<Value, &'static str> {
        Err("tool_not_implemented")
    }
}

/// True for an advertised modeling-scope tool this host admits only to refuse by name.
fn unimplemented_modeling_tool(tool: &str) -> bool {
    modeling::mcp_modeling_tools().any(|t| t == tool)
        && !MODELING_TOOLS.contains(&tool)
        && !SAVE_TOOLS.contains(&tool)
        && !VIEW_TOOLS.contains(&tool)
        && !INSPECT_TOOLS.contains(&tool)
}

/// What the host knows that the document does not: supplied by the host every call.
#[derive(Clone, Debug, Default)]
pub struct HostFacts {
    /// The UI finished starting (the service's readiness gate uses the same flag).
    pub ui_ready: bool,
    /// Changes whenever the host replaces its document (New/Open): revokes the session.
    pub document_generation: u64,
    pub title: String,
    /// The current layer (where new objects go). `None`: no layer is current.
    pub current_layer: Option<Id>,
    /// The running command's name, `None` when idle.
    pub active_command: Option<String>,
    pub command_phase: Option<String>,
    /// The active viewport's construction plane, `None` when no viewport exists (#1045).
    pub cplane: Option<Frame>,
    pub view: Option<ViewFact>,
    /// Named views and display modes that exist (validation for `narwhal.view`).
    pub named_views: Vec<String>,
    pub display_modes: Vec<String>,
    /// Dock panels, the command-line prompt with its listed options, recent history.
    pub panels: Vec<Panel>,
    pub prompt: Option<String>,
    pub prompt_options: Vec<String>,
    pub history: Vec<String>,
    /// The selected objects, when the host keeps its own selection; `None`: the document's.
    pub selection: Option<Vec<Id>>,
    /// The selected faces, edges and vertices, in pick order (#83). `None`: this host does
    /// not report them, and `narwhal.components` says so.
    pub parts: Option<Vec<SelectedPart>>,
}

/// One selected face, edge or vertex of an object (#83).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectedPart {
    pub object: Id,
    pub kind: narwhal_host_document::SubObjectKind,
    /// The part's 1-based index as `narwhal.sub_objects` numbers it. `None`: the host's own
    /// numbering of this object is not that one (a surface or mesh without an exact master).
    pub index: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub origin: [f64; 3],
    pub xaxis: [f64; 3],
    pub yaxis: [f64; 3],
    pub zaxis: [f64; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewFact {
    pub name: String,
    /// "PERSP" | "ORTHO" | "CAMERA" (the workspace_snapshot contract).
    pub projection: &'static str,
}

/// One batch waiting for the person's local decision (the host draws the approval card).
#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub request_id: String,
    pub kind: ReviewKind,
    pub label: String,
    /// Every step (op, name, targets) for the card; deletes list every object.
    pub summary: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewKind {
    /// A `narwhal.model` batch through automation_core's modeling Gate.
    Model,
    /// EXTENSION ops (undo/redo/delete/command) through this crate's own record.
    Extension,
    /// EXTENSION (#1047): save the document to its current path.
    Save,
}

pub(crate) struct Staged {
    pub review: Review,
    pub ticket: Option<Ticket>,
    pub batch: Value,
    pub ext: Option<extension::Ext>,
}

/// The native host's automation service state. One per attached session.
pub struct HostAutomation {
    version: String,
    session: String,
    modeling: bool,
    generation: Option<u64>,
    conversation: Conversation,
    binding: Binding,
    pub(crate) producer: Box<dyn Producer>,
    inspector: Box<dyn Inspector>,
    has_inspector: bool,
    pub(crate) pending: Option<Staged>,
    pub(crate) used_ids: std::collections::BTreeSet<String>,
    pub(crate) ext: extension::Records,
    pub(crate) actions: Vec<HostAction>,
    feed: feed::Feed,
}

const MAX_SESSION: usize = 256;

impl HostAutomation {
    /// `version`: the application version string; `session`: the channel's session nonce
    /// (it also names the document context the modeling Gate binds to); `modeling`: the
    /// launcher's opt-in (`NARWHAL_AUTOMATION_MODELING=reviewed-v1`), as in the Blender host.
    pub fn new(version: &str, session: &str, modeling: bool) -> Result<Self, &'static str> {
        if version.is_empty() || version.len() > reads::MAX_NAME {
            return Err("invalid_application_version");
        }
        if session.is_empty() || session.len() > MAX_SESSION {
            return Err("invalid_session");
        }
        // MEASURED: ai_modeling.ModelingReader binds a local reviewed provider config;
        // it is a correlation binding, never a credential or an endpoint that is called.
        let binding = Binding {
            config: Config {
                provider_id: serde_json::from_value(json!("openai_compatible"))
                    .map_err(|_| "invalid_binding")?,
                model: "mcp-local-reviewed".into(),
                endpoint: "http://localhost/v1".into(),
                credential_env: "LM_STUDIO_API_KEY".into(),
                allow_insecure_remote: false,
                include_selection: false,
            },
            document_context: session.into(),
            allow_reads: true,
        };
        let conversation = Conversation::new(1, binding.clone())?;
        Ok(Self {
            version: version.into(),
            session: session.into(),
            modeling,
            generation: None,
            conversation,
            binding,
            producer: Box::new(NoSolids),
            inspector: Box::new(NoInspector),
            has_inspector: false,
            pending: None,
            used_ids: Default::default(),
            ext: Default::default(),
            actions: Vec::new(),
            feed: Default::default(),
        })
    }

    /// The host's exact solid producer (box/sphere/cylinder/cone). Without one those ops
    /// are refused by name (`native_solid_kernel_unavailable`), never faceted.
    pub fn set_producer(&mut self, producer: Box<dyn Producer>) {
        self.producer = producer;
    }

    /// The host's exact inspector. Without one `narwhal.inspect` is refused by name.
    pub fn set_inspector(&mut self, inspector: Box<dyn Inspector>) {
        self.inspector = inspector;
        self.has_inspector = true;
    }

    /// True for an advertised tool this host admits only to refuse by name
    /// (`tool_not_implemented`). The capability manifest marks exactly these blocked with
    /// that code (#1597), so it and dispatch cannot disagree.
    pub fn refuses_as_unimplemented(&self, tool: &str) -> bool {
        UNIMPLEMENTED_READ_TOOLS.contains(&tool)
            || unimplemented_modeling_tool(tool)
            || (INSPECT_TOOLS.contains(&tool) && !self.has_inspector)
    }

    /// The allowlist to hand `Service::new` (sorted, as the Blender host does): every tool
    /// the MCP server advertises in this scope (`modeling::mcp_tool_names`, #1597) and this
    /// host's own `narwhal.save_result`.
    pub fn tools(&self) -> Vec<String> {
        let mut tools: Vec<String> = modeling::mcp_tool_names(self.modeling)
            .into_iter()
            .map(str::to_string)
            .collect();
        if self.modeling {
            tools.extend(SAVE_TOOLS.iter().map(|s| s.to_string()));
        }
        tools.sort();
        tools.dedup();
        tools
    }

    /// One frame of servicing: the host calls this every main-loop iteration with the
    /// `Service` it owns (from the inherited channel) and its live document.
    pub fn pump<C: narwhal_automation::host_service::Channel>(
        &mut self,
        service: &mut narwhal_automation::host_service::Service<C>,
        doc: &mut Document,
        facts: &HostFacts,
        now: std::time::Instant,
    ) {
        self.observe(doc, facts);
        service.tick(now, facts.ui_ready, &mut |tool, args| {
            self.execute(doc, facts, tool, args)
        });
    }

    /// Notes what changed since the last frame for the change feed. `pump` does it; a host
    /// that calls `execute` itself calls this once a frame.
    pub fn observe(&mut self, doc: &Document, facts: &HostFacts) {
        self.expire_pending();
        self.feed.observe(doc, facts);
    }

    /// View-only actions requested since the last call; the host performs them in order.
    pub fn take_actions(&mut self) -> Vec<HostAction> {
        std::mem::take(&mut self.actions)
    }

    /// The batch waiting for local review, if any.
    pub fn pending_review(&self) -> Option<&Review> {
        self.pending.as_ref().map(|p| &p.review)
    }

    /// The execute callback for `host_service::Service::tick`.
    pub fn execute(
        &mut self,
        doc: &mut Document,
        facts: &HostFacts,
        tool: &str,
        args: &[u8],
    ) -> Outcome {
        // MEASURED (_execute): identity change revokes before anything is read.
        match self.generation {
            None => self.generation = Some(facts.document_generation),
            Some(g) if g != facts.document_generation => {
                self.pending = None;
                return Outcome::Revoked;
            }
            Some(_) => {}
        }
        let Ok(text) = std::str::from_utf8(args) else {
            return Outcome::Failed;
        };
        let Ok(Value::Object(arguments)) = narwhal_automation::json::strict_json(text) else {
            return Outcome::Failed;
        };
        if EVENT_READ_TOOLS.contains(&tool) {
            return match self.events(doc, facts, tool, &arguments) {
                Ok(None) => Outcome::Pending,
                Ok(Some(value)) => encode(Ok(value)),
                Err(code) => encode(Err(code)),
            };
        }
        let result = self.dispatch(doc, facts, tool, &arguments);
        encode(result)
    }

    /// The change feed (#1262). `None`: a wait that is not over.
    fn events(
        &mut self,
        doc: &Document,
        facts: &HostFacts,
        tool: &str,
        args: &Map<String, Value>,
    ) -> Result<Option<Value>, &'static str> {
        narwhal_automation::catalog::validate_read(tool, args)?;
        if !facts.ui_ready {
            return Err("application_unavailable");
        }
        // What an earlier call of this frame did is part of the answer.
        self.feed.observe(doc, facts);
        if tool == "narwhal.events_wait" {
            return Ok(self.feed.wait(args, std::time::Instant::now()));
        }
        let since = args["revision"].as_u64().unwrap_or_default();
        let session = args.get("session").and_then(Value::as_str);
        Ok(Some(self.feed.since(since, session)))
    }

    fn dispatch(
        &mut self,
        doc: &mut Document,
        facts: &HostFacts,
        tool: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        if UNIMPLEMENTED_READ_TOOLS.contains(&tool) {
            return Err("tool_not_implemented");
        }
        if unimplemented_modeling_tool(tool) || INSPECT_TOOLS.contains(&tool) {
            if !self.modeling {
                return Err("tool_not_allowed");
            }
            if !INSPECT_TOOLS.contains(&tool) {
                return Err("tool_not_implemented");
            }
            modeling::validate_mcp(tool, args).map_err(|_| "invalid_arguments")?;
            if !facts.ui_ready {
                return Err("application_unavailable");
            }
            let id = args["object_id"].as_str().unwrap_or_default();
            let revision = self.revision_witness(doc, id);
            return self.inspector.inspect(doc, id, revision);
        }
        if UI_READ_TOOLS.contains(&tool) {
            if !facts.ui_ready {
                return Err("application_unavailable");
            }
            return ui::ui_state(facts, args);
        }
        if ATTRIBUTE_READ_TOOLS.contains(&tool) {
            if !facts.ui_ready {
                return Err("application_unavailable");
            }
            return reads::object_attributes(doc, args);
        }
        if SUB_OBJECT_READ_TOOLS.contains(&tool) {
            if !facts.ui_ready {
                return Err("application_unavailable");
            }
            return reads::sub_objects(doc, args);
        }
        if HISTORY_READ_TOOLS.contains(&tool) {
            if !facts.ui_ready {
                return Err("application_unavailable");
            }
            return reads::history(doc, args);
        }
        if BLOCK_READ_TOOLS.contains(&tool) {
            if !facts.ui_ready {
                return Err("application_unavailable");
            }
            return reads::blocks(doc, tool, args);
        }
        if VIEW_TOOLS.contains(&tool) {
            if !self.modeling {
                return Err("tool_not_allowed");
            }
            let action = ui::view_action(facts, tool, args)?;
            self.actions.push(action.clone());
            return Ok(ui::queued(&action));
        }
        let modeling_tool = MODELING_TOOLS.contains(&tool) || SAVE_TOOLS.contains(&tool);
        if modeling_tool && !self.modeling {
            return Err("tool_not_allowed");
        }
        if !modeling_tool {
            reads::validate_arguments(tool, args)?;
            if !facts.ui_ready {
                return Err("application_unavailable");
            }
            return reads::read(self, doc, facts, tool, args);
        }
        match tool {
            "narwhal.model" => {
                // MEASURED: ModelingReader.validate maps every validation failure to
                // invalid_arguments. Extension ops are validated by their own schema.
                if let Some(ext) = extension::parse(args)? {
                    return self.stage_extension(doc, facts, ext);
                }
                if let Err(code) = modeling::validate_mcp(tool, args) {
                    if exec::is_document_settings_refusal(code)
                        || modeling::is_attribute_limit_refusal(code)
                        // #1598: an earlier-step source is refused by name before staging.
                        || code == "attributes_require_existing_replacement"
                    {
                        let req_id = args.get("request_id").and_then(Value::as_str);
                        let advice = self.advice(req_id, "refused", Some(code), true);
                        return Ok(
                            json!({"status":"refused","applied":false,"code":code,"recovery_advice":advice}),
                        );
                    }
                    return Err("invalid_arguments");
                }
                self.stage_model(doc, facts, args)
            }
            // #1584: the bounded lifecycle timeline the MCP server advertises in modeling
            // scope; a tool missing here closes the bridge instead of answering.
            "narwhal.receipt_timeline" => {
                narwhal_automation::receipt_timeline::validate_arguments(args)
                    .map_err(|_| "invalid_arguments")?;
                Ok(self.conversation.receipt_timeline())
            }
            "narwhal.model_result" => {
                modeling::validate_mcp(tool, args).map_err(|_| "invalid_arguments")?;
                let id = args["request_id"].as_str().unwrap_or_default();
                if let Some(v) = self.ext.lookup(id) {
                    return Ok(v);
                }
                // MEASURED: an unknown ticket maps to object_not_found.
                self.conversation
                    .external_modeling_result(self.binding.clone(), id.into())
                    .map_err(|_| "object_not_found")
            }
            "narwhal.model_cancel" => {
                narwhal_automation::modeling_cancel::validate_mcp(args)
                    .map_err(|_| "invalid_arguments")?;
                let id = args["request_id"].as_str().unwrap_or_default().to_string();
                if let Some(v) = self.ext.cancel(&id) {
                    if self
                        .pending
                        .as_ref()
                        .is_some_and(|p| p.review.request_id == id)
                    {
                        self.pending = None;
                    }
                    return Ok(v);
                }
                let out = self
                    .conversation
                    .cancel_external_modeling(self.binding.clone(), id.clone())
                    .map_err(|_| "object_not_found")?;
                if out["status"] == "cancelled"
                    && self
                        .pending
                        .as_ref()
                        .is_some_and(|p| p.review.request_id == id)
                {
                    self.pending = None;
                }
                Ok(out)
            }
            "narwhal.save" | "narwhal.save_result" => extension::save_tool(self, doc, tool, args),
            _ => Err("tool_not_allowed"),
        }
    }

    /// #1585: a staged batch whose review deadline passed is finished (`modeling_expired`)
    /// in the Gate; drop its card so the host is not left busy for every later batch.
    fn expire_pending(&mut self) {
        let Some(p) = self
            .pending
            .as_ref()
            .filter(|p| p.review.kind == ReviewKind::Model)
        else {
            return;
        };
        let id = p.review.request_id.clone();
        let finished = self
            .conversation
            .external_modeling_result(self.binding.clone(), id)
            .is_ok_and(|v| v["status"] == "finished");
        if finished {
            self.pending = None;
        }
    }

    /// Test hook: see `Conversation::shorten_modeling_review_lifetime_for_tests`.
    #[doc(hidden)]
    pub fn shorten_review_lifetime_for_tests(&mut self, lifetime: std::time::Duration) {
        self.conversation
            .shorten_modeling_review_lifetime_for_tests(lifetime);
    }

    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn advice(
        &self,
        request_id: Option<&str>,
        status: &str,
        code: Option<&str>,
        is_error: bool,
    ) -> Value {
        let domain =
            serde_json::from_value(json!("modeling")).expect("modeling is a retry-guidance domain");
        self.conversation
            .resolve_retry_guidance(
                self.binding.clone(),
                domain,
                request_id.map(str::to_owned),
                Some(status.to_owned()),
                code.map(str::to_owned),
                is_error,
            )
            .map(|v| v["advice"].clone())
            .unwrap_or(Value::Null)
    }

    /// The same modeling context as JSON, for a second Gate (the AI workflow session)
    /// that must stage/decide/consume the batch against this document.
    pub fn modeling_context(&self, doc: &Document, facts: &HostFacts) -> Value {
        serde_json::to_value(self.context(doc, facts)).unwrap_or(Value::Null)
    }

    /// The document's revision token (#83): opaque, different after every committed change,
    /// undo and redo and after the host replaced its document, equal between two reads with
    /// nothing changed. OURS: only the document's own change counter says what changed, so
    /// nothing else of the document goes into it.
    pub fn document_revision(&self, doc: &Document, facts: &HostFacts) -> String {
        let mut h = Sha256::new();
        h.update(b"narwhal-native-document-revision-v1\0");
        h.update((self.session.len() as u64).to_le_bytes());
        h.update(self.session.as_bytes());
        h.update(facts.document_generation.to_le_bytes());
        h.update(doc.revision().to_le_bytes());
        let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        format!("document:{hex}")
    }

    /// Object `object_id`'s document revision witness (the role of automation_tools.py
    /// `document_revision_token`): an opaque token that changes with any committed
    /// document change (the document revision and object order, as [`fingerprint`]),
    /// the session, the object's name and openNURBS geometry record, its exact master
    /// bytes, the units and the tolerance. OURS: the native host has no Blender object
    /// registry, so the token is `docrev:<revision>:<sha256>` over those inputs, not the
    /// registry's `docobs:` observation. None for an unknown or malformed id.
    pub fn revision_witness(&self, doc: &Document, object_id: &str) -> Option<String> {
        let id = Id::parse_uuid(object_id)?;
        let o = doc.object(id)?;
        let archive = doc.geometry_archive(id).ok()?;
        let (units, tolerance) = doc.units();
        let units = reads::unit_name(units);
        let mut h = Sha256::new();
        h.update(b"narwhal-native-verification-witness-v1\0");
        h.update((self.session.len() as u64).to_le_bytes());
        h.update(self.session.as_bytes());
        h.update(doc.revision().to_le_bytes());
        h.update((doc.object_ids().len() as u64).to_le_bytes());
        for other in doc.object_ids() {
            h.update(other.0);
        }
        h.update(id.0);
        h.update((o.attributes.name.len() as u64).to_le_bytes());
        h.update(o.attributes.name.as_bytes());
        h.update((archive.len() as u64).to_le_bytes());
        h.update(&archive[..]);
        let master = o.master.as_ref().map(|m| &m.bintools[..]).unwrap_or(&[]);
        h.update((master.len() as u64).to_le_bytes());
        h.update(master);
        h.update((units.len() as u64).to_le_bytes());
        h.update(units.as_bytes());
        h.update(tolerance.to_bits().to_le_bytes());
        let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Some(format!("docrev:{}:{hex}", doc.revision()))
    }

    /// The modeling Gate's document context (MEASURED: ai_modeling.context).
    pub(crate) fn context(&self, doc: &Document, facts: &HostFacts) -> Context {
        let (units, tolerance) = doc.units();
        Context {
            document_session: self.session.clone(),
            fingerprint: fingerprint(&self.session, doc),
            units: reads::unit_name(units).into(),
            tolerance,
            command_idle: facts.active_command.is_none(),
            undo_ready: true,
            layer_available: facts.current_layer.is_some_and(|l| doc.layer(l).is_some()),
            undo_top_serial: doc.undo_count() as u64,
        }
    }

    fn stage_model(
        &mut self,
        doc: &Document,
        facts: &HostFacts,
        args: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        self.expire_pending();
        let request_id = args["request_id"].as_str().unwrap_or_default().to_string();
        if self.busy() {
            let advice = self.advice(Some(&request_id), "busy", None, false);
            return Ok(json!({"status":"busy","applied":false,"recovery_advice":advice}));
        }
        let batch: Batch =
            serde_json::from_value(args["batch"].clone()).map_err(|_| "invalid_arguments")?;
        if let Some((op, code)) = exec::unsupported(&batch, self.producer.as_ref()) {
            // OURS: the native host refuses an op it cannot build exactly BEFORE review.
            return Ok(
                json!({"status":"refused","applied":false,"code":code,"op":op,
                "guidance":"This operation is not implemented in the native host yet; do not retry it."}),
            );
        }
        if let Some((code, name)) = exec::block_refusal(doc, &batch) {
            let advice = self.advice(Some(&request_id), "refused", Some(code), true);
            return Ok(
                json!({"status":"refused","applied":false,"code":code,"name":name,
                "recovery_advice":advice}),
            );
        }
        if let Some((step, code)) = exec::attributes_refusal(doc, &batch) {
            let advice = self.advice(Some(&request_id), "refused", Some(code), true);
            return Ok(
                json!({"status":"refused","applied":false,"code":code,"step":step,
                "recovery_advice":advice}),
            );
        }
        if let Some(code) = exec::document_settings_refusal(doc, &batch) {
            let advice = self.advice(Some(&request_id), "refused", Some(code), true);
            return Ok(
                json!({"status":"refused","applied":false,"code":code,"recovery_advice":advice}),
            );
        }
        if let Some((step, code)) = exec::bevel_refusal(self, doc, &batch) {
            let advice = self.advice(Some(&request_id), "refused", Some(code), true);
            return Ok(
                json!({"status":"refused","applied":false,"code":code,"step":step,
                "recovery_advice":advice}),
            );
        }
        let constraints = match args.get("constraints") {
            Some(c) if !c.is_null() => {
                Some(serde_json::from_value(c.clone()).map_err(|_| "invalid_arguments")?)
            }
            _ => None,
        };
        let context = self.context(doc, facts);
        let staged = match self.conversation.external_modeling_with_constraints(
            self.binding.clone(),
            request_id.clone(),
            batch.clone(),
            context,
            constraints,
        ) {
            Ok(v) => v,
            Err(code) => {
                // MEASURED: the Blender path discloses one stable refusal code.
                let advice = self.advice(Some(&request_id), "refused", Some(code), true);
                return Ok(
                    json!({"status":"refused","applied":false,"code":"modeling_replayed_or_unavailable",
                    "guidance":"Poll model_result using the original request_id; do not retry applied mutations.",
                    "recovery_advice":advice}),
                );
            }
        };
        self.used_ids.insert(request_id.clone());
        let ticket: Ticket =
            serde_json::from_value(staged["ticket"].clone()).map_err(|_| "read_failed")?;
        self.pending = Some(Staged {
            review: Review {
                request_id: request_id.clone(),
                kind: ReviewKind::Model,
                label: batch.label.clone(),
                summary: exec::summary(&batch, staged.get("document_settings_summary")),
            },
            ticket: Some(ticket),
            batch: serde_json::to_value(&batch).map_err(|_| "read_failed")?,
            ext: None,
        });
        Ok(
            json!({"status":"awaiting_local_review","request_id":request_id,"applied":false,
            "poll_tool":"narwhal.model_result"}),
        )
    }

    /// The person's decision on the pending batch (the approval card's buttons). Runs the
    /// batch on approval: one Undo record, receipt published through the Gate.
    pub fn decide(
        &mut self,
        doc: &mut Document,
        facts: &HostFacts,
        allow: bool,
    ) -> Result<Value, &'static str> {
        let staged = self.pending.take().ok_or("nothing_pending")?;
        match staged.review.kind {
            ReviewKind::Model => exec::decide_model(self, doc, facts, staged, allow),
            ReviewKind::Extension => extension::decide(self, doc, facts, staged, allow),
            ReviewKind::Save => extension::decide_save(self, doc, staged, allow),
        }
    }

    pub(crate) fn conversation(&mut self) -> (&mut Conversation, Binding) {
        (&mut self.conversation, self.binding.clone())
    }
    pub(crate) fn session_id(&self) -> String {
        self.session.clone()
    }
    pub(crate) fn version(&self) -> &str {
        &self.version
    }
}

/// 64 hex: the session, the document revision and the object order (stale detection;
/// every committed change, undo and redo advances the revision).
pub(crate) fn fingerprint(session: &str, doc: &Document) -> String {
    let mut h = Sha256::new();
    h.update(session.as_bytes());
    h.update(doc.revision().to_le_bytes());
    for id in doc.object_ids() {
        h.update(id.0);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// MEASURED (_execute): ASCII compact JSON; a result over the frame closes the channel.
fn encode(result: Result<Value, &'static str>) -> Outcome {
    match result {
        Ok(Value::Object(map)) => match ascii_json(&Value::Object(map)) {
            Some(bytes) if bytes.len() <= narwhal_automation::host_service::MAX_REPLY_FRAME => {
                Outcome::Result(bytes)
            }
            Some(_) => Outcome::Error("result_too_large".into()),
            None => Outcome::Error("read_failed".into()),
        },
        Ok(_) => Outcome::Error("read_failed".into()),
        Err(code) if SAFE_ERRORS.contains(&code) => Outcome::Error(code.into()),
        Err(_) => Outcome::Error("read_failed".into()),
    }
}

/// `json.dumps(ensure_ascii=True, separators=(",", ":"))`.
pub(crate) fn ascii_json(value: &Value) -> Option<Vec<u8>> {
    let text = serde_json::to_string(value).ok()?;
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut buf = [0u16; 2];
            for unit in c.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    Some(out.into_bytes())
}
