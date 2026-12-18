// SPDX-License-Identifier: GPL-3.0-or-later
//! The AI Assistant panel's host side: applies the panel's actions, keeps the settings
//! in the preferences file (the `ai_config` / `ai_include_selection` keys the Blender
//! host uses; the API key is never stored, only the NAME of its environment variable),
//! and runs the conversation through [`crate::ai::Assistant`] against the authority
//! document. A proposed change waits for Approve; an approved batch is one Undo record.

use super::{App, Changed};
use crate::ai::{AiConfig, Assistant, Transport, PROVIDERS};
use narwhal_application_core::user_settings as us;
use narwhal_host_chrome::panels::ai::AiKey;
use narwhal_host_chrome::panels::dialog::DialogKey;
use narwhal_host_chrome::Action as ChromeAction;
use narwhal_ui_core::routing::Key;
use serde_json::Value;
use std::sync::Arc;

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// The saved AI settings from the preferences file at `path` (defaults if none).
    pub(super) fn load_ai_prefs(&mut self, path: &std::path::Path) {
        let data = Value::Object(us::read_preferences(path));
        self.ai_config = AiConfig::from_prefs(&data).unwrap_or_default();
        self.ai_settings_to_panel();
    }

    fn ai_settings_to_panel(&mut self) {
        let c = self.ai_config.clone();
        let p = &mut self.hud.chrome_state.ai;
        p.providers = PROVIDERS
            .iter()
            .map(|(id, label)| (id.to_string(), label.to_string()))
            .collect();
        p.provider = PROVIDERS
            .iter()
            .position(|(id, _)| *id == c.provider_id)
            .unwrap_or(0);
        p.model = c.model.clone();
        p.endpoint = c.endpoint.clone();
        p.credential_env = c.credential_env.clone();
        p.include_document = c.include_selection;
        p.key_present = c.credential_configured();
    }

    /// The panel's settings become the configuration (and the preferences, if this
    /// session keeps a file). A changed configuration starts a new conversation.
    fn save_ai_settings(&mut self) -> String {
        let p = &self.hud.chrome_state.ai;
        let provider = PROVIDERS
            .get(p.provider)
            .map_or("openai_compatible", |(id, _)| *id);
        let mut c = AiConfig {
            provider_id: provider.into(),
            model: p.model.trim().into(),
            endpoint: p.endpoint.trim().into(),
            credential_env: p.credential_env.trim().into(),
            allow_insecure_remote: self.ai_config.allow_insecure_remote,
            include_selection: p.include_document,
        };
        if provider != self.ai_config.provider_id {
            // A new provider brings its own defaults unless the person typed others.
            if c.endpoint.is_empty() || c.endpoint == self.ai_config.endpoint {
                c.endpoint = crate::ai::default_endpoint(provider).into();
            }
            if c.credential_env.is_empty() || c.credential_env == self.ai_config.credential_env {
                c.credential_env = crate::ai::default_credential_env(provider).into();
            }
        }
        if c != self.ai_config {
            self.assistant = None;
        }
        self.ai_config = c.clone();
        self.ai_settings_to_panel();
        let Some(path) = self.prefs_path.clone() else {
            return "Settings applied (this session keeps no preferences file)".into();
        };
        let written = us::update_preferences(&path, |d| {
            d.insert("ai_config".into(), c.to_prefs());
            d.insert("ai_include_selection".into(), c.include_selection.into());
        });
        match written {
            Ok(_) => "Settings saved".into(),
            Err(e) => format!("Settings applied but not saved: {e}"),
        }
    }

    /// An AI panel action from the chrome (None: not one).
    pub(super) fn ai_action(&mut self, a: &ChromeAction) -> Option<Changed> {
        if self.hud.chrome_state.ai.providers.is_empty() {
            self.ai_settings_to_panel();
        }
        if self.hud.chrome_state.ai.apply(a) {
            return Some(redraw());
        }
        match a {
            ChromeAction::AiSaveSettings => {
                let m = self.save_ai_settings();
                self.hud.chrome_state.ai.status = m;
                Some(redraw())
            }
            ChromeAction::AiSend => Some(self.ai_send()),
            ChromeAction::AiDecide(allow) => Some(self.ai_decide(*allow)),
            _ => None,
        }
    }

    /// Typed keys while an AI field has the focus (None: none has).
    pub(super) fn ai_key(&mut self, key: Key, text: &str) -> Option<Changed> {
        if self.hud.chrome_state.dock_tab != narwhal_host_chrome::DockTab::AiAssistant
            || self.hud.chrome_state.ai.focus.is_none()
        {
            return None;
        }
        let k = match key {
            Key::Ret | Key::NumpadEnter => DialogKey::Enter,
            Key::Esc => DialogKey::Escape,
            Key::BackSpace => DialogKey::Backspace,
            _ => match text.chars().next() {
                Some(c) if !c.is_control() => DialogKey::Char(c),
                _ => return Some(Changed::default()),
            },
        };
        match self.hud.chrome_state.ai.key(&k) {
            AiKey::Send => Some(self.ai_send()),
            _ => Some(redraw()),
        }
    }

    /// Sends the message box (a conversation starts on first use).
    fn ai_send(&mut self) -> Changed {
        let msg = self.hud.chrome_state.ai.message.trim().to_string();
        if msg.is_empty() {
            self.hud.chrome_state.ai.status = "Type a message first".into();
            return redraw();
        }
        if let Err(e) = self.ensure_assistant() {
            self.hud.chrome_state.ai.status = e;
            return redraw();
        }
        let r = self.assistant.as_mut().map(|a| a.ask(Some(&msg)));
        let p = &mut self.hud.chrome_state.ai;
        match r {
            Some(Ok(())) => {
                p.message.clear();
                p.status.clear();
            }
            Some(Err(e)) => p.status = e,
            None => {}
        }
        self.sync_ai_panel();
        redraw()
    }

    fn ensure_assistant(&mut self) -> Result<(), String> {
        if self.assistant.is_some() {
            return Ok(());
        }
        self.ensure_authority()?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let session = format!("{:016x}{:016x}", std::process::id(), nanos);
        let transport: Arc<dyn Transport> = self
            .ai_transport
            .clone()
            .unwrap_or_else(|| Arc::new(crate::ai::NativeHttp));
        let a = Assistant::new(
            self.ai_config.clone(),
            &session,
            env!("CARGO_PKG_VERSION"),
            transport,
            Box::new(crate::automation::HostSolids),
        )?;
        let mut a = a;
        a.set_export_picker(Box::new(ask_export_destination));
        self.assistant = Some(a);
        Ok(())
    }

    /// Whether an allowed AI viewport image waits to be rendered.
    pub fn ai_wants_capture(&self) -> bool {
        self.assistant
            .as_ref()
            .is_some_and(Assistant::wants_capture)
    }

    /// Hands the rendered active view (Err: none could be rendered) to the assistant,
    /// which shares it once (the person allowed it on the card) and continues the turn.
    pub fn ai_deliver_capture(&mut self, image: Result<Value, String>) -> Changed {
        let facts = self.host_facts();
        let (Some(ai), Some(auth)) = (self.assistant.as_mut(), self.history.authority.as_mut())
        else {
            return Changed::default();
        };
        let step = ai.deliver_capture(&mut auth.doc, &facts, image);
        self.after_ai_step(step)
    }

    /// The person's decision on the proposed change.
    fn ai_decide(&mut self, allow: bool) -> Changed {
        let facts = self.host_facts();
        let (Some(ai), Some(auth)) = (self.assistant.as_mut(), self.history.authority.as_mut())
        else {
            return redraw();
        };
        let step = ai.decide(&mut auth.doc, &facts, allow);
        self.after_ai_step(step)
    }

    /// One frame: a finished turn is taken and its tool calls run.
    pub fn ai_frame(&mut self) -> Changed {
        let facts = self.host_facts();
        let (Some(ai), Some(auth)) = (self.assistant.as_mut(), self.history.authority.as_mut())
        else {
            return Changed::default();
        };
        let step = ai.poll(&mut auth.doc, &facts);
        if !step.redraw && !step.document {
            return Changed::default();
        }
        self.after_ai_step(step)
    }

    /// Whether a turn is in flight (the event loop keeps waking for it).
    pub fn ai_busy(&self) -> bool {
        self.assistant.as_ref().is_some_and(Assistant::busy)
    }

    fn after_ai_step(&mut self, step: crate::ai::Step) -> Changed {
        let mut c = redraw();
        if step.document && self.refresh_display().is_ok() {
            self.seen_revision = self
                .history
                .authority
                .as_ref()
                .map_or(self.seen_revision, |a| a.doc.revision());
            c.upload = true;
        }
        self.sync_ai_panel();
        self.sync();
        c
    }

    fn sync_ai_panel(&mut self) {
        let p = &mut self.hud.chrome_state.ai;
        match &self.assistant {
            Some(a) => {
                p.lines = a
                    .lines
                    .iter()
                    .map(|l| (l.role.to_string(), l.text.clone()))
                    .collect();
                p.busy = a.busy();
                p.review = a.review_text();
            }
            None => {
                p.busy = false;
                p.review = None;
            }
        }
    }
}

/// The native Save dialog for an AI export's NEW destination (MEASURED ai_modeling.py:
/// "AI export -- choose a NEW destination"). Cancel declines the export.
#[cfg(feature = "dialogs")]
fn ask_export_destination(ext: &str) -> crate::ai::Pick {
    match rfd::FileDialog::new()
        .set_title("AI export -- choose a NEW destination")
        .set_file_name(format!("AI-export.{ext}"))
        .add_filter("STEP exact geometry", &[ext])
        .save_file()
    {
        Some(p) => crate::ai::Pick::Path(p),
        None => crate::ai::Pick::Cancelled,
    }
}

#[cfg(not(feature = "dialogs"))]
fn ask_export_destination(_: &str) -> crate::ai::Pick {
    crate::ai::Pick::Unavailable
}

/// Renders the active viewport offscreen for an allowed AI viewport image.
pub fn service_ai_capture(app: &mut App, gpu: &crate::render::Gpu) -> Option<Changed> {
    if !app.ai_wants_capture() {
        return None;
    }
    let image = app
        .scene
        .capture(gpu, app.scene.active)
        .and_then(|(w, h, rgba)| crate::ai::viewport_image(w, h, &rgba));
    Some(app.ai_deliver_capture(image))
}

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;
    use crate::ai::tests::{wire, Fake};
    use narwhal_host_chrome::DockTab;
    use serde_json::json;
    use std::sync::Mutex;

    fn settle(a: &mut App) {
        for _ in 0..500 {
            a.ai_frame();
            if !a.ai_busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn objects(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |x| x.doc.object_ids().len())
    }

    /// Settings typed into the panel are saved under the shared keys (never a key),
    /// come back in the next session, and a typed message sent through the panel
    /// proposes a change that waits for Approve and then lands as one Undo record.
    #[test]
    fn the_panel_saves_settings_and_asks_before_changing_the_document() {
        let dir = std::env::temp_dir().join(format!("nw-host-ai-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        std::fs::write(&prefs, r#"{"theme":"dark"}"#).unwrap();
        let mut a = app();
        a.load_prefs(prefs.clone());
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        for act in [
            ChromeAction::AiToggleSettings,
            ChromeAction::AiToggleConsent,
            ChromeAction::AiFocus(Some(narwhal_host_chrome::AiField::Model)),
        ] {
            a.ai_action(&act).unwrap();
        }
        for c in "qwen-test".chars() {
            a.ai_key(Key::A, &c.to_string()).unwrap();
        }
        a.ai_action(&ChromeAction::AiSaveSettings).unwrap();
        assert_eq!(a.hud.chrome_state.ai.status, "Settings saved");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&prefs).unwrap()).unwrap();
        assert_eq!(saved["theme"], "dark", "other keys kept");
        assert_eq!(saved["ai_config"]["model"], "qwen-test");
        assert_eq!(saved["ai_config"]["credential_env"], "LM_STUDIO_API_KEY");
        assert_eq!(saved["ai_include_selection"], true);
        let mut b = app();
        b.load_prefs(prefs.clone());
        assert_eq!(b.ai_config, a.ai_config, "the next session reads them back");
        let _ = std::fs::remove_dir_all(&dir);

        // A conversation through the panel, with a scripted provider.
        let batch = json!({"label":"Box","steps":[{"id":"b","name":"Box","publish":true,
            "replace":null,"action":{"op":"box","origin":[0,0,0],"size":[1,2,3]}}]});
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Done.", &[]),
                wire("Building.", &[("m", "narwhal_model", batch)]),
            ]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake.clone());
        a.ai_action(&ChromeAction::AiFocus(Some(
            narwhal_host_chrome::AiField::Message,
        )))
        .unwrap();
        for c in "a box".chars() {
            a.ai_key(Key::A, &c.to_string()).unwrap();
        }
        a.ai_key(Key::Ret, "").unwrap();
        settle(&mut a);
        let p = &a.hud.chrome_state.ai;
        assert!(p.message.is_empty(), "sent");
        assert!(
            p.lines.contains(&("user".into(), "a box".into())),
            "{:?}",
            p.lines
        );
        assert!(
            p.review.as_deref().is_some_and(|r| r.contains("Box")),
            "{:?}",
            p.review
        );
        assert_eq!(objects(&a), 0, "nothing before Approve");
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        let c = a.ai_action(&ChromeAction::AiDecide(true)).unwrap();
        assert!(c.upload, "the display is refreshed");
        assert_eq!(objects(&a), 1);
        assert_eq!(a.scene.doc.objects.len(), 1, "the viewport shows it");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos + 1,
            "one Undo record"
        );
        settle(&mut a);
        let p = &a.hud.chrome_state.ai;
        assert!(p.review.is_none());
        assert!(
            p.lines.contains(&("assistant".into(), "Done.".into())),
            "{:?}",
            p.lines
        );
        assert_eq!(fake.1.lock().unwrap().len(), 2);
    }

    /// A viewport image request shows its consent card in the panel; Allow hands the
    /// rendering to the App, which delivers it and the turn continues.
    #[test]
    fn the_panel_asks_before_sharing_the_view() {
        let mut a = app();
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        a.ai_config.model = "fixture".into();
        a.ai_config.include_selection = true;
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Looks fine.", &[]),
                wire("", &[("cap", "narwhal_capture_view", json!({}))]),
            ]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake.clone());
        a.hud.chrome_state.ai.message = "look".into();
        a.ai_send();
        settle(&mut a);
        let card = a.hud.chrome_state.ai.review.clone();
        assert!(
            card.as_deref()
                .is_some_and(|c| c.contains("Share active viewport image")),
            "{card:?}"
        );
        assert!(!a.ai_wants_capture(), "nothing rendered before Allow");
        a.ai_action(&ChromeAction::AiDecide(true)).unwrap();
        assert!(a.ai_wants_capture());
        assert!(a.hud.chrome_state.ai.review.is_none());
        let rgba = vec![128u8; 64 * 48 * 4];
        a.ai_deliver_capture(crate::ai::viewport_image(64, 48, &rgba));
        assert!(!a.ai_wants_capture());
        settle(&mut a);
        assert!(
            a.hud
                .chrome_state
                .ai
                .lines
                .contains(&("assistant".into(), "Looks fine.".into())),
            "{:?}",
            a.hud.chrome_state.ai.lines
        );
        assert!(fake.1.lock().unwrap()[1]
            .to_string()
            .contains("data:image/jpeg;base64,"));
    }
}
