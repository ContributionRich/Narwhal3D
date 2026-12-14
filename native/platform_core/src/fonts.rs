//! Font file lookup by family name, read directly from the system font
//! directories and fontconfig configuration files (`fontdb`, pure Rust). Replaces
//! running the host `fc-match` program (owner rule 2026-12-14).
//!
//! Like `fc-match`, an unknown family falls back to the default sans-serif face.
//! When the system has no fonts at all the lookup reports "none" and the caller
//! uses Blender's built-in (packaged) font.
use fontdb::{Database, Family, Query, Source};
use std::path::PathBuf;
use std::sync::OnceLock;

static SYSTEM: OnceLock<Database> = OnceLock::new();

/// Metric-compatible substitutes, as fontconfig's `30-metric-aliases.conf`
/// (MEASURED on Fedora: `fc-match Arial` -> Liberation Sans).
const METRIC_ALIASES: [(&str, &[&str]); 6] = [
    ("arial", &["Liberation Sans", "Arimo"]),
    ("helvetica", &["Liberation Sans", "Arimo"]),
    ("times new roman", &["Liberation Serif", "Tinos"]),
    ("times", &["Liberation Serif", "Tinos"]),
    ("courier new", &["Liberation Mono", "Cousine"]),
    ("courier", &["Liberation Mono", "Cousine"]),
];
/// Default sans-serif faces, in fontconfig's usual preference order.
const SANS_DEFAULTS: [&str; 5] = [
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
    "Cantarell",
    "FreeSans",
];

fn system() -> &'static Database {
    SYSTEM.get_or_init(|| {
        let mut db = Database::new();
        db.load_system_fonts();
        prefer_sans(&mut db);
        db
    })
}

/// Points the generic sans-serif family at the first installed default.
pub fn prefer_sans(db: &mut Database) {
    let installed = |name: &str| {
        db.faces()
            .any(|face| face.families.iter().any(|(family, _)| family == name))
    };
    if let Some(name) = SANS_DEFAULTS.iter().find(|name| installed(name)) {
        db.set_sans_serif_family(*name);
    }
}

/// The font file for `family` in `db`, or the sans-serif fallback, or `None`.
pub fn lookup(db: &Database, family: &str) -> Option<PathBuf> {
    let mut names = vec![Family::Name(family)];
    let folded = family.to_lowercase();
    for (alias, substitutes) in METRIC_ALIASES {
        if folded == alias {
            names.extend(substitutes.iter().map(|s| Family::Name(s)));
        }
    }
    let named = names;
    let fallback = [Family::SansSerif];
    let id = (!family.is_empty())
        .then(|| {
            db.query(&Query {
                families: &named,
                ..Query::default()
            })
        })
        .flatten()
        .or_else(|| {
            db.query(&Query {
                families: &fallback,
                ..Query::default()
            })
        })
        .or_else(|| db.faces().next().map(|face| face.id))?;
    match &db.face(id)?.source {
        Source::File(path) => Some(path.clone()),
        _ => None,
    }
}

pub fn system_lookup(family: &str) -> Option<PathBuf> {
    lookup(system(), family)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_with(dir: &std::path::Path) -> Database {
        let mut db = Database::new();
        db.load_fonts_dir(dir);
        db
    }

    #[test]
    fn exact_family_then_fallback_then_none() {
        // Two distinct real faces from this system, copied apart as the fixture.
        let mut picked: Vec<(String, PathBuf)> = Vec::new();
        for face in system().faces() {
            if let Source::File(path) = &face.source {
                let family = face.families[0].0.clone();
                if face.index == 0 && !picked.iter().any(|(f, _)| *f == family) {
                    picked.push((family, path.clone()));
                }
            }
            if picked.len() == 2 {
                break;
            }
        }
        assert_eq!(
            picked.len(),
            2,
            "the test host needs two system font families"
        );
        let dir = std::env::temp_dir().join(format!("nw-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut copies = Vec::new();
        for (i, (_, path)) in picked.iter().enumerate() {
            let copy = dir.join(format!(
                "{i}-{}",
                path.file_name().unwrap().to_string_lossy()
            ));
            std::fs::copy(path, &copy).unwrap();
            copies.push(copy);
        }
        let db = db_with(&dir);
        assert_eq!(lookup(&db, &picked[0].0), Some(copies[0].clone()));
        assert_eq!(lookup(&db, &picked[1].0), Some(copies[1].clone()));
        // Unknown family: still a face (fc-match behaviour), never an error.
        assert!(lookup(&db, "No Such Family 1234").is_some_and(|p| copies.contains(&p)));
        let empty = db_with(&dir.join("absent"));
        assert_eq!(lookup(&empty, &picked[0].0), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn metric_aliases_resolve_like_fontconfig() {
        let db = system();
        let liberation = db
            .faces()
            .find(|f| f.index == 0 && f.families.iter().any(|(n, _)| n == "Liberation Sans"));
        let Some(face) = liberation else {
            eprintln!("Liberation Sans is not installed here; alias check not applicable");
            return;
        };
        let Source::File(path) = &face.source else {
            return;
        };
        let found = lookup(db, "Arial").expect("Arial resolves");
        let family = |p: &std::path::Path| {
            db.faces()
                .find(|f| matches!(&f.source, Source::File(q) if q == p))
                .map(|f| f.families[0].0.clone())
        };
        assert_eq!(family(&found), family(path), "{found:?}");
    }
}
