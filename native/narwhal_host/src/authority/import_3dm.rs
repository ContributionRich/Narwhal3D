//! 3DM Import as today's app imports a .3dm (narwhal3d/import_commands.py `_read_3dm` +
//! `_merge_3dm` + `_summary`), with the used-set / remap / name computation done by
//! application_core's fragment import preflight (#684,
//! `narwhal_fragment_import_preflight_*_v1`), never recomputed here.
//!
//! MEASURED (import_commands._read_3dm): the source is read as Open reads it (masters
//! restored, app names given, plain breps adopted as exact masters), scaled by the unit
//! factor, and merged as ONE Import Undo record: block instances and definition members
//! are skipped, every used layer arrives at top level matched by name (a layer that
//! already exists is used as it is, only a NEW layer brings its render material),
//! object/layer linetypes become By Layer / Continuous, used groups arrive as NEW groups
//! (Paste's unique names), used materials as NEW materials shared per source material,
//! and the file's own object names are recorded for Save. Everything not carried is
//! reported BY NAME in the message, in `_read_3dm`'s order.
//!
//! OURS (native document limits, reported in the ledger): the native document refuses
//! duplicate material names, so a carried material takes Paste's "<name> (n)"; it does not
//! read layer/group user text or the render-content table, so those counts are zero.
use super::{err, Authority};
use narwhal_application_core::fragment_import_preflight as pf;
use narwhal_host_document as hd;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// One object the preflight admitted, in source order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ObjectPlan {
    pub flags: u32,
    pub id: [u8; 16],
    pub layer: i32,
    pub material: i32,
    pub groups: Vec<i32>,
    pub save_name: String,
    pub display_name: String,
}

/// The preflight's decoded result.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Plan {
    pub objects: Vec<ObjectPlan>,
    /// (flags, source layer index, effective material index, name), source index order.
    pub layers: Vec<(u32, u32, i32, String)>,
    pub materials: Vec<u32>,
    pub groups: Vec<u32>,
    /// (table kind, source index, name), layers then materials then groups.
    pub unused: Vec<(u32, u32, String)>,
    /// (reason, source index, subject), in the preflight's order.
    pub diagnostics: Vec<(u32, u32, String)>,
    pub skipped_blocks: u32,
    pub definition_members: u32,
}

fn rec(out: &mut Vec<u8>, kind: u32, flags: u32, body: &[u8]) {
    out.extend_from_slice(&pf::ABI_VERSION.to_le_bytes());
    out.extend_from_slice(&((16 + body.len()) as u32).to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(body);
}

fn u32s(b: &mut Vec<u8>, v: &[u32]) {
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
}

/// `id`'s index among `ids` (-1: nil or absent), as rhino3dm's table indices.
fn index_of(id: hd::Id, mut ids: impl Iterator<Item = hd::Id>) -> i32 {
    if id == hd::Id::NIL {
        return -1;
    }
    ids.position(|x| x == id).map_or(-1, |i| i as i32)
}

fn len32(s: &str) -> u32 {
    s.len() as u32
}

/// The preflight request for `source` (opened as Open opens it) merging into a document
/// whose layers are named `dest_layers`.
pub(crate) fn payload(source: &hd::Document, dest_layers: &[String]) -> Vec<u8> {
    let layers = source.layers();
    let materials = source.materials();
    let groups = source.groups();
    let linetypes = source.linetypes();
    let objects: Vec<&hd::Object> = source
        .object_ids()
        .iter()
        .filter_map(|id| source.object(*id))
        .collect();
    let named: Vec<(u32, &str)> = source
        .blocks()
        .iter()
        .map(|b| (pf::NAMED_KIND_INSTANCE_DEF, b.name.as_str()))
        .chain(
            source
                .named_views()
                .iter()
                .map(|v| (pf::NAMED_KIND_NAMED_VIEW, v.name.as_str())),
        )
        .chain(
            source
                .document_text_entries()
                .iter()
                .map(|(k, _)| (pf::NAMED_KIND_DOC_USER_TEXT, k.as_str())),
        )
        .chain(
            source
                .embedded_files()
                .iter()
                .map(|e| (pf::NAMED_KIND_EMBEDDED_FILE, e.name.as_str())),
        )
        .collect();
    let count = |k: u32| named.iter().filter(|(kind, _)| *kind == k).count() as u64;
    let mut out = Vec::new();
    let mut h = Vec::new();
    for v in [
        layers.len() as u64,
        materials.len() as u64,
        groups.len() as u64,
        dest_layers.len() as u64,
        objects.len() as u64,
        linetypes.len() as u64,
        count(pf::NAMED_KIND_INSTANCE_DEF),
        0, // render content: not read by the native document
        count(pf::NAMED_KIND_NAMED_VIEW),
        count(pf::NAMED_KIND_DOC_USER_TEXT),
        count(pf::NAMED_KIND_EMBEDDED_FILE),
    ] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    rec(&mut out, pf::INPUT_KIND_HEADER, 0, &h);
    for (i, l) in layers.iter().enumerate() {
        let material = source
            .layer_material(l.id)
            .map_or(-1, |m| index_of(m.id, materials.iter().map(|m| m.id)));
        let linetype = source
            .layer_linetype(l.id)
            .map_or(-1, |t| index_of(t.id, linetypes.iter().map(|t| t.id)));
        let path = source.layer_full_path(l.id).unwrap_or_default();
        let mut b = Vec::new();
        u32s(&mut b, &[i as u32, material as u32, linetype as u32, 0]);
        b.extend_from_slice(&l.parent.0);
        u32s(&mut b, &[len32(&l.name), len32(&path)]);
        b.extend_from_slice(l.name.as_bytes());
        b.extend_from_slice(path.as_bytes());
        rec(&mut out, pf::INPUT_KIND_LAYER, 0, &b);
    }
    for (i, m) in materials.iter().enumerate() {
        let mut b = Vec::new();
        u32s(&mut b, &[i as u32, len32(&m.name), len32(&m.texture), 0]);
        b.extend_from_slice(m.name.as_bytes());
        b.extend_from_slice(m.texture.as_bytes());
        rec(&mut out, pf::INPUT_KIND_MATERIAL, 0, &b);
    }
    for (i, g) in groups.iter().enumerate() {
        let mut b = Vec::new();
        u32s(&mut b, &[i as u32, 0, len32(&g.name), 0]);
        b.extend_from_slice(g.name.as_bytes());
        rec(&mut out, pf::INPUT_KIND_GROUP, 0, &b);
    }
    for name in dest_layers {
        let mut b = Vec::new();
        u32s(&mut b, &[len32(name), 0]);
        b.extend_from_slice(name.as_bytes());
        rec(&mut out, pf::INPUT_KIND_DEST_LAYER, 0, &b);
    }
    for o in &objects {
        let a = &o.attributes;
        let mut flags = 0;
        if o.geometry.instance.is_some() {
            flags |= pf::OBJ_FLAG_INSTANCE_REFERENCE;
        }
        if a.mode == hd::MODE_BLOCK_MEMBER {
            flags |= pf::OBJ_FLAG_INSTANCE_DEFINITION_MEMBER;
        }
        if a.material_source == hd::SOURCE_OBJECT {
            flags |= pf::OBJ_FLAG_MATERIAL_FROM_OBJECT;
        }
        if a.linetype_source == hd::SOURCE_OBJECT {
            flags |= pf::OBJ_FLAG_LINETYPE_FROM_OBJECT;
        }
        let file_name = source.file_name_of(o.id);
        if file_name.is_some() {
            flags |= pf::OBJ_FLAG_HAS_APP_NAME;
        }
        if matches!(source.picture_image(o.id), Ok(Some(_))) {
            flags |= pf::OBJ_FLAG_CARRIED_PICTURE;
        }
        let layer = index_of(a.layer, layers.iter().map(|l| l.id));
        let material = index_of(a.material, materials.iter().map(|m| m.id));
        let linetype = index_of(a.linetype, linetypes.iter().map(|t| t.id));
        let member: Vec<u32> = a
            .groups
            .iter()
            .map(|g| index_of(*g, groups.iter().map(|x| x.id)) as u32)
            .collect();
        let app = file_name.unwrap_or("");
        let mut b = Vec::new();
        b.extend_from_slice(&o.id.0);
        u32s(
            &mut b,
            &[
                layer as u32,
                material as u32,
                linetype as u32,
                member.len() as u32,
                len32(&a.name),
                len32(app),
                0,
                0,
            ],
        );
        u32s(&mut b, &member);
        b.extend_from_slice(a.name.as_bytes());
        b.extend_from_slice(app.as_bytes());
        rec(&mut out, pf::INPUT_KIND_OBJECT, flags, &b);
    }
    for (kind, name) in &named {
        let mut b = Vec::new();
        u32s(&mut b, &[len32(name), 0]);
        b.extend_from_slice(name.as_bytes());
        rec(&mut out, pf::INPUT_KIND_NAMED_ENTRY, *kind, &b);
    }
    out
}

/// Run the preflight over `payload` through its C ABI: prepare, read, release.
pub(crate) fn run(payload: &[u8]) -> Result<Plan, i32> {
    let request = pf::FragmentImportPreflightPrepareV1 {
        abi_version: pf::ABI_VERSION,
        record_size: std::mem::size_of::<pf::FragmentImportPreflightPrepareV1>() as u32,
        payload: payload.as_ptr(),
        payload_len: payload.len() as u64,
        flags: 0,
    };
    let mut token = 0u64;
    // SAFETY: `request` and `payload` outlive the call; `token` is exclusive storage.
    let status = unsafe { pf::narwhal_fragment_import_preflight_prepare_v1(&request, &mut token) };
    if status != 0 {
        return Err(status);
    }
    // SAFETY: a length query (null, 0), then a copy into `bytes` of exactly that length.
    let n =
        unsafe { pf::narwhal_fragment_import_preflight_read_v1(token, std::ptr::null_mut(), 0) };
    let mut bytes = vec![0u8; n.max(0) as usize];
    let read = unsafe {
        pf::narwhal_fragment_import_preflight_read_v1(token, bytes.as_mut_ptr(), bytes.len())
    };
    // SAFETY: this call owns `token`.
    unsafe { pf::narwhal_fragment_import_preflight_release_v1(token) };
    if n < 0 || read != n {
        return Err(-(n.min(read)) as i32);
    }
    decode(&bytes).ok_or(13)
}

struct Cursor<'a>(&'a [u8], usize);
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.0.get(self.1..self.1.checked_add(n)?)?;
        self.1 += n;
        Some(s)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn i32(&mut self) -> Option<i32> {
        Some(self.u32()? as i32)
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn text(&mut self, n: u32) -> Option<String> {
        Some(std::str::from_utf8(self.take(n as usize)?).ok()?.to_owned())
    }
    /// A record prefix of `kind`: (flags, end).
    fn record(&mut self, kind: u32) -> Option<(u32, usize)> {
        let start = self.1;
        let _abi = self.u32()?;
        let size = self.u32()? as usize;
        (self.u32()? == kind).then_some(())?;
        Some((self.u32()?, start + size))
    }
}

fn decode(bytes: &[u8]) -> Option<Plan> {
    let mut c = Cursor(bytes, 0);
    let _abi = c.u32()?;
    let _size = c.u32()?;
    let _token = c.u64()?;
    let counts: Vec<u64> = (0..8).map(|_| c.u64()).collect::<Option<_>>()?;
    let mut plan = Plan {
        skipped_blocks: c.u32()?,
        definition_members: c.u32()?,
        ..Plan::default()
    };
    for _ in 0..counts[0] {
        let (flags, end) = c.record(pf::OUT_KIND_OBJECT_PLAN)?;
        let id: [u8; 16] = c.take(16)?.try_into().ok()?;
        let layer = c.i32()?;
        let material = c.i32()?;
        let _lt_source = c.u32()?;
        let _lt_index = c.i32()?;
        let ng = c.u32()?;
        let ns = c.u32()?;
        let nd = c.u32()?;
        let _reserved = c.u32()?;
        let groups = (0..ng).map(|_| c.i32()).collect::<Option<_>>()?;
        let save_name = c.text(ns)?;
        let display_name = c.text(nd)?;
        (c.1 == end).then_some(())?;
        plan.objects.push(ObjectPlan {
            flags,
            id,
            layer,
            material,
            groups,
            save_name,
            display_name,
        });
    }
    for _ in 0..counts[1] {
        let (flags, end) = c.record(pf::OUT_KIND_USED_LAYER)?;
        let index = c.u32()?;
        let material = c.i32()?;
        let n = c.u32()?;
        let _reserved = c.u32()?;
        let name = c.text(n)?;
        (c.1 == end).then_some(())?;
        plan.layers.push((flags, index, material, name));
    }
    for (kind, count, out) in [
        (pf::OUT_KIND_USED_MATERIAL, counts[2], &mut plan.materials),
        (pf::OUT_KIND_USED_GROUP, counts[3], &mut plan.groups),
    ] {
        for _ in 0..count {
            let (_, end) = c.record(kind)?;
            let index = c.u32()?;
            let n = c.u32()?;
            let _name = c.text(n)?;
            (c.1 == end).then_some(())?;
            out.push(index);
        }
    }
    for _ in 0..counts[4] + counts[5] + counts[6] {
        let (table, end) = c.record(pf::OUT_KIND_UNUSED_RESOURCE)?;
        let index = c.u32()?;
        let n = c.u32()?;
        let name = c.text(n)?;
        (c.1 == end).then_some(())?;
        plan.unused.push((table, index, name));
    }
    for _ in 0..counts[7] {
        let (reason, end) = c.record(pf::OUT_KIND_DIAGNOSTIC)?;
        let index = c.u32()?;
        let n = c.u32()?;
        let subject = c.text(n)?;
        (c.1 == end).then_some(())?;
        plan.diagnostics.push((reason, index, subject));
    }
    (c.1 == bytes.len()).then_some(plan)
}

/// Python `repr(str)`: single quotes unless the text holds one and no double quote.
pub(crate) fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let code = c as u32;
                out.push_str(&if code <= 0xff {
                    format!("\\x{code:02x}")
                } else if code <= 0xffff {
                    format!("\\u{code:04x}")
                } else {
                    format!("\\U{code:08x}")
                });
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// import_commands._named: `label: N ('a', 'b', ... and K more)`; a blank name is
/// "(unnamed)".
pub(crate) fn named(label: &str, names: &[String]) -> String {
    const LIMIT: usize = 12;
    let shown: Vec<String> = names
        .iter()
        .take(LIMIT)
        .map(|n| py_repr(if n.is_empty() { "(unnamed)" } else { n }))
        .collect();
    let more = if names.len() > LIMIT {
        format!(" and {} more", names.len() - LIMIT)
    } else {
        String::new()
    };
    format!("{label}: {} ({}{more})", names.len(), shown.join(", "))
}

/// Python `format(x, "g")`.
fn format_g(x: f64) -> String {
    if x == 0.0 || !x.is_finite() {
        return format!("{x}");
    }
    let exp = format!("{x:.5e}")
        .split_once('e')
        .and_then(|(_, e)| e.parse::<i32>().ok())
        .unwrap_or(0);
    if (-4..6).contains(&exp) {
        let decimals = (5 - exp).max(0) as usize;
        let t = format!("{x:.decimals$}");
        if t.contains('.') {
            t.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            t
        }
    } else {
        let t = format!("{x:.5e}");
        let (m, _) = t.split_once('e').unwrap_or((&t, "0"));
        let m = if m.contains('.') {
            m.trim_end_matches('0').trim_end_matches('.')
        } else {
            m
        };
        format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// `_read_3dm`'s notes after the scale note (block note, then "NOT imported -- ..."),
/// from the preflight's records. `linetype_table` is the source's linetype count.
pub(crate) fn dropped_notes(plan: &Plan, linetype_table: usize) -> Vec<String> {
    let subjects = |reason: u32| -> Vec<(u32, String)> {
        plan.diagnostics
            .iter()
            .filter(|(r, _, _)| *r == reason)
            .map(|(_, i, s)| (*i, s.clone()))
            .collect()
    };
    // `_read_3dm` walks used layers in first-use order (a dict), the preflight in index
    // order: re-order per-layer findings by first use.
    let mut first_use: Vec<u32> = Vec::new();
    for o in &plan.objects {
        let l = o.layer as u32;
        if !first_use.contains(&l) {
            first_use.push(l);
        }
    }
    let by_use = |reason: u32| -> Vec<String> {
        let mut v = subjects(reason);
        v.sort_by_key(|(i, _)| first_use.iter().position(|l| l == i));
        v.into_iter().map(|(_, s)| s).collect()
    };
    let names =
        |reason: u32| -> Vec<String> { subjects(reason).into_iter().map(|(_, s)| s).collect() };
    let mut notes = Vec::new();
    let definitions = names(pf::DIAG_INSTANCE_DEFINITIONS_UNSUPPORTED);
    let blocks = if !definitions.is_empty() || plan.definition_members > 0 {
        format!(
            "{}, {} member object(s)",
            named("definitions", &definitions),
            plan.definition_members
        )
    } else {
        String::new()
    };
    if plan.skipped_blocks > 0 {
        notes.push(format!(
            "skipped {} block instance(s): importing block definitions is not implemented yet{}",
            plan.skipped_blocks,
            if blocks.is_empty() {
                String::new()
            } else {
                format!(" ({blocks})")
            }
        ));
    } else if !blocks.is_empty() {
        notes.push(format!(
            "NOT imported: block definitions are not implemented yet ({blocks})"
        ));
    }
    let mut dropped = Vec::new();
    let mut push = |label: &str, list: Vec<String>| {
        if !list.is_empty() {
            dropped.push(named(label, &list));
        }
    };
    push(
        "layers holding no imported object",
        names(pf::DIAG_UNUSED_LAYER_NAMED),
    );
    push(
        "sublayer hierarchy (placed at top level; the Undo snapshot cannot restore nested layers yet)",
        by_use(pf::DIAG_LAYER_SUBLAYER_FLATTENED),
    );
    push("layer user text", by_use(pf::DIAG_LAYER_USER_TEXT_DROPPED));
    push(
        "groups with no imported member",
        names(pf::DIAG_UNUSED_GROUP_NAMED),
    );
    push("group user text", names(pf::DIAG_GROUP_USER_TEXT_DROPPED));
    push(
        "materials no imported object or new layer uses",
        names(pf::DIAG_UNUSED_MATERIAL_NAMED),
    );
    if linetype_table > 0 {
        dropped.push(format!(
            "linetypes: {linetype_table} (the Undo snapshot cannot restore the linetype table yet; names unreadable through rhino3dm)"
        ));
    }
    let mut push = |label: &str, list: Vec<String>| {
        if !list.is_empty() {
            dropped.push(named(label, &list));
        }
    };
    push(
        "object linetypes (now By Layer)",
        names(pf::DIAG_OBJECT_LINETYPE_FORCED_BY_LAYER),
    );
    push(
        "layer linetypes (now Continuous)",
        by_use(pf::DIAG_LAYER_LINETYPE_FORCED_CONTINUOUS),
    );
    push("embedded files", names(pf::DIAG_UNUSED_EMBEDDED_FILE_NAMED));
    push("render content", names(pf::DIAG_RENDER_CONTENT_UNSUPPORTED));
    push("named views", names(pf::DIAG_NAMED_VIEW_UNSUPPORTED));
    push(
        "document user text entries",
        names(pf::DIAG_DOCUMENT_USER_TEXT_UNSUPPORTED),
    );
    if !dropped.is_empty() {
        notes.push(format!("NOT imported -- {}", dropped.join("; ")));
    }
    notes
}

/// import_commands._summary.
pub(crate) fn summary(path: &Path, plan: &Plan, n: usize, notes: &[String]) -> String {
    let mut kinds = std::collections::BTreeMap::<&str, usize>::new();
    for o in &plan.objects {
        *kinds.entry(o.display_name.as_str()).or_default() += 1;
    }
    let what: Vec<String> = kinds
        .iter()
        .map(|(b, c)| format!("{c} {}{}", b.to_lowercase(), if *c != 1 { "s" } else { "" }))
        .collect();
    let file = path.file_name().map_or_else(
        || path.display().to_string(),
        |f| f.to_string_lossy().into_owned(),
    );
    let mut msg = format!("Imported {n} object(s) from {file}");
    if !what.is_empty() {
        msg.push_str(": ");
        msg.push_str(&what.join(", "));
    }
    if !notes.is_empty() {
        msg.push_str(". ");
        msg.push_str(&notes.join("; "));
    }
    msg
}

/// Python `_unique_clipboard_name` (clip's twin of it).
fn unique(preferred: &str, taken: &mut HashSet<String>, fallback: &str) -> String {
    crate::clip::unique_name(preferred, taken, fallback)
}

fn scale_matrix(f: f64) -> [f64; 16] {
    let mut m = [0.0; 16];
    m[0] = f;
    m[5] = f;
    m[10] = f;
    m[15] = 1.0;
    m
}

/// Puts the objects `ids` of `source` on a layer named as `layer`, which Import then matches.
fn put_on_layer(
    source: &mut hd::Document,
    ids: &HashSet<hd::Id>,
    layer: &hd::Layer,
) -> Result<(), hd::Error> {
    let mut t = source.begin("Lost layer");
    let name = layer.name.to_lowercase();
    let mut all = t.document().layers().iter();
    let to = all.find(|l| l.name.to_lowercase() == name).map(|l| l.id);
    let to = match to {
        Some(id) => id,
        None => t.add_layer(hd::Layer {
            id: hd::Id::new_random(),
            parent: hd::Id::NIL,
            ..layer.clone()
        })?,
    };
    for id in ids {
        if let Some(mut o) = t.document().object(*id).cloned() {
            o.attributes.layer = to;
            t.replace_object(o)?;
        }
    }
    t.commit();
    Ok(())
}

pub(crate) struct Scratch(pub(crate) std::path::PathBuf);
impl Scratch {
    /// A new folder in the system's temporary folder, deleted with this.
    pub(crate) fn new(name: &str) -> Result<Self, String> {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "{name}-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        )));
        std::fs::create_dir_all(&scratch.0).map_err(|e| e.to_string())?;
        Ok(scratch)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Authority {
    /// Import a .3dm as today's app's Import command does (module docs); ONE Undo record.
    /// Returns the app's message.
    pub fn import_3dm_message(&mut self, path: &Path) -> Result<String, String> {
        self.import_3dm("Import", path, None).map(|(_, said)| said)
    }

    /// [`Authority::import_3dm_message`] as the Undo step `label`, with the number of objects
    /// that arrived. `rescued`: the file is a rescued one, these objects of it lost their
    /// layer and go to the current one, and it is an error when no object can be imported.
    pub(crate) fn import_3dm(
        &mut self,
        label: &str,
        path: &Path,
        rescued: Option<&HashSet<hd::Id>>,
    ) -> Result<(usize, String), String> {
        let mut source = hd::Document::open_3dm(path).map_err(err)?;
        let _lost = source.restore_masters(crate::exact::replay);
        source.assign_app_names();
        if cfg!(feature = "exact") {
            let _ = source.adopt_exact_masters();
        }
        let current = self.layer()?;
        let no_layer = rescued.filter(|ids| !ids.is_empty());
        if let Some(ids) = no_layer {
            let layer = self.doc.layer(current).ok_or("no current layer")?;
            put_on_layer(&mut source, ids, layer).map_err(err)?;
        }
        let dest_layers: Vec<String> = self.doc.layers().iter().map(|l| l.name.clone()).collect();
        let plan = run(&payload(&source, &dest_layers)).map_err(|status| {
            if status == pf::MISSING_LAYER {
                "Import: an object's source layer is missing, nothing was imported".to_string()
            } else {
                format!("Import: the 3DM import preflight failed ({status}), nothing was imported")
            }
        })?;
        let (from, to) = (source.units().0, self.doc.units().0);
        let factor = hd::Document::unit_scale(from, to).unwrap_or(1.0);
        let mut notes = Vec::new();
        if (factor - 1.0).abs() > 1e-15 {
            notes.push(format!(
                "scaled from {} to {} by {}",
                source.unit_system_name(),
                self.doc.unit_system_name(),
                format_g(factor)
            ));
        }
        let moved = no_layer.map_or(0, |ids| {
            let moved = plan.objects.iter().filter(|o| ids.contains(&hd::Id(o.id)));
            moved.count()
        });
        if moved > 0 {
            notes.push(format!(
                "{moved} object(s) lost their layer and are on the current layer"
            ));
        }
        notes.extend(dropped_notes(&plan, source.linetypes().len()));
        if plan.objects.is_empty() && rescued.is_some() {
            return Err(format!("no object to import. {}", notes.join("; ")));
        }

        // The staged source: exactly the plan's objects, flattened, By Layer, scaled.
        let scratch = Scratch::new("nw-import3dm")?;
        let mut staged = scratch.0.join("import.narwhal");
        let keep: HashSet<[u8; 16]> = plan.objects.iter().map(|o| o.id).collect();
        let source_materials: Vec<hd::Material> = source.materials().to_vec();
        let source_groups: Vec<hd::Group> = source.groups().to_vec();
        let pictures = plan
            .objects
            .iter()
            .filter(|p| matches!(source.picture_image(hd::Id(p.id)), Ok(Some(_))))
            .count();
        if !plan.objects.is_empty() {
            let mut t = source.begin("Stage");
            let staged_ok = (|| -> Result<(), hd::Error> {
                for id in t.document().object_ids().to_vec() {
                    let o = t.document().object(id).cloned();
                    let Some(o) = o else { continue };
                    if o.attributes.mode == hd::MODE_BLOCK_MEMBER {
                        continue; // goes with its definition below
                    }
                    if !keep.contains(&id.0) {
                        t.delete_object(id)?;
                        continue;
                    }
                    if o.attributes.linetype_source != hd::SOURCE_LAYER
                        || o.attributes.linetype != hd::Id::NIL
                    {
                        t.set_object_linetype(id, hd::SOURCE_LAYER, hd::Id::NIL)?;
                    }
                    if (factor - 1.0).abs() > 1e-15 {
                        let moved = t.document().transformed_object(id, &scale_matrix(factor))?;
                        t.replace_object(moved)?;
                    }
                    // A master Open adopted from the file's own faces is the geometry now
                    // (bridge.adopt_brep tags it ANALYTIC_MASTER): the package says so.
                    let o = t.document().object(id).cloned();
                    if let Some(o) = o.filter(|o| {
                        o.master.is_some()
                            && o.geometry.user_string(hd::REPRESENTATION_KEY)
                                != Some(hd::ANALYTIC_MASTER)
                    }) {
                        let tagged = t.document().object_with_geometry_user_string(
                            &o,
                            hd::REPRESENTATION_KEY,
                            Some(hd::ANALYTIC_MASTER),
                        )?;
                        t.replace_object(tagged)?;
                    }
                }
                for l in t.document().layers().to_vec() {
                    if t.document().layer_linetype(l.id).is_some() {
                        t.set_layer_linetype(l.id, None)?;
                    }
                }
                for l in t.document().layers().to_vec() {
                    if l.parent != hd::Id::NIL {
                        t.move_layer(l.id, hd::Id::NIL)?;
                    }
                }
                if !t.document().blocks().is_empty() {
                    t.purge()?;
                }
                Ok(())
            })();
            if let Err(e) = staged_ok {
                t.cancel();
                return Err(format!(
                    "Import: 3DM publication failed, nothing was imported: {}",
                    e.message()
                ));
            }
            t.commit();
            // The staged package carries the names Open gave (the fragment's names), not
            // the file's own: those are recorded on the destination below.
            for p in &plan.objects {
                let id = hd::Id(p.id);
                if let Some(name) = source.object(id).map(|o| o.attributes.name.clone()) {
                    source.record_file_name(id, &name);
                }
            }
            // The package keeps exact masters byte for byte; an object whose recorded
            // master could not be restored travels as the .3dm carries it (recipe and
            // proxy), exactly as the file's own objects would arrive.
            let r = source.save_narwhal(&staged);
            if r.is_err() {
                staged = scratch.0.join("import.3dm");
                source.save_3dm_copy(&staged).map_err(err)?;
            }
        }

        let tables = (self.doc.groups().len(), self.doc.materials().len());
        let layers_before: HashSet<hd::Id> = self.doc.layers().iter().map(|l| l.id).collect();
        let mut taken_objects: HashSet<String> = self
            .doc
            .objects()
            .filter(|o| !o.attributes.name.is_empty())
            .map(|o| o.attributes.name.to_lowercase())
            .collect();
        let mut taken_groups: HashSet<String> = self
            .doc
            .groups()
            .iter()
            .map(|g| g.name.to_lowercase())
            .collect();
        let mut t = self.doc.begin(label);
        let done = (|| -> Result<Vec<hd::Id>, String> {
            if plan.objects.is_empty() {
                return Ok(Vec::new());
            }
            let made = t.insert_file_with(&staged, None, true).map_err(err)?;
            if made.len() != plan.objects.len() {
                return Err("the staged objects do not match the import plan".into());
            }
            // Materials: one NEW material per source material (a key shared by objects
            // and new layers), named as Paste names one.
            let mut materials: HashMap<i32, hd::Id> = HashMap::new();
            let material = |t: &mut hd::Transaction<'_>,
                            materials: &mut HashMap<i32, hd::Id>,
                            index: i32|
             -> Result<hd::Id, String> {
                if let Some(id) = materials.get(&index) {
                    return Ok(*id);
                }
                let m = source_materials
                    .get(index as usize)
                    .ok_or("the import plan names a missing material")?;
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
                let id = t.add_material(&name, m.diffuse).map_err(err)?;
                t.set_material_transparency(id, m.transparency)
                    .map_err(err)?;
                materials.insert(index, id);
                Ok(id)
            };
            // Only a layer this Import creates brings its render material.
            for (flags, _, mat, name) in &plan.layers {
                if flags & pf::OUT_LAYER_HAS_MATERIAL_KEY == 0 {
                    continue;
                }
                let wanted = name.to_lowercase();
                let layer = t
                    .document()
                    .layers()
                    .iter()
                    .find(|l| !layers_before.contains(&l.id) && l.name.to_lowercase() == wanted)
                    .map(|l| l.id);
                if let Some(layer) = layer {
                    let m = material(&mut t, &mut materials, *mat)?;
                    t.set_layer_material(layer, Some(m)).map_err(err)?;
                }
            }
            // Groups: every used group NEW, in source order, with Paste's unique names.
            let mut fresh: HashMap<i32, hd::Id> = HashMap::new();
            for index in &plan.groups {
                let own = source_groups
                    .get(*index as usize)
                    .map_or("", |g| g.name.as_str());
                let name = unique(own, &mut taken_groups, "Group");
                fresh.insert(*index as i32, t.add_group(&name).map_err(err)?);
            }
            for (id, p) in made.iter().zip(&plan.objects) {
                let mut o = t.document().object(*id).cloned().ok_or("no such object")?;
                let kind = o
                    .geometry
                    .class
                    .strip_prefix("ON_")
                    .unwrap_or(&o.geometry.class)
                    .to_string();
                if no_layer.is_some_and(|ids| ids.contains(&hd::Id(p.id))) {
                    o.attributes.layer = current;
                }
                let name = unique(&o.attributes.name, &mut taken_objects, &kind);
                o.attributes.name = name;
                if p.material >= 0 {
                    if o.attributes.material != hd::Id::NIL {
                        // kept by insert_file: a Picture's own (re-keyed) material
                        materials.entry(p.material).or_insert(o.attributes.material);
                    } else {
                        o.attributes.material = material(&mut t, &mut materials, p.material)?;
                    }
                    o.attributes.material_source = hd::SOURCE_OBJECT;
                }
                o.attributes.groups = p
                    .groups
                    .iter()
                    .filter_map(|g| fresh.get(g).copied())
                    .collect();
                t.replace_object(o).map_err(err)?;
            }
            Ok(made)
        })();
        let made = match done {
            Ok(made) => {
                t.commit();
                made
            }
            Err(e) => {
                t.cancel();
                return Err(format!(
                    "Import: 3DM publication failed, nothing was imported: {e}"
                ));
            }
        };
        let carried: Vec<String> = [
            (self.doc.groups().len() - tables.0, "group(s)"),
            (self.doc.materials().len() - tables.1, "material(s)"),
            (pictures, "Picture image(s)"),
        ]
        .iter()
        .filter(|(c, _)| *c > 0)
        .map(|(c, l)| format!("{c} {l}"))
        .collect();
        if !carried.is_empty() {
            let at = usize::from(notes.first().is_some_and(|n| n.starts_with("scaled")));
            notes.insert(at, format!("carried {}", carried.join(", ")));
        }
        // The file's own names, written back by Save (model.app_names).
        for (id, p) in made.iter().zip(&plan.objects) {
            let now = self.doc.object(*id).map(|o| o.attributes.name.clone());
            if now.as_deref().is_some_and(|n| n != p.save_name) {
                self.doc.record_file_name(*id, &p.save_name);
            }
        }
        Ok((made.len(), summary(path, &plan, made.len(), &notes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MEASURED: written by spike/test_import_3dm_resources.py `source_file` (rhino3dm
    /// 8.35, base 69762cddf) -- groups, per-object materials, a linetype, an embedded-image
    /// Picture, unnamed and duplicate-named objects, a sublayer, a block instance and
    /// unused table entries, in Inches.
    fn reference() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/import_3dm/reference.3dm")
    }

    /// The destination `test_import` builds: group "Assembly", an existing layer
    /// "Parts", three materials, a dashed linetype and one object "Existing".
    fn destination() -> Authority {
        let mut a = Authority::new().unwrap();
        let mut t = a.doc.begin("setup");
        let base = t.document().layers()[0].clone();
        let layer0 = base.id;
        t.add_layer(hd::Layer {
            id: hd::Id::new_random(),
            name: "Parts".into(),
            color: [9, 9, 9, 255],
            ..base
        })
        .unwrap();
        t.add_group("Assembly").unwrap();
        for n in ["M1", "M2", "M3"] {
            t.add_material(n, [255, 255, 255, 255]).unwrap();
        }
        t.add_linetype("Dashed", vec![(1.0, true), (0.5, false)])
            .unwrap();
        let curve = hd::build::nurbs_curve(
            3,
            false,
            2,
            2,
            &[-1.0, 0.0, 0.0, -2.0, 0.0, 0.0],
            &[0.0, 1.0],
        )
        .unwrap();
        let mut o = t.document().new_object(curve, layer0).unwrap();
        o.attributes.name = "Existing".into();
        t.add_object(o).unwrap();
        t.commit();
        a.doc.clear_history();
        a
    }

    /// GOLDEN: today's `_summary` for this file into this destination -- every fragment
    /// test_import asserts, in `_read_3dm`'s order; the object names are the ones
    /// Open gives (model.assign_app_names).
    const GOLDEN: &str = "Imported 5 object(s) from reference.3dm: 1 line1, 1 surface1, \
1 block solid, 1 mat ball, 1 mat ball (2). scaled from Inches to Millimeters by 25.4; \
carried 1 group(s), 2 material(s), 1 Picture image(s); skipped 1 block instance(s): \
importing block definitions is not implemented yet (definitions: 1 ('Bolt block'), 1 member \
object(s)); NOT imported -- layers holding no imported object: 1 ('Empty'); sublayer \
hierarchy (placed at top level; the Undo snapshot cannot restore nested layers yet): 1 \
('Parts::Holes'); groups with no imported member: 1 ('Lonely'); materials no imported \
object or new layer uses: 1 ('Unused Paint'); linetypes: 1 (the Undo snapshot cannot \
restore the linetype table yet; names unreadable through rhino3dm); object linetypes (now \
By Layer): 1 ('mat ball (2)'); embedded files: 1 ('unused.png'); document user text \
entries: 1 ('source-key')";

    #[test]
    fn import_3dm_matches_todays_message_tables_and_names() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = destination();
        let before = a.doc.object_ids().len();
        let msg = a.import_message(&reference()).unwrap();
        assert_eq!(msg, GOLDEN);
        assert_eq!(a.doc.undo_count(), 1, "ONE Import Undo record");
        let doc = &a.doc;
        assert_eq!(doc.object_ids().len(), before + 5);
        let names: Vec<String> = doc.objects().map(|o| o.attributes.name.clone()).collect();
        let by_name = |n: &str| {
            doc.objects()
                .find(|o| o.attributes.name == n)
                .unwrap_or_else(|| panic!("{n} not in {names:?}"))
                .clone()
        };
        let ball = by_name("mat ball");
        let line = by_name("mat ball (2)");
        // per-object material remapped to a NEW destination material
        let m = doc.object_material(ball.id, None).unwrap().unwrap();
        assert_eq!(m.name, "Red Steel");
        assert_eq!(ball.attributes.material_source, hd::SOURCE_OBJECT);
        // both members in ONE new group "Assembly Copy"; the existing group gains none
        assert_eq!(ball.attributes.groups.len(), 1);
        assert_eq!(ball.attributes.groups, line.attributes.groups);
        let g = doc
            .groups()
            .iter()
            .find(|g| g.id == ball.attributes.groups[0])
            .unwrap();
        assert_eq!(g.name, "Assembly Copy");
        // object linetype reset to By Layer
        assert_eq!(line.attributes.linetype_source, hd::SOURCE_LAYER);
        assert_eq!(line.attributes.linetype, hd::Id::NIL);
        // layers: the existing "Parts" used as it is; "Holes" at top level, no "Empty"
        let parts: Vec<_> = doc.layers().iter().filter(|l| l.name == "Parts").collect();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].color, [9, 9, 9, 255]);
        assert_eq!(ball.attributes.layer, parts[0].id);
        let holes = doc.layers().iter().find(|l| l.name == "Holes").unwrap();
        assert_eq!(holes.parent, hd::Id::NIL);
        assert!(!doc.layers().iter().any(|l| l.name == "Empty"));
        // no block definition arrives
        assert!(doc.blocks().is_empty());
        // the Picture keeps its embedded image
        let picture = by_name("Surface1");
        assert!(doc.picture_image(picture.id).unwrap().is_some());
        // a save writes the file's own names back
        let dir = std::env::temp_dir().join(format!("nw-import3dm-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let saved = dir.join("merged.3dm");
        a.doc.save_3dm_copy(&saved).unwrap();
        let reopened = hd::Document::open_3dm(&saved).unwrap();
        let mut names: Vec<String> = reopened
            .objects()
            .map(|o| o.attributes.name.clone())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["", "", "Existing", "block solid", "mat ball", "mat ball"]
        );
        let _ = std::fs::remove_dir_all(&dir);
        // one Undo removes objects, groups and materials together
        a.doc.undo().unwrap();
        assert_eq!(a.doc.object_ids().len(), before);
        assert_eq!(a.doc.groups().len(), 1);
        assert_eq!(a.doc.materials().len(), 3);
    }

    /// The scaled solid keeps an exact master: Inches -> Millimeters by 25.4 (volume
    /// 6 in^3), never a faceted proxy.
    #[cfg(feature = "exact")]
    #[test]
    fn import_3dm_scales_exact_masters() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = destination();
        a.import_message(&reference()).unwrap();
        let solid = a
            .doc
            .objects()
            .find(|o| o.attributes.name == "block solid")
            .unwrap();
        let master = solid
            .master
            .as_ref()
            .expect("an adopted master travels with the import");
        let m = hd::Master::measure(master.bintools.clone()).unwrap();
        assert_eq!(
            m.summary.get("airtight"),
            Some(&serde_json::Value::Bool(true))
        );
        let v = m.summary.get("volume").and_then(|v| v.as_f64()).unwrap();
        let want = 6.0 * 25.4f64.powi(3);
        assert!((v - want).abs() <= want * 1e-9, "{v} != {want}");
    }

    /// Into a document opened from the same file (so its linetype ids exist here), an
    /// object linetype still becomes By Layer.
    #[test]
    fn import_3dm_linetypes_are_by_layer_even_when_the_ids_exist() {
        if !hd::opennurbs_available() {
            return;
        }
        let (mut a, _, _) = Authority::open_reported(&reference()).unwrap();
        assert!(!a.doc.linetypes().is_empty());
        let before: HashSet<hd::Id> = a.doc.object_ids().iter().copied().collect();
        a.import_message(&reference()).unwrap();
        let new: Vec<&hd::Object> = a
            .doc
            .objects()
            .filter(|o| !before.contains(&o.id))
            .collect();
        assert_eq!(new.len(), 5);
        for o in new {
            assert_eq!(o.attributes.linetype, hd::Id::NIL, "{}", o.attributes.name);
            assert_eq!(o.attributes.linetype_source, hd::SOURCE_LAYER);
        }
    }

    #[test]
    fn named_and_repr_match_python() {
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a\\b'\"c"), "'a\\\\b\\'\"c'");
        let many: Vec<String> = (0..14).map(|i| format!("n{i}")).collect();
        assert!(named("x", &many).ends_with("'n11' and 2 more)"));
        assert_eq!(named("x", &["".into()]), "x: 1 ('(unnamed)')");
        assert_eq!(format_g(25.4), "25.4");
        assert_eq!(format_g(1.0 / 25.4), "0.0393701");
        assert_eq!(format_g(1e-6), "1e-06");
        assert_eq!(format_g(1_000_000.0), "1e+06");
    }
}
