// SPDX-License-Identifier: GPL-3.0-or-later
//! Mobile construction planes (MPlane, #1802): a viewport's construction plane that goes
//! with an object. OURS: reserved document text, one entry per linked pane, beside the
//! planes of `viewport_cplanes`; so linking, moving and Undo are the document's history,
//! and a save keeps the link.
//!
//! The plane itself is the pane's viewport plane. A link that is not automatic keeps the
//! place the plane is due at instead, until [`Transaction::refresh_viewport_mplane`]. Whoever
//! moves an object by a transform says so with [`Transaction::object_moved`], in the same
//! Undo step.
use crate::viewport_cplanes::{place, read_planes, valid, write_planes, ViewportCPlane};
use crate::{Document, Error, Id, Result, Tables, Transaction};
const KEY: &str = "Narwhal3D:ViewportMPlanes";

/// The pane, the object's UUID, the pane's plane before it was linked, and where its plane
/// is due when it does not follow by itself.
type Link = (usize, String, ViewportCPlane, Option<ViewportCPlane>);

fn read(text: &[(String, String)]) -> Vec<Link> {
    let raw = text.iter().find(|(k, _)| k == KEY);
    let links: Vec<Link> = raw
        .and_then(|(_, v)| serde_json::from_str(v).ok())
        .unwrap_or_default();
    links
        .into_iter()
        .filter(|(_, _, fixed, due)| valid(fixed) && due.as_ref().is_none_or(valid))
        .collect()
}

fn write(text: &mut Vec<(String, String)>, links: &[Link]) {
    text.retain(|(k, _)| k != KEY);
    if !links.is_empty() {
        let raw = serde_json::to_string(links).expect("validated finite CPlanes");
        text.push((KEY.into(), raw));
    }
}

/// `pane` follows an object, with its fixed plane and where its plane is due, or nothing
/// any more.
pub(crate) fn link(
    text: &mut Vec<(String, String)>,
    pane: usize,
    to: Option<(Id, ViewportCPlane, Option<ViewportCPlane>)>,
) {
    let old = read(text);
    let mut links = old.clone();
    links.retain(|(k, ..)| *k != pane);
    links.extend(to.map(|(id, fixed, due)| (pane, id.to_uuid_string(), fixed, due)));
    links.sort_by_key(|(k, ..)| *k);
    if links != old {
        write(text, &links);
    }
}

/// No pane follows an object any more.
pub(crate) fn unlink_all(text: &mut Vec<(String, String)>) {
    write(text, &[]);
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|k| a[k] * b[k]).sum()
}

fn unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = dot(v, v).sqrt();
    (n.is_finite() && n > 1e-12).then(|| v.map(|c| c / n))
}

/// `p` under the row-major affine `m`. The axes stay unit and square: X goes where `m`
/// takes it, Y into the plane `m` takes X and Y to. `None`: that plane has no area.
fn moved(p: &ViewportCPlane, m: &[f64; 16]) -> Option<ViewportCPlane> {
    let turn = |v: [f64; 3]| [0, 4, 8].map(|r| dot([m[r], m[r + 1], m[r + 2]], v));
    let o = turn(p[0]);
    let origin = [o[0] + m[3], o[1] + m[7], o[2] + m[11]];
    let translation = (0..3).all(|r| (0..3).all(|c| m[4 * r + c] == f64::from(u8::from(r == c))));
    if translation {
        return Some([origin, p[1], p[2], p[3]]);
    }
    let x = unit(turn(p[1]))?;
    let y = unit(turn(p[2]))?;
    let along = dot(x, y);
    let y = unit([0, 1, 2].map(|k| y[k] - along * x[k]))?;
    let z = [
        x[1] * y[2] - x[2] * y[1],
        x[2] * y[0] - x[0] * y[2],
        x[0] * y[1] - x[1] * y[0],
    ];
    Some([origin, x, y, z]).filter(valid)
}

impl Document {
    /// The object that `pane`'s construction plane goes with, and the plane it had before.
    pub fn viewport_mplane(&self, pane: usize) -> Option<(Id, ViewportCPlane)> {
        let mut links = read(&self.document_text).into_iter();
        let (_, object, fixed, _) = links.find(|(k, ..)| *k == pane)?;
        Some((Id::parse_uuid(&object)?, fixed))
    }

    /// Where the linked plane of `pane` is due when it waits for
    /// [`Transaction::refresh_viewport_mplane`]; `None` when it follows by itself.
    pub fn viewport_mplane_due(&self, pane: usize) -> Option<ViewportCPlane> {
        let mut links = read(&self.document_text).into_iter();
        links.find(|(k, ..)| *k == pane)?.3
    }
}

impl Transaction<'_> {
    /// `pane` takes `plane`, which goes with `object` from now on: with `automatic` by
    /// itself, otherwise when it is refreshed. Linking it again keeps
    /// the plane from before the first link as the one to return to.
    pub fn set_viewport_mplane(
        &mut self,
        pane: usize,
        object: Id,
        plane: ViewportCPlane,
        automatic: bool,
    ) -> Result<()> {
        if self.document().object(object).is_none() {
            return Err(Error::new("no such object"));
        }
        if !valid(&plane) {
            return Err(Error::new("refused: invalid viewport construction plane"));
        }
        let first = self.document().viewport_mplane(pane).map(|(_, f)| f);
        self.change_tables(|t| {
            let before = place(&mut t.document_text, pane, plane)?;
            let fixed = first.unwrap_or(before);
            let due = (!automatic).then_some(plane);
            link(&mut t.document_text, pane, Some((object, fixed, due)));
            Ok(())
        })
    }

    /// `pane` returns to its plane from before the link.
    pub fn remove_viewport_mplane(&mut self, pane: usize) -> Result<()> {
        let (_, fixed) = self
            .document()
            .viewport_mplane(pane)
            .ok_or_else(|| Error::new("no construction plane follows an object here"))?;
        self.set_viewport_cplane(pane, fixed)
    }

    /// The linked plane of `pane` goes to where its object took it, and from now on follows
    /// by itself or not. A plane that did is there already.
    pub fn refresh_viewport_mplane(&mut self, pane: usize, automatic: bool) -> Result<()> {
        let (object, fixed) = self
            .document()
            .viewport_mplane(pane)
            .ok_or_else(|| Error::new("no construction plane follows an object here"))?;
        let due = self.document().viewport_mplane_due(pane);
        self.change_tables(|t| {
            let text = &mut t.document_text;
            let plane = due
                .or_else(|| read_planes(text)?.get(pane).copied())
                .ok_or_else(|| Error::new("refused: no such viewport"))?;
            place(text, pane, plane)?;
            link(
                text,
                pane,
                Some((object, fixed, (!automatic).then_some(plane))),
            );
            Ok(())
        })
    }

    /// `object` was moved by the row-major affine `m`: the construction planes linked to it
    /// go along. One that `m` would flatten to a line keeps its axes.
    pub fn object_moved(&mut self, object: Id, m: &[f64; 16]) -> Result<()> {
        let panes = linked(&self.document().document_text, object);
        if panes.is_empty() {
            return Ok(());
        }
        self.change_tables(|t: &mut Tables| {
            let Some(mut planes) = read_planes(&t.document_text) else {
                return Ok(());
            };
            let go = |p: &ViewportCPlane| {
                moved(p, m).unwrap_or_else(|| {
                    let at = |r: usize| dot([m[r], m[r + 1], m[r + 2]], p[0]) + m[r + 3];
                    [[at(0), at(4), at(8)], p[1], p[2], p[3]]
                })
            };
            let mut links = read(&t.document_text);
            for (pane, _, _, due) in links.iter_mut().filter(|l| panes.contains(&l.0)) {
                // A plane that waits stays; where it is due goes on.
                if let Some(p) = due.as_mut().or(planes.get_mut(*pane)) {
                    *p = go(p);
                }
            }
            write_planes(&mut t.document_text, &planes);
            write(&mut t.document_text, &links);
            Ok(())
        })
    }
}

fn linked(text: &[(String, String)], object: Id) -> Vec<usize> {
    let links = read(text).into_iter();
    links
        .filter(|(_, id, ..)| Id::parse_uuid(id) == Some(object))
        .map(|(pane, ..)| pane)
        .collect()
}
