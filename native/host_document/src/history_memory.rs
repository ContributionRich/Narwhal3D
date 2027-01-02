// SPDX-License-Identifier: GPL-3.0-or-later
//! Conservative retained-memory charge, not process RSS. Shared payloads are charged
//! in full per occurrence so retaining an Arc never hides a large exact master.
use crate::{
    history::{Change, Record},
    Object, Payload, Tables,
};
use std::mem::{size_of, size_of_val};
const ALLOCATION: usize = 64;
fn strings(v: &Vec<(String, String)>) -> usize {
    v.capacity() * size_of::<(String, String)>()
        + v.iter()
            .map(|(k, v)| k.capacity() + v.capacity() + 2 * ALLOCATION)
            .sum::<usize>()
}
fn payload(p: &Payload) -> usize {
    match p {
        Payload::Source => 0,
        Payload::Archive(b) => b.len() + ALLOCATION,
    }
}
fn object(o: &Object) -> usize {
    size_of::<Object>()
        + o.attributes.name.capacity()
        + ALLOCATION
        + strings(&o.attributes.user_strings)
        + o.attributes.groups.capacity() * size_of::<crate::Id>()
        + payload(&o.attributes.base)
        + o.geometry.class.capacity()
        + ALLOCATION
        + strings(&o.geometry.user_strings)
        + payload(&o.geometry.payload)
        + o.master
            .as_ref()
            .map_or(0, |m| m.bintools.len() + ALLOCATION + json_map(&m.summary))
}
fn json_map(m: &serde_json::Map<String, serde_json::Value>) -> usize {
    m.iter()
        .map(|(k, v)| k.capacity() + ALLOCATION + 4 * size_of_val(v) + json(v))
        .sum()
}
fn json(v: &serde_json::Value) -> usize {
    use serde_json::Value;
    match v {
        Value::String(s) => s.capacity() + ALLOCATION,
        Value::Array(a) => {
            a.capacity() * size_of::<Value>() + ALLOCATION + a.iter().map(json).sum::<usize>()
        }
        Value::Object(m) => json_map(m),
        _ => 0,
    }
}
fn tables(t: &Tables) -> usize {
    size_of::<Tables>()
        + strings(&t.document_text)
        + t.notes.text.capacity()
        + t.cplanes.capacity() * size_of::<crate::NamedCPlane>()
        + t.cplanes
            .iter()
            .map(|v| v.name.capacity() + ALLOCATION)
            .sum::<usize>()
        + t.layouts.capacity() * size_of::<crate::layouts::LayoutPage>()
        + t.layouts
            .iter()
            .map(|v| v.name.capacity() + ALLOCATION)
            .sum::<usize>()
        + t.views.capacity() * size_of::<crate::NamedView>()
        + t.views
            .iter()
            .map(|v| v.name.capacity() + ALLOCATION)
            .sum::<usize>()
        + t.materials.capacity() * size_of::<crate::Material>()
        + t.materials
            .iter()
            .map(|v| v.name.capacity() + v.texture.capacity() + 2 * ALLOCATION)
            .sum::<usize>()
        + t.linetypes.capacity() * size_of::<crate::Linetype>()
        + t.linetypes
            .iter()
            .map(|v| {
                v.name.capacity() + ALLOCATION + v.segments.capacity() * size_of::<(f64, bool)>()
            })
            .sum::<usize>()
        + t.dim_styles.capacity() * size_of::<crate::DimStyle>()
        + t.dim_styles
            .iter()
            .map(|v| v.name.capacity() + v.archive.as_ref().map_or(0, |a| a.len()) + 2 * ALLOCATION)
            .sum::<usize>()
        + t.hatch_patterns.capacity() * size_of::<crate::HatchPattern>()
        + t.hatch_patterns
            .iter()
            .map(|v| {
                v.name.capacity()
                    + 2 * ALLOCATION
                    + v.lines.capacity() * size_of::<crate::HatchLine>()
                    + v.lines
                        .iter()
                        .map(|l| l.dashes.capacity() * size_of::<f64>() + ALLOCATION)
                        .sum::<usize>()
            })
            .sum::<usize>()
        + t.blocks.capacity() * size_of::<crate::BlockDefinition>()
        + t.blocks
            .iter()
            .map(|v| v.name.capacity() + ALLOCATION + v.members.capacity() * size_of::<crate::Id>())
            .sum::<usize>()
        + t.embedded.capacity() * size_of::<crate::EmbeddedFile>()
        + t.embedded
            .iter()
            .map(|v| v.name.capacity() + v.bytes.len() + 2 * ALLOCATION)
            .sum::<usize>()
        + (t.layer_materials.capacity() + t.layer_linetypes.capacity())
            * (2 * size_of::<crate::Id>() + ALLOCATION)
}
impl Record {
    pub(crate) fn memory_bytes(&self) -> usize {
        size_of::<Self>()
            + self.name.capacity()
            + ALLOCATION
            + self.changes.capacity() * size_of::<Change>()
            + self
                .changes
                .iter()
                .map(|c| match c {
                    Change::Object { before, after, .. } => {
                        before.iter().chain(after).map(|(_, o)| object(o)).sum()
                    }
                    Change::Layer { before, after } => before
                        .iter()
                        .chain(after)
                        .map(|(_, v)| v.name.capacity() + ALLOCATION)
                        .sum(),
                    Change::Group { before, after } => before
                        .iter()
                        .chain(after)
                        .map(|(_, v)| v.name.capacity() + ALLOCATION)
                        .sum(),
                    Change::Tables { before, after } => tables(before) + tables(after),
                })
                .sum::<usize>()
    }
}
