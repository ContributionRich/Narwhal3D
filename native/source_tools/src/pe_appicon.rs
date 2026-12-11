//! Static APPICON admission only: no PE execution and no claim about HWND/DPI behavior.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io::Read, path::Path};

const MAX_PE: usize = 512 * 1024 * 1024;
const MAX_RESOURCE: usize = 32 * 1024 * 1024;
fn span(b: &[u8], o: usize, n: usize) -> Result<&[u8], String> {
    b.get(o..o.checked_add(n).ok_or("offset overflow")?)
        .ok_or_else(|| "truncated PE/icon data".into())
}
fn u16at(b: &[u8], o: usize) -> Result<u16, String> {
    Ok(u16::from_le_bytes(span(b, o, 2)?.try_into().unwrap()))
}
fn u32at(b: &[u8], o: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(span(b, o, 4)?.try_into().unwrap()))
}
fn bounded_file(p: &Path, max: usize) -> Result<Vec<u8>, String> {
    let mut b = Vec::new();
    std::fs::File::open(p)
        .map_err(|e| format!("{}: {e}", p.display()))?
        .take(max as u64 + 1)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    if b.len() > max {
        return Err("PE/icon file size limit exceeded".into());
    }
    Ok(b)
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Id(u32),
    Name(String),
}
struct Resources<'a> {
    data: &'a [u8],
    base: usize,
    size: usize,
    sections: Vec<(u32, u32, usize)>,
    entries_left: std::cell::Cell<usize>,
}
impl<'a> Resources<'a> {
    fn parse(b: &'a [u8]) -> Result<Self, String> {
        if span(b, 0, 2)? != b"MZ" {
            return Err("missing DOS signature".into());
        }
        let pe = u32at(b, 0x3c)? as usize;
        if span(b, pe, 4)? != b"PE\0\0" {
            return Err("missing PE signature".into());
        }
        let count = u16at(b, pe + 6)? as usize;
        if count == 0 || count > 96 {
            return Err("invalid PE section count".into());
        }
        let opt = pe + 24;
        let opt_size = u16at(b, pe + 20)? as usize;
        let optional = span(b, opt, opt_size)?;
        let (dirs, number) = match u16at(optional, 0)? {
            0x10b => (96, 92),
            0x20b => (112, 108),
            _ => return Err("unsupported PE optional header".into()),
        };
        if u32at(optional, number)? < 3 {
            return Err("missing PE resource directory".into());
        }
        let rva = u32at(optional, dirs + 16)?;
        let size = u32at(optional, dirs + 20)? as usize;
        if !(16..=MAX_RESOURCE).contains(&size) {
            return Err("invalid PE resource size".into());
        }
        let mut sections = Vec::new();
        for i in 0..count {
            let s = span(b, opt + opt_size + i * 40, 40)?;
            let va = u32at(s, 12)?;
            let raw = u32at(s, 16)?;
            let offset = u32at(s, 20)? as usize;
            span(b, offset, raw as usize)?;
            if va.checked_add(raw).is_none() {
                return Err("section RVA overflow".into());
            }
            sections.push((va, raw, offset));
        }
        let mut result = Self {
            data: b,
            base: 0,
            size,
            sections,
            entries_left: std::cell::Cell::new(65536),
        };
        result.base = result.rva(rva, size)?;
        Ok(result)
    }
    fn rva(&self, rva: u32, n: usize) -> Result<usize, String> {
        let mut found = None;
        for &(va, len, offset) in &self.sections {
            if let Some(delta) = rva.checked_sub(va) {
                if (delta as usize)
                    .checked_add(n)
                    .is_some_and(|end| end <= len as usize)
                {
                    if found.is_some() {
                        return Err("ambiguous section RVA".into());
                    }
                    found = Some(offset + delta as usize);
                }
            }
        }
        found.ok_or_else(|| "unmapped resource RVA".into())
    }
    fn resource(&self, o: usize, n: usize) -> Result<&'a [u8], String> {
        if o.checked_add(n).is_none_or(|end| end > self.size) {
            return Err("resource directory out of bounds".into());
        }
        span(self.data, self.base + o, n)
    }
    fn directory(&self, o: usize) -> Result<BTreeMap<Key, u32>, String> {
        let h = self.resource(o, 16)?;
        let named = u16at(h, 12)? as usize;
        let count = named + u16at(h, 14)? as usize;
        if count > 4096 {
            return Err("resource entry limit exceeded".into());
        }
        self.entries_left.set(
            self.entries_left
                .get()
                .checked_sub(count)
                .ok_or("resource traversal budget exceeded")?,
        );
        let entries = self.resource(o + 16, count * 8)?;
        let mut result = BTreeMap::new();
        for i in 0..count {
            let name = u32at(entries, i * 8)?;
            let key = if name & 0x80000000 != 0 {
                if i >= named {
                    return Err("invalid named resource ordering".into());
                }
                let off = (name & 0x7fffffff) as usize;
                let n = u16at(self.resource(off, 2)?, 0)? as usize;
                if n > 256 {
                    return Err("resource name limit exceeded".into());
                }
                let bytes = self.resource(off + 2, n * 2)?;
                let utf: Vec<_> = bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                Key::Name(String::from_utf16(&utf).map_err(|_| "invalid resource UTF-16")?)
            } else {
                if i < named || name > 65535 {
                    return Err("invalid numeric resource ID".into());
                }
                Key::Id(name)
            };
            if result.insert(key, u32at(entries, i * 8 + 4)?).is_some() {
                return Err("duplicate resource key".into());
            }
        }
        Ok(result)
    }
    fn child(&self, value: u32) -> Result<BTreeMap<Key, u32>, String> {
        if value & 0x80000000 == 0 {
            return Err("expected resource directory".into());
        }
        self.directory((value & 0x7fffffff) as usize)
    }
    fn payload(&self, value: u32) -> Result<&'a [u8], String> {
        if value & 0x80000000 != 0 {
            return Err("expected resource data leaf".into());
        }
        let leaf = self.resource(value as usize, 16)?;
        let n = u32at(leaf, 4)? as usize;
        if n == 0 || n > MAX_RESOURCE {
            return Err("invalid resource payload size".into());
        }
        let rva = u32at(leaf, 0)?;
        let offset = self.rva(rva, n)?;
        if offset < self.base
            || offset
                .checked_add(n)
                .is_none_or(|end| end > self.base + self.size)
        {
            return Err("icon payload outside resource directory".into());
        }
        span(self.data, offset, n)
    }
}
type IconImages<'a> = Vec<(&'a [u8], &'a [u8])>;

fn ico_images(ico: &[u8]) -> Result<IconImages<'_>, String> {
    if span(ico, 0, 4)? != [0, 0, 1, 0] {
        return Err("invalid ICO header".into());
    }
    let count = u16at(ico, 4)? as usize;
    if count == 0 || count > 256 {
        return Err("invalid ICO image count".into());
    }
    span(ico, 6, count * 16)?;
    let mut images = Vec::new();
    for i in 0..count {
        let e = span(ico, 6 + i * 16, 16)?;
        let n = u32at(e, 8)? as usize;
        let off = u32at(e, 12)? as usize;
        if off < 6 + count * 16 || n == 0 {
            return Err("invalid ICO image range".into());
        }
        images.push((&e[..12], span(ico, off, n)?));
    }
    Ok(images)
}
/// All named APPICON language variants must match every bundled image, ignoring
/// container offsets, resource IDs and entry order. Numeric file icons are unrelated.
pub fn validate(pe: &[u8], ico: &[u8]) -> Result<Value, String> {
    if pe.len() > MAX_PE || ico.len() > MAX_RESOURCE {
        return Err("PE/icon size limit exceeded".into());
    }
    let expected = ico_images(ico)?;
    let r = Resources::parse(pe)?;
    let root = r.directory(0)?;
    let groups = r.child(*root.get(&Key::Id(14)).ok_or("missing RT_GROUP_ICON")?)?;
    let langs = r.child(
        *groups
            .get(&Key::Name("APPICON".into()))
            .ok_or("missing named APPICON")?,
    )?;
    if langs.len() > 256 {
        return Err("APPICON language limit exceeded".into());
    }
    if langs.is_empty() {
        return Err("APPICON has no languages".into());
    }
    let icons = r.child(*root.get(&Key::Id(3)).ok_or("missing RT_ICON")?)?;
    let mut languages = Vec::new();
    for (lang, leaf) in langs {
        let language = match lang {
            Key::Id(n) => n,
            _ => return Err("invalid APPICON language".into()),
        };
        let group = r.payload(leaf)?;
        if span(group, 0, 4)? != [0, 0, 1, 0]
            || u16at(group, 4)? as usize != expected.len()
            || group.len() != 6 + expected.len() * 14
        {
            return Err(format!(
                "APPICON language {language}: group header/count mismatch"
            ));
        }
        let mut used = vec![false; expected.len()];
        let mut ids = std::collections::BTreeSet::new();
        for i in 0..expected.len() {
            let e = span(group, 6 + i * 14, 14)?;
            let id = u16at(e, 12)? as u32;
            if !ids.insert(id) {
                return Err("duplicate APPICON image ID".into());
            }
            let variants = r.child(
                *icons
                    .get(&Key::Id(id))
                    .ok_or("missing APPICON RT_ICON reference")?,
            )?;
            // No guessed cross-language fallback: qualification must prove the exact
            // language or the explicit neutral resource Windows can use.
            let image = r.payload(
                *variants
                    .get(&Key::Id(language))
                    .or_else(|| variants.get(&Key::Id(0)))
                    .ok_or("missing APPICON image language")?,
            )?;
            let index = expected
                .iter()
                .enumerate()
                .position(|(j, (meta, payload))| !used[j] && *meta == &e[..12] && *payload == image)
                .ok_or_else(|| {
                    format!(
                        "APPICON language {language} image {id}: bundled payload/metadata mismatch"
                    )
                })?;
            used[index] = true;
        }
        languages.push(language);
    }
    Ok(
        json!({"resource":"APPICON","languages":languages,"images_per_language":expected.len(),"qualification":"static-payload-only"}),
    )
}
pub fn dispatch(q: &Value) -> Result<Value, String> {
    let path = q["path"].as_str().ok_or("PE path missing")?;
    let root = Path::new(q["root"].as_str().ok_or("source root missing")?);
    let bundle: Value = serde_json::from_slice(&bounded_file(
        &root.join("blender_patches/narwhal3d_window_icons.json"),
        4 * MAX_RESOURCE,
    )?)
    .map_err(|e| e.to_string())?;
    if bundle["schema"] != 1 {
        return Err("unsupported icon bundle schema".into());
    }
    let icon = STANDARD
        .decode(
            bundle["icons"]["windows"]["base64"]
                .as_str()
                .ok_or("Windows bundle missing")?,
        )
        .map_err(|e| e.to_string())?;
    if format!("{:x}", Sha256::digest(&icon))
        != bundle["icons"]["windows"]["sha256"]
            .as_str()
            .ok_or("Windows digest missing")?
    {
        return Err("Windows bundle digest mismatch".into());
    }
    validate(&bounded_file(Path::new(path), MAX_PE)?, &icon)
        .map_err(|e| format!("runtime APPICON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put16(b: &mut [u8], o: usize, v: u16) {
        b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(b: &mut [u8], o: usize, v: u32) {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn bundled() -> Vec<u8> {
        let q: Value = serde_json::from_str(include_str!(
            "../../../blender_patches/narwhal3d_window_icons.json"
        ))
        .unwrap();
        STANDARD
            .decode(q["icons"]["windows"]["base64"].as_str().unwrap())
            .unwrap()
    }
    struct Builder {
        b: Vec<u8>,
    }
    impl Builder {
        fn alloc(&mut self, n: usize) -> usize {
            let o = self.b.len();
            self.b.resize(o + n, 0);
            o
        }
        fn dir(&mut self, keys: &[u32], named: u16) -> usize {
            let o = self.alloc(16 + keys.len() * 8);
            put16(&mut self.b, o + 12, named);
            put16(&mut self.b, o + 14, keys.len() as u16 - named);
            for (i, key) in keys.iter().enumerate() {
                put32(&mut self.b, o + 16 + i * 8, *key);
            }
            o
        }
        fn link(&mut self, dir: usize, i: usize, to: usize, is_dir: bool) {
            put32(
                &mut self.b,
                dir + 20 + i * 8,
                to as u32 | if is_dir { 0x80000000 } else { 0 },
            );
        }
        fn leaf(&mut self, bytes: &[u8]) -> usize {
            let leaf = self.alloc(16);
            let data = self.alloc(bytes.len());
            self.b[data..].copy_from_slice(bytes);
            put32(&mut self.b, leaf, 0x1000 + data as u32);
            put32(&mut self.b, leaf + 4, bytes.len() as u32);
            leaf
        }
    }
    // Deterministic resource producer: distinct per-language image IDs, reordered
    // directory entries relative to ICO, plus an unrelated numeric file-icon group.
    fn fixture(ico: &[u8], plus: bool, languages: &[u32]) -> Vec<u8> {
        let images = ico_images(ico).unwrap();
        let mut r = Builder { b: Vec::new() };
        let root = r.dir(&[3, 14], 0);
        let icon_ids: Vec<_> = (1..=images.len() * languages.len())
            .map(|x| x as u32)
            .collect();
        let icons = r.dir(&icon_ids, 0);
        r.link(root, 0, icons, true);
        let name = r.alloc(16);
        put16(&mut r.b, name, 7);
        for (i, c) in "APPICON".encode_utf16().enumerate() {
            put16(&mut r.b, name + 2 + i * 2, c);
        }
        let groups = r.dir(&[0x80000000 | name as u32, 1], 1);
        r.link(root, 1, groups, true);
        let group_langs = r.dir(languages, 0);
        r.link(groups, 0, group_langs, true);
        let unrelated = r.dir(&[1033], 0);
        r.link(groups, 1, unrelated, true);
        let stock = r.leaf(b"unrelated file association icon");
        r.link(unrelated, 0, stock, false);
        for (l, language) in languages.iter().enumerate() {
            let mut group = vec![0; 6 + images.len() * 14];
            put16(&mut group, 2, 1);
            put16(&mut group, 4, images.len() as u16);
            for (i, (meta, payload)) in images.iter().rev().enumerate() {
                let id = l * images.len() + i + 1;
                group[6 + i * 14..18 + i * 14].copy_from_slice(meta);
                put16(&mut group, 18 + i * 14, id as u16);
                let variant = r.dir(&[*language], 0);
                r.link(icons, id - 1, variant, true);
                let leaf = r.leaf(payload);
                r.link(variant, 0, leaf, false);
            }
            let leaf = r.leaf(&group);
            r.link(group_langs, l, leaf, false);
        }
        let mut pe = vec![0; 0x200];
        pe[..2].copy_from_slice(b"MZ");
        put32(&mut pe, 0x3c, 0x80);
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        put16(&mut pe, 0x86, 1);
        let opt = 0x98;
        let opt_size = if plus { 240 } else { 224 };
        put16(&mut pe, 0x94, opt_size);
        put16(&mut pe, opt, if plus { 0x20b } else { 0x10b });
        let dirs = if plus { 112 } else { 96 };
        put32(&mut pe, opt + dirs - 4, 16);
        put32(&mut pe, opt + dirs + 16, 0x1000);
        put32(&mut pe, opt + dirs + 20, r.b.len() as u32);
        let section = opt + opt_size as usize;
        put32(&mut pe, section + 12, 0x1000);
        put32(&mut pe, section + 16, r.b.len() as u32);
        put32(&mut pe, section + 20, 0x200);
        pe.extend(r.b);
        pe
    }
    fn change_image(pe: &mut [u8], language: u32) {
        let r = Resources::parse(pe).unwrap();
        let root = r.directory(0).unwrap();
        let icons = r.child(root[&Key::Id(3)]).unwrap();
        let leaf = icons
            .values()
            .find_map(|v| r.child(*v).unwrap().get(&Key::Id(language)).copied())
            .unwrap();
        let payload = r.payload(leaf).unwrap();
        let offset = payload.as_ptr() as usize - pe.as_ptr() as usize;
        pe[offset] ^= 1;
    }
    #[test]
    fn pe_appicon_good_both_formats_all_languages() {
        let ico = bundled();
        for plus in [false, true] {
            let pe = fixture(&ico, plus, &[0, 1033, 1041]);
            let result = validate(&pe, &ico).unwrap();
            assert_eq!(result["languages"], json!([0, 1033, 1041]));
            assert_eq!(
                result["images_per_language"],
                ico_images(&ico).unwrap().len()
            );
        }
    }
    #[test]
    fn pe_appicon_bad_payload_each_language_and_launcher_not_enough() {
        let ico = bundled();
        for lang in [1033, 1041] {
            let mut pe = fixture(&ico, true, &[1033, 1041]);
            change_image(&mut pe, lang);
            assert!(validate(&pe, &ico)
                .unwrap_err()
                .contains("payload/metadata mismatch"));
        }
        // A valid external ICO cannot stand in for an embedded APPICON.
        assert!(validate(&ico, &ico).is_err());
        let mut other = ico.clone();
        let offset = u32at(&other, 18).unwrap() as usize;
        other[offset] ^= 1;
        assert!(validate(&fixture(&other, true, &[1033]), &ico).is_err());
    }
    #[test]
    fn pe_appicon_names_references_metadata_and_languages() {
        let ico = bundled();
        let good = fixture(&ico, true, &[1033]);
        let r = Resources::parse(&good).unwrap();
        let root = r.directory(0).unwrap();
        let groups = r.child(root[&Key::Id(14)]).unwrap();
        let group_dir = groups[&Key::Name("APPICON".into())];
        let langs = r.child(group_dir).unwrap();
        let leaf = langs[&Key::Id(1033)];
        let group = r.payload(leaf).unwrap();
        let offset = group.as_ptr() as usize - good.as_ptr() as usize;
        let mut bad = good.clone();
        bad[offset + 6] ^= 1;
        assert!(validate(&bad, &ico).is_err());
        let mut bad = good.clone();
        put16(&mut bad, offset + 18, 65535);
        assert!(validate(&bad, &ico).unwrap_err().contains("reference"));
        let mut bad = good.clone();
        put16(&mut bad, offset + 32, u16at(&good, offset + 18).unwrap());
        assert!(validate(&bad, &ico).unwrap_err().contains("duplicate"));
        let name_pos = good
            .windows(14)
            .position(|w| w == b"A\0P\0P\0I\0C\0O\0N\0")
            .unwrap();
        let mut bad = good.clone();
        bad[name_pos] = b'B';
        assert!(validate(&bad, &ico).unwrap_err().contains("named APPICON"));
        let mut bad = good.clone();
        put16(&mut bad, 0x200 + (group_dir & 0x7fffffff) as usize + 14, 0);
        assert!(validate(&bad, &ico).unwrap_err().contains("no languages"));
        let mut bad = good.clone();
        put32(
            &mut bad,
            0x200 + (group_dir & 0x7fffffff) as usize + 16,
            1041,
        );
        assert!(validate(&bad, &ico).unwrap_err().contains("image language"));
    }
    #[test]
    fn pe_appicon_bounded_malformed_inputs() {
        let ico = bundled();
        let good = fixture(&ico, true, &[1033]);
        for n in [0, 1, 63, 128, 150, 200, 511, 512, good.len() - 1] {
            assert!(validate(&good[..n], &ico).is_err(), "truncation {n}");
        }
        for (offset, value) in [
            (0x3c, u32::MAX),
            (0x98 + 112 + 20, u32::MAX),
            (0x200 + 20, 0x80000000),
            (0x200 + 24, 3),
        ] {
            let mut bad = good.clone();
            put32(&mut bad, offset, value);
            assert!(validate(&bad, &ico).is_err(), "offset {offset}");
        }
        let mut bad = good.clone();
        put16(&mut bad, 0x200 + 14, 65535);
        assert!(validate(&bad, &ico).is_err());
        let mut bad = ico.clone();
        put32(&mut bad, 18, u32::MAX);
        assert!(validate(&good, &bad).is_err());
        let mut bad = ico.clone();
        put16(&mut bad, 4, 0);
        assert!(validate(&good, &bad).is_err());
    }
    #[test]
    fn pe_appicon_container_offsets_neutral_fallback_and_budget() {
        let ico = bundled();
        let mut pe = fixture(&ico, true, &[0]);
        let r = Resources::parse(&pe).unwrap();
        let root = r.directory(0).unwrap();
        let groups = r.child(root[&Key::Id(14)]).unwrap();
        let group_dir = (groups[&Key::Name("APPICON".into())] & 0x7fffffff) as usize;
        // English APPICON explicitly referencing neutral-language RT_ICON leaves.
        put32(&mut pe, 0x200 + group_dir + 16, 1033);
        assert_eq!(validate(&pe, &ico).unwrap()["languages"], json!([1033]));
        let count = u16at(&ico, 4).unwrap() as usize;
        let header = 6 + count * 16;
        let mut repacked = ico[..header].to_vec();
        repacked.extend([0; 32]);
        repacked.extend(&ico[header..]);
        for i in 0..count {
            put32(
                &mut repacked,
                18 + i * 16,
                u32at(&ico, 18 + i * 16).unwrap() + 32,
            );
        }
        assert!(validate(&pe, &repacked).is_ok());
        let r = Resources::parse(&pe).unwrap();
        r.entries_left.set(0);
        assert!(r.directory(0).unwrap_err().contains("budget"));
        // Ambiguous overlapping section mappings must never choose arbitrarily.
        let mut bad = pe.clone();
        let section = 0x98 + 240;
        bad.copy_within(section..section + 40, section + 40);
        put16(&mut bad, 0x86, 2);
        assert!(validate(&bad, &ico).unwrap_err().contains("ambiguous"));
    }
    #[test]
    fn pe_appicon_rpc_good_bad_files() {
        let ico = bundled();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "narwhal-appicon-{}-{nonce}.exe",
            std::process::id()
        ));
        let mut pe = fixture(&ico, true, &[1033, 1041]);
        std::fs::write(&path, &pe).unwrap();
        let q = json!({"op":"pe_appicon","root":root,"path":path});
        let good = crate::dispatch(&q);
        change_image(&mut pe, 1041);
        std::fs::write(&path, &pe).unwrap();
        let bad = crate::dispatch(&q);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(good.unwrap()["languages"], json!([1033, 1041]));
        assert!(bad.unwrap_err().contains("payload/metadata mismatch"));
    }
    #[test]
    fn pe_appicon_rpc_bundle_and_path_fail_closed() {
        assert!(dispatch(&json!({"root":"/nonexistent","path":"/nonexistent"})).is_err());
        assert!(dispatch(&json!({"root":"."})).is_err());
    }
}
