// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact Booleans on a WORKER (OURS). MEASURED kk (two library copies, BooleanUnion):
//! the window froze ~2.5-3.5 s -- the OCCT Boolean replayed for the refusal check, again
//! for the master, its measure, the exact document form, and once more for the display
//! source check, all on the UI thread.
//!
//! In a live session ([`App::background_booleans`]) the command's effect starts a job:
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

/// What a Boolean worker hands back: the results, their prepared document objects and
/// their display at the commit's scale.
type Made = (
    Vec<Source>,
    Vec<(Source, narwhal_host_document::PreparedObject)>,
    Prepared,
);

/// Input held while a Boolean computes, replayed in order after it.
pub(super) enum Held {
    Key(Key, u32, String),
    RightClick,
}

/// A Boolean computing on its worker.
pub(super) struct BooleanJob {
    delete: Vec<String>,
    color: [u8; 4],
    /// The document's objects when it started (what the result adds is reported).
    before: Vec<[u8; 16]>,
    generation: u64,
    result: std::sync::mpsc::Receiver<Result<Made, String>>,
    pub(super) held: Vec<Held>,
    /// A press swallowed while it runs (its release is swallowed too).
    pub(super) swallowed_press: bool,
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

/// The worker's whole job.
fn make(
    op: &str,
    groups: &[Vec<Source>],
    color: [u8; 4],
    units_per_pixel: f64,
) -> Result<Made, String> {
    let results = boolean_results(op, groups)?;
    let prepared = results
        .iter()
        .map(|s| Authority::prepare_solid(s).map(|p| (s.clone(), p)))
        .collect::<Result<Vec<_>, _>>()?;
    let shown = crate::document::Document {
        objects: results
            .iter()
            .map(|s| crate::document::Object {
                id: [0; 16],
                color,
                geometry: Geometry::Solid(s.clone()),
            })
            .collect(),
        ..Default::default()
    };
    let display = Prepared::build(&shown, units_per_pixel);
    Ok((results, prepared, display))
}

impl App {
    /// A Boolean is computing on its worker (the event loop polls
    /// [`App::exact_jobs_poll`]).
    pub fn exact_job_running(&self) -> bool {
        self.boolean_job.is_some()
    }

    /// Starts a Boolean effect on a worker (a live session); any other effect, or a
    /// Boolean refused before any OCCT work, is handed back to run synchronously.
    pub(super) fn start_boolean_job(&mut self, effect: Effect) -> Result<Changed, Effect> {
        if !self.background_booleans || self.boolean_job.is_some() {
            return Err(effect);
        }
        let Effect::Boolean {
            op,
            names,
            targets,
            delete,
        } = &effect
        else {
            return Err(effect);
        };
        if self.history.authority.is_none() {
            return Err(effect);
        }
        let Ok((groups, color)) = boolean_operands(&self.scene.doc, op, names, *targets) else {
            return Err(effect);
        };
        let (send, result) = std::sync::mpsc::channel();
        let upp = self.scene.exact_target_units_per_pixel();
        let worker_op: &'static str = op;
        let spawned = std::thread::Builder::new()
            .name("exact-boolean".into())
            .spawn(move || {
                let _ = send.send(make(worker_op, &groups, color, upp));
            });
        if spawned.is_err() {
            return Err(effect);
        }
        let name = self.runner.active_name().unwrap_or("Boolean").to_string();
        self.hud.cmd.message(format!(
            "{name}: computing the exact Boolean... (Esc cancels)"
        ));
        self.boolean_job = Some(BooleanJob {
            delete: delete.clone(),
            color,
            before: self.scene.doc.objects.iter().map(|o| o.id).collect(),
            generation: self.generation,
            result,
            held: Vec::new(),
            swallowed_press: false,
        });
        Ok(Changed {
            redraw: true,
            ..Default::default()
        })
    }

    /// While a Boolean computes: Esc cancels it (the result is discarded, nothing
    /// changes); any other key is held for after it. `None`: no Boolean running.
    pub(super) fn boolean_job_key(&mut self, key: Key, mods: u32, text: &str) -> Option<Changed> {
        let job = self.boolean_job.as_mut()?;
        if key != Key::Esc {
            job.held.push(Held::Key(key, mods, text.to_string()));
            return Some(Changed::default());
        }
        let job = self.boolean_job.take().expect("running");
        let name = self.runner.active_name().unwrap_or("Boolean").to_string();
        let step = self.runner.failed("cancelled");
        self.hud
            .cmd
            .message(format!("{name} cancelled: nothing changed"));
        let mut changed = self.log(step);
        changed.redraw = true;
        self.sync();
        Some(self.replay_held(job.held, changed))
    }

    /// The event loop's turn for a Boolean on its worker: commits the finished result as
    /// ONE Undo step (never waits), then replays the input held meanwhile.
    pub fn exact_jobs_poll(&mut self) -> Changed {
        let Some(job) = &self.boolean_job else {
            return Changed::default();
        };
        let r = match job.result.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return Changed::default(),
            Ok(r) => r,
            Err(_) => Err("the Boolean worker stopped".into()),
        };
        let job = self.boolean_job.take().expect("running");
        let done = if job.generation != self.generation {
            Err("the document was replaced".to_string())
        } else {
            r.and_then(|(results, prepared, display)| {
                self.commit_boolean(&job, results, prepared, display)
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
        if !made.is_empty() {
            self.last_created = made;
        }
        let mut changed = Changed {
            redraw: true,
            ..Default::default()
        };
        let next = match done {
            Ok((text, doc_changed)) => {
                changed.geometry |= doc_changed;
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
        self.sync();
        self.replay_held(job.held, changed)
    }

    fn commit_boolean(
        &mut self,
        job: &BooleanJob,
        results: Vec<Source>,
        prepared: Vec<(Source, narwhal_host_document::PreparedObject)>,
        display: Prepared,
    ) -> Result<(String, bool), String> {
        if let Some(a) = self.history.authority.as_mut() {
            a.prepared_solids = prepared;
        }
        self.scene.exact.prefill(display);
        let results = results.into_iter().map(Geometry::Solid).collect();
        let made = self
            .history
            .replace(&mut self.scene.doc, &job.delete, results, job.color);
        if let Some(a) = self.history.authority.as_mut() {
            a.prepared_solids.clear();
        }
        Ok((made?.join(", "), true))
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
