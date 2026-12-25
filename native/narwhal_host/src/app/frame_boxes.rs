// SPDX-License-Identifier: GPL-3.0-or-later
//! A turned Gumball frame's box of an exact solid, measured on a WORKER in a live session
//! (OURS). In a world-axis frame the box is the solid's kept exact world box permuted
//! (`selection_centre_in`); a turned frame has no exact shortcut -- the box of a rotated
//! box is not the tight box of the rotated solid -- so the solid is transformed into the
//! frame in OCCT and measured, exactly as the synchronous path does, but off the UI
//! thread. Until it arrives the Gumball keeps its last centre in that frame;
//! [`App::frame_boxes_poll`] re-shows it with the exact box.
use super::*;
use crate::exact::Source;
use std::sync::mpsc;

/// A frame's rows, bit for bit (the cache key with the object's id and source).
type Rows = [u64; 9];

fn rows_of(ax: &[P3; 3]) -> Rows {
    std::array::from_fn(|k| ax[k / 3][k % 3].to_bits())
}

/// The box of `g` in the frame whose rows are `ax` (world -> frame): the synchronous
/// path's measure (an OCCT transform + tight bounds for a solid).
pub(super) fn measure_in_frame(g: &Geometry, ax: &[P3; 3]) -> Option<(P3, P3)> {
    let mut m = [0.0; 16];
    for r in 0..3 {
        m[r * 4..r * 4 + 3].copy_from_slice(&ax[r]);
    }
    m[15] = 1.0;
    let mut g = g.clone();
    geom::transform(&mut g, &m)
        .ok()
        .and_then(|()| geom::bounds(&g))
}

struct Kept {
    id: [u8; 16],
    source: Source,
    rows: Rows,
    measured: Option<(P3, P3)>,
}

type Arrived = ([u8; 16], Source, Rows, Option<(P3, P3)>);

pub(super) struct FrameBoxes {
    kept: Vec<Kept>,
    pending: Vec<([u8; 16], Source, Rows)>,
    send: mpsc::Sender<Arrived>,
    arrived: mpsc::Receiver<Arrived>,
    /// The last centre given in each frame (shown while a box is measured).
    last: Vec<(Rows, P3)>,
}

/// At most this many boxes are kept (the oldest go first).
const KEEP: usize = 64;

impl Default for FrameBoxes {
    fn default() -> Self {
        let (send, arrived) = mpsc::channel();
        FrameBoxes {
            kept: Vec::new(),
            pending: Vec::new(),
            send,
            arrived,
            last: Vec::new(),
        }
    }
}

impl FrameBoxes {
    /// The measured box of solid `id` (`g`, source `s`) in frame `ax`; `Err(())` while it
    /// is measured on its worker (requested here once).
    pub(super) fn get(
        &mut self,
        id: [u8; 16],
        s: &Source,
        g: &Geometry,
        ax: &[P3; 3],
    ) -> Result<Option<(P3, P3)>, ()> {
        let rows = rows_of(ax);
        if let Some(k) = self
            .kept
            .iter()
            .find(|k| k.id == id && k.rows == rows && &k.source == s)
        {
            return Ok(k.measured);
        }
        if !self
            .pending
            .iter()
            .any(|p| p.0 == id && p.2 == rows && &p.1 == s)
        {
            let send = self.send.clone();
            let (shape, frame, source) = (g.clone(), *ax, s.clone());
            let spawned = std::thread::Builder::new()
                .name("frame-box".into())
                .spawn(move || {
                    let _ = send.send((id, source, rows, measure_in_frame(&shape, &frame)));
                });
            if spawned.is_err() {
                // No worker: measured here, as the synchronous path does.
                return Ok(measure_in_frame(g, ax));
            }
            self.pending.push((id, s.clone(), rows));
        }
        Err(())
    }

    pub(super) fn remember(&mut self, ax: &[P3; 3], centre: P3) {
        let rows = rows_of(ax);
        self.last.retain(|l| l.0 != rows);
        self.last.push((rows, centre));
        if self.last.len() > KEEP {
            self.last.remove(0);
        }
    }

    pub(super) fn last(&self, ax: &[P3; 3]) -> Option<P3> {
        let rows = rows_of(ax);
        self.last.iter().find(|l| l.0 == rows).map(|l| l.1)
    }

    /// Takes the boxes measured meanwhile; `true` when any arrived.
    fn take_arrived(&mut self) -> bool {
        let mut any = false;
        while let Ok((id, source, rows, measured)) = self.arrived.try_recv() {
            self.pending
                .retain(|p| !(p.0 == id && p.2 == rows && p.1 == source));
            self.kept.push(Kept {
                id,
                source,
                rows,
                measured,
            });
            if self.kept.len() > KEEP {
                self.kept.remove(0);
            }
            any = true;
        }
        any
    }

    pub(super) fn busy(&self) -> bool {
        !self.pending.is_empty()
    }
}

impl App {
    /// The event loop's turn for turned-frame boxes measured on their worker: the
    /// Gumball is re-shown with them (never waits).
    pub fn frame_boxes_poll(&mut self) -> Changed {
        if !self.frame_boxes.get_mut().take_arrived() {
            return Changed::default();
        }
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// A turned-frame box is being measured on its worker.
    pub fn frame_boxes_busy(&self) -> bool {
        self.frame_boxes.borrow().busy()
    }
}
