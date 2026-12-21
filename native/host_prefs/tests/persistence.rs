// SPDX-License-Identifier: GPL-3.0-or-later
use narwhal_host_prefs::{Prefs, defaults, load, path, read, save, update};
use serde_json::{Value, json};
#[cfg(unix)]
use std::{fs::File, io::Read};
use std::{
    fs::{self, DirBuilder},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        loop {
            let path = std::env::temp_dir().join(format!(
                "host-prefs-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Relaxed)
            ));
            match builder.create(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("scratch creation failed: {e}"),
            }
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn native_defaults_and_invalid_key_fallback() {
    let d = defaults();
    assert_eq!(d.len(), 25);
    assert_eq!(d["theme"], "light");
    assert_eq!(d["autosave_minutes"], 20);
    assert_eq!(
        d["osnap_modes"],
        json!(["End", "Point", "Mid", "Cen", "Quad"])
    );
    assert_eq!(Prefs::from_map(&d), Prefs::default());
    let raw = json!({"ortho":"yes", "gumball":false, "osnap_modes":["End", "Bogus"]});
    let prefs = Prefs::from_map(raw.as_object().unwrap());
    assert_eq!(
        prefs,
        Prefs {
            gumball: false,
            ..Prefs::default()
        }
    );
}

#[test]
fn fresh_merge_preserves_unknown_and_other_owners_keys() {
    let dir = Scratch::new();
    let file = dir.0.join("config/preferences.json");
    let prefs = Prefs {
        ortho: true,
        ..Prefs::default()
    };
    save(&file, &prefs).unwrap();
    let future = json!({"v": [null, 3, "例"], "enabled": false});
    update(&file, |m| {
        m.insert("future".into(), future.clone());
        m.insert("theme".into(), json!("dark"));
    })
    .unwrap();
    save(
        &file,
        &Prefs {
            grid_snap: true,
            ..prefs
        },
    )
    .unwrap();
    let raw = read(&file);
    assert_eq!(raw["future"], future);
    assert_eq!(raw["theme"], "dark");
    assert!(load(&file).grid_snap);
}

#[test]
fn corrupt_files_default_then_repair_but_io_errors_refuse_overwrite() {
    let dir = Scratch::new();
    let file = dir.0.join("preferences.json");
    assert_eq!(load(&file), Prefs::default());
    let prefs = Prefs {
        ortho: true,
        ..Prefs::default()
    };
    for bad in [b"{\"ortho\":tru".as_slice(), b"[1]", b"null", b"\xff"] {
        fs::write(&file, bad).unwrap();
        assert!(read(&file).is_empty());
        assert_eq!(load(&file), Prefs::default());
        assert_eq!(fs::read(&file).unwrap(), bad);
        save(&file, &prefs).unwrap();
        assert_eq!(load(&file), prefs);
    }
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    assert_eq!(load(&file), Prefs::default());
    assert!(save(&file, &prefs).is_err());
    assert!(file.is_dir());
}

#[cfg(unix)]
#[test]
fn save_atomically_replaces_instead_of_truncating() {
    let dir = Scratch::new();
    let file = dir.0.join("preferences.json");
    let before = br#"{"ortho":false,"future":42}"#;
    fs::write(&file, before).unwrap();
    let mut old_handle = File::open(&file).unwrap();
    let prefs = Prefs {
        ortho: true,
        ..Prefs::default()
    };
    save(&file, &prefs).unwrap();
    let mut old_bytes = Vec::new();
    old_handle.read_to_end(&mut old_bytes).unwrap();
    assert_eq!(
        old_bytes, before,
        "an already-open reader must see the old file"
    );
    assert_eq!(load(&file), prefs);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}

#[test]
#[ignore = "opt-in: uses actual settings as read-only input"]
fn live_settings_round_trip_without_logging_values() {
    let source = path().expect("settings path unavailable");
    let input = fs::read(&source).expect("cannot read settings");
    let expected: Value =
        serde_json::from_slice(&input).unwrap_or_else(|_| panic!("invalid settings format"));
    let expected = expected
        .as_object()
        .expect("settings root is not an object");
    assert!(!expected.is_empty());
    let dir = Scratch::new();
    let copy = dir.0.join("preferences.json");
    fs::write(&copy, &input).expect("cannot stage private settings");
    assert!(
        read(&copy) == *expected,
        "stored object did not decode identically"
    );
    let mut marker = "__host_prefs_test".to_owned();
    while expected.contains_key(&marker) {
        marker.push('_');
    }
    update(&copy, |m| {
        m.insert(marker.clone(), Value::Null);
    })
    .expect("write failed");
    update(&copy, |m| {
        m.remove(&marker);
    })
    .expect("write failed");
    assert!(read(&copy) == *expected, "stored object did not round-trip");
}
