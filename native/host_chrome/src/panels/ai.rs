// SPDX-License-Identifier: GPL-3.0-or-later
//! The AI Assistant panel: the conversation, the message box and Send, the approval
//! card of a proposed document change (Approve / Decline), and the settings (provider,
//! model, endpoint, the NAME of the key's environment variable, and the consent that
//! lets the assistant read the document and propose changes).
//!
//! The panel's state ([`AiPanel`]) is the host's. Clicks return [`Action`]s; the ones
//! that only change this panel ([`AiPanel::apply`]) are applied by the host with one
//! call, the rest (Send, Approve/Decline, Save settings) are the host's to run. Typed
//! keys go to [`AiPanel::key`] while a field has the focus.
//!
//! OURS: the layout (settings above, conversation, card and message box at the
//! bottom); the caret stays at the end of the focused field.

use crate::panels::dialog::DialogKey;
use crate::text_box::{TextBox, TextKey, TextOutcome};
use crate::{rgba, Action, Chrome, ChromeState, Measure, Rect, Target};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};

/// A text field of the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiField {
    Message,
    Model,
    Endpoint,
    CredentialEnv,
}

/// What a key did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiKey {
    /// No field has the focus.
    Ignored,
    Used,
    /// Enter in the message box: send it.
    Send,
}

/// The AI panel's state, owned by the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AiPanel {
    /// `(role, text)`: role "user", "assistant" or "status".
    pub lines: Vec<(String, String)>,
    pub message: String,
    pub focus: Option<AiField>,
    /// A turn is in flight (Send is disabled).
    pub busy: bool,
    /// The proposed change awaiting the person ("Approve AI change: ...").
    pub review: Option<String>,
    pub settings_open: bool,
    /// `(id, label)` the host offers, and the chosen index.
    pub providers: Vec<(String, String)>,
    pub provider: usize,
    pub model: String,
    pub endpoint: String,
    pub credential_env: String,
    /// Whether `credential_env` is set in the environment (never its value).
    pub key_present: bool,
    /// Consent: the assistant may read the document and propose changes.
    pub include_document: bool,
    /// The last result line.
    pub status: String,
    /// Discovered model ids (the provider's models endpoint) and the discovery line.
    pub models: Vec<String>,
    pub discovery: String,
    pub discovering: bool,
    /// Allow unencrypted remote HTTP (draft until Save).
    pub allow_insecure: bool,
    /// OpenAI-compatible: prefer shorter reasoning (draft until Save).
    pub short_reasoning: bool,
    /// Build on: requested modeling batches run without a review card.
    pub building: bool,
    /// The focused field's editor (caret, selection); its text is written back to
    /// the field on every edit.
    pub edit: TextBox,
    /// Transcript lines scrolled up from the newest (wheel over the panel).
    pub scroll: usize,
}

impl AiPanel {
    fn field(&mut self, f: AiField) -> &mut String {
        match f {
            AiField::Message => &mut self.message,
            AiField::Model => &mut self.model,
            AiField::Endpoint => &mut self.endpoint,
            AiField::CredentialEnv => &mut self.credential_env,
        }
    }

    /// Applies an action that only changes this panel. False: not one of those.
    pub fn apply(&mut self, a: &Action) -> bool {
        match a {
            Action::AiFocus(f) => {
                self.focus = *f;
                if let Some(f) = *f {
                    let text = self.field(f).clone();
                    self.edit = TextBox::new(&text, f == AiField::Message, Some(8000));
                }
            }
            // Closing discards the edits: the host's (AiCancelSettings).
            Action::AiToggleSettings if !self.settings_open => {
                self.settings_open = true;
                self.focus = None;
            }
            Action::AiNextProvider if !self.providers.is_empty() => {
                self.provider = (self.provider + 1) % self.providers.len();
            }
            Action::AiToggleConsent => self.include_document = !self.include_document,
            Action::AiToggleInsecure => self.allow_insecure = !self.allow_insecure,
            Action::AiToggleReasoning => self.short_reasoning = !self.short_reasoning,
            _ => return false,
        }
        true
    }

    /// A key while a field has the focus.
    pub fn key(&mut self, key: &DialogKey) -> AiKey {
        let Some(f) = self.focus else {
            return AiKey::Ignored;
        };
        let k = match key {
            DialogKey::Escape => {
                self.focus = None;
                return AiKey::Used;
            }
            DialogKey::Enter if f == AiField::Message => return AiKey::Send,
            DialogKey::Enter => {
                self.focus = None;
                return AiKey::Used;
            }
            DialogKey::Backspace => TextKey::Backspace,
            DialogKey::Delete => TextKey::Delete,
            DialogKey::Left => TextKey::Left { shift: false },
            DialogKey::Right => TextKey::Right { shift: false },
            DialogKey::Home => TextKey::Home { shift: false },
            DialogKey::End => TextKey::End { shift: false },
            DialogKey::Char(c) => TextKey::Char(*c),
            _ => return AiKey::Used,
        };
        self.text_key(k);
        AiKey::Used
    }

    /// An editing key for the focused field (mid-text, Shift-selection, Ctrl+A/C/X/V).
    /// Some(text): put it on the clipboard. None also when no field has the focus.
    pub fn text_key(&mut self, k: TextKey) -> Option<String> {
        let f = self.focus?;
        if self.edit.text() != *self.field(f) {
            let text = self.field(f).clone();
            self.edit = TextBox::new(&text, f == AiField::Message, Some(8000));
        }
        let out = self.edit.key(k);
        *self.field(f) = self.edit.text();
        match out {
            TextOutcome::Copy(s) => Some(s),
            _ => None,
        }
    }

    /// The field's text with a `|` caret where the editor's caret is (settings rows).
    fn with_caret(&self, f: AiField, v: &str) -> String {
        if self.focus != Some(f) {
            return v.to_string();
        }
        let k = if self.edit.text() == v {
            self.edit.caret()
        } else {
            v.chars().count()
        };
        let mut out: String = v.chars().take(k).collect();
        out.push('|');
        out.extend(v.chars().skip(k));
        out
    }
}

const PAD: f64 = 11.0; // OURS (Display panel pad)
const ROW: f64 = 26.0; // OURS
const GAP: f64 = 6.0; // OURS
const LINE: f64 = 16.0; // OURS

impl Chrome {
    /// The AI panel as today's `_draw_ai_panel` (ui.py): title with the Build switch,
    /// the connection chip, the rounded transcript (bubbles, or the hint when empty),
    /// the composer, Send / New Chat / Settings and the status line, on
    /// `ai_assistant.panel_layout` boxes and ui_core `ai_panel` chrome metrics.
    pub(crate) fn draw_ai(
        &self,
        l: &mut DrawList,
        body: Rect,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        use narwhal_ui_core::ai_panel as ap;
        let p = &state.ai;
        if p.settings_open {
            return self.draw_ai_settings(l, body, state, measure, hits);
        }
        let (t, s) = (state.theme, state.scale);
        let lay = panel_layout(body, s);
        let fs = 11.0 * s;
        let ink = rgba(t, "TEXT");
        let muted = rgba(t, "TEXT_MUTED");
        let blue = rgba(t, "ACCENT");
        let status_code = if p.review.is_some() {
            ap::AI_STATUS_AWAITING_REVIEW
        } else if p.busy {
            ap::AI_STATUS_SENDING
        } else if !p.model.is_empty() {
            ap::AI_STATUS_CONNECTED
        } else {
            ap::AI_STATUS_OTHER
        };
        let chrome = ap::eval_panel_chrome(ap::PanelChromeInput {
            scale: s,
            title_rect: lay.title,
            mode_rect: lay.mode,
            connection_rect: lay.connection,
            input_rect: lay.input,
            status_rect: lay.status,
            transcript_width: lay.transcript[2] - lay.transcript[0],
            region_x: 0.0,
            region_y: 0.0,
            has_settings_rect: false,
            settings_rect: [0.0; 4],
            window_w: 0.0,
            window_h: 0.0,
            fallback_dx: 0.0,
            fallback_dy: 0.0,
            building: p.building,
            has_error: false,
            ai_status: status_code,
            has_action_pending: p.review.is_some(),
        });
        if chrome.title_visible {
            let title = lay.title;
            let heading = head_fit("AI Assistant", chrome.heading_width, fs + s, measure);
            l.text(
                title[0],
                title[1] + 2.0 * s,
                fs + s,
                0,
                ink,
                heading.as_bytes(),
            )?;
            if chrome.mode_visible {
                let m = lay.mode;
                let px = fs - s;
                let lw = measure("Build", px);
                let lx1 = chrome.switch_left - 4.0 * s;
                l.text(
                    (m[0] + lx1 - lw) / 2.0,
                    (m[1] + m[3]) / 2.0 - 0.36 * px,
                    px,
                    0,
                    if p.building { ink } else { muted },
                    b"Build",
                )?;
                let cy = chrome.switch_cy;
                crate::round_rect(
                    l,
                    [chrome.switch_left, cy - 5.0 * s, m[2], cy + 5.0 * s],
                    5.0 * s,
                    if p.building { blue } else { rgba(t, "BORDER") },
                    None,
                )?;
                crate::round_rect(
                    l,
                    [
                        chrome.thumb_x,
                        cy - 4.0 * s,
                        chrome.thumb_x + 8.0 * s,
                        cy + 4.0 * s,
                    ],
                    4.0 * s,
                    rgba(t, "BAR_TEXT_STRONG"),
                    None,
                )?;
                hits.push((m, Target::AiBuild));
            }
        }
        if chrome.connection_visible {
            let c = lay.connection;
            crate::round_rect(l, c, 6.0 * s, rgba(t, "LIST_BG"), Some(rgba(t, "BORDER")))?;
            let (dx, dy) = (chrome.connection_dot_x, chrome.connection_dot_y);
            crate::round_rect(
                l,
                [dx, dy, dx + 7.0 * s, dy + 7.0 * s],
                3.5 * s,
                if p.model.is_empty() { muted } else { blue },
                None,
            )?;
            // ai_assistant.connection_label
            let label = if p.model.is_empty() {
                "Choose a model in Settings"
            } else {
                "Ready to send"
            };
            let label = head_fit(label, chrome.connection_text_w, fs - s, measure);
            l.text(
                chrome.connection_text_x,
                c[1] + 8.0 * s,
                fs - s,
                0,
                muted,
                label.as_bytes(),
            )?;
        }
        let tr = lay.transcript;
        if tr[3] > tr[1] {
            if let Some(card) = &p.review {
                self.draw_ai_review(l, tr, card, state, measure, hits)?;
            } else {
                self.draw_ai_transcript(l, tr, state, measure)?;
            }
        }
        if chrome.input_visible {
            let ib = lay.input;
            let focused = p.focus == Some(AiField::Message);
            crate::round_rect(
                l,
                ib,
                7.0 * s,
                rgba(t, "FIELD_BG"),
                Some(if focused {
                    blue
                } else {
                    rgba(t, "BORDER_STRONG")
                }),
            )?;
            hits.push((ib, Target::AiField(AiField::Message)));
            let shown = if focused && p.edit.text() == p.message {
                p.edit.clone()
            } else {
                TextBox::new(&p.message, true, None)
            };
            let room = ib[2] - ib[0] - 16.0 * s;
            let start = shown.scroll_start(room, fs, measure);
            let shown = shown.view(start);
            l.clip_push(
                ib[0] as i32,
                ib[1] as i32,
                (ib[2] - ib[0]) as i32,
                (ib[3] - ib[1]) as i32,
            )?;
            crate::text_box::draw(
                l,
                &shown,
                ib[0] + 8.0 * s,
                ib[3] - 8.0 * s - 16.72 * s + 3.0 * s,
                fs,
                focused,
                "Type a message...",
                t,
                measure,
            )?;
            l.clip_pop()?;
        }
        for (k, b) in lay.buttons.iter().enumerate() {
            if b[3] - b[1] < 20.0 * s {
                continue;
            }
            let send = k == 0;
            let (label, target) = match k {
                0 if chrome.send_is_cancel => ("Cancel", Target::AiSend),
                0 => ("Send", Target::AiSend),
                1 => ("New Chat", Target::AiNewChat),
                _ => ("Settings", Target::AiSettings),
            };
            let hover = self.hover.as_ref() == Some(&target);
            let fill = if send {
                blue
            } else if hover {
                rgba(t, "TOOL_HOVER")
            } else {
                rgba(t, "CHIP_BG")
            };
            let edge = if send { blue } else { rgba(t, "BORDER") };
            crate::round_rect(l, *b, 6.0 * s, fill, Some(edge))?;
            let w = measure(label, fs);
            let ink2 = if send {
                rgba(t, "BAR_TEXT_STRONG")
            } else {
                ink
            };
            l.text(
                (b[0] + b[2] - w) / 2.0,
                (b[1] + b[3]) / 2.0 - 0.36 * fs,
                fs,
                0,
                ink2,
                label.as_bytes(),
            )?;
            hits.push((*b, target));
        }
        let st = lay.status;
        let msg = if p.status.is_empty() {
            status_message(chrome.status_text_key).to_string()
        } else {
            p.status.clone()
        };
        let lines = wrap_words(&msg, st[2] - st[0], fs - s, measure);
        for (i, line) in lines
            .iter()
            .take(chrome.status_max_lines as usize)
            .enumerate()
        {
            let y = st[3] - (i + 1) as f64 * 12.0 * s;
            l.text(st[0], y, fs - s, 0, muted, line.as_bytes())?;
        }
        Ok(())
    }

    /// `_draw_ai_transcript`: the canvas, the empty hint, or role bubbles with their
    /// "You" / "AI · unverified" meta rows (ui_core `layout_transcript`).
    fn draw_ai_transcript(
        &self,
        l: &mut DrawList,
        rect: Rect,
        state: &ChromeState,
        measure: &mut Measure,
    ) -> Result<(), DrawListError> {
        use narwhal_ui_core::ai_panel as ap;
        let (t, s) = (state.theme, state.scale);
        let p = &state.ai;
        let dark = t == narwhal_ui_core::theme::ThemeId::Dark;
        let pal = |k: &str| palette(dark, k);
        let fs = 11.0 * s;
        let blue = rgba(t, "ACCENT");
        let ink = rgba(t, "TEXT_STRONG");
        crate::round_rect(l, rect, 8.0 * s, pal("canvas"), Some(rgba(t, "BORDER")))?;
        l.clip_push(
            (rect[0] + 1.0) as i32,
            (rect[1] + 1.0) as i32,
            (rect[2] - rect[0] - 2.0).max(0.0) as i32,
            (rect[3] - rect[1] - 2.0).max(0.0) as i32,
        )?;
        let width = (rect[2] - rect[0]).max(1.0);
        if p.lines.is_empty() {
            let hint = "Describe a design to build, or ask about selected objects.";
            let lines = wrap_words(hint, (width - 20.0 * s).max(1.0), fs, measure);
            for (i, line) in lines.iter().enumerate() {
                let y = rect[3] - (25.0 + 17.0 * i as f64) * s;
                l.text(
                    rect[0] + 10.0 * s,
                    y,
                    fs,
                    0,
                    rgba(t, "TEXT_MUTED"),
                    line.as_bytes(),
                )?;
            }
            self.ai_max.set(0);
            return l.clip_pop();
        }
        let (wn, ws) = ap::transcript_wrap_widths(width, s);
        let mut wrapped = Vec::new();
        let mut items = Vec::new();
        for (role, text) in &p.lines {
            let code = match role.as_str() {
                "user" => ap::ROLE_USER,
                "assistant" => ap::ROLE_ASSISTANT,
                _ => ap::ROLE_STATUS,
            };
            let w = if code == ap::ROLE_STATUS { ws } else { wn };
            let lines = wrap_words_keep(text, w, fs, measure);
            let widest = lines.iter().map(|x| measure(x, fs)).fold(0.0, f64::max);
            items.push(ap::TranscriptItemIn {
                role: code,
                line_count: lines.len().max(1) as u32,
                max_line_width: widest,
            });
            wrapped.push(lines);
        }
        let Some((out, total)) = ap::layout_transcript(width, s, &items) else {
            return l.clip_pop();
        };
        // Newest at the bottom; the wheel scrolls up by transcript lines (16.72 px).
        let height = rect[3] - rect[1];
        let max_off = (total - height).max(0.0);
        let step = 16.72 * s;
        self.ai_max.set((max_off / step).ceil() as usize);
        let up = (p.scroll as f64 * step).min(max_off);
        // Content y runs down from the top; content y = 0 sits at `origin`.
        let origin = rect[3] + max_off - up;
        for (item, lines) in out.iter().zip(&wrapped) {
            let b = [
                rect[0] + item.bubble[0],
                origin - item.bubble[3],
                rect[0] + item.bubble[2],
                origin - item.bubble[1],
            ];
            let top = origin - item.top;
            if b[3] < rect[1] || top - 20.0 * s > rect[3] {
                continue;
            }
            let status = item.role == ap::ROLE_STATUS;
            let user = item.role == ap::ROLE_USER;
            let tone = if status {
                "notice"
            } else if user {
                "user"
            } else {
                "assistant"
            };
            let radius = if status { 6.0 } else { 10.0 } * s;
            let border = pal(&format!("{tone}_border"));
            crate::round_rect(l, b, radius, pal(tone), Some(border))?;
            if !status {
                let edge = if user { b[2] - 3.0 * s } else { b[0] };
                l.rect([edge, b[1] + 7.0 * s, edge + 3.0 * s, b[3] - 7.0 * s], blue)?;
                let left = rect[0] + item.left;
                let ax = if user {
                    left + item.width - 20.0 * s
                } else {
                    left
                };
                let avatar = [ax, top - 20.0 * s, ax + 20.0 * s, top];
                crate::round_rect(l, avatar, 7.0 * s, pal("meta_bg"), Some(pal("user_border")))?;
                let (glyph, label) = if user {
                    ("Y", "You")
                } else {
                    ("AI", "AI \u{b7} unverified")
                };
                let gx = (avatar[0] + avatar[2] - measure(glyph, 10.0 * s)) / 2.0;
                l.text(gx, top - 14.0 * s, 10.0 * s, 0, blue, glyph.as_bytes())?;
                let lx = if user {
                    ax - 6.0 * s - measure(label, 10.0 * s)
                } else {
                    avatar[2] + 6.0 * s
                };
                l.text(
                    lx,
                    top - 14.0 * s,
                    10.0 * s,
                    0,
                    pal("meta"),
                    label.as_bytes(),
                )?;
            }
            let colour = if status { rgba(t, "TEXT_MUTED") } else { ink };
            for (i, line) in lines.iter().enumerate() {
                let base = b[3] - item.padding - (i + 1) as f64 * item.line_h + 3.0 * s;
                l.text(b[0] + item.padding, base, fs, 0, colour, line.as_bytes())?;
            }
        }
        l.clip_pop()?;
        if max_off > 0.0 {
            let th = (height * height / total).max(18.0 * s).min(height);
            let pos = (max_off - up) / max_off;
            let y1 = rect[3] - pos * (height - th);
            let thumb = [rect[2] - 5.0 * s, y1 - th, rect[2] - 2.0 * s, y1];
            crate::round_rect(l, thumb, 1.5 * s, rgba(t, "BORDER_STRONG"), None)?;
        }
        Ok(())
    }

    /// `_ai_draw_action_review`: the pending change in an accent-edged box with
    /// "Approve once" and "Reject".
    fn draw_ai_review(
        &self,
        l: &mut DrawList,
        rect: Rect,
        card: &str,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let fs = 11.0 * s;
        crate::round_rect(
            l,
            rect,
            7.0 * s,
            rgba(t, "FIELD_BG"),
            Some(rgba(t, "ACCENT")),
        )?;
        let bw = ((rect[2] - rect[0] - 30.0 * s) / 2.0).max(0.0);
        let by = rect[1] + 10.0 * s;
        let approve = [
            rect[0] + 10.0 * s,
            by,
            rect[0] + 10.0 * s + bw,
            by + 26.0 * s,
        ];
        let reject = [approve[2] + 10.0 * s, by, rect[2] - 10.0 * s, by + 26.0 * s];
        l.clip_push(
            rect[0] as i32,
            rect[1] as i32,
            (rect[2] - rect[0]) as i32,
            (rect[3] - rect[1]) as i32,
        )?;
        let lines = wrap_words_keep(card, rect[2] - rect[0] - 20.0 * s, fs, measure);
        for (i, line) in lines.iter().enumerate() {
            let y = rect[3] - 10.0 * s - (i + 1) as f64 * 16.0 * s;
            if y < reject[3] + 4.0 * s {
                break;
            }
            l.text(
                rect[0] + 10.0 * s,
                y,
                fs,
                0,
                rgba(t, "TEXT"),
                line.as_bytes(),
            )?;
        }
        for (b, label, target) in [
            (approve, "Approve once", Target::AiDecide(true)),
            (reject, "Reject", Target::AiDecide(false)),
        ] {
            let hover = self.hover.as_ref() == Some(&target);
            let edge = rgba(t, if hover { "ACCENT" } else { "BORDER_STRONG" });
            crate::round_rect(l, b, 5.0 * s, rgba(t, "CHIP_BG"), Some(edge))?;
            let w = measure(label, fs);
            let y = (b[1] + b[3]) / 2.0 - 0.36 * fs;
            l.text(
                (b[0] + b[2] - w) / 2.0,
                y,
                fs,
                0,
                rgba(t, "TEXT"),
                label.as_bytes(),
            )?;
            hits.push((b, target));
        }
        l.clip_pop()
    }

    /// The settings view (OURS: inline in the panel; today opens a settings popup).
    fn draw_ai_settings(
        &self,
        l: &mut DrawList,
        body: Rect,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let p = &state.ai;
        let font = 12.0 * s;
        let (pad, row, gap) = (PAD * s, ROW * s, GAP * s);
        let x0 = body[0] + pad;
        let x1 = (body[2] - pad).max(x0);
        let mid = |b: Rect| (b[1] + b[3]) / 2.0 - font * 0.35;
        let mut boxed =
            |l: &mut DrawList, b: Rect, text: &str, target: Target, edge: &str, muted: bool| {
                let hover = self.hover.as_ref() == Some(&target);
                l.rect(b, rgba(t, edge))?;
                l.rect(
                    [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0],
                    rgba(t, if hover { "TOOL_HOVER" } else { "FIELD_BG" }),
                )?;
                l.clip_push(
                    b[0] as i32,
                    b[1] as i32,
                    (b[2] - b[0]).max(0.0) as i32,
                    (b[3] - b[1]).max(0.0) as i32,
                )?;
                l.text(
                    b[0] + 6.0 * s,
                    mid(b),
                    font,
                    0,
                    rgba(t, if muted { "TEXT_MUTED" } else { "TEXT" }),
                    text.as_bytes(),
                )?;
                l.clip_pop()?;
                hits.push((b, target));
                Ok::<(), DrawListError>(())
            };
        let edge = |f: AiField| {
            if p.focus == Some(f) {
                "ACCENT"
            } else {
                "BORDER"
            }
        };
        let caret = |f: AiField, v: &str| p.with_caret(f, v);
        // Top: the Build switch and the mode line (Python title-row switch and
        // ui_core status_messages), then the settings when open.
        let mut y = body[3] - pad;
        let sw = 70.0 * s;
        boxed(
            l,
            [x0, y - row, x0 + sw, y],
            if p.building {
                "Build: on"
            } else {
                "Build: off"
            },
            Target::AiBuild,
            if p.building { "ACCENT" } else { "BORDER" },
            false,
        )?;
        let mode = if p.building {
            "Build on \u{00b7} requested modeling steps run automatically"
        } else {
            "Review mode \u{00b7} approve each modeling batch before it runs"
        };
        y -= row + gap / 2.0;
        // The mode line under the switch, wrapped to the panel.
        for line in wrap_words(mode, x1 - x0, 10.0 * s, measure).iter().take(2) {
            y -= 13.0 * s;
            l.text(x0, y, 10.0 * s, 0, rgba(t, "TEXT_MUTED"), line.as_bytes())?;
        }
        y -= gap;
        if p.settings_open {
            let prov = p.providers.get(p.provider).map_or("?", |(_, n)| n.as_str());
            boxed(
                l,
                [x0, y - row, x1, y],
                &format!("Provider: {prov}"),
                Target::AiProvider,
                "BORDER",
                false,
            )?;
            y -= row + gap;
            let field = |l: &mut DrawList,
                         y: &mut f64,
                         f: AiField,
                         name: &str,
                         v: &str,
                         boxed: &mut dyn FnMut(
                &mut DrawList,
                Rect,
                &str,
                Target,
                &str,
                bool,
            ) -> Result<(), DrawListError>| {
                boxed(
                    l,
                    [x0, *y - row, x1, *y],
                    &format!("{name}: {}", caret(f, v)),
                    Target::AiField(f),
                    edge(f),
                    false,
                )?;
                *y -= row + gap;
                Ok::<(), DrawListError>(())
            };
            field(
                l,
                &mut y,
                AiField::Endpoint,
                "Endpoint",
                &p.endpoint,
                &mut boxed,
            )?;
            // Model card: Refresh models + the discovery line, the discovered list, the
            // manual ID (Python ai_settings_popup ORDER).
            // Narrow panel (Python NARROW_INNER): the discovery line goes under the
            // Refresh button.
            boxed(
                l,
                [x0, y - row, x1, y],
                if p.discovering {
                    "Refreshing\u{2026}"
                } else {
                    "Refresh models"
                },
                Target::AiRefresh,
                "BORDER",
                false,
            )?;
            y -= row + gap;
            let line = if p.discovery.is_empty() {
                "Refresh to discover models."
            } else {
                p.discovery.as_str()
            };
            let fitted = head_fit(line, x1 - x0, 10.0 * s, measure);
            l.text(
                x0,
                y - 11.0 * s,
                10.0 * s,
                0,
                rgba(t, "TEXT_MUTED"),
                fitted.as_bytes(),
            )?;
            y -= 14.0 * s + gap;
            let avail = if p.models.is_empty() {
                "No models discovered \u{2014} enter an ID below"
            } else {
                "Choose a discovered model"
            };
            let ab = [x0, y - row, x1, y];
            boxed(
                l,
                ab,
                avail,
                Target::AiModels,
                "BORDER",
                p.models.is_empty(),
            )?;
            self.ai_models_anchor.set(Some(ab));
            y -= row + gap;
            field(l, &mut y, AiField::Model, "Model", &p.model, &mut boxed)?;
            let compatible = p
                .providers
                .get(p.provider)
                .is_some_and(|(id, _)| id == "openai_compatible");
            if compatible {
                let tick = if p.short_reasoning { "[x]" } else { "[ ]" };
                boxed(
                    l,
                    [x0, y - row, x1, y],
                    &format!("{tick} Prefer shorter reasoning"),
                    Target::AiReasoning,
                    "BORDER",
                    false,
                )?;
                y -= row + gap;
            }
            field(
                l,
                &mut y,
                AiField::CredentialEnv,
                "Key variable",
                &p.credential_env,
                &mut boxed,
            )?;
            let tick = if p.allow_insecure { "[x]" } else { "[ ]" };
            boxed(
                l,
                [x0, y - row, x1, y],
                &format!("{tick} Allow unencrypted remote HTTP"),
                Target::AiInsecure,
                "BORDER",
                false,
            )?;
            y -= row + gap;
            let key = if p.key_present {
                "API key: set in the environment"
            } else {
                "API key: variable not set"
            };
            l.text(
                x0,
                y - 12.0 * s,
                11.0 * s,
                0,
                rgba(t, "TEXT_MUTED"),
                key.as_bytes(),
            )?;
            y -= LINE * s + gap;
            let tick = if p.include_document { "[x]" } else { "[ ]" };
            boxed(
                l,
                [x0, y - row, x1, y],
                &format!("{tick} Let the assistant read the document and propose changes"),
                Target::AiConsent,
                "BORDER",
                false,
            )?;
            y -= row + gap;
            // Cancel | Save settings (the Python settings popup's footer order).
            let mid_x = x0 + ((x1 - x0) / 3.0).round();
            boxed(
                l,
                [x0, y - row, mid_x - gap / 2.0, y],
                "Cancel",
                Target::AiCancel,
                "BORDER",
                false,
            )?;
            boxed(
                l,
                [mid_x + gap / 2.0, y - row, x1, y],
                "Save settings",
                Target::AiSave,
                "ACCENT",
                false,
            )?;
            y -= row + gap;
        }
        if !p.status.is_empty() {
            l.text(
                x0,
                y - 12.0 * s,
                11.0 * s,
                0,
                rgba(t, "TEXT_MUTED"),
                p.status.as_bytes(),
            )?;
            y -= LINE * s + gap;
        }
        // Bottom up: the Python app's button row -- Send (Cancel while a turn is in
        // flight), New Chat, Settings, three equal buttons -- then the message box.
        let mut b = body[1] + pad;
        let bw = ((x1 - x0 - 2.0 * gap) / 3.0).max(0.0);
        let settings = if p.settings_open {
            "Close settings"
        } else {
            "Settings"
        };
        for (k, (label, target, edge, muted)) in [
            (
                if p.busy { "Cancel" } else { "Send" },
                Target::AiSend,
                "ACCENT",
                false,
            ),
            ("New Chat", Target::AiNewChat, "BORDER", false),
            (settings, Target::AiSettings, "BORDER", false),
        ]
        .into_iter()
        .enumerate()
        {
            let bx = x0 + k as f64 * (bw + gap);
            boxed(l, [bx, b, bx + bw, b + row], label, target, edge, muted)?;
        }
        b += row + gap;
        let mb = [x0, b, x1, b + row];
        boxed(
            l,
            mb,
            "",
            Target::AiField(AiField::Message),
            edge(AiField::Message),
            false,
        )?;
        // The composer: caret and selection drawn; scrolled so the caret stays in view.
        let focused = p.focus == Some(AiField::Message);
        let shown = if focused && p.edit.text() == p.message {
            p.edit.clone()
        } else {
            TextBox::new(&p.message, true, None)
        };
        let room = x1 - x0 - 12.0 * s;
        let start = shown.scroll_start(room, font, measure);
        let shown = shown.view(start);
        l.clip_push(
            mb[0] as i32,
            mb[1] as i32,
            (mb[2] - mb[0]) as i32,
            (mb[3] - mb[1]) as i32,
        )?;
        crate::text_box::draw(
            l,
            &shown,
            mb[0] + 6.0 * s,
            mid(mb),
            font,
            focused,
            "Type a message...",
            t,
            measure,
        )?;
        l.clip_pop()?;
        b += row + gap;
        if let Some(card) = &p.review {
            let half = (x1 - x0 - gap) / 2.0;
            boxed(
                l,
                [x0, b, x0 + half, b + row],
                "Approve",
                Target::AiDecide(true),
                "ACCENT",
                false,
            )?;
            boxed(
                l,
                [x0 + half + gap, b, x1, b + row],
                "Decline",
                Target::AiDecide(false),
                "BORDER",
                false,
            )?;
            b += row + gap;
            let wrapped = wrap(card, x1 - x0, font, measure);
            for line in wrapped.iter().rev() {
                l.text(
                    x0,
                    b + 3.0 * s,
                    font,
                    0,
                    rgba(t, "TEXT_STRONG"),
                    line.as_bytes(),
                )?;
                b += LINE * s;
            }
            b += gap;
        }
        // The conversation, newest at the bottom, in the room left.
        if y <= b {
            return Ok(());
        }
        l.clip_push(
            x0 as i32,
            b as i32,
            (x1 - x0) as i32,
            (y - b).max(0.0) as i32,
        )?;
        if p.lines.is_empty() {
            l.text(
                x0,
                y - 14.0 * s,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                b"No conversation yet",
            )?;
        }
        let mut cy = b;
        let mut skip = p.scroll;
        let mut total = 0usize;
        for (role, text) in p.lines.iter() {
            let prefix = match role.as_str() {
                "user" => "You: ",
                "assistant" => "AI: ",
                _ => "",
            };
            total += wrap(&format!("{prefix}{text}"), x1 - x0, font, measure).len();
        }
        let fit = ((y - b) / (LINE * s)).floor().max(0.0) as usize;
        self.ai_max.set(total.saturating_sub(fit));
        skip = skip.min(total.saturating_sub(fit));
        'out: for (role, text) in p.lines.iter().rev() {
            let (prefix, colour) = match role.as_str() {
                "user" => ("You: ", "TEXT_STRONG"),
                "assistant" => ("AI: ", "TEXT"),
                _ => ("", "TEXT_MUTED"),
            };
            let wrapped = wrap(&format!("{prefix}{text}"), x1 - x0, font, measure);
            for line in wrapped.iter().rev() {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                if cy + LINE * s > y {
                    break 'out;
                }
                l.text(x0, cy + 3.0 * s, font, 0, rgba(t, colour), line.as_bytes())?;
                cy += LINE * s;
            }
            cy += 4.0 * s;
        }
        l.clip_pop()?;
        Ok(())
    }

    pub(crate) fn ai_click(target: Target) -> Vec<Action> {
        let a = match target {
            Target::AiNewChat => Action::AiNewChat,
            Target::AiSettings => Action::AiToggleSettings,
            Target::AiCancel => Action::AiCancelSettings,
            Target::AiProvider => Action::AiNextProvider,
            Target::AiField(f) => Action::AiFocus(Some(f)),
            Target::AiConsent => Action::AiToggleConsent,
            Target::AiSave => Action::AiSaveSettings,
            Target::AiSend => Action::AiSend,
            Target::AiDecide(allow) => Action::AiDecide(allow),
            Target::AiRefresh => Action::AiRefreshModels,
            Target::AiModels => Action::ToggleDropdown,
            Target::AiReasoning => Action::AiToggleReasoning,
            Target::AiInsecure => Action::AiToggleInsecure,
            Target::AiBuild => Action::AiToggleBuild,
            _ => return vec![Action::Consumed],
        };
        vec![a, Action::Redraw]
    }
}

/// `text` split into lines no wider than `width` (paragraphs kept).
fn wrap(text: &str, width: f64, px: f64, measure: &mut Measure) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        for c in para.chars() {
            cur.push(c);
            if measure(&cur, px) > width && cur.chars().count() > 1 {
                cur.pop();
                out.push(std::mem::take(&mut cur));
                cur.push(c);
            }
        }
        out.push(cur);
    }
    out
}

/// `text` broken at spaces into lines no wider than `width`.
fn wrap_words(text: &str, width: f64, px: f64, measure: &mut Measure) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for w in text.split(' ') {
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

/// The START of `text` that fits `width`, with an ellipsis when cut.
fn head_fit(text: &str, width: f64, px: f64, measure: &mut Measure) -> String {
    if measure(text, px) <= width {
        return text.to_string();
    }
    let mut s: String = text.to_string();
    while !s.is_empty() && measure(&format!("{s}\u{2026}"), px) > width {
        s.pop();
    }
    format!("{s}\u{2026}")
}

/// `ai_assistant.panel_layout` boxes (y up): the Python app's responsive AI layout.
pub struct AiLayout {
    pub title: Rect,
    pub mode: Rect,
    pub connection: Rect,
    pub transcript: Rect,
    pub input: Rect,
    pub status: Rect,
    /// Send, New Chat, Settings.
    pub buttons: [Rect; 3],
}

/// MEASURED narwhal3d/ai_assistant.py `panel_layout` (same numbers, same fallbacks).
pub fn panel_layout(body: Rect, scale: f64) -> AiLayout {
    let [x0, y0, x1, y1] = body;
    let s = scale.max(0.5);
    let pad = (10.0 * s).min((x1 - x0).max(0.0) / 2.0);
    let gap = 7.0 * s;
    let (left, right) = (x0 + pad, (x1 - pad).max(x0 + pad));
    let height = (y1 - y0).max(0.0);
    let (top_pad, bottom_pad) = ((9.0 * s).min(height / 2.0), (11.0 * s).min(height / 2.0));
    let available = (height - top_pad - bottom_pad).max(0.0);
    // Order: title, connection, transcript, input, status, buttons.
    let mut h = [23.0 * s, 27.0 * s, 0.0, 86.0 * s, 29.0 * s, 32.0 * s];
    let mut active = [true; 6];
    let required = |h: &[f64; 6], a: &[bool; 6]| {
        let n = a.iter().filter(|x| **x).count();
        h.iter().sum::<f64>() + n.saturating_sub(1) as f64 * gap
    };
    h[3] -= (50.0 * s).min((required(&h, &active) - available).max(0.0));
    for k in [0usize, 1, 4, 3] {
        if required(&h, &active) <= available {
            break;
        }
        h[k] = 0.0;
        active[k] = false;
    }
    if required(&h, &active) > available {
        active[2] = false;
        h[5] = (32.0 * s).min(available);
    }
    h[2] = (available - required(&h, &active)).max(0.0);
    let last = (0..6).rev().find(|k| active[*k]).unwrap_or(5);
    let mut out = [[0.0; 4]; 6];
    let mut top = y1 - top_pad;
    for k in 0..6 {
        let bottom = top - h[k];
        out[k] = [left, bottom, right, top];
        if active[k] {
            top = bottom - if k != last { gap } else { 0.0 };
        }
    }
    let width = (right - left).max(0.0);
    let bgap = (6.0 * s).min(width / 2.0);
    let bw = ((width - 2.0 * bgap) / 3.0).max(0.0);
    let bb = out[5];
    let button = |i: f64| {
        let x = left + i * (bw + bgap);
        [x, bb[1], x + bw, bb[3]]
    };
    let title = out[0];
    let mode = if width >= 112.0 * s {
        let top = title[3].min(title[1] + 20.0 * s);
        [right - (68.0 * s).min(width * 0.42), title[1], right, top]
    } else {
        [right, title[1], right, title[1]]
    };
    AiLayout {
        title,
        mode,
        connection: out[1],
        transcript: out[2],
        input: out[3],
        status: out[4],
        buttons: [button(0.0), button(1.0), button(2.0)],
    }
}

/// ui_core `ai_panel::tables_json` palettes.
fn palette(dark: bool, key: &str) -> [f64; 4] {
    let c: [u8; 3] = match (dark, key) {
        (false, "canvas") => [238, 243, 249],
        (false, "assistant") => [255, 255, 255],
        (false, "assistant_border") => [214, 225, 239],
        (false, "user") => [226, 237, 255],
        (false, "user_border") => [187, 210, 242],
        (false, "meta") => [82, 103, 126],
        (false, "meta_bg") => [229, 238, 250],
        (false, "notice") => [244, 247, 250],
        (false, "notice_border") => [220, 228, 238],
        (true, "canvas") => [41, 41, 41],
        (true, "assistant") => [57, 57, 57],
        (true, "assistant_border") => [80, 80, 80],
        (true, "user") => [38, 63, 91],
        (true, "user_border") => [67, 101, 139],
        (true, "meta") => [186, 197, 211],
        (true, "meta_bg") => [41, 67, 95],
        (true, "notice") => [53, 53, 53],
        _ => [83, 83, 83],
    };
    [
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
        1.0,
    ]
}

/// ui_core `ai_panel` status_messages by chrome status key.
pub fn status_message(key: u32) -> &'static str {
    use narwhal_ui_core::ai_panel as ap;
    match key {
        ap::STATUS_TEXT_CONNECTED_BUILD => {
            "Build on \u{b7} requested modeling steps run automatically"
        }
        ap::STATUS_TEXT_CONNECTED_REVIEW => {
            "Review mode \u{b7} approve each modeling batch before it runs"
        }
        ap::STATUS_TEXT_SENDING => "Waiting for the provider...",
        ap::STATUS_TEXT_AWAITING_REVIEW => {
            "Review one action above. Esc rejects; Cancel abandons the request."
        }
        _ => "Describe a design \u{b7} Build off means review before applying",
    }
}

/// Word wrap keeping paragraphs and breaking over-long words.
fn wrap_words_keep(text: &str, width: f64, px: f64, measure: &mut Measure) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let words = wrap_words(para, width, px, measure);
        if words.is_empty() {
            out.push(String::new());
        }
        for w in words {
            if measure(&w, px) > width {
                out.extend(wrap(&w, width, px, measure));
            } else {
                out.push(w);
            }
        }
    }
    out
}
