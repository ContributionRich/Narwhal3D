//! Library dock panel interaction state machine, event routing, hover animation,
//! drag-to-insert ghost geometry, menu construction, form flow, and draw layout
//! planning (#388).
//!
//! Pure deterministic Rust with injected monotonic timestamps (`now: f64`),
//! zero panics/unwraps, and no host/Blender dependencies.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const HOVER_MAX_FRAME: u8 = 9;
pub const HOVER_TOOLTIP_DELAY_S: f64 = 0.55;
pub const HOVER_TICK_INTERVAL_S: f64 = 1.0 / 60.0;
pub const HOVER_MIN_INTERVAL_S: f64 = 0.01;
pub const DRAG_THRESHOLD_PX: f64 = 6.0;
pub const GHOST_OFFSET_PX: f64 = 12.0;
pub const GHOST_SIZE_PX: f64 = 76.0;
pub const WHEEL_STEP_PX: f64 = 65.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormMode {
    Capture,
    Import,
    CreateCategory,
    RenameCategory,
    DeleteCategory,
    RenameAsset,
    MoveAsset,
    RemoveAsset,
}

impl FormMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "capture" => Some(Self::Capture),
            "import" => Some(Self::Import),
            "create_category" => Some(Self::CreateCategory),
            "rename_category" => Some(Self::RenameCategory),
            "delete_category" => Some(Self::DeleteCategory),
            "rename_asset" => Some(Self::RenameAsset),
            "move_asset" => Some(Self::MoveAsset),
            "remove_asset" => Some(Self::RemoveAsset),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::Import => "import",
            Self::CreateCategory => "create_category",
            Self::RenameCategory => "rename_category",
            Self::DeleteCategory => "delete_category",
            Self::RenameAsset => "rename_asset",
            Self::MoveAsset => "move_asset",
            Self::RemoveAsset => "remove_asset",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Capture => "Add selected object",
            Self::Import => "Import asset file",
            Self::CreateCategory => "New category",
            Self::RenameCategory => "Rename category",
            Self::DeleteCategory => "Delete category",
            Self::RenameAsset => "Rename asset",
            Self::MoveAsset => "Move asset",
            Self::RemoveAsset => "Remove asset",
        }
    }

    pub fn submit_label(self) -> &'static str {
        match self {
            Self::Capture => "Save to library",
            Self::Import => "Add from file",
            Self::CreateCategory => "Create category",
            Self::RenameCategory => "Save name",
            Self::RenameAsset => "Save",
            Self::MoveAsset => "Move asset",
            Self::RemoveAsset => "Remove asset",
            Self::DeleteCategory => "Delete category",
        }
    }

    pub fn auto_focus(self) -> bool {
        matches!(
            self,
            Self::Capture
                | Self::Import
                | Self::RenameAsset
                | Self::CreateCategory
                | Self::RenameCategory
        )
    }

    pub fn is_danger(self) -> bool {
        matches!(self, Self::RemoveAsset | Self::DeleteCategory)
    }

    pub fn shows_name_field(self) -> bool {
        self.auto_focus()
    }

    pub fn shows_category_field(self) -> bool {
        matches!(self, Self::Capture | Self::Import | Self::MoveAsset)
    }

    pub fn shows_category_add(self) -> bool {
        matches!(self, Self::Capture | Self::Import)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DragState {
    pub asset_id: String,
    pub start: [f64; 2],
    pub xy: [f64; 2],
    pub moved: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormState {
    pub mode: FormMode,
    pub asset_id: Option<String>,
    pub asset_name: Option<String>,
    pub source: Option<String>,
    pub category: String,
    pub return_to: Option<Box<FormState>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TileHit {
    pub asset_id: String,
    pub box_rect: [f64; 4],
    pub more_rect: [f64; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct CategoryEntry {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AssetEntry {
    pub id: String,
    pub name: String,
    pub category_id: String,
    pub thumbnail: String,
}

#[derive(Clone, Debug, Default)]
pub struct LibraryPanelEngine {
    pub hover_asset_id: Option<String>,
    pub hover_bounds: Option<[f64; 4]>,
    pub hover_control: Option<String>,
    pub hover_states: BTreeMap<String, u8>,
    pub hover_mouse: [f64; 2],
    pub hover_since: f64,
    pub tooltip_ready: bool,
    pub tooltip_box: Option<[f64; 4]>,
    pub drag: Option<DragState>,
    pub form: Option<FormState>,
    pub focus: bool,
    pub scroll: f64,
    pub category: Option<String>,
    pub panel_box: Option<[f64; 4]>,
    pub hits: Vec<(String, [f64; 4])>,
    pub tiles: Vec<TileHit>,
}

#[inline]
pub fn point_inside(x: f64, y: f64, rect: [f64; 4]) -> bool {
    x >= rect[0] && x < rect[2] && y >= rect[1] && y < rect[3]
}

/// Extract filename stem matching Python `Path(source).stem` across POSIX and Windows separators.
pub fn path_stem(source: &str) -> String {
    let trimmed = source.trim_end_matches(['/', '\\']);
    let file_name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    if file_name.is_empty() || file_name == "." || file_name == ".." {
        return file_name.to_string();
    }
    match file_name.rfind('.') {
        Some(idx) if idx > 0 => file_name[..idx].to_string(),
        _ => file_name.to_string(),
    }
}

fn hover_states_json(states: &BTreeMap<String, u8>) -> Value {
    let mut map = Map::new();
    for (k, v) in states {
        map.insert(k.clone(), json!(v));
    }
    Value::Object(map)
}

fn rect_json(r: [f64; 4]) -> Value {
    json!([r[0], r[1], r[2], r[3]])
}

fn offset_rect(r: [f64; 4], dx: f64, dy: f64) -> [f64; 4] {
    [r[0] + dx, r[1] + dy, r[2] + dx, r[3] + dy]
}

fn is_printable_str(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| !c.is_control())
}

impl LibraryPanelEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) -> Value {
        self.hover_asset_id = None;
        self.hover_bounds = None;
        self.hover_control = None;
        self.hover_states.clear();
        self.hover_mouse = [0.0, 0.0];
        self.hover_since = 0.0;
        self.tooltip_ready = false;
        self.tooltip_box = None;
        self.drag = None;
        self.form = None;
        self.focus = false;
        self.panel_box = None;
        self.hits.clear();
        self.tiles.clear();
        json!({ "ok": true })
    }

    pub fn clear_hover_states(&mut self) {
        self.hover_states.clear();
    }

    /// Mirrors `_set_hover(hovered, point=None)`.
    pub fn set_hover(
        &mut self,
        asset_id: Option<String>,
        bounds: Option<[f64; 4]>,
        point: Option<[f64; 2]>,
        now: f64,
    ) -> (bool, bool) {
        let previous = self.hover_asset_id.clone();
        let current = asset_id.clone();
        let moved = point.is_some() && point != Some(self.hover_mouse);
        self.hover_asset_id = asset_id;
        self.hover_bounds = bounds;
        if let Some(pt) = point {
            self.hover_mouse = pt;
        }
        if previous != current || (current.is_some() && moved) {
            self.hover_since = now;
            self.tooltip_ready = false;
            self.tooltip_box = None;
            if let Some(id) = current {
                self.hover_states.entry(id).or_insert(0);
            }
            (true, true)
        } else {
            (false, false)
        }
    }

    pub fn set_hover_json(
        &mut self,
        asset_id: Option<String>,
        bounds: Option<[f64; 4]>,
        point: Option<[f64; 2]>,
        now: f64,
        clear_states: bool,
    ) -> Value {
        let (redraw, start_timer) = self.set_hover(asset_id, bounds, point, now);
        if clear_states {
            self.hover_states.clear();
        }
        json!({
            "redraw": redraw,
            "start_timer": start_timer,
            "hover_asset_id": self.hover_asset_id,
            "hover_bounds": self.hover_bounds.map(rect_json),
            "hover_states": hover_states_json(&self.hover_states),
            "tooltip_ready": self.tooltip_ready,
            "tooltip_box": self.tooltip_box.map(rect_json),
        })
    }

    /// Mirrors `_hover_tick()`.
    pub fn hover_tick(&mut self, active: bool, popup_open: bool, now: f64) -> Value {
        let target = if active
            && self.hover_asset_id.is_some()
            && self.form.is_none()
            && self.drag.is_none()
            && !popup_open
        {
            self.hover_asset_id.clone()
        } else {
            None
        };

        let mut changed = false;
        let keys: Vec<String> = self.hover_states.keys().cloned().collect();
        for ident in keys {
            if let Some(&frame) = self.hover_states.get(&ident) {
                let is_target = target.as_deref() == Some(ident.as_str());
                let next_frame = if is_target {
                    frame.saturating_add(1).min(HOVER_MAX_FRAME)
                } else {
                    frame.saturating_sub(1)
                };
                if next_frame != frame {
                    changed = true;
                }
                if next_frame == 0 && !is_target {
                    self.hover_states.remove(&ident);
                } else {
                    self.hover_states.insert(ident, next_frame);
                }
            }
        }

        if target.is_some()
            && !self.tooltip_ready
            && (now - self.hover_since) >= HOVER_TOOLTIP_DELAY_S
        {
            self.tooltip_ready = true;
            changed = true;
        }

        let animating = self.hover_states.iter().any(|(ident, &frame)| {
            let expected = if target.as_deref() == Some(ident.as_str()) {
                HOVER_MAX_FRAME
            } else {
                0
            };
            frame != expected
        });

        let next_interval = if animating {
            Some(HOVER_TICK_INTERVAL_S)
        } else if target.is_some() && !self.tooltip_ready {
            let remaining =
                (HOVER_TOOLTIP_DELAY_S - (now - self.hover_since)).max(HOVER_MIN_INTERVAL_S);
            Some(HOVER_TICK_INTERVAL_S.min(remaining))
        } else {
            None
        };

        json!({
            "changed": changed,
            "next_interval": next_interval,
            "tooltip_ready": self.tooltip_ready,
            "hover_states": hover_states_json(&self.hover_states),
        })
    }

    /// Mirrors `open_form(mode, asset=None, source=None)`.
    #[allow(clippy::too_many_arguments)]
    pub fn open_form(
        &mut self,
        mode: FormMode,
        asset_id: Option<String>,
        asset_name: Option<String>,
        asset_category_id: Option<String>,
        source: Option<String>,
        categories: &[CategoryEntry],
        now: f64,
    ) -> Value {
        let (_redraw, start_timer) = self.set_hover(None, None, None, now);
        let category_name = self
            .category
            .as_deref()
            .and_then(|cid| categories.iter().find(|c| c.id == cid))
            .map(|c| c.name.clone())
            .unwrap_or_default();

        let mut initial_name = if let Some(ref an) = asset_name {
            an.clone()
        } else if mode == FormMode::RenameCategory {
            category_name
        } else {
            String::new()
        };
        if let Some(ref src) = source {
            if !src.is_empty() {
                initial_name = path_stem(src);
            }
        }

        let previous = if mode == FormMode::CreateCategory {
            self.form.take().map(Box::new)
        } else {
            None
        };

        let category = asset_category_id
            .or_else(|| self.category.clone())
            .unwrap_or_else(|| "uncategorized".to_string());

        let has_return_to = previous.is_some();
        self.form = Some(FormState {
            mode,
            asset_id,
            asset_name,
            source,
            category: category.clone(),
            return_to: previous,
        });
        self.focus = mode.auto_focus();

        json!({
            "mode": mode.as_str(),
            "initial_name": initial_name,
            "category": category,
            "focus": self.focus,
            "has_return_to": has_return_to,
            "start_timer": start_timer,
            "redraw": true,
        })
    }

    /// Mirrors `_close_form()`.
    pub fn close_form(&mut self) -> Value {
        self.form = self.form.take().and_then(|f| f.return_to.map(|b| *b));
        self.focus = self.form.is_some();
        json!({
            "open": self.form.is_some(),
            "mode": self.form.as_ref().map(|f| f.mode.as_str()),
            "category": self.form.as_ref().map(|f| f.category.as_str()),
            "focus": self.focus,
            "redraw": true,
        })
    }

    /// Mirrors `submit_form()` policy & action plan.
    pub fn form_submit_plan(&self, name: &str, has_active_command: bool) -> Value {
        let Some(ref form) = self.form else {
            return json!({ "action": "none" });
        };
        if matches!(form.mode, FormMode::Capture | FormMode::Import) && has_active_command {
            return json!({
                "action": "error",
                "message": "Finish the current command before adding assets",
            });
        }
        let success_message = if matches!(form.mode, FormMode::Capture | FormMode::Import) {
            "Saved to your library"
        } else {
            "Library updated"
        };
        json!({
            "action": form.mode.as_str(),
            "name": name,
            "category": form.category,
            "asset_id": form.asset_id,
            "source": form.source,
            "has_return_to": form.return_to.is_some(),
            "clears_category": form.mode == FormMode::DeleteCategory,
            "pending_message": if form.mode == FormMode::Capture { Value::String("Validating and saving asset…".to_string()) } else { Value::Null },
            "success_message": success_message,
        })
    }

    /// Mirrors `_menu`, `category_menu`, `header_menu`, and `asset_menu`.
    pub fn build_menu(
        &mut self,
        kind: &str,
        anchor: [f64; 2],
        categories: &[CategoryEntry],
        asset_id: Option<&str>,
        asset_name: Option<&str>,
        now: f64,
    ) -> Option<Value> {
        let (_redraw, start_timer) = self.set_hover(None, None, None, now);
        let mut raw_entries: Vec<(String, &'static str, Option<String>)> = Vec::new();
        let title: String;

        match kind {
            "category" => {
                title = "Category".to_string();
                if self.form.is_none() {
                    raw_entries.push(("All assets".to_string(), "select_category", None));
                }
                for c in categories {
                    raw_entries.push((c.name.clone(), "select_category", Some(c.id.clone())));
                }
            }
            "header_add" => {
                title = "Add to Library".to_string();
                raw_entries.push((
                    "Add selected object…".to_string(),
                    "open_form",
                    Some("capture".to_string()),
                ));
                raw_entries.push(("Import asset file…".to_string(), "choose_asset_file", None));
            }
            "header_manage" => {
                title = "Library".to_string();
                raw_entries.push((
                    "Import library — merge…".to_string(),
                    "package_import_merge",
                    None,
                ));
                raw_entries.push((
                    "Import library — replace…".to_string(),
                    "package_import_replace",
                    None,
                ));
                raw_entries.push((
                    "Export all categories…".to_string(),
                    "package_export_all",
                    None,
                ));
                raw_entries.push((
                    "Export current category…".to_string(),
                    "package_export_current",
                    None,
                ));
                raw_entries.push((
                    "New category…".to_string(),
                    "open_form",
                    Some("create_category".to_string()),
                ));
                if let Some(ref cid) = self.category {
                    if !cid.is_empty() && cid != "uncategorized" {
                        raw_entries.push((
                            "Rename category…".to_string(),
                            "open_form",
                            Some("rename_category".to_string()),
                        ));
                        raw_entries.push((
                            "Delete category…".to_string(),
                            "open_form",
                            Some("delete_category".to_string()),
                        ));
                    }
                }
            }
            "asset" => {
                let aid = asset_id?.to_string();
                let aname = asset_name?.to_string();
                title = aname;
                raw_entries.push((
                    "Insert into model".to_string(),
                    "insert_asset",
                    Some(aid.clone()),
                ));
                raw_entries.push((
                    "Rename asset…".to_string(),
                    "open_form_asset",
                    Some("rename_asset".to_string()),
                ));
                raw_entries.push((
                    "Move to category…".to_string(),
                    "open_form_asset",
                    Some("move_asset".to_string()),
                ));
                raw_entries.push(("Refresh preview".to_string(), "refresh_preview", Some(aid)));
                raw_entries.push((
                    "Remove from Library…".to_string(),
                    "open_form_asset",
                    Some("remove_asset".to_string()),
                ));
            }
            _ => return None,
        }

        let rows: Vec<Value> = raw_entries
            .into_iter()
            .enumerate()
            .map(|(i, (label, op, arg))| {
                let danger = label.starts_with("Remove ") || label.starts_with("Delete ");
                json!({
                    "label": label,
                    "action": i.to_string(),
                    "available": true,
                    "danger": danger,
                    "op": op,
                    "arg": arg,
                })
            })
            .collect();

        Some(json!({
            "title": title,
            "anchor": [anchor[0], anchor[1]],
            "rows": rows,
            "start_timer": start_timer,
        }))
    }

    pub fn set_category(
        &mut self,
        category: Option<String>,
        for_form: bool,
        reset_scroll: bool,
        update_return_to: bool,
    ) -> Value {
        if for_form {
            if let Some(ref mut f) = self.form {
                f.category = category
                    .clone()
                    .unwrap_or_else(|| "uncategorized".to_string());
            }
        } else {
            self.category = category.clone();
            if reset_scroll {
                self.scroll = 0.0;
            }
            if update_return_to {
                if let Some(ref mut f) = self.form {
                    if let Some(ref mut parent) = f.return_to {
                        if let Some(ref cid) = category {
                            parent.category = cid.clone();
                        }
                    }
                }
            }
        }
        json!({
            "category": self.category,
            "form_category": self.form.as_ref().map(|f| f.category.as_str()),
            "scroll": self.scroll,
        })
    }

    pub fn stop_drag(&mut self) -> Value {
        let was_dragging = self.drag.take().is_some();
        json!({ "was_dragging": was_dragging })
    }

    /// Mirrors `_ghost()` geometry calculation.
    pub fn ghost_rect(&self, region_x: f64, region_y: f64) -> Value {
        let Some(ref d) = self.drag else {
            return json!({ "visible": false });
        };
        if !d.moved {
            return json!({ "visible": false });
        }
        let x = d.xy[0] - region_x + GHOST_OFFSET_PX;
        let y = d.xy[1] - region_y + GHOST_OFFSET_PX;
        json!({
            "visible": true,
            "asset_id": d.asset_id,
            "rect": [x, y, x + GHOST_SIZE_PX, y + GHOST_SIZE_PX],
        })
    }

    pub fn register_hits(&mut self, extra_hits: Vec<(String, [f64; 4])>) -> Value {
        for (key, rect) in extra_hits {
            if let Some(existing) = self.hits.iter_mut().find(|(k, _)| k == &key) {
                existing.1 = rect;
            } else {
                self.hits.push((key, rect));
            }
        }
        let mut map = Map::new();
        for (k, r) in &self.hits {
            map.insert(k.clone(), rect_json(*r));
        }
        json!({ "hits": Value::Object(map) })
    }

    pub fn set_tooltip_box(&mut self, tooltip_box: Option<[f64; 4]>) -> Value {
        self.tooltip_box = tooltip_box;
        json!({ "tooltip_box": self.tooltip_box.map(rect_json) })
    }

    /// Mirrors `handle_event(event)` completely.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_event(
        &mut self,
        event_type: &str,
        event_value: &str,
        mouse_x: f64,
        mouse_y: f64,
        ctrl: bool,
        shift: bool,
        alt: bool,
        ch: &str,
        active: bool,
        busy: bool,
        has_active_command: bool,
        model_matches: bool,
        ui_scale: f64,
        now: f64,
        viewports: &[[f64; 4]],
    ) -> Value {
        let mut redraw_bands = false;
        let mut start_hover_timer = false;
        let mut cursor: Option<&'static str> = None;

        // 1. Active drag state
        if self.drag.is_some() {
            if event_type == "ESC" && event_value == "PRESS" {
                self.drag = None;
                return json!({
                    "consumed": true,
                    "action": "drag_cancel",
                    "stop_drag_ghost": true,
                    "redraw_bands": false,
                    "redraw_viewports": true,
                    "start_hover_timer": false,
                });
            }
            if event_type == "MOUSEMOVE" {
                if let Some(ref mut d) = self.drag {
                    d.xy = [mouse_x, mouse_y];
                    if (mouse_x - d.start[0]).abs() + (mouse_y - d.start[1]).abs()
                        > DRAG_THRESHOLD_PX
                    {
                        d.moved = true;
                    }
                    return json!({
                        "consumed": true,
                        "action": "drag_move",
                        "drag_xy": d.xy,
                        "drag_moved": d.moved,
                        "redraw_bands": false,
                        "redraw_viewports": true,
                        "start_hover_timer": false,
                    });
                }
            }
            if event_type == "LEFTMOUSE" && event_value == "RELEASE" {
                if let Some(pending) = self.drag.take() {
                    if !model_matches {
                        return json!({
                            "consumed": true,
                            "action": "message",
                            "message": "Document changed; asset placement cancelled",
                            "stop_drag_ghost": true,
                            "redraw_bands": false,
                            "redraw_viewports": false,
                            "start_hover_timer": false,
                        });
                    }
                    if !pending.moved {
                        return json!({
                            "consumed": true,
                            "action": "insert_click",
                            "asset_id": pending.asset_id,
                            "stop_drag_ghost": true,
                            "redraw_bands": false,
                            "redraw_viewports": false,
                            "start_hover_timer": false,
                        });
                    }
                    for (idx, vp) in viewports.iter().enumerate() {
                        if point_inside(mouse_x, mouse_y, *vp) {
                            return json!({
                                "consumed": true,
                                "action": "insert_drop",
                                "asset_id": pending.asset_id,
                                "viewport_index": idx,
                                "local_xy": [mouse_x - vp[0], mouse_y - vp[1]],
                                "stop_drag_ghost": true,
                                "redraw_bands": false,
                                "redraw_viewports": false,
                                "start_hover_timer": false,
                            });
                        }
                    }
                    return json!({
                        "consumed": true,
                        "action": "message",
                        "message": "Drop onto a modeling viewport to insert",
                        "stop_drag_ghost": true,
                        "redraw_bands": false,
                        "redraw_viewports": false,
                        "start_hover_timer": false,
                    });
                }
            }
            return json!({
                "consumed": true,
                "action": "none",
                "redraw_bands": false,
                "redraw_viewports": false,
                "start_hover_timer": false,
            });
        }

        // 2. Inactive tab
        if !active {
            self.focus = false;
            let (r, t) = self.set_hover(None, None, None, now);
            redraw_bands |= r;
            start_hover_timer |= t;
            if self.hover_control.is_some() {
                cursor = Some("DEFAULT");
                self.hover_control = None;
            }
            return json!({
                "consumed": false,
                "action": "none",
                "cursor": cursor,
                "focus": self.focus,
                "hover_control": self.hover_control,
                "hover_asset_id": self.hover_asset_id,
                "hover_states": hover_states_json(&self.hover_states),
                "tooltip_ready": self.tooltip_ready,
                "tooltip_box": self.tooltip_box.map(rect_json),
                "redraw_bands": redraw_bands,
                "redraw_viewports": false,
                "start_hover_timer": start_hover_timer,
            });
        }

        // 3. MOUSEMOVE hover tracking
        if event_type == "MOUSEMOVE" {
            let control = self
                .hits
                .iter()
                .find(|(_, bounds)| point_inside(mouse_x, mouse_y, *bounds))
                .map(|(k, _)| k.clone());
            let previous_control = self.hover_control.clone();
            if control != self.hover_control {
                self.hover_control = control.clone();
                redraw_bands = true;
            }
            let in_panel = self
                .panel_box
                .is_some_and(|pb| point_inside(mouse_x, mouse_y, pb));
            if in_panel || previous_control.is_some() {
                cursor = Some(if control.as_deref() == Some("search") {
                    "TEXT"
                } else {
                    "DEFAULT"
                });
            }
            let hovered = self
                .tiles
                .iter()
                .find(|t| point_inside(mouse_x, mouse_y, t.box_rect))
                .map(|t| (t.asset_id.clone(), t.box_rect));
            let (h_id, h_box) = match hovered {
                Some((id, b)) => (Some(id), Some(b)),
                None => (None, None),
            };
            let (r, t) = self.set_hover(h_id, h_box, Some([mouse_x, mouse_y]), now);
            redraw_bands |= r;
            start_hover_timer |= t;
        }

        // 4. Form ESC
        if self.form.is_some() && event_type == "ESC" && event_value == "PRESS" {
            let closed = self.close_form();
            return json!({
                "consumed": true,
                "action": "form_closed",
                "form": closed,
                "focus": self.focus,
                "redraw_bands": true,
                "redraw_viewports": false,
                "start_hover_timer": start_hover_timer,
            });
        }

        // 5. Focused text input
        if self.focus && matches!(event_value, "PRESS" | "REPEAT") {
            let mut edit_op: Option<&'static str> = None;
            let mut edit_delta: i32 = 0;
            let mut edit_select = false;
            let mut edit_text: Option<&str> = None;
            let mut action = "edit_field";
            let mut handled_key = true;
            let mut form_closed = false;

            if event_type == "ESC" {
                if self.form.is_some() {
                    self.close_form();
                    form_closed = true;
                }
                self.focus = false;
                edit_op = Some("esc");
            } else if matches!(event_type, "RET" | "NUMPAD_ENTER") {
                if self.form.is_some() {
                    action = "submit_form";
                }
                self.focus = self.form.is_some();
                edit_op = Some("enter");
            } else if ctrl && event_type == "A" {
                edit_op = Some("select_all");
            } else if ctrl && event_type == "C" {
                edit_op = Some("copy");
            } else if ctrl && event_type == "X" {
                edit_op = Some("cut");
            } else if ctrl && event_type == "V" {
                edit_op = Some("paste");
            } else if event_type == "BACK_SPACE" {
                edit_op = Some("backspace");
            } else if event_type == "DEL" {
                edit_op = Some("delete");
            } else if matches!(event_type, "LEFT_ARROW" | "RIGHT_ARROW") {
                edit_op = Some("move");
                edit_delta = if event_type == "LEFT_ARROW" { -1 } else { 1 };
                edit_select = shift;
            } else if event_type == "HOME" {
                edit_op = Some("home");
                edit_select = shift;
            } else if event_type == "END" {
                edit_op = Some("end");
                edit_select = shift;
            } else if !matches!(
                event_type,
                "LEFTMOUSE"
                    | "RIGHTMOUSE"
                    | "MIDDLEMOUSE"
                    | "MOUSEMOVE"
                    | "WHEELUPMOUSE"
                    | "WHEELDOWNMOUSE"
            ) {
                if is_printable_str(ch) && !ctrl && !alt {
                    edit_op = Some("insert");
                    edit_text = Some(ch);
                } else {
                    return json!({
                        "consumed": true,
                        "action": "none",
                        "focus": self.focus,
                        "redraw_bands": redraw_bands,
                        "redraw_viewports": false,
                        "start_hover_timer": start_hover_timer,
                    });
                }
            } else {
                handled_key = false;
            }

            if handled_key {
                let refresh_catalog = self.form.is_none();
                if refresh_catalog {
                    self.scroll = 0.0;
                }
                return json!({
                    "consumed": true,
                    "action": action,
                    "edit_op": edit_op,
                    "edit_delta": edit_delta,
                    "edit_select": edit_select,
                    "edit_text": edit_text,
                    "in_form": self.form.is_some(),
                    "form_closed": form_closed,
                    "refresh_catalog": refresh_catalog,
                    "focus": self.focus,
                    "scroll": self.scroll,
                    "redraw_bands": true,
                    "redraw_viewports": false,
                    "start_hover_timer": start_hover_timer,
                });
            }
        }

        // 6. Panel bounds check
        let in_panel = self
            .panel_box
            .is_some_and(|pb| point_inside(mouse_x, mouse_y, pb));
        if !in_panel {
            if event_type == "LEFTMOUSE" && event_value == "PRESS" {
                self.focus = false;
            }
            return json!({
                "consumed": false,
                "action": "none",
                "cursor": cursor,
                "focus": self.focus,
                "hover_control": self.hover_control,
                "hover_asset_id": self.hover_asset_id,
                "hover_bounds": self.hover_bounds.map(rect_json),
                "hover_states": hover_states_json(&self.hover_states),
                "tooltip_ready": self.tooltip_ready,
                "tooltip_box": self.tooltip_box.map(rect_json),
                "redraw_bands": redraw_bands,
                "redraw_viewports": false,
                "start_hover_timer": start_hover_timer,
            });
        }

        // 7. Wheel scrolling
        if matches!(event_type, "WHEELUPMOUSE" | "WHEELDOWNMOUSE") {
            let step = if event_type == "WHEELDOWNMOUSE" {
                WHEEL_STEP_PX
            } else {
                -WHEEL_STEP_PX
            };
            self.scroll = (self.scroll + step * ui_scale).max(0.0);
            return json!({
                "consumed": true,
                "action": "scroll",
                "scroll": self.scroll,
                "redraw_bands": true,
                "redraw_viewports": false,
                "start_hover_timer": start_hover_timer,
            });
        }

        // 8. Non-press / non-mouse button events inside panel
        if event_value != "PRESS" || !matches!(event_type, "LEFTMOUSE" | "RIGHTMOUSE") {
            let consumed = matches!(event_type, "LEFTMOUSE" | "RIGHTMOUSE");
            return json!({
                "consumed": consumed,
                "action": "none",
                "cursor": cursor,
                "hover_control": self.hover_control,
                "hover_asset_id": self.hover_asset_id,
                "hover_bounds": self.hover_bounds.map(rect_json),
                "hover_states": hover_states_json(&self.hover_states),
                "tooltip_ready": self.tooltip_ready,
                "tooltip_box": self.tooltip_box.map(rect_json),
                "redraw_bands": redraw_bands,
                "redraw_viewports": false,
                "start_hover_timer": start_hover_timer,
            });
        }

        // 9. Control hit test
        let hit_control = self
            .hits
            .iter()
            .find(|(_, rect)| point_inside(mouse_x, mouse_y, *rect))
            .cloned();
        if let Some((key, rect)) = hit_control {
            let anchor = [rect[0], rect[1]];
            let mut action = "none";
            let mut arg: Option<&str> = None;
            match key.as_str() {
                "search" => {
                    self.focus = true;
                }
                "category" => {
                    action = "category_menu";
                }
                "category_add" => {
                    action = "open_form";
                    arg = Some("create_category");
                }
                "add" => {
                    action = "header_menu";
                    arg = Some("add");
                }
                "manage" => {
                    action = "header_menu";
                    arg = Some("manage");
                }
                "submit" => {
                    action = "submit_form";
                }
                "cancel" | "back" => {
                    self.close_form();
                    action = "form_closed";
                }
                "retry" => {
                    action = "retry_refresh";
                }
                _ => {}
            }
            return json!({
                "consumed": true,
                "action": action,
                "key": key,
                "arg": arg,
                "anchor": anchor,
                "focus": self.focus,
                "redraw_bands": true,
                "redraw_viewports": false,
                "start_hover_timer": start_hover_timer,
            });
        }

        // 10. Clear focus and hit-test tiles
        self.focus = false;
        let hit_tile = self
            .tiles
            .iter()
            .find(|t| point_inside(mouse_x, mouse_y, t.box_rect))
            .cloned();
        if let Some(tile) = hit_tile {
            if event_type == "RIGHTMOUSE" || point_inside(mouse_x, mouse_y, tile.more_rect) {
                return json!({
                    "consumed": true,
                    "action": "asset_menu",
                    "asset_id": tile.asset_id,
                    "anchor": [tile.box_rect[0], tile.box_rect[1]],
                    "focus": self.focus,
                    "redraw_bands": redraw_bands,
                    "redraw_viewports": false,
                    "start_hover_timer": start_hover_timer,
                });
            }
            if !busy {
                if has_active_command {
                    return json!({
                        "consumed": true,
                        "action": "message",
                        "message": "Finish the current command before inserting an asset",
                        "focus": self.focus,
                        "redraw_bands": redraw_bands,
                        "redraw_viewports": false,
                        "start_hover_timer": start_hover_timer,
                    });
                }
                let (r, t) = self.set_hover(None, None, None, now);
                redraw_bands |= r;
                start_hover_timer |= t;
                self.drag = Some(DragState {
                    asset_id: tile.asset_id.clone(),
                    start: [mouse_x, mouse_y],
                    xy: [mouse_x, mouse_y],
                    moved: false,
                });
                return json!({
                    "consumed": true,
                    "action": "start_drag",
                    "asset_id": tile.asset_id,
                    "start": [mouse_x, mouse_y],
                    "start_drag_ghost": true,
                    "cursor": "MODAL_DEFAULT",
                    "focus": self.focus,
                    "hover_asset_id": self.hover_asset_id,
                    "hover_states": hover_states_json(&self.hover_states),
                    "tooltip_ready": self.tooltip_ready,
                    "tooltip_box": self.tooltip_box.map(rect_json),
                    "redraw_bands": redraw_bands,
                    "redraw_viewports": false,
                    "start_hover_timer": start_hover_timer,
                });
            }
            return json!({
                "consumed": true,
                "action": "none",
                "focus": self.focus,
                "redraw_bands": redraw_bands,
                "redraw_viewports": false,
                "start_hover_timer": start_hover_timer,
            });
        }

        json!({
            "consumed": true,
            "action": "none",
            "focus": self.focus,
            "redraw_bands": redraw_bands,
            "redraw_viewports": false,
            "start_hover_timer": start_hover_timer,
        })
    }

    /// Computes layout geometry and updates hit-test state for `_draw_panel`.
    #[allow(clippy::too_many_arguments)]
    pub fn plan_draw(
        &mut self,
        body: [f64; 4],
        panel_title: [f64; 4],
        region_xy: [f64; 2],
        scale: f64,
        loaded: bool,
        busy: bool,
        notice: &str,
        query_text: &str,
        form_text: &str,
        popup_open: bool,
        categories: &[CategoryEntry],
        assets: &[AssetEntry],
        store_layout: Option<&Value>,
    ) -> Option<Value> {
        let [bx0, by0, bx1, by1] = body;
        let [rx, ry] = region_xy;
        let s = scale;

        self.hits.clear();
        self.tiles.clear();
        let panel_box = [rx + bx0, ry + by0, rx + bx1, ry + panel_title[3]];
        self.panel_box = Some(panel_box);

        let add_rect = [
            bx1 - 62.0 * s,
            panel_title[1] + 4.0 * s,
            bx1 - 35.0 * s,
            panel_title[3] - 4.0 * s,
        ];
        let manage_rect = [
            bx1 - 32.0 * s,
            panel_title[1] + 4.0 * s,
            bx1 - 5.0 * s,
            panel_title[3] - 4.0 * s,
        ];
        self.hits
            .push(("add".to_string(), offset_rect(add_rect, rx, ry)));
        self.hits
            .push(("manage".to_string(), offset_rect(manage_rect, rx, ry)));

        if !loaded {
            return Some(json!({
                "mode": "error",
                "panel_box": rect_json(panel_box),
                "add_rect": rect_json(add_rect),
                "manage_rect": rect_json(manage_rect),
                "hover_control": self.hover_control,
            }));
        }

        let plan = store_layout?;
        let plan_scroll = plan.get("scroll")?.as_f64()?;
        if !plan_scroll.is_finite() {
            return None;
        }
        self.scroll = plan_scroll;
        self.tooltip_box = None;

        let parse_rect = |v: &Value| -> Option<[f64; 4]> {
            let arr = v.as_array()?;
            if arr.len() != 4 {
                return None;
            }
            let r = [
                arr[0].as_f64()?,
                arr[1].as_f64()?,
                arr[2].as_f64()?,
                arr[3].as_f64()?,
            ];
            if r.iter().all(|x| x.is_finite()) {
                Some(r)
            } else {
                None
            }
        };

        if let Some(ref form) = self.form {
            let editor = plan.get("editor")?;
            let back_rect = offset_rect(parse_rect(editor.get("back")?)?, bx0, by0);
            let title_rect = offset_rect(parse_rect(editor.get("title")?)?, bx0, by0);
            let head_rect = offset_rect(parse_rect(editor.get("head")?)?, bx0, by0);
            let cancel_rect = offset_rect(parse_rect(editor.get("cancel")?)?, bx0, by0);
            let submit_rect = offset_rect(parse_rect(editor.get("submit")?)?, bx0, by0);

            self.hits
                .push(("back".to_string(), offset_rect(back_rect, rx, ry)));
            self.hits
                .push(("cancel".to_string(), offset_rect(cancel_rect, rx, ry)));
            self.hits
                .push(("submit".to_string(), offset_rect(submit_rect, rx, ry)));

            let mode = form.mode;
            let mut paragraphs_top: Vec<Value> = Vec::new();
            if matches!(mode, FormMode::RemoveAsset | FormMode::DeleteCategory) {
                let target = if let Some(ref an) = form.asset_name {
                    an.clone()
                } else {
                    categories
                        .iter()
                        .find(|c| c.id == form.category)
                        .map(|c| c.name.clone())
                        .unwrap_or_default()
                };
                let is_asset = form.asset_id.is_some();
                let heading = if is_asset {
                    format!("Remove \u{201c}{target}\u{201d} from your library?")
                } else {
                    format!("Delete \u{201c}{target}\u{201d}?")
                };
                let body_copy = if is_asset {
                    "Existing model copies stay unchanged. This removes the library entry, not its stored geometry files."
                } else {
                    "Its assets will be kept and moved to Uncategorized."
                };
                paragraphs_top.push(json!({ "text": heading, "ink": true, "size": 11 }));
                paragraphs_top.push(json!({ "text": body_copy, "ink": false, "size": 10 }));
            } else if mode == FormMode::MoveAsset {
                let aname = form.asset_name.as_deref().unwrap_or("");
                paragraphs_top.push(json!({
                    "text": format!("Move \u{201c}{aname}\u{201d} to another category."),
                    "ink": true,
                    "size": 11,
                }));
            }

            let name_label = if matches!(mode, FormMode::CreateCategory | FormMode::RenameCategory)
            {
                "Category name"
            } else {
                "Asset name"
            };
            let name_display = if form_text.is_empty() {
                "Enter a name…"
            } else {
                form_text
            };
            let category_label = if mode == FormMode::MoveAsset {
                "Destination category"
            } else {
                "Save in category"
            };
            let cat_name = categories
                .iter()
                .find(|c| c.id == form.category)
                .map(|c| c.name.as_str())
                .unwrap_or("Uncategorized");
            let category_display = format!("{cat_name} ▾");

            return Some(json!({
                "mode": "form",
                "panel_box": rect_json(panel_box),
                "add_rect": rect_json(add_rect),
                "manage_rect": rect_json(manage_rect),
                "scroll": self.scroll,
                "hover_control": self.hover_control,
                "focus": self.focus,
                "form_title": mode.title(),
                "back_rect": rect_json(back_rect),
                "title_rect": rect_json(title_rect),
                "head_divider": rect_json([bx0, head_rect[1], bx1, head_rect[1] + s]),
                "body_start_y": head_rect[1] - 15.0 * s,
                "paragraphs_top": paragraphs_top,
                "show_name_field": mode.shows_name_field(),
                "name_label": name_label,
                "name_display": name_display,
                "show_category_field": mode.shows_category_field(),
                "category_label": category_label,
                "category_display": category_display,
                "show_category_add": mode.shows_category_add(),
                "footer_note": if mode.shows_category_add() {
                    Value::String("Save independent, reusable CAD geometry without changing your current model.".to_string())
                } else {
                    Value::Null
                },
                "footer_divider": rect_json([bx0, submit_rect[3] + 10.0 * s, bx1, submit_rect[3] + 11.0 * s]),
                "cancel_rect": rect_json(cancel_rect),
                "submit_rect": rect_json(submit_rect),
                "submit_label": mode.submit_label(),
                "submit_danger": mode.is_danger(),
                "submit_primary": !mode.is_danger(),
            }));
        }

        // Browse mode
        let search_rect = offset_rect(parse_rect(plan.get("search")?)?, bx0, by0);
        let category_rect = offset_rect(parse_rect(plan.get("category")?)?, bx0, by0);
        let category_add_rect = offset_rect(parse_rect(plan.get("category_add")?)?, bx0, by0);
        let overview_rect = offset_rect(parse_rect(plan.get("overview")?)?, bx0, by0);
        let clip_rect = offset_rect(parse_rect(plan.get("grid")?)?, bx0, by0);
        let footer_rect = offset_rect(parse_rect(plan.get("footer")?)?, bx0, by0);

        self.hits
            .push(("search".to_string(), offset_rect(search_rect, rx, ry)));
        self.hits
            .push(("category".to_string(), offset_rect(category_rect, rx, ry)));
        self.hits.push((
            "category_add".to_string(),
            offset_rect(category_add_rect, rx, ry),
        ));

        let cat_label = self
            .category
            .as_deref()
            .and_then(|cid| categories.iter().find(|c| c.id == cid))
            .map(|c| c.name.as_str())
            .unwrap_or("All assets");

        let hover_frames = plan.get("hover_frames")?.as_array()?;
        let tiles_in = plan.get("tiles")?.as_array()?;
        let mut tiles_out: Vec<Value> = Vec::with_capacity(tiles_in.len());

        for tile in tiles_in {
            let index = tile.get("index")?.as_u64()? as usize;
            let asset = assets.get(index)?;
            let frame_idx = *self.hover_states.get(&asset.id).unwrap_or(&0) as usize;
            let frame = hover_frames
                .get(frame_idx)
                .or_else(|| hover_frames.first())?;
            let weight = frame.get("weight")?.as_f64()?;
            let lift = frame.get("lift")?.as_f64()?;
            let slide = frame.get("slide")?.as_f64()?;
            if !weight.is_finite() || !lift.is_finite() || !slide.is_finite() {
                return None;
            }

            let raw_box = parse_rect(tile.get("box")?)?;
            let raw_art_in = parse_rect(tile.get("art")?)?;
            let raw_name = parse_rect(tile.get("name")?)?;
            let raw_more = parse_rect(tile.get("more")?)?;

            let card = offset_rect(raw_box, bx0, by0 + lift);
            let raw_art = offset_rect(raw_art_in, bx0, by0 + lift);
            let art = [raw_art[0] + s, raw_art[1], raw_art[2] - s, raw_art[3] - s];
            let inset = 4.0 * s;
            let thumb_rect = [
                raw_art[0] + inset,
                raw_art[1] + inset,
                raw_art[2] - inset,
                raw_art[3] - inset,
            ];
            let name_rect = offset_rect(raw_name, bx0, by0 + lift);
            let more_rect = offset_rect(raw_more, bx0, by0 + lift);

            let shadow_rects: Vec<Value> = if weight > 0.0 {
                [(6.0, 0.018), (4.0, 0.028), (2.0, 0.045)]
                    .iter()
                    .map(|&(spread, alpha)| {
                        json!({
                            "rect": [
                                card[0] - spread * s,
                                card[1] - (spread + 2.0) * s,
                                card[2] + spread * s,
                                card[3] + (spread - 2.0) * s,
                            ],
                            "radius": (7.0 + spread) * s,
                            "alpha": alpha * weight,
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };

            let step = 18.0 * s;
            let mut grid_v: Vec<f64> = Vec::new();
            let mut grid_h: Vec<Value> = Vec::new();
            if step > 0.0 {
                let mut gx = art[0] + step;
                while gx < art[2] - 6.0 * s {
                    grid_v.push(gx);
                    gx += step;
                }
                let mut gy = art[1] + step;
                while gy < art[3] - s {
                    let corner = if gy > art[3] - 6.0 * s { 6.0 * s } else { 0.0 };
                    grid_h.push(json!([gy, corner]));
                    gy += step;
                }
            }

            let overlay_rect = [art[0], art[1] - slide, art[2], art[1] + 24.0 * s - slide];
            let overlay_strips: Vec<Value> = if weight > 0.0 {
                (0..12)
                    .map(|strip| {
                        let y0 = overlay_rect[1] + (strip as f64) * 2.0 * s;
                        let alpha = 0.82 * weight * (1.0 - (strip as f64) / 12.0);
                        json!([y0, y0 + 2.0 * s, alpha])
                    })
                    .collect()
            } else {
                Vec::new()
            };

            let base_hit = offset_rect(raw_box, bx0, by0);
            let clipped_hit = [
                base_hit[0],
                base_hit[1].max(clip_rect[1]),
                base_hit[2],
                base_hit[3].min(clip_rect[3]),
            ];
            let window_hit = offset_rect(clipped_hit, rx, ry);
            let window_more = offset_rect(more_rect, rx, ry);

            self.tiles.push(TileHit {
                asset_id: asset.id.clone(),
                box_rect: window_hit,
                more_rect: window_more,
            });

            tiles_out.push(json!({
                "index": index,
                "asset_id": asset.id,
                "weight": weight,
                "card": rect_json(card),
                "art": rect_json(art),
                "thumb_rect": rect_json(thumb_rect),
                "name_rect": rect_json(name_rect),
                "more_rect": rect_json(more_rect),
                "shadow_rects": shadow_rects,
                "grid_v": grid_v,
                "grid_h": grid_h,
                "overlay_rect": rect_json(overlay_rect),
                "overlay_strips": overlay_strips,
                "window_hit": rect_json(window_hit),
                "window_more": rect_json(window_more),
            }));
        }

        let show_tooltip = self.hover_asset_id.is_some()
            && self.tooltip_ready
            && self.drag.is_none()
            && self.form.is_none()
            && !popup_open;

        let mut hits_map = Map::new();
        for (k, r) in &self.hits {
            hits_map.insert(k.clone(), rect_json(*r));
        }

        Some(json!({
            "mode": "browse",
            "panel_box": rect_json(panel_box),
            "add_rect": rect_json(add_rect),
            "manage_rect": rect_json(manage_rect),
            "scroll": self.scroll,
            "hover_control": self.hover_control,
            "focus": self.focus,
            "search_rect": rect_json(search_rect),
            "search_text": if query_text.is_empty() { "Search your library…" } else { query_text },
            "category_rect": rect_json(category_rect),
            "category_text": format!("{cat_label} ▾"),
            "category_add_rect": rect_json(category_add_rect),
            "overview_rect": rect_json(overview_rect),
            "overview_text": format!("Your assets · {}", assets.len()),
            "empty_rect": if assets.is_empty() {
                rect_json([bx0 + 9.0 * s, by1 - 175.0 * s, bx1 - 9.0 * s, by1 - 125.0 * s])
            } else {
                Value::Null
            },
            "clip_rect": rect_json(clip_rect),
            "footer_rect": rect_json(footer_rect),
            "footer_text": if busy { "Working…" } else { notice },
            "tiles": tiles_out,
            "hits": Value::Object(hits_map),
            "show_tooltip": show_tooltip,
            "hover_mouse": self.hover_mouse,
        }))
    }

    pub fn snapshot(&self) -> Value {
        let mut hits_map = Map::new();
        for (k, r) in &self.hits {
            hits_map.insert(k.clone(), rect_json(*r));
        }
        let tiles_val: Vec<Value> = self
            .tiles
            .iter()
            .map(|t| {
                json!({
                    "asset_id": t.asset_id,
                    "box_rect": rect_json(t.box_rect),
                    "more_rect": rect_json(t.more_rect),
                })
            })
            .collect();
        json!({
            "focus": self.focus,
            "scroll": self.scroll,
            "category": self.category,
            "hover_asset_id": self.hover_asset_id,
            "hover_bounds": self.hover_bounds.map(rect_json),
            "hover_control": self.hover_control,
            "hover_states": hover_states_json(&self.hover_states),
            "hover_mouse": self.hover_mouse,
            "hover_since": self.hover_since,
            "tooltip_ready": self.tooltip_ready,
            "tooltip_box": self.tooltip_box.map(rect_json),
            "drag": self.drag.as_ref().map(|d| json!({
                "asset_id": d.asset_id,
                "start": d.start,
                "xy": d.xy,
                "moved": d.moved,
            })),
            "form": self.form.as_ref().map(|f| json!({
                "mode": f.mode.as_str(),
                "asset_id": f.asset_id,
                "asset_name": f.asset_name,
                "source": f.source,
                "category": f.category,
                "has_return_to": f.return_to.is_some(),
            })),
            "panel_box": self.panel_box.map(rect_json),
            "hits": Value::Object(hits_map),
            "tiles": tiles_val,
        })
    }
}
