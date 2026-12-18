//! Packaged fonts only: the font database never scans the system (deterministic output,
//! no host-installed software). Draw-list `font` ids map to registered families.

use glyphon::cosmic_text::fontdb;
use glyphon::FontSystem;
use std::collections::BTreeMap;

/// The UI font the current host loads as its default (font id 0): Inter, OFL-1.1,
/// shipped with the UI bundle as WOFF2.
pub const INTER_WOFF2: &[u8] = include_bytes!("../../../scripts/ui_bundle/fonts/Inter.woff2");

/// Draw-list font id of the default UI font.
pub const FONT_UI: u32 = 0;

#[derive(Debug)]
pub enum FontError {
    Decode(String),
    NoFace,
}

impl std::fmt::Display for FontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FontError::Decode(e) => write!(f, "font decode failed: {e}"),
            FontError::NoFace => write!(f, "font data holds no usable face"),
        }
    }
}

/// Fonts by draw-list id plus the shaping system that owns them.
pub struct FontSet {
    pub(crate) system: FontSystem,
    families: BTreeMap<u32, String>,
}

impl FontSet {
    /// An empty set (no system fonts).
    pub fn empty() -> Self {
        let db = fontdb::Database::new();
        Self {
            system: FontSystem::new_with_locale_and_db("en-US".to_owned(), db),
            families: BTreeMap::new(),
        }
    }

    /// The packaged default: Inter as font id 0.
    pub fn bundled() -> Result<Self, FontError> {
        let mut set = Self::empty();
        set.register(FONT_UI, INTER_WOFF2)?;
        Ok(set)
    }

    /// Register TrueType/OpenType or WOFF2 data as draw-list font `id`.
    pub fn register(&mut self, id: u32, data: &[u8]) -> Result<(), FontError> {
        let data = if data.starts_with(b"wOF2") {
            wuff::decompress_woff2(data).map_err(|e| FontError::Decode(format!("{e:?}")))?
        } else {
            data.to_vec()
        };
        let db = self.system.db_mut();
        let ids = db.load_font_source(fontdb::Source::Binary(std::sync::Arc::new(data)));
        let face = ids
            .first()
            .and_then(|id| db.face(*id))
            .ok_or(FontError::NoFace)?;
        let family = face
            .families
            .first()
            .map(|(name, _)| name.clone())
            .ok_or(FontError::NoFace)?;
        self.families.insert(id, family);
        Ok(())
    }

    pub fn family(&self, id: u32) -> Option<&str> {
        self.families.get(&id).map(String::as_str)
    }

    pub fn font_system(&mut self) -> &mut FontSystem {
        &mut self.system
    }
}
