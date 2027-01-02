// SPDX-License-Identifier: GPL-3.0-or-later
//! Details (#1778): windows on a layout page that show the model through a camera of their
//! own. A detail is an object of the document on its page ([`crate::Attributes::page`]):
//! openNURBS' `ON_DetailView`. One that was in the opened file is kept as it is there.
use crate::display::{self, DisplayGeometry};
use crate::{Document, Error, Id, NamedView, Object, Payload, Result, Transaction};
use std::sync::Arc;

/// A detail as the file has it.
#[derive(Clone, Debug, PartialEq)]
pub struct DetailRecord {
    /// Left, bottom, right and top on the page, in the page's unit.
    pub rect: [f64; 4],
    /// The page length : model length it is locked at; 0 when it is not.
    pub page_per_model: f64,
    pub view: NamedView,
}

/// A detail of a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Detail {
    /// Left, bottom, right and top in millimetres from the page's lower left corner.
    pub rect_mm: [f64; 4],
    /// Page length : model length. `None`: a perspective view, or a size that is not known.
    pub scale: Option<f64>,
    /// Its camera, in the model's units. The frustum has the proportions of the rectangle.
    pub view: NamedView,
}

impl Document {
    pub(crate) fn is_detail(&self, id: Id) -> bool {
        let o = self.object(id);
        o.is_some_and(|o| o.geometry.class == "ON_DetailView")
    }

    /// The length of a model unit in millimetres; 1 for a model without a unit.
    pub fn model_unit_mm(&self) -> f64 {
        const MILLIMETRES: u32 = 2;
        let mm = match self.units().0 {
            crate::CUSTOM_UNITS => {
                let metres = self.custom_unit_scale().ok().flatten();
                metres.and_then(|m| crate::custom_unit_mm(m).ok())
            }
            code => Self::unit_scale(code, MILLIMETRES).ok(),
        };
        mm.unwrap_or(1.0)
    }

    /// `o` for a model whose lengths are `factor` times what they were, if it is a detail.
    pub(crate) fn detail_scaled(&self, mut o: Object, factor: f64) -> Result<Option<Object>> {
        if !self.is_detail(o.id) {
            return Ok(None);
        }
        let base = self.geometry_archive(o.id)?;
        let DisplayGeometry::Detail(mut d) = display::decode(&base)? else {
            return Ok(None);
        };
        d.view.location = d.view.location.map(|v| v * factor);
        d.view.target = d.view.target.map(|v| v * factor);
        d.view.frustum = d.view.frustum.map(|v| v * factor);
        let archive = display::detail_archive(&d, Some(&base))?;
        o.geometry.payload = Payload::Archive(Arc::from(archive));
        Ok(Some(o))
    }

    /// The details on `page` that are not hidden, in document order.
    pub fn details(&self, page: Id) -> Vec<(Id, Detail)> {
        let shown = self.objects_on(page).into_iter();
        shown
            .filter(|id| self.object(*id).is_some_and(|o| !o.attributes.hidden()))
            .filter_map(|id| Some((id, self.detail(id)?)))
            .collect()
    }

    fn detail(&self, id: Id) -> Option<Detail> {
        if !self.is_detail(id) {
            return None;
        }
        let Ok(DisplayGeometry::Detail(d)) = self.display(id) else {
            return None;
        };
        let rect_mm = d.rect.map(|v| v * self.page_unit_mm);
        let mut view = d.view;
        let [w, h] = [rect_mm[2] - rect_mm[0], rect_mm[3] - rect_mm[1]];
        if !(w > 0.0 && h > 0.0) {
            return None;
        }
        let [l, r, b, t, ..] = view.frustum;
        if !(r > l && t > b) {
            return None;
        }
        // The locked scale decides, else the frustum's width; the height follows the
        // rectangle, as it does when the file is drawn.
        let locked = (view.parallel && d.page_per_model > 0.0)
            .then(|| w / d.page_per_model / self.model_unit_mm());
        let half = [
            locked.unwrap_or(r - l) / 2.0,
            locked.unwrap_or(r - l) * h / w / 2.0,
        ];
        let mid = [(l + r) / 2.0, (b + t) / 2.0];
        view.frustum[..4].copy_from_slice(&[
            mid[0] - half[0],
            mid[0] + half[0],
            mid[1] - half[1],
            mid[1] + half[1],
        ]);
        let scale = view
            .parallel
            .then(|| w / (2.0 * half[0] * self.model_unit_mm()));
        Some(Detail {
            rect_mm,
            scale,
            view,
        })
    }

    /// Half the width and height of the model that a parallel detail of `w` x `h`
    /// millimetres shows at `scale`, in the model's units.
    pub fn detail_half_size(&self, w: f64, h: f64, scale: f64) -> [f64; 2] {
        [w, h].map(|mm| mm / scale / self.model_unit_mm() / 2.0)
    }
}

impl Transaction<'_> {
    /// Adds a detail to the layout page `page`, on `layer`. With `lock` a parallel one keeps
    /// its scale.
    pub fn add_detail(&mut self, page: Id, d: &Detail, lock: bool, layer: Id) -> Result<Id> {
        let doc = self.document();
        if !doc.layouts.iter().any(|p| p.id == page) {
            return Err(Error::new("no such layout"));
        }
        let [l, b, r, t] = d.rect_mm;
        let finite = [l, b, r, t].iter().all(|v| v.is_finite());
        if !(finite && r > l && t > b) {
            return Err(Error::new("refused: a detail needs a width and a height"));
        }
        let mut record = DetailRecord {
            rect: d.rect_mm.map(|v| v / doc.page_unit_mm),
            page_per_model: d.scale.filter(|_| lock && d.view.parallel).unwrap_or(0.0),
            view: d.view.clone(),
        };
        record.view.id = Id::new_random();
        let archive = display::detail_archive(&record, None)?;
        let mut o = doc.new_object(Arc::from(archive), layer)?;
        // OURS: the object and its viewport have one id.
        o.id = record.view.id;
        o.attributes.page = page;
        self.add_object(o)
    }
}
