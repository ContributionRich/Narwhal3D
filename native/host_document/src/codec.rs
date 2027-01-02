// SPDX-License-Identifier: GPL-3.0-or-later
//! The byte formats crossing to cpp/hostdoc.cpp (little-endian, length-prefixed UTF-8).
use crate::layouts::LayoutPage;
use crate::{
    Attributes, BlockDefinition, DimStyle, Document, EmbeddedFile, Error, Geometry, Group,
    HatchLine, HatchPattern, Id, Instance, Layer, Linetype, Material, NamedCPlane, NamedView,
    Object, Payload, Result,
};
use std::collections::HashMap;
use std::sync::Arc;

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.b.len() - self.at {
            return Err(Error::new("truncated native document export"));
        }
        let s = &self.b[self.at..self.at + n];
        self.at += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn id(&mut self) -> Result<Id> {
        Ok(Id(self.take(16)?.try_into().unwrap()))
    }
    fn p3(&mut self) -> Result<[f64; 3]> {
        Ok([self.f64()?, self.f64()?, self.f64()?])
    }
    fn cplane(&mut self) -> Result<NamedCPlane> {
        Ok(NamedCPlane {
            name: self.str()?,
            origin: self.p3()?,
            x_axis: self.p3()?,
            y_axis: self.p3()?,
            grid_spacing: self.f64()?,
            snap_spacing: self.f64()?,
            grid_line_count: self.i32()?,
            thick_line_frequency: self.i32()?,
            depth_buffered: self.u8()? != 0,
        })
    }
    fn view(&mut self, source: usize) -> Result<NamedView> {
        Ok(NamedView {
            id: self.id()?,
            name: self.str()?,
            parallel: self.u8()? != 0,
            location: self.p3()?,
            direction: self.p3()?,
            up: self.p3()?,
            frustum: [
                self.f64()?,
                self.f64()?,
                self.f64()?,
                self.f64()?,
                self.f64()?,
                self.f64()?,
            ],
            target: self.p3()?,
            display_mode: self.id()?,
            source: Some(source),
        })
    }
    fn instance(&mut self) -> Result<Option<Instance>> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        let definition = self.id()?;
        let mut xform = [0.0; 16];
        for v in &mut xform {
            *v = self.f64()?;
        }
        Ok(Some(Instance { definition, xform }))
    }
    fn str(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec())
            .map_err(|_| Error::new("native text is not UTF-8"))
    }
    fn color(&mut self) -> Result<[u8; 4]> {
        Ok(self.take(4)?.try_into().unwrap())
    }
    /// hostdoc.cpp put_section_style: a presence byte, then the fields.
    fn section_style(&mut self) -> Result<Option<crate::SectionStyle>> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        let fill = self.u8()?;
        let fill_color = self.opt_color()?;
        let boundary_visible = self.u8()? != 0;
        let boundary_color = self.opt_color()?;
        let boundary_width_scale = self.f64()?;
        let hatch = self.u8()? != 0;
        Ok(Some(crate::SectionStyle {
            fill,
            fill_color,
            boundary_visible,
            boundary_color,
            boundary_width_scale,
            hatch,
        }))
    }
    fn opt_color(&mut self) -> Result<Option<[u8; 4]>> {
        let set = self.u8()? != 0;
        let c = self.color()?;
        Ok(set.then_some(c))
    }
    fn strings(&mut self) -> Result<Vec<(String, String)>> {
        let n = self.u32()?;
        (0..n).map(|_| Ok((self.str()?, self.str()?))).collect()
    }
}

#[derive(Default)]
struct Writer(Vec<u8>);
impl Writer {
    /// As [`Reader::section_style`].
    fn section_style(&mut self, s: Option<&crate::SectionStyle>) {
        let Some(s) = s else {
            self.u8(0);
            return;
        };
        self.u8(1);
        self.u8(s.fill);
        self.opt_color(s.fill_color);
        self.u8(s.boundary_visible as u8);
        self.opt_color(s.boundary_color);
        self.f64(s.boundary_width_scale);
        self.u8(s.hatch as u8);
    }
    fn opt_color(&mut self, c: Option<[u8; 4]>) {
        self.u8(c.is_some() as u8);
        self.0.extend_from_slice(&c.unwrap_or([0; 4]));
    }
    fn gone(&mut self, entries: Vec<(Id, &String)>) {
        self.u32(entries.len() as u32);
        for (id, name) in entries {
            self.id(id);
            self.str(name);
        }
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn id(&mut self, v: Id) {
        self.0.extend_from_slice(&v.0);
    }
    fn blob(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }
    fn i32(&mut self, v: i32) {
        self.u32(v as u32);
    }
    fn p3(&mut self, p: &[f64; 3]) {
        for v in p {
            self.f64(*v);
        }
    }
    fn str(&mut self, v: &str) {
        self.blob(v.as_bytes());
    }
}

pub(crate) struct Export {
    pub units: u32,
    pub tolerance: f64,
    pub angle_tolerance_radians: f64,
    pub relative_tolerance: f64,
    pub layers: Vec<Layer>,
    pub objects: Vec<Object>,
    pub current_layer: Id,
    pub groups: Vec<Group>,
    pub materials: Vec<Material>,
    pub embedded: Vec<EmbeddedFile>,
    pub layer_materials: HashMap<Id, Id>,
    pub blocks: Vec<BlockDefinition>,
    pub document_text: Vec<(String, String)>,
    pub cplanes: Vec<NamedCPlane>,
    pub views: Vec<NamedView>,
    pub viewport_views: Vec<NamedView>,
    pub layouts: Vec<LayoutPage>,
    pub linetypes: Vec<Linetype>,
    pub layer_linetypes: HashMap<Id, Id>,
    pub linetype_scale: f64,
    pub dim_styles: Vec<DimStyle>,
    pub current_dim_style: Id,
    pub hatch_patterns: Vec<HatchPattern>,
    /// openNURBS `ON_3dmAnnotationSettings`: (hatch scaling enabled, model space hatch scale).
    pub hatch_scaling: (bool, f64),
    pub held: crate::Held,
    pub notes: crate::Notes,
}

pub(crate) fn parse_export(bytes: &[u8]) -> Result<Export> {
    let mut r = Reader { b: bytes, at: 0 };
    if r.take(4)? != b"NHD1" {
        return Err(Error::new("not a host document export"));
    }
    let units = r.u32()?;
    let tolerance = r.f64()?;
    let angle_tolerance_radians = r.f64()?;
    let relative_tolerance = r.f64()?;
    let mut layers = Vec::new();
    let mut by_index = HashMap::new();
    for _ in 0..r.u32()? {
        let id = r.id()?;
        let index = r.i32()?;
        let name = r.str()?;
        let parent = r.id()?;
        let color = r.color()?;
        let visible = r.u8()? != 0;
        let locked = r.u8()? != 0;
        let plot_set = r.u8()? != 0;
        let plot = r.color()?;
        let plot_weight = r.f64()?;
        by_index.insert(index, id);
        layers.push(Layer {
            id,
            name,
            parent,
            color,
            visible,
            locked,
            plot_color: plot_set.then_some(plot),
            plot_weight,
        });
    }
    let mut objects = Vec::new();
    for _ in 0..r.u32()? {
        let id = r.id()?;
        let class = r.str()?;
        let layer_index = r.i32()?;
        // MEASURED today's Open (rhino3dm keeps the index; openNURBS
        // ONX_Model::LayerFromIndex answers its default layer for one the table does not
        // hold): such an object still opens. Here it goes to the file's default layer, the
        // lowest index (today's model.py keeps its default layer at index 0).
        let layer = match by_index.get(&layer_index) {
            Some(l) => *l,
            None => *by_index
                .iter()
                .min_by_key(|(i, _)| **i)
                .map(|(_, l)| l)
                .ok_or_else(|| {
                    Error::new(format!(
                        "object {id:?} names layer index {layer_index}, and the file holds no layer"
                    ))
                })?,
        };
        let attributes = Attributes {
            layer,
            name: r.str()?,
            mode: r.u8()?,
            visible: r.u8()? != 0,
            color_source: r.u8()?,
            color: r.color()?,
            user_strings: r.strings()?,
            groups: (0..r.u32()?).map(|_| r.id()).collect::<Result<_>>()?,
            material_source: r.u8()?,
            material: r.id()?,
            linetype_source: r.u8()?,
            linetype: r.id()?,
            print_color_source: r.u8()?,
            print_color: r.color()?,
            print_width_source: r.u8()?,
            print_width: r.f64()?,
            linetype_scale: r.f64()?,
            draw_order: r.i32()?,
            display_modes: (0..r.u32()?)
                .map(|_| Ok((r.id()?, r.id()?)))
                .collect::<Result<_>>()?,
            clip_label: r.u8()?,
            section_source: r.u8()?,
            section_style: r.section_style()?,
            base: Payload::Source,
        };
        let user_strings = r.strings()?;
        let instance = r.instance()?;
        let geometry = Geometry {
            class,
            user_strings,
            payload: Payload::Source,
            instance,
        };
        objects.push(Object {
            id,
            attributes,
            geometry,
            master: None,
        });
    }
    let current_layer = r.id()?;
    let mut groups = Vec::new();
    for _ in 0..r.u32()? {
        groups.push(Group {
            id: r.id()?,
            name: r.str()?,
        });
    }
    let mut materials = Vec::new();
    for _ in 0..r.u32()? {
        materials.push(Material {
            id: r.id()?,
            name: r.str()?,
            diffuse: r.color()?,
            transparency: r.f64()?,
            texture: r.str()?,
        });
    }
    let mut embedded = Vec::new();
    for _ in 0..r.u32()? {
        let name = r.str()?;
        let n = r.u32()? as usize;
        embedded.push(EmbeddedFile {
            name,
            bytes: r.take(n)?.into(),
        });
    }
    let mut layer_materials = HashMap::new();
    for _ in 0..r.u32()? {
        let layer = r.id()?;
        layer_materials.insert(layer, r.id()?);
    }
    let mut blocks = Vec::new();
    for _ in 0..r.u32()? {
        let id = r.id()?;
        let name = r.str()?;
        let members = (0..r.u32()?).map(|_| r.id()).collect::<Result<_>>()?;
        blocks.push(BlockDefinition { id, name, members });
    }
    let document_text = (0..r.u32()?)
        .map(|_| Ok((r.str()?, r.str()?)))
        .collect::<Result<Vec<_>>>()?;
    let cplanes = (0..r.u32()?)
        .map(|_| r.cplane())
        .collect::<Result<Vec<_>>>()?;
    let views = (0..r.u32()? as usize)
        .map(|i| r.view(i))
        .collect::<Result<Vec<_>>>()?;
    let viewport_views = (0..r.u32()? as usize)
        .map(|i| r.view(i))
        .collect::<Result<Vec<_>>>()?;
    let layouts = (0..r.u32()?)
        .map(|_| {
            Ok(LayoutPage {
                source: Some(r.u32()?),
                id: r.id()?,
                name: r.str()?,
                size_mm: [r.f64()?, r.f64()?],
                objects: r.u32()?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let mut linetypes = Vec::new();
    for _ in 0..r.u32()? {
        let id = r.id()?;
        let name = r.str()?;
        let segments = (0..r.u32()?)
            .map(|_| Ok((r.f64()?, r.u8()? == 1)))
            .collect::<Result<Vec<_>>>()?;
        let model_distances = r.u8()? == 1;
        linetypes.push(Linetype {
            id,
            name,
            segments,
            model_distances,
        });
    }
    let linetype_scale = r.f64()?;
    let mut layer_linetypes = HashMap::new();
    for _ in 0..r.u32()? {
        let layer = r.id()?;
        layer_linetypes.insert(layer, r.id()?);
    }
    let dim_styles = (0..r.u32()?)
        .map(|_| {
            Ok(DimStyle {
                id: r.id()?,
                name: r.str()?,
                text_height: r.f64()?,
                arrow_size: r.f64()?,
                archive: None,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let current_dim_style = r.id()?;
    let hatch_patterns = (0..r.u32()?)
        .map(|_| {
            let (id, name, solid, line_count) = (r.id()?, r.str()?, r.u8()? == 0, r.u32()?);
            let lines = (0..line_count)
                .map(|_| {
                    let angle = r.f64()?;
                    let base = [r.f64()?, r.f64()?];
                    let offset = [r.f64()?, r.f64()?];
                    let dashes = (0..r.u32()?).map(|_| r.f64()).collect::<Result<Vec<_>>>()?;
                    Ok(HatchLine {
                        angle,
                        base,
                        offset,
                        dashes,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(HatchPattern {
                id,
                name,
                solid,
                line_count,
                lines,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let hatch_scaling = (r.u8()? != 0, r.f64()?);
    let held = crate::Held {
        dim_styles: (0..r.u32()?).map(|_| r.id()).collect::<Result<_>>()?,
        hatch_patterns: (0..r.u32()?).map(|_| r.id()).collect::<Result<_>>()?,
        embedded: (0..r.u32()?).map(|_| r.str()).collect::<Result<_>>()?,
    };
    let notes = crate::Notes {
        text: r.str()?,
        locked: r.u8()? != 0,
        html: r.u8()? != 0,
    };
    if r.at != bytes.len() {
        return Err(Error::new("native document export has trailing bytes"));
    }
    Ok(Export {
        units,
        tolerance,
        angle_tolerance_radians,
        relative_tolerance,
        layers,
        objects,
        current_layer,
        groups,
        materials,
        embedded,
        layer_materials,
        blocks,
        document_text,
        cplanes,
        views,
        viewport_views,
        layouts,
        linetypes,
        layer_linetypes,
        linetype_scale,
        dim_styles,
        current_dim_style,
        hatch_patterns,
        hatch_scaling,
        held,
        notes,
    })
}

pub(crate) struct GeometryInfo {
    pub class: String,
    pub user_strings: Vec<(String, String)>,
    #[allow(dead_code)]
    pub bbox: [f64; 6],
    #[allow(dead_code)]
    pub brep_faces: u32,
    #[allow(dead_code)]
    pub brep_solid: bool,
    pub instance: Option<Instance>,
}

/// The vertices and the four-wide faces of a mesh.
type MeshFaces = (Vec<[f64; 3]>, Vec<[u32; 4]>);

/// What `nhd_mesh_faces_v1` writes.
pub(crate) fn parse_mesh_faces(bytes: &[u8]) -> Result<MeshFaces> {
    let mut r = Reader { b: bytes, at: 0 };
    let n = r.u32()?;
    let vertices = (0..n).map(|_| r.p3()).collect::<Result<_>>()?;
    let n = r.u32()?;
    let faces = (0..n)
        .map(|_| Ok([r.u32()?, r.u32()?, r.u32()?, r.u32()?]))
        .collect::<Result<_>>()?;
    Ok((vertices, faces))
}

/// The archives `nhd_mesh_pieces_v1` writes.
pub(crate) fn parse_mesh_pieces(bytes: &[u8]) -> Result<Vec<Arc<[u8]>>> {
    let mut r = Reader { b: bytes, at: 0 };
    let n = r.u32()?;
    (0..n)
        .map(|_| {
            let size = r.u32()? as usize;
            Ok(r.take(size)?.into())
        })
        .collect()
}

/// The two lists of `nhd_testing_mesh_paint`.
pub(crate) fn parse_mesh_paint(bytes: &[u8]) -> Result<(Vec<u32>, Vec<u32>)> {
    let mut r = Reader { b: bytes, at: 0 };
    let mut list = || -> Result<Vec<u32>> { (0..r.u32()?).map(|_| r.u32()).collect() };
    Ok((list()?, list()?))
}

/// Vertex normals and n-gon outlines (`nhd_testing_mesh_normals`).
pub(crate) fn parse_mesh_normals(bytes: &[u8]) -> Result<crate::testing::MeshNormals> {
    let mut r = Reader { b: bytes, at: 0 };
    let n = r.u32()?;
    let vertices = (0..n).map(|_| r.p3()).collect::<Result<_>>()?;
    let n = r.u32()?;
    let ngons = (0..n)
        .map(|_| (0..r.u32()?).map(|_| r.u32()).collect::<Result<Vec<_>>>())
        .collect::<Result<_>>()?;
    Ok(crate::testing::MeshNormals { vertices, ngons })
}

/// What `nhd_testing_mesh_parts` writes.
pub(crate) fn parse_mesh_parts(bytes: &[u8]) -> Result<crate::testing::MeshParts> {
    let mut r = Reader { b: bytes, at: 0 };
    let faces = (0..r.u32()?)
        .map(|_| Ok([r.u32()?, r.u32()?, r.u32()?, r.u32()?]))
        .collect::<Result<_>>()?;
    let normals = (0..r.u32()?).map(|_| r.p3()).collect::<Result<_>>()?;
    let count = r.u32()?;
    let mut list = || -> Result<Vec<u32>> { (0..r.u32()?).map(|_| r.u32()).collect() };
    let ngons = (0..count)
        .map(|_| Ok((list()?, list()?)))
        .collect::<Result<_>>()?;
    Ok(crate::testing::MeshParts {
        faces,
        normals,
        ngons,
    })
}

pub(crate) fn parse_geometry_info(bytes: &[u8]) -> Result<GeometryInfo> {
    let mut r = Reader { b: bytes, at: 0 };
    let class = r.str()?;
    let user_strings = r.strings()?;
    let mut bbox = [0.0; 6];
    for v in &mut bbox {
        *v = r.f64()?;
    }
    let brep_faces = r.u32()?;
    let brep_solid = r.u8()? != 0;
    Ok(GeometryInfo {
        class,
        user_strings,
        bbox,
        brep_faces,
        brep_solid,
        instance: r.instance()?,
    })
}

/// Exact facts about an archive (bounding box, brep face count, closed solid).
pub fn geometry_facts(bytes: &[u8]) -> Result<([f64; 6], u32, bool)> {
    let i = parse_geometry_info(&crate::ffi::geometry_info(bytes)?)?;
    Ok((i.bbox, i.brep_faces, i.brep_solid))
}

/// The save plan for cpp/hostdoc.cpp `nhd_save`.
pub(crate) fn save_plan(doc: &Document, overrides: &HashMap<Id, Arc<[u8]>>) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(doc.units);
    w.f64(doc.tolerance);
    w.f64(doc.angle_tolerance_radians);
    w.f64(doc.relative_tolerance);
    w.u32(doc.layers.len() as u32);
    for layer in &doc.layers {
        w.id(layer.id);
        match doc.base_layers.get(&layer.id) {
            Some(base) if base == layer => {
                w.u8(0);
                continue;
            }
            Some(_) => w.u8(1),
            None => w.u8(2),
        }
        w.str(&layer.name);
        w.id(layer.parent);
        w.0.extend_from_slice(&layer.color);
        w.u8(layer.visible as u8);
        w.u8(layer.locked as u8);
        w.u8(layer.plot_color.is_some() as u8);
        w.0.extend_from_slice(&layer.plot_color.unwrap_or([0, 0, 0, 255]));
        w.f64(layer.plot_weight);
    }
    w.u32(doc.groups.len() as u32);
    for group in &doc.groups {
        w.id(group.id);
        match doc.base_groups.get(&group.id) {
            Some(base) if base == group => {
                w.u8(0);
                continue;
            }
            Some(_) => w.u8(1),
            None => w.u8(2),
        }
        w.str(&group.name);
    }
    w.u32(doc.materials.len() as u32);
    for m in &doc.materials {
        w.id(m.id);
        match doc.base_materials.get(&m.id) {
            Some(base) if base == m => {
                w.u8(0);
                continue;
            }
            Some(_) => w.u8(1),
            None => w.u8(2),
        }
        w.str(&m.name);
        w.0.extend_from_slice(&m.diffuse);
        w.f64(m.transparency);
        w.str(&m.texture);
    }
    // embedded files: the whole table [name, bytes] (it replaces the file's)
    w.u32(doc.embedded.len() as u32);
    for e in &doc.embedded {
        w.str(&e.name);
        w.blob(&e.bytes);
    }
    // layer materials: flag 0 keep / 1 [layer id, material id] for every layer
    if doc.layer_materials == doc.base.layer_materials {
        w.u8(0);
    } else {
        w.u8(1);
        w.u32(doc.layers.len() as u32);
        for layer in &doc.layers {
            w.id(layer.id);
            w.id(doc
                .layer_materials
                .get(&layer.id)
                .copied()
                .unwrap_or(Id::NIL));
        }
    }
    w.u32(doc.linetypes.len() as u32);
    for lt in &doc.linetypes {
        w.id(lt.id);
        match doc.base_linetypes.get(&lt.id) {
            Some(base) if base == lt => {
                w.u8(0);
                continue;
            }
            Some(_) => w.u8(1),
            None => w.u8(2),
        }
        w.str(&lt.name);
        if !doc.base_linetypes.contains_key(&lt.id) {
            w.u32(lt.segments.len() as u32);
            for (length, line) in &lt.segments {
                w.f64(*length);
                w.u8(if *line { 1 } else { 2 });
            }
        }
    }
    if doc.layer_linetypes == doc.base.layer_linetypes {
        w.u8(0);
    } else {
        w.u8(1);
        w.u32(doc.layers.len() as u32);
        for layer in &doc.layers {
            w.id(layer.id);
            w.id(doc
                .layer_linetypes
                .get(&layer.id)
                .copied()
                .unwrap_or(Id::NIL));
        }
    }
    // dimension styles: 0 keep, 1 edit (two sizes), 2 new or replaced (name, archive, sizes)
    w.u32(doc.dim_styles.len() as u32);
    for ds in &doc.dim_styles {
        w.id(ds.id);
        if doc.base.dim_styles.iter().any(|b| b == ds) {
            w.u8(0);
        } else {
            match &ds.archive {
                Some(archive) => {
                    w.u8(2);
                    w.str(&ds.name);
                    w.blob(archive);
                }
                None => w.u8(1),
            }
            w.f64(ds.text_height);
            w.f64(ds.arrow_size);
        }
    }
    if doc.current_dim_style == doc.base.current_dim_style {
        w.u8(0);
    } else {
        w.u8(1);
        w.id(doc.current_dim_style);
    }
    // purged dimension styles and hatch patterns of the opened file: [id, name]
    let styles = doc.base.dim_styles.iter().map(|s| (s.id, &s.name));
    let gone_styles = styles.filter(|(id, _)| !doc.dim_styles.iter().any(|s| s.id == *id));
    w.gone(gone_styles.collect());
    let patterns = doc.base.hatch_patterns.iter().map(|(id, name)| (*id, name));
    let gone_patterns = patterns.filter(|(id, _)| !doc.hatch_patterns.iter().any(|p| p.id == *id));
    w.gone(gone_patterns.collect());
    // current layer: 0 keep / 1 set
    if doc.current_layer == doc.base.current_layer || doc.current_layer == Id::NIL {
        w.u8(0);
    } else {
        w.u8(1);
        w.id(doc.current_layer);
    }
    // block definitions: [id, flag 0 keep / 2 new, name, member ids]
    w.u32(doc.blocks.len() as u32);
    for b in &doc.blocks {
        w.id(b.id);
        if doc.base_blocks.contains(&b.id) {
            w.u8(0);
            continue;
        }
        w.u8(2);
        w.str(&b.name);
        w.u32(b.members.len() as u32);
        for m in &b.members {
            w.id(*m);
        }
    }
    w.u32(doc.order.len() as u32);
    for id in &doc.order {
        let o = &doc.objects[id];
        w.id(*id);
        // names given at open are written back as the file's own
        let file_attrs = doc.file_attributes(id, &o.attributes);
        let attr_kind = match (&o.attributes.base, doc.base_objects.get(id)) {
            (Payload::Source, Some(base)) if *base == *file_attrs => 0,
            (Payload::Source, _) => 2,
            (Payload::Archive(_), _) => 1,
        };
        w.u8(attr_kind);
        if let Payload::Archive(bytes) = &o.attributes.base {
            w.blob(bytes);
        }
        match (overrides.get(id), &o.geometry.payload) {
            (Some(bytes), _) | (None, Payload::Archive(bytes)) => {
                w.u8(1);
                w.blob(bytes);
            }
            (None, Payload::Source) => w.u8(0),
        }
        if attr_kind != 0 {
            let a: &crate::Attributes = &file_attrs;
            w.id(a.layer);
            w.str(&a.name);
            w.u8(a.mode);
            w.u8(a.visible as u8);
            w.u8(a.color_source);
            w.0.extend_from_slice(&a.color);
            w.u32(a.user_strings.len() as u32);
            for (k, v) in &a.user_strings {
                w.str(k);
                w.str(v);
            }
            w.u32(a.groups.len() as u32);
            for g in &a.groups {
                w.id(*g);
            }
            w.u8(a.material_source);
            w.id(a.material);
            w.u8(a.linetype_source);
            w.id(a.linetype);
            w.u8(a.print_color_source);
            w.0.extend_from_slice(&a.print_color);
            w.u8(a.print_width_source);
            w.f64(a.print_width);
            w.f64(a.linetype_scale);
            w.i32(a.draw_order);
            w.u32(a.display_modes.len() as u32);
            for (view, mode) in &a.display_modes {
                w.id(*view);
                w.id(*mode);
            }
            w.u8(a.clip_label);
            w.u8(a.section_source);
            w.section_style(a.section_style.as_ref());
        }
    }
    // the hatch scaling is saved in the annotation settings (below), never as document text
    let text: Vec<&(String, String)> = doc
        .document_text
        .iter()
        .filter(|(k, _)| k != crate::HATCH_SCALING_KEY)
        .collect();
    if text.iter().copied().eq(doc.base.document_text.iter()) {
        w.u8(0);
    } else {
        w.u8(1);
        w.u32(text.len() as u32);
        for (k, v) in text {
            w.str(k);
            w.str(v);
        }
    }
    if doc.cplanes == doc.base.cplanes {
        w.u8(0);
    } else {
        w.u8(1);
        w.u32(doc.cplanes.len() as u32);
        for c in &doc.cplanes {
            w.str(&c.name);
            w.p3(&c.origin);
            w.p3(&c.x_axis);
            w.p3(&c.y_axis);
            w.f64(c.grid_spacing);
            w.f64(c.snap_spacing);
            w.i32(c.grid_line_count);
            w.i32(c.thick_line_frequency);
            w.u8(c.depth_buffered as u8);
        }
    }
    if doc.views == doc.base.views {
        w.u8(0);
    } else {
        w.u8(1);
        w.u32(doc.views.len() as u32);
        for v in &doc.views {
            w.i32(v.source.map_or(-1, |i| i as i32));
            w.id(v.id);
            w.str(&v.name);
            w.u8(v.parallel as u8);
            w.p3(&v.location);
            w.p3(&v.direction);
            w.p3(&v.up);
            for f in v.frustum {
                w.f64(f);
            }
            w.p3(&v.target);
        }
    }
    w.u32(doc.viewport_views.len() as u32);
    for v in &doc.viewport_views {
        w.id(v.id);
        w.str(&v.name);
        w.u8(v.parallel as u8);
        w.p3(&v.location);
        w.p3(&v.direction);
        w.p3(&v.up);
        for f in v.frustum {
            w.f64(f);
        }
        w.p3(&v.target);
        w.id(v.display_mode);
    }
    // layout pages: 0 keep / 1 replace with the list
    if doc.layouts == doc.base.layouts {
        w.u8(0);
    } else {
        w.u8(1);
        w.u32(doc.layouts.len() as u32);
        for p in &doc.layouts {
            w.i32(p.source.map_or(-1, |i| i as i32));
            w.id(p.id);
            w.str(&p.name);
            w.f64(p.size_mm[0]);
            w.f64(p.size_mm[1]);
        }
    }
    let (hatch_on, hatch_scale) = doc.hatch_scaling();
    w.u8(hatch_on as u8);
    w.f64(hatch_scale);
    // notes: 0 keep / 1 replace
    if doc.notes == doc.base.notes {
        w.u8(0);
    } else {
        w.u8(1);
        w.str(&doc.notes.text);
        w.u8(doc.notes.locked as u8);
        w.u8(doc.notes.html as u8);
    }
    w.0
}

/// The What report's geometry facts (hostdoc.cpp nhd_geometry_what).
pub(crate) fn parse_what(bytes: &[u8]) -> Result<crate::properties::GeometryFacts> {
    let mut r = Reader { b: bytes, at: 0 };
    let class = r.str()?;
    let kind = r.u8()?;
    let degree = [r.i32()?, r.i32()?];
    let control_points = [r.i32()?, r.i32()?];
    let closed = [r.u8()? != 0, r.u8()? != 0];
    let periodic = [r.u8()? != 0, r.u8()? != 0];
    let faces = r.u32()?;
    let vertices = r.u32()?;
    let solid = r.u8()? != 0;
    let mut extents = [0.0; 6];
    for v in &mut extents {
        *v = r.f64()?;
    }
    let more = |r: &Reader| r.at < r.b.len();
    let curve = if kind == 1 && more(&r) {
        let f = r.u8()?;
        let center = [r.f64()?, r.f64()?, r.f64()?];
        Some(crate::properties::CurveFacts {
            circle: f & 1 != 0,
            arc: f & 2 != 0,
            ellipse: f & 4 != 0,
            linear: f & 8 != 0,
            polyline: f & 16 != 0,
            rational: f & 32 != 0,
            center,
            radius: r.f64()?,
            polyline_points: r.i32()?,
            segments: r.i32()?,
        })
    } else {
        None
    };
    let extrusion = if kind == 4 && more(&r) {
        Some(crate::properties::ExtrusionFacts {
            capped_top: r.u8()? != 0,
            capped_bottom: r.u8()? != 0,
            profiles: r.i32()?,
            profile_class: r.str()?,
            profile_closed: r.u8()? != 0,
            profile_segments: r.i32()?,
            path: [r.f64()?, r.f64()?, r.f64()?, r.f64()?, r.f64()?, r.f64()?],
        })
    } else {
        None
    };
    Ok(crate::properties::GeometryFacts {
        curve,
        extrusion,
        class,
        kind,
        degree,
        control_points,
        closed,
        periodic,
        faces,
        vertices,
        solid,
        extents,
    })
}
