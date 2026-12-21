// SPDX-License-Identifier: GPL-3.0-or-later
//! The Library panel: the category filter, "Add current file" and one tile per asset.
//! The catalog is the host's ([`LibraryPanel`], read from the library engine,
//! `native/library_core`); clicks return [`Action`]s and the host inserts or adds.
//!
//! A tile shows the asset's thumbnail (the image the host registered for it) over its
//! name. The search box filters by the engine's catalog query (name, category and
//! tags); the host re-reads the catalog as it changes. Pressing a tile returns
//! [`Action::LibraryInsert`]; the host places the asset where the pointer is released
//! (drag-to-place).
//!
//! The category box drops down All and every category (the Python app's category
//! menu). OURS: the asset/category management menus and packages are not in the
//! native host yet.

use crate::{rgba, Action, Chrome, ChromeState, Measure, Rect, Target};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};

/// One asset as the library engine lists it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LibraryAsset {
    pub id: String,
    pub name: String,
    pub category_id: String,
    /// The stored file (absolute path).
    pub source_file: String,
    /// The stored thumbnail PNG (absolute path).
    pub thumbnail: String,
    /// The painter image id the host registered the thumbnail under (None: name only).
    pub image: Option<u32>,
}

/// What the Library panel shows, owned by the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LibraryPanel {
    /// `(id, name)` in the engine's order.
    pub categories: Vec<(String, String)>,
    /// The filter: None = all categories, else an index into `categories`.
    pub category: Option<usize>,
    pub assets: Vec<LibraryAsset>,
    /// The search text and whether the search box has the keyboard.
    pub query: String,
    pub search_focused: bool,
    /// The last result line.
    pub status: String,
}

impl LibraryPanel {
    /// The category id the filter names (None: All).
    pub fn category_id(&self) -> Option<&str> {
        self.category
            .and_then(|k| self.categories.get(k))
            .map(|(id, _)| id.as_str())
    }

    /// The assets the filter shows, in catalog order.
    pub fn shown(&self) -> Vec<&LibraryAsset> {
        let id = self.category_id();
        self.assets
            .iter()
            .filter(|a| id.is_none_or(|c| a.category_id == c))
            .collect()
    }

    /// A key while the search box has the focus: Some(true) when the query changed
    /// (the host re-reads the catalog), Some(false) when used otherwise, None when the
    /// box does not have the focus.
    pub fn search_key(&mut self, key: &crate::panels::dialog::DialogKey) -> Option<bool> {
        use crate::panels::dialog::DialogKey as K;
        if !self.search_focused {
            return None;
        }
        Some(match key {
            K::Escape | K::Enter => {
                self.search_focused = false;
                false
            }
            K::Backspace => self.query.pop().is_some(),
            K::Char(c) => {
                self.query.push(*c);
                true
            }
            _ => false,
        })
    }

    /// All -> first category -> ... -> last -> All.
    pub fn next_category(&mut self) {
        self.category = match self.category {
            None if !self.categories.is_empty() => Some(0),
            Some(k) if k + 1 < self.categories.len() => Some(k + 1),
            _ => None,
        };
    }
}

const PAD: f64 = 11.0; // OURS (Display panel pad)
const ROW: f64 = 30.0; // OURS
const GAP: f64 = 6.0; // OURS
const TILE_H: f64 = 96.0; // OURS: thumbnail + name

impl Chrome {
    pub(crate) fn draw_library(
        &self,
        l: &mut DrawList,
        body: Rect,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let p = &state.library;
        let font = 12.0 * s;
        let (pad, row, gap) = (PAD * s, ROW * s, GAP * s);
        let x0 = body[0] + pad;
        let x1 = (body[2] - pad).max(x0);
        let mut y = body[3] - pad;
        let mid = |b: Rect| (b[1] + b[3]) / 2.0 - font * 0.35;
        let mut boxed = |l: &mut DrawList, b: Rect, text: &str, target: Target, accent: bool| {
            let hover = self.hover.as_ref() == Some(&target);
            l.rect(b, rgba(t, if accent { "ACCENT" } else { "BORDER" }))?;
            l.rect(
                [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0],
                rgba(t, if hover { "TOOL_HOVER" } else { "LIST_BG" }),
            )?;
            l.clip_push(
                b[0] as i32,
                b[1] as i32,
                (b[2] - b[0]).max(0.0) as i32,
                (b[3] - b[1]).max(0.0) as i32,
            )?;
            l.text(
                b[0] + 8.0 * s,
                mid(b),
                font,
                0,
                rgba(t, "TEXT"),
                text.as_bytes(),
            )?;
            l.clip_pop()?;
            hits.push((b, target));
            Ok::<(), DrawListError>(())
        };
        let cat = p
            .category
            .and_then(|k| p.categories.get(k))
            .map_or("All", |(_, n)| n.as_str());
        boxed(
            l,
            [x0, y - row, x1, y],
            &format!("Category: {cat}"),
            Target::LibraryCategory,
            false,
        )?;
        self.dropdown_anchor.set(Some([x0, y - row, x1, y]));
        y -= row + gap;
        boxed(
            l,
            [x0, y - row, x1, y],
            "Add current file",
            Target::LibraryAdd,
            true,
        )?;
        y -= row + gap;
        let search = if p.query.is_empty() && !p.search_focused {
            "Search".to_string()
        } else if p.search_focused {
            format!("Search: {}|", p.query)
        } else {
            format!("Search: {}", p.query)
        };
        boxed(
            l,
            [x0, y - row, x1, y],
            &search,
            Target::LibrarySearch,
            p.search_focused,
        )?;
        y -= row + gap;
        if !p.status.is_empty() {
            l.clip_push(
                x0 as i32,
                (y - 16.0 * s) as i32,
                (x1 - x0) as i32,
                (16.0 * s) as i32,
            )?;
            l.text(
                x0,
                y - 12.0 * s,
                11.0 * s,
                0,
                rgba(t, "TEXT_MUTED"),
                p.status.as_bytes(),
            )?;
            l.clip_pop()?;
            y -= 16.0 * s + gap;
        }
        let shown = p.shown();
        if shown.is_empty() {
            l.text(
                x0,
                y - 16.0 * s,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                b"No assets in this category",
            )?;
            return Ok(());
        }
        let cell = (x1 - x0 - gap) / 2.0;
        // Tile rows that fit; the rest scroll by whole rows (wheel over the panel).
        let pitch = TILE_H * s + gap;
        let rows_fit = (((y - body[1]) + gap) / pitch).max(0.0) as usize;
        let max = shown.len().div_ceil(2).saturating_sub(rows_fit);
        self.library_max.set(max);
        let skip = state.library_scroll.min(max) * 2;
        let mut tiles = Vec::new();
        for (k, a) in shown.iter().skip(skip).enumerate() {
            let (r, c) = (k / 2, k % 2);
            let top = y - r as f64 * (TILE_H * s + gap);
            if top - TILE_H * s < body[1] {
                break;
            }
            let bx = x0 + c as f64 * (cell + gap);
            let b = [bx, top - TILE_H * s, bx + cell, top];
            let label = fit(&a.name, cell - 14.0 * s, font, measure);
            // The name along the bottom; the thumbnail fills the square above it.
            let name_h = 22.0 * s;
            boxed(
                l,
                [b[0], b[1], b[2], b[1] + name_h],
                &label,
                Target::LibraryAsset(a.id.clone()),
                false,
            )?;
            let side = (b[3] - b[1] - name_h - 4.0 * s)
                .min(cell - 4.0 * s)
                .max(0.0);
            let cx = (b[0] + b[2]) / 2.0;
            let pic = [
                cx - side / 2.0,
                b[1] + name_h + 2.0 * s,
                cx + side / 2.0,
                b[1] + name_h + 2.0 * s + side,
            ];
            if let Some(id) = a.image {
                l.blend(true)?;
                l.image(pic.map(f64::round), [0.0, 0.0, 1.0, 1.0], id, 0)?;
            } else {
                l.rect(pic, rgba(t, "LIST_BG"))?;
            }
            tiles.push((b, Target::LibraryAsset(a.id.clone())));
        }
        // The whole tile (thumbnail too) presses the asset.
        hits.extend(tiles);
        Ok(())
    }

    pub(crate) fn library_click(target: Target) -> Vec<Action> {
        match target {
            Target::LibraryCategory => vec![Action::ToggleDropdown, Action::Redraw],
            Target::LibrarySearch => vec![Action::LibrarySearchFocus(true), Action::Redraw],
            Target::LibraryAdd => vec![Action::LibraryAddCurrent, Action::Redraw],
            Target::LibraryAsset(id) => vec![Action::LibraryInsert(id), Action::Redraw],
            _ => vec![Action::Consumed],
        }
    }
}

/// `text` shortened with an ellipsis to fit `width`.
fn fit(text: &str, width: f64, px: f64, measure: &mut Measure) -> String {
    if measure(text, px) <= width {
        return text.to_string();
    }
    let mut s: String = text.to_string();
    while !s.is_empty() && measure(&format!("{s}\u{2026}"), px) > width {
        s.pop();
    }
    format!("{s}\u{2026}")
}
