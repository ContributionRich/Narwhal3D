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
use narwhal_ui_core::theme::ThemeId;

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
    /// Hover fade frames per tile, 0..=[`HOVER_MAX_FRAME`] (ui_core `hover_states`):
    /// the hovered tile climbs one frame a tick, the others fall back and drop out.
    pub hover_frames: Vec<(String, u8)>,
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
                // OURS, kept deliberately (a native addition, not in today's menu).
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
    /// The open dropdown as today's titled popup: (title, row labels, danger rows).
    /// A Library menu (ui_core `build_menu` titles), else the category list: "All
    /// assets" and every category while browsing, the categories alone in a form.
    pub fn menu_presentation(&self) -> (String, Vec<String>, Vec<usize>) {
        if let Some(menu) = &self.menu {
            let title = match menu {
                LibMenu::Add => "Add to Library".to_string(),
                LibMenu::Manage => "Library".to_string(),
                LibMenu::Asset(id) => self
                    .assets
                    .iter()
                    .find(|a| &a.id == id)
                    .map(|a| a.name.clone())
                    .unwrap_or_default(),
            };
            let labels: Vec<String> = self.menu_rows(menu).into_iter().map(|(l, _)| l).collect();
            let danger = labels
                .iter()
                .enumerate()
                .filter(|(_, l)| l.starts_with("Remove ") || l.starts_with("Delete "))
                .map(|(k, _)| k)
                .collect();
            return (title, labels, danger);
        }
        let names = self.categories.iter().map(|(_, n)| n.clone());
        let labels = if self.form.is_some() {
            names.collect()
        } else {
            std::iter::once("All assets".to_string())
                .chain(names)
                .collect()
        };
        ("Category".to_string(), labels, Vec::new())
    }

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

/// The Library panel geometry today's library engine computes (`library_core` `layout`,
/// MEASURED native/library_core/src/main.rs): panel-local, y up, `w` x `h` body.
#[derive(Clone, Debug, PartialEq)]
pub struct StoreLayout {
    pub search: Rect,
    pub category: Rect,
    pub category_add: Rect,
    pub overview: Rect,
    pub grid: Rect,
    pub footer: Rect,
    /// `(asset index, card box, art, name, more)`.
    pub tiles: Vec<(usize, Rect, Rect, Rect, Rect)>,
    pub scroll: f64,
    pub max_scroll: f64,
    pub head: Rect,
    pub back: Rect,
    pub title: Rect,
    pub cancel: Rect,
    pub submit: Rect,
}

/// `library_core` `layout` (same numbers, same clamps).
pub fn store_layout(w: f64, h: f64, s: f64, scroll: f64, count: usize) -> StoreLayout {
    let w = w.clamp(0.0, 32768.0);
    let h = h.clamp(0.0, 32768.0);
    let s = s.clamp(0.5, 4.0);
    let p = 9.0 * s;
    let gap = 8.0 * s;
    let cols = if w >= 180.0 * s { 2 } else { 1 };
    let tile = ((w - 2.0 * p - gap * (cols - 1) as f64) / cols as f64).max(1.0);
    let top = (h - 110.0 * s).max(38.0 * s);
    let bottom = 38.0 * s;
    let rows = count.div_ceil(cols);
    let max = (rows as f64 * (tile + 30.0 * s + gap) + 2.0 * s - (top - bottom)).max(0.0);
    let scroll = if scroll.is_finite() {
        scroll.clamp(0.0, max)
    } else {
        0.0
    };
    let mut tiles = Vec::new();
    for i in 0..count {
        let x = p + (i % cols) as f64 * (tile + gap);
        let y1 = top - 2.0 * s - (i / cols) as f64 * (tile + 30.0 * s + gap) + scroll;
        let y = y1 - tile - 30.0 * s;
        if y1 <= bottom || y >= top {
            continue;
        }
        tiles.push((
            i,
            [x, y, x + tile, y1],
            [x, y + 30.0 * s, x + tile, y1],
            [x + 5.0 * s, y, x + tile - 23.0 * s, y + 30.0 * s],
            [x + tile - 23.0 * s, y, x + tile, y + 30.0 * s],
        ));
    }
    StoreLayout {
        search: [p, h - 40.0 * s, (w - p).max(p), h - 9.0 * s],
        category: [p, h - 77.0 * s, (w - p - 34.0 * s).max(p), h - 48.0 * s],
        category_add: [(w - p - 29.0 * s).max(p), h - 77.0 * s, w - p, h - 48.0 * s],
        overview: [p, h - 104.0 * s, w - p, h - 83.0 * s],
        grid: [p, bottom, w - p, top],
        footer: [p, 0.0, w - p, 30.0 * s],
        tiles,
        scroll,
        max_scroll: max,
        head: [0.0, h - 48.0 * s, w, h],
        back: [p, h - 37.0 * s, p + 25.0 * s, h - 12.0 * s],
        title: [p + 31.0 * s, h - 40.0 * s, w - p, h - 9.0 * s],
        cancel: [p, 10.0 * s, (w - gap) / 2.0, 44.0 * s],
        submit: [(w + gap) / 2.0, 10.0 * s, w - p, 44.0 * s],
    }
}

pub use narwhal_ui_core::library_panel::HOVER_MAX_FRAME;

/// `(weight, lift, slide)` of hover frame `frame` at scale `s` (library_core
/// `hover_frames`: an ease curve; the card rises `s * weight`, the insert hint slides
/// up from `4 s` below).
pub fn hover_frame(frame: u8, s: f64) -> (f64, f64, f64) {
    let frame = frame.min(HOVER_MAX_FRAME);
    let progress = frame as f64 / 9.0;
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..18 {
        let t = (low + high) / 2.0;
        let x = 3.0 * (1.0 - t) * (1.0 - t) * t * 0.25 + 3.0 * (1.0 - t) * t * t * 0.25 + t * t * t;
        if x < progress {
            low = t;
        } else {
            high = t;
        }
    }
    let t = (low + high) / 2.0;
    let weight = match frame {
        0 => 0.0,
        9 => 1.0,
        _ => 3.0 * (1.0 - t) * (1.0 - t) * t * 0.1 + 3.0 * (1.0 - t) * t * t + t * t * t,
    };
    (weight, s * weight, 4.0 * s * (1.0 - weight))
}

impl LibraryPanel {
    /// One hover tick (ui_core `hover_tick`): `target` climbs a frame (entering at 0),
    /// every other tile falls one and leaves at 0. True when a frame changed.
    pub fn hover_step(&mut self, target: Option<&str>) -> bool {
        let mut changed = false;
        if let Some(t) = target {
            if !self.hover_frames.iter().any(|(id, _)| id == t) {
                self.hover_frames.push((t.to_string(), 0));
            }
        }
        self.hover_frames.retain_mut(|(id, f)| {
            let next = if Some(id.as_str()) == target {
                f.saturating_add(1).min(HOVER_MAX_FRAME)
            } else {
                f.saturating_sub(1)
            };
            changed |= next != *f;
            *f = next;
            next > 0 || Some(id.as_str()) == target
        });
        changed
    }

    /// A frame is still moving toward where `target` wants it.
    pub fn hover_animating(&self, target: Option<&str>) -> bool {
        let entering = target.is_some_and(|t| !self.hover_frames.iter().any(|(id, _)| id == t));
        entering
            || self.hover_frames.iter().any(|(id, f)| {
                *f != if Some(id.as_str()) == target {
                    HOVER_MAX_FRAME
                } else {
                    0
                }
            })
    }
}

/// The Python panel's idle footer notice (library_panel `_notice`).
pub const DEFAULT_NOTICE: &str = "Click or drag a tile to insert \u{b7} Right-click for options";

/// The title-row "+" and "..." of the Library panel (ui_core `plan_draw` `add_rect` /
/// `manage_rect`), right-aligned at `right` in the title band `title`.
pub fn title_buttons(title: Rect, right: f64, s: f64) -> (Rect, Rect) {
    let add = [
        right - 57.0 * s,
        title[1] + 4.0 * s,
        right - 30.0 * s,
        title[3] - 4.0 * s,
    ];
    let manage = [
        right - 27.0 * s,
        title[1] + 4.0 * s,
        right,
        title[3] - 4.0 * s,
    ];
    (add, manage)
}

fn offset(r: Rect, x: f64, y: f64) -> Rect {
    [r[0] + x, r[1] + y, r[2] + x, r[3] + y]
}

/// Baseline for `px` text vertically centred in `r` the way blf centres "Hg"
/// (ui `_draw_text` at `(r1 + r3 - dims('Hg').h) / 2`).
fn baseline(r: Rect, px: f64) -> f64 {
    (r[1] + r[3]) / 2.0 - HG_HALF * px
}
/// Half the "Hg" box height per pixel of font size (DERIVED from today's screenshots).
const HG_HALF: f64 = 0.36;

fn mix(a: [f64; 4], b: [f64; 4], k: f64) -> [f64; 4] {
    [
        a[0] * (1.0 - k) + b[0] * k,
        a[1] * (1.0 - k) + b[1] * k,
        a[2] * (1.0 - k) + b[2] * k,
        a[3] * (1.0 - k) + b[3] * k,
    ]
}

fn rgb255(r: u8, g: u8, b: u8, a: f64) -> [f64; 4] {
    [r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, a]
}

/// A titled popup menu as today's `shell_popup` lays it out (ui_core `popup::Popup`
/// root panel: rows 22 px, title 22 px, 4 px padding, width max(200, text + 64)).
pub struct MenuLayout {
    pub rect: Rect,
    pub rows: Vec<Rect>,
}

pub fn menu_layout(
    anchor: [f64; 2],
    window: [f64; 2],
    s: f64,
    labels: &[String],
    title: &str,
    measure: &mut Measure,
) -> MenuLayout {
    let size = 12.0 * s;
    let first = measure(title, size);
    let widest = labels
        .iter()
        .map(|l| measure(l, size))
        .fold(first, f64::max);
    let (w, h) = (window[0], window[1]);
    // ui_core popup::Popup::layout, root panel with a title, no scrolling.
    let pad = 4.0 * s;
    let margin = pad.min(w / 4.0).min(h / 4.0);
    let content = labels.len() as f64 * 22.0 * s;
    let height = (content + 22.0 * s + 2.0 * pad)
        .min(0.8 * h)
        .min(h - 2.0 * margin);
    let header = (22.0 * s).min(height * 0.3);
    let inset = pad.min(height * 0.1);
    let width = (200.0 * s).max(widest + 64.0 * s).min(w - 2.0 * margin);
    let x = anchor[0].clamp(margin, (w - margin - width).max(margin));
    let top = (anchor[1] - 3.0 * s).clamp(margin + height, (h - margin).max(margin + height));
    let body_top = top - inset - header;
    let bottom = top - height + inset;
    let (bx0, bx1) = (x + s.min(width / 4.0), x + width - s.min(width / 4.0));
    let rows = (0..labels.len())
        .map(|k| {
            let y1 = body_top - k as f64 * 22.0 * s;
            [bx0, y1 - 22.0 * s, bx1, y1]
        })
        .filter(|r| r[1] >= bottom - 1e-6)
        .collect();
    MenuLayout {
        rect: [x, top - height, x + width, top],
        rows,
    }
}

impl Chrome {
    /// The Library body: today's `_draw_panel` browse mode over the engine layout.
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
        let (bx0, by0, bx1, by1) = (body[0], body[1], body[2], body[3]);
        let shown = p.shown();
        let lay = store_layout(bx1 - bx0, by1 - by0, s, state.library_scroll, shown.len());
        self.library_max.set(lay.max_scroll);
        if let Some(f) = &p.form {
            return self.draw_library_form(l, body, &lay, f, state, measure, hits);
        }
        let ink = rgba(t, "TEXT_STRONG");
        let muted = rgba(t, "TEXT_MUTED");
        let search = offset(lay.search, bx0, by0);
        self.lib_button(
            l,
            search,
            "",
            Target::LibrarySearch,
            p.search_focused,
            state,
            measure,
            hits,
        )?;
        let mut sb = p.search.clone();
        if sb.text() != p.query {
            sb.set(&p.query);
        }
        let px = 11.0 * s;
        l.clip_push(
            search[0] as i32,
            search[1] as i32,
            (search[2] - search[0]) as i32,
            (search[3] - search[1]) as i32,
        )?;
        crate::text_box::draw_with(
            l,
            &sb,
            search[0] + 7.0 * s,
            baseline(search, px),
            px,
            p.search_focused,
            "Search your library\u{2026}",
            ink,
            ink,
            rgba(t, "ACCENT"),
            t,
            measure,
        )?;
        l.clip_pop()?;
        let cat = p
            .category
            .and_then(|k| p.categories.get(k))
            .map_or("All assets", |(_, n)| n.as_str());
        let category = offset(lay.category, bx0, by0);
        self.lib_button(
            l,
            category,
            &format!("{cat} \u{25be}"),
            Target::LibraryCategory,
            false,
            state,
            measure,
            hits,
        )?;
        if p.menu.is_none() {
            self.dropdown_anchor.set(Some(category));
        }
        self.lib_button(
            l,
            offset(lay.category_add, bx0, by0),
            "+",
            Target::LibraryFormNewCategory,
            false,
            state,
            measure,
            hits,
        )?;
        let overview = offset(lay.overview, bx0, by0);
        self.lib_text(
            l,
            overview,
            &format!("Your assets \u{b7} {}", shown.len()),
            ink,
            11.0,
            s,
        )?;
        if shown.is_empty() {
            let r = [
                bx0 + 9.0 * s,
                by1 - 175.0 * s,
                bx1 - 9.0 * s,
                by1 - 125.0 * s,
            ];
            self.lib_text(l, r, "No assets found", muted, 11.0, s)?;
        }
        let clip = offset(lay.grid, bx0, by0);
        let dark = t == ThemeId::Dark;
        let card_fill = if dark {
            rgb255(55, 55, 55, 1.0)
        } else {
            rgb255(251, 253, 255, 1.0)
        };
        let card_border = if dark {
            rgb255(81, 81, 81, 1.0)
        } else {
            rgb255(213, 222, 234, 1.0)
        };
        let art_fill = if dark {
            rgb255(66, 66, 66, 1.0)
        } else {
            rgb255(237, 242, 248, 1.0)
        };
        let grid_color = if dark {
            rgb255(220, 230, 240, 0.04)
        } else {
            rgb255(90, 116, 151, 0.055)
        };
        let accent = rgba(t, "ACCENT");
        let hover_rgb = rgba(t, "TOOL_HOVER");
        l.blend(true)?;
        l.clip_push(
            clip[0] as i32,
            clip[1] as i32,
            (clip[2] - clip[0]).max(0.0) as i32,
            (clip[3] - clip[1]).max(0.0) as i32,
        )?;
        let mut tile_hits = Vec::new();
        for (index, raw_box, raw_art, raw_name, raw_more) in &lay.tiles {
            let a = shown[*index];
            let target = Target::LibraryAsset(a.id.clone());
            let frame = p
                .hover_frames
                .iter()
                .find(|(id, _)| *id == a.id)
                .map_or(0, |(_, f)| *f);
            let (weight, lift, slide) = hover_frame(frame, s);
            let card = offset(*raw_box, bx0, by0 + lift);
            let ra = offset(*raw_art, bx0, by0 + lift);
            let art = [ra[0] + s, ra[1], ra[2] - s, ra[3] - s];
            let thumb = [
                ra[0] + 4.0 * s,
                ra[1] + 4.0 * s,
                ra[2] - 4.0 * s,
                ra[3] - 4.0 * s,
            ];
            let name = offset(*raw_name, bx0, by0 + lift);
            let more = offset(*raw_more, bx0, by0 + lift);
            if weight > 0.0 {
                for (spread, alpha) in [(6.0, 0.018), (4.0, 0.028), (2.0, 0.045)] {
                    let r = [
                        card[0] - spread * s,
                        card[1] - (spread + 2.0) * s,
                        card[2] + spread * s,
                        card[3] + (spread - 2.0) * s,
                    ];
                    let mut c = accent;
                    c[3] = alpha * weight;
                    crate::round_rect(l, r, (7.0 + spread) * s, c, None)?;
                }
            }
            crate::round_rect(
                l,
                card,
                7.0 * s,
                card_fill,
                Some(mix(card_border, accent, weight)),
            )?;
            crate::round_rect(l, art, 6.0 * s, art_fill, None)?;
            l.rect([art[0], art[1], art[2], art[1] + 6.0 * s], art_fill)?;
            let step = 18.0 * s;
            let mut gx = art[0] + step;
            while gx < art[2] - 6.0 * s {
                l.rect([gx, art[1], gx + s, art[3] - s], grid_color)?;
                gx += step;
            }
            let mut gy = art[1] + step;
            while gy < art[3] - s {
                let corner = if gy > art[3] - 6.0 * s { 6.0 * s } else { 0.0 };
                l.rect([art[0] + corner, gy, art[2] - corner, gy + s], grid_color)?;
                gy += step;
            }
            match a.image {
                Some(id) => {
                    l.blend(true)?;
                    l.image(thumb.map(f64::round), [0.0, 0.0, 1.0, 1.0], id, 0)?;
                }
                None => self.lib_text(l, art, "Preview unavailable", muted, 11.0, s)?,
            }
            if weight > 0.0 {
                let mut c = hover_rgb;
                c[3] = weight;
                crate::round_rect(l, more, 4.0 * s, c, None)?;
                // The "Click or drag to insert" band fading up from the art's foot.
                let ov = [art[0], art[1] - slide, art[2], art[1] + 24.0 * s - slide];
                l.clip_push(
                    art[0] as i32,
                    art[1].max(clip[1]) as i32,
                    (art[2] - art[0]).max(0.0) as i32,
                    (art[3].min(clip[3]) - art[1].max(clip[1])).max(0.0) as i32,
                )?;
                for strip in 0..12 {
                    let y0 = ov[1] + strip as f64 * 2.0 * s;
                    let alpha = 0.82 * weight * (1.0 - strip as f64 / 12.0);
                    l.rect(
                        [ov[0], y0, ov[2], (y0 + 2.0 * s).min(art[3])],
                        rgb255(22, 38, 58, alpha),
                    )?;
                }
                let hint = "Click or drag to insert";
                let hp = 9.0 * s;
                let lines = wrap(hint, (art[2] - art[0] - 8.0 * s).max(10.0), hp, measure);
                let n = lines.len().min(2);
                for (k, line) in lines.iter().take(2).enumerate() {
                    let y0 = ov[1] + (n - k - 1) as f64 * 10.0 * s + 2.0 * s;
                    self.lib_centered(
                        l,
                        [ov[0], y0, ov[2], y0 + 11.0 * s],
                        line,
                        [1.0, 1.0, 1.0, weight],
                        9.0,
                        s,
                        measure,
                    )?;
                }
                l.clip_pop()?;
            }
            let label = fit(
                &a.name,
                (name[2] - name[0] - 14.0 * s).max(0.0),
                11.0 * s,
                measure,
            );
            self.lib_text(l, name, &label, ink, 11.0, s)?;
            self.lib_centered(
                l,
                more,
                "\u{22ef}",
                if weight > 0.0 { accent } else { muted },
                17.0,
                s,
                measure,
            )?;
            // ui_core plan_draw: the hit box is the unlifted card, clipped to the grid.
            let base = offset(*raw_box, bx0, by0);
            let hit = [base[0], base[1].max(clip[1]), base[2], base[3].min(clip[3])];
            if hit[3] > hit[1] {
                tile_hits.push((hit, target));
                tile_hits.push((more, Target::LibraryAssetMore(a.id.clone())));
            }
            if p.menu == Some(LibMenu::Asset(a.id.clone())) {
                self.dropdown_anchor
                    .set(Some([card[0], card[1], card[2], card[1]]));
            }
        }
        l.clip_pop()?;
        hits.extend(tile_hits);
        let status = if p.status.is_empty() {
            DEFAULT_NOTICE
        } else {
            p.status.as_str()
        };
        self.lib_text(l, offset(lay.footer, bx0, by0), status, muted, 9.0, s)?;
        Ok(())
    }

    /// The title-row "+" (accented) and "..." of the Library panel; an open Add or
    /// Library menu hangs from its button's bottom-left corner (ui_core
    /// `handle_event` anchor).
    pub(crate) fn library_title_buttons(
        &self,
        l: &mut DrawList,
        add: Rect,
        manage: Rect,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        self.lib_button(l, add, "+", Target::LibraryAdd, true, state, measure, hits)?;
        self.lib_button(
            l,
            manage,
            "\u{22ef}",
            Target::LibraryManage,
            false,
            state,
            measure,
            hits,
        )?;
        match state.library.menu {
            Some(LibMenu::Add) => self.dropdown_anchor.set(Some(add)),
            Some(LibMenu::Manage) => self.dropdown_anchor.set(Some(manage)),
            _ => {}
        }
        Ok(())
    }

    /// Today's `text(rect, value, color, size)`: 7 px in, clipped to `rect`.
    fn lib_text(
        &self,
        l: &mut DrawList,
        r: Rect,
        text: &str,
        color: [f64; 4],
        size: f64,
        s: f64,
    ) -> Result<(), DrawListError> {
        let px = size * s;
        l.clip_push(
            r[0] as i32,
            r[1] as i32,
            (r[2] - r[0]).max(0.0) as i32,
            (r[3] - r[1]).max(0.0) as i32,
        )?;
        l.text(
            r[0] + 7.0 * s,
            baseline(r, px),
            px,
            0,
            color,
            text.as_bytes(),
        )?;
        l.clip_pop()
    }

    /// Today's centred `text(..., center=True)`.
    #[allow(clippy::too_many_arguments)]
    fn lib_centered(
        &self,
        l: &mut DrawList,
        r: Rect,
        text: &str,
        color: [f64; 4],
        size: f64,
        s: f64,
        measure: &mut Measure,
    ) -> Result<(), DrawListError> {
        let px = size * s;
        if text == "\u{22ef}" {
            // The bundled font has no U+22EF: three dots where blf draws them (DERIVED
            // from today's screenshots: 0.19 px above the box centre, a third of the size apart).
            let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0 + 0.19 * px);
            let d = (px / 10.0).round().max(1.0);
            for k in [-1.0, 0.0, 1.0] {
                let x = (cx + k * 0.34 * px - d / 2.0).round();
                let y = (cy - d / 2.0).round();
                l.rect([x, y, x + d, y + d], color)?;
            }
            return Ok(());
        }
        let w = measure(text, px);
        l.clip_push(
            r[0] as i32,
            r[1] as i32,
            (r[2] - r[0]).max(0.0) as i32,
            (r[3] - r[1]).max(0.0) as i32,
        )?;
        l.text(
            (r[0] + r[2] - w) / 2.0,
            baseline(r, px),
            px,
            0,
            color,
            text.as_bytes(),
        )?;
        l.clip_pop()
    }

    /// Today's `button(key, rect, value, active, danger, primary)` for the browse
    /// controls: field or chip fill, accent border when active or hovered.
    #[allow(clippy::too_many_arguments)]
    fn lib_button(
        &self,
        l: &mut DrawList,
        r: Rect,
        value: &str,
        target: Target,
        active: bool,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        self.lib_button_styled(
            l,
            r,
            value,
            target,
            active,
            ButtonStyle::Plain,
            state,
            measure,
            hits,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn lib_button_styled(
        &self,
        l: &mut DrawList,
        r: Rect,
        value: &str,
        target: Target,
        active: bool,
        style: ButtonStyle,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let hovered = self.hover.as_ref() == Some(&target);
        let field = matches!(
            target,
            Target::LibrarySearch
                | Target::LibraryCategory
                | Target::LibraryFormName
                | Target::LibraryFormCategory
        );
        let accent = rgba(t, "ACCENT");
        let mut bg = if active {
            rgba(t, "ACCENT_SOFT")
        } else if hovered {
            rgba(t, "TOOL_HOVER")
        } else if field {
            rgba(t, "FIELD_BG")
        } else {
            rgba(t, "CHIP_BG")
        };
        let mut border = if active || hovered {
            accent
        } else {
            rgba(t, "BORDER")
        };
        match style {
            ButtonStyle::Danger => {
                bg = if hovered {
                    [0.75, 0.29, 0.35, 1.0]
                } else {
                    rgb255(174, 63, 77, 1.0)
                };
                border = bg;
            }
            ButtonStyle::Primary => {
                bg = accent;
                border = bg;
            }
            ButtonStyle::Plain => {}
        }
        crate::round_rect(l, r, 5.0 * s, bg, Some(border))?;
        let sym = matches!(value, "+" | "\u{22ef}" | "\u{2039}");
        let ink = match style {
            ButtonStyle::Danger => [1.0, 1.0, 1.0, 1.0],
            ButtonStyle::Primary => rgba(t, "BAR_TEXT_STRONG"),
            ButtonStyle::Plain if sym && target != Target::LibraryManage => accent,
            ButtonStyle::Plain => rgba(t, "TEXT_STRONG"),
        };
        let size = if sym { 18.0 } else { 11.0 };
        let centred = sym
            || matches!(
                target,
                Target::LibraryFormSubmit
                    | Target::LibraryFormCancel
                    | Target::LibraryFormNewCategory
            );
        if let Some(label) = value.strip_suffix(" \u{25be}") {
            // The bundled font has no U+25BE: a small down triangle after the label.
            let px = size * s;
            self.lib_text(l, r, label, ink, size, s)?;
            let x = r[0] + 7.0 * s + measure(label, px) + measure(" ", px) + 0.15 * px;
            // DERIVED from today's pixels: 3 px wide, its top at the x-height middle.
            let top = (baseline(r, px) + 0.42 * px) as f32;
            let (hw, hh) = ((0.18 * px) as f32, (0.27 * px) as f32);
            let x = x as f32;
            l.tris(&[x - hw, top, x + hw, top, x, top - hh], ink)?;
        } else if !value.is_empty() {
            if centred {
                self.lib_centered(l, r, value, ink, size, s, measure)?;
            } else {
                self.lib_text(l, r, value, ink, size, s)?;
            }
        }
        hits.push((r, target));
        Ok(())
    }

    /// The Library tooltip, drag ghost and open menu, over everything.
    pub(crate) fn draw_library_overlay(
        &self,
        l: &mut DrawList,
        width: u32,
        height: u32,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        use narwhal_ui_core::library_panel::{GHOST_OFFSET_PX, GHOST_SIZE_PX};
        let p = &state.library;
        let (s, t) = (state.scale, state.theme);
        if let Some((id, [px, py])) = &p.ghost {
            // ui_core ghost_rect: up-right of the pointer, unscaled (y up).
            let (o, g) = (GHOST_OFFSET_PX, GHOST_SIZE_PX);
            let r = [px + o, py + o, px + o + g, py + o + g];
            match p.assets.iter().find(|a| &a.id == id).and_then(|a| a.image) {
                Some(img) => {
                    l.blend(true)?;
                    l.image(r.map(f64::round), [0.0, 0.0, 1.0, 1.0], img, 0)?;
                }
                None => crate::round_rect(
                    l,
                    r,
                    6.0 * s,
                    rgba(t, "MENU_BG"),
                    Some(rgba(t, "BORDER_STRONG")),
                )?,
            }
        }
        if state.dock_tab != crate::DockTab::Library || !state.dock_open {
            return Ok(());
        }
        if state.dropdown_open {
            self.draw_library_menu(l, width, height, state, measure, hits)?;
            return Ok(());
        }
        let Some((id, [mx, my])) = &p.tooltip else {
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
        let size = 10.0 * s;
        let mut lines = Vec::new();
        for v in [a.name.as_str(), cat, "Click or drag to insert"] {
            lines.extend(wrap(v, (b[2] - b[0] - 26.0 * s).max(10.0), size, measure));
        }
        let text_w = lines.iter().map(|x| measure(x, size)).fold(0.0, f64::max);
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let pad = 4.0 * s;
        let tw = (text_w + 18.0 * s)
            .max(80.0 * s)
            .min((w - 2.0 * pad).max(0.0));
        let th = (lines.len().max(1) as f64 * 15.0 * s + 14.0 * s).min((h - 2.0 * pad).max(0.0));
        let x = (mx - b[0] + 12.0 * s).clamp(pad, (w - pad - tw).max(pad));
        let y = (my - b[1] - 20.0 * s - th).clamp(pad, (h - pad - th).max(pad));
        let r = [b[0] + x, b[1] + y, b[0] + x + tw, b[1] + y + th];
        l.blend(true)?;
        crate::round_rect(
            l,
            [
                r[0] + 2.0 * s,
                r[1] - 3.0 * s,
                r[2] + 2.0 * s,
                r[3] - 3.0 * s,
            ],
            6.0 * s,
            [0.0, 0.0, 0.0, 0.12],
            None,
        )?;
        crate::round_rect(
            l,
            r,
            5.0 * s,
            rgba(t, "MENU_BG"),
            Some(rgba(t, "BORDER_STRONG")),
        )?;
        for (i, line) in lines.iter().enumerate() {
            let yy = r[3] - (i + 1) as f64 * 15.0 * s - 4.0 * s;
            let ink = if i == 0 { "TEXT_STRONG" } else { "TEXT_MUTED" };
            self.lib_text(
                l,
                [r[0] + 2.0 * s, yy - 2.0 * s, r[2] - 2.0 * s, yy + 13.0 * s],
                line,
                rgba(t, ink),
                10.0,
                s,
            )?;
        }
        Ok(())
    }

    /// The open Library menu as today's titled `shell_popup` (ui_core popup paint).
    fn draw_library_menu(
        &self,
        l: &mut DrawList,
        width: u32,
        height: u32,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let p = &state.library;
        let Some(anchor) = self.dropdown_anchor.get() else {
            return Ok(());
        };
        let (title, labels, danger) = p.menu_presentation();
        let m = menu_layout(
            [anchor[0], anchor[1]],
            [width as f64, height as f64],
            s,
            &labels,
            &title,
            measure,
        );
        let [x0, _, x1, y1] = m.rect;
        hits.push((m.rect, Target::Surface));
        crate::round_rect(
            l,
            m.rect,
            CHIP_RADIUS * s,
            rgba(t, "MENU_BG"),
            Some(rgba(t, "BORDER_STRONG")),
        )?;
        let px = 12.0 * s;
        l.text(
            x0 + 10.0 * s,
            y1 - 18.0 * s,
            11.0 * s,
            0,
            rgba(t, "TEXT_MUTED"),
            title.as_bytes(),
        )?;
        for (k, (r, label)) in m.rows.iter().zip(&labels).enumerate() {
            let target = Target::DropdownItem(k);
            let selected = self.hover.as_ref() == Some(&target);
            if selected {
                l.rect(*r, rgba(t, "ACCENT"))?;
            }
            let ink = match (danger.contains(&k), selected) {
                (true, false) => rgb255(208, 77, 93, 1.0),
                (true, true) => [1.0, 0.85, 0.87, 1.0],
                (false, true) => rgba(t, "BAR_TEXT_STRONG"),
                (false, false) => rgba(t, "TEXT"),
            };
            l.clip_push(
                (x0 + 28.0 * s) as i32,
                r[1] as i32,
                (x1 - 14.0 * s - x0 - 28.0 * s).max(0.0) as i32,
                (r[3] - r[1]).max(0.0) as i32,
            )?;
            l.text(x0 + 28.0 * s, r[1] + 6.0 * s, px, 0, ink, label.as_bytes())?;
            l.clip_pop()?;
            hits.push((*r, target));
        }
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
            Target::LibraryAssetMore(id) => {
                vec![Action::LibraryMenu(LibMenu::Asset(id)), Action::Redraw]
            }
            Target::LibraryAsset(id) => vec![Action::LibraryInsert(id), Action::Redraw],
            _ => vec![Action::Consumed],
        }
    }

    /// The open form (today's `_draw_panel` form mode, ui_core `plan_draw`).
    #[allow(clippy::too_many_arguments)]
    fn draw_library_form(
        &self,
        l: &mut DrawList,
        body: Rect,
        lay: &StoreLayout,
        f: &LibraryForm,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let p = &state.library;
        let (bx0, by0, bx1) = (body[0], body[1], body[2]);
        let ink = rgba(t, "TEXT_STRONG");
        let muted = rgba(t, "TEXT_MUTED");
        let border = rgba(t, "BORDER");
        let back = offset(lay.back, bx0, by0);
        self.lib_button(
            l,
            back,
            "\u{2039}",
            Target::LibraryFormCancel,
            false,
            state,
            measure,
            hits,
        )?;
        self.lib_text(l, offset(lay.title, bx0, by0), f.mode.title(), ink, 12.0, s)?;
        let head = offset(lay.head, bx0, by0);
        l.rect([bx0, head[1], bx1, head[1] + s], border)?;
        let mut y = head[1] - 15.0 * s;
        let cat_name = |id: &str| {
            p.categories
                .iter()
                .find(|(c, _)| c == id)
                .map_or("Uncategorized".to_string(), |(_, n)| n.clone())
        };
        let paragraph = |l: &mut DrawList,
                         y: &mut f64,
                         text: &str,
                         color: [f64; 4],
                         size: f64,
                         measure: &mut Measure| {
            for chunk in wrap(text, (bx1 - bx0 - 24.0 * s).max(10.0), size * s, measure) {
                self.lib_text(
                    l,
                    [bx0 + 5.0 * s, *y - 18.0 * s, bx1 - 5.0 * s, *y],
                    &chunk,
                    color,
                    size,
                    s,
                )?;
                *y -= 17.0 * s;
            }
            *y -= 10.0 * s;
            Ok::<(), DrawListError>(())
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
                paragraph(l, &mut y, &heading, ink, 11.0, measure)?;
                paragraph(
                    l,
                    &mut y,
                    if asset {
                        "Existing model copies stay unchanged. This removes the library entry, not its stored geometry files."
                    } else {
                        "Its assets will be kept and moved to Uncategorized."
                    },
                    muted,
                    10.0,
                    measure,
                )?;
            }
            FormMode::MoveAsset => {
                let n = f.asset_name.clone().unwrap_or_default();
                paragraph(
                    l,
                    &mut y,
                    &format!("Move \u{201c}{n}\u{201d} to another category."),
                    ink,
                    11.0,
                    measure,
                )?;
            }
            _ => {}
        }
        let field_box = |y: &mut f64| {
            *y -= 21.0 * s;
            let b = [bx0 + 11.0 * s, *y - 33.0 * s, bx1 - 11.0 * s, *y];
            *y -= 47.0 * s;
            b
        };
        if f.mode.shows_name_field() {
            let label = if matches!(f.mode, FormMode::CreateCategory | FormMode::RenameCategory) {
                "Category name"
            } else {
                "Asset name"
            };
            self.lib_text(
                l,
                [bx0 + 5.0 * s, y - 16.0 * s, bx1 - 5.0 * s, y],
                label,
                muted,
                10.0,
                s,
            )?;
            let b = field_box(&mut y);
            self.lib_button(
                l,
                b,
                "",
                Target::LibraryFormName,
                f.focused,
                state,
                measure,
                hits,
            )?;
            self.library_name_box.set(Some(b));
            let px = 11.0 * s;
            l.clip_push(
                b[0] as i32,
                b[1] as i32,
                (b[2] - b[0]) as i32,
                (b[3] - b[1]) as i32,
            )?;
            crate::text_box::draw_with(
                l,
                &f.name,
                b[0] + 7.0 * s,
                baseline(b, px),
                px,
                f.focused,
                "Enter a name\u{2026}",
                ink,
                ink,
                rgba(t, "ACCENT"),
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
            self.lib_text(
                l,
                [bx0 + 5.0 * s, y - 16.0 * s, bx1 - 5.0 * s, y],
                label,
                muted,
                10.0,
                s,
            )?;
            let b = field_box(&mut y);
            self.lib_button(
                l,
                b,
                &format!("{} \u{25be}", cat_name(&f.category)),
                Target::LibraryFormCategory,
                false,
                state,
                measure,
                hits,
            )?;
            if p.menu.is_none() {
                self.dropdown_anchor.set(Some(b));
            }
            if f.mode.shows_category_add() {
                let nb = [bx0 + 11.0 * s, y - 28.0 * s, bx1 - 11.0 * s, y];
                self.lib_button(
                    l,
                    nb,
                    "New category\u{2026}",
                    Target::LibraryFormNewCategory,
                    false,
                    state,
                    measure,
                    hits,
                )?;
                y -= 42.0 * s;
                paragraph(
                    l,
                    &mut y,
                    "Save independent, reusable CAD geometry without changing your current model.",
                    muted,
                    10.0,
                    measure,
                )?;
            }
        }
        let cancel = offset(lay.cancel, bx0, by0);
        let submit = offset(lay.submit, bx0, by0);
        l.rect(
            [bx0, submit[3] + 10.0 * s, bx1, submit[3] + 11.0 * s],
            border,
        )?;
        self.lib_button(
            l,
            cancel,
            "Cancel",
            Target::LibraryFormCancel,
            false,
            state,
            measure,
            hits,
        )?;
        self.lib_button_styled(
            l,
            submit,
            f.mode.submit_label(),
            Target::LibraryFormSubmit,
            false,
            if f.mode.is_danger() {
                ButtonStyle::Danger
            } else {
                ButtonStyle::Primary
            },
            state,
            measure,
            hits,
        )?;
        Ok(())
    }
}

/// How a Library button fills (today's `button(danger=, primary=)`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonStyle {
    Plain,
    Primary,
    Danger,
}

/// MEASURED narwhal3d/design.py `CHIP_RADIUS`.
const CHIP_RADIUS: f64 = 4.0;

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
