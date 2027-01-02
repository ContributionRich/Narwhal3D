// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact Booleans on a WORKER (OURS). MEASURED kk (two library copies, BooleanUnion):
//! the window froze ~2.5-3.5 s -- the OCCT Boolean replayed for the refusal check, again
//! for the master, its measure, the exact document form, and once more for the display
//! source check, all on the UI thread.
//!
//! In a live session ([`App::background_exact`]) the command's effect starts a job:
//! the very operands, groups and [`boolean_results`] the synchronous path runs, plus the
//! result's master and document object ([`Authority::prepare_solid`]) and its display,
//! are made on a worker. The command stays running ("computing..."); keys and the right
//! click typed meanwhile are held and replayed after it, viewport picks and panel
//! presses are ignored, view navigation works. Esc cancels: the result is discarded and
//! nothing changes. [`App::exact_jobs_poll`] commits the result as ONE Undo step through
//! the same `History::replace`, so the document gets the identical exact geometry.
use super::*;
use crate::authority::Authority;
use crate::exact::{Prepared, Source};

/// What an exact effect makes: ONE function builds it, called inline by the synchronous
/// path and on the worker in a live session, so both publish the identical result.
pub(super) struct Built {
    pub made: Vec<Geometry>,
    /// The objects the result replaces.
    pub remove: Vec<String>,
    pub color: [u8; 4],
    /// A message reported before the result (PlanarSrf-style notes).
    pub extra: Option<String>,
    /// Appended to the result text on its own line (OffsetSrf ThroughPoint's distance).
    pub suffix: Option<String>,
}

/// An exact effect's whole build, owned (it runs on a worker).
pub(super) type Build = Box<dyn FnOnce() -> Result<Built, String> + Send>;

/// What a worker hands back: the build, its solids' prepared document objects and their
/// display at the commit's scale.
pub(super) type Made = (
    Built,
    Vec<(Source, narwhal_host_document::PreparedObject)>,
    Prepared,
);

/// What the job's commit is: a command's effect, or a Gumball extrude (no command runs;
/// the result is selected).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Commit {
    Command,
    Gumball,
    /// A Gumball move of exact solids ([`App::gumball_move_in_background`]).
    GumballMove,
    /// A Gumball extrusion of one picked face ([`App::gumball_face_extrude`]).
    GumballFace,
    /// A host-run command (MakeHole, Contour): its own commit ends it ([`App::host_job_done`]).
    Host(HostCmd),
}

/// The host-run command an exact job belongs to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum HostCmd {
    MakeHole,
    RevolvedHole,
    PlaceHole,
    Boss,
    Contour,
    Section,
    MoveHole,
    CopyHole,
    MirrorHole,
    RotateHole,
    ArrayHolePolar,
    MergeEdge,
    JoinEdge,
    EdgeContinuity,
    Dir,
    /// Dir's flip of a solid (the command keeps running after it).
    DirFlip,
    FilletSrf,
    FilletSrfToRail,
    FilletSrfCrv,
    ExtrudeSrfToBoundary,
    ChamferSrf,
    VariableFilletSrf,
    VariableChamferSrf,
    VariableOffsetSrf,
    NetworkSrf,
    Patch,
    /// DupFaceBorder, UntrimAll, UntrimHoles, MergeAllCoplanarFaces (`facecmds`).
    FaceEdit(super::exactcmds::Kind),
    ExtrudeCrvAlongCrv,
    Paraboloid,
    Boolean2Objects,
}

impl HostCmd {
    pub(super) fn name(self) -> &'static str {
        match self {
            HostCmd::MakeHole => "MakeHole",
            HostCmd::RevolvedHole => "RevolvedHole",
            HostCmd::PlaceHole => "PlaceHole",
            HostCmd::Boss => "Boss",
            HostCmd::Contour => "Contour",
            HostCmd::Section => "Section",
            HostCmd::MoveHole => "MoveHole",
            HostCmd::CopyHole => "CopyHole",
            HostCmd::MirrorHole => "MirrorHole",
            HostCmd::RotateHole => "RotateHole",
            HostCmd::ArrayHolePolar => "ArrayHolePolar",
            HostCmd::MergeEdge => "MergeEdge",
            HostCmd::JoinEdge => "JoinEdge",
            HostCmd::EdgeContinuity => "EdgeContinuity",
            HostCmd::Dir | HostCmd::DirFlip => "Dir",
            HostCmd::FilletSrf => "FilletSrf",
            HostCmd::FilletSrfToRail => "FilletSrfToRail",
            HostCmd::FilletSrfCrv => "FilletSrfCrv",
            HostCmd::ExtrudeSrfToBoundary => "ExtrudeSrfToBoundary",
            HostCmd::ChamferSrf => "ChamferSrf",
            HostCmd::VariableFilletSrf => "VariableFilletSrf",
            HostCmd::VariableChamferSrf => "VariableChamferSrf",
            HostCmd::VariableOffsetSrf => "VariableOffsetSrf",
            HostCmd::NetworkSrf => "NetworkSrf",
            HostCmd::Patch => "Patch",
            HostCmd::FaceEdit(k) => k.name(),
            HostCmd::ExtrudeCrvAlongCrv => "ExtrudeCrvAlongCrv",
            HostCmd::Paraboloid => "Paraboloid",
            HostCmd::Boolean2Objects => "Boolean2Objects",
        }
    }
}

/// What a worker hands back: an effect's build with its prepared objects and display,
/// or Contour's exact document archives and report.
pub(super) enum Outcome {
    Effect(Made),
    Contour(super::exactcmds::ContourMade),
    /// A replacement object prepared on the worker (MergeEdge).
    Replacement(Box<(narwhal_host_document::PreparedObject, Prepared)>),
    /// JoinEdge's joined edges, to ask about or commit.
    JoinEdge(Box<super::join_edge::JoinMade>),
    /// EdgeContinuity's measured edges.
    EdgeContinuity(Vec<super::edge_continuity::Measured>),
    /// Dir's sampled direction rows.
    DirRows(Vec<Result<super::dir::Row, String>>),
    /// Dir's flipped solids: checked, re-sampled and in exact document form.
    DirFlip(Box<super::dir::FlipMade>),
    /// A face edit's prepared replacements, additions and curves (`facecmds`).
    FaceEdit(Box<super::facecmds::FaceEditMade>),
    /// A Gumball move's moved geometry and document objects.
    Moved(Box<super::move_bg::MoveMade>),
}

/// Input held while an exact effect computes, replayed in order after it.
pub(super) enum Held {
    Key(Key, u32, String),
    RightClick,
}

/// An exact effect computing on its worker.
pub(super) struct ExactJob {
    commit: Commit,
    /// The document's objects when it started (what the result adds is reported).
    before: Vec<[u8; 16]>,
    generation: u64,
    result: std::sync::mpsc::Receiver<Result<Outcome, String>>,
    pub(super) held: Vec<Held>,
    /// A press swallowed while it runs (its release is swallowed too).
    pub(super) swallowed_press: bool,
    /// The released drag a Gumball move job applies.
    gum: Option<Box<GumDrag>>,
    /// The command's result is selected at commit ([`super::boolean_selects_result`]).
    select_made: bool,
}

/// The operands of a Boolean effect grouped as it folds them (DIFFERENCE: each target
/// minus every cutter, one result per target), and the result colour (the first
/// operand's). Refused by name exactly as the synchronous path refuses.
pub(super) fn boolean_operands(
    doc: &crate::document::Document,
    op: &str,
    names: &[String],
    targets: usize,
) -> Result<(Vec<Vec<Source>>, [u8; 4]), String> {
    let operands = History::geometry_of(doc, names);
    let mut sources = Vec::new();
    for (g, _) in &operands {
        match g {
            Geometry::Solid(s) => sources.push(s.clone()),
            _ => {
                return Err("only exact OCCT solids can be combined in the native \
                            host yet (openNURBS breps are not converted)"
                    .into())
            }
        }
    }
    if sources.len() != names.len() {
        return Err("an operand is no longer in the document".into());
    }
    let groups: Vec<Vec<Source>> = if op == "DIFFERENCE" {
        sources[..targets]
            .iter()
            .map(|t| {
                std::iter::once(t.clone())
                    .chain(sources[targets..].iter().cloned())
                    .collect()
            })
            .collect()
    } else {
        vec![sources]
    };
    let color = operands.first().map_or(crate::edit::DEFAULT_COLOR, |o| o.1);
    Ok((groups, color))
}

/// The exact Boolean of each group, each replayed now: an empty or failed result
/// refuses, nothing changes.
pub(super) fn boolean_results(op: &str, groups: &[Vec<Source>]) -> Result<Vec<Source>, String> {
    let mut results = Vec::new();
    for g in groups {
        let g: Vec<&Source> = g.iter().collect();
        let s = crate::exact::boolean(op, &g)?;
        let d = crate::exact::tessellate("boolean", &s, 1.0)?;
        if d.faces.is_empty() {
            return Err("the Boolean result is empty".into());
        }
        results.push(s);
    }
    Ok(results)
}

/// The worker's whole job: the build, then its solids' document objects and display.
fn make(build: Build, units_per_pixel: f64) -> Result<Made, String> {
    let built = build()?;
    let prepared = built
        .made
        .iter()
        .filter_map(|g| match g {
            Geometry::Solid(s) => Some(s),
            _ => None,
        })
        .map(|s| Authority::prepare_solid(s).map(|p| (s.clone(), p)))
        .collect::<Result<Vec<_>, _>>()?;
    let shown = crate::document::Document {
        objects: built
            .made
            .iter()
            .map(|g| crate::document::Object {
                id: [0; 16],
                color: built.color,
                geometry: g.clone(),
            })
            .collect(),
        ..Default::default()
    };
    let display = Prepared::build(&shown, units_per_pixel);
    Ok((built, prepared, display))
}

/// The objects named in `names` (document order): all an effect's build reads.
pub(super) fn snapshot(
    doc: &crate::document::Document,
    names: &[String],
) -> crate::document::Document {
    crate::document::Document {
        objects: doc
            .objects
            .iter()
            .filter(|o| names.contains(&o.id_string()))
            .cloned()
            .collect(),
        ..Default::default()
    }
}

impl App {
    /// An exact effect is computing on its worker (the event loop polls
    /// [`App::exact_jobs_poll`]).
    pub fn exact_job_running(&self) -> bool {
        self.exact_job.is_some()
    }

    /// Starts a heavy exact effect on a worker (a live session); any other effect, or
    /// one refused before any OCCT work, is handed back to run synchronously.
    /// (The large `Err` is the very effect handed back; it moves once.)
    #[allow(clippy::result_large_err)]
    pub(super) fn start_exact_job(&mut self, effect: Effect) -> Result<Changed, Effect> {
        if !self.background_exact
            || self.exact_job.is_some()
            || self.history.authority.is_none()
            || !self.sel_points.is_empty()
            || !self.sel_parts.is_empty()
        {
            return Err(effect);
        }
        let Some(build) = self.exact_build(&effect) else {
            return Err(effect);
        };
        let name = self.runner.active_name().unwrap_or("Command").to_string();
        let what = if matches!(effect, Effect::Boolean { .. }) {
            "the exact Boolean"
        } else {
            "the exact result"
        };
        let select_made = super::boolean_selects_result(&effect);
        if !self.spawn_exact_job(build, Commit::Command) {
            return Err(effect);
        }
        if let Some(job) = self.exact_job.as_mut() {
            job.select_made = select_made;
        }
        self.hud
            .cmd
            .message(format!("{name}: computing {what}... (Esc cancels)"));
        Ok(Changed {
            redraw: true,
            ..Default::default()
        })
    }

    /// Runs `build` on a worker; `false` when no thread could start.
    pub(super) fn spawn_exact_job(&mut self, build: Build, commit: Commit) -> bool {
        let upp = self.scene.exact_target_units_per_pixel();
        self.spawn_job(
            Box::new(move || make(build, upp).map(Outcome::Effect)),
            commit,
        )
    }

    /// A host-run command's exact work may go to a worker: a live session with nothing
    /// else computing.
    pub(super) fn host_job_allowed(&self) -> bool {
        self.background_exact && self.exact_job.is_none() && self.history.authority.is_some()
    }

    /// Runs a host-run command's effect build on a worker (its solids prepared and
    /// displayed there too); `false` when no thread could start.
    pub(super) fn spawn_host_effect(&mut self, build: Build, cmd: HostCmd) -> bool {
        self.spawn_exact_job(build, Commit::Host(cmd))
    }

    /// Runs any owned job on a worker; `false` when no thread could start.
    pub(super) fn spawn_job(
        &mut self,
        job: Box<dyn FnOnce() -> Result<Outcome, String> + Send>,
        commit: Commit,
    ) -> bool {
        let (send, result) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("exact-effect".into())
            .spawn(move || {
                let _ = send.send(job());
            });
        if spawned.is_err() {
            return false;
        }
        self.exact_job = Some(ExactJob {
            commit,
            before: self.scene.doc.objects.iter().map(|o| o.id).collect(),
            generation: self.generation,
            result,
            held: Vec::new(),
            swallowed_press: false,
            gum: None,
            select_made: false,
        });
        true
    }

    /// The released drag the running Gumball move job applies when it finishes.
    /// The released drag a running Gumball move job applies (drawn meanwhile).
    pub(super) fn job_gumball(&self) -> Option<&GumDrag> {
        self.exact_job.as_ref()?.gum.as_deref()
    }

    pub(super) fn set_job_gumball(&mut self, g: GumDrag) {
        if let Some(job) = self.exact_job.as_mut() {
            job.gum = Some(Box::new(g));
        }
    }

    /// The owned build of a heavy exact effect: the very function its synchronous path
    /// runs, over a snapshot of the objects it reads. `None`: not a worker effect, or
    /// refused before any OCCT work (the synchronous path refuses it by name).
    fn exact_build(&self, effect: &Effect) -> Option<Build> {
        use narwhal_command_core::engine::CommandId as C;
        let doc = &self.scene.doc;
        Some(match effect.clone() {
            Effect::Boolean {
                op,
                names,
                targets,
                delete,
            } => {
                let (groups, color) = boolean_operands(doc, op, &names, targets).ok()?;
                Box::new(move || {
                    Ok(Built {
                        made: boolean_results(op, &groups)?
                            .into_iter()
                            .map(Geometry::Solid)
                            .collect(),
                        remove: delete,
                        color,
                        extra: None,
                        suffix: None,
                    })
                })
            }
            Effect::Bevel { chamfer, bevel } => {
                let doc = snapshot(doc, std::slice::from_ref(&bevel.owner_name));
                Box::new(move || super::bevel_built(&doc, chamfer, &bevel))
            }
            Effect::ExtrudeCrv(r) => {
                let doc = snapshot(doc, &r.names);
                let picked = self.picked_edge_curves.clone();
                let split = self.profiles_split_at_tangents(&r);
                Box::new(move || super::extrude_crv_built(&doc, &r, &picked, &split))
            }
            Effect::Extrude(r) => {
                let doc = snapshot(doc, &r.names);
                let picked = self.picked_edge_curves.clone();
                Box::new(move || super::effects_surfaces::extrude_built(&doc, &r, &picked))
            }
            Effect::Surface(r)
                if matches!(
                    r.command,
                    C::Cap
                        | C::ExtrudeSrf
                        | C::OffsetSrf
                        | C::BooleanSplit
                        | C::CreateSolid
                        | C::Pull
                        | C::ClosestPt
                        | C::ExtrudeSrfToPoint
                        | C::ExtrudeSrfAlongCrv
                        | C::Slab
                        | C::BlendSrf
                        | C::MatchSrf
                        | C::WireCut
                ) || (r.command == C::Shell
                    && !r.flag(narwhal_command_core::surface_cmds::SURFACE_EDIT_THICKNESS)) =>
            {
                let shown = self.shell_display(&r);
                let doc = snapshot(doc, &r.all_names());
                Box::new(move || super::effects_surfaces::surface_built(&doc, &r, shown.as_ref()))
            }
            _ => return None,
        })
    }

    /// While an exact effect computes: Esc cancels it (the result is discarded, nothing
    /// changes); any other key is held for after it. `None`: nothing running.
    pub(super) fn exact_job_key(&mut self, key: Key, mods: u32, text: &str) -> Option<Changed> {
        let job = self.exact_job.as_mut()?;
        if key != Key::Esc {
            job.held.push(Held::Key(key, mods, text.to_string()));
            return Some(Changed::default());
        }
        let job = self.exact_job.take().expect("running");
        let mut changed = Changed {
            redraw: true,
            ..Default::default()
        };
        match job.commit {
            Commit::Command => {
                let name = self.runner.active_name().unwrap_or("Command").to_string();
                let step = self.runner.failed("cancelled");
                self.hud
                    .cmd
                    .message(format!("{name} cancelled: nothing changed"));
                changed = self.log(step);
                changed.redraw = true;
            }
            Commit::Gumball | Commit::GumballFace => self
                .hud
                .cmd
                .message("Gumball extrude cancelled: nothing changed".to_string()),
            Commit::GumballMove => {
                self.gumball_preview_clear();
                self.hud
                    .cmd
                    .message("Gumball move cancelled: nothing changed".to_string());
            }
            Commit::Host(cmd) => changed = self.host_job_cancelled(cmd),
        }
        self.sync();
        Some(self.replay_held(job.held, changed))
    }

    /// The event loop's turn for an exact effect on its worker: commits the finished
    /// result as ONE Undo step (never waits), then replays the input held meanwhile.
    pub fn exact_jobs_poll(&mut self) -> Changed {
        if self.closed {
            return Changed::default();
        }
        let Some(job) = &self.exact_job else {
            return Changed::default();
        };
        let r = match job.result.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return Changed::default(),
            Ok(r) => r,
            Err(_) => Err("the exact worker stopped".into()),
        };
        let mut job = self.exact_job.take().expect("running");
        if job.commit == Commit::GumballMove {
            let r = if job.generation != self.generation {
                Err("the document was replaced".to_string())
            } else {
                r
            };
            let g = job.gum.take().expect("a Gumball move job keeps its drag");
            let changed = self.gumball_move_done(*g, r);
            return self.replay_held(job.held, changed);
        }
        if job.commit == Commit::GumballFace {
            let r = if job.generation != self.generation {
                Err("the document was replaced".to_string())
            } else {
                r
            };
            let g = job.gum.take().expect("a Gumball face job keeps its drag");
            let made = r.and_then(|o| match o {
                Outcome::Effect((built, prepared, display)) => Ok((built, prepared, Some(display))),
                _ => Err("not a face extrusion".into()),
            });
            let changed = self.gumball_face_done(&g, made);
            return self.replay_held(job.held, changed);
        }
        if let Commit::Host(cmd) = job.commit {
            let r = if job.generation != self.generation {
                Err("the document was replaced".to_string())
            } else {
                r
            };
            let changed = self.host_job_done(cmd, r);
            return self.replay_held(job.held, changed);
        }
        let done = if job.generation != self.generation {
            Err("the document was replaced".to_string())
        } else {
            r.and_then(|o| match o {
                Outcome::Effect((built, prepared, display)) => {
                    self.publish_built(built, prepared, Some(display))
                }
                Outcome::Contour(_)
                | Outcome::Replacement(..)
                | Outcome::DirRows(_)
                | Outcome::DirFlip(_)
                | Outcome::FaceEdit(_)
                | Outcome::JoinEdge(_)
                | Outcome::EdgeContinuity(_)
                | Outcome::Moved(_) => Err("not an effect".into()),
            })
        };
        let made: Vec<String> = self
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| !job.before.contains(&o.id))
            .map(|o| o.id_string())
            .collect();
        let mut changed = Changed {
            redraw: true,
            ..Default::default()
        };
        match job.commit {
            Commit::Command => {
                if !made.is_empty() {
                    self.last_created = made;
                }
                let next = match done {
                    Ok((text, doc_changed)) => {
                        changed.geometry |= doc_changed;
                        if job.select_made && doc_changed {
                            self.scene.keep_after_rebuild = self
                                .scene
                                .doc
                                .objects
                                .iter()
                                .filter(|o| !job.before.contains(&o.id))
                                .map(|o| o.id)
                                .collect();
                        }
                        self.runner.applied(&text, doc_changed)
                    }
                    Err(reason) => self.runner.failed(&reason),
                };
                let more = self.log(next);
                changed.geometry |= more.geometry;
                changed.upload |= more.upload;
                if changed.geometry {
                    self.scene.rebuild();
                    changed.upload = true;
                }
            }
            Commit::Gumball => match done {
                Ok(_) => {
                    self.scene.rebuild();
                    self.gumball_select_new(&job.before);
                    changed.geometry = true;
                    changed.upload = true;
                }
                Err(e) => self.hud.cmd.message(format!("Gumball: {e}")),
            },
            Commit::Host(_) | Commit::GumballMove | Commit::GumballFace => {
                unreachable!("committed above")
            }
        }
        self.sync();
        self.replay_held(job.held, changed)
    }

    /// Publishes a build as ONE Undo step (`History::replace`), with the worker's
    /// prepared document objects and display when it ran on one.
    pub(super) fn publish_built(
        &mut self,
        built: Built,
        prepared: Vec<(Source, narwhal_host_document::PreparedObject)>,
        display: Option<Prepared>,
    ) -> Result<(String, bool), String> {
        if let Some(a) = self.history.authority.as_mut() {
            a.prepared_solids = prepared;
        }
        if let Some(d) = display {
            self.scene.exact.prefill(d);
        }
        let made =
            self.history
                .replace(&mut self.scene.doc, &built.remove, built.made, built.color);
        if let Some(a) = self.history.authority.as_mut() {
            a.prepared_solids.clear();
        }
        let names = match made {
            Ok(names) => {
                if let Some(p) = self.pending_patch.take() {
                    if let Some(old) = &p.edit_target {
                        self.scene.doc.patch_records.remove(old);
                    }
                    if let Some(first) = names.first() {
                        self.scene.doc.patch_records.insert(first.clone(), p.record);
                    }
                }
                names
            }
            Err(e) => {
                self.pending_patch = None;
                return Err(e);
            }
        };
        if let Some(m) = built.extra {
            self.hud.cmd.message(m);
        }
        let text = names.join(", ");
        Ok(match built.suffix {
            Some(s) => (format!("{text}\n{s}"), true),
            None => (text, true),
        })
    }

    fn replay_held(&mut self, held: Vec<Held>, mut changed: Changed) -> Changed {
        for h in held {
            let c = match h {
                Held::Key(key, mods, text) => self.key(key, mods, &text),
                Held::RightClick => self.right_click(),
            };
            changed.redraw |= c.redraw;
            changed.geometry |= c.geometry;
            changed.upload |= c.upload;
        }
        changed
    }
}

impl App {
    /// Esc while a host-run command's exact work computes: the result is discarded and
    /// the command ends; nothing changes.
    fn host_job_cancelled(&mut self, cmd: HostCmd) -> Changed {
        self.pending_patch = None;
        let msg = format!("{} cancelled: nothing changed", cmd.name());
        match cmd {
            HostCmd::MakeHole
            | HostCmd::RevolvedHole
            | HostCmd::PlaceHole
            | HostCmd::Boss
            | HostCmd::MoveHole
            | HostCmd::CopyHole
            | HostCmd::MirrorHole
            | HostCmd::RotateHole
            | HostCmd::ArrayHolePolar
            | HostCmd::FilletSrf
            | HostCmd::FilletSrfToRail
            | HostCmd::FilletSrfCrv
            | HostCmd::ExtrudeSrfToBoundary
            | HostCmd::ChamferSrf
            | HostCmd::VariableFilletSrf
            | HostCmd::VariableChamferSrf
            | HostCmd::VariableOffsetSrf
            | HostCmd::NetworkSrf
            | HostCmd::Patch
            | HostCmd::ExtrudeCrvAlongCrv => self.shapec_finish(msg),
            HostCmd::Contour | HostCmd::Section => self.exc_finish(msg),
            HostCmd::MergeEdge | HostCmd::JoinEdge | HostCmd::EdgeContinuity => {
                self.exc_finish(msg)
            }
            HostCmd::Dir => self.curve_tool_end(msg, false),
            // The flip is discarded; flips committed before it stand (ONE Undo record).
            HostCmd::DirFlip => self.dir_end("Dir cancelled: the last flip was discarded".into()),
            HostCmd::FaceEdit(_) => self.exc_finish(msg),
            HostCmd::Paraboloid | HostCmd::Boolean2Objects => {
                self.hud.cmd.message(msg);
                self.sync();
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
        }
    }

    /// A host-run command's finished worker result, committed exactly as its synchronous
    /// path commits it (ONE Undo step).
    fn host_job_done(&mut self, cmd: HostCmd, r: Result<Outcome, String>) -> Changed {
        match (cmd, r) {
            (
                HostCmd::MakeHole
                | HostCmd::RevolvedHole
                | HostCmd::PlaceHole
                | HostCmd::Boss
                | HostCmd::MoveHole
                | HostCmd::CopyHole
                | HostCmd::MirrorHole
                | HostCmd::RotateHole
                | HostCmd::ArrayHolePolar
                | HostCmd::FilletSrf
                | HostCmd::FilletSrfToRail
                | HostCmd::FilletSrfCrv
                | HostCmd::ExtrudeSrfToBoundary
                | HostCmd::ChamferSrf
                | HostCmd::VariableFilletSrf
                | HostCmd::VariableChamferSrf
                | HostCmd::VariableOffsetSrf
                | HostCmd::NetworkSrf
                | HostCmd::Patch
                | HostCmd::ExtrudeCrvAlongCrv,
                Ok(Outcome::Effect((built, prepared, display))),
            ) => self.shapec_hole_publish(Ok(built), prepared, Some(display)),
            (
                HostCmd::MakeHole
                | HostCmd::RevolvedHole
                | HostCmd::PlaceHole
                | HostCmd::Boss
                | HostCmd::MoveHole
                | HostCmd::CopyHole
                | HostCmd::MirrorHole
                | HostCmd::RotateHole
                | HostCmd::ArrayHolePolar
                | HostCmd::FilletSrf
                | HostCmd::FilletSrfToRail
                | HostCmd::FilletSrfCrv
                | HostCmd::ExtrudeSrfToBoundary
                | HostCmd::ChamferSrf
                | HostCmd::VariableFilletSrf
                | HostCmd::VariableChamferSrf
                | HostCmd::VariableOffsetSrf
                | HostCmd::NetworkSrf
                | HostCmd::Patch
                | HostCmd::ExtrudeCrvAlongCrv,
                Err(e),
            ) => self.shapec_hole_publish(Err(e), Vec::new(), None),
            (HostCmd::Contour | HostCmd::Section, Ok(Outcome::Contour(m))) => {
                self.contour_publish(Ok(m))
            }
            (HostCmd::Contour | HostCmd::Section, Err(e)) => self.contour_publish(Err(e)),
            (HostCmd::MergeEdge, Ok(Outcome::Replacement(made))) => {
                self.merge_edge_publish(Ok(*made))
            }
            (HostCmd::MergeEdge, Err(e)) => self.merge_edge_publish(Err(e)),
            (HostCmd::JoinEdge, Ok(Outcome::JoinEdge(m))) => self.join_edge_made(Ok(m)),
            (HostCmd::JoinEdge, Err(e)) => self.join_edge_made(Err(e)),
            (HostCmd::EdgeContinuity, Ok(Outcome::EdgeContinuity(m))) => {
                self.edge_continuity_measured(Ok(m))
            }
            (HostCmd::EdgeContinuity, Err(e)) => self.edge_continuity_measured(Err(e)),
            (HostCmd::Dir, Ok(Outcome::DirRows(rows))) => self.dir_rows_publish(rows),
            (HostCmd::Dir, Err(e)) => self.curve_tool_end(format!("Dir: {e}"), false),
            (HostCmd::DirFlip, Ok(Outcome::DirFlip(m))) => self.dir_flip_publish(Ok(m)),
            (HostCmd::DirFlip, Err(e)) => self.dir_flip_publish(Err(e)),
            (HostCmd::FaceEdit(_), Ok(Outcome::FaceEdit(m))) => self.face_edit_publish(Ok(*m)),
            (HostCmd::FaceEdit(_), Err(e)) => self.face_edit_publish(Err(e)),
            (HostCmd::Paraboloid, Ok(Outcome::Effect((built, prepared, display)))) => {
                self.parab_publish(Ok(built), prepared, Some(display))
            }
            (HostCmd::Paraboloid, Err(e)) => self.parab_publish(Err(e), Vec::new(), None),
            (HostCmd::Boolean2Objects, Ok(Outcome::Effect((built, prepared, display)))) => {
                self.b2_publish(Ok(built), prepared, Some(display))
            }
            (HostCmd::Boolean2Objects, Err(e)) => self.b2_publish(Err(e), Vec::new(), None),
            (c, Ok(_)) => self.host_job_cancelled(c),
        }
    }
}
