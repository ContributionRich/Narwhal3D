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
//! menu). The header "+" and "..." and an asset's right-click open the Python app's
//! Library menus (ui_core `library_panel::build_menu` rows); their forms (capture,
//! import, create/rename/delete category, rename/move/remove asset) replace the tile
//! grid like the Python panel's form mode.

use crate::text_box::{TextBox, TextKey};
use crate::{rgba, Action, Chrome, ChromeState, Measure, Rect, Target};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
pub use narwhal_ui_core::library_panel::FormMode;

/// Which Library menu is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibMenu {
    /// Header "+": Add to Library.
    Add,
    /// Header "...": Library (packages and categories).
    Manage,
    /// An asset's right-click menu.
    Asset(String),
}

/// What a menu row does (ui_core `build_menu` ops).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuOp {
    OpenForm(FormMode),
    ChooseAssetFile,
    /// OURS (native addition kept from the first native panel): add the saved file.
    AddCurrentFile,
    PackageImport {
        replace: bool,
    },
    PackageExport {
        current: bool,
    },
    Insert(String),
    RefreshPreview(String),
}

/// A form control press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormControl {
    Name,
    Category,
    NewCategory,
    Submit,
    Cancel,
}

/// An open Library form (Python `_form`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryForm {
    pub mode: FormMode,
    pub name: TextBox,
    /// The chosen category id.
    pub category: String,
    pub asset_id: Option<String>,
    pub asset_name: Option<String>,
    /// Import: the chosen asset file.
    pub source: Option<String>,
    pub focused: bool,
    /// New category opened from a capture/import form returns to it.
    pub return_to: Option<Box<LibraryForm>>,
}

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
    /// The search box's caret/selection (its text is `query`).
    pub search: TextBox,
    /// The open Library menu (drawn as the dock dropdown).
    pub menu: Option<LibMenu>,
    /// The open form (replaces the tile grid).
    pub form: Option<LibraryForm>,
    /// P-E6: the hovered tile's tooltip once the hover delay passed:
    /// (asset id, pointer in chrome coordinates).
    pub tooltip: Option<(String, [f64; 2])>,
    /// P-E6: the drag ghost (asset id, pointer) once a pressed tile moved.
    pub ghost: Option<(String, [f64; 2])>,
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
        let k = match key {
            K::Escape | K::Enter => {
                self.search_focused = false;
                return Some(false);
            }
            K::Backspace => TextKey::Backspace,
            K::Delete => TextKey::Delete,
            K::Left => TextKey::Left { shift: false },
            K::Right => TextKey::Right { shift: false },
            K::Home => TextKey::Home { shift: false },
            K::End => TextKey::End { shift: false },
            K::Char(c) => TextKey::Char(*c),
            _ => return Some(false),
        };
        self.search_text_key(k).map(|(changed, _)| changed)
    }

    /// An editing key for the focused search box or form name: Some((query changed,
    /// clipboard text)), None when neither has the focus.
    pub fn search_text_key(&mut self, key: TextKey) -> Option<(bool, Option<String>)> {
        use crate::text_box::TextOutcome as O;
        if let Some(f) = self.form.as_mut().filter(|f| f.focused) {
            return Some(match f.name.key(key) {
                O::Copy(s) => (false, Some(s)),
                _ => (false, None),
            });
        }
        if !self.search_focused {
            return None;
        }
        if self.search.text() != self.query {
            self.search.set(&self.query);
        }
        let before = self.query.clone();
        let out = self.search.key(key);
        self.query = self.search.text();
        let changed = self.query != before;
        Some(match out {
            O::Copy(s) => (changed, Some(s)),
            _ => (changed, None),
        })
    }

    /// The rows of `menu` (labels and ops), in the Python app's order.
    pub fn menu_rows(&self, menu: &LibMenu) -> Vec<(String, MenuOp)> {
        let mut rows = Vec::new();
        match menu {
            LibMenu::Add => {
                rows.push((
                    "Add selected object…".into(),
                    MenuOp::OpenForm(FormMode::Capture),
                ));
                rows.push(("Import asset file…".into(), MenuOp::ChooseAssetFile));
                rows.push(("Add current file".into(), MenuOp::AddCurrentFile));
            }
            LibMenu::Manage => {
                rows.push((
                    "Import library — merge…".into(),
                    MenuOp::PackageImport { replace: false },
                ));
                rows.push((
                    "Import library — replace…".into(),
                    MenuOp::PackageImport { replace: true },
                ));
                rows.push((
                    "Export all categories…".into(),
                    MenuOp::PackageExport { current: false },
                ));
                rows.push((
                    "Export current category…".into(),
                    MenuOp::PackageExport { current: true },
                ));
                rows.push((
                    "New category…".into(),
                    MenuOp::OpenForm(FormMode::CreateCategory),
                ));
                if self
                    .category_id()
                    .is_some_and(|c| !c.is_empty() && c != "uncategorized")
                {
                    rows.push((
                        "Rename category…".into(),
                        MenuOp::OpenForm(FormMode::RenameCategory),
                    ));
                    rows.push((
                        "Delete category…".into(),
                        MenuOp::OpenForm(FormMode::DeleteCategory),
                    ));
                }
            }
            LibMenu::Asset(id) => {
                rows.push(("Insert into model".into(), MenuOp::Insert(id.clone())));
                rows.push((
                    "Rename asset…".into(),
                    MenuOp::OpenForm(FormMode::RenameAsset),
                ));
                rows.push((
                    "Move to category…".into(),
                    MenuOp::OpenForm(FormMode::MoveAsset),
                ));
                rows.push(("Refresh preview".into(), MenuOp::RefreshPreview(id.clone())));
                rows.push((
                    "Remove from Library…".into(),
                    MenuOp::OpenForm(FormMode::RemoveAsset),
                ));
            }
        }
        rows
    }

    /// Opens a form (ui_core `open_form`): the initial name, the category (the asset's,
    /// else the filter's, else Uncategorized); New category keeps the form it came from.
    pub fn open_form(&mut self, mode: FormMode, asset: Option<&str>, source: Option<&str>) {
        let asset = asset
            .and_then(|id| self.assets.iter().find(|a| a.id == id))
            .cloned();
        let mut name = match (&asset, mode) {
            (Some(a), _) => a.name.clone(),
            (None, FormMode::RenameCategory) => self
                .category
                .and_then(|k| self.categories.get(k))
                .map(|(_, n)| n.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        if let Some(src) = source.filter(|s| !s.is_empty()) {
            name = narwhal_ui_core::library_panel::path_stem(src);
        }
        let return_to = if mode == FormMode::CreateCategory {
            self.form.take().map(Box::new)
        } else {
            None
        };
        let category = asset
            .as_ref()
            .map(|a| a.category_id.clone())
            .or_else(|| self.category_id().map(str::to_owned))
            .unwrap_or_else(|| "uncategorized".into());
        self.menu = None;
        self.search_focused = false;
        self.form = Some(LibraryForm {
            mode,
            name: TextBox::new(&name, false, Some(256)),
            category,
            asset_id: asset.as_ref().map(|a| a.id.clone()),
            asset_name: asset.map(|a| a.name),
            source: source.map(str::to_owned),
            focused: mode.auto_focus(),
            return_to,
        });
    }

    /// Closes the form (back to the one New category came from, if any).
    pub fn close_form(&mut self) {
        self.form = self.form.take().and_then(|f| f.return_to.map(|b| *b));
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
        // Header: category filter, then "+" (Add to Library) and "..." (Library menu).
        let btn = row;
        let cat_box = [x0, y - row, (x1 - 2.0 * (btn + gap)).max(x0), y];
        boxed(
            l,
            cat_box,
            &format!("Category: {cat}"),
            Target::LibraryCategory,
            false,
        )?;
        let add_box = [cat_box[2] + gap, y - row, cat_box[2] + gap + btn, y];
        let manage_box = [add_box[2] + gap, y - row, x1, y];
        boxed(l, add_box, "+", Target::LibraryAdd, true)?;
        boxed(l, manage_box, "\u{2026}", Target::LibraryManage, false)?;
        self.dropdown_anchor.set(Some(match p.menu {
            Some(LibMenu::Add) => [x0, y - row, x1, add_box[1]],
            Some(LibMenu::Manage) => [x0, y - row, x1, manage_box[1]],
            _ => cat_box,
        }));
        y -= row + gap;
        if let Some(f) = &p.form {
            return self.draw_library_form(l, [x0, body[1], x1, y], f, state, measure, hits);
        }
        let sb = [x0, y - row, x1, y];
        boxed(l, sb, "", Target::LibrarySearch, p.search_focused)?;
        let mut search = p.search.clone();
        if search.text() != p.query {
            search.set(&p.query);
        }
        l.clip_push(
            sb[0] as i32,
            sb[1] as i32,
            (sb[2] - sb[0]) as i32,
            (sb[3] - sb[1]) as i32,
        )?;
        crate::text_box::draw(
            l,
            &search,
            sb[0] + 8.0 * s,
            mid(sb),
            font,
            p.search_focused,
            "Search your library\u{2026}",
            t,
            measure,
        )?;
        l.clip_pop()?;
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
            if p.menu == Some(LibMenu::Asset(a.id.clone())) {
                self.dropdown_anchor.set(Some([b[0], b[1], x1, b[1]]));
            }
            tiles.push((b, Target::LibraryAsset(a.id.clone())));
        }
        // The whole tile (thumbnail too) presses the asset.
        hits.extend(tiles);
        Ok(())
    }

    /// P-E6 overlays drawn above everything: the tile tooltip (Python library_panel:
    /// name, category, "Click or drag to insert"; library_core `tooltip_layout` box,
    /// kept inside the panel) and the drag ghost (the asset's thumbnail,
    /// `GHOST_SIZE_PX` square `GHOST_OFFSET_PX` up-right of the pointer).
    pub(crate) fn draw_library_overlay(
        &self,
        l: &mut DrawList,
        state: &ChromeState,
        measure: &mut Measure,
    ) -> Result<(), DrawListError> {
        use narwhal_ui_core::library_panel::{GHOST_OFFSET_PX, GHOST_SIZE_PX};
        let p = &state.library;
        let (s, t) = (state.scale, state.theme);
        if let Some((id, [px, py])) = &p.ghost {
            let (o, g) = (GHOST_OFFSET_PX * s, GHOST_SIZE_PX * s);
            let r = [px + o, py + o, px + o + g, py + o + g];
            match p.assets.iter().find(|a| &a.id == id).and_then(|a| a.image) {
                Some(img) => {
                    l.blend(true)?;
                    l.image(r.map(f64::round), [0.0, 0.0, 1.0, 1.0], img, 0)?;
                }
                None => {
                    l.rect(r, rgba(t, "BORDER_STRONG"))?;
                    l.rect(
                        [r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[3] - 1.0],
                        rgba(t, "LIST_BG"),
                    )?;
                }
            }
        }
        let (Some((id, [mx, my])), true) = (&p.tooltip, state.dock_tab == crate::DockTab::Library)
        else {
            return Ok(());
        };
        let (Some(a), Some(b)) = (p.assets.iter().find(|a| &a.id == id), self.panel_body.get())
        else {
            return Ok(());
        };
        let cat = p
            .categories
            .iter()
            .find(|(cid, _)| *cid == a.category_id)
            .map_or("Uncategorized", |(_, n)| n.as_str());
        let lines = [a.name.as_str(), cat, "Click or drag to insert"];
        let size = 10.0 * s;
        let text_w = lines.iter().map(|x| measure(x, size)).fold(0.0, f64::max);
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let pad = 4.0 * s;
        let tw = (text_w + 18.0 * s)
            .max(80.0 * s)
            .min((w - 2.0 * pad).max(0.0));
        let th = (lines.len() as f64 * 15.0 * s + 14.0 * s).min((h - 2.0 * pad).max(0.0));
        // tooltip_layout in the panel's y-up box: right of the pointer, its top 20 px
        // below it, clamped inside the panel.
        let x = (mx - b[0] + 12.0 * s).clamp(pad, (w - pad - tw).max(pad));
        let y = (my - b[1] - 20.0 * s - th).clamp(pad, (h - pad - th).max(pad));
        let r = [b[0] + x, b[1] + y, b[0] + x + tw, b[1] + y + th];
        l.rect(
            [
                r[0] + 2.0 * s,
                r[1] - 3.0 * s,
                r[2] + 2.0 * s,
                r[3] - 3.0 * s,
            ],
            [0.0, 0.0, 0.0, 0.12],
        )?;
        l.rect(r, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[3] - 1.0],
            rgba(t, "MENU_BG"),
        )?;
        l.clip_push(
            r[0] as i32,
            r[1] as i32,
            (r[2] - r[0]) as i32,
            (r[3] - r[1]) as i32,
        )?;
        for (i, line) in lines.iter().enumerate() {
            let base = r[3] - (i + 1) as f64 * 15.0 * s - 4.0 * s + 3.0 * s;
            let ink = if i == 0 { "TEXT" } else { "TEXT_MUTED" };
            l.text(r[0] + 9.0 * s, base, size, 0, rgba(t, ink), line.as_bytes())?;
        }
        l.clip_pop()?;
        Ok(())
    }

    pub(crate) fn library_click(target: Target) -> Vec<Action> {
        match target {
            Target::LibraryCategory => vec![Action::ToggleDropdown, Action::Redraw],
            Target::LibrarySearch => vec![Action::LibrarySearchFocus(true), Action::Redraw],
            Target::LibraryAdd => vec![Action::LibraryMenu(LibMenu::Add), Action::Redraw],
            Target::LibraryManage => vec![Action::LibraryMenu(LibMenu::Manage), Action::Redraw],
            Target::LibraryFormName => vec![Action::LibraryForm(FormControl::Name), Action::Redraw],
            Target::LibraryFormCategory => {
                vec![Action::LibraryForm(FormControl::Category), Action::Redraw]
            }
            Target::LibraryFormNewCategory => {
                vec![
                    Action::LibraryForm(FormControl::NewCategory),
                    Action::Redraw,
                ]
            }
            Target::LibraryFormSubmit => {
                vec![Action::LibraryForm(FormControl::Submit), Action::Redraw]
            }
            Target::LibraryFormCancel => {
                vec![Action::LibraryForm(FormControl::Cancel), Action::Redraw]
            }
            Target::LibraryAsset(id) => vec![Action::LibraryInsert(id), Action::Redraw],
            _ => vec![Action::Consumed],
        }
    }
    /// The open form in `area` (Python `_draw_panel` form mode, ui_core `plan_draw`).
    #[allow(clippy::too_many_arguments)]
    fn draw_library_form(
        &self,
        l: &mut DrawList,
        area: Rect,
        f: &LibraryForm,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let p = &state.library;
        let font = 12.0 * s;
        let (row, gap) = (ROW * s, GAP * s);
        let [x0, _, x1, mut y] = area;
        let mid = |b: Rect| (b[1] + b[3]) / 2.0 - font * 0.35;
        let line = |l: &mut DrawList,
                    y: &mut f64,
                    text: &str,
                    ink: bool,
                    px: f64,
                    measure: &mut Measure| {
            for chunk in wrap(text, x1 - x0, px, measure) {
                *y -= px * 1.5;
                l.text(
                    x0,
                    *y,
                    px,
                    0,
                    rgba(t, if ink { "TEXT" } else { "TEXT_MUTED" }),
                    chunk.as_bytes(),
                )?;
            }
            Ok::<(), DrawListError>(())
        };
        line(l, &mut y, f.mode.title(), true, 13.0 * s, measure)?;
        y -= gap;
        let cat_name = |id: &str| {
            p.categories
                .iter()
                .find(|(c, _)| c == id)
                .map_or("Uncategorized".to_string(), |(_, n)| n.clone())
        };
        match f.mode {
            FormMode::RemoveAsset | FormMode::DeleteCategory => {
                let asset = f.asset_id.is_some();
                let target = f
                    .asset_name
                    .clone()
                    .unwrap_or_else(|| cat_name(&f.category));
                let heading = if asset {
                    format!("Remove \u{201c}{target}\u{201d} from your library?")
                } else {
                    format!("Delete \u{201c}{target}\u{201d}?")
                };
                line(l, &mut y, &heading, true, 11.0 * s, measure)?;
                line(
                    l,
                    &mut y,
                    if asset {
                        "Existing model copies stay unchanged. This removes the library entry, not its stored geometry files."
                    } else {
                        "Its assets will be kept and moved to Uncategorized."
                    },
                    false,
                    10.0 * s,
                    measure,
                )?;
            }
            FormMode::MoveAsset => {
                let n = f.asset_name.clone().unwrap_or_default();
                line(
                    l,
                    &mut y,
                    &format!("Move \u{201c}{n}\u{201d} to another category."),
                    true,
                    11.0 * s,
                    measure,
                )?;
            }
            _ => {}
        }
        let mut field =
            |l: &mut DrawList, y: &mut f64, label: &str, b_target: Target, accent: bool| {
                *y -= 16.0 * s;
                l.text(
                    x0,
                    *y + 3.0 * s,
                    10.0 * s,
                    0,
                    rgba(t, "TEXT_MUTED"),
                    label.as_bytes(),
                )?;
                let b = [x0, *y - row, x1, *y];
                l.rect(b, rgba(t, if accent { "ACCENT" } else { "BORDER" }))?;
                l.rect(
                    [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0],
                    rgba(t, "LIST_BG"),
                )?;
                hits.push((b, b_target));
                *y -= row + gap;
                Ok::<Rect, DrawListError>(b)
            };
        if f.mode.shows_name_field() {
            let label = if matches!(f.mode, FormMode::CreateCategory | FormMode::RenameCategory) {
                "Category name"
            } else {
                "Asset name"
            };
            let b = field(l, &mut y, label, Target::LibraryFormName, f.focused)?;
            self.library_name_box.set(Some(b));
            l.clip_push(
                b[0] as i32,
                b[1] as i32,
                (b[2] - b[0]) as i32,
                (b[3] - b[1]) as i32,
            )?;
            crate::text_box::draw(
                l,
                &f.name,
                b[0] + 8.0 * s,
                mid(b),
                font,
                f.focused,
                "Enter a name\u{2026}",
                t,
                measure,
            )?;
            l.clip_pop()?;
        }
        if f.mode.shows_category_field() {
            let label = if f.mode == FormMode::MoveAsset {
                "Destination category"
            } else {
                "Save in category"
            };
            let b = field(l, &mut y, label, Target::LibraryFormCategory, false)?;
            let b = if f.mode.shows_category_add() {
                // "+" beside the category box: New category, then back to this form.
                let plus = [b[2] - row, b[1], b[2], b[3]];
                hits.retain(|(r, _)| *r != b);
                let cb = [b[0], b[1], plus[0] - gap, b[3]];
                l.rect([cb[2], b[1], plus[0], b[3]], rgba(t, "PANEL_BG"))?;
                l.rect(plus, rgba(t, "ACCENT"))?;
                l.rect(
                    [plus[0] + 1.0, plus[1] + 1.0, plus[2] - 1.0, plus[3] - 1.0],
                    rgba(t, "LIST_BG"),
                )?;
                l.text(plus[0] + 8.0 * s, mid(plus), font, 0, rgba(t, "TEXT"), b"+")?;
                hits.push((cb, Target::LibraryFormCategory));
                hits.push((plus, Target::LibraryFormNewCategory));
                cb
            } else {
                b
            };
            l.text(
                b[0] + 8.0 * s,
                mid(b),
                font,
                0,
                rgba(t, "TEXT"),
                cat_name(&f.category).as_bytes(),
            )?;
            if p.menu.is_none() {
                self.dropdown_anchor.set(Some(b));
            }
        }
        if f.mode.shows_category_add() {
            line(
                l,
                &mut y,
                "Save independent, reusable CAD geometry without changing your current model.",
                false,
                10.0 * s,
                measure,
            )?;
        }
        y -= gap;
        let half = (x1 - x0 - gap) / 2.0;
        let cancel = [x0, y - row, x0 + half, y];
        let submit = [x1 - half, y - row, x1, y];
        for (b, label, target, accent) in [
            (cancel, "Cancel", Target::LibraryFormCancel, false),
            (
                submit,
                f.mode.submit_label(),
                Target::LibraryFormSubmit,
                true,
            ),
        ] {
            let hover = self.hover.as_ref() == Some(&target);
            let edge = if accent && f.mode.is_danger() {
                "DANGER"
            } else if accent {
                "ACCENT"
            } else {
                "BORDER"
            };
            l.rect(b, rgba(t, edge))?;
            l.rect(
                [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0],
                rgba(t, if hover { "TOOL_HOVER" } else { "LIST_BG" }),
            )?;
            let w = measure(label, font);
            l.text(
                (b[0] + b[2] - w) / 2.0,
                mid(b),
                font,
                0,
                rgba(t, "TEXT"),
                label.as_bytes(),
            )?;
            hits.push((b, target));
        }
        Ok(())
    }
}

/// `text` broken into lines that fit `width`.
fn wrap(text: &str, width: f64, px: f64, measure: &mut Measure) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for w in text.split_whitespace() {
        let next = if cur.is_empty() {
            w.to_string()
        } else {
            format!("{cur} {w}")
        };
        if !cur.is_empty() && measure(&next, px) > width {
            out.push(std::mem::replace(&mut cur, w.to_string()));
        } else {
            cur = next;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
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
