// SPDX-License-Identifier: GPL-3.0-or-later
//! A Gumball move of exact solids on a WORKER (OURS). MEASURED (release, headless):
//! releasing a Gumball move of two kk Library copies froze the UI ~1.26 s, and of 150
//! recipe solids ~1.1 s -- each master transformed in OCCT and re-measured twice (the
//! app's display source, then the document object), each recipe replayed and measured.
//!
//! In a live session ([`App::background_exact`]) the release starts a job: the very
//! moved geometry ([`geom::transform`]) and document objects (a recipe replayed and
//! measured as `Authority::master_object` does, a master moved as
//! `hd::Document::transformed_object` moves it) are made on a worker from what the
//! UI thread took of the selection. The moved preview stays drawn meanwhile; keys are
//! held and replayed after it, Esc cancels it (nothing changes). The commit is the same
//! ONE Undo step (`History::modify_each` under the same transform) with those objects.
use super::*;
use crate::exact::Source;
use narwhal_host_document as hd;

/// What a worker made for one move: each object's moved app geometry (by id), the moved
/// recipe solids' document objects, and every other object's moved document object.
pub(super) struct MoveMade {
    geometry: Vec<([u8; 16], Geometry)>,
    solids: Vec<(Source, hd::PreparedObject)>,
    moves: Vec<([u8; 16], [f64; 16], hd::Object)>,
}

/// The whole move of `objects` (the app's) and `sources` (their document objects) under
/// `m`: what the synchronous path computes on the UI thread, in the same order.
fn moved_built(
    objects: Vec<crate::document::Object>,
    sources: Vec<hd::MoveSource>,
    m: [f64; 16],
) -> Result<MoveMade, String> {
    let mut made = MoveMade {
        geometry: Vec::new(),
        solids: Vec::new(),
        moves: Vec::new(),
    };
    for o in objects {
        let mut g = o.geometry;
        geom::transform(&mut g, &m)?;
        if let Geometry::Solid(s @ Source::Recipe(_)) = &g {
            made.solids
                .push((s.clone(), crate::authority::Authority::prepare_solid(s)?));
        } else if let Some(src) = sources.iter().find(|s| s.id().0 == o.id) {
            let moved = src.transformed(&m).map_err(|e| e.message().to_string())?;
            made.moves.push((o.id, m, moved));
        }
        made.geometry.push((o.id, g));
    }
    Ok(made)
}

impl App {
    /// Starts the released drag `g` as a worker move when it is a plain move of a
    /// selection holding an exact solid in a live session; hands `g` back otherwise.
    /// (The large `Err` is the very drag handed back; it moves once.)
    #[allow(clippy::result_large_err)]
    pub(super) fn gumball_move_in_background(&mut self, g: GumDrag) -> Result<Changed, GumDrag> {
        use narwhal_host_gumball::Mode as M;
        let plain = g.moved
            && g.stamps.is_empty()
            && g.extrude.is_none()
            && !matches!(
                g.drag.mode,
                M::ExtrudeAxis | M::ExtrudeScale | M::ExtrudePlane | M::ExtrudeOpen
            )
            && !self.gum_menu.relocating
            && !(g.copy && narwhal_host_gumball::copy_is_available(g.drag.mode))
            && g.total != narwhal_host_gumball::IDENTITY;
        if !plain
            || !self.host_job_allowed()
            || !self.sel_points.is_empty()
            || !self.sel_parts.is_empty()
        {
            return Err(g);
        }
        let objects: Vec<crate::document::Object> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .cloned()
            .collect();
        if !objects
            .iter()
            .any(|o| matches!(o.geometry, Geometry::Solid(_)))
        {
            return Err(g);
        }
        let doc = &self.history.authority.as_ref().expect("allowed").doc;
        let Ok(sources) = objects
            .iter()
            .filter(|o| doc.object(hd::Id(o.id)).is_some())
            .map(|o| doc.move_source(hd::Id(o.id)))
            .collect::<Result<Vec<_>, _>>()
        else {
            return Err(g);
        };
        let m = g.total;
        let job = Box::new(move || {
            moved_built(objects, sources, m).map(|made| boolean_bg::Outcome::Moved(Box::new(made)))
        });
        if !self.spawn_job(job, boolean_bg::Commit::GumballMove) {
            return Err(g);
        }
        self.set_job_gumball(g);
        self.hud
            .cmd
            .message("Gumball: moving the exact solids... (Esc cancels)".to_string());
        Ok(Changed {
            redraw: true,
            ..Default::default()
        })
    }

    /// The worker's move finished: the drag's preview goes and its result is applied
    /// exactly as the synchronous release applies it (or its refusal reported).
    pub(super) fn gumball_move_done(
        &mut self,
        g: GumDrag,
        r: Result<boolean_bg::Outcome, String>,
    ) -> Changed {
        self.gumball_preview_clear();
        match r.and_then(|o| match o {
            boolean_bg::Outcome::Moved(made) => Ok(*made),
            _ => Err("not a move".into()),
        }) {
            Ok(made) => self.gumball_finish(g, false, Some(made)),
            Err(e) => {
                self.hud.cmd.message(format!("Gumball: {e}"));
                self.sync();
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
        }
    }

    pub(super) fn gumball_preview_clear(&mut self) {
        self.scene.set_preview(Default::default());
        self.scene.set_drag_hidden(Vec::new());
        self.scene.preview_colored = false;
    }

    /// [`Effect::Transform`] (not a copy) of `names` with the worker's `made` objects:
    /// the same ONE Undo record under the same pending transform.
    pub(super) fn apply_moved(
        &mut self,
        names: &[String],
        m: [f64; 16],
        made: MoveMade,
    ) -> Result<(String, bool), String> {
        let h = &mut self.history;
        if let Some(a) = h.authority.as_mut() {
            a.pending_xform = Some(m);
            a.prepared_solids = made.solids;
            a.prepared_moves = made.moves;
        }
        let geometry = made.geometry;
        // A pure translation carries each moved solid's display along (no re-tessellation
        // after the move: [`crate::exact::Cache::carry_translated`]).
        let translation = (0..3)
            .all(|r| (0..3).all(|c| m[4 * r + c] == if r == c { 1.0 } else { 0.0 }))
            .then_some(())
            .filter(|_| m[12..] == [0.0, 0.0, 0.0, 1.0])
            .map(|_| [m[3], m[7], m[11]]);
        if let Some(v) = translation {
            for (id, g) in &geometry {
                let Geometry::Solid(to) = g else { continue };
                let from = self.scene.doc.objects.iter().find(|o| &o.id == id);
                if let Some(Geometry::Solid(from)) = from.map(|o| &o.geometry) {
                    let from = from.clone();
                    self.scene.exact.carry_translated(*id, &from, to, v);
                }
            }
        }
        let done = h.modify_each(&mut self.scene.doc, names, |id, g| {
            *g = geometry
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, g)| g.clone())
                .ok_or("the object changed while it was moved")?;
            Ok(())
        });
        if let Some(a) = h.authority.as_mut() {
            a.pending_xform = None;
            a.prepared_solids.clear();
            a.prepared_moves.clear();
        }
        let n = done?;
        Ok((n.to_string(), n > 0))
    }
}
