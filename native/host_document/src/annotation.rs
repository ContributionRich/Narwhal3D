// SPDX-License-Identifier: GPL-3.0-or-later
//! Text, leaders, dimensions and hatches: create and edit them as transactions (one Undo
//! record per committed transaction), and describe them.
//!
//! Defaults (our spec, matching the application's measured behaviour):
//! * a text or leader is placed on the given plane (the active construction plane),
//!   justified left/top, in the document's current dimension style, so its height is
//!   that style's text height (1 for the built-in default style);
//! * a hatch uses the Solid pattern, rotation 0 and scale 1 unless told otherwise.
//!
//! A text may have its own height: a dimension-style override of the text height only,
//! carried in the object and through save. Nothing else creates overrides.
//! A hatch keeps its boundaries as exact curves in its plane (arcs stay arcs, NURBS stay
//! NURBS); a boundary that is not closed and coplanar is refused.

use crate::{ffi, DimStyle, Error, Id, Object, Result, Transaction};
use std::sync::Arc;

/// A plane: origin and two in-plane axes (x, y).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnnotationPlane {
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
}

impl AnnotationPlane {
    pub const WORLD_XY: AnnotationPlane = AnnotationPlane {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
    };
    fn flat(&self) -> [f64; 9] {
        let mut out = [0.0; 9];
        out[..3].copy_from_slice(&self.origin);
        out[3..6].copy_from_slice(&self.x_axis);
        out[6..].copy_from_slice(&self.y_axis);
        out
    }
}

/// The dimension kinds host_document creates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DimensionKind {
    /// Horizontal along the plane's x axis: points = extension 1, extension 2, line point.
    Linear,
    /// Parallel to the extension points: points as `Linear`.
    Aligned,
    /// points = center, a point on the circle, line point.
    Radius,
    Diameter,
    /// points = center, a point on each ray, a point on the arc.
    Angular,
    /// points = base, defining point, leader point (`add_ordinate_dimension` creates one).
    Ordinate,
}

/// The Solid hatch pattern: openNURBS' built-in {B319435D-86B6-4D89-972D-1F75FEF0D950}.
pub const SOLID_PATTERN: Id = Id([
    0x5d, 0x43, 0x19, 0xb3, 0xb6, 0x86, 0x89, 0x4d, 0x97, 0x2d, 0x1f, 0x75, 0xfe, 0xf0, 0xd9, 0x50,
]);

/// openNURBS' built-in default dimension style {25B90869-0022-4E04-B498-98B4175F65FD}:
/// what a document with no current style of its own annotates in.
pub const DEFAULT_DIM_STYLE: Id = Id([
    0x69, 0x08, 0xb9, 0x25, 0x22, 0x00, 0x04, 0x4e, 0xb4, 0x98, 0x98, 0xb4, 0x17, 0x5f, 0x65, 0xfd,
]);

/// A hatch's pattern, rotation (radians, ccw about the hatch plane's origin) and scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HatchSettings {
    pub pattern: Id,
    pub rotation: f64,
    pub scale: f64,
}

impl Default for HatchSettings {
    fn default() -> Self {
        HatchSettings {
            pattern: SOLID_PATTERN,
            rotation: 0.0,
            scale: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnotationKind {
    Text,
    Leader,
    Dimension(DimensionKind),
    Hatch,
}

/// The background mask behind an annotation's text (openNURBS `ON_TextMask`): the
/// annotation's own, else its dimension style's.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMask {
    /// The mask is drawn. Its fill and margin are kept while it is not.
    pub on: bool,
    /// The fill's colour; None: the background of the view.
    pub color: Option<[u8; 3]>,
    /// How far the mask reaches beyond the text, in model units.
    pub margin: f64,
}

/// What an annotation or hatch object is.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationInfo {
    /// The object described.
    pub id: Id,
    pub kind: AnnotationKind,
    /// Plain text of a text or leader; a dimension's own text, where "<>" stands for
    /// the measurement (a new dimension's text is "<>").
    pub text: String,
    /// The text as displayed (a dimension's with its measurement in document units).
    pub display_text: String,
    pub dim_style: Id,
    /// A dimension's measured value: a length, or an angle in radians (0 for others).
    pub measurement: f64,
    /// openNURBS ON::TextHorizontalAlignment / ON::TextVerticalAlignment values.
    pub alignment: (u8, u8),
    /// The annotation's own text height when it overrides its style's.
    pub text_height_override: Option<f64>,
    pub hatch: Option<HatchSettings>,
    /// Per hatch loop, the openNURBS class of its (exact, 2D) curve.
    pub loop_classes: Vec<String>,
    /// The plane the annotation (and its text) lies in; `WORLD_XY` for a hatch.
    pub plane: AnnotationPlane,
    /// The text height drawn: the override, else the style's.
    pub text_height: f64,
    /// The style's arrowhead size.
    pub arrow_size: f64,
    /// The model space scale (openNURBS DimScale): text and arrowheads are drawn at their
    /// sizes times this (1 unless the annotation overrides it; ScaleTextHeight).
    pub model_scale: f64,
    /// Definition points in world coordinates (a hatch: its pattern base point):
    /// linear/aligned: extension 1, extension 2, arrow 1, arrow 2, dimension line, text;
    /// angular: centre, ray point 1, ray point 2, arrow 1, arrow 2, dimension line, text;
    /// radius/diameter: centre, radius point, dimension line, knee;
    /// ordinate: base, defining point, leader point, kink 1, kink 2;
    /// leader: its points; text: none.
    pub points: Vec<[f64; 3]>,
    /// The mask behind its text (a hatch has none).
    pub mask: TextMask,
}

/// openNURBS ON::TextHorizontalAlignment::Left / ON::TextVerticalAlignment::Top.
pub const ALIGN_LEFT: u8 = 0;
pub const ALIGN_TOP: u8 = 0;

struct Reader<'a>(&'a [u8], usize);
impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let s = self
            .0
            .get(self.1..self.1 + n)
            .ok_or_else(|| Error::new("truncated annotation description"))?;
        self.1 += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn id(&mut self) -> Result<Id> {
        Ok(Id(self.take(16)?.try_into().unwrap()))
    }
    fn str(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
}

/// What [`Transaction::import_dim_styles`] did, by style name in the file's order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportedDimStyles {
    pub added: Vec<String>,
    /// Styles of this document that took over the file's settings.
    pub replaced: Vec<String>,
    /// The name is taken here and the settings differ: this document's style was kept.
    pub kept: Vec<String>,
    /// Here already with the same settings.
    pub same: Vec<String>,
    /// Not taken: the style draws its arrows with a block of the file.
    pub block_arrows: Vec<String>,
}

/// A style as read from its document, or why it is not one to copy.
enum StyleRead {
    Style(DimStyle),
    BlockArrow,
}

impl crate::Document {
    /// Style `from` of this document's file with all its settings, its lengths times
    /// `scale` into length unit `unit`, as the style `id` named `name`.
    fn read_dim_style(
        &self,
        from: Id,
        (scale, unit): (f64, u32),
        id: Id,
        name: &str,
    ) -> Result<StyleRead> {
        let raw = self.native.dim_style(&from.0, (scale, unit), &id.0, name)?;
        let mut r = Reader(&raw, 0);
        Ok(match r.u8()? {
            1 => StyleRead::BlockArrow,
            _ => StyleRead::Style(DimStyle {
                id,
                name: name.to_owned(),
                text_height: r.f64()?,
                arrow_size: r.f64()?,
                archive: Some(raw[r.1..].into()),
            }),
        })
    }

    /// Is `now`, a style of this document, already what `new` would make it?
    fn same_dim_style(&self, now: &DimStyle, new: &DimStyle) -> bool {
        if (now.text_height, now.arrow_size) != (new.text_height, new.arrow_size) {
            return false;
        }
        if now.archive.is_some() {
            return now.archive == new.archive;
        }
        let own = self.read_dim_style(now.id, (1.0, self.units), now.id, &now.name);
        matches!(own, Ok(StyleRead::Style(own)) if own.archive == new.archive)
    }

    /// Takes over a style table. Annotations draw at their style's sizes, so when a style
    /// that is here changes, they (and the blocks that may hold them) count as changed.
    pub(crate) fn set_dim_styles(&mut self, styles: &[DimStyle]) {
        let restyled = self
            .dim_styles
            .iter()
            .any(|d| !styles.iter().any(|s| s == d));
        self.dim_styles = styles.to_vec();
        if restyled {
            let drawn = |o: &&Object| {
                let class = o.geometry.class.as_str();
                o.geometry.instance.is_some()
                    || class.starts_with("ON_Dim")
                    || matches!(class, "ON_Text" | "ON_Leader")
            };
            let ids = self.objects.values().filter(drawn).map(|o| o.id);
            self.changed.extend(ids);
        }
    }

    /// The style a new annotation uses: (id, text height, arrow size); 0 sizes mean
    /// openNURBS' built-in default style.
    fn style_of(&self, id: Id) -> ([u8; 16], f64, f64) {
        match self.dim_styles.iter().find(|d| d.id == id) {
            Some(d) => (id.0, d.text_height, d.arrow_size),
            None if id == Id::NIL => (DEFAULT_DIM_STYLE.0, 0.0, 0.0),
            None => (id.0, 0.0, 0.0),
        }
    }

    /// A dimension's text position: whether it sits at its default point, and the
    /// text point in the dimension's plane (an error for anything but a dimension).
    pub fn dimension_text_state(&self, id: Id) -> Result<(bool, [f64; 2])> {
        let raw = ffi::dim_text_state(&self.geometry_archive(id)?)?;
        let mut r = Reader(&raw, 0);
        let default = r.u8()? != 0;
        Ok((default, [r.f64()?, r.f64()?]))
    }

    /// Describe a text, leader, dimension or hatch object.
    pub fn annotation_info(&self, id: Id) -> Result<AnnotationInfo> {
        let bytes = self.geometry_archive(id)?;
        let raw = self.native.annotation_info(&bytes, self.units)?;
        let mut r = Reader(&raw, 0);
        let kind = match r.u8()? {
            1 => AnnotationKind::Text,
            2 => AnnotationKind::Leader,
            3 => AnnotationKind::Dimension(DimensionKind::Linear),
            4 => AnnotationKind::Dimension(DimensionKind::Aligned),
            5 => AnnotationKind::Dimension(DimensionKind::Radius),
            6 => AnnotationKind::Dimension(DimensionKind::Diameter),
            7 => AnnotationKind::Dimension(DimensionKind::Angular),
            8 => AnnotationKind::Hatch,
            9 => AnnotationKind::Dimension(DimensionKind::Ordinate),
            k => return Err(Error::new(format!("unknown annotation kind {k}"))),
        };
        let text = r.str()?;
        let display_text = r.str()?;
        let dim_style = r.id()?;
        let measurement = r.f64()?;
        let alignment = (r.u8()?, r.u8()?);
        let own_height = r.f64()?;
        let text_height_override = (own_height > 0.0).then_some(own_height);
        let (mut hatch, mut loop_classes) = (None, Vec::new());
        let (mut plane, mut points) = (AnnotationPlane::WORLD_XY, Vec::new());
        let (mut text_height, mut arrow_size, mut model_scale) = (0.0, 0.0, 1.0);
        let (mut text_height, mut arrow_size) = (0.0, 0.0);
        let mut mask = TextMask::default();
        let p3 = |r: &mut Reader| -> Result<[f64; 3]> { Ok([r.f64()?, r.f64()?, r.f64()?]) };
        if kind != AnnotationKind::Hatch {
            plane = AnnotationPlane {
                origin: p3(&mut r)?,
                x_axis: p3(&mut r)?,
                y_axis: p3(&mut r)?,
            };
            let (default_h, default_a) = (r.f64()?, r.f64()?);
            for _ in 0..r.u32()? {
                points.push(p3(&mut r)?);
            }
            model_scale = r.f64()?;
            let (_, h, a) = self.style_of(dim_style);
            text_height = text_height_override.unwrap_or(if h > 0.0 { h } else { default_h });
            arrow_size = if a > 0.0 { a } else { default_a };
            let (on, colored) = (r.u8()? != 0, r.u8()? != 0);
            let color = [r.u8()?, r.u8()?, r.u8()?];
            mask = TextMask {
                on,
                color: colored.then_some(color),
                margin: r.f64()?,
            };
        } else {
            hatch = Some(HatchSettings {
                pattern: r.id()?,
                rotation: r.f64()?,
                scale: r.f64()?,
            });
            for _ in 0..r.u32()? {
                loop_classes.push(r.str()?);
            }
            for _ in 0..r.u32()? {
                points.push(p3(&mut r)?);
            }
        }
        Ok(AnnotationInfo {
            id,
            kind,
            text,
            display_text,
            dim_style,
            measurement,
            alignment,
            text_height_override,
            hatch,
            loop_classes,
            plane,
            text_height,
            arrow_size,
            model_scale,
            points,
            mask,
        })
    }

    fn check_hatch_settings(&self, s: &HatchSettings) -> Result<()> {
        if s.pattern != SOLID_PATTERN && !self.hatch_patterns.iter().any(|p| p.id == s.pattern) {
            return Err(Error::new("no such hatch pattern"));
        }
        if !(s.scale > 0.0 && s.scale.is_finite() && s.rotation.is_finite()) {
            return Err(Error::new(
                "a hatch needs a positive scale and a finite rotation",
            ));
        }
        Ok(())
    }
}

fn kind_code(kind: DimensionKind) -> Result<u32> {
    Ok(match kind {
        DimensionKind::Linear => 0,
        DimensionKind::Aligned => 1,
        DimensionKind::Radius => 2,
        DimensionKind::Diameter => 3,
        DimensionKind::Angular => 4,
        DimensionKind::Ordinate => {
            return Err(Error::new(
                "not implemented yet: creating an ordinate dimension",
            ))
        }
    })
}

impl Transaction<'_> {
    /// Copies the annotation styles of `file` with all their settings (lengths converted to
    /// this document's units). A style whose name is taken here, in any case, stays as it
    /// is, or with `overwrite` takes over the file's settings: it keeps its id, so what is
    /// drawn in it follows. The current style stays the current one.
    pub fn import_dim_styles(
        &mut self,
        file: &crate::Document,
        overwrite: bool,
    ) -> Result<ImportedDimStyles> {
        if file.dim_styles.is_empty() {
            return Err(Error::new("the file has no annotation styles"));
        }
        let doc = self.document();
        let unit = doc.units;
        let scale = if file.units == unit {
            1.0
        } else {
            crate::Document::unit_scale(file.units, unit)?
        };
        let mut done = ImportedDimStyles::default();
        let mut styles = doc.dim_styles.clone();
        for from in &file.dim_styles {
            let name = from.name.clone();
            let taken = styles
                .iter()
                .position(|d| d.name.to_lowercase() == name.to_lowercase());
            let (id, named) = match taken {
                Some(k) => (styles[k].id, styles[k].name.clone()),
                None => (Id::new_random(), name.clone()),
            };
            let new = match file.read_dim_style(from.id, (scale, unit), id, &named)? {
                StyleRead::Style(s) => s,
                StyleRead::BlockArrow => {
                    done.block_arrows.push(name);
                    continue;
                }
            };
            match taken {
                None => {
                    styles.push(new);
                    done.added.push(name);
                }
                Some(k) if doc.same_dim_style(&styles[k], &new) => done.same.push(named),
                Some(_) if !overwrite => done.kept.push(named),
                Some(k) => {
                    styles[k] = new;
                    done.replaced.push(named);
                }
            }
        }
        self.change_tables(|t| {
            t.dim_styles = styles;
            Ok(())
        })?;
        Ok(done)
    }

    fn add_geometry(&mut self, geometry: Vec<u8>) -> Result<Id> {
        let doc = self.document();
        let object: Object = doc.new_object(Arc::from(geometry), doc.current_layer())?;
        self.add_object(object)
    }

    fn current_style(&self) -> ([u8; 16], f64, f64) {
        let doc = self.document();
        doc.style_of(doc.current_dim_style())
    }

    /// A text object on `plane`, left/top justified, in the current dimension style.
    /// `height`: its own text height (a style override that saves and reopens); `None`
    /// or the style's height: the style's.
    pub fn add_text(
        &mut self,
        text: &str,
        height: Option<f64>,
        plane: &AnnotationPlane,
    ) -> Result<Id> {
        if height.is_some_and(|h| !(h > 0.0 && h.is_finite())) {
            return Err(Error::new("a text height must be positive"));
        }
        let (id, h, a) = self.current_style();
        self.add_geometry(ffi::build_text(
            (&id, h, a),
            &plane.flat(),
            text,
            height.unwrap_or(0.0),
        )?)
    }

    /// NEW: a screen-facing text dot anchored at a model point.
    pub fn add_text_dot(&mut self, point: [f64; 3], text: &str) -> Result<Id> {
        self.add_geometry(ffi::build_text_dot(&point, text)?)
    }

    /// A leader through `points` (arrow at the first) with `text`, in the current style.
    pub fn add_leader(
        &mut self,
        points: &[[f64; 3]],
        text: &str,
        plane: &AnnotationPlane,
    ) -> Result<Id> {
        let (id, h, a) = self.current_style();
        self.add_geometry(ffi::build_leader((&id, h, a), &plane.flat(), points, text)?)
    }

    /// A dimension of `kind` from its defining points (see [`DimensionKind`]); for the
    /// three-point kinds the fourth point is ignored.
    pub fn add_dimension(
        &mut self,
        kind: DimensionKind,
        points: &[[f64; 3]; 4],
        plane: &AnnotationPlane,
    ) -> Result<Id> {
        let (id, h, a) = self.current_style();
        self.add_geometry(ffi::build_dimension(
            (&id, h, a),
            &plane.flat(),
            kind_code(kind)?,
            points,
        )?)
    }

    /// An ordinate dimension (#1429): the distance of `feature` from `base` along the
    /// plane's x axis (`x_axis`) or y axis, with its leader ending at `leader` and kink
    /// offsets `kinks`, in the current style.
    pub fn add_ordinate_dimension(
        &mut self,
        x_axis: bool,
        [base, feature, leader]: [[f64; 3]; 3],
        kinks: (f64, f64),
        plane: &AnnotationPlane,
    ) -> Result<Id> {
        let (id, h, a) = self.current_style();
        self.add_geometry(ffi::build_dimension(
            (&id, h, a),
            &plane.flat(),
            if x_axis { 5 } else { 6 },
            &[base, feature, leader, [kinks.0, kinks.1, 0.0]],
        )?)
    }

    /// A hatch bounded by closed coplanar curve archives (outer boundary first).
    pub fn add_hatch(&mut self, boundaries: &[&[u8]], settings: &HatchSettings) -> Result<Id> {
        let doc = self.document();
        doc.check_hatch_settings(settings)?;
        let mut plan = (boundaries.len() as u32).to_le_bytes().to_vec();
        for b in boundaries {
            plan.extend_from_slice(&(b.len() as u32).to_le_bytes());
            plan.extend_from_slice(b);
        }
        let bytes = doc.native.build_hatch(
            &plan,
            &settings.pattern.0,
            settings.rotation,
            settings.scale,
            doc.tolerance,
        )?;
        self.add_geometry(bytes)
    }

    /// A hatch of several regions: each loop's archive with whether it is an outer
    /// boundary (each outer loop followed by its holes; the first must be outer).
    pub fn add_hatch_loops(
        &mut self,
        loops: &[(&[u8], bool)],
        settings: &HatchSettings,
    ) -> Result<Id> {
        let doc = self.document();
        doc.check_hatch_settings(settings)?;
        let mut plan = u32::MAX.to_le_bytes().to_vec();
        plan.extend_from_slice(&(loops.len() as u32).to_le_bytes());
        for (b, outer) in loops {
            plan.push(u8::from(*outer));
            plan.extend_from_slice(&(b.len() as u32).to_le_bytes());
            plan.extend_from_slice(b);
        }
        let bytes = doc.native.build_hatch(
            &plan,
            &settings.pattern.0,
            settings.rotation,
            settings.scale,
            doc.tolerance,
        )?;
        self.add_geometry(bytes)
    }

    fn replace_geometry(&mut self, id: Id, geometry: Vec<u8>) -> Result<()> {
        let doc = self.document();
        let mut object = doc
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?
            .clone();
        let info = crate::codec::parse_geometry_info(&ffi::geometry_info(&geometry)?)?;
        object.geometry.class = info.class;
        object.geometry.user_strings = info.user_strings;
        object.geometry.payload = crate::Payload::Archive(Arc::from(geometry));
        self.replace_object(object)
    }

    /// Replace the text of a text, leader or dimension object (in a dimension, "<>"
    /// stands for the measurement).
    pub fn set_annotation_text(&mut self, id: Id, text: &str) -> Result<()> {
        let doc = self.document();
        let info = doc.annotation_info(id)?;
        let (_, h, a) = doc.style_of(info.dim_style);
        let bytes = ffi::edit_text(&doc.geometry_archive(id)?, (h, a), text)?;
        self.replace_geometry(id, bytes)
    }

    /// MatchAnnotation (#1862): `id` takes the dimension style and the own text height
    /// (or none) of the annotation `source`; its points and text stay. `false`: they
    /// already match and nothing changed. Text dots and hatches are refused.
    pub fn match_annotation(&mut self, id: Id, source: Id) -> Result<bool> {
        let doc = self.document();
        let (from, to) = (doc.annotation_info(source)?, doc.annotation_info(id)?);
        let not = |i: &AnnotationInfo| {
            i.kind == AnnotationKind::Hatch
                || doc
                    .object(i.id)
                    .is_some_and(|o| o.geometry.class == "ON_TextDot")
        };
        if not(&from) || not(&to) {
            return Err(Error::new(
                "only texts, leaders and dimensions have annotation properties",
            ));
        }
        if from.dim_style == to.dim_style && from.text_height_override == to.text_height_override {
            return Ok(false);
        }
        let (style, h, a) = doc.style_of(from.dim_style);
        let height = from.text_height_override.unwrap_or(0.0);
        let bytes = ffi::match_annotation(&doc.geometry_archive(id)?, (&style, h, a), height)?;
        self.replace_geometry(id, bytes)?;
        Ok(true)
    }

    /// Put a dimension's text back at its default point (DimRecenterText). `false`:
    /// it was already there and nothing changed. Measurements are untouched.
    pub fn recenter_dimension_text(&mut self, id: Id) -> Result<bool> {
        let doc = self.document();
        if doc.dimension_text_state(id)?.0 {
            return Ok(false);
        }
        let bytes = ffi::dim_text_point(&doc.geometry_archive(id)?, None)?;
        self.replace_geometry(id, bytes)?;
        Ok(true)
    }

    /// Move a dimension's text to the plane point `at`, as a dragged text is.
    pub fn set_dimension_text_point(&mut self, id: Id, at: [f64; 2]) -> Result<()> {
        let doc = self.document();
        doc.dimension_text_state(id)?;
        let bytes = ffi::dim_text_point(&doc.geometry_archive(id)?, Some(at))?;
        self.replace_geometry(id, bytes)
    }

    /// Give a text, leader or dimension its own text height (ScaleTextHeight, #1226); its
    /// plane, points and text stay.
    pub fn set_text_height(&mut self, id: Id, height: f64) -> Result<()> {
        let doc = self.document();
        let info = doc.annotation_info(id)?;
        if info.kind == AnnotationKind::Hatch {
            return Err(Error::new("a hatch has no text height"));
        }
        let (_, h, a) = doc.style_of(info.dim_style);
        let bytes = ffi::set_text_height(&doc.geometry_archive(id)?, (h, a), height)?;
        self.replace_geometry(id, bytes)
    }

    /// Give a text, leader or dimension its own model space scale (ScaleTextHeight,
    /// #1226); its text height, plane, points and text stay.
    pub fn set_model_scale(&mut self, id: Id, scale: f64) -> Result<()> {
        let doc = self.document();
        let info = doc.annotation_info(id)?;
        if info.kind == AnnotationKind::Hatch {
            return Err(Error::new("a hatch has no model space scale"));
        }
        let (_, h, a) = doc.style_of(info.dim_style);
        let bytes = ffi::set_model_scale(&doc.geometry_archive(id)?, (h, a), scale)?;
        self.replace_geometry(id, bytes)
    }

    /// Set the mask behind the text of a text, leader or dimension (TextMask). `false`: it
    /// was so already and nothing changed. A mask turned off keeps its fill and margin.
    pub fn set_text_mask(&mut self, id: Id, mask: &TextMask) -> Result<bool> {
        let doc = self.document();
        let now = doc.annotation_info(id)?;
        if now.kind == AnnotationKind::Hatch {
            return Err(Error::new("a hatch has no text"));
        }
        if now.mask == *mask || (!now.mask.on && !mask.on) {
            return Ok(false);
        }
        let archive = doc.geometry_archive(id)?;
        let bytes = doc
            .native
            .text_mask(&archive, mask.on, mask.color, mask.margin)?;
        self.replace_geometry(id, bytes)?;
        Ok(true)
    }

    /// Change a hatch's pattern, rotation and scale (its boundaries stay as they are).
    pub fn set_hatch(&mut self, id: Id, settings: &HatchSettings) -> Result<()> {
        let doc = self.document();
        doc.check_hatch_settings(settings)?;
        if doc.annotation_info(id)?.kind != AnnotationKind::Hatch {
            return Err(Error::new("not a hatch"));
        }
        let bytes = doc.native.edit_hatch(
            &doc.geometry_archive(id)?,
            &settings.pattern.0,
            settings.rotation,
            settings.scale,
        )?;
        self.replace_geometry(id, bytes)
    }

    /// HatchBase (#1902): move the hatch pattern's base point to world point `p`
    /// (projected to the hatch plane); pattern, rotation, scale and boundaries stay.
    pub fn set_hatch_base(&mut self, id: Id, p: [f64; 3]) -> Result<()> {
        let doc = self.document();
        if doc.annotation_info(id)?.kind != AnnotationKind::Hatch {
            return Err(Error::new("not a hatch"));
        }
        let bytes = ffi::hatch_base(&doc.geometry_archive(id)?, p)?;
        self.replace_geometry(id, bytes)
    }
}
