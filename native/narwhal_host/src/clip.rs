// SPDX-License-Identifier: GPL-3.0-or-later
//! The object clipboard: CopyToClipboard / Cut / Paste of whole objects, between
//! documents and between running instances (through the system clipboard's text).
//!
//! MEASURED (help: commands/cut, "Clipboard actions"): copied objects keep their
//! properties and location; pasted objects go on the layer they came from (created when
//! missing); grouped objects paste as a NEW group of the copies, not members of the old
//! group. Cut removes the objects.
//!
//! The payload is today's app's document fragment (narwhal3d/document_clipboard.py,
//! envelope `application_core::clipboard_envelope`), so objects copy and paste between
//! today's app and this host both ways. Beside the format's own tables it carries, under
//! [`NATIVE_KEY`] (OURS, ignored by today's reader), a `.narwhal` file holding only the
//! copied objects (exact masters included, unused definitions/layers purged): pasting in
//! this host uses that, losslessly; a fragment from today's app is converted
//! (`Document::from_fragment`). A selection the fragment cannot carry (block instances)
//! is copied as the `.narwhal` payload alone ([`HEADER`] then base64, also still read).
//! Paste brings it in through `insert_file` (layers matched by name as today's Paste does, masters re-keyed,
//! block definitions renamed on a clash) as ONE Undo step.
use base64::Engine as _;
use narwhal_application_core::clipboard_envelope as envelope;
use narwhal_host_document as hd;
use std::path::{Path, PathBuf};

/// The first line of an object payload on the clipboard.
pub const HEADER: &str = "NARWHAL3D-OBJECTS 1\n";

/// The fragment key holding this host's lossless `.narwhal` payload (base64).
pub const NATIVE_KEY: &str = "narwhal_document";

/// Whether clipboard `text` holds objects (else it is ordinary text).
pub fn is_objects(text: &str) -> bool {
    text.starts_with(HEADER) || text.starts_with(envelope::PREFIX)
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
    let native = base64::engine::general_purpose::STANDARD.encode(bytes);
    let top: Vec<hd::Id> = ids
        .iter()
        .copied()
        .filter(|id| {
            doc.object(*id)
                .is_some_and(|o| o.attributes.mode != hd::MODE_BLOCK_MEMBER)
        })
        .collect();
    let tables = match doc.fragment_tables(&top) {
        Ok(t) => t,
        // What today's fragment cannot carry still copies, for this host only.
        Err(e) if e.message().starts_with("refused:") => return Ok(format!("{HEADER}{native}")),
        Err(e) => return Err(err(e)),
    };
    let mut extra = serde_json::Map::new();
    extra.insert(NATIVE_KEY.into(), serde_json::Value::String(native));
    envelope::encode_envelope_with(
        tables.objects,
        tables.layers,
        tables.materials,
        tables.groups,
        extra,
    )
    .map_err(|e| e.message)
}

/// Pastes payload `text` into `doc` as ONE Undo step ("Paste"); returns the new
/// top-level objects. Copied groups become new groups of the copies.
/// Also returns, one line each, objects whose exact master could not be rebuilt (as Open
/// reports them).
pub fn paste(doc: &mut hd::Document, text: &str) -> Result<(Vec<hd::Id>, Vec<String>), String> {
    let mut lost = Vec::new();
    let damaged = |e: base64::DecodeError| format!("the clipboard's objects are damaged ({e})");
    let s = Scratch::new()?;
    let file = if let Some(body) = text.strip_prefix(HEADER) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(body.trim())
            .map_err(damaged)?;
        let file = s.file("paste.narwhal");
        std::fs::write(&file, bytes).map_err(|e| e.to_string())?;
        file
    } else {
        let fragment = envelope::decode_envelope(text).map_err(|e| e.message)?;
        if let Some(native) = fragment.get(NATIVE_KEY).and_then(|v| v.as_str()) {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(native)
                .map_err(damaged)?;
            let file = s.file("paste.narwhal");
            std::fs::write(&file, bytes).map_err(|e| e.to_string())?;
            file
        } else {
            // Today's app's fragment: as a .3dm of exactly its objects (exact geometry,
            // recipes and embedded masters as written; Open rebuilds the masters).
            let mut from = hd::Document::from_fragment(&fragment).map_err(err)?;
            let staged = s.file("fragment.3dm");
            from.save_3dm(&staged).map_err(err)?;
            // Read back as Open reads a .3dm: masters rebuilt from their recipes / embedded
            // bytes (nothing approximated; what cannot be rebuilt keeps its brep, reported).
            let mut read = hd::Document::open_3dm(&staged).map_err(err)?;
            lost = read.restore_masters(crate::exact::replay);
            let file = s.file("paste.narwhal");
            read.save_narwhal(&file).map_err(err)?;
            file
        }
    };
    Ok((paste_file(doc, &file)?, lost))
}

/// Pastes the objects of `.narwhal` `file` (see [`paste`]).
fn paste_file(doc: &mut hd::Document, file: &Path) -> Result<Vec<hd::Id>, String> {
    let clip = hd::Document::open_narwhal(file).map_err(err)?;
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
    // The fragment's group names, kept; a name this document already has takes today's
    // "<name> Copy", "<name> Copy 2", ... (commands._unique_clipboard_name).
    let mut taken: std::collections::HashSet<String> =
        doc.groups().iter().map(|g| g.name.to_lowercase()).collect();
    let mut names = Vec::new();
    for g in &groups {
        let own = clip
            .groups()
            .iter()
            .find(|x| x.id == *g)
            .map(|x| x.name.as_str())
            .unwrap_or_default();
        names.push(unique_name(own, &mut taken, "Group"));
    }
    // Object names stay unique among the document's named objects the same way, a
    // nameless one taking its geometry type's name ("Brep", "NurbsCurve", ...).
    let mut taken_objects: std::collections::HashSet<String> = doc
        .objects()
        .filter(|o| !o.attributes.name.is_empty())
        .map(|o| o.attributes.name.to_lowercase())
        .collect();
    // The copied objects' own render materials (insert_file keeps only materials this
    // document has): pasted as NEW materials, as today's app's Paste adds them
    // (commands._paste_document_fragment material_index).
    let own: Vec<Option<hd::Material>> = clip
        .object_ids()
        .iter()
        .filter_map(|id| clip.object(*id))
        .filter(|o| o.attributes.mode != hd::MODE_BLOCK_MEMBER)
        .map(|o| {
            (o.attributes.material_source == hd::SOURCE_OBJECT)
                .then(|| clip.object_material(o.id, None).ok().flatten().cloned())
                .flatten()
        })
        .collect();
    let mut t = doc.begin("Paste");
    let done = (|| {
        let made = t.insert_file_with(file, None, true).map_err(err)?;
        if made.len() != members.len() {
            return Err("pasted objects do not match the clipboard".to_string());
        }
        let mut added: Vec<(hd::Id, hd::Id)> = Vec::new();
        for (id, m) in made.iter().zip(&own) {
            let Some(m) = m else { continue };
            let mut o = t.document().object(*id).cloned().ok_or("no such object")?;
            if o.attributes.material != hd::Id::NIL {
                continue; // kept by insert_file (a Picture's, or one this document has)
            }
            let new = match added.iter().find(|(from, _)| *from == m.id) {
                Some((_, to)) => *to,
                None => {
                    let name = (1..)
                        .map(|n| {
                            if n == 1 {
                                m.name.clone()
                            } else {
                                format!("{} ({n})", m.name)
                            }
                        })
                        .find(|n| !t.document().materials().iter().any(|x| &x.name == n))
                        .expect("unbounded");
                    let to = t.add_material(&name, m.diffuse).map_err(err)?;
                    t.set_material_transparency(to, m.transparency)
                        .map_err(err)?;
                    added.push((m.id, to));
                    to
                }
            };
            o.attributes.material = new;
            o.attributes.material_source = hd::SOURCE_OBJECT;
            t.replace_object(o).map_err(err)?;
        }
        for id in &made {
            let mut o = t.document().object(*id).cloned().ok_or("no such object")?;
            // rhino3dm's class names (`type(geometry).__name__`) are openNURBS's without
            // the prefix, except the block instance's.
            let kind = match o
                .geometry
                .class
                .strip_prefix("ON_")
                .unwrap_or(&o.geometry.class)
            {
                "InstanceRef" => "InstanceReference",
                other => other,
            };
            let name = unique_name(&o.attributes.name, &mut taken_objects, kind);
            if name != o.attributes.name {
                o.attributes.name = name;
                t.replace_object(o).map_err(err)?;
            }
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

/// Today's commands._unique_clipboard_name: `preferred` (or `fallback`) when free, else
/// "<it> Copy", "<it> Copy 2", ...; compared ignoring case; the result is then taken.
pub(crate) fn unique_name(
    preferred: &str,
    taken: &mut std::collections::HashSet<String>,
    fallback: &str,
) -> String {
    let base = if preferred.is_empty() {
        fallback
    } else {
        preferred
    };
    let mut name = base.to_string();
    let mut n = 2;
    if taken.contains(&name.to_lowercase()) {
        name = format!("{base} Copy");
        while taken.contains(&name.to_lowercase()) {
            name = format!("{base} Copy {n}");
            n += 1;
        }
    }
    taken.insert(name.to_lowercase());
    name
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
