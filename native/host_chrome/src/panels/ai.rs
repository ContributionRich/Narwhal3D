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
    pub(crate) fn draw_ai(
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
