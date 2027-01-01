//! The outlines of a line of text as the font file holds them: lines and quadratic or cubic
//! Bezier curves in font units, laid out with the font's own kerning. Nothing is flattened,
//! hinted or rasterised. Only the font given is used: no system font, no fallback.

use glyphon::cosmic_text::{fontdb, Attrs, Buffer, Family, Metrics, Shaping, Wrap};
use glyphon::FontSystem;
use std::sync::Arc;

/// Ubuntu Light (Ubuntu Font Licence 1.0, `scripts/ui_bundle/fonts/UFL.txt`): a static font
/// whose glyph outlines do not overlap.
pub const UBUNTU_LIGHT: &[u8] = include_bytes!("../../../scripts/ui_bundle/fonts/Ubuntu-Light.ttf");

pub type P2 = [f64; 2];

/// One piece of an outline, from the end of the piece before it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    Line(P2),
    /// Control point, end.
    Quad(P2, P2),
    /// Two control points, end.
    Cubic(P2, P2, P2),
}

impl Piece {
    pub fn end(&self) -> P2 {
        match *self {
            Piece::Line(p) | Piece::Quad(_, p) | Piece::Cubic(_, _, p) => p,
        }
    }
}

/// A closed outline: the last piece ends at `start`.
#[derive(Clone, Debug, PartialEq)]
pub struct Contour {
    pub start: P2,
    pub pieces: Vec<Piece>,
}

/// One glyph with an outline, and the characters it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct Glyph {
    pub text: String,
    pub contours: Vec<Contour>,
}

/// A line of text from x = 0 on the baseline y = 0, in font units.
#[derive(Clone, Debug, PartialEq)]
pub struct Outlines {
    /// The height of a capital H.
    pub cap_height: f64,
    /// The advance width of the line (its text box), in font units.
    pub width: f64,
    pub glyphs: Vec<Glyph>,
}

/// Collects a glyph's outline, moved by `by`.
struct Pen {
    by: P2,
    contours: Vec<Contour>,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> P2 {
        [f64::from(x) + self.by[0], f64::from(y) + self.by[1]]
    }

    fn push(&mut self, piece: Piece) {
        if let Some(c) = self.contours.last_mut() {
            c.pieces.push(piece);
        }
    }
}

impl ttf_parser::OutlineBuilder for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        let start = self.at(x, y);
        self.contours.push(Contour {
            start,
            pieces: Vec::new(),
        });
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.push(Piece::Line(self.at(x, y)));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.push(Piece::Quad(self.at(x1, y1), self.at(x, y)));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.push(Piece::Cubic(
            self.at(x1, y1),
            self.at(x2, y2),
            self.at(x, y),
        ));
    }

    fn close(&mut self) {
        let Some(c) = self.contours.last_mut() else {
            return;
        };
        // Lines of no length are dropped; the closing line is written out.
        let mut from = c.start;
        c.pieces.retain(|p| {
            let keep = !matches!(p, Piece::Line(to) if *to == from);
            from = p.end();
            keep
        });
        if from != c.start {
            c.pieces.push(Piece::Line(c.start));
        }
        if c.pieces.is_empty() {
            self.contours.pop();
        }
    }
}

/// The outlines of `text` in the TrueType, OpenType or WOFF2 font `data`. An error says what
/// is wrong with the font, or which characters it does not have.
pub fn outlines(data: &[u8], text: &str) -> Result<Outlines, String> {
    let data = if data.starts_with(b"wOF2") {
        wuff::decompress_woff2(data).map_err(|_| "the font file is damaged".to_string())?
    } else {
        data.to_vec()
    };
    let face = ttf_parser::Face::parse(&data, 0)
        .map_err(|e| format!("not a TrueType or OpenType font ({e})"))?;
    if face.is_variable() {
        return Err("variable fonts are not implemented yet".into());
    }
    let cap_height = face
        .glyph_index('H')
        .and_then(|g| face.glyph_bounding_box(g))
        .map(|b| b.y_max)
        .or_else(|| face.capital_height())
        .filter(|h| *h > 0)
        .ok_or("the font has no capital letters to measure the height by")?;

    let mut db = fontdb::Database::new();
    let ids = db.load_font_source(fontdb::Source::Binary(Arc::new(data.clone())));
    let id = *ids.first().ok_or("the font cannot be used")?;
    let info = db.face(id).ok_or("the font cannot be used")?;
    let family = info
        .families
        .first()
        .map(|(name, _)| name.clone())
        .ok_or("the font has no name")?;
    let attrs = Attrs::new()
        .family(Family::Name(&family))
        .weight(info.weight)
        .style(info.style)
        .stretch(info.stretch);
    let mut system = FontSystem::new_with_locale_and_db("en-US".to_owned(), db);
    // One pixel is one font unit, so that places are whole numbers.
    let size = f32::from(face.units_per_em());
    let mut buffer = Buffer::new(&mut system, Metrics::new(size, size));
    buffer.set_wrap(Wrap::None);
    buffer.set_size(None, None);
    buffer.set_text(text, &attrs, Shaping::Advanced, None);
    buffer.shape_until_scroll(&mut system, false);

    let mut glyphs = Vec::new();
    let mut runs = buffer.layout_runs();
    let Some(run) = runs.next() else {
        return Ok(Outlines {
            cap_height: f64::from(cap_height),
            width: 0.0,
            glyphs,
        });
    };
    if runs.next().is_some() {
        return Err("text of more than one line is not implemented yet".into());
    }
    let line_w = run.line_w;
    for g in run.glyphs {
        let chars = run.text.get(g.start..g.end).unwrap_or_default().to_string();
        if g.glyph_id == 0 && !chars.trim().is_empty() {
            return Err(format!("the font has no \"{chars}\""));
        }
        let place = |v: f32| f64::from(v).round();
        let mut pen = Pen {
            by: [
                place(g.x + g.x_offset * size),
                place(g.y + g.y_offset * size),
            ],
            contours: Vec::new(),
        };
        face.outline_glyph(ttf_parser::GlyphId(g.glyph_id), &mut pen);
        if !pen.contours.is_empty() && !chars.trim().is_empty() {
            glyphs.push(Glyph {
                text: chars,
                contours: pen.contours,
            });
        }
    }
    Ok(Outlines {
        cap_height: f64::from(cap_height),
        width: f64::from(line_w),
        glyphs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn left(g: &Glyph) -> f64 {
        let ends = g
            .contours
            .iter()
            .flat_map(|c| &c.pieces)
            .map(|p| p.end()[0]);
        ends.fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn a_capital_i_is_one_rectangle_of_the_cap_height() {
        let o = outlines(UBUNTU_LIGHT, "I").unwrap();
        assert_eq!(o.cap_height, 693.0);
        let [g] = &o.glyphs[..] else { panic!("{o:?}") };
        assert_eq!((g.text.as_str(), g.contours.len()), ("I", 1));
        let c = &g.contours[0];
        assert_eq!(c.pieces.len(), 4);
        assert!(c.pieces.iter().all(|p| matches!(p, Piece::Line(_))));
        assert_eq!(c.pieces[3].end(), c.start, "closed");
        let ys: Vec<f64> = c.pieces.iter().map(|p| p.end()[1]).collect();
        assert_eq!(ys.iter().copied().fold(0.0, f64::max), 693.0);
        assert_eq!(ys.iter().copied().fold(9.0, f64::min), 0.0);
    }

    #[test]
    fn an_o_keeps_its_curves_and_its_hole() {
        let o = outlines(UBUNTU_LIGHT, "o").unwrap();
        let g = &o.glyphs[0];
        assert_eq!(g.contours.len(), 2);
        for c in &g.contours {
            assert!(c.pieces.iter().all(|p| matches!(p, Piece::Quad(..))));
            assert_eq!(c.pieces.last().unwrap().end(), c.start);
        }
    }

    /// The places are the font's own advances and kerning, in whole font units.
    #[test]
    fn letters_are_spaced_and_kerned_by_the_font() {
        let at = |text: &str, k: usize| left(&outlines(UBUNTU_LIGHT, text).unwrap().glyphs[k]);
        let face = ttf_parser::Face::parse(UBUNTU_LIGHT, 0).unwrap();
        let wide = |c| {
            f64::from(
                face.glyph_hor_advance(face.glyph_index(c).unwrap())
                    .unwrap(),
            )
        };
        assert_eq!(at("HH", 1), at("H", 0) + wide('H'));
        assert_eq!(at("H H", 1), at("H", 0) + wide('H') + wide(' '));
        assert!(at("AV", 1) < at("V", 0) + wide('A') - 20.0, "kerned");
        assert_eq!(at("AV", 1).fract(), 0.0);
    }

    /// Fonts may leave the closing line out, and repeat a point.
    #[test]
    fn every_outline_is_closed_and_has_no_empty_lines() {
        use ttf_parser::OutlineBuilder;
        let mut pen = Pen {
            by: [10.0, 0.0],
            contours: Vec::new(),
        };
        pen.move_to(0.0, 0.0);
        pen.line_to(0.0, 0.0);
        pen.line_to(5.0, 0.0);
        pen.line_to(5.0, 5.0);
        pen.close();
        pen.move_to(7.0, 7.0);
        pen.close();
        let line = |x: f64, y: f64| Piece::Line([x, y]);
        assert_eq!(
            pen.contours,
            [Contour {
                start: [10.0, 0.0],
                pieces: vec![line(15.0, 0.0), line(15.0, 5.0), line(10.0, 0.0)],
            }]
        );
    }

    #[test]
    fn what_cannot_be_done_is_named() {
        let e = |data: &[u8], text| outlines(data, text).unwrap_err();
        assert_eq!(e(UBUNTU_LIGHT, "a\u{4e2d}"), "the font has no \"\u{4e2d}\"");
        assert!(e(b"no font", "a").starts_with("not a TrueType or OpenType font"));
        assert!(e(crate::fonts::INTER_WOFF2, "a").contains("variable fonts"));
        assert!(e(UBUNTU_LIGHT, "a\nb").contains("more than one line"));
        assert!(outlines(UBUNTU_LIGHT, "  ").unwrap().glyphs.is_empty());
    }
}
