// SPDX-License-Identifier: GPL-3.0-or-later
//! The native host's document model.
//!
//! * Objects with stable 16-byte ids (the openNURBS object UUID), in file order.
//! * Layers (id, name, parent, colour, visible, locked).
//! * Attributes the host edits (layer, name, mode, visibility, colour, user strings);
//!   everything else in an object's attributes is carried untouched.
//! * EXACT geometry payloads: an object's geometry is either the object exactly as the
//!   opened file holds it ([`Payload::Source`]) or a complete openNURBS archive
//!   ([`Payload::Archive`]) -- NURBS curves, NURBS surfaces, breps, anything openNURBS
//!   holds. Nothing here tessellates; display meshes belong to the renderer.
//! * The app's exact OCCT masters ([`Master`]: BinTools bytes, SHA-256 and the manifest
//!   record) and recipes (the `Narwhal3D:Recipe` geometry user string, carried inside the
//!   exact archive).
//! * ONE Undo/Redo history: a [`Transaction`] is one command; commit records exactly one
//!   record (none when nothing changed), cancel or drop records nothing and restores the
//!   document.
//! * Selection state (not part of the history, as in the reference application; Undo deselects what it removes).
//! * Open/save `.3dm` ([`Document::open_3dm`], [`Document::save_3dm`]) through the pinned
//!   openNURBS ONX_Model reader/writer -- "write what was read", the qualified native save
//!   -- and `.narwhal` ([`Document::open_narwhal`], [`Document::save_narwhal`]) through
//!   `narwhal-document-core`'s container, masters carried byte for byte.
#![deny(unsafe_code)]

pub mod annotation;
pub mod annotation_bundle;
pub mod annotation_bundle_abi;
pub mod audit;
pub mod autosave;
mod codec;
pub mod display;
pub mod dxf;
pub mod dxf_import;
mod ffi;
mod fragment;
mod special;
pub use fragment::FragmentTables;
mod display_toggles;
mod history;
mod history_memory;
mod viewport_cplanes;
mod viewport_grids;
mod viewport_mplanes;
pub use display_toggles::DisplayToggles;
/// A mesh's vertices and its faces (a triangle repeats its last index).
pub type MeshFaces = (Vec<[f64; 3]>, Vec<[u32; 4]>);

pub use history::{HistorySteps, HistoryUsage, PurgeNotice, DEFAULT_UNDO_BYTES};
pub use viewport_cplanes::ViewportCPlane;
mod iges;
mod io;
pub mod layouts;
pub mod properties;
pub mod read_only_model;
pub mod states;
pub mod vector_import;
pub use audit::{AuditIssue, AuditKind};
pub use iges::IgesOptions;
pub use io::{read_step_pieces, step_unit, StepReader, DEFAULT_MESH_ANGLE_DEG, MESH_DERIVED};
pub use properties::{CurveFacts, ExtrusionFacts, GeometryFacts, Representation, WhatReport};
mod narwhal;
mod occt;
pub use occt::InsidePart;
mod open_parity;
mod purge;
pub use purge::PurgeTable;
mod recipe;

use narwhal_document_core::{png::Rgba, preview};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use codec::geometry_facts;

/// Signed volume of an exact brep (or extrusion) archive, positive = outward faces. A brep
/// whose faces are all untrimmed surfaces is integrated in openNURBS; any other goes to
/// OCCT through geometry_core (the faces imported exactly with their trims, then
/// BRepGProp). Refused by name when neither can measure it exactly.
pub fn brep_signed_volume(bytes: &[u8]) -> Result<f64> {
    match ffi::signed_volume(bytes) {
        Ok(b) => {
            let a: [u8; 8] = b
                .as_slice()
                .try_into()
                .map_err(|_| Error::new("malformed volume"))?;
            Ok(f64::from_ne_bytes(a))
        }
        Err(untrimmed) => {
            if !untrimmed.message().contains("trimmed face") {
                return Err(untrimmed);
            }
            occt::faces_signed_volume(&ffi::nhf(bytes)?)
        }
    }
}
pub use history::{PreparedInsert, Record, Transaction};
pub use occt::measures_on_this_thread;
pub use occt::{JoinedEdges, MicroEdges, RebuiltEdges};
/// Runs `f` holding the process's one openNURBS lock. openNURBS keeps process-wide state
/// that is not thread-safe, so any other crate that calls openNURBS itself (the host's own
/// reader glue) must call it through this, never through a second lock. Not reentrant:
/// `f` must not call back into this crate.
pub fn with_opennurbs<T>(f: impl FnOnce() -> T) -> T {
    ffi::locked(f)
}
/// openNURBS ON::LengthUnitSystem values for the common units.
/// The largest preview side `set_preview` accepts (OURS: a host render, scaled down on save).
pub const MAX_PREVIEW_SIDE: u32 = 8192;
/// Document user text keys the app reserves for its own file data (OURS).
pub const RESERVED_TEXT_PREFIX: &str = "Narwhal3D:";

/// Whether two user text keys name one entry of a .3dm file (compared without case).
pub fn same_text_key(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// openNURBS `ON::LengthUnitSystem::CustomUnits`.
pub const CUSTOM_UNITS: u32 = 11;
/// Document text holding a custom unit's metres per unit (model.py `CUSTOM_UNIT_SCALE_KEY`).
pub const CUSTOM_UNIT_SCALE_KEY: &str = "Narwhal3D:CustomUnitScale";
/// Document text holding a custom unit's display name (model.py `CUSTOM_UNIT_NAME_KEY`).
pub const CUSTOM_UNIT_NAME_KEY: &str = "Narwhal3D:CustomUnitName";

/// Document text holding the model base point (ModelBasePoint), "x,y,z" in shortest
/// round-trip decimals so it reopens bit for bit. OURS: kept as reserved document text, so it
/// undoes, saves and reopens with the document in .3dm and .narwhal alike.
pub const MODEL_BASE_POINT_KEY: &str = "Narwhal3D:ModelBasePoint";

/// Document text holding the document hatch scaling (HatchScale): "Enabled,<scale>" or
/// "Disabled,<scale>". MEASURED (commands/hatch.htm#HatchScale, documentproperties/hatch.htm):
/// a document property, "Enable hatch scaling" and "Model space hatch scale". Saved in openNURBS'
/// `ON_3dmAnnotationSettings` (EnableHatchScaling / WorldViewHatchScale), which other programs
/// read; this text is only the in-memory form (Undo) and the migration source of older saves
/// that stored it as document text. It is never written to a file.
pub const HATCH_SCALING_KEY: &str = "Narwhal3D:HatchScaling";

/// Millimetres per custom unit, or the app's refusal text for a bad scale.
pub fn custom_unit_scale_mm(meters: f64) -> Result<f64> {
    custom_unit_mm(meters)
}

pub(crate) fn custom_unit_mm(meters: f64) -> Result<f64> {
    use narwhal_pure_core::units_layer_states as ul;
    ul::validate_custom_unit_scale_checked(meters).map_err(|e| {
        Error::new(match e {
            ul::CustomUnitScaleError::NonFiniteOrNonPositive => {
                format!("custom unit scale must be positive and finite (got {meters:?})")
            }
            ul::CustomUnitScaleError::OutOfRange => format!(
                "custom unit scale out of supported range [1e-09, 1e+09] meters/unit (got {meters:?})"
            ),
        })
    })
}

/// The app's text for a refused custom unit name.
pub(crate) fn custom_unit_name_error(
    e: narwhal_pure_core::units_layer_states::CustomUnitNameError,
) -> Error {
    Error::new(custom_unit_name_message(e))
}

/// The app's text for a refused custom unit name (native_units_layer_states.py).
pub fn custom_unit_name_message(
    e: narwhal_pure_core::units_layer_states::CustomUnitNameError,
) -> String {
    use narwhal_pure_core::units_layer_states::CustomUnitNameError as E;
    match e {
        E::Empty => "custom unit name must not be empty".to_string(),
        E::ControlChar => "custom unit name must not contain control characters".to_string(),
        E::TooLong => format!(
            "custom unit name is longer than {} bytes",
            narwhal_pure_core::units_layer_states::MAX_CUSTOM_UNIT_NAME_BYTES
        ),
        E::FixedUnit => "custom unit Name is only valid with CustomUnits".to_string(),
    }
}
pub const UNITS_MILLIMETERS: u32 = 2;
pub const UNITS_CENTIMETERS: u32 = 3;
pub const UNITS_METERS: u32 = 4;
pub const UNITS_INCHES: u32 = 8;
pub const UNITS_FEET: u32 = 9;
pub use narwhal::{NarwhalContract, NarwhalSnapshot};
// FoldFace, SolidPtOn, RefitTrim (#1726, #1723, #1713).
pub use occt::PolyhedronEdit;
pub use occt::{EdgeBorder, SolidEdit, DEFAULT_BINTOOLS_FORMAT};

/// The app's geometry user-string keys (narwhal3d/kernel/__init__.py, narwhal_document.py).
pub const MASTER_KEY: &str = "Narwhal3D:KernelShape";
pub const RECIPE_KEY: &str = "Narwhal3D:Recipe";
pub const REPRESENTATION_KEY: &str = "Narwhal3D:Representation";
pub const ANALYTIC_MASTER: &str = "analytic-master";
/// bridge._proxy_from_occt: "exact" or "triangulated" document form of a master's proxy.
pub const DOCUMENT_FORM_KEY: &str = "Narwhal3D:DocumentForm";
/// bridge.PROXY_WELD_TOL: the proxy mesh weld.
const PROXY_WELD_TOL: f64 = 1e-7;

/// onbrep.exact_brep: the exact openNURBS brep of a master, or the reason it was declined
/// (the helper's message, whitespace-stripped as the app strips it).
fn exact_document_form(bintools: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let text = occt::brep_description(bintools).map_err(|e| e.message().to_string())?;
    testing::exact_form_from_description(&text)
}

/// bridge._triangulated_proxy: the master's schema-1 document-proxy mesh (codec 2 = the
/// viewport policy, codec 4 = the app's coarser retry when OCCT emits no triangles),
/// welded at 1e-7 by the app's own weld, as an `ON_BrepFromMesh` brep with
/// single-precision vertices exactly as rhino3dm's `Brep.CreateFromMesh`. Display only.
/// A master's document form: the exact openNURBS form when `exact` and it builds, else the
/// app's triangulated proxy (with the reason the exact form was declined).
fn document_form_of(bintools: &[u8], exact: bool) -> Result<(Arc<[u8]>, Option<String>)> {
    let attempt = if exact {
        exact_document_form(bintools)
    } else {
        Err("exact form not attempted".into())
    };
    Ok(match attempt {
        Ok(exact) => (
            ffi::set_user_string(&exact, DOCUMENT_FORM_KEY, Some("exact"))?.into(),
            None,
        ),
        Err(why) => {
            let proxy = triangulated_proxy(bintools)?;
            (
                ffi::set_user_string(&proxy, DOCUMENT_FORM_KEY, Some("triangulated"))?.into(),
                Some(why),
            )
        }
    })
}

fn triangulated_proxy(bintools: &[u8]) -> Result<Vec<u8>> {
    let (verts, tris) = match occt::document_proxy_mesh(bintools, 2)? {
        Some(mesh) => mesh,
        None => occt::document_proxy_mesh(bintools, 4)?
            .ok_or_else(|| Error::new("OCCT produced no display triangles for the master"))?,
    };
    let welded = narwhal_pure_core::weld::weld_mesh(&verts, &tris, PROXY_WELD_TOL)
        .ok_or_else(|| Error::new("the display mesh could not be welded"))?;
    ffi::build_mesh_proxy(&welded.verts, &welded.tris)
}
pub const MASTER_DIGEST_KEY: &str = "Narwhal3D:NativeMasterSHA256";

/// Is native/geometry_core (exact OCCT master transform and summaries) linked?
pub fn geometry_core_available() -> bool {
    occt::available()
}

/// The literal a host_document built WITH geometry_core carries; the release verifiers
/// find it in the host's bytes and refuse the "geometry_core not linked" fallback. A whole
/// literal per build, so a build without the kernel cannot contain the linked one.
#[cfg(has_geometry_core)]
pub const GEOMETRY_CORE_MARKER: &str = "NARWHAL_HOSTDOC_GEOMETRY_CORE_V1=linked;";
#[cfg(not(has_geometry_core))]
pub const GEOMETRY_CORE_MARKER: &str = "NARWHAL_HOSTDOC_GEOMETRY_CORE_V1=absent;";

/// Is the openNURBS glue linked? Without it open/save/geometry calls fail by name.
pub fn opennurbs_available() -> bool {
    ffi::available()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(String);
impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
    pub fn message(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

/// A stable object or layer id (the openNURBS UUID bytes).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Id(pub [u8; 16]);
impl Id {
    pub const NIL: Id = Id([0; 16]);
    /// A fresh random (version 4) id.
    pub fn new_random() -> Id {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut out = [0u8; 16];
        for half in 0..2 {
            let mut h = RandomState::new().build_hasher();
            h.write_u64(SEQ.fetch_add(1, Ordering::Relaxed));
            h.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos()),
            );
            out[half * 8..half * 8 + 8].copy_from_slice(&h.finish().to_le_bytes());
        }
        // openNURBS stores Data1..3 little-endian; the version nibble lives in Data3's high byte.
        out[7] = (out[7] & 0x0f) | 0x40;
        out[8] = (out[8] & 0x3f) | 0x80;
        Id(out)
    }
    /// The canonical text form openNURBS and rhino3dm print.
    pub fn to_uuid_string(&self) -> String {
        let b = &self.0;
        format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
        )
    }
    pub fn parse_uuid(text: &str) -> Option<Id> {
        let hex: String = text.chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 || text.len() != 36 {
            return None;
        }
        let mut v = [0u8; 16];
        for (i, slot) in v.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(Id([
            v[3], v[2], v[1], v[0], v[5], v[4], v[7], v[6], v[8], v[9], v[10], v[11], v[12], v[13],
            v[14], v[15],
        ]))
    }
}
impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_uuid_string())
    }
}

/// Exact payload: as the opened file holds it, or a complete openNURBS archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    Source,
    Archive(Arc<[u8]>),
}

/// RGBA, alpha 255 = opaque.
pub type Color = [u8; 4];

/// openNURBS ON_SectionStyle, the fields the host reads and edits (the rest of a style an
/// opened file holds -- hatch scale and rotation, print colours, boundary linetype -- is
/// kept from the file's own record).
#[derive(Clone, Debug, PartialEq)]
pub struct SectionStyle {
    /// ON_SectionStyle::SectionBackgroundFillMode: 0 none, 1 viewport, 2 solid colour.
    pub fill: u8,
    /// BackgroundFillColor (None: unset).
    pub fill_color: Option<Color>,
    pub boundary_visible: bool,
    /// BoundaryColor (None: unset).
    pub boundary_color: Option<Color>,
    pub boundary_width_scale: f64,
    /// Whether a hatch pattern is set (HatchIndex); writing false clears it.
    pub hatch: bool,
}

impl Default for SectionStyle {
    /// MEASURED openNURBS ON_SectionStylePrivate defaults (opennurbs_sectionstyle.cpp):
    /// Viewport fill, colours unset, boundary visible at width scale 3, no hatch.
    fn default() -> Self {
        SectionStyle {
            fill: 1,
            fill_color: None,
            boundary_visible: true,
            boundary_color: None,
            boundary_width_scale: 3.0,
            hatch: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attributes {
    pub layer: Id,
    pub name: String,
    /// ON::object_mode (0 normal, 1 hidden, 2 locked, ...).
    pub mode: u8,
    /// Mirrors the mode (openNURBS couples them: a hidden object is not visible); the mode
    /// is what saves.
    pub visible: bool,
    /// ON::object_color_source (0 layer, 1 object, ...).
    pub color_source: u8,
    pub color: Color,
    pub user_strings: Vec<(String, String)>,
    /// Group membership (ids into `Document::groups`).
    pub groups: Vec<Id>,
    /// ON::object_material_source (0 layer, 1 object, 3 parent).
    pub material_source: u8,
    /// The object's own render material (Id::NIL for none), one of `Document::materials`
    /// (the material table itself is carried as read).
    pub material: Id,
    /// ON::object_linetype_source (0 layer, 1 object, 3 parent).
    pub linetype_source: u8,
    /// The object's own linetype (Id::NIL: continuous), one of `Document::linetypes`.
    pub linetype: Id,
    /// ON::plot_color_source (0 layer, 1 object, 2 display colour, 3 parent).
    pub print_color_source: u8,
    /// The object's own print colour (used when `print_color_source` is 1).
    pub print_color: Color,
    /// ON::plot_weight_source (0 layer, 1 object, 3 parent).
    pub print_width_source: u8,
    /// The object's own print width in millimetres: 0 the default width, below 0 not printed.
    pub print_width: f64,
    /// ON_3dmObjectAttributes::LinetypePatternScale (1.0 by default).
    pub linetype_scale: f64,
    /// ON_3dmObjectAttributes::m_display_order: among curves, hatches and annotations a
    /// higher value draws above a lower one; 0 (the default) draws in creation order.
    pub draw_order: i32,
    /// ON_3dmObjectAttributes::m_dmref: the object's own display modes, each a viewport id
    /// (Id::NIL: every viewport not named by another entry) and a display mode id. An
    /// entry with the mode id [`HIDDEN_IN_DETAIL`] hides the object in a layout's detail.
    pub display_modes: Vec<(Id, Id)>,
    /// ON_3dmObjectAttributes::ClippingPlaneLabelStyle (ON::SectionLabelStyle: 0 none,
    /// 1 dot, 2 text): how a clipping plane shows its name in viewports.
    pub clip_label: u8,
    /// ON_3dmObjectAttributes::SectionAttributesSource (ON::SectionAttributesSource: 0 from
    /// layer, 1 from object, 2 from parent, 3 from the cutting clipping plane): which section
    /// style fills this object's clipping section (a clipping plane: whose style it offers).
    pub section_source: u8,
    /// ON_3dmObjectAttributes::CustomSectionStyle (None: the object has none).
    pub section_style: Option<SectionStyle>,
    /// The attribute record the edited fields above are applied onto.
    pub base: Payload,
}

/// The mode id openNURBS puts in [`Attributes::display_modes`] to hide an object in one
/// detail of a layout (`ON_DisplayMaterialRef::m_invisible_in_detail_id`): not a display mode.
pub const HIDDEN_IN_DETAIL: &str = "1403a7e4-e7ad-4a01-a2aa-41dae6be7ecb";

/// ON::object_mode values.
pub const MODE_NORMAL: u8 = 0;
pub const MODE_HIDDEN: u8 = 1;
pub const MODE_LOCKED: u8 = 2;
/// An object that belongs to a block definition (not drawn on its own).
pub const MODE_BLOCK_MEMBER: u8 = 3;
/// ON::object_color_source / object_material_source values.
pub const SOURCE_LAYER: u8 = 0;
pub const SOURCE_OBJECT: u8 = 1;
pub const COLOR_SOURCE_MATERIAL: u8 = 2;
pub const SOURCE_PARENT: u8 = 3;

impl Attributes {
    pub fn hidden(&self) -> bool {
        self.mode == MODE_HIDDEN
    }
    pub fn locked(&self) -> bool {
        self.mode == MODE_LOCKED
    }
    /// Hide or show (a block member cannot be hidden on its own: refused).
    pub fn set_hidden(&mut self, on: bool) -> Result<()> {
        self.set_mode(MODE_HIDDEN, on)
    }
    /// Lock or unlock (refused for a block member). Hidden and locked are one mode, as in
    /// openNURBS: locking a hidden object shows it locked; clearing a flag the object does
    /// not have changes nothing.
    pub fn set_locked(&mut self, on: bool) -> Result<()> {
        self.set_mode(MODE_LOCKED, on)
    }
    fn set_mode(&mut self, flag: u8, on: bool) -> Result<()> {
        if self.mode == MODE_BLOCK_MEMBER {
            return Err(Error::new(
                "refused: a block definition member's mode belongs to its block",
            ));
        }
        if on {
            self.mode = flag;
        } else if self.mode == flag {
            self.mode = MODE_NORMAL;
        }
        self.visible = self.mode != MODE_HIDDEN;
        Ok(())
    }
    /// Colour by source: SOURCE_LAYER, SOURCE_OBJECT (with `color`), COLOR_SOURCE_MATERIAL
    /// or SOURCE_PARENT.
    pub fn set_color(&mut self, source: u8, color: Option<Color>) -> Result<()> {
        if ![
            SOURCE_LAYER,
            SOURCE_OBJECT,
            COLOR_SOURCE_MATERIAL,
            SOURCE_PARENT,
        ]
        .contains(&source)
        {
            return Err(Error::new("unknown colour source"));
        }
        self.color_source = source;
        if let Some(c) = color {
            self.color = c;
        }
        Ok(())
    }
    /// Material by source: SOURCE_LAYER, SOURCE_OBJECT or SOURCE_PARENT.
    pub fn set_material_source(&mut self, source: u8) -> Result<()> {
        if ![SOURCE_LAYER, SOURCE_OBJECT, SOURCE_PARENT].contains(&source) {
            return Err(Error::new("unknown material source"));
        }
        self.material_source = source;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Geometry {
    /// openNURBS class name (ON_NurbsCurve, ON_Brep, ON_Extrusion, ...).
    pub class: String,
    /// Geometry user strings (recipe, master key, representation tag ...), as in the payload.
    pub user_strings: Vec<(String, String)>,
    pub payload: Payload,
    /// A block instance: its definition and placement.
    pub instance: Option<Instance>,
}
/// [`Document::without_face_colors`].
#[derive(Clone, Debug, PartialEq)]
pub enum FaceColors {
    None,
    /// `object` without them; `faces` were coloured.
    Removed {
        faces: u32,
        object: Box<Object>,
    },
    /// A mesh whose vertex colours blend across its faces: not face colours.
    Blended,
}
/// [`Document::surface_snapshot`]: the exact source surface and its domains.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceSnapshot {
    pub domain_u: [f64; 2],
    pub domain_v: [f64; 2],
    /// The source surface's openNURBS archive (as `ON_Surface` subclass, not NURBS form).
    pub archive: Vec<u8>,
}

/// A block instance's definition and row-major 4x4 placement.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    pub definition: Id,
    pub xform: [f64; 16],
}

/// A group (membership lives on each object's attributes).
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: Id,
    pub name: String,
}

/// A render material of the file (read-only).
#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub id: Id,
    pub name: String,
    pub diffuse: Color,
    /// openNURBS `ON_Material::Transparency`: 0 opaque .. 1 fully clear.
    pub transparency: f64,
    /// The bitmap texture's file name (`ON_Texture` bitmap_texture; empty: none). A
    /// Picture's material names its image this way, the image itself being embedded.
    pub texture: String,
}

/// A file embedded in the document (openNURBS `ON_EmbeddedFile`), by its file name.
#[derive(Clone, Debug, PartialEq)]
pub struct EmbeddedFile {
    pub name: String,
    pub bytes: Arc<[u8]>,
}

/// What the opened file uses in ways the document's own tables do not show (a centre
/// mark's style, a section style's hatch pattern, a bump map's image ...): Purge keeps
/// these. Read once at open, so they stay kept until the file is opened again.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Held {
    pub dim_styles: std::collections::HashSet<Id>,
    pub hatch_patterns: std::collections::HashSet<Id>,
    /// Embedded files, by name.
    pub embedded: std::collections::HashSet<String>,
}

/// What `Transaction::purge` deleted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PurgeReport {
    pub blocks: Vec<Id>,
    pub layers: Vec<Id>,
    pub materials: Vec<Id>,
    pub linetypes: Vec<Id>,
    pub groups: Vec<Id>,
}

/// Which tables a purge clears (the reference help's per-table Purge options).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PurgeTables {
    pub blocks: bool,
    pub layers: bool,
    pub materials: bool,
    pub linetypes: bool,
    pub groups: bool,
}

impl Default for PurgeTables {
    /// Every table the document keeps.
    fn default() -> Self {
        Self {
            blocks: true,
            layers: true,
            materials: true,
            linetypes: true,
            groups: true,
        }
    }
}

/// A linetype: its pattern as (length, line or space) segments.
#[derive(Clone, Debug, PartialEq)]
pub struct Linetype {
    pub id: Id,
    pub name: String,
    pub segments: Vec<(f64, bool)>,
    /// openNURBS `ON_Linetype::AlwaysModelDistances`: the lengths are model units; when
    /// false (the default, and every file written before it existed) they are millimetres.
    pub model_distances: bool,
}

impl Linetype {
    /// The unit system its pattern lengths are in (ON::LengthUnitSystem): millimetres, or
    /// the model's `model_units` when [`Self::model_distances`].
    pub fn pattern_units(&self, model_units: u32) -> u32 {
        if self.model_distances {
            model_units
        } else {
            UNITS_MILLIMETERS
        }
    }
}

/// A dimension style (the settings host_document edits; every other setting is kept).
#[derive(Clone, Debug, PartialEq)]
pub struct DimStyle {
    pub id: Id,
    pub name: String,
    pub text_height: f64,
    pub arrow_size: f64,
    /// All settings of a style taken from another file (`import_dim_styles`), as the
    /// archive a save writes; the two sizes above win over it. None: the opened file's own.
    pub(crate) archive: Option<Arc<[u8]>>,
}

/// A hatch pattern of the file (read-only, but Purge removes unused ones).
#[derive(Clone, Debug, PartialEq)]
pub struct HatchPattern {
    pub id: Id,
    pub name: String,
    /// Solid fill; otherwise a lines pattern of `line_count` lines.
    pub solid: bool,
    pub line_count: u32,
    /// The pattern's line families, as the file defines them.
    pub lines: Vec<HatchLine>,
}

/// One line family of a hatch pattern (openNURBS ON_HatchLine): its angle (radians), a
/// point it passes through and the offset to the next parallel line, both in pattern
/// space, and its dashes (positive: drawn, negative: a gap; none: continuous).
#[derive(Clone, Debug, PartialEq)]
pub struct HatchLine {
    pub angle: f64,
    pub base: [f64; 2],
    pub offset: [f64; 2],
    pub dashes: Vec<f64>,
}

/// A named construction plane (the z axis is x cross y).
#[derive(Clone, Debug, PartialEq)]
pub struct NamedCPlane {
    pub name: String,
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub grid_spacing: f64,
    pub snap_spacing: f64,
    pub grid_line_count: i32,
    pub thick_line_frequency: i32,
    pub depth_buffered: bool,
}

/// A named view: its camera and frustum. One read from the file keeps every other view
/// setting (display mode, page settings ...) on save; a new one starts from openNURBS'
/// defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedView {
    pub id: Id,
    pub name: String,
    pub parallel: bool,
    pub location: [f64; 3],
    pub direction: [f64; 3],
    pub up: [f64; 3],
    /// left, right, bottom, top, near, far.
    pub frustum: [f64; 6],
    pub target: [f64; 3],
    /// The display mode the view was saved with (read-only; Id::NIL for a new view).
    pub display_mode: Id,
    /// The opened file's view this one was read as (index in its table).
    pub(crate) source: Option<usize>,
}

impl NamedView {
    /// A new named view (a fresh id).
    pub fn new(
        name: &str,
        parallel: bool,
        location: [f64; 3],
        direction: [f64; 3],
        up: [f64; 3],
        frustum: [f64; 6],
        target: [f64; 3],
    ) -> Self {
        NamedView {
            id: Id::new_random(),
            name: name.to_owned(),
            parallel,
            location,
            direction,
            up,
            frustum,
            target,
            display_mode: Id::NIL,
            source: None,
        }
    }
}

/// The document-wide tables a transaction records as one before/after pair.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tables {
    pub units: u32,
    pub tolerance: f64,
    pub angle_tolerance_radians: f64,
    pub relative_tolerance: f64,
    pub document_text: Vec<(String, String)>,
    pub cplanes: Vec<NamedCPlane>,
    pub layouts: Vec<layouts::LayoutPage>,
    pub views: Vec<NamedView>,
    pub materials: Vec<Material>,
    pub layer_materials: HashMap<Id, Id>,
    pub linetypes: Vec<Linetype>,
    pub layer_linetypes: HashMap<Id, Id>,
    pub dim_styles: Vec<DimStyle>,
    pub current_dim_style: Id,
    pub hatch_patterns: Vec<HatchPattern>,
    pub blocks: Vec<BlockDefinition>,
    pub current_layer: Id,
    pub embedded: Vec<EmbeddedFile>,
}

/// What the opened file's settings held (compared at save).
pub(crate) struct SettingsBase {
    pub document_text: Vec<(String, String)>,
    pub cplanes: Vec<NamedCPlane>,
    pub layouts: Vec<layouts::LayoutPage>,
    pub views: Vec<NamedView>,
    pub layer_materials: HashMap<Id, Id>,
    pub layer_linetypes: HashMap<Id, Id>,
    pub dim_styles: Vec<DimStyle>,
    /// By id, with the name.
    pub hatch_patterns: Vec<(Id, String)>,
    pub current_dim_style: Id,
    pub current_layer: Id,
}

/// A block definition of the file: its member objects (mode MODE_BLOCK_MEMBER).
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDefinition {
    pub id: Id,
    pub name: String,
    pub members: Vec<Id>,
}

impl Geometry {
    pub fn user_string(&self, key: &str) -> Option<&str> {
        self.user_strings
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
    pub fn recipe(&self) -> Option<&str> {
        self.user_string(RECIPE_KEY)
    }
}

/// A kind of part of an exact shape ([`Document::sub_objects`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubObjectKind {
    Face = 1,
    Edge = 2,
    Vertex = 3,
}

/// Whether two exact BinTools shapes have the same numbered topology and geometry, however
/// each is encoded: part indices of one are then valid on the other.
pub fn same_parts(a: &[u8], b: &[u8]) -> Result<bool> {
    Ok(a == b || occt::shape_identity(a)? == occt::shape_identity(b)?)
}

/// An exact OCCT master as the app stores it in `.narwhal` (`masters/<uuid>.brep`).
#[derive(Clone, Debug, PartialEq)]
pub struct Master {
    /// OCCT BinTools bytes, carried byte for byte (never decoded here).
    pub bintools: Arc<[u8]>,
    pub sha256: [u8; 32],
    /// The manifest's shape summary (wrapper_type, shape_enum, airtight, face_types,
    /// bounds, volume) measured by OCCT when the master was saved; object_id/member/sha256
    /// are rewritten on save.
    pub summary: Arc<serde_json::Map<String, serde_json::Value>>,
}

impl Master {
    /// A master from its exact bytes and the OCCT-measured manifest summary.
    pub fn new(bintools: Arc<[u8]>, summary: serde_json::Map<String, serde_json::Value>) -> Self {
        let sha256 = narwhal::sha256(&bintools);
        Master {
            bintools,
            sha256,
            summary: Arc::new(summary),
        }
    }
    /// A master from its exact bytes, summarized by OCCT (geometry_core) exactly as the app
    /// records it in a `.narwhal` manifest.
    pub fn measure(bintools: Arc<[u8]>) -> Result<Self> {
        let summary = occt::summary(&bintools)?;
        Ok(Master::new(bintools, summary))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub id: Id,
    pub attributes: Attributes,
    pub geometry: Geometry,
    pub master: Option<Master>,
}

/// An exact master's document object made off the UI thread
/// ([`Document::prepare_master_object`]); [`Document::place_prepared`] puts it on a layer.
#[derive(Clone, Debug)]
pub struct PreparedObject(Object);

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub id: Id,
    pub name: String,
    pub parent: Id,
    pub color: Color,
    pub visible: bool,
    pub locked: bool,
    /// ON_Layer::m_plot_color: the print colour, `None` (ON_Color::UnsetColor) prints in
    /// the layer colour (ON_Layer::PlotColor) -- the app's new-layer default.
    pub plot_color: Option<Color>,
    /// ON_Layer::m_plot_weight_mm: the print width in mm, 0 the default width, -1 not
    /// printed (0 for a new layer, as the app's).
    pub plot_weight: f64,
}

impl Layer {
    /// ON_Layer::PlotColor: the stored print colour, else the layer colour.
    pub fn print_color(&self) -> Color {
        self.plot_color.unwrap_or(self.color)
    }
}

/// The document. Mutate only through a [`Transaction`].
#[derive(Debug, Clone)]
struct Preview {
    image: Rgba,
    tile: bool,
}

pub struct Document {
    native: Arc<ffi::Model>,
    path: Option<PathBuf>,
    units: u32,
    tolerance: f64,
    angle_tolerance_radians: f64,
    relative_tolerance: f64,
    layers: Vec<Layer>,
    order: Vec<Id>,
    objects: HashMap<Id, Object>,
    /// What the opened file holds: compared at save to decide what is unchanged.
    base_objects: HashMap<Id, Attributes>,
    base_layers: HashMap<Id, Layer>,
    groups: Vec<Group>,
    base_groups: HashMap<Id, Group>,
    materials: Vec<Material>,
    pub(crate) embedded: Vec<EmbeddedFile>,
    pub(crate) base_materials: HashMap<Id, Material>,
    pub(crate) layer_materials: HashMap<Id, Id>,
    pub(crate) linetypes: Vec<Linetype>,
    pub(crate) base_linetypes: HashMap<Id, Linetype>,
    pub(crate) layer_linetypes: HashMap<Id, Id>,
    /// The model space linetype scale (ON_3dmSettings::m_linetype_display_scale), as read.
    linetype_scale: f64,
    pub(crate) dim_styles: Vec<DimStyle>,
    pub(crate) current_dim_style: Id,
    pub(crate) hatch_patterns: Vec<HatchPattern>,
    pub(crate) held: Held,
    pub(crate) base_blocks: std::collections::HashSet<Id>,
    pub(crate) blocks: Vec<BlockDefinition>,
    pub(crate) document_text: Vec<(String, String)>,
    pub(crate) cplanes: Vec<NamedCPlane>,
    pub(crate) layouts: Vec<layouts::LayoutPage>,
    pub(crate) views: Vec<NamedView>,
    /// Standard .3dm viewport table, separate from named views and Undo.
    viewport_views: Vec<NamedView>,
    pub(crate) base: SettingsBase,
    /// The opened file's current layer (Id::NIL when it names none); it cannot be deleted.
    current_layer: Id,
    /// The host-rendered file preview written into every save, and why the last one failed.
    preview: Option<Preview>,
    preview_error: Option<String>,
    selection: BTreeSet<Id>,
    history: history::History,
    revision: u64,
    changed: BTreeSet<Id>,
    modified: bool,
    /// The edit state ([`Document::edit_state`]) last saved or opened; None: never (a
    /// recovered document).
    pub(crate) saved_state: Option<u64>,
    contract: Option<NarwhalContract>,
    /// sha256 hex -> exact master bytes, for `native_master_ref` recipes (never pruned:
    /// Undo may bring back a recipe naming any of them, as kernel._REF_BYTES).
    pub(crate) ref_bytes: HashMap<String, Arc<[u8]>>,
    /// Names given at open (`assign_app_names`): id -> (the file's name, the app's).
    pub(crate) app_names: HashMap<Id, (String, String)>,
    /// Masters adopted at open from a file object's own faces (`adopt_exact_masters`):
    /// id -> the master's sha256. While the object still has that master, a .3dm save
    /// writes the file's object as it was (today: a reopened file adopts it again).
    pub(crate) adopted: HashMap<Id, [u8; 32]>,
}

/// A mesh archive with its normals computed from its faces.
fn rebuilt_normals(mesh: Vec<u8>) -> Result<Arc<[u8]>> {
    let b = ffi::mesh_rebuild_normals(&mesh)?;
    Ok(match b.split_first() {
        Some((1, rest)) => rest.into(),
        _ => mesh.into(),
    })
}

impl Document {
    /// A new empty document with the default layer (openNURBS `AddDefaultLayer`).
    pub fn new() -> Result<Self> {
        let native = ffi::Model::new()?;
        let mut doc = Self::from_native(native, None)?;
        // MEASURED today's app (model.py, units.htm): a new document is millimetres with
        // absolute tolerance 0.01; a bare openNURBS model says 0.001.
        doc.units = UNITS_MILLIMETERS;
        doc.tolerance = 0.01;
        doc.base_layers.clear(); // nothing is on disk yet: every layer is new at save
        doc.base_groups.clear();
        doc.base_materials.clear();
        doc.base_linetypes.clear();
        Ok(doc)
    }

    /// Open a `.3dm` through openNURBS.
    pub fn open_3dm(path: &Path) -> Result<Self> {
        let native = ffi::Model::open(path)?;
        let mut doc = Self::from_native(native, Some(path.to_path_buf()))?;
        doc.adopt_unit_fields(path);
        Ok(doc)
    }

    /// Load step of `.3dm` Open (the app's `bridge.rehydrate_document`): every object that
    /// names an exact master (`Narwhal3D:KernelShape`) but has none gets it rebuilt from its
    /// stored recipe by `replay` (recipe JSON -> exact BinTools) and measured by OCCT. Call
    /// once, right after opening and before any edit: it is part of the load, so it records
    /// no Undo step and leaves the document unmodified. An object with no recipe, an
    /// unresolvable `native_master_ref`, or a recipe that does not replay keeps its brep
    /// and is reported by name (one line each); nothing is approximated.
    pub fn restore_masters(
        &mut self,
        mut replay: impl FnMut(&str) -> std::result::Result<Vec<u8>, String>,
    ) -> Vec<String> {
        let mut lost = Vec::new();
        for id in self.order.clone() {
            let object = &self.objects[&id];
            if object.master.is_some() || object.geometry.user_string(MASTER_KEY).is_none() {
                continue;
            }
            let name = if object.attributes.name.is_empty() {
                format!("object {id:?}")
            } else {
                format!("{} ({id:?})", object.attributes.name)
            };
            // A master snapshot (a .3dm's embedded `native_master`, kernel.compact_loaded_
            // recipe): its bytes ARE the master, taken as stored (never re-serialized), and
            // the recipe is kept as the verified ref to them.
            if let Some(data) = object.geometry.recipe().and_then(recipe::snapshot_bytes) {
                match self.adopt_snapshot(id, data) {
                    Ok(()) => continue,
                    Err(why) => {
                        lost.push(format!(
                            "{name} keeps its brep without an exact master: {why}"
                        ));
                        continue;
                    }
                }
            }
            let built = match object.geometry.recipe() {
                None => Err("it has no recipe".to_string()),
                Some(raw) => match recipe::ref_sha(raw) {
                    Some(sha) => self.ref_bytes.get(&sha).map(|b| b.to_vec()).ok_or_else(|| {
                        format!(
                            "its native_master_ref {} is not in this file",
                            &sha[..sha.len().min(16)]
                        )
                    }),
                    None => replay(raw),
                },
            };
            match built.and_then(|bytes| {
                Master::measure(bytes.into()).map_err(|e| e.message().to_string())
            }) {
                Ok(master) => {
                    self.ref_bytes
                        .insert(narwhal::hex(&master.sha256), master.bintools.clone());
                    self.objects.get_mut(&id).expect("listed").master = Some(master);
                }
                Err(why) => lost.push(format!(
                    "{name} keeps its brep without an exact master: {why}"
                )),
            }
        }
        lost
    }

    fn adopt_snapshot(&mut self, id: Id, data: Vec<u8>) -> std::result::Result<(), String> {
        let master = Master::measure(data.into()).map_err(|e| e.message().to_string())?;
        let sha = narwhal::hex(&master.sha256);
        let raw = self.objects[&id]
            .geometry
            .recipe()
            .unwrap_or_default()
            .to_string();
        let compact = recipe::compact(&raw, &sha).map_err(|e| e.message().to_string())?;
        let archive = self
            .geometry_archive(id)
            .map_err(|e| e.message().to_string())?;
        let bytes = ffi::set_user_string(&archive, RECIPE_KEY, Some(&compact))
            .map_err(|e| e.message().to_string())?;
        let geometry = geometry_from(bytes.into()).map_err(|e| e.message().to_string())?;
        self.ref_bytes.insert(sha, master.bintools.clone());
        let object = self.objects.get_mut(&id).expect("listed");
        object.geometry = geometry;
        object.master = Some(master);
        Ok(())
    }

    fn from_native(native: ffi::Model, path: Option<PathBuf>) -> Result<Self> {
        let export = codec::parse_export(&native.export()?)?;
        let mut doc = Document {
            native: Arc::new(native),
            path,
            units: export.units,
            tolerance: export.tolerance,
            angle_tolerance_radians: export.angle_tolerance_radians,
            relative_tolerance: export.relative_tolerance,
            layers: export.layers.clone(),
            order: Vec::new(),
            objects: HashMap::new(),
            base_objects: HashMap::new(),
            base_layers: export.layers.iter().map(|l| (l.id, l.clone())).collect(),
            current_layer: export.current_layer,
            groups: export.groups.clone(),
            base_groups: export.groups.iter().map(|g| (g.id, g.clone())).collect(),
            materials: export.materials.clone(),
            embedded: export.embedded.clone(),
            base_materials: export.materials.iter().map(|m| (m.id, m.clone())).collect(),
            document_text: export.document_text.clone(),
            cplanes: export.cplanes.clone(),
            layouts: export.layouts.clone(),
            views: export.views.clone(),
            viewport_views: export.viewport_views,
            base: SettingsBase {
                document_text: export.document_text,
                cplanes: export.cplanes,
                layouts: export.layouts,
                views: export.views,
                layer_materials: export.layer_materials.clone(),
                layer_linetypes: export.layer_linetypes.clone(),
                dim_styles: export.dim_styles.clone(),
                hatch_patterns: export
                    .hatch_patterns
                    .iter()
                    .map(|p| (p.id, p.name.clone()))
                    .collect(),
                current_dim_style: export.current_dim_style,
                current_layer: export.current_layer,
            },
            linetypes: export.linetypes.clone(),
            base_linetypes: export.linetypes.iter().map(|l| (l.id, l.clone())).collect(),
            layer_linetypes: export.layer_linetypes.clone(),
            linetype_scale: export.linetype_scale,
            dim_styles: export.dim_styles.clone(),
            current_dim_style: export.current_dim_style,
            hatch_patterns: export.hatch_patterns.clone(),
            held: export.held,
            base_blocks: export.blocks.iter().map(|b| b.id).collect(),
            layer_materials: export.layer_materials.clone(),
            blocks: export.blocks.clone(),
            preview: None,
            preview_error: None,
            selection: BTreeSet::new(),
            history: history::History::new(1000),
            revision: 0,
            changed: BTreeSet::new(),
            modified: false,
            saved_state: Some(0),
            contract: None,
            ref_bytes: HashMap::new(),
            app_names: HashMap::new(),
            adopted: HashMap::new(),
        };
        for object in export.objects {
            if doc.objects.contains_key(&object.id) {
                return Err(Error::new(format!("duplicate object id {:?}", object.id)));
            }
            doc.base_objects
                .insert(object.id, object.attributes.clone());
            doc.order.push(object.id);
            doc.objects.insert(object.id, object);
        }
        // The hatch scaling lives in openNURBS' annotation settings. A save older than that
        // kept it as reserved document text (HATCH_SCALING_KEY): that text, when present, is
        // the setting (the old save wrote the annotation default beside it), and the next save
        // moves it into the annotation settings. Otherwise the annotation settings are read
        // into the same in-memory entry Undo and HatchScale already use.
        if doc.reserved_text(HATCH_SCALING_KEY).is_none() {
            let (on, scale) = export.hatch_scaling;
            if scale.is_finite() && scale > 0.0 && !(on && scale == 1.0) {
                let on = if on { "Enabled" } else { "Disabled" };
                doc.document_text
                    .push((HATCH_SCALING_KEY.to_owned(), format!("{on},{scale}")));
            }
        }
        Ok(doc)
    }

    /// Save `.3dm` (openNURBS version 8). Unchanged objects are written exactly as read.
    pub fn save_3dm(&mut self, path: &Path) -> Result<()> {
        let (overrides, _) = self.save_overrides(false)?;
        self.write_3dm(path, &overrides)?;
        self.path = Some(path.to_path_buf());
        self.mark_saved(self.edit_state());
        Ok(())
    }

    /// Write a `.3dm` interchange copy of the whole document to `path`: the document's
    /// own file, path and saved state are unchanged (the app's `write_document` `.3dm`
    /// route: "the model's own file is unchanged").
    pub fn save_3dm_copy(&mut self, path: &Path) -> Result<()> {
        let (overrides, _) = self.save_overrides(false)?;
        self.write_3dm(path, &overrides)
    }

    /// The file preview (thumbnail) written into every later save, from the host's straight
    /// (non-premultiplied) RGBA pixels, rows top to bottom. `tile` composites it over the
    /// Recent-tile background as the app's tile previews are. It is scaled to the openNURBS
    /// preview size by narwhal-document-core, exactly as the app does.
    pub fn set_preview(
        &mut self,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        tile: bool,
    ) -> Result<()> {
        if width == 0 || height == 0 {
            return Err(Error::new("a preview image needs a non-zero size"));
        }
        if width > MAX_PREVIEW_SIDE || height > MAX_PREVIEW_SIDE {
            return Err(Error::new(format!(
                "refused: a preview image is at most {MAX_PREVIEW_SIDE} pixels a side"
            )));
        }
        let image = Rgba::new(width, height, pixels).map_err(Error::new)?;
        self.preview = Some(Preview { image, tile });
        Ok(())
    }

    /// The preview stored in the opened file (straight RGBA rows, top to bottom), None when
    /// it has none or the document was never opened from a file.
    pub fn opened_preview(&self) -> Result<Option<(u32, u32, Vec<u8>)>> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        Ok(preview::read_preview(path)
            .map_err(Error::new)?
            .map(|i| (i.width, i.height, i.pixels)))
    }

    pub fn clear_preview(&mut self) {
        self.preview = None;
    }

    /// Why the last save carried no preview, when one was set. A preview never fails a save.
    pub fn preview_error(&self) -> Option<&str> {
        self.preview_error.as_deref()
    }

    /// The preview image as it is embedded (composited over the tile background when asked).
    pub(crate) fn preview_image(&self) -> Option<Rgba> {
        self.preview.as_ref().map(|p| {
            if p.tile {
                preview::over_tile_background(&p.image)
            } else {
                p.image.clone()
            }
        })
    }
    pub(crate) fn embed_preview(&mut self, document_3dm: &Path) {
        self.preview_error = None;
        let Some(p) = &self.preview else { return };
        let image = if p.tile {
            preview::over_tile_background(&p.image)
        } else {
            p.image.clone()
        };
        if let Err(e) = preview::embed_preview(document_3dm, &image) {
            self.preview_error = Some(format!("preview image omitted: {e}"));
        }
    }

    /// `overrides`: geometry payloads to write instead of the document's (save-only edits).
    /// The file is complete, with its units and preview, before it takes the place of the
    /// one at `path`; when anything fails, that one stays as it is.
    pub(crate) fn write_3dm(
        &mut self,
        path: &Path,
        overrides: &HashMap<Id, Arc<[u8]>>,
    ) -> Result<()> {
        let plan = codec::save_plan(self, overrides);
        io::replacing(path, |file| {
            self.native.save(&plan, path, file)?;
            self.write_unit_fields(file)?;
            self.embed_preview(file);
            Ok(())
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
    /// openNURBS ON::LengthUnitSystem value and absolute tolerance.
    pub fn units(&self) -> (u32, f64) {
        (self.units, self.tolerance)
    }
    /// Angle tolerance in degrees (stored in openNURBS radians to avoid round-trip drift).
    pub fn angle_tolerance_degrees(&self) -> f64 {
        self.angle_tolerance_radians.to_degrees()
    }
    /// Relative tolerance ratio.
    pub fn relative_tolerance(&self) -> f64 {
        self.relative_tolerance
    }
    /// Document user text (key order kept).
    /// The document's user text, without the app's reserved entries (keys starting
    /// [`RESERVED_TEXT_PREFIX`]: layer states, named selections).
    pub fn document_user_text(&self) -> Vec<(String, String)> {
        self.document_text
            .iter()
            .filter(|(k, _)| !k.starts_with(RESERVED_TEXT_PREFIX))
            .cloned()
            .collect()
    }
    pub fn named_cplanes(&self) -> &[NamedCPlane] {
        &self.cplanes
    }
    /// The standard .3dm viewport table (not the named-view table).
    pub fn viewport_views(&self) -> &[NamedView] {
        &self.viewport_views
    }

    /// View state is not an edit and does not create another Undo history.
    pub fn set_viewport_views(&mut self, views: Vec<NamedView>) {
        self.viewport_views = views;
    }

    pub fn named_views(&self) -> &[NamedView] {
        &self.views
    }
    /// The factor converting lengths from unit system `from` to `to` (openNURBS
    /// ON::UnitScale); refused for "none", custom or unknown units.
    pub fn unit_scale(from: u32, to: u32) -> Result<f64> {
        match ffi::unit_scale(from, to) {
            f if f > 0.0 && f.is_finite() => Ok(f),
            _ => Err(Error::new(format!(
                "refused: no length conversion between unit systems {from} and {to}"
            ))),
        }
    }
    pub(crate) fn tables(&self) -> Tables {
        Tables {
            units: self.units,
            tolerance: self.tolerance,
            angle_tolerance_radians: self.angle_tolerance_radians,
            relative_tolerance: self.relative_tolerance,
            document_text: self.document_text.clone(),
            cplanes: self.cplanes.clone(),
            layouts: self.layouts.clone(),
            views: self.views.clone(),
            materials: self.materials.clone(),
            layer_materials: self.layer_materials.clone(),
            linetypes: self.linetypes.clone(),
            layer_linetypes: self.layer_linetypes.clone(),
            dim_styles: self.dim_styles.clone(),
            current_dim_style: self.current_dim_style,
            hatch_patterns: self.hatch_patterns.clone(),
            blocks: self.blocks.clone(),
            current_layer: self.current_layer,
            embedded: self.embedded.clone(),
        }
    }
    pub(crate) fn set_tables(&mut self, t: &Tables) {
        self.units = t.units;
        self.tolerance = t.tolerance;
        self.angle_tolerance_radians = t.angle_tolerance_radians;
        self.relative_tolerance = t.relative_tolerance;
        let toggles = self.display_toggles_text();
        self.document_text = t.document_text.clone();
        self.keep_display_toggles(toggles);
        self.cplanes = t.cplanes.clone();
        self.layouts = t.layouts.clone();
        self.views = t.views.clone();
        self.materials = t.materials.clone();
        self.layer_materials = t.layer_materials.clone();
        self.linetypes = t.linetypes.clone();
        self.layer_linetypes = t.layer_linetypes.clone();
        self.set_dim_styles(&t.dim_styles);
        self.current_dim_style = t.current_dim_style;
        self.hatch_patterns = t.hatch_patterns.clone();
        self.blocks = t.blocks.clone();
        self.current_layer = t.current_layer;
        self.embedded = t.embedded.clone();
    }
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }
    /// A layer's full path name, parents first, joined by "::" as the reference application names sublayers.
    pub fn layer_full_path(&self, id: Id) -> Option<String> {
        let mut names = Vec::new();
        let mut at = id;
        while at != Id::NIL {
            let l = self.layer(at)?;
            if names.len() > self.layers.len() {
                return None; // a cycle (never made by a transaction)
            }
            names.push(l.name.as_str());
            at = l.parent;
        }
        names.reverse();
        Some(names.join("::"))
    }
    /// The layer a full path names ("Parent::Child").
    pub fn layer_by_path(&self, path: &str) -> Option<Id> {
        self.layers
            .iter()
            .map(|l| l.id)
            .find(|id| self.layer_full_path(*id).as_deref() == Some(path))
    }
    pub fn layer(&self, id: Id) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }
    /// A layer's index in the layer table (what openNURBS layer lists hold). DERIVED: the
    /// document keeps the table's order, so the position is the index.
    pub fn layer_index(&self, id: Id) -> Option<i32> {
        self.layers
            .iter()
            .position(|l| l.id == id)
            .map(|k| k as i32)
    }
    /// Whether clipping plane `c` clips object `id` (its Objects Clipped lists).
    pub fn clip_applies(&self, c: &display::ClippingPlane, id: Id) -> bool {
        let layer = self
            .object(id)
            .and_then(|o| self.layer_index(o.attributes.layer))
            .unwrap_or(-1);
        c.participation.clips(id, layer)
    }
    /// The opened file's current layer (Id::NIL when it names none).
    pub fn current_layer(&self) -> Id {
        self.current_layer
    }
    /// Object ids in document order.
    pub fn object_ids(&self) -> &[Id] {
        &self.order
    }
    pub fn object(&self, id: Id) -> Option<&Object> {
        self.objects.get(&id)
    }
    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.order.iter().map(|id| &self.objects[id])
    }
    /// Incremented by every applied change (commit, cancel, undo, redo).
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Ids (objects and layers) changed since the last call: what the display re-reads.
    pub fn take_changed(&mut self) -> Vec<Id> {
        std::mem::take(&mut self.changed).into_iter().collect()
    }
    /// A document hydrated from a staged copy (#1310) belongs to the file the user asked
    /// to open: Save, autosave and recent files use `path`, never the stage file. Called
    /// once, right after the load, so it is not an edit (no Undo, still unmodified).
    pub fn rehome_loaded(&mut self, path: &Path) {
        self.path = Some(path.to_path_buf());
    }
    /// A document hydrated from an interchange file opens Untitled (today's app: Open of a
    /// `.3dm` is a new model; the first Save asks for a project name). Not an edit.
    pub fn rehome_untitled(&mut self) {
        self.path = None;
    }
    /// Changed since open/save?
    pub(crate) fn set_recovered(&mut self, original: Option<PathBuf>) {
        self.path = original;
        self.modified = true;
        self.saved_state = None;
    }
    /// Changed since open/save? Undo or Redo back to the saved state counts as unchanged.
    pub fn is_modified(&self) -> bool {
        self.modified
    }
    /// The current edit state: equal to an earlier value exactly when Undo/Redo has
    /// returned the document to that point (a cancelled transaction leaves it unchanged).
    pub fn edit_state(&self) -> u64 {
        self.history.state()
    }
    /// Records that the document as it was at `state` is on disk (a save that captured
    /// it earlier, e.g. on another thread). Unmodified only if nothing changed since.
    pub fn mark_saved(&mut self, state: u64) {
        self.saved_state = Some(state);
        self.modified = state != self.edit_state();
    }
    pub fn narwhal_contract(&self) -> Option<&NarwhalContract> {
        self.contract.as_ref()
    }

    /// The exact openNURBS archive of an object's geometry (materialized from the opened
    /// file when the payload is [`Payload::Source`]).
    pub fn geometry_archive(&self, id: Id) -> Result<Arc<[u8]>> {
        let object = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        match &object.geometry.payload {
            Payload::Archive(bytes) => Ok(bytes.clone()),
            Payload::Source => Ok(self.native.object_archive(&id.0, false)?.into()),
        }
    }
    /// The single untrimmed surface an object is (MEASURED ai_modeling.py
    /// `_single_untrimmed_surface_snapshot`): its exact source surface archive (a one-face
    /// untrimmed brep's underlying surface, or the surface / extrusion itself) and its
    /// `[u0, u1]`, `[v0, v1]` domains. Refused by name: `invalid_geometry`,
    /// `requires_single_untrimmed_surface`, or `surface_display_transposed` when the face
    /// does not evaluate as its surface.
    pub fn surface_snapshot(&self, id: Id) -> Result<SurfaceSnapshot> {
        let out = ffi::surface_snapshot(&self.geometry_archive(id)?)?;
        let code = match out.first() {
            Some(0) => None,
            Some(1) => Some("invalid_geometry"),
            Some(3) => Some("surface_display_transposed"),
            _ => Some("requires_single_untrimmed_surface"),
        };
        if let Some(code) = code {
            return Err(Error::new(code));
        }
        let f = |i: usize| f64::from_le_bytes(out[1 + 8 * i..9 + 8 * i].try_into().unwrap());
        let len = u32::from_le_bytes(out[33..37].try_into().unwrap()) as usize;
        Ok(SurfaceSnapshot {
            domain_u: [f(0), f(1)],
            domain_v: [f(2), f(3)],
            archive: out[37..37 + len].to_vec(),
        })
    }
    fn attributes_archive(&self, id: Id) -> Result<Arc<[u8]>> {
        let object = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        match &object.attributes.base {
            Payload::Archive(bytes) => Ok(bytes.clone()),
            Payload::Source => Ok(self.native.object_archive(&id.0, true)?.into()),
        }
    }

    /// A new object (fresh id) on `layer` from an exact geometry archive.
    /// A new object for an exact OCCT `master` (e.g. a boolean result), with the document
    /// object the app writes for it (bridge._proxy_from_occt):
    /// * first the EXACT openNURBS polysurface (onbrep.exact_brep: the master's
    ///   brep_writer description, built by brep_writer's own parser and validation, in
    ///   process), DocumentForm = exact;
    /// * only if that fails, the triangulated display proxy (DocumentForm = triangulated)
    ///   with the reason recorded, exactly as the app records onbrep.last_error();
    ///
    /// Then tagged as `register_master` tags: KernelShape = a fresh `m-<hex>` key,
    /// Representation = analytic-master, plus the recipe when given. Either way the
    /// master is the geometry (and is what .narwhal saves).
    pub fn object_from_master(
        &self,
        master: Master,
        layer: Id,
        recipe: Option<&str>,
    ) -> Result<Object> {
        Ok(self.object_from_master_reported(master, layer, recipe)?.0)
    }

    /// `object_from_master` plus why the exact form was declined (`None` = exact), the
    /// app's `bridge.last_document_form()`.
    pub fn object_from_master_reported(
        &self,
        master: Master,
        layer: Id,
        recipe: Option<&str>,
    ) -> Result<(Object, Option<String>)> {
        self.object_from_master_form(master, layer, recipe, true)
    }

    /// `exact == false` skips straight to the triangulated fallback (testing only).
    pub(crate) fn object_from_master_form(
        &self,
        master: Master,
        layer: Id,
        recipe: Option<&str>,
        exact: bool,
    ) -> Result<(Object, Option<String>)> {
        let made = Self::master_object_of(master, layer, recipe, exact)?;
        if self.layer(layer).is_none() {
            return Err(Error::new("no such layer"));
        }
        Ok(made)
    }

    /// [`Self::object_from_master`]'s work, which needs no document: a WORKER prepares a
    /// result object with it (MEASURED kk union: ~0.76 s of exact document form) and the
    /// UI thread only puts it on a layer ([`Self::place_prepared`]). The same object
    /// `object_from_master` makes, but for its fresh id and master key.
    pub fn prepare_master_object(master: Master, recipe: Option<&str>) -> Result<PreparedObject> {
        Ok(PreparedObject(
            Self::master_object_of(master, Id::NIL, recipe, true)?.0,
        ))
    }

    /// A [`Self::prepare_master_object`] object on `layer` of this document.
    pub fn place_prepared(&self, p: PreparedObject, layer: Id) -> Result<Object> {
        if self.layer(layer).is_none() {
            return Err(Error::new("no such layer"));
        }
        let mut object = p.0;
        object.attributes.layer = layer;
        Ok(object)
    }

    fn master_object_of(
        master: Master,
        layer: Id,
        recipe: Option<&str>,
        exact: bool,
    ) -> Result<(Object, Option<String>)> {
        let (mut bytes, reason) = document_form_of(&master.bintools, exact)?;
        let key = format!("m-{}", Id::new_random().to_uuid_string().replace('-', ""));
        bytes = ffi::set_user_string(&bytes, MASTER_KEY, Some(&key))?.into();
        bytes = ffi::set_user_string(&bytes, REPRESENTATION_KEY, Some(ANALYTIC_MASTER))?.into();
        if let Some(recipe) = recipe {
            bytes = ffi::set_user_string(&bytes, RECIPE_KEY, Some(recipe))?.into();
        }
        let mut object = Self::object_of(bytes, layer)?;
        object.master = Some(master);
        Ok((object, reason))
    }

    pub fn new_object(&self, geometry: Arc<[u8]>, layer: Id) -> Result<Object> {
        if self.layer(layer).is_none() {
            return Err(Error::new("no such layer"));
        }
        Self::object_of(geometry, layer)
    }

    fn object_of(geometry: Arc<[u8]>, layer: Id) -> Result<Object> {
        let info = codec::parse_geometry_info(&ffi::geometry_info(&geometry)?)?;
        Ok(Object {
            id: Id::new_random(),
            attributes: Attributes {
                layer,
                name: String::new(),
                mode: 0,
                visible: true,
                color_source: 0,
                color: [0, 0, 0, 255],
                user_strings: Vec::new(),
                groups: Vec::new(),
                material_source: SOURCE_LAYER,
                material: Id::NIL,
                linetype_source: SOURCE_LAYER,
                linetype: Id::NIL,
                print_color_source: SOURCE_LAYER,
                print_color: [0, 0, 0, 255],
                print_width_source: SOURCE_LAYER,
                print_width: 0.0,
                linetype_scale: 1.0,
                draw_order: 0,
                display_modes: Vec::new(),
                clip_label: 0,
                section_source: 0,
                section_style: None,
                base: Payload::Archive(ffi::default_attributes()?.into()),
            },
            geometry: Geometry {
                class: info.class,
                user_strings: info.user_strings,
                payload: Payload::Archive(geometry),
                instance: info.instance,
            },
            master: None,
        })
    }

    /// An exact copy with a fresh id (Copy, Paste). A master is copied byte for byte and
    /// re-keyed: a key resolves to one master only (narwhal3d/kernel: stale keys).
    /// `o` (e.g. a transformed copy of a document object) as a NEW object: a fresh id and
    /// the source object's attribute record as its base.
    pub(crate) fn duplicate_from(&self, o: &Object) -> Result<Object> {
        let mut copy = o.clone();
        copy.attributes.base = Payload::Archive(self.attributes_archive(o.id)?);
        copy.id = Id::new_random();
        Ok(copy)
    }

    // ---- groups, materials, blocks ---------------------------------------------------
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }
    pub fn group(&self, id: Id) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }
    /// Objects in a group, in document order.
    pub fn group_members(&self, id: Id) -> Vec<Id> {
        self.order
            .iter()
            .copied()
            .filter(|o| self.objects[o].attributes.groups.contains(&id))
            .collect()
    }
    pub fn materials(&self) -> &[Material] {
        &self.materials
    }
    /// A layer's render material (None for the default material).
    pub fn layer_material(&self, layer: Id) -> Option<&Material> {
        let id = self.layer_materials.get(&layer).copied().unwrap_or(Id::NIL);
        self.materials.iter().find(|m| m.id == id && id != Id::NIL)
    }
    pub fn linetypes(&self) -> &[Linetype] {
        &self.linetypes
    }
    /// A layer's linetype (None: continuous).
    pub fn layer_linetype(&self, layer: Id) -> Option<&Linetype> {
        let id = self.layer_linetypes.get(&layer).copied().unwrap_or(Id::NIL);
        self.linetypes.iter().find(|l| l.id == id && id != Id::NIL)
    }
    /// The linetype an object draws with by its source (layer, object, parent); None:
    /// continuous.
    pub fn object_linetype(&self, id: Id, parent: Option<Id>) -> Result<Option<&Linetype>> {
        let a = &self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?
            .attributes;
        let lt = match a.linetype_source {
            SOURCE_OBJECT => a.linetype,
            SOURCE_PARENT if parent.is_some() => {
                return self.object_linetype(parent.unwrap(), None)
            }
            _ => self
                .layer_linetypes
                .get(&a.layer)
                .copied()
                .unwrap_or(Id::NIL),
        };
        Ok(self.linetypes.iter().find(|l| l.id == lt && lt != Id::NIL))
    }
    /// The model space linetype scale (ON_3dmSettings::m_linetype_display_scale; 1 in a
    /// new document).
    pub fn linetype_scale(&self) -> f64 {
        self.linetype_scale
    }
    /// Model units per unit of `lt`'s pattern lengths ([`Linetype::pattern_units`] to the
    /// model's unit system; a custom unit through its stored scale). Refused for a model
    /// without units, or a custom unit with no stored scale.
    pub fn linetype_to_model(&self, lt: &Linetype) -> Result<f64> {
        let from = lt.pattern_units(self.units);
        if from == self.units {
            return Ok(1.0);
        }
        if self.units == CUSTOM_UNITS {
            let metres = self.custom_unit_scale()?.ok_or_else(|| {
                Error::new("refused: the custom unit has no stored scale to convert linetypes")
            })?;
            return Ok(Self::unit_scale(from, UNITS_METERS)? / metres);
        }
        Self::unit_scale(from, self.units)
    }
    pub fn dim_styles(&self) -> &[DimStyle] {
        &self.dim_styles
    }
    /// The current dimension style's id (may be openNURBS' built-in default, which is not
    /// in `dim_styles`).
    pub fn current_dim_style(&self) -> Id {
        self.current_dim_style
    }
    pub fn hatch_patterns(&self) -> &[HatchPattern] {
        &self.hatch_patterns
    }
    pub fn blocks(&self) -> &[BlockDefinition] {
        &self.blocks
    }
    pub fn block(&self, id: Id) -> Option<&BlockDefinition> {
        self.blocks.iter().find(|b| b.id == id)
    }

    /// The colour an object draws in, by its colour source (layer, object, material,
    /// parent). `parent`: the block instance it is drawn through, if any ("by parent"
    /// outside a block draws by layer, as the reference application does).
    pub fn object_color(&self, id: Id, parent: Option<Id>) -> Result<Color> {
        let o = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let a = &o.attributes;
        Ok(match a.color_source {
            SOURCE_OBJECT => a.color,
            COLOR_SOURCE_MATERIAL => match self.object_material(id, parent)? {
                Some(m) => m.diffuse,
                None => self
                    .layer(a.layer)
                    .map(|l| l.color)
                    .unwrap_or([0, 0, 0, 255]),
            },
            SOURCE_PARENT if parent.is_some() => self.object_color(parent.unwrap(), None)?,
            _ => {
                self.layer(a.layer)
                    .ok_or_else(|| Error::new("the object's layer is missing"))?
                    .color
            }
        })
    }

    /// The render material an object uses, by its material source (layer, object,
    /// parent); `None` for the default material.
    pub fn object_material(&self, id: Id, parent: Option<Id>) -> Result<Option<&Material>> {
        let o = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let a = &o.attributes;
        let material = match a.material_source {
            SOURCE_OBJECT => a.material,
            SOURCE_PARENT if parent.is_some() => {
                return self.object_material(parent.unwrap(), None)
            }
            _ => self
                .layer_materials
                .get(&a.layer)
                .copied()
                .unwrap_or(Id::NIL),
        };
        Ok(self
            .materials
            .iter()
            .find(|m| m.id == material && material != Id::NIL))
    }

    /// The transparency an object displays with: its render material's (by material
    /// source), 0 (opaque) without one.
    pub fn object_transparency(&self, id: Id, parent: Option<Id>) -> Result<f64> {
        Ok(self
            .object_material(id, parent)?
            .map_or(0.0, |m| m.transparency))
    }

    /// Every file embedded in the document, in table order.
    pub fn embedded_files(&self) -> &[EmbeddedFile] {
        &self.embedded
    }

    /// Every document user text entry in table order, the app's reserved entries
    /// included (rhino3dm `File3dm.Strings`, as today's 3DM Import reports them).
    pub fn document_text_entries(&self) -> &[(String, String)] {
        &self.document_text
    }

    /// The model base point (ModelBasePoint); the world origin when none was set or the
    /// stored text does not read as three finite numbers.
    pub fn model_base_point(&self) -> [f64; 3] {
        let parsed = self.reserved_text(MODEL_BASE_POINT_KEY).and_then(|t| {
            let v: Vec<f64> = t.split(',').filter_map(|s| s.trim().parse().ok()).collect();
            (v.len() == 3 && v.iter().all(|x| x.is_finite())).then(|| [v[0], v[1], v[2]])
        });
        parsed.unwrap_or([0.0; 3])
    }

    /// The document hatch scaling: (enabled, model space hatch scale). MEASURED default
    /// (openNURBS `m_bEnableHatchScaling = 1`, scale 1): enabled at 1 when none was set or the
    /// stored text does not read.
    pub fn hatch_scaling(&self) -> (bool, f64) {
        let parsed = self.reserved_text(HATCH_SCALING_KEY).and_then(|t| {
            let (on, s) = t.split_once(',')?;
            let s: f64 = s.trim().parse().ok()?;
            let on = match on.trim() {
                "Enabled" => true,
                "Disabled" => false,
                _ => return None,
            };
            (s.is_finite() && s > 0.0).then_some((on, s))
        });
        parsed.unwrap_or((true, 1.0))
    }

    /// The factor hatch patterns are drawn at in model viewports: the model space hatch
    /// scale when scaling is enabled, else 1.
    pub fn model_hatch_scale(&self) -> f64 {
        match self.hatch_scaling() {
            (true, s) => s,
            (false, _) => 1.0,
        }
    }

    pub(crate) fn reserved_text(&self, key: &str) -> Option<String> {
        self.document_text
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    /// Metres per custom unit when the document is in custom units (model.py
    /// `custom_unit_scale`): None when it is not, or has no stored scale; an error naming the
    /// corrupt metadata when the stored scale does not validate.
    pub fn custom_unit_scale(&self) -> Result<Option<f64>> {
        if self.units != CUSTOM_UNITS {
            return Ok(None);
        }
        let Some(raw) = self.reserved_text(CUSTOM_UNIT_SCALE_KEY) else {
            return Ok(None);
        };
        let checked = raw
            .trim()
            .parse::<f64>()
            .map_err(|_| Error::new(format!("could not convert string to float: {raw:?}")))
            .and_then(|m| custom_unit_mm(m).map(|_| m));
        checked.map(Some).map_err(|e| {
            Error::new(format!(
                "corrupt custom unit scale metadata in {CUSTOM_UNIT_SCALE_KEY} ({raw:?}): {}",
                e.message()
            ))
        })
    }

    /// The custom unit's display name, or None (no name, or a fixed unit).
    pub fn custom_unit_name(&self) -> Option<String> {
        let stored = self.reserved_text(CUSTOM_UNIT_NAME_KEY)?;
        let custom = self.units == CUSTOM_UNITS;
        narwhal_pure_core::units_layer_states::plan_custom_unit_name(
            custom,
            custom,
            None,
            Some(&stored),
        )
        .ok()
        .flatten()
        .map(str::to_owned)
    }

    /// The unit as measurements print it: the custom name, or the lowercase unit name.
    pub fn unit_display_name(&self) -> String {
        self.custom_unit_name()
            .unwrap_or_else(|| self.unit_system_name().to_lowercase())
    }

    /// Load step: adopt a custom unit from the `.3dm`'s own unit fields (model.py
    /// `_adopt_unit_fields`); part of Open, so no Undo step and no modification.
    fn adopt_unit_fields(&mut self, path: &Path) {
        if self.units != CUSTOM_UNITS {
            return;
        }
        let has = self.reserved_text(CUSTOM_UNIT_SCALE_KEY).is_some();
        if let Ok(Some(u)) = narwhal_document_core::units::read_custom_units(path, has) {
            let name = Some(u.name.as_str()).filter(|n| !n.is_empty());
            let scale = format!("{:?}", u.meters_per_unit);
            history_set_text(&mut self.document_text, CUSTOM_UNIT_SCALE_KEY, Some(&scale));
            history_set_text(&mut self.document_text, CUSTOM_UNIT_NAME_KEY, name);
        }
    }

    /// Save step: write a custom unit's scale and name into the unit fields of the `.3dm`
    /// just written (model.py `write_unit_fields`).
    fn write_unit_fields(&self, path: &Path) -> Result<()> {
        if let Some(m) = self.custom_unit_scale()? {
            let units = narwhal_document_core::units::CustomUnits {
                meters_per_unit: m,
                name: self.custom_unit_name().unwrap_or_default(),
            };
            narwhal_document_core::units::write_custom_units(path, &units).map_err(Error::new)?;
        }
        Ok(())
    }

    /// The model unit system as the rhino3dm UnitSystem name the app prints.
    pub fn unit_system_name(&self) -> &'static str {
        crate::io::unit_name(self.units)
    }

    /// A file embedded in the document, by name.
    pub fn embedded_file(&self, name: &str) -> Option<&EmbeddedFile> {
        self.embedded.iter().find(|e| e.name == name)
    }

    /// The image an object shows as a Picture: its material's bitmap texture name and
    /// the embedded bytes (None: no texture, or the image is not embedded).
    pub fn picture_image(&self, id: Id) -> Result<Option<(&str, &[u8])>> {
        let Some(m) = self.object_material(id, None)? else {
            return Ok(None);
        };
        if m.texture.is_empty() {
            return Ok(None);
        }
        Ok(self
            .embedded_file(&m.texture)
            .map(|e| (m.texture.as_str(), &*e.bytes)))
    }

    /// A new block instance of `definition` placed by row-major `xform` (the reference application's Insert);
    /// add it with `Transaction::add_object`.
    pub fn new_instance(&self, definition: Id, xform: &[f64; 16], layer: Id) -> Result<Object> {
        if self.block(definition).is_none() {
            return Err(Error::new("no such block definition"));
        }
        self.new_object(ffi::build_instance(&definition.0, xform)?.into(), layer)
    }

    /// What a block instance draws: every definition member's display geometry with the
    /// placement that carries it to the instance (nested instances flattened, depth
    /// limited), and the colour it draws in.
    pub fn instance_display(
        &self,
        id: Id,
    ) -> Result<Vec<([f64; 16], display::DisplayGeometry, Color)>> {
        self.instance_members(id)?
            .into_iter()
            .map(|(m, member, color)| Ok((m, self.display(member)?, color)))
            .collect()
    }

    /// A block instance's leaf members (nested instances flattened), each with the
    /// placement that carries it (row-major) and its resolved colour. Callers that need
    /// a member's exact OCCT master (snaps, sub-objects) use this, not the display.
    pub fn instance_members(&self, id: Id) -> Result<Vec<([f64; 16], Id, Color)>> {
        let mut out = Vec::new();
        let identity = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        self.instance_parts(id, &identity, id, 0, &mut out)?;
        Ok(out)
    }

    fn instance_parts(
        &self,
        id: Id,
        outer: &[f64; 16],
        top: Id,
        depth: usize,
        out: &mut Vec<([f64; 16], Id, Color)>,
    ) -> Result<()> {
        if depth > 32 {
            return Err(Error::new(
                "block instances nest deeper than 32 levels (a cycle?)",
            ));
        }
        let o = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let placement = o
            .geometry
            .instance
            .clone()
            .ok_or_else(|| Error::new("not a block instance"))?;
        let block = self
            .block(placement.definition)
            .ok_or_else(|| Error::new("the block definition is missing"))?;
        let xform = recipe::mat_mul(outer, &placement.xform);
        for member in &block.members {
            let m = self
                .objects
                .get(member)
                .ok_or_else(|| Error::new("a block member is missing"))?;
            if m.geometry.instance.is_some() {
                self.instance_parts(*member, &xform, top, depth + 1, out)?;
            } else {
                out.push((xform, *member, self.object_color(*member, Some(top))?));
            }
        }
        Ok(())
    }

    pub fn duplicate_object(&self, id: Id) -> Result<Object> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let mut copy = source.clone();
        copy.id = Id::new_random();
        copy.attributes.base = Payload::Archive(self.attributes_archive(id)?);
        let mut bytes = self.geometry_archive(id)?;
        if copy.master.is_some() {
            let key = Id::new_random().to_uuid_string();
            bytes = ffi::set_user_string(&bytes, MASTER_KEY, Some(&key))?.into();
        }
        copy.geometry = geometry_from(bytes)?;
        Ok(copy)
    }

    /// The object with its geometry transformed EXACTLY (openNURBS `ON_Geometry::Transform`
    /// on the curve/surface/brep itself). `m` is row-major 4x4. An object with an OCCT master
    /// moves as bridge.transform_geometry moves it (gate 5): the master by OCCT
    /// (geometry_core) under a FRESH key with its summary re-measured, and the recipe's
    /// `xform` composed with `m`. A non-similarity of a master is refused by name.
    pub fn transformed_object(&self, id: Id, m: &[f64; 16]) -> Result<Object> {
        self.transformed_object_at(id, m, self.bintools_format())
    }

    /// [`Self::transformed_object`] with the moved master encoded at BinTools `format` (a
    /// file placed for ANOTHER document encodes as that document does).
    pub fn transformed_object_at(&self, id: Id, m: &[f64; 16], format: u32) -> Result<Object> {
        self.move_source_at(id, format)?.transformed(m)
    }

    /// What [`Self::transformed_object`] reads of object `id`, taken here (clones, and the
    /// object's archive when its move transforms it) so a WORKER can make the moved
    /// object with [`MoveSource::transformed`]: the OCCT transform and re-measure of a
    /// master then never run on the UI thread (MEASURED kk Gumball move: ~1.2 s).
    pub fn move_source(&self, id: Id) -> Result<MoveSource> {
        self.move_source_at(id, self.bintools_format())
    }

    fn move_source_at(&self, id: Id, format: u32) -> Result<MoveSource> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        self.move_source_from(source, format, || self.geometry_archive(id))
    }

    /// [`Self::move_source`] of an object that is NOT (yet) in this document -- e.g. an
    /// unpublished intermediate of an AI modeling batch, made by [`Self::new_object`] or
    /// [`Self::object_from_master`]. Its geometry must carry its own archive.
    pub fn move_source_of(&self, object: &Object) -> Result<MoveSource> {
        self.move_source_from(object, self.bintools_format(), || {
            match &object.geometry.payload {
                Payload::Archive(bytes) => Ok(bytes.clone()),
                Payload::Source => Err(Error::new("object geometry is not materialized")),
            }
        })
    }

    fn move_source_from(
        &self,
        source: &Object,
        format: u32,
        archive_of: impl FnOnce() -> Result<Arc<[u8]>>,
    ) -> Result<MoveSource> {
        let form = source.geometry.user_string(DOCUMENT_FORM_KEY);
        let archive = if source.master.is_none() || form.is_none() || form == Some("exact") {
            Some(archive_of()?)
        } else {
            None
        };
        Ok(MoveSource {
            object: source.clone(),
            archive,
            format,
        })
    }
}

/// One object as [`Document::move_source`] took it: everything its exact move reads.
#[derive(Clone, Debug)]
pub struct MoveSource {
    object: Object,
    /// The geometry archive the move transforms directly (none: a stand-in form, rebuilt
    /// from the moved master).
    archive: Option<Arc<[u8]>>,
    format: u32,
}

impl MoveSource {
    pub fn id(&self) -> Id {
        self.object.id
    }

    /// The object under the row-major affine `m`, exactly as
    /// [`Document::transformed_object`] makes it (needs no document: runs on a worker).
    pub fn transformed(&self, m: &[f64; 16]) -> Result<Object> {
        let (source, format) = (&self.object, self.format);
        let mut out = source.clone();
        let mut bytes: Arc<[u8]>;
        if let Some(master) = &source.master {
            let moved = Master::measure(occt::transform(&master.bintools, m, format)?.into())?;
            // An exact document form moves exactly with its master. A stand-in (the app's
            // triangulated proxy, or any form whose own transform openNURBS refuses) is
            // rebuilt from the moved master, keeping the object's other geometry user strings.
            let direct = match &self.archive {
                Some(a) => ffi::transform(a, m).ok(),
                None => None,
            };
            bytes = match direct {
                Some(b) => b.into(),
                None => {
                    let (mut form, _) = document_form_of(&moved.bintools, true)?;
                    for (k, v) in &source.geometry.user_strings {
                        if k != DOCUMENT_FORM_KEY {
                            form = ffi::set_user_string(&form, k, Some(v))?.into();
                        }
                    }
                    form
                }
            };
            let key = Id::new_random().to_uuid_string();
            bytes = ffi::set_user_string(&bytes, MASTER_KEY, Some(&key))?.into();
            out.master = Some(moved);
        } else {
            let archive = self
                .archive
                .as_ref()
                .expect("taken for an object without a master");
            bytes = ffi::transform(archive, m)?.into();
        }
        if let Some(raw) = source.geometry.recipe() {
            let composed = recipe::compose_xform(raw, m)?;
            bytes = ffi::set_user_string(&bytes, RECIPE_KEY, Some(&composed))?.into();
        }
        out.geometry = geometry_from(bytes)?;
        Ok(out)
    }
}

impl Document {
    /// DeleteFace (OURS): object `id` with `faces` (0-based OCCT face order of its master)
    /// removed, as a replacement for the same object (same id and attributes). Its master
    /// is the exact open shell geometry_core returns, its document form is rebuilt from that
    /// master (an open polysurface, never a solid), and its recipe is dropped: the old
    /// recipe would rebuild the faces that are gone. Commit with
    /// `Transaction::replace_object` for one Undo. An object without a master is refused.
    pub fn object_without_faces(&self, id: Id, faces: &[u32]) -> Result<Object> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let master = source.master.as_ref().ok_or_else(|| {
            Error::new("not implemented yet: DeleteFace needs an exact OCCT master")
        })?;
        let open = occt::delete_faces(&master.bintools, faces, self.bintools_format())?;
        let mut out =
            self.object_from_master(Master::measure(open.into())?, source.attributes.layer, None)?;
        out.id = source.id;
        out.attributes = source.attributes.clone();
        self.with_geometry_user_text_of(out, source)
    }

    /// ShrinkTrimmedSrf: object `id` with the surface of every trimmed face cut back exactly
    /// to just outside its trims, and how many faces that changed; `None` when no surface
    /// reaches past its trims. Trims, edges and face order stay, and the object keeps its id
    /// and attributes. A master is measured again from the new exact form, and the recipe is
    /// dropped: it would rebuild the old surfaces. An object that has display triangles only
    /// is refused. Commit with `Transaction::replace_object` for one Undo.
    pub fn object_with_shrunk_surfaces(&self, id: Id) -> Result<Option<(Object, u32)>> {
        let source = self.shrinkable(id)?;
        self.with_shrunk(source, ffi::brep_shrink_surfaces, false)
    }

    /// ShrinkTrimmedSrfToEdge: as [`Self::object_with_shrunk_surfaces`], but the surfaces are
    /// cut exactly at the parameter bounds of the faces' outer trims, and only in `u`, in `v`
    /// or in both. A master whose face types the new form would lose (its analytic surfaces
    /// have no bounds of their own to cut, but are NURBS in the document) stays as it is.
    pub fn object_with_surfaces_shrunk_to_edges(
        &self,
        id: Id,
        [u, v]: [bool; 2],
    ) -> Result<Option<(Object, u32)>> {
        let directions = u32::from(u) | u32::from(v) << 1;
        let source = self.shrinkable(id)?;
        self.with_shrunk(source, |b| ffi::brep_shrink_to_edge(b, directions), true)
    }

    fn shrinkable(&self, id: Id) -> Result<&Object> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        if source.geometry.user_string(DOCUMENT_FORM_KEY) == Some("triangulated") {
            return Err(Error::new(
                "not implemented yet: shrinking a solid that has no exact openNURBS form",
            ));
        }
        Ok(source)
    }

    /// `source` with what `shrink` makes of its archive: `[u32 faces shrunk][archive]`.
    fn with_shrunk(
        &self,
        source: &Object,
        shrink: impl Fn(&[u8]) -> Result<Vec<u8>>,
        keep_types: bool,
    ) -> Result<Option<(Object, u32)>> {
        let out = shrink(&self.geometry_archive(source.id)?)?;
        let (count, archive) = out
            .split_first_chunk()
            .ok_or_else(|| Error::new("the shrunk object cannot be read"))?;
        let count = u32::from_le_bytes(*count);
        if count == 0 {
            return Ok(None);
        }
        let mut bytes: Arc<[u8]> = archive.into();
        if source.geometry.recipe().is_some() {
            bytes = ffi::set_user_string(&bytes, RECIPE_KEY, None)?.into();
        }
        let mut object = source.clone();
        if let Some(old) = &source.master {
            let nhf = ffi::nhf_topology(&bytes)?;
            let shape = occt::exact_shape_from_nhf2(&nhf, self.units().1)?;
            let new = Master::measure(shape.into())?;
            let types = |m: &Master| m.summary.get("face_types").cloned();
            if !keep_types || types(&new) == types(old) {
                object.master = Some(new);
                let key = Id::new_random().to_uuid_string();
                bytes = ffi::set_user_string(&bytes, MASTER_KEY, Some(&key))?.into();
            }
        }
        object.geometry = geometry_from(bytes)?;
        Ok(Some((object, count)))
    }

    /// MergeEdge (OURS) input: object `id`'s exact master and the document's BinTools
    /// format. An object without a master is refused by name.
    pub fn merge_edges_source(&self, id: Id) -> Result<(Arc<[u8]>, u32)> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let master = source.master.as_ref().ok_or_else(|| {
            Error::new("not implemented yet: MergeEdge needs an exact OCCT master")
        })?;
        Ok((master.bintools.clone(), self.bintools_format()))
    }

    /// MergeEdge's exact work, which needs no document (a WORKER runs it): the master
    /// with edges `a`, `b` merged (BinTools at `format`). Give it its document form with
    /// [`Self::prepare_master_object`] and no recipe: the old one would rebuild a
    /// different edge structure.
    pub fn merged_edges(bytes: &[u8], a: u32, b: u32, format: u32) -> Result<Vec<u8>> {
        occt::merge_edges(bytes, a, b, format)
    }

    /// RebuildEdges' exact work, which needs no document (a WORKER runs it): the master `bytes`
    /// with a new 3-D curve for every edge farther than `tolerance` from the trims of its
    /// faces. Give a result its document form with [`Self::prepare_master_object`] and no
    /// recipe.
    pub fn edges_rebuilt(bytes: &[u8], tolerance: f64, format: u32) -> Result<RebuiltEdges> {
        occt::rebuild_edges(bytes, tolerance, format)
    }

    /// EdgeContinuity's exact work, which needs no document (a WORKER runs it): how the faces
    /// at edge `a` of the first and edge `b` of the last of `parts` (one or two masters;
    /// 0-based OCCT edge order), or the two faces at the one `shared` edge `a`, meet at
    /// `samples` places along edge `a`; `pure_core::edge_continuity` reads the values.
    pub fn edge_continuity(
        parts: &[&[u8]],
        a: u32,
        b: u32,
        shared: bool,
        samples: u32,
    ) -> Result<Vec<f64>> {
        occt::edge_continuity(parts, a, b, shared, samples)
    }

    /// RemoveAllNakedMicroEdges' exact work, which needs no document (a WORKER runs it): the
    /// master `bytes` without its naked edges shorter than `tolerance`. Give a result its
    /// document form with [`Self::prepare_master_object`] and no recipe.
    pub fn naked_micro_edges_removed(
        bytes: &[u8],
        tolerance: f64,
        format: u32,
    ) -> Result<MicroEdges> {
        occt::remove_naked_micro_edges(bytes, tolerance, format)
    }

    /// JoinEdge's exact work, which needs no document (a WORKER runs it): naked edge `a` of
    /// the first and `b` of the last of `parts` (one or two masters; 0-based OCCT edge
    /// order) as one shared edge whose tolerance covers their separation. Give the result
    /// its document form with [`Self::prepare_master_object`] and no recipe.
    pub fn joined_edges(
        parts: &[&[u8]],
        a: u32,
        b: u32,
        tolerance: f64,
        format: u32,
    ) -> Result<JoinedEdges> {
        occt::join_edges(parts, a, b, tolerance, format)
    }

    /// Face-edit (OURS) input: object `id`'s exact master and the document's BinTools
    /// format; `command` names the refusal of an object without a master.
    pub fn master_source(&self, id: Id, command: &str) -> Result<(Arc<[u8]>, u32)> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let master = source.master.as_ref().ok_or_else(|| {
            Error::new(format!(
                "not implemented yet: {command} needs an exact OCCT master"
            ))
        })?;
        Ok((master.bintools.clone(), self.bintools_format()))
    }

    /// The master `bytes` without `faces` (0-based) as one open shell (geometry_core
    /// `delete_faces_v1`), for a worker: [`Self::object_without_faces`] without a document.
    pub fn faces_removed(bytes: &[u8], faces: &[u32], format: u32) -> Result<Vec<u8>> {
        occt::delete_faces(bytes, faces, format)
    }

    /// FoldFace, SolidPtOn and RefitTrim's exact work (a WORKER may run it): see
    /// `occt::polyhedron_edit`.
    pub fn polyhedron_edited(
        bytes: &[u8],
        op: u32,
        index: u32,
        params: &[f64],
        format: u32,
    ) -> Result<PolyhedronEdit> {
        occt::polyhedron_edit(bytes, op, index, params, format)
    }

    /// ConnectSrf's exact work (a WORKER runs it): see `occt::connect_srf`.
    pub fn connect_srf(
        a: &[u8],
        edge_a: u32,
        b: &[u8],
        edge_b: u32,
        which: u32,
        format: u32,
    ) -> Result<Vec<u8>> {
        occt::connect_srf(a, edge_a, b, edge_b, which, format)
    }

    /// Inset, SolidRepair and ReplaceEdge's exact work (a WORKER runs it): see
    /// `occt::solid_edit`.
    pub fn solid_edited(
        bytes: &[u8],
        op: u32,
        index: u32,
        params: [f64; 2],
        extra: &[u8],
        format: u32,
    ) -> Result<SolidEdit> {
        occt::solid_edit(bytes, op, index, params, extra, format)
    }

    /// PushPull's exact work (a WORKER runs it): see `occt::push_pull`. Give the result its
    /// document form with [`Self::prepare_master_object`] and no recipe.
    pub fn faces_pushed(
        bytes: &[u8],
        faces: &[u32],
        distance: f64,
        format: u32,
    ) -> Result<Vec<u8>> {
        occt::push_pull(bytes, faces, distance, format)
    }

    /// The number of distinct edges of an exact BinTools shape (OCCT topology).
    pub fn edge_count(bytes: &[u8]) -> Result<usize> {
        Ok(occt::edge_face_counts(bytes)?.len())
    }

    /// An exact face edit of a master (geometry_core `face_edit_v1`; needs no document, so
    /// a WORKER runs it): `op` 1 the picked faces' border edges, 2 one face untrimmed, 3
    /// coplanar faces merged, 4 holes up to loop length `limit` removed (`<= 0`: all), 5 the
    /// loop of edge `faces[0]` (0-based OCCT edge order) untrimmed, 6 that loop's edges,
    /// 9 edge `faces[0]` removed (RemoveEdge), 10 every mergeable edge pair merged.
    /// 11 the one face alone with the natural bounds of its surface outside and its holes
    /// kept, 12 that face's outer boundary edges.
    /// 13 the edges `faces` unjoined (UnjoinEdge).
    /// Faces are 0-based OCCT face order. Give a shape result its document form with
    /// [`Self::prepare_master_object`] and no recipe.
    pub fn face_edited(
        bytes: &[u8],
        op: u32,
        faces: &[u32],
        limit: f64,
        format: u32,
    ) -> Result<Vec<u8>> {
        occt::face_edit(bytes, op, faces, limit, format)
    }

    /// UntrimBorder (OURS): what edge `edge` (0-based OCCT edge order) of a master is to
    /// each face it bounds (geometry_core `edge_borders_v1`; needs no document, so a WORKER
    /// runs it).
    pub fn edge_borders(bytes: &[u8], edge: u32) -> Result<Vec<EdgeBorder>> {
        occt::edge_borders(bytes, edge)
    }

    /// Make2D (OURS): which lines of `shapes`, hidden together, a parallel view shows and
    /// hides, each the exact projection of its own curve: the JSON records of geometry_core
    /// `view_lines_v1` in the view's plane. `axes`: toward the eye, right and up. Needs no
    /// document, so a WORKER runs it.
    pub fn view_lines(shapes: &[Arc<[u8]>], axes: [[f64; 3]; 3]) -> Result<Vec<u8>> {
        occt::view_lines(shapes, axes)
    }

    /// Silhouette (OURS): the exact outline edges of a master for a parallel view along
    /// `direction` (camera to target), one BinTools compound (geometry_core
    /// `silhouette_v1`; needs no document, so a WORKER runs it).
    pub fn silhouette_of(bytes: &[u8], direction: [f64; 3], format: u32) -> Result<Vec<u8>> {
        occt::silhouette(bytes, direction, format)
    }

    /// Silhouette (OURS): as [`Self::silhouette_of`] for a perspective view from `eye`
    /// (geometry_core `silhouette_from_v1`; a WORKER runs it).
    pub fn silhouette_from(bytes: &[u8], eye: [f64; 3], format: u32) -> Result<Vec<u8>> {
        occt::silhouette_from(bytes, eye, format)
    }

    /// SplitFace (OURS): face `face` (0-based OCCT order) of the master `bytes` split in place
    /// along its own surface's isocurve(s) through the point nearest `point` (`direction` 0
    /// U, 1 V, 2 both), each piece on the face's own surface (geometry_core `face_split_v1`;
    /// needs no document, so a WORKER runs it). Give the result its document form with
    /// [`Self::prepare_master_object`] and no recipe.
    pub fn face_split_iso(
        bytes: &[u8],
        face: u32,
        point: [f64; 3],
        direction: u32,
        format: u32,
    ) -> Result<Vec<u8>> {
        occt::face_split(bytes, face, point, direction, format)
    }

    /// SplitFace by a drawn polyline (reference help: the default): face `face` of the
    /// master `bytes` split in place along `points`, each segment exact on the face's plane
    /// (geometry_core `face_split_polyline_v1`; a WORKER runs it). A curved face is refused
    /// by name. Give the result its document form as [`Self::face_split_iso`]'s.
    pub fn face_split_polyline(
        bytes: &[u8],
        face: u32,
        points: &[[f64; 3]],
        format: u32,
    ) -> Result<Vec<u8>> {
        occt::face_split_polyline(bytes, face, points, format)
    }

    /// CutVolume (OURS): the exact volume of the common part of two masters (geometry_core
    /// `shape_common_v1`, measured by the master summary; a WORKER runs it). Refused when
    /// they have no common volume or the common part is not closed.
    pub fn common_volume(a: &[u8], b: &[u8]) -> Result<f64> {
        let common = occt::shape_common(a, b, occt::DEFAULT_BINTOOLS_FORMAT)?;
        occt::summary(&common)?
            .get("volume")
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| Error::new("their common part is not a closed solid"))
    }

    /// The exact shape `bytes` carried by the row-major placement `m` (a block member; a
    /// WORKER runs it).
    pub fn shape_at(bytes: &[u8], m: &[f64; 16]) -> Result<Arc<[u8]>> {
        Ok(occt::transform(bytes, m, occt::DEFAULT_BINTOOLS_FORMAT)?.into())
    }

    /// SelVolumeObject (OURS): which `parts` lie completely inside the closed solid `solid`
    /// (a WORKER runs it): see `occt::inside_solid`.
    pub fn inside_solid(
        solid: &[u8],
        parts: &[occt::InsidePart],
        tolerance: f64,
    ) -> Result<Vec<Option<bool>>> {
        occt::inside_solid(solid, parts, tolerance)
    }

    /// UnrollSrf: the faces `faces` (0-based, all when empty) of the master `bytes`
    /// developed isometrically flat (geometry_core face edit op 7: planes, cylinders and
    /// cones, exact), each face its own BinTools shape at `format`, laid out side by side
    /// in the world XY plane to the +x side of the source: starting one gap past its
    /// bounds, level with its lowest y, a gap apart. OURS: the gap is a tenth of the
    /// source's largest extent.
    pub fn faces_unrolled(bytes: &[u8], faces: &[u32], format: u32) -> Result<Vec<Vec<u8>>> {
        Ok(Self::faces_unrolled_with(bytes, faces, format, false, &[], &[])?.parts)
    }

    /// UnrollSrf in full ([`Document::faces_unrolled`]'s layout): `joined` (Explode=No)
    /// keeps faces joined where the source joined them and their developments meet
    /// exactly (geometry_core op 15: each joined set one polysurface); the curves (exact
    /// BinTools shapes) `carry` and the `points` lying on a picked face go along with it
    /// exactly (reference help: "Select curves, text dots, or points on the surface").
    pub fn faces_unrolled_with(
        bytes: &[u8],
        faces: &[u32],
        format: u32,
        joined: bool,
        carry: &[&[u8]],
        points: &[[f64; 3]],
    ) -> Result<Unrolled> {
        let carry = if carry.is_empty() {
            Vec::new()
        } else {
            occt::compound(carry)?
        };
        let b = occt::bounds(bytes)?;
        let gap = 0.1 * (b[3] - b[0]).max(b[4] - b[1]).max(b[5] - b[2]);
        let (both, places) = occt::unroll(bytes, faces, &carry, points, gap, joined, format)?;
        let mut m = [0.0; 16];
        for k in 0..4 {
            m[5 * k] = 1.0;
        }
        m[3] = b[3] + gap;
        m[7] = b[1];
        let halves = occt::compound_parts(&both, format)?;
        let [flat, carried] = halves.as_slice() else {
            return Err(Error::new("unroll: the result is not [flat, carried]"));
        };
        let parts = occt::compound_parts(&occt::transform(flat, &m, format)?, format)?;
        let curves = if occt::compound_parts(carried, format)?.is_empty() {
            None
        } else {
            Some(occt::transform(carried, &m, format)?)
        };
        let points = places
            .into_iter()
            .map(|p| p.map(|p| [p[0] + m[3], p[1] + m[7], p[2]]))
            .collect();
        Ok(Unrolled {
            parts,
            curves,
            points,
        })
    }

    /// The top-level children of the BinTools compound `bytes` (a Boolean's separate
    /// solids), each alone at the default format; empty when `bytes` is no compound.
    /// Exact: each child is the shape's own OCCT sub-shape.
    pub fn compound_children(bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
        occt::compound_parts(bytes, occt::DEFAULT_BINTOOLS_FORMAT)
    }

    /// [`Document::split_surface`] of the exact shape `bytes` by the exact shapes `cutters`,
    /// without a document: its pieces except the one nearest `drop`.
    pub fn split_exact(bytes: &[u8], cutters: &[&[u8]], drop: [f64; 3]) -> Result<Vec<Vec<u8>>> {
        let tools = occt::compound(cutters)?;
        occt::surface_split(bytes, &tools, Some(drop), occt::DEFAULT_BINTOOLS_FORMAT)
    }

    /// A prepared object as the replacement for object `id`: same id and attributes.
    /// Commit with `Transaction::replace_object` for one Undo.
    pub fn place_replacement(&self, id: Id, p: PreparedObject) -> Result<Object> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let mut out = self.place_prepared(p, source.attributes.layer)?;
        out.id = source.id;
        out.attributes = source.attributes.clone();
        self.with_geometry_user_text_of(out, source)
    }

    /// Object `id`, a single untrimmed surface (`SrfSeam`), carrying `surface` instead,
    /// as a replacement for the same object (same id and attributes). A brep stays a brep
    /// with the same face orientation, and the geometry user strings are kept. The exact
    /// NURBS `surface` is stored as given. Commit with `Transaction::replace_object` for
    /// one Undo. Refused by name: an object with an analytic master, and whatever
    /// [`Self::surface_snapshot`] refuses.
    pub fn object_with_surface(&self, id: Id, surface: &display::NurbsSurface) -> Result<Object> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        if source.master.is_some() {
            return Err(Error::new(
                "not implemented yet: the seam of a surface with an analytic master",
            ));
        }
        self.surface_snapshot(id)?;
        let flip = matches!(
            self.display(id)?,
            display::DisplayGeometry::Brep { faces, .. } if faces.len() == 1 && faces[0].reversed
        );
        let mut bytes = surface_archive(surface)?;
        if source.geometry.class == "ON_Brep" {
            bytes = build::brep_from_surface(&bytes)?;
            if flip {
                bytes = ffi::flip(&bytes)?.into();
            }
        }
        for (key, value) in &source.geometry.user_strings {
            bytes = build::with_user_string(&bytes, key, Some(value))?;
        }
        let info = codec::parse_geometry_info(&ffi::geometry_info(&bytes)?)?;
        let mut out = source.clone();
        out.geometry.class = info.class;
        out.geometry.user_strings = info.user_strings;
        out.geometry.payload = Payload::Archive(bytes);
        Ok(out)
    }

    /// DivideAlongCreases: object `id`, a single untrimmed surface, as ONE polysurface of
    /// `pieces`: a grid of `grid` surfaces in U and V, those along V together, whose
    /// neighbours meet along whole sides, as do the first and the last where the surface is
    /// `closed`. Each piece is stored as given. The object keeps its id, attributes and side,
    /// a master is measured again from the new form, and the recipe is dropped: it would
    /// rebuild the one surface. Commit with `Transaction::replace_object` for one Undo.
    pub fn object_with_surface_grid(
        &self,
        id: Id,
        pieces: &[display::NurbsSurface],
        grid: [usize; 2],
        closed: [bool; 2],
    ) -> Result<Object> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        self.surface_snapshot(id)?;
        if pieces.is_empty() || grid[0].checked_mul(grid[1]) != Some(pieces.len()) {
            return Err(Error::new("the pieces do not fill the grid"));
        }
        let flip = matches!(
            self.display(id)?,
            display::DisplayGeometry::Brep { faces, .. } if faces.len() == 1 && faces[0].reversed
        );
        let mut plan = Vec::new();
        for n in [
            grid[0],
            grid[1],
            closed[0].into(),
            closed[1].into(),
            flip.into(),
        ] {
            plan.extend_from_slice(&(n as u32).to_le_bytes());
        }
        for piece in pieces {
            let archive = surface_archive(piece)?;
            plan.extend_from_slice(&(archive.len() as u32).to_le_bytes());
            plan.extend_from_slice(&archive);
        }
        self.with_new_shape(source, ffi::build_surface_grid(&plan)?.into())
    }

    /// RebuildUV ReTrim=Yes: object `id`, ONE trimmed face (a trimmed surface, or a
    /// single-face master), with `surface` (same domain) in place of its surface and its
    /// trim loops kept in (u, v) (geometry_core face edit op 14): the edges lie on the new
    /// surface. The result is an exact master; give it to [`Self::place_replacement`] or
    /// place it as a new object. Refused by name when the face's trims cannot be carried.
    pub fn retrimmed_surface(
        &self,
        id: Id,
        surface: &display::NurbsSurface,
    ) -> Result<PreparedObject> {
        let shape = self.exact_shape_of(id)?;
        let fresh = build::brep_from_surface(&surface_archive(surface)?)?;
        let fresh = occt::exact_shape_from_nhf2(&ffi::nhf_topology(&fresh)?, self.units().1)?;
        let both = occt::compound(&[&shape[..], &fresh[..]])?;
        let out = occt::face_edit(&both, 14, &[0, 1], 0.0, occt::DEFAULT_BINTOOLS_FORMAT)?;
        Self::prepare_master_object(Master::measure(out.into())?, None)
    }

    /// Object `id`, a single untrimmed surface, with a NURBS surface of another shape or
    /// knots (`RemoveKnot`) in its place, stored as given. The object keeps its id and
    /// attributes, a brep stays a brep on the same side, a master is measured again from the
    /// new form, and the recipe is dropped: it would rebuild the old surface. Commit with
    /// `Transaction::replace_object` for one Undo.
    pub fn object_with_changed_surface(
        &self,
        id: Id,
        surface: &display::NurbsSurface,
    ) -> Result<Object> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        self.surface_snapshot(id)?;
        let mut bytes = surface_archive(surface)?;
        if source.geometry.class == "ON_Brep" {
            bytes = build::brep_from_surface(&bytes)?;
            if matches!(
                self.display(id)?,
                display::DisplayGeometry::Brep { faces, .. } if faces.iter().any(|f| f.reversed)
            ) {
                bytes = ffi::flip(&bytes)?.into();
            }
        }
        self.with_new_shape(source, bytes)
    }

    /// `source` holding the geometry `bytes`, with its user strings but no recipe, and with
    /// its master measured again when it has one.
    fn with_new_shape(&self, source: &Object, mut bytes: Arc<[u8]>) -> Result<Object> {
        for (key, value) in &source.geometry.user_strings {
            if ![RECIPE_KEY, MASTER_KEY].contains(&key.as_str()) {
                bytes = build::with_user_string(&bytes, key, Some(value))?;
            }
        }
        let mut object = source.clone();
        if source.master.is_some() {
            let nhf = ffi::nhf_topology(&bytes)?;
            let shape = occt::exact_shape_from_nhf2(&nhf, self.units().1)?;
            object.master = Some(Master::measure(shape.into())?);
            let key = Id::new_random().to_uuid_string();
            bytes = ffi::set_user_string(&bytes, MASTER_KEY, Some(&key))?.into();
            // An object of a file may have a master that it does not name (`adopted`).
            let tag = Some(ANALYTIC_MASTER);
            bytes = ffi::set_user_string(&bytes, REPRESENTATION_KEY, tag)?.into();
        }
        object.geometry = geometry_from(bytes)?;
        Ok(object)
    }

    /// The exact bounding box `[xmin, ymin, zmin, xmax, ymax, zmax]` of object `id`,
    /// measured by OCCT on its exact shape (geometry_core's master summary: optimal box,
    /// exact far-plane distances for non-elementary faces). Refused when it has no exact
    /// shape.
    pub fn exact_bounds(&self, id: Id) -> Result<[f64; 6]> {
        bounds_of(&Master::measure(self.exact_shape_of(id)?)?)
    }

    /// [`Self::placement_bounds`] measured in a frame: the object moved EXACTLY by the
    /// row-major rigid `m` (world to frame) and its box measured there -- OCCT on the
    /// moved exact shape where it has one, else openNURBS on the moved geometry. A box
    /// tight in a rotated frame, not the frame box of the world box's corners.
    pub fn placement_bounds_in(&self, id: Id, m: &[f64; 16]) -> Result<[f64; 6]> {
        if let Ok(shape) = self.exact_shape_of(id) {
            let moved = occt::transform(&shape, m, self.bintools_format())?;
            return bounds_of(&Master::measure(moved.into())?);
        }
        let moved = ffi::transform(&self.geometry_archive(id)?, m)?;
        let info = codec::parse_geometry_info(&ffi::geometry_info(&moved)?)?;
        if info.bbox.iter().all(|v| v.is_finite()) && info.bbox[0] <= info.bbox[3] {
            Ok(info.bbox)
        } else {
            Err(Error::new("no finite bounding box"))
        }
    }

    /// The box `[xmin, ymin, zmin, xmax, ymax, zmax]` a placement measures an object by:
    /// the exact OCCT bounds where it has an exact shape (masters, breps, curves), else
    /// the geometry's own openNURBS box, which is exact for a mesh or a point (its vertices
    /// ARE the geometry). Never a display proxy's box for an exact object.
    /// The exact box comes from geometry_core's bounds-only call: the same tight bounds the
    /// summary records, without its volume (MEASURED kk: the summary was 177 ms of a drop).
    pub fn placement_bounds(&self, id: Id) -> Result<[f64; 6]> {
        if let Ok(b) = self.exact_shape_of(id).and_then(|s| occt::bounds(&s)) {
            return Ok(b);
        }
        let info = codec::parse_geometry_info(&ffi::geometry_info(&self.geometry_archive(id)?)?)?;
        if info.bbox.iter().all(|v| v.is_finite()) && info.bbox[0] <= info.bbox[3] {
            Ok(info.bbox)
        } else {
            Err(Error::new("no finite bounding box"))
        }
    }

    /// Whether object `id`'s exact shape has an edge used by more than two faces
    /// (`bridge.has_non_manifold_edge` on the OCCT master; pure_core
    /// `classify_edge_faces` names such an edge NonManifold). Refused when it has no
    /// exact shape.
    pub fn has_non_manifold_edge(&self, id: Id) -> Result<bool> {
        let counts = occt::edge_face_counts(&self.exact_shape_of(id)?)?;
        Ok(counts.into_iter().any(|n| n > 2))
    }

    /// Up to `count` parts of object `id`'s exact shape from 0-based `first`, as
    /// `{"total": n, "rows": [...]}` (geometry_core `sub_objects_v1`). A row's 1-based
    /// `index` is the id used by recipes and picked parts.
    pub fn sub_objects(
        &self,
        id: Id,
        kind: SubObjectKind,
        first: usize,
        count: usize,
    ) -> Result<serde_json::Value> {
        occt::sub_objects(&self.exact_shape_of(id)?, kind as u32, first, count)
    }

    /// `shape:<sha256>` of object `id` and its exact shape's numbered topology and geometry
    /// (never the encoding): unchanged by save and reopen, by attributes and by edits to
    /// other objects; a different value once the shape is, so a part index is pinned by it.
    pub fn shape_revision(&self, id: Id) -> Result<String> {
        let mut bytes = b"narwhal-shape-revision-v1\0".to_vec();
        bytes.extend_from_slice(&id.0);
        bytes.extend(occt::shape_identity(&self.exact_shape_of(id)?)?);
        Ok(format!("shape:{}", narwhal::hex(&narwhal::sha256(&bytes))))
    }

    /// The sorted 1-based edges a constant fillet (or chamfer) of `edges` reaches: `edges`
    /// itself unless a tangent chain grows the set.
    pub fn bevel_affected_edges(
        &self,
        id: Id,
        chamfer: bool,
        size: f64,
        edges: &[u64],
    ) -> Result<Vec<u64>> {
        occt::bevel_affected_edges(&self.exact_shape_of(id)?, chamfer, size, edges)
    }

    /// The exact OCCT shape of object `id`: its master, an exact brep form, or a curve's
    /// exact wire. Refused by name when it has none (never approximated).
    pub fn exact_shape_of(&self, id: Id) -> Result<Arc<[u8]>> {
        self.exact_shape_input(id)?.shape()
    }

    /// What [`Document::exact_shape_of`] builds `id`'s exact shape from, read without
    /// any OCCT work (a master's bytes, or the openNURBS form to convert), so the OCCT
    /// conversion can run on a worker ([`ShapeInput::shape`]). Refused by name exactly
    /// as `exact_shape_of` refuses.
    pub fn exact_shape_input(&self, id: Id) -> Result<ShapeInput> {
        let o = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        if let Some(m) = &o.master {
            return Ok(ShapeInput(Input::Shape(m.bintools.clone())));
        }
        if o.geometry.class.contains("Curve") {
            return Ok(ShapeInput(Input::Curve(ffi::nhc(
                &self.geometry_archive(id)?,
            )?)));
        }
        self.exact_master_input(id)
            .map(|(nhf, tol)| ShapeInput(Input::Brep(nhf, tol)))
    }

    /// Split (OURS): surface, polysurface or solid object `id` cut exactly by `cutters` (curves or surfaces) through
    /// OCCT; with `pick`, the piece nearest it is dropped (Trim). The pieces as new objects
    /// with `id`'s attributes (new ids, exact masters, no recipe). Commit with one
    /// transaction (delete `id`, add the pieces) for one Undo. Refused by name when the
    /// cutters do not separate it. A polysurface piece stays one polysurface.
    pub fn split_surface(
        &self,
        id: Id,
        cutters: &[Id],
        pick: Option<[f64; 3]>,
    ) -> Result<Vec<Object>> {
        if cutters.is_empty() {
            return Err(Error::new("refused: no cutting objects"));
        }
        let shape = self.exact_shape_of(id)?;
        let tools: Vec<Arc<[u8]>> = cutters
            .iter()
            .map(|c| self.exact_shape_of(*c))
            .collect::<Result<_>>()?;
        let refs: Vec<&[u8]> = tools.iter().map(|t| &t[..]).collect();
        let tools = occt::compound(&refs)?;
        self.split_by_tools(id, &shape, &tools, pick)
    }

    /// Split Isocurve (OURS): the one surface `id` split exactly along its own isocurves
    /// through `points` (`direction` 0 U, 1 V, 2 both); every piece keeps the surface.
    pub fn split_isocurve(
        &self,
        id: Id,
        points: &[[f64; 3]],
        direction: u32,
    ) -> Result<Vec<Object>> {
        let shape = self.exact_shape_of(id)?;
        let tools = occt::isocurve_tools(&shape, points, direction, self.bintools_format())?;
        self.split_by_tools(id, &shape, &tools, None)
    }

    fn split_by_tools(
        &self,
        id: Id,
        shape: &[u8],
        tools: &[u8],
        pick: Option<[f64; 3]>,
    ) -> Result<Vec<Object>> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        occt::surface_split(shape, tools, pick, self.bintools_format())?
            .into_iter()
            .map(|piece| {
                let mut o = self.object_from_master(
                    Master::measure(piece.into())?,
                    source.attributes.layer,
                    None,
                )?;
                let id = o.id;
                o.attributes = source.attributes.clone();
                o.id = id;
                Ok(o)
            })
            .collect()
    }

    /// Join (OURS) of surfaces and polysurfaces `ids` (selection order) by sewing their
    /// existing boundaries exactly (geometry_core join_mapped: no healing, no refit) within
    /// `tolerance`. Each group of two or more inputs becomes one new object (first member's
    /// attributes; a closed group is a solid), returned with its members. Inputs that join
    /// nothing are not returned. Refused by name, nothing changes, when OCCT refuses.
    pub fn join_surfaces(&self, ids: &[Id], tolerance: f64) -> Result<Vec<(Vec<Id>, Object)>> {
        let shapes: Vec<Arc<[u8]>> = ids
            .iter()
            .map(|id| self.exact_shape_of(*id))
            .collect::<Result<_>>()?;
        let pack = |which: &[usize]| -> Result<Vec<u8>> {
            let refs: Vec<&[u8]> = which.iter().map(|&i| &shapes[i][..]).collect();
            occt::compound(&refs)
        };
        let all: Vec<usize> = (0..ids.len()).collect();
        let (_, groups) = occt::join_mapped(&pack(&all)?, tolerance)?;
        let mut out = Vec::new();
        for (members, closed) in groups {
            if members.len() < 2 {
                continue;
            }
            let which: Vec<usize> = members.iter().map(|&m| m as usize).collect();
            if which.iter().any(|&i| i >= ids.len()) {
                return Err(Error::new("exact Join reported an unknown input"));
            }
            // The group rebuilt alone, so its result does not depend on unrelated inputs.
            let (data, alone) = occt::join_mapped(&pack(&which)?, tolerance)?;
            if alone.len() != 1 || alone[0].0.len() != which.len() || alone[0].1 != closed {
                return Err(Error::new("exact Join group isolation failed"));
            }
            let part = occt::compound_parts(&data, self.bintools_format())?
                .pop()
                .ok_or_else(|| Error::new("exact Join gave no result"))?;
            let first = &self.objects[&ids[which[0]]];
            let mut o = self.object_from_master(
                Master::measure(part.into())?,
                first.attributes.layer,
                None,
            )?;
            let id = o.id;
            o.attributes = first.attributes.clone();
            o.id = id;
            out.push((which.iter().map(|&i| ids[i]).collect(), o));
        }
        Ok(out)
    }

    /// Rotate or scale parts (OURS): object `id` with `parts` (0-based OCCT order of its
    /// master) of `kind` (1 face, 2 edge, 3 vertex) moved by the row-major similarity `m`
    /// (world coordinates; about a point `p` pass `T(p) * L * T(-p)`), adjacent faces
    /// re-solved exactly. Returned as a replacement for the same object (same id and
    /// attributes), exact document form rebuilt from the new master, recipe dropped (it would
    /// rebuild the old shape). Commit with `Transaction::replace_object` for one Undo. An
    /// object without a master, or an edit that cannot stay exact, is refused by name.
    pub fn object_with_transformed_parts(
        &self,
        id: Id,
        kind: u32,
        parts: &[u32],
        m: &[f64; 16],
    ) -> Result<Object> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let master = source.master.as_ref().ok_or_else(|| {
            Error::new("not implemented yet: moving parts needs an exact OCCT master")
        })?;
        let moved = occt::part_transform(&master.bintools, kind, parts, m, self.bintools_format())?;
        let mut out = self.object_from_master(
            Master::measure(moved.into())?,
            source.attributes.layer,
            None,
        )?;
        out.id = source.id;
        out.attributes = source.attributes.clone();
        self.with_geometry_user_text_of(out, source)
    }

    /// Control points of a trimmed surface (OURS): object `id` (one face, exact master) with
    /// control points of its NURBS surface moved (`[i, j, dx, dy, dz]`, 0-based U and V
    /// indices; a plane is its 2 x 2 degree-1 NURBS), trims kept as their exact 2D curves.
    /// Returned as a replacement for the same object (same id and attributes), exact
    /// document form rebuilt, recipe dropped. Commit with `Transaction::replace_object` for
    /// one Undo. Refused by name when there is no master or a trim cannot stay valid.
    pub fn object_with_moved_points(&self, id: Id, moves: &[[f64; 5]]) -> Result<Object> {
        let source = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?;
        let master = source.master.as_ref().ok_or_else(|| {
            Error::new("not implemented yet: control points of a trimmed surface need an exact OCCT master")
        })?;
        let edited = occt::face_points(&master.bintools, moves, self.bintools_format())?;
        let mut out = self.object_from_master(
            Master::measure(edited.into())?,
            source.attributes.layer,
            None,
        )?;
        out.id = source.id;
        out.attributes = source.attributes.clone();
        self.with_geometry_user_text_of(out, source)
    }

    /// The BinTools format this document encodes its masters at.
    pub fn master_format(&self) -> u32 {
        self.bintools_format()
    }

    fn bintools_format(&self) -> u32 {
        self.contract
            .as_ref()
            .and_then(|c| c.0.get("bintools_format"))
            .and_then(|v| v.as_u64())
            .map_or(occt::DEFAULT_BINTOOLS_FORMAT, |v| v as u32)
    }

    /// Geometry payloads a save writes instead of the document's: a `native_master_ref`
    /// recipe stays a ref only in a `.narwhal` where it names the object's own master;
    /// anywhere else its exact bytes are embedded (kernel.embed_recipe), or the save is
    /// refused by name. `.narwhal` also binds each master's digest string.
    /// Whether `object`'s master is the one adopted at Open from its own faces, unedited.
    pub(crate) fn adopted_unchanged(&self, object: &Object) -> bool {
        object
            .master
            .as_ref()
            .is_some_and(|m| self.adopted.get(&object.id) == Some(&m.sha256))
    }

    pub(crate) fn save_overrides(&self, narwhal: bool) -> Result<(Overrides, usize)> {
        let mut out = HashMap::new();
        let mut refs_kept = 0;
        for object in self.objects() {
            let own = object.master.as_ref().map(|m| narwhal::hex(&m.sha256));
            let mut bytes: Option<Arc<[u8]>> = None;
            // A plain .3dm holds no master: an object whose document form is the triangulated
            // stand-in gets its exact form there, or the save is refused by name. Display
            // triangles are never written as a solid's geometry.
            if let (false, Some(master), Some("triangulated")) = (
                narwhal,
                &object.master,
                object.geometry.user_string(DOCUMENT_FORM_KEY),
            ) {
                let exact = exact_document_form(&master.bintools).map_err(|why| {
                    let name = if object.attributes.name.is_empty() {
                        "(unnamed)"
                    } else {
                        &object.attributes.name
                    };
                    Error::new(format!(
                        "refused: {name} has no exact .3dm form, only display triangles ({why}); save it as .narwhal"
                    ))
                })?;
                let mut form: Arc<[u8]> =
                    ffi::set_user_string(&exact, DOCUMENT_FORM_KEY, Some("exact"))?.into();
                for (k, v) in &object.geometry.user_strings {
                    if k != DOCUMENT_FORM_KEY {
                        form = ffi::set_user_string(&form, k, Some(v))?.into();
                    }
                }
                bytes = Some(form);
            }
            if let Some(sha) = object.geometry.recipe().and_then(recipe::ref_sha) {
                if narwhal && own.as_deref() == Some(sha.as_str()) {
                    refs_kept += 1;
                } else {
                    let data = self.ref_bytes.get(&sha).ok_or_else(|| Error::new(format!(
                        "native_master_ref {} cannot be resolved: its exact master bytes are not in this document",
                        &sha[..sha.len().min(16)])))?;
                    let embedded =
                        recipe::embed(object.geometry.recipe().unwrap_or_default(), data)?;
                    let base = match &bytes {
                        Some(b) => b.clone(),
                        None => self.geometry_archive(object.id)?,
                    };
                    bytes = Some(ffi::set_user_string(&base, RECIPE_KEY, Some(&embedded))?.into());
                }
            }
            // A master with no recipe at all (a STEP import, a local edit, a Boolean of
            // masters): a plain .3dm carries its exact bytes as a `native_master` recipe,
            // as the app's occt_backend.native_master_recipe, so Open restores the master.
            let adopted_unchanged = self.adopted_unchanged(object);
            if let (false, Some(master), None, false) = (
                narwhal,
                &object.master,
                object.geometry.recipe(),
                adopted_unchanged,
            ) {
                let base = match &bytes {
                    Some(b) => b.clone(),
                    None => self.geometry_archive(object.id)?,
                };
                let snapshot = recipe::snapshot(&master.bintools);
                bytes = Some(ffi::set_user_string(&base, RECIPE_KEY, Some(&snapshot))?.into());
            }
            if narwhal {
                // #1614: a master adopted at Open from the file's own faces leaves the
                // object as read (a .3dm save rewrites nothing), so it does not yet say
                // what it is. The .narwhal package carries the master, so its document
                // member declares it, as Import does.
                if self.adopted_unchanged(object)
                    && object.geometry.user_string(REPRESENTATION_KEY) != Some(ANALYTIC_MASTER)
                {
                    let base = match &bytes {
                        Some(b) => b.clone(),
                        None => self.geometry_archive(object.id)?,
                    };
                    bytes = Some(
                        ffi::set_user_string(&base, REPRESENTATION_KEY, Some(ANALYTIC_MASTER))?
                            .into(),
                    );
                }
                if let Some(digest) = &own {
                    if object.geometry.user_string(MASTER_DIGEST_KEY) != Some(digest.as_str()) {
                        let base = match &bytes {
                            Some(b) => b.clone(),
                            None => self.geometry_archive(object.id)?,
                        };
                        bytes = Some(
                            ffi::set_user_string(&base, MASTER_DIGEST_KEY, Some(digest))?.into(),
                        );
                    }
                }
            }
            if let Some(b) = bytes {
                out.insert(object.id, b);
            }
        }
        Ok((out, refs_kept))
    }

    /// The exact archive of a mesh object with `triangles` added on its own vertices, of
    /// which the caller knows `vertices`. The stored faces and all other data stay.
    /// Additive (narwhal_host FillMeshHoles, #1225).
    pub fn mesh_archive_with_triangles(
        &self,
        id: Id,
        vertices: usize,
        triangles: &[[u32; 3]],
    ) -> Result<Arc<[u8]>> {
        let bytes = self.geometry_archive(id)?;
        Ok(ffi::mesh_add_triangles(&bytes, vertices, triangles)?.into())
    }

    /// An object's exact geometry decoded for display (curves, surfaces, breps with every
    /// trim loop, meshes, points).
    /// Annotations carry their document description (style sizes, definition points).
    /// A mesh object's (triangle, quad) face counts, as openNURBS stores them.
    pub fn mesh_face_counts(&self, id: Id) -> Result<(u32, u32)> {
        let b = ffi::mesh_face_counts(&self.geometry_archive(id)?)?;
        let u = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Ok((u(0), u(4)))
    }

    /// How many n-gons a mesh object stores; their faces count in `mesh_face_counts` too.
    /// Additive (narwhal_host PolygonCount, #1456).
    pub fn mesh_ngon_count(&self, id: Id) -> Result<u32> {
        let b = ffi::mesh_face_counts(&self.geometry_archive(id)?)?;
        Ok(u32::from_le_bytes([b[8], b[9], b[10], b[11]]))
    }

    /// The exact archive of a mesh object with its n-gon records changed and nothing else:
    /// `add` groups each connected set of two or more faces coplanar within `tolerance`
    /// (and in no n-gon yet) into one n-gon; otherwise every n-gon is removed. Additive
    /// (narwhal_host AddNgonsToMesh / DeleteMeshNgons, #1793, #1794).
    /// Returns the archive and how many n-gons it stores.
    pub fn mesh_ngons_archive(
        &self,
        id: Id,
        add: bool,
        tolerance: f64,
    ) -> Result<(Arc<[u8]>, u32)> {
        let bytes = ffi::mesh_ngons(&self.geometry_archive(id)?, u32::from(add), tolerance)?;
        let b = ffi::mesh_face_counts(&bytes)?;
        Ok((bytes.into(), u32::from_le_bytes([b[8], b[9], b[10], b[11]])))
    }

    /// The exact archive of a mesh object with some of its quads cut in two: each `cuts` row
    /// names a quad's face index and its two triangles, as corner numbers 0 to 3. The first
    /// triangle takes the quad's place, the second goes to the end of the face list and into
    /// the quad's n-gon. Vertices, normals, colours and texture data stay. Additive
    /// (TriangulateMesh).
    pub fn split_quads_archive(&self, id: Id, cuts: &[(u32, [[u8; 3]; 2])]) -> Result<Arc<[u8]>> {
        let rows: Vec<[u32; 7]> = cuts
            .iter()
            .map(|(face, [a, b])| {
                let [a, b] = [a.map(u32::from), b.map(u32::from)];
                [*face, a[0], a[1], a[2], b[0], b[1], b[2]]
            })
            .collect();
        Ok(ffi::mesh_split_quads(&self.geometry_archive(id)?, &rows)?.into())
    }

    pub fn display(&self, id: Id) -> Result<display::DisplayGeometry> {
        let mut d = display::decode(&self.geometry_archive(id)?)?;
        if let display::DisplayGeometry::Annotation(a) = &mut d {
            if a.kind != display::AnnotationKind::TextDot {
                a.info = self.annotation_info(id).ok().map(Box::new);
            }
        }
        Ok(d)
    }

    /// The object with one geometry user string set (`Some`) or removed (`None`).
    pub fn with_geometry_user_string(
        &self,
        id: Id,
        key: &str,
        value: Option<&str>,
    ) -> Result<Object> {
        let mut out = self
            .objects
            .get(&id)
            .ok_or_else(|| Error::new("no such object"))?
            .clone();
        out.geometry =
            geometry_from(ffi::set_user_string(&self.geometry_archive(id)?, key, value)?.into())?;
        Ok(out)
    }

    /// The exact archive of an open brep object with every face's orientation reversed
    /// (`ON_Brep::Flip`). A closed brep is refused: its faces cannot point inward.
    /// Additive (narwhal_host Dir / Flip).
    pub fn flipped_brep_archive(&self, id: Id) -> Result<Arc<[u8]>> {
        let bytes = self.geometry_archive(id)?;
        let info = codec::parse_geometry_info(&ffi::geometry_info(&bytes)?)?;
        if info.class != "ON_Brep" {
            return Err(Error::new("not a brep"));
        }
        if info.brep_solid {
            return Err(Error::new(
                "is a closed solid -- closed solids cannot be flipped inward",
            ));
        }
        Ok(ffi::flip(&bytes)?.into())
    }

    /// A one-face brep archive with its face's parameters changed exactly: U and V swapped
    /// (`swap`) first, then U and / or V reversed (`ON_BrepFace::Transpose` / `Reverse`,
    /// trims following). An open brep's normal turns with each change, as a surface's
    /// does; a closed one stays outward. Additive (narwhal_host Dir UReverse / VReverse /
    /// SwapUV).
    pub fn brep_face_params_archive(
        bytes: &[u8],
        swap: bool,
        u: bool,
        v: bool,
    ) -> Result<Arc<[u8]>> {
        let ops = u32::from(swap) | u32::from(u) << 1 | u32::from(v) << 2;
        Ok(ffi::brep_face_params(bytes, ops)?.into())
    }

    /// A mesh object's vertices and faces (a triangle repeats its last index), as stored.
    /// Additive (narwhal_host UnifyMeshNormals, #1224).
    pub fn mesh_faces(&self, id: Id) -> Result<MeshFaces> {
        codec::parse_mesh_faces(&ffi::mesh_faces(&self.geometry_archive(id)?)?)
    }

    /// The exact archive of a mesh object with the faces flagged in `turn` (one flag per
    /// face) running the other way round. Vertices, colours, texture data and the face
    /// count stay; stored vertex normals follow the faces. Additive (UnifyMeshNormals).
    pub fn turned_mesh_archive(&self, id: Id, turn: &[bool]) -> Result<Arc<[u8]>> {
        let flags: Vec<u8> = turn.iter().map(|t| u8::from(*t)).collect();
        Ok(ffi::mesh_turn_faces(&self.geometry_archive(id)?, &flags)?.into())
    }

    /// The exact archive of a mesh object with its faces replaced by `faces` (on its own
    /// vertices; a triangle repeats its last index) and the vertices no face uses removed
    /// with their data. A mesh with n-gons is refused. Additive (narwhal_host mesh commands).
    pub fn mesh_archive_with_faces(&self, id: Id, faces: &[[u32; 4]]) -> Result<Arc<[u8]>> {
        Ok(ffi::mesh_set_faces(&self.geometry_archive(id)?, faces)?.into())
    }

    /// The exact archive of a mesh object with its vertices moved to `points` (one per
    /// vertex, in order). Faces, normals, colours, texture data, n-gons and user text stay.
    /// Additive (narwhal_host AlignVertices, #1518).
    pub fn mesh_archive_with_vertices(&self, id: Id, points: &[[f64; 3]]) -> Result<Arc<[u8]>> {
        Ok(ffi::mesh_move_vertices(&self.geometry_archive(id)?, points)?.into())
    }

    /// [`Self::mesh_archive_with_vertices`] with the face and vertex normals recomputed, for
    /// vertices that did not move alike. Additive (narwhal_host FlowAlongSrf, #94).
    pub fn mesh_archive_deformed(&self, id: Id, points: &[[f64; 3]]) -> Result<Arc<[u8]>> {
        let moved = ffi::mesh_move_vertices(&self.geometry_archive(id)?, points)?;
        let b = ffi::mesh_rebuild_normals(&moved)?;
        Ok(match b.split_first() {
            Some((1, rest)) => rest.into(),
            _ => moved.into(),
        })
    }

    /// The exact archive of a mesh object with its face and vertex normals recomputed from
    /// its faces, or `None` when the stored vertex normals agree already. Additive
    /// (narwhal_host RebuildMeshNormals).
    pub fn mesh_archive_with_rebuilt_normals(&self, id: Id) -> Result<Option<Arc<[u8]>>> {
        let b = ffi::mesh_rebuild_normals(&self.geometry_archive(id)?)?;
        Ok(match b.split_first() {
            Some((1, rest)) => Some(rest.into()),
            _ => None,
        })
    }

    /// The exact archive of a mesh object with texture coordinates (unless
    /// `keep_texture`), vertex colours (unless `keep_colours`), surface parameters and
    /// curvatures removed and its face and vertex normals recomputed; vertices and faces
    /// stay. `None` when nothing would change. Additive (narwhal_host RebuildMesh, #1591).
    pub fn mesh_archive_rebuilt(
        &self,
        id: Id,
        keep_texture: bool,
        keep_colours: bool,
    ) -> Result<Option<Arc<[u8]>>> {
        let keep = u32::from(keep_texture) | u32::from(keep_colours) << 1;
        let b = ffi::mesh_rebuild(&self.geometry_archive(id)?, keep)?;
        Ok(match b.split_first() {
            Some((1, rest)) => Some(rest.into()),
            _ => None,
        })
    }

    /// Whether SubD object `id` is closed: its active level is a closed oriented manifold
    /// (openNURBS `ON_SubD::IsSolid`). An object that is no SubD is an error. Read-only
    /// (narwhal_host SelOpenSubD / SelClosedSubD, #1923, #1924).
    pub fn subd_is_solid(&self, id: Id) -> Result<bool> {
        match ffi::subd_is_solid(&self.geometry_archive(id)?)?.as_slice() {
            [b] => Ok(*b == 1),
            _ => Err(Error::new("unreadable SubD closure")),
        }
    }

    /// The object without its face colours: a brep's or SubD's, or a mesh's vertex
    /// colours where every face has a single one. Geometry, attributes and user strings
    /// stay. Additive (narwhal_host RemovePerFaceColors, #1795).
    pub fn without_face_colors(&self, id: Id) -> Result<FaceColors> {
        let object = (self.objects.get(&id)).ok_or_else(|| Error::new("no such object"))?;
        let b = ffi::remove_face_colors(&self.geometry_archive(id)?)?;
        Ok(match b.split_first() {
            Some((0, _)) => FaceColors::None,
            Some((1, rest)) if rest.len() > 4 => {
                let (count, archive) = rest.split_at(4);
                let mut object = object.clone();
                object.geometry = geometry_from(archive.into())?;
                FaceColors::Removed {
                    faces: u32::from_le_bytes(count.try_into().expect("four bytes")),
                    object: Box::new(object),
                }
            }
            Some((2, _)) => FaceColors::Blended,
            _ => return Err(Error::new("unreadable face colours")),
        })
    }

    /// The exact archive of a mesh object with a vertex added at `(1 - t) a + t b` of its
    /// vertices `a` and `b` (its normal, colour and texture data interpolated; index = the
    /// old vertex count) and its faces replaced by `faces`, which use it. Additive
    /// (narwhal_host SplitMeshEdge, #1592).
    pub fn mesh_archive_with_edge_vertex(
        &self,
        id: Id,
        edge: [u32; 2],
        t: f64,
        faces: &[[u32; 4]],
    ) -> Result<Arc<[u8]>> {
        let ends = [(edge[0], 1.0 - t), (edge[1], t)];
        let more = ffi::mesh_add_vertex(&self.geometry_archive(id)?, &ends)?;
        Ok(ffi::mesh_set_faces(&more, faces)?.into())
    }

    /// The same with the vertex at `weights` of the vertices `corners` of a face (a weight of 0
    /// leaves its corner out). Additive (narwhal_host InsertPoint, #1789).
    pub fn mesh_archive_with_vertex(
        &self,
        id: Id,
        corners: [u32; 3],
        weights: [f64; 3],
        faces: &[[u32; 4]],
    ) -> Result<Arc<[u8]>> {
        let at: Vec<(u32, f64)> = corners
            .into_iter()
            .zip(weights)
            .filter(|(_, w)| *w != 0.0)
            .collect();
        let more = ffi::mesh_add_vertex(&self.geometry_archive(id)?, &at)?;
        Ok(ffi::mesh_set_faces(&more, faces)?.into())
    }

    /// The exact archive of a mesh object with vertices added at `points`, each inside a
    /// triangle of three of its vertices (`corners`) with these `shares` in it (its normal,
    /// colour and texture data mixed in them; indices from the old vertex count on), then its
    /// faces replaced by `faces`, which use them (unused vertices removed). A mesh with
    /// n-gons is refused. Additive (narwhal_host MeshTrim, #1744).
    pub fn mesh_archive_cut(
        &self,
        id: Id,
        corners: &[[u32; 3]],
        shares: &[[f64; 3]],
        points: &[[f64; 3]],
        faces: &[[u32; 4]],
    ) -> Result<Arc<[u8]>> {
        let bytes = self.geometry_archive(id)?;
        let more = ffi::mesh_add_inner_vertices(&bytes, corners, shares, points)?;
        Ok(ffi::mesh_set_faces(&more, faces)?.into())
    }

    /// The exact archive of a mesh object with its vertices moved to `points` (one per
    /// vertex), then its faces replaced by `faces` (unused vertices removed) and its
    /// normals recomputed. Additive (narwhal_host CollapseMeshFace, WeldEdge).
    pub fn mesh_archive_merged(
        &self,
        id: Id,
        points: &[[f64; 3]],
        faces: &[[u32; 4]],
    ) -> Result<Arc<[u8]>> {
        let moved = ffi::mesh_move_vertices(&self.geometry_archive(id)?, points)?;
        rebuilt_normals(ffi::mesh_set_faces(&moved, faces)?)
    }

    /// The exact archive of a mesh object with a copy of vertex `copies[i]` appended for
    /// each `i` (all its data) and its faces replaced by `faces`, which use them; its
    /// normals recomputed when `normals`, else kept as copied. Additive (narwhal_host
    /// Unweld).
    pub fn mesh_archive_unwelded(
        &self,
        id: Id,
        copies: &[u32],
        faces: &[[u32; 4]],
        normals: bool,
    ) -> Result<Arc<[u8]>> {
        let more = ffi::mesh_copy_vertices(&self.geometry_archive(id)?, copies)?;
        let out = ffi::mesh_set_faces(&more, faces)?;
        if normals {
            rebuilt_normals(out)
        } else {
            Ok(out.into())
        }
    }

    /// The exact archive of a mesh object offset to `points`, its normals recomputed. With
    /// `shell`, a copy of every vertex (all its data) is appended first, so `points` names
    /// twice as many places, and the faces become `shell`. Additive (narwhal_host
    /// OffsetMesh, #1742).
    pub fn mesh_archive_offset(
        &self,
        id: Id,
        points: &[[f64; 3]],
        shell: Option<&[[u32; 4]]>,
    ) -> Result<Arc<[u8]>> {
        let bytes = self.geometry_archive(id)?;
        let Some(faces) = shell else {
            return rebuilt_normals(ffi::mesh_move_vertices(&bytes, points)?);
        };
        let copies: Vec<u32> = (0..points.len() as u32 / 2).collect();
        let two = ffi::mesh_copy_vertices(&bytes, &copies)?;
        rebuilt_normals(ffi::mesh_set_faces(
            &ffi::mesh_move_vertices(&two, points)?,
            faces,
        )?)
    }

    /// The exact archives of a mesh object cut into `count` meshes, `piece` naming the one
    /// each face goes to. Faces and vertices keep their order and place, with their normals,
    /// colours, texture data and n-gons; the geometry's user text goes to every piece. A
    /// vertex cannot belong to two pieces. Additive (SplitDisjointMesh, #1386).
    pub fn mesh_piece_archives(&self, id: Id, piece: &[u32], count: u32) -> Result<Vec<Arc<[u8]>>> {
        codec::parse_mesh_pieces(&ffi::mesh_pieces(
            &self.geometry_archive(id)?,
            piece,
            count,
        )?)
    }

    /// `object` (possibly not in the document) with a closed brep's faces pointing outward:
    /// flipped when a reflection left them inward. Additive (host_automation mirror).
    pub fn object_oriented_outward(&self, object: &Object) -> Result<Object> {
        let bytes = match &object.geometry.payload {
            Payload::Archive(b) => b.clone(),
            Payload::Source => self.geometry_archive(object.id)?,
        };
        let mut out = object.clone();
        let info = codec::parse_geometry_info(&ffi::geometry_info(&bytes)?)?;
        if info.class == "ON_Brep" && info.brep_solid && brep_signed_volume(&bytes)? < 0.0 {
            out.geometry = geometry_from(ffi::flip(&bytes)?.into())?;
        }
        Ok(out)
    }

    /// `object` (possibly not yet in the document) with one geometry user string set or
    /// removed. Additive (host_automation's NarwhalAI tags on new objects).
    pub fn object_with_geometry_user_string(
        &self,
        object: &Object,
        key: &str,
        value: Option<&str>,
    ) -> Result<Object> {
        let bytes = match &object.geometry.payload {
            Payload::Archive(b) => b.clone(),
            Payload::Source => self.geometry_archive(object.id)?,
        };
        let mut out = object.clone();
        out.geometry = geometry_from(ffi::set_user_string(&bytes, key, value)?.into())?;
        Ok(out)
    }

    /// `object`, whose geometry was made anew for `source` (the same object edited, or its
    /// copy), with the user text on `source`'s geometry. Only the user's own entries: recipe,
    /// master and identity belong to the geometry they were written for.
    pub fn with_geometry_user_text_of(&self, object: Object, source: &Object) -> Result<Object> {
        use narwhal_pure_core::user_text_policy::should_preserve_on_geometry_clone;
        let texts = source.geometry.user_strings.iter();
        let mut texts = texts
            .filter(|(k, _)| should_preserve_on_geometry_clone(k))
            .peekable();
        if texts.peek().is_none() {
            return Ok(object);
        }
        let mut bytes = match &object.geometry.payload {
            Payload::Archive(b) => b.clone(),
            Payload::Source => self.geometry_archive(object.id)?,
        };
        for (key, value) in texts {
            bytes = ffi::set_user_string(&bytes, key, Some(value))?.into();
        }
        let mut out = object;
        out.geometry = geometry_from(bytes)?;
        Ok(out)
    }

    // ---- selection -------------------------------------------------------------------
    pub fn selection(&self) -> &BTreeSet<Id> {
        &self.selection
    }
    pub fn select(&mut self, id: Id, on: bool) -> bool {
        if on {
            self.objects.contains_key(&id) && self.selection.insert(id)
        } else {
            self.selection.remove(&id)
        }
    }
    pub fn select_all(&mut self) {
        self.selection = self.order.iter().copied().collect();
    }
    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    // ---- history ---------------------------------------------------------------------
    /// Begin one command. Commit records one Undo record; cancel or drop records nothing.
    pub fn begin(&mut self, name: &str) -> Transaction<'_> {
        Transaction::new(self, name)
    }
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }
    pub fn undo_name(&self) -> Option<&str> {
        self.history.undo_name()
    }
    pub fn redo_name(&self) -> Option<&str> {
        self.history.redo_name()
    }
    /// The Undo records oldest first and the Redo records in the order Redo applies them, each
    /// as (stable edit-state ID, name). The IDs are unique per document and survive other edits.
    pub fn history_steps(&self) -> HistorySteps<'_> {
        self.history.steps()
    }
    pub fn undo_count(&self) -> usize {
        self.history.undo_len()
    }
    pub fn redo_count(&self) -> usize {
        self.history.redo_len()
    }
    /// ClearUndo: drops the whole Undo/Redo history, document untouched; returns the
    /// `(undo, redo)` record counts dropped.
    pub fn clear_history(&mut self) -> (usize, usize) {
        self.history.clear()
    }
    pub fn undo(&mut self) -> Result<String> {
        history::undo(self)
    }
    pub fn redo(&mut self) -> Result<String> {
        history::redo(self)
    }
    /// Conservative budget for retained Undo AND Redo; purges oldest reachable steps.
    pub fn set_undo_memory_budget(&mut self, bytes: usize) {
        self.history.set_budget(bytes);
    }
    pub fn history_usage(&self) -> HistoryUsage {
        self.history.usage()
    }
    /// One aggregated notice since the previous call (does not create an edit).
    pub fn take_history_purge_notice(&mut self) -> Option<PurgeNotice> {
        self.history.take_notice()
    }
    pub fn set_undo_limit(&mut self, records: usize) {
        self.history.set_limit(records);
    }
}

/// The exact archive of a surface as it is shown.
fn surface_archive(surface: &display::NurbsSurface) -> Result<Arc<[u8]>> {
    let cv: Vec<f64> = if surface.rational {
        surface.cvs.clone()
    } else {
        surface
            .cvs
            .chunks_exact(4)
            .flat_map(|h| [h[0], h[1], h[2]])
            .collect()
    };
    build::nurbs_surface(
        surface.rational,
        surface.order.map(|o| o as i32),
        surface.count.map(|c| c as i32),
        &cv,
        &surface.knots[0],
        &surface.knots[1],
    )
}

pub(crate) fn geometry_from(bytes: Arc<[u8]>) -> Result<Geometry> {
    let info = codec::parse_geometry_info(&ffi::geometry_info(&bytes)?)?;
    Ok(Geometry {
        class: info.class,
        user_strings: info.user_strings,
        payload: Payload::Archive(bytes),
        instance: info.instance,
    })
}

/// Geometry payloads to write instead of the document's, by object id.
pub(crate) type Overrides = HashMap<Id, Arc<[u8]>>;

/// Exact geometry builders (openNURBS objects, archived).
pub mod build {
    /// A point cloud's contents, exactly as stored.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PointCloudParts {
        pub points: Vec<[f64; 3]>,
        /// One (r, g, b) per point, when the cloud has colours.
        pub colors: Option<Vec<[u8; 3]>>,
        /// One normal per point, when the cloud has normals.
        pub normals: Option<Vec<[f64; 3]>>,
    }
    use super::{ffi, Error, Result};
    use std::sync::Arc;
    /// A NURBS curve: `cv` holds `count` points of `dim` (+1 weight when rational,
    /// homogeneous as openNURBS stores them); `knots` has order+count-2 values.
    pub fn nurbs_curve(
        dim: i32,
        rational: bool,
        order: i32,
        count: i32,
        cv: &[f64],
        knots: &[f64],
    ) -> Result<Arc<[u8]>> {
        let stride = (dim + rational as i32) as usize;
        if order < 2
            || count < order
            || cv.len() != stride * count as usize
            || knots.len() != (order + count - 2) as usize
        {
            return Err(Error::new("NURBS curve data has the wrong size"));
        }
        Ok(ffi::nurbs_curve(dim, rational, order, count, cv, knots)?.into())
    }
    /// A 3-D NURBS surface; `cv` is u-major (`cv[(i*count_v + j)*stride]`).
    pub fn nurbs_surface(
        rational: bool,
        order: [i32; 2],
        count: [i32; 2],
        cv: &[f64],
        knots_u: &[f64],
        knots_v: &[f64],
    ) -> Result<Arc<[u8]>> {
        let stride = 3 + rational as usize;
        if order.iter().any(|o| *o < 2)
            || count[0] < order[0]
            || count[1] < order[1]
            || cv.len() != stride * (count[0] * count[1]) as usize
            || knots_u.len() != (order[0] + count[0] - 2) as usize
            || knots_v.len() != (order[1] + count[1] - 2) as usize
        {
            return Err(Error::new("NURBS surface data has the wrong size"));
        }
        Ok(ffi::nurbs_surface(rational, order, count, cv, knots_u, knots_v)?.into())
    }
    /// An exact polycurve (ON_PolyCurve) of curve segment archives in order, each kept
    /// as it is; every segment must start where the previous one ends.
    pub fn poly_curve(segments: &[&[u8]]) -> Result<Arc<[u8]>> {
        if segments.len() < 2 {
            return Err(Error::new("a polycurve needs at least two segments"));
        }
        let mut plan = (segments.len() as u32).to_le_bytes().to_vec();
        for c in segments {
            plan.extend_from_slice(&(c.len() as u32).to_le_bytes());
            plan.extend_from_slice(c);
        }
        Ok(ffi::build_poly_curve(&plan)?.into())
    }
    /// A mesh object (ON_Mesh): `faces` holds four indices per face and a
    /// triangle repeats its last index (`[a, b, c, c]`), as `ffi::build_mesh`
    /// archives it. Vertices are stored single-precision, as openNURBS does.
    pub fn mesh(vertices: &[[f64; 3]], faces: &[[u32; 4]]) -> Result<Arc<[u8]>> {
        if vertices.is_empty() || faces.is_empty() {
            return Err(Error::new("a mesh needs vertices and faces"));
        }
        if vertices.iter().flatten().any(|v| !v.is_finite()) {
            return Err(Error::new("a mesh needs finite coordinates"));
        }
        let count = vertices.len() as u32;
        if faces.iter().flatten().any(|&i| i >= count) {
            return Err(Error::new("a mesh face names a missing vertex"));
        }
        let flat: Vec<f64> = vertices.iter().flatten().copied().collect();
        let quads: Vec<u32> = faces.iter().flatten().copied().collect();
        Ok(ffi::build_mesh(&flat, &quads)?.into())
    }
    /// The same with face and vertex normals computed from the faces and stored. Additive
    /// (narwhal_host MeshPolyline and MeshTorus).
    /// The mesh archive `mesh` with one vertex colour per vertex (`rgb`, vertex order).
    pub fn mesh_with_vertex_colors(mesh: &[u8], rgb: &[[u8; 3]]) -> Result<Arc<[u8]>> {
        Ok(ffi::mesh_set_colors(mesh, rgb)?.into())
    }
    /// The vertex colours of the mesh archive `mesh` (none: empty).
    pub fn mesh_vertex_colors(mesh: &[u8]) -> Result<Vec<[u8; 3]>> {
        let b = ffi::mesh_colors(mesh)?;
        Ok(b.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect())
    }
    pub fn mesh_with_vertex_normals(
        vertices: &[[f64; 3]],
        faces: &[[u32; 4]],
    ) -> Result<Arc<[u8]>> {
        let plain = mesh(vertices, faces)?;
        let b = ffi::mesh_rebuild_normals(&plain)?;
        // A leading 1 announces the changed archive.
        Ok(match b.split_first() {
            Some((1, rest)) => rest.into(),
            _ => plain,
        })
    }
    /// The openNURBS version the archives are written with (`ON::Version()`), as a
    /// standalone object encoding records it beside the bytes.
    pub fn opennurbs_version() -> Result<i32> {
        ffi::opennurbs_version()
    }
    /// An object archive under a row-major affine `m`, exactly (openNURBS's own
    /// transform; a non-similarity goes through the exact NURBS form first).
    pub fn transformed(bytes: &[u8], m: &[f64; 16]) -> Result<Arc<[u8]>> {
        Ok(ffi::transform(bytes, m)?.into())
    }
    /// An object archive with one geometry user string set (`Some`) or removed.
    pub fn with_user_string(bytes: &[u8], key: &str, value: Option<&str>) -> Result<Arc<[u8]>> {
        Ok(ffi::set_user_string(bytes, key, value)?.into())
    }
    /// A point object (ON_Point).
    pub fn point(p: [f64; 3]) -> Result<Arc<[u8]>> {
        if p.iter().any(|v| !v.is_finite()) {
            return Err(Error::new("a point needs finite coordinates"));
        }
        Ok(ffi::build_point(&p)?.into())
    }
    /// A point cloud (ON_PointCloud): its points, exactly, with optional per-point
    /// colours (r, g, b) and normals, each one per point.
    pub fn point_cloud(
        points: &[[f64; 3]],
        colors: Option<&[[u8; 3]]>,
        normals: Option<&[[f64; 3]]>,
    ) -> Result<Arc<[u8]>> {
        if points.is_empty() {
            return Err(Error::new("a point cloud needs at least one point"));
        }
        if points.iter().flatten().any(|v| !v.is_finite()) {
            return Err(Error::new("a point cloud needs finite coordinates"));
        }
        if colors.is_some_and(|c| c.len() != points.len())
            || normals.is_some_and(|n| n.len() != points.len())
        {
            return Err(Error::new(
                "a point cloud needs one colour and normal per point",
            ));
        }
        let flat: Vec<f64> = points.iter().flatten().copied().collect();
        let rgb: Option<Vec<u8>> = colors.map(|c| c.iter().flatten().copied().collect());
        let nrm: Option<Vec<f64>> = normals.map(|n| n.iter().flatten().copied().collect());
        Ok(ffi::build_point_cloud(&flat, rgb.as_deref(), nrm.as_deref())?.into())
    }
    /// A point cloud archive's contents (see [`PointCloudParts`]).
    pub fn point_cloud_parts(bytes: &[u8]) -> Result<PointCloudParts> {
        cloud_parts(&ffi::point_cloud_parts(bytes)?)
    }
    /// A mesh archive's vertices as cloud parts: every vertex exactly, with its vertex
    /// colours and normals when the mesh has one per vertex (PointCloud from a mesh).
    pub fn mesh_point_parts(bytes: &[u8]) -> Result<PointCloudParts> {
        cloud_parts(&ffi::mesh_point_parts(bytes)?)
    }
    fn cloud_parts(b: &[u8]) -> Result<PointCloudParts> {
        let bad = || Error::new("the point cloud contents could not be read");
        let n = u32::from_le_bytes(b.get(..4).ok_or_else(bad)?.try_into().unwrap()) as usize;
        let (hc, hn) = (
            *b.get(4).ok_or_else(bad)? == 1,
            *b.get(5).ok_or_else(bad)? == 1,
        );
        let need = 6 + n * 24 + if hc { n * 3 } else { 0 } + if hn { n * 24 } else { 0 };
        if b.len() != need {
            return Err(bad());
        }
        let f = |at: usize| f64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let p3 = |at: usize| [f(at), f(at + 8), f(at + 16)];
        let points = (0..n).map(|i| p3(6 + 24 * i)).collect();
        let mut at = 6 + 24 * n;
        let colors = hc.then(|| {
            let c = (0..n)
                .map(|i| [b[at + 3 * i], b[at + 3 * i + 1], b[at + 3 * i + 2]])
                .collect();
            at += 3 * n;
            c
        });
        let normals = hn.then(|| (0..n).map(|i| p3(at + 24 * i)).collect());
        Ok(PointCloudParts {
            points,
            colors,
            normals,
        })
    }
    /// An exact box brep (6 planar faces) from its 8 corners in openNURBS ON_BrepBox order:
    /// bottom face counter-clockwise, then the top face above it.
    pub fn brep_box(corners: [[f64; 3]; 8]) -> Result<Arc<[u8]>> {
        let flat: Vec<f64> = corners.iter().flatten().copied().collect();
        Ok(ffi::build_box(&flat.try_into().unwrap())?.into())
    }
    /// A brep of one untrimmed face on an exact surface archive.
    pub fn brep_from_surface(surface: &[u8]) -> Result<Arc<[u8]>> {
        Ok(ffi::build_surface_brep(surface)?.into())
    }
    /// A brep of NURBS faces joined along shared edges, from its "ONBREP 1" description
    /// (native/brep_writer/README.md). What openNURBS finds invalid is an error.
    pub fn brep_from_description(text: &str) -> Result<Arc<[u8]>> {
        Ok(ffi::brep_from_description(text)?.into())
    }
    /// A planar brep face bounded by `outer` (a closed planar curve archive) with `holes`
    /// (closed curves in the same plane). Edges and trims stay exact curves.
    pub fn planar_face(outer: &[u8], holes: &[&[u8]]) -> Result<Arc<[u8]>> {
        Ok(ffi::build_planar_face(&profile_plan(outer, holes))?.into())
    }

    /// A capped extrusion along +Z by `height` of a closed outer profile in the world XY
    /// plane with closed holes: an exact closed brep (planar caps trimmed by the profiles).
    pub fn extrusion(outer: &[u8], holes: &[&[u8]], height: f64) -> Result<Arc<[u8]>> {
        Ok(ffi::build_extrusion(&profile_plan(outer, holes), height)?.into())
    }

    fn profile_plan(outer: &[u8], holes: &[&[u8]]) -> Vec<u8> {
        let mut plan = Vec::new();
        plan.extend_from_slice(&(1 + holes.len() as u32).to_le_bytes());
        for c in std::iter::once(outer).chain(holes.iter().copied()) {
            plan.extend_from_slice(&(c.len() as u32).to_le_bytes());
            plan.extend_from_slice(c);
        }
        plan
    }
}

/// Test support: openNURBS-built fixtures and comparison records.
pub mod testing {
    use super::{ffi, Error, Id, Result};
    use std::collections::BTreeMap;
    use std::path::Path;
    /// Write the corpus-style fixture `.3dm` (layers, curves, surface, breps, user strings,
    /// recipe and master keys).
    pub fn write_fixture(path: &Path) -> Result<()> {
        ffi::write_fixture(path)
    }
    /// Set (Some) or remove (None) a reserved document text as one Undo step, as an edit
    /// made by another application would leave it (corrupt-metadata tests).
    pub fn set_reserved_text(
        doc: &mut super::Document,
        key: &str,
        value: Option<&str>,
    ) -> Result<()> {
        let mut t = doc.begin("Reserved text");
        t.set_reserved_text(key, value)?;
        t.commit();
        Ok(())
    }
    /// openNURBS IsValid of a standalone object archive (an `ON_Write3dmBufferArchive`
    /// WriteObject buffer, version 60): `None` when valid, else openNURBS' reason.
    pub fn geometry_invalid_reason(bytes: &[u8]) -> Result<Option<String>> {
        let v = ffi::geometry_validity(bytes)?;
        Ok(if v.first() == Some(&b'0') {
            None
        } else {
            Some(
                String::from_utf8_lossy(&v[1.min(v.len())..])
                    .trim()
                    .to_owned(),
            )
        })
    }
    /// ImportAnnotationStyles' fixture: styles Mech, Shop, Default, Blocks (a block for its
    /// arrow) and a child of Mech, in inches or millimetres.
    pub fn write_styles_fixture(path: &Path, inches: bool) -> Result<()> {
        ffi::write_styles_fixture(path, inches)
    }
    /// Dimension style `name` of a `.3dm` in words, with settings the document does not model.
    pub fn dim_style_in_words(path: &Path, name: &str) -> Result<String> {
        let words = ffi::dim_style_in_words(path, name)?;
        Ok(String::from_utf8_lossy(&words).into_owned())
    }
    /// Layout pages' fixture: Sheet A with a line on it, Sheet B, and a model viewport Top.
    pub fn write_layout_fixture(path: &Path) -> Result<()> {
        ffi::write_layout_fixture(path)
    }
    /// The viewport table of a `.3dm`, one view a line: "model Top" or a page in words.
    pub fn view_table(path: &Path) -> Result<Vec<String>> {
        let words = ffi::view_table(path)?;
        let words = String::from_utf8_lossy(&words).into_owned();
        Ok(words.lines().map(str::to_string).collect())
    }
    /// Write the structures fixture `.3dm`: a material, groups, hidden and locked objects,
    /// a nested block with instances, and text, a linear dimension, a leader and a text dot.
    pub fn write_structures_fixture(path: &Path) -> Result<()> {
        ffi::write_structures_fixture(path)
    }
    /// Write a `.3dm` in `units` holding one 10 long line on the X axis whose object
    /// linetype "Dash1" is 1 line, 1 space (AlwaysModelDistances `model_distances`), with
    /// model space linetype scale `scale`.
    pub fn write_linetype_fixture(
        path: &Path,
        units: u32,
        model_distances: bool,
        scale: f64,
    ) -> Result<()> {
        ffi::write_linetype_fixture(path, units, model_distances, scale)
    }
    /// Write a `.3dm` holding one centermark (ON_Centermark) and one line (#1937).
    pub fn write_centermark_fixture(path: &Path) -> Result<()> {
        ffi::write_centermark_fixture(path)
    }
    /// Write the Purge fixture `.3dm` (#67): used and unused dimension styles, hatch
    /// patterns, groups and embedded files (cpp/purge_fixture.inc).
    pub fn write_purge_fixture(path: &Path) -> Result<()> {
        ffi::write_purge_fixture(path)
    }
    /// Models for annotation bundles; `which` is listed in cpp/annotation_bundle_fixture.inc.
    pub fn write_bundle_fixture(path: &Path, which: i32) -> Result<()> {
        ffi::write_bundle_fixture(path, which)
    }
    /// The annotations and dimension styles of a file, read through openNURBS' own model.
    pub fn bundle_in_words(path: &Path) -> Result<String> {
        Ok(String::from_utf8_lossy(&ffi::bundle_in_words(path)?).into_owned())
    }
    /// Runs `work` on another thread while openNURBS is kept busy, calls `meanwhile` once
    /// `work` waits for it, and gives the result of `work`.
    pub fn while_opennurbs_waits<T: Send>(
        work: impl FnOnce() -> T + Send,
        meanwhile: impl FnOnce(),
    ) -> T {
        std::thread::scope(|scope| {
            let (worker, waiting) = ffi::locked(|| {
                let before = ffi::waiting();
                let worker = scope.spawn(work);
                let start = std::time::Instant::now();
                while ffi::waiting() == before && start.elapsed().as_secs() < 30 {
                    std::thread::yield_now();
                }
                let waiting = ffi::waiting() != before;
                meanwhile();
                (worker, waiting)
            });
            assert!(waiting, "the work never came to openNURBS");
            worker.join().expect("the work panicked")
        })
    }
    /// One object archive with its checksums made right for the bytes as they are.
    pub fn fix_checksums(archive: &[u8]) -> Result<Vec<u8>> {
        ffi::fix_checksums(archive)
    }
    /// The bytes [`super::Document::save_3dm_copy`] would write to `path`, without writing
    /// them: the necessary work of a save, for timing (#1263).
    pub fn save_bytes(doc: &super::Document, path: &Path) -> Result<Vec<u8>> {
        let (overrides, _) = doc.save_overrides(false)?;
        let plan = super::codec::save_plan(doc, &overrides);
        doc.native.testing_save_bytes(&plan, path)
    }
    /// As on a full disk: `run` with no more than `bytes` of each save getting into its file.
    pub fn with_write_limit<T>(bytes: usize, run: impl FnOnce() -> T) -> T {
        ffi::testing_write_limit(bytes);
        let out = run();
        ffi::testing_write_limit(usize::MAX);
        out
    }
    /// The reference re-save: openNURBS reads `src` into a fresh model and writes it to
    /// `dst` as version 8, nothing else. An unedited host save must equal it.
    pub fn reference_resave(src: &Path, dst: &Path) -> Result<()> {
        ffi::reference_resave(src, dst)
    }
    /// Write a `.3dm` holding one line inside `levels` nested poly-curves.
    pub fn write_nested_fixture(path: &Path, levels: u16) -> Result<()> {
        ffi::write_nested_fixture(path, levels)
    }
    /// Whether openNURBS reads `levels` nested XML nodes (else they are refused).
    pub fn reads_nested_xml(levels: u16) -> Result<bool> {
        ffi::reads_nested_xml(levels)
    }
    /// Write the audit fixture `.3dm`: a valid line (tag 1), an invalid NURBS curve (tag 2)
    /// and an instance of a missing block definition (tag 3).
    pub fn write_audit_fixture(path: &Path) -> Result<()> {
        ffi::write_audit_fixture(path)
    }
    /// A capped cylinder on an ON_RevSurface whose angle parameter spans `t` (and is
    /// optionally transposed): exercises the exact revolution parameter map.
    pub fn revolution_cylinder(
        radius: f64,
        height: f64,
        t: [f64; 2],
        transposed: bool,
    ) -> Result<std::sync::Arc<[u8]>> {
        Ok(ffi::testing_cylinder(radius, height, t, transposed)?.into())
    }
    /// A brep whose surfaces reach further than its trims: each made longer exactly by `by`
    /// times its size on all four sides, where it can.
    pub fn extended_surfaces(brep: &[u8], by: f64) -> Result<std::sync::Arc<[u8]>> {
        Ok(ffi::testing_extend_surfaces(brep, by)?.into())
    }
    /// What a mesh archive stores besides its vertices and faces.
    #[derive(Clone, Debug, PartialEq)]
    pub struct MeshNormals {
        pub vertices: Vec<[f64; 3]>,
        /// The outline of each n-gon.
        pub ngons: Vec<Vec<u32>>,
    }
    /// A mesh archive with normals computed from its faces and one n-gon made of `faces`.
    pub fn mesh_with_normals(
        mesh: &[u8],
        outline: &[u32],
        faces: &[u32],
    ) -> Result<std::sync::Arc<[u8]>> {
        Ok(ffi::testing_mesh_with_normals(mesh, outline, faces)?.into())
    }
    /// A mesh archive with these vertex normals stored, one per vertex.
    pub fn mesh_set_normals(mesh: &[u8], normals: &[[f64; 3]]) -> Result<std::sync::Arc<[u8]>> {
        Ok(ffi::testing_mesh_set_normals(mesh, normals)?.into())
    }
    /// A mesh archive with single-precision vertices only, as older files store it.
    pub fn mesh_single(mesh: &[u8]) -> Result<std::sync::Arc<[u8]>> {
        Ok(ffi::testing_mesh_single(mesh)?.into())
    }
    /// A brep or mesh archive with these face colours (0xRRGGBB, one per face; `u32::MAX`:
    /// none, breps only). A mesh's face gives its colour to its corners.
    pub fn set_face_colors(archive: &[u8], colors: &[u32]) -> Result<std::sync::Arc<[u8]>> {
        Ok(ffi::testing_set_face_colors(archive, colors)?.into())
    }
    /// The SubD archive of a mesh, its first face coloured 0xFF0000 when `red`.
    pub fn subd(mesh: &[u8], red: bool) -> Result<std::sync::Arc<[u8]>> {
        Ok(ffi::testing_subd(mesh, red)?.into())
    }
    /// The face colours a brep or SubD archive stores, as [`set_face_colors`] takes them.
    pub fn face_colors(brep: &[u8]) -> Result<Vec<u32>> {
        let b = ffi::testing_face_colors(brep)?;
        let word = |c: &[u8]| u32::from_le_bytes(c.try_into().expect("four bytes"));
        Ok(b.chunks_exact(4).map(word).collect())
    }
    /// A mesh archive with the colour (i, 0, 0) and the texture coordinate (i, 2 i) at
    /// vertex i.
    pub fn mesh_painted(mesh: &[u8]) -> Result<std::sync::Arc<[u8]>> {
        Ok(ffi::testing_mesh_painted(mesh)?.into())
    }
    /// The red of the vertex colours and the texture coordinates a mesh archive stores; an
    /// invalid mesh is an error.
    pub fn mesh_paint(mesh: &[u8]) -> Result<(Vec<u32>, Vec<u32>)> {
        super::codec::parse_mesh_paint(&ffi::testing_mesh_paint(mesh)?)
    }
    /// The stored normals and n-gons of a mesh archive.
    pub fn mesh_normals(mesh: &[u8]) -> Result<MeshNormals> {
        super::codec::parse_mesh_normals(&ffi::testing_mesh_normals(mesh)?)
    }
    /// The faces, vertex normals and n-gons (outline, faces) a mesh archive stores.
    #[derive(Clone, Debug, PartialEq)]
    pub struct MeshParts {
        pub faces: Vec<[u32; 4]>,
        pub normals: Vec<[f64; 3]>,
        pub ngons: Vec<(Vec<u32>, Vec<u32>)>,
    }
    /// The stored parts of a mesh archive; an invalid mesh is an error.
    pub fn mesh_parts(mesh: &[u8]) -> Result<MeshParts> {
        super::codec::parse_mesh_parts(&ffi::testing_mesh_parts(mesh)?)
    }
    /// The app's triangulated fallback document object for a master (what
    /// `Document::object_from_master` writes when the exact form is declined).
    pub fn object_from_master_triangulated(
        doc: &super::Document,
        master: super::Master,
        layer: Id,
        recipe: Option<&str>,
    ) -> Result<super::Object> {
        Ok(doc.object_from_master_form(master, layer, recipe, false)?.0)
    }
    /// A master's brep_writer "ONBREP 1" description (occt_backend.brep_description).
    pub fn brep_description(bintools: &[u8]) -> Result<String> {
        super::occt::brep_description(bintools)
    }
    /// The exact document form built from a description, or the reason the app would
    /// record (the helper's message, whitespace-stripped).
    pub fn exact_form_from_description(text: &str) -> std::result::Result<Vec<u8>, String> {
        ffi::brep_from_description(text).map_err(|e| e.message().trim().to_string())
    }
    /// SHA-256 hex of bytes (as the app's master digests).
    pub fn sha256_hex(bytes: &[u8]) -> String {
        crate::narwhal::hex(&crate::narwhal::sha256(bytes))
    }
    /// Canonical per-record comparison stream of a file (settings + every table, keyed by
    /// id; chunk CRCs and userdata copy counters zeroed; properties excluded).
    pub fn records(path: &Path) -> Result<Records> {
        parse_records(&ffi::records(path)?)
    }

    /// A file's comparison records: settings, and every table record keyed by
    /// (openNURBS component type, id).
    #[derive(Debug, PartialEq, Eq)]
    pub struct Records {
        pub settings: Vec<u8>,
        pub tables: BTreeMap<(u32, Id), Vec<u8>>,
    }
    /// openNURBS ON_ModelComponent::Type values used as table keys.
    pub const LAYER: u32 = 5;
    pub const MODEL_GEOMETRY: u32 = 12;

    fn parse_records(b: &[u8]) -> Result<Records> {
        let bad = || Error::new("malformed records");
        let mut at = 0usize;
        let mut take = |n: usize| -> Result<&[u8]> {
            let s = b.get(at..at + n).ok_or_else(bad)?;
            at += n;
            Ok(s)
        };
        if take(4)? != b"NHR1" {
            return Err(bad());
        }
        let u32_of = |s: &[u8]| u32::from_le_bytes(s.try_into().unwrap());
        let n = u32_of(take(4)?) as usize;
        let settings = take(n)?.to_vec();
        let mut tables = BTreeMap::new();
        for _ in 0..16 {
            let kind = u32_of(take(4)?);
            let count = u32_of(take(4)?);
            for _ in 0..count {
                let id = Id(take(16)?.try_into().unwrap());
                let n = u32_of(take(4)?) as usize;
                if tables.insert((kind, id), take(n)?.to_vec()).is_some() {
                    return Err(Error::new("duplicate record key"));
                }
            }
        }
        Ok(Records { settings, tables })
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    /// A preview that cannot be written never fails the save: the save keeps its file and
    /// the reason is reported.
    #[test]
    fn a_failed_preview_is_reported_not_fatal() {
        if !opennurbs_available() {
            return;
        }
        let mut doc = Document::new().unwrap();
        doc.set_preview(1, 1, vec![1, 2, 3, 4], false).unwrap();
        let dir = std::env::temp_dir().join(format!("nhd-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let junk = dir.join("not.3dm");
        std::fs::write(&junk, b"not a 3dm archive at all").unwrap();
        doc.embed_preview(&junk);
        let error = doc.preview_error().map(str::to_owned);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(error.unwrap_or_default().contains("preview image omitted"));
    }
}

#[cfg(all(test, not(has_opennurbs)))]
mod settings_unit_tests {
    use super::*;

    fn empty_test_doc() -> Document {
        let default_layer = Layer {
            id: Id::new_random(),
            name: "Default".into(),
            parent: Id::NIL,
            color: [0, 0, 0, 255],
            visible: true,
            locked: false,
            plot_color: None,
            plot_weight: 0.0,
        };
        Document {
            native: Arc::new(ffi::Model),
            path: None,
            units: UNITS_MILLIMETERS,
            tolerance: 0.01,
            angle_tolerance_radians: 1.0_f64.to_radians(),
            relative_tolerance: 0.01,
            layers: vec![default_layer.clone()],
            order: Vec::new(),
            objects: HashMap::new(),
            base_objects: HashMap::new(),
            base_layers: HashMap::new(),
            groups: Vec::new(),
            base_groups: HashMap::new(),
            materials: Vec::new(),
            embedded: Vec::new(),
            base_materials: HashMap::new(),
            layer_materials: HashMap::new(),
            linetypes: Vec::new(),
            base_linetypes: HashMap::new(),
            layer_linetypes: HashMap::new(),
            linetype_scale: 1.0,
            dim_styles: Vec::new(),
            current_dim_style: Id::NIL,
            hatch_patterns: Vec::new(),
            held: Held::default(),
            base_blocks: std::collections::HashSet::new(),
            blocks: Vec::new(),
            document_text: Vec::new(),
            cplanes: Vec::new(),
            layouts: Vec::new(),
            views: Vec::new(),
            base: SettingsBase {
                document_text: Vec::new(),
                cplanes: Vec::new(),
                layouts: Vec::new(),
                views: Vec::new(),
                layer_materials: HashMap::new(),
                layer_linetypes: HashMap::new(),
                dim_styles: Vec::new(),
                hatch_patterns: Vec::new(),
                current_dim_style: Id::NIL,
                current_layer: default_layer.id,
            },
            current_layer: default_layer.id,
            preview: None,
            preview_error: None,
            selection: BTreeSet::new(),
            history: history::History::new(100),
            revision: 0,
            changed: BTreeSet::new(),
            modified: false,
            saved_state: Some(0),
            contract: None,
            ref_bytes: HashMap::new(),
            app_names: HashMap::new(),
            adopted: HashMap::new(),
            viewport_views: Vec::new(),
        }
    }

    #[test]
    fn tolerances_update_and_undo_atomically_with_zero_change_on_refusal() {
        let mut doc = empty_test_doc();
        assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.01));
        assert!((doc.angle_tolerance_degrees() - 1.0).abs() < 1e-12);
        assert!((doc.relative_tolerance() - 0.01).abs() < 1e-12);

        {
            let mut tx = doc.begin("Bad");
            assert!(tx
                .set_document_settings(None, false, Some(0.0), None, None)
                .is_err());
            assert!(tx
                .set_document_settings(None, false, None, Some(-1.0), None)
                .is_err());
            assert!(tx
                .set_document_settings(None, false, None, None, Some(f64::NAN))
                .is_err());
            assert!(!tx.commit());
        }
        assert_eq!(doc.undo_count(), 0);
        assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.01));

        let mut tx = doc.begin("Tolerances");
        assert_eq!(
            tx.set_document_settings(None, false, Some(0.002), Some(0.5), Some(0.005))
                .unwrap(),
            1.0
        );
        assert!(tx.commit());
        assert_eq!(doc.undo_count(), 1);
        assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.002));
        assert!((doc.angle_tolerance_degrees() - 0.5).abs() < 1e-12);
        assert!((doc.relative_tolerance() - 0.005).abs() < 1e-12);

        doc.undo().unwrap();
        assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.01));
        assert!((doc.angle_tolerance_degrees() - 1.0).abs() < 1e-12);
        assert!((doc.relative_tolerance() - 0.01).abs() < 1e-12);

        doc.redo().unwrap();
        assert_eq!(doc.units(), (UNITS_MILLIMETERS, 0.002));
        assert!((doc.angle_tolerance_degrees() - 0.5).abs() < 1e-12);
        assert!((doc.relative_tolerance() - 0.005).abs() < 1e-12);
    }
}

fn history_set_text(list: &mut Vec<(String, String)>, key: &str, value: Option<&str>) {
    match (list.iter().position(|(k, _)| k == key), value) {
        (Some(i), Some(v)) => list[i].1 = v.to_owned(),
        (Some(i), None) => {
            list.remove(i);
        }
        (None, Some(v)) => list.push((key.to_owned(), v.to_owned())),
        (None, None) => {}
    }
}

/// A measured master's exact `[xmin, ymin, zmin, xmax, ymax, zmax]`.
fn bounds_of(m: &Master) -> Result<[f64; 6]> {
    let b = m
        .summary
        .get("bounds")
        .and_then(|v| v.as_array())
        .ok_or_else(|| Error::new("no exact bounds"))?;
    let mut out = [0.0; 6];
    for (k, v) in b.iter().enumerate().take(6) {
        out[k] = v.as_f64().ok_or_else(|| Error::new("no exact bounds"))?;
    }
    Ok(out)
}

/// UnrollSrf's result ([`Document::faces_unrolled_with`]): the flat pieces (each a
/// BinTools shape), the carried curves (one placed BinTools compound; None: none carried)
/// and where each point went (None: on no picked face).
#[derive(Clone, Debug, Default)]
pub struct Unrolled {
    pub parts: Vec<Vec<u8>>,
    pub curves: Option<Vec<u8>>,
    pub points: Vec<Option<[f64; 3]>>,
}

/// An object's exact-shape input ([`Document::exact_shape_input`]): owned, so its OCCT
/// conversion can run on any thread.
#[derive(Clone, Debug)]
pub struct ShapeInput(Input);

#[derive(Clone, Debug)]
enum Input {
    Shape(Arc<[u8]>),
    Curve(Vec<u8>),
    Brep(Vec<u8>, f64),
}

impl ShapeInput {
    /// A curve not in the document (an openNURBS curve archive, as [`build::nurbs_curve`]
    /// makes), as exact shape input.
    pub fn curve_archive(bytes: &[u8]) -> Result<Self> {
        Ok(ShapeInput(Input::Curve(ffi::nhc(bytes)?)))
    }

    /// The exact OCCT shape, exactly as [`Document::exact_shape_of`] makes it.
    pub fn shape(self) -> Result<Arc<[u8]>> {
        match self.0 {
            Input::Shape(s) => Ok(s),
            Input::Curve(nhc) => Ok(occt::exact_shape_from_nhc(&nhc)?.into()),
            Input::Brep(nhf, tol) => {
                Ok(Master::measure(occt::exact_shape_from_nhf2(&nhf, tol)?.into())?.bintools)
            }
        }
    }
}
