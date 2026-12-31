// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipping planes and lights: document objects that are not manufacturable geometry.
//! A clipping plane only changes the display of the viewports it names (the document's
//! geometry is never cut); a light only lights the Rendered display. Both are openNURBS
//! objects (ON_ClippingPlaneSurface, ON_Light) carried exactly, saved in `.3dm` and
//! `.narwhal`, moved by `transformed_object` and edited as one Undo record each.
use crate::display::{self, ClippingPlane, DisplayGeometry, Light};
use crate::{Document, Error, Id, Object, Payload, Result, Transaction};
use std::sync::Arc;

impl Document {
    /// The clipping plane `id`, if it is one.
    pub fn clipping_plane(&self, id: Id) -> Option<ClippingPlane> {
        if self.object(id)?.geometry.class != "ON_ClippingPlaneSurface" {
            return None;
        }
        match self.display(id).ok()? {
            DisplayGeometry::ClippingPlane(c) => Some(c),
            _ => None,
        }
    }

    /// The light `id`, if it is one.
    pub fn light(&self, id: Id) -> Option<Light> {
        if self.object(id)?.geometry.class != "ON_Light" {
            return None;
        }
        match self.display(id).ok()? {
            DisplayGeometry::Light(l) => Some(l),
            _ => None,
        }
    }

    /// Every clipping plane, in document order.
    pub fn clipping_planes(&self) -> Vec<(Id, ClippingPlane)> {
        self.object_ids()
            .iter()
            .filter_map(|&id| Some((id, self.clipping_plane(id)?)))
            .collect()
    }

    /// Every light, in document order.
    pub fn lights(&self) -> Vec<(Id, Light)> {
        self.object_ids()
            .iter()
            .filter_map(|&id| Some((id, self.light(id)?)))
            .collect()
    }

    fn with_archive(&self, id: Id, archive: Vec<u8>) -> Result<Object> {
        let mut o = self
            .object(id)
            .cloned()
            .ok_or_else(|| Error::new("no such object"))?;
        o.geometry.payload = Payload::Archive(Arc::from(archive));
        Ok(o)
    }

    /// The clipping plane `id` with `c` as its plane, size, state and viewports.
    pub fn object_with_clipping_plane(&self, id: Id, c: &ClippingPlane) -> Result<Object> {
        self.clipping_plane(id)
            .ok_or_else(|| Error::new("the object is not a clipping plane"))?;
        let base = self.geometry_archive(id)?;
        self.with_archive(id, display::clipping_plane_archive(c, Some(&base))?)
    }

    /// The light `id` as `l`.
    pub fn object_with_light(&self, id: Id, l: &Light) -> Result<Object> {
        self.light(id)
            .ok_or_else(|| Error::new("the object is not a light"))?;
        let base = self.geometry_archive(id)?;
        self.with_archive(id, display::light_archive(l, Some(&base))?)
    }
}

impl Transaction<'_> {
    /// A new clipping plane on the current layer.
    pub fn add_clipping_plane(&mut self, c: &ClippingPlane) -> Result<Id> {
        let doc = self.document();
        let o = doc.new_object(
            Arc::from(display::clipping_plane_archive(c, None)?),
            doc.current_layer(),
        )?;
        self.add_object(o)
    }

    /// A new light on the current layer.
    pub fn add_light(&mut self, l: &Light) -> Result<Id> {
        let doc = self.document();
        let o = doc.new_object(
            Arc::from(display::light_archive(l, None)?),
            doc.current_layer(),
        )?;
        self.add_object(o)
    }
}
