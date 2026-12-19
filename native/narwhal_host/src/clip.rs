// SPDX-License-Identifier: GPL-3.0-or-later
//! The object clipboard: CopyToClipboard / Cut / Paste of whole objects, between
//! documents and between running instances (through the system clipboard's text).
//!
//! MEASURED (help: commands/cut, "Clipboard actions"): copied objects keep their
//! properties and location; pasted objects go on the layer they came from (created when
//! missing); grouped objects paste as a NEW group of the copies, not members of the old
//! group. Cut removes the objects.
//!
//! The payload (OURS) is a `.narwhal` file holding only the copied objects (exact
//! masters included, unused definitions/layers purged), as text: [`HEADER`] then
//! base64. Paste brings it in through `insert_file` (layers by full path, masters
//! re-keyed, block definitions renamed on a clash) as ONE Undo step.
use base64::Engine as _;
use narwhal_host_document as hd;
use std::path::{Path, PathBuf};

/// The first line of an object payload on the clipboard.
pub const HEADER: &str = "NARWHAL3D-OBJECTS 1\n";

/// Whether clipboard `text` holds objects (else it is ordinary text).
pub fn is_objects(text: &str) -> bool {
    text.starts_with(HEADER)
}

/// A scratch folder removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, String> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("narwhal-clip-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).map_err(|e| format!("clipboard scratch: {e}"))?;
        Ok(Scratch(d))
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn err(e: hd::Error) -> String {
    e.message().to_string()
}

/// The payload for objects `ids` of `doc` (nothing in `doc` changes).
pub fn copy(doc: &hd::Document, ids: &[hd::Id]) -> Result<String, String> {
    if ids.is_empty() {
        return Err("select objects first".into());
    }
    let s = Scratch::new()?;
    let (whole, _) = doc.narwhal_snapshot().map_err(err)?;
    whole.write(&s.file("all.narwhal")).map_err(err)?;
    let mut sub = hd::Document::open_narwhal(&s.file("all.narwhal")).map_err(err)?;
    let drop: Vec<hd::Id> = sub
        .object_ids()
        .iter()
        .copied()
        .filter(|id| {
            !ids.contains(id)
                && sub
                    .object(*id)
                    .is_some_and(|o| o.attributes.mode != hd::MODE_BLOCK_MEMBER)
        })
        .collect();
    let mut t = sub.begin("Copy");
    let done = (|| {
        for id in drop {
            t.delete_object(id)?;
        }
        t.purge()?;
        Ok::<_, hd::Error>(())
    })();
    match done {
        Ok(()) => {
            t.commit();
        }
        Err(e) => {
            t.cancel();
            return Err(err(e));
        }
    }
    sub.save_narwhal(&s.file("clip.narwhal")).map_err(err)?;
    let bytes = std::fs::read(s.file("clip.narwhal")).map_err(|e| e.to_string())?;
    Ok(format!(
        "{HEADER}{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// Pastes payload `text` into `doc` as ONE Undo step ("Paste"); returns the new
/// top-level objects. Copied groups become new groups of the copies.
pub fn paste(doc: &mut hd::Document, text: &str) -> Result<Vec<hd::Id>, String> {
    let body = text
        .strip_prefix(HEADER)
        .ok_or("the clipboard holds no objects")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(|e| format!("the clipboard's objects are damaged ({e})"))?;
    let s = Scratch::new()?;
    let file = s.file("paste.narwhal");
    std::fs::write(&file, bytes).map_err(|e| e.to_string())?;
    let clip = hd::Document::open_narwhal(&file).map_err(err)?;
    // The copied objects' groups, in insert_file's order (top-level objects).
    let members: Vec<Vec<hd::Id>> = clip
        .object_ids()
        .iter()
        .filter_map(|id| clip.object(*id))
        .filter(|o| o.attributes.mode != hd::MODE_BLOCK_MEMBER)
        .map(|o| o.attributes.groups.clone())
        .collect();
    let mut groups: Vec<hd::Id> = Vec::new();
    for g in members.iter().flatten() {
        if !groups.contains(g) {
            groups.push(*g);
        }
    }
    let mut taken: Vec<String> = doc.groups().iter().map(|g| g.name.to_lowercase()).collect();
    let mut names = Vec::new();
    for _ in &groups {
        let name = (1..)
            .map(|n| format!("Group{n:02}"))
            .find(|n| !taken.contains(&n.to_lowercase()))
            .expect("unbounded");
        taken.push(name.to_lowercase());
        names.push(name);
    }
    let mut t = doc.begin("Paste");
    let done = (|| {
        let made = t.insert_file(Path::new(&file), None).map_err(err)?;
        if made.len() != members.len() {
            return Err("pasted objects do not match the clipboard".to_string());
        }
        let mut fresh = Vec::new();
        for name in &names {
            fresh.push(t.add_group(name).map_err(err)?);
        }
        for (id, old) in made.iter().zip(&members) {
            if old.is_empty() {
                continue;
            }
            let mut o = t.document().object(*id).cloned().ok_or("no such object")?;
            for g in old {
                let k = groups.iter().position(|x| x == g).expect("collected above");
                o.attributes.groups.push(fresh[k]);
            }
            t.replace_object(o).map_err(err)?;
        }
        Ok::<_, String>(made)
    })();
    match done {
        Ok(made) => {
            t.commit();
            Ok(made)
        }
        Err(e) => {
            t.cancel();
            Err(e)
        }
    }
}

/// Cut's removal: objects `ids` deleted as ONE Undo step ("Cut").
pub fn delete(doc: &mut hd::Document, ids: &[hd::Id]) -> Result<(), String> {
    let mut t = doc.begin("Cut");
    for id in ids {
        if let Err(e) = t.delete_object(*id) {
            t.cancel();
            return Err(err(e));
        }
    }
    t.commit();
    Ok(())
}
