// SPDX-License-Identifier: GPL-3.0-or-later
//! Mobile construction planes (MPlane, #1802): a viewport's construction plane that goes
//! with an object. OURS: reserved document text, one entry per linked pane, beside the
//! planes of `viewport_cplanes`; so linking, moving and Undo are the document's history,
//! and a save keeps the link.
//!
//! The plane itself is the pane's viewport plane. Whoever moves an object by a transform
//! says so with [`Transaction::object_moved`], in the same Undo step.
use crate::viewport_cplanes::{place, read_planes, valid, write_planes, ViewportCPlane};
use crate::{Document, Error, Id, Result, Tables, Transaction};
const KEY: &str = "Narwhal3D:ViewportMPlanes";

/// The pane, the object's UUID, and the pane's plane before it was linked.
type Link = (usize, String, ViewportCPlane);

fn read(text: &[(String, String)]) -> Vec<Link> {
    let raw = text.iter().find(|(k, _)| k == KEY);
    let links: Vec<Link> = raw
        .and_then(|(_, v)| serde_json::from_str(v).ok())
        .unwrap_or_default();
    links
        .into_iter()
        .filter(|(.., fixed)| valid(fixed))
        .collect()
}

/// `pane` follows an object, with its fixed plane, or nothing any more.
pub(crate) fn link(
    text: &mut Vec<(String, String)>,
    pane: usize,
    to: Option<(Id, ViewportCPlane)>,
) {
    let old = read(text);
    let mut links = old.clone();
    links.retain(|(k, ..)| *k != pane);
    links.extend(to.map(|(id, fixed)| (pane, id.to_uuid_string(), fixed)));
    links.sort_by_key(|(k, ..)| *k);
    if links == old {
        return;
    }
    text.retain(|(k, _)| k != KEY);
    if !links.is_empty() {
        let raw = serde_json::to_string(&links).expect("validated finite CPlanes");
        text.push((KEY.into(), raw));
    }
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
        let (_, object, fixed) = links.find(|(k, ..)| *k == pane)?;
        Some((Id::parse_uuid(&object)?, fixed))
    }
}

impl Transaction<'_> {
    /// `pane` takes `plane`, which goes with `object` from now on. Linking it again keeps
    /// the plane from before the first link as the one to return to.
    pub fn set_viewport_mplane(
        &mut self,
        pane: usize,
        object: Id,
        plane: ViewportCPlane,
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
            link(&mut t.document_text, pane, Some((object, fixed)));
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
            for pane in panes {
                let Some(p) = planes.get_mut(pane) else {
                    continue;
                };
                *p = moved(p, m).unwrap_or_else(|| {
                    let o = p[0];
                    let at = |r: usize| dot([m[r], m[r + 1], m[r + 2]], o) + m[r + 3];
                    [[at(0), at(4), at(8)], p[1], p[2], p[3]]
                });
            }
            write_planes(&mut t.document_text, &planes);
            Ok(())
        })
    }
}

fn linked(text: &[(String, String)], object: Id) -> Vec<usize> {
    let links = read(text).into_iter();
    links
        .filter(|(_, id, _)| Id::parse_uuid(id) == Some(object))
        .map(|(pane, ..)| pane)
        .collect()
}
