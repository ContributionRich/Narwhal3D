// SPDX-License-Identifier: GPL-3.0-or-later
//! Today's app's clipboard document fragment (narwhal3d/document_clipboard.py), so objects
//! copy and paste between it and the native host in both directions.
//!
//! MEASURED (document_clipboard.encode_fragment): the envelope (owned by
//! application_core::clipboard_envelope) holds `objects` [{source_id, geometry,
//! attributes {fields, user_strings}, layer, material, groups}] and the `layers`
//! ({archive, parent, material}), `materials` and `groups` tables they name by key
//! ("layer:<index>" ...). Every `geometry`/`archive`/material/group record is a rhino3dm
//! `CommonObject.Encode` dict {version 10000, archive3dm, opennurbs, data: base64 of a
//! standalone openNURBS WriteObject archive}. A record is read with the versions it
//! names (rhino3dm writes archive3dm 60; this crate writes 80), never assumed.
//!
//! Exact solids never travel as facets: the geometry written is the object's `.3dm`
//! save form (`save_overrides`, as `export_3dm`), i.e. the exact brep with its recipe and,
//! where the recipe references master bytes, those bytes embedded (`embed_recipe`), so the
//! reading side rebuilds the same master.
use crate::{
    ffi, Attributes, Document, Error, Group, Id, Layer, Material, Object, Payload, Result,
    MODE_BLOCK_MEMBER,
};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// rhino3dm's `CommonObject.Encode` dict version.
const ENCODE_VERSION: u64 = 10000;

/// The fragment tables (`objects`, `layers`, `materials`, `groups`) for objects `ids`.
pub struct FragmentTables {
    pub objects: Value,
    pub layers: Value,
    pub materials: Value,
    pub groups: Value,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn record(bytes: &[u8]) -> Result<Value> {
    let (v3dm, von) = ffi::archive_versions()?;
    Ok(json!({
        "version": ENCODE_VERSION,
        "archive3dm": v3dm,
        // rhino3dm writes ON::Version() as a C int (negative above 2^31) and reads it so.
        "opennurbs": von as i32,
        "data": b64().encode(bytes),
    }))
}

/// A record's archive bytes and its (3dm, openNURBS) versions.
fn read_record(value: &Value, label: &str) -> Result<(Vec<u8>, i32, u32)> {
    let bad = || Error::new(format!("could not decode {label}: malformed record"));
    let o = value.as_object().ok_or_else(bad)?;
    let v3dm = o
        .get("archive3dm")
        .and_then(Value::as_i64)
        .ok_or_else(bad)?;
    let von = o.get("opennurbs").and_then(Value::as_i64).ok_or_else(bad)?;
    let data = o.get("data").and_then(Value::as_str).ok_or_else(bad)?;
    let bytes = b64()
        .decode(data)
        .map_err(|e| Error::new(format!("could not decode {label}: {e}")))?;
    let v3dm = i32::try_from(v3dm).map_err(|_| bad())?;
    // a C int on rhino3dm's side: its bits are the unsigned openNURBS version
    let von = i32::try_from(von)
        .map(|v| v as u32)
        .or_else(|_| u32::try_from(von))
        .map_err(|_| bad())?;
    Ok((bytes, v3dm, von))
}

fn decoded(bytes: &[u8], v3dm: i32, von: u32, kind: u32, label: &str) -> Result<Vec<u8>> {
    ffi::clip_read(bytes, v3dm, von, kind)
        .map_err(|e| Error::new(format!("could not decode {label}: {}", e.message())))
}

/// The little-endian field stream of `nhd_clip_read` / `nhd_clip_component`.
struct Fields<'a>(&'a [u8]);
impl Fields<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        if self.0.len() < n {
            return Err(Error::new("truncated clipboard record"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4")))
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().expect("8")))
    }
    fn id(&mut self) -> Result<Id> {
        Ok(Id(self.take(16)?.try_into().expect("16")))
    }
    fn str(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    /// RGBA, alpha 255 opaque (the wire carries openNURBS' 255 - alpha, see `Out::color`).
    fn color(&mut self) -> Result<[u8; 4]> {
        let c = self.take(4)?;
        Ok([c[0], c[1], c[2], c[3]])
    }
}

struct Plan(Vec<u8>);
impl Plan {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn id(&mut self, v: Id) {
        self.0.extend_from_slice(&v.0);
    }
    fn str(&mut self, v: &str) {
        self.0.extend_from_slice(&(v.len() as u32).to_le_bytes());
        self.0.extend_from_slice(v.as_bytes());
    }
    fn color(&mut self, c: [u8; 4]) {
        self.0.extend_from_slice(&c);
    }
}

fn enum_value(name: &str, value: u8) -> Value {
    json!({"enum": name, "value": value})
}

/// rhino3dm's ObjectColor tuple (r, g, b, a) with a = 255 - openNURBS alpha, i.e. the
/// host's opaque-255 alpha unchanged.
fn color_value(c: [u8; 4]) -> Value {
    json!([c[0], c[1], c[2], c[3]])
}

impl Document {
    /// Today's fragment tables for top-level objects `ids` (nothing in `self` changes).
    /// Refused by name for what the format cannot carry (block instances: it has no
    /// block-definition table).
    pub fn fragment_tables(&self, ids: &[Id]) -> Result<FragmentTables> {
        if ids.is_empty() {
            return Err(Error::new("select objects first"));
        }
        // The .3dm save form of exactly these objects (export_3dm's route): exact breps,
        // recipes and referenced master bytes embedded.
        let mut out = Document::new()?;
        out.units = self.units;
        out.layers = self.layers.clone();
        out.ref_bytes = self.ref_bytes.clone();
        for id in ids {
            let o = self
                .object(*id)
                .ok_or_else(|| Error::new("no such object"))?;
            if o.geometry.instance.is_some() {
                return Err(Error::new(
                    "refused: a block instance has no form in today's clipboard fragment",
                ));
            }
            let mut copy = o.clone();
            copy.geometry.payload = Payload::Archive(self.geometry_archive(*id)?);
            if !out.objects.contains_key(id) {
                out.order.push(*id);
                out.objects.insert(*id, copy);
            }
        }
        let (overrides, _) = out.save_overrides(false)?;

        let mut layers = Map::new();
        let mut materials = Map::new();
        let mut groups = Map::new();
        let mut objects = Vec::new();
        for id in &out.order {
            let o = &out.objects[id];
            let a = &o.attributes;
            let geometry = match overrides.get(id) {
                Some(b) => b.clone(),
                None => self.geometry_archive(*id)?,
            };
            let layer_key = self.capture_layer(a.layer, &mut layers, &mut materials)?;
            let material_key = if a.material_source == crate::SOURCE_OBJECT {
                self.capture_material(a.material, &mut materials)?
            } else {
                None
            };
            let mut group_keys = Vec::new();
            for g in &a.groups {
                group_keys.push(Value::String(self.capture_group(*g, &mut groups)?));
            }
            let layer_index = self.layers.iter().position(|l| l.id == a.layer);
            let material_index = self.materials.iter().position(|m| m.id == a.material);
            let fields = json!({
                "Name": a.name,
                "LayerIndex": layer_index.map_or(-1, |i| i as i64),
                "Visible": a.visible,
                "ObjectColor": color_value(a.color),
                "ColorSource": enum_value("ObjectColorSource", a.color_source),
                "Mode": enum_value("ObjectMode", a.mode),
                "MaterialIndex": material_index.map_or(-1, |i| i as i64),
                "MaterialSource": enum_value("ObjectMaterialSource", a.material_source),
            });
            let user_strings: Vec<Value> =
                a.user_strings.iter().map(|(k, v)| json!([k, v])).collect();
            objects.push(json!({
                "source_id": id.to_uuid_string(),
                "geometry": record(&geometry)?,
                "attributes": {"fields": fields, "user_strings": user_strings},
                "layer": layer_key,
                "material": material_key,
                "groups": group_keys,
            }));
        }
        Ok(FragmentTables {
            objects: Value::Array(objects),
            layers: Value::Object(layers),
            materials: Value::Object(materials),
            groups: Value::Object(groups),
        })
    }

    fn capture_material(
        &self,
        id: Id,
        materials: &mut Map<String, Value>,
    ) -> Result<Option<String>> {
        let Some(index) = self.materials.iter().position(|m| m.id == id) else {
            return Ok(None);
        };
        let key = format!("material:{index}");
        if !materials.contains_key(&key) {
            let m = &self.materials[index];
            let mut p = Plan(Vec::new());
            p.id(m.id);
            p.str(&m.name);
            p.color(m.diffuse);
            p.f64(m.transparency);
            p.str(&m.texture);
            materials.insert(key.clone(), record(&ffi::clip_component(2, &p.0)?)?);
        }
        Ok(Some(key))
    }

    fn capture_group(&self, id: Id, groups: &mut Map<String, Value>) -> Result<String> {
        let index = self
            .groups
            .iter()
            .position(|g| g.id == id)
            .ok_or_else(|| Error::new("an object refers to a missing group"))?;
        let key = format!("group:{index}");
        if !groups.contains_key(&key) {
            let g = &self.groups[index];
            let mut p = Plan(Vec::new());
            p.id(g.id);
            p.str(&g.name);
            groups.insert(key.clone(), record(&ffi::clip_component(1, &p.0)?)?);
        }
        Ok(key)
    }

    fn capture_layer(
        &self,
        id: Id,
        layers: &mut Map<String, Value>,
        materials: &mut Map<String, Value>,
    ) -> Result<String> {
        let index = self
            .layers
            .iter()
            .position(|l| l.id == id)
            .ok_or_else(|| Error::new("an object refers to a missing layer"))?;
        let key = format!("layer:{index}");
        if layers.contains_key(&key) {
            return Ok(key);
        }
        let l = &self.layers[index];
        let parent = if l.parent != Id::NIL && self.layer(l.parent).is_some() {
            Some(self.capture_layer(l.parent, layers, materials)?)
        } else {
            None
        };
        let material = match self.layer_materials.get(&l.id) {
            Some(m) if *m != Id::NIL => self.capture_material(*m, materials)?,
            _ => None,
        };
        let mut p = Plan(Vec::new());
        p.id(l.id);
        p.str(&l.name);
        p.id(l.parent);
        p.color(l.color);
        p.u8(l.visible as u8);
        p.u8(l.locked as u8);
        p.u8(l.plot_color.is_some() as u8);
        p.color(l.plot_color.unwrap_or([0, 0, 0, 255]));
        p.f64(l.plot_weight);
        layers.insert(
            key.clone(),
            json!({
                "archive": record(&ffi::clip_component(0, &p.0)?)?,
                "parent": parent,
                "material": material,
            }),
        );
        Ok(key)
    }

    /// A new document holding exactly what a decoded fragment `document` describes (as
    /// application_core's `decode_envelope` returns it): its layers (parents kept), the
    /// materials and groups it names and its objects with their attributes and exact
    /// geometry. Paste brings this in with `insert_file`.
    pub fn from_fragment(document: &Value) -> Result<Document> {
        let bad = |what: &str| Error::new(format!("malformed clipboard fragment: {what}"));
        let table = |name: &str| {
            document
                .get(name)
                .and_then(Value::as_object)
                .ok_or_else(|| bad(name))
        };
        let (layer_table, material_table, group_table) =
            (table("layers")?, table("materials")?, table("groups")?);
        let rows = document
            .get("objects")
            .and_then(Value::as_array)
            .ok_or_else(|| bad("objects"))?;
        let mut doc = Document::new()?;

        let mut material_ids: HashMap<String, Id> = HashMap::new();
        for (key, rec) in material_table {
            let (bytes, v3dm, von) = read_record(rec, key)?;
            let raw = decoded(&bytes, v3dm, von, 3, key)?;
            let mut f = Fields(&raw);
            let mut id = f.id()?;
            if id == Id::NIL || doc.materials.iter().any(|m| m.id == id) {
                id = Id::new_random();
            }
            doc.materials.push(Material {
                id,
                name: f.str()?,
                diffuse: f.color()?,
                transparency: f.f64()?,
                texture: f.str()?,
            });
            material_ids.insert(key.clone(), id);
        }

        // Layers parents-first (the envelope already refused cycles and missing parents).
        let mut layer_ids: HashMap<String, Id> = HashMap::new();
        let mut pending: Vec<&String> = layer_table.keys().collect();
        while !pending.is_empty() {
            let before = pending.len();
            let mut later = Vec::new();
            for key in pending {
                let rec = &layer_table[key];
                let parent_key = rec.get("parent").and_then(Value::as_str);
                let parent = match parent_key {
                    None => Id::NIL,
                    Some(p) => match layer_ids.get(p) {
                        Some(id) => *id,
                        None => {
                            later.push(key);
                            continue;
                        }
                    },
                };
                let archive = rec.get("archive").ok_or_else(|| bad("layer archive"))?;
                let (bytes, v3dm, von) = read_record(archive, key)?;
                let raw = decoded(&bytes, v3dm, von, 1, key)?;
                let mut f = Fields(&raw);
                let mut id = f.id()?;
                if id == Id::NIL || doc.layer(id).is_some() {
                    id = Id::new_random();
                }
                let name = f.str()?;
                // The new document's own default layer under the same name IS that layer
                // (openNURBS refuses two sibling layers of one name).
                let same = doc
                    .layers
                    .iter()
                    .position(|l| l.parent == parent && l.name.eq_ignore_ascii_case(&name));
                let _source_parent = f.id()?;
                let color = f.color()?;
                let visible = f.u8()? != 0;
                let locked = f.u8()? != 0;
                let plot_set = f.u8()? != 0;
                let plot = f.color()?;
                let plot_weight = f.f64()?;
                let layer = Layer {
                    id: same.map_or(id, |k| doc.layers[k].id),
                    name,
                    parent,
                    color,
                    visible,
                    locked,
                    plot_color: plot_set.then_some(plot),
                    plot_weight,
                };
                let id = layer.id;
                match same {
                    Some(k) => doc.layers[k] = layer,
                    None => doc.layers.push(layer),
                }
                if let Some(m) = rec.get("material").and_then(Value::as_str) {
                    let m = material_ids.get(m).ok_or_else(|| bad("layer material"))?;
                    doc.layer_materials.insert(id, *m);
                }
                layer_ids.insert(key.clone(), id);
            }
            if later.len() == before {
                return Err(bad("layer parents"));
            }
            pending = later;
        }

        let mut group_ids: HashMap<String, Id> = HashMap::new();
        for (key, rec) in group_table {
            let (bytes, v3dm, von) = read_record(rec, key)?;
            let raw = decoded(&bytes, v3dm, von, 2, key)?;
            let mut f = Fields(&raw);
            let mut id = f.id()?;
            if id == Id::NIL || doc.groups.iter().any(|g| g.id == id) {
                id = Id::new_random();
            }
            doc.groups.push(Group { id, name: f.str()? });
            group_ids.insert(key.clone(), id);
        }

        for (n, row) in rows.iter().enumerate() {
            let label = format!("object {} geometry", n + 1);
            let (bytes, v3dm, von) =
                read_record(row.get("geometry").ok_or_else(|| bad("geometry"))?, &label)?;
            let geometry = decoded(&bytes, v3dm, von, 0, &label)?;
            let layer = row
                .get("layer")
                .and_then(Value::as_str)
                .and_then(|k| layer_ids.get(k))
                .copied()
                .ok_or_else(|| bad("object layer"))?;
            let mut o: Object = doc.new_object(geometry.into(), layer)?;
            if o.geometry.instance.is_some() {
                return Err(bad("a block instance without its definition"));
            }
            let attrs = row.get("attributes").ok_or_else(|| bad("attributes"))?;
            apply_fields(&mut o.attributes, attrs).map_err(|w| bad(&w))?;
            if o.attributes.mode == MODE_BLOCK_MEMBER {
                o.attributes.mode = crate::MODE_NORMAL;
            }
            match row.get("material").and_then(Value::as_str) {
                Some(k) => {
                    o.attributes.material =
                        *material_ids.get(k).ok_or_else(|| bad("object material"))?;
                }
                None => {
                    if o.attributes.material_source == crate::SOURCE_OBJECT {
                        o.attributes.material_source = crate::SOURCE_LAYER;
                    }
                }
            }
            for g in row
                .get("groups")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let g = g
                    .as_str()
                    .and_then(|k| group_ids.get(k))
                    .ok_or_else(|| bad("group"))?;
                if !o.attributes.groups.contains(g) {
                    o.attributes.groups.push(*g);
                }
            }
            if let Some(sid) = row
                .get("source_id")
                .and_then(Value::as_str)
                .and_then(Id::parse_uuid)
            {
                if !doc.objects.contains_key(&sid) && sid != Id::NIL {
                    o.id = sid;
                }
            }
            doc.order.push(o.id);
            doc.objects.insert(o.id, o);
        }
        Ok(doc)
    }
}

/// The attribute record's fields onto `a` (document_clipboard._decode_attributes).
fn apply_fields(a: &mut Attributes, record: &Value) -> std::result::Result<(), String> {
    let fields = record
        .get("fields")
        .and_then(Value::as_object)
        .ok_or("attribute fields")?;
    let enum_of = |name: &str, kind: &str| -> std::result::Result<u8, String> {
        let v = fields.get(name).ok_or(format!("attribute {name}"))?;
        if v.get("enum").and_then(Value::as_str) != Some(kind) {
            return Err(format!("attribute {name}"));
        }
        v.get("value")
            .and_then(Value::as_u64)
            .and_then(|v| u8::try_from(v).ok())
            .ok_or(format!("attribute {name}"))
    };
    a.name = fields
        .get("Name")
        .and_then(Value::as_str)
        .ok_or("attribute Name")?
        .to_string();
    let color: Vec<u8> = fields
        .get("ObjectColor")
        .and_then(Value::as_array)
        .ok_or("attribute ObjectColor")?
        .iter()
        .map(|c| c.as_u64().and_then(|c| u8::try_from(c).ok()))
        .collect::<Option<_>>()
        .ok_or("attribute ObjectColor")?;
    a.color = match color.as_slice() {
        [r, g, b] => [*r, *g, *b, 255],
        [r, g, b, al] => [*r, *g, *b, *al],
        _ => return Err("attribute ObjectColor".into()),
    };
    a.color_source = enum_of("ColorSource", "ObjectColorSource")?;
    a.mode = enum_of("Mode", "ObjectMode")?;
    a.material_source = enum_of("MaterialSource", "ObjectMaterialSource")?;
    // openNURBS couples them: a hidden object is not visible (the mode saves).
    a.visible = fields
        .get("Visible")
        .and_then(Value::as_bool)
        .unwrap_or(true)
        && a.mode != crate::MODE_HIDDEN;
    a.user_strings = Vec::new();
    for row in record
        .get("user_strings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match row.as_array().map(Vec::as_slice) {
            Some([k, v]) => a.user_strings.push((
                k.as_str().ok_or("user text")?.to_string(),
                v.as_str().ok_or("user text")?.to_string(),
            )),
            _ => return Err("user text".into()),
        }
    }
    Ok(())
}

#[cfg(all(test, has_opennurbs))]
mod tests {
    use super::*;

    /// Layer / group / material records go to openNURBS archives and back field for field,
    /// read with the versions the record names; versions no writer produces are refused.
    #[test]
    fn records_round_trip_and_bogus_versions_are_refused() {
        let id = Id::new_random();
        let parent = Id::new_random();
        let mut p = Plan(Vec::new());
        p.id(id);
        p.str("Bolts");
        p.id(parent);
        p.color([200, 0, 0, 255]);
        p.u8(1);
        p.u8(1);
        p.u8(1);
        p.color([1, 2, 3, 255]);
        p.f64(0.35);
        let layer = ffi::clip_component(0, &p.0).unwrap();
        let (v3dm, von) = ffi::archive_versions().unwrap();
        let back = ffi::clip_read(&layer, v3dm as i32, von, 1).unwrap();
        // the plan is the read's own layout (same fields, same order)
        assert_eq!(back, p.0);

        let mut m = Plan(Vec::new());
        m.id(id);
        m.str("Brass");
        m.color([200, 150, 40, 255]);
        m.f64(0.25);
        m.str("wood.png");
        let material = ffi::clip_component(2, &m.0).unwrap();
        assert_eq!(ffi::clip_read(&material, v3dm as i32, von, 3).unwrap(), m.0);
        // a record of another kind is refused by name, never misread
        let e = ffi::clip_read(&material, v3dm as i32, von, 1).unwrap_err();
        assert!(e.message().contains("not a layer"), "{}", e.message());
        for bogus in [0, 20, 49, 5000] {
            assert!(ffi::clip_read(&layer, bogus, von, 1).is_err(), "{bogus}");
        }
    }
}
