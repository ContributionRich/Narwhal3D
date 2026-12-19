//! Popup settings persistence (JSON under the user's config directory).

use std::path::PathBuf;

use patch_core::render::RenderOptions;
use patch_core::spec::PatchSpec;
use serde::{Deserialize, Serialize};

/// Everything the popup remembers between sessions.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Persisted {
    #[serde(default)]
    pub spec: Option<PatchSpec>,
    #[serde(default)]
    pub render: RenderOptions,
    #[serde(default)]
    pub last_demo: String,
    #[serde(default)]
    pub preview_visible: bool,
}

/// `~/.config/smart-patch/popup.json` (created on first save).
pub fn config_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
        .join(".config")
        .join("smart-patch")
        .join("popup.json")
}

pub fn load_from(path: &std::path::Path) -> Persisted {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => Persisted::default(),
    }
}

pub fn save_to(path: &std::path::Path, p: &Persisted) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("smart-patch-persist-{}", std::process::id()));
        let path = dir.join("popup.json");
        let mut p = Persisted::default();
        p.last_demo = "four".into();
        p.render.width = 321;
        p.render.camera.yaw_deg = 12.5;
        save_to(&path, &p).unwrap();
        let q = load_from(&path);
        assert_eq!(q.last_demo, "four");
        assert_eq!(q.render.width, 321);
        assert!((q.render.camera.yaw_deg - 12.5).abs() < 1e-12);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_file_is_default() {
        let p = load_from(std::path::Path::new("/nonexistent/smart-patch/popup.json"));
        assert!(p.spec.is_none());
    }
}
