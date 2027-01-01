//! Native command catalog and truthful executor availability (#204).
//!
//! The canonical command IDs, their order, the default aliases and the late
//! registrations, ported from `narwhal3d/commands.py::_build_registry`, the
//! `PROVIDED` tuples of the eight late command modules and
//! `narwhal3d/alias_table.py::_MACROS`. Resolution follows
//! `narwhal3d/state.py::AppState.resolve_command` exactly: exact name, then an
//! implemented alias, then the best prefix match, then a single unambiguous fuzzy match.
//!
//! Nothing here reimplements a grammar or a search. Alias macros are parsed by
//! `narwhal_pure_core::alias_owned`, prefix and fuzzy ranking come from
//! `narwhal_pure_core::command_search`, and alias keys are folded by
//! `narwhal_pure_core::macro_plan::casefold`. Whitespace is `protocol::strip`'s.
//!
//! MEASURED 2026-12-03 — the registry the Python host really builds was dumped by
//! importing `narwhal3d.commands` (which itself imports `import_commands`,
//! `solid_commands` and `surface_commands` at its end) and then `file_commands`,
//! `print_commands`, `export_commands`, `display_commands` and `layer_commands` in
//! `state.py`'s order (lines 477-485), with the Blender-bundled CPython 3.13 in `-I`
//! mode and debug builds of pure-core, application-core and ui-core named by
//! `NARWHAL_PURE_CORE`, `NARWHAL_APPLICATION_CORE` and `NARWHAL_UI_CORE_LIBRARY`.
//! `state.py` itself could not be imported headless (its `AppState()` singleton
//! needs the qualified document observer), so the probe imported the same modules
//! in the same order. The dump is checked in as
//! `tests/data/command_registry_{base,final}.tsv` and `tests/data/command_aliases.tsv`;
//! `tests/catalog.rs` compares this module against it and the Python source lists.
use crate::engine::CommandId;
use crate::protocol::strip;
use narwhal_pure_core::{alias_owned, command_search, macro_plan};
use std::collections::HashMap;

/// The Python module that supplies a registry entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    Commands,
    Import,
    Solid,
    Surface,
    File,
    Print,
    Export,
    Display,
    Layer,
}

impl Provider {
    /// The `narwhal3d.<module>` basename.
    pub fn module(self) -> &'static str {
        match self {
            Self::Commands => "commands",
            Self::Import => "import_commands",
            Self::Solid => "solid_commands",
            Self::Surface => "surface_commands",
            Self::File => "file_commands",
            Self::Print => "print_commands",
            Self::Export => "export_commands",
            Self::Display => "display_commands",
            Self::Layer => "layer_commands",
        }
    }
}

/// `_build_registry()`'s class list, as command names, in registration order.
#[rustfmt::skip]
pub const BASE: &[&str] = &[
    "Line", "Point", "Points", "Circle", "Polyline", "Lines", "Curve", "HandleCurve",
    "InterpCrv", "CurveThroughPolyline", "CurveThroughPt", "CurveThroughSrfControlPt",
    "TweenCurves", "Box", "Sphere", "Cylinder", "Cone", "Rectangle", "Plane", "PlaneThroughPt", "Ellipse",
    "Polygon", "Arc", "Conic", "Parabola", "Parabola3Pt", "Hyperbola", "Catenary", "Helix",
    "Spiral", "ExtrudeCrv", "Revolve", "Loft", "Offset", "Move", "Rotate", "Scale", "Copy",
    "Array", "CopyToClipboard", "Cut", "Paste", "Rotate3D", "Scale1D", "Scale2D", "Orient",
    "Orient3Pt", "ArrayPolar", "ArrayLinear", "Mirror", "Distribute", "Delete", "Join", "JoinCopy", "Explode", "CloseCrv",
    "Project", "ProjectToCPlane", "Extend", "Divide", "ExtractWireframe", "Select", "Zoom", "Plan",
    "Undo", "Redo", "ClearUndo", "PointsOn", "PointsOff", "SelAll", "SelNone", "Invert",
    "SelCrv", "SelSrf", "SelPolysrf", "SelPt", "SelClosedCrv", "SelOpenCrv", "SelDup",
    "SelName", "SelID", "SetObjectName", "SelGroup", "SelKey", "SelValue", "SelKeyValue", "SelLayer",
    "SelLast", "SelPrev", "SelBadObjects", "SelNonManifold", "Hide", "Show", "Lock", "Unlock", "ShowSelected", "UnlockSelected",
    "HideSwap", "LockSwap", "Isolate", "Unisolate", "AddToGroup", "RemoveFromGroup",
    "SetGroupName", "Group", "Ungroup", "UngroupAll", "DupEdge", "DupBorder", "Purge",
    "Rename", "Gumball", "GumballAlignment", "Snap", "SetSnap", "Ortho", "SetOrtho", "CPlane",
    "NamedCPlane", "Save", "Open", "Help", "Layer", "LayerStateManager", "OptionsImport",
    "OptionsExport", "BooleanUnion", "BooleanDifference", "BooleanIntersection", "Length",
    "Area", "Volume", "Distance", "BoundingBox", "Angle", "Radius", "Diameter", "AreaCentroid",
    "VolumeCentroid", "EvaluatePt", "Flip", "Dir", "MatchCrvDir", "What", "ChangeDegree", "InsertKnot",
    "CrvStart", "CrvEnd", "CrvDeviation", "ExtractPt", "ExtractControlPolygon", "Fillet", "Chamfer", "Split",
    "Trim", "Intersect", "SetUserText", "GetUserText", "SetDocumentUserText",
    "GetDocumentUserText", "Grid", "SnapSize", "Units", "Picture", "TracePicture", "BlendCrv",
    "Rebuild", "PlanarSrf", "EdgeSrf", "ExtrudeSrf", "ExtrudeCrvTapered", "ExtrudeCrvToPoint",
    "Shell", "OffsetSrf",
    "Pipe", "Osnap", "DisableOsnap", "ProjectOsnap", "SnapToLocked",
    "SelClosedSrf",
    "SelOpenSrf",
    "SelClosedPolysrf",
    "SelOpenPolysrf",
    "SelExtrusion",
    "SelMesh",
    "SelLine",
    "SelPolyline",
    "SelPlanarCrv",
    "SelPlanarSrf",
    "SelTrimmedSrf",
    "SelUntrimmedSrf",
    "SelShortCrv",
    "SelSmall",
    "Curvature",
];

/// Late registrations (`PROVIDED` tuples), in the order the host imports them:
/// `commands.py` imports Import/Solid/Surface at its end, then `state.py` imports
/// File, Print, Export, Display and Layer. Each replaces a same-key entry in place.
pub const LATE: &[(Provider, &[&str])] = &[
    (Provider::Import, &["Import"]),
    (
        Provider::Solid,
        &[
            "FilletEdge",
            "ChamferEdge",
            "Cap",
            "Sweep1",
            "Sweep2",
            "MoveFace",
            "MoveEdge",
            "Torus",
            "Ellipsoid",
            "TruncatedCone",
            "Tube",
            "Pyramid",
            "TruncatedPyramid",
        ],
    ),
    (Provider::Surface, &["SrfPt", "CageEdit"]),
    (
        Provider::File,
        &[
            "Save",
            "SaveAs",
            "IncrementalSave",
            "New",
            "Open",
            "Exit",
            "CheckForUpdates",
        ],
    ),
    (Provider::Print, &["Print"]),
    (Provider::Export, &["Export"]),
    (Provider::Display, &["SetDisplayMode"]),
    (
        Provider::Layer,
        &[
            "Layer",
            "ChangeLayer",
            "ChangeToCurrentLayer",
            "SetLayerToObject",
            "OneLayerOff",
            "MatchLayer",
            "SelLayerNumber",
            "OneLayerOn",
            "CopyToLayer",
            "DupLayer",
        ],
    ),
];

/// The commands `command_core` really executes (`engine::CommandId`), keyed by the
/// provider and registry key of the class that drives them. A replacement from any
/// other provider is not this executor, so it never inherits the claim.
pub const NATIVE: &[(Provider, &str, CommandId)] = &[
    (Provider::Commands, "point", CommandId::Point),
    (Provider::Commands, "delete", CommandId::Delete),
    (Provider::Commands, "hide", CommandId::Hide),
    (Provider::Commands, "lock", CommandId::Lock),
    (Provider::Commands, "show", CommandId::Show),
    (Provider::Commands, "unlock", CommandId::Unlock),
    (Provider::Commands, "move", CommandId::Move),
    (Provider::Commands, "line", CommandId::Line),
    (Provider::Commands, "copy", CommandId::Copy),
    (Provider::Commands, "rotate", CommandId::Rotate),
    (Provider::Commands, "scale", CommandId::Scale),
    (Provider::Commands, "mirror", CommandId::Mirror),
    (Provider::Commands, "circle", CommandId::Circle),
    (Provider::Commands, "extrudecrv", CommandId::ExtrudeCrv),
    (Provider::Commands, "loft", CommandId::Loft),
    (Provider::Solid, "filletedge", CommandId::FilletEdge),
    (Provider::Solid, "chamferedge", CommandId::ChamferEdge),
    (Provider::Commands, "polygon", CommandId::Polygon),
    (Provider::Commands, "booleanunion", CommandId::BooleanUnion),
    (
        Provider::Commands,
        "booleandifference",
        CommandId::BooleanDifference,
    ),
    (
        Provider::Commands,
        "booleanintersection",
        CommandId::BooleanIntersection,
    ),
    (Provider::Commands, "box", CommandId::Box),
    (Provider::Commands, "cylinder", CommandId::Cylinder),
    (Provider::Commands, "arc", CommandId::Arc),
    (Provider::Commands, "ellipse", CommandId::Ellipse),
    (Provider::Commands, "rectangle", CommandId::Rectangle),
    (Provider::Commands, "plane", CommandId::Plane),
    (Provider::Commands, "pipe", CommandId::Pipe),
    (Provider::Commands, "revolve", CommandId::Revolve),
    (Provider::Commands, "array", CommandId::Array),
    (Provider::Commands, "arraypolar", CommandId::ArrayPolar),
    (Provider::Commands, "arraylinear", CommandId::ArrayLinear),
    (Provider::Commands, "divide", CommandId::Divide),
    (Provider::Commands, "extend", CommandId::Extend),
    (Provider::Commands, "split", CommandId::Split),
    (Provider::Commands, "scale2d", CommandId::Scale2D),
    (Provider::Commands, "scale1d", CommandId::Scale1D),
    (Provider::Commands, "rotate3d", CommandId::Rotate3D),
    (Provider::Commands, "orient", CommandId::Orient),
    (Provider::Commands, "orient3pt", CommandId::Orient3Pt),
    (Provider::Commands, "trim", CommandId::Trim),
    (Provider::Commands, "offset", CommandId::Offset),
    (Provider::Commands, "curvature", CommandId::Curvature),
    (Provider::Commands, "crvdeviation", CommandId::CrvDeviation),
    (Provider::Commands, "join", CommandId::Join),
    (Provider::Commands, "fillet", CommandId::Fillet),
    (Provider::Commands, "chamfer", CommandId::Chamfer),
    (Provider::Commands, "sphere", CommandId::Sphere),
    (Provider::Commands, "cone", CommandId::Cone),
    (Provider::Solid, "torus", CommandId::Torus),
    (Provider::Solid, "ellipsoid", CommandId::Ellipsoid),
    (Provider::Solid, "truncatedcone", CommandId::TruncatedCone),
    (Provider::Solid, "pyramid", CommandId::Pyramid),
    (
        Provider::Solid,
        "truncatedpyramid",
        CommandId::TruncatedPyramid,
    ),
    (Provider::Solid, "tube", CommandId::Tube),
    (Provider::Commands, "evaluateuvpt", CommandId::EvaluateUVPt),
    (Provider::Commands, "meshsphere", CommandId::MeshSphere),
    (Provider::Commands, "meshbox", CommandId::MeshBox),
    (
        Provider::Commands,
        "meshellipsoid",
        CommandId::MeshEllipsoid,
    ),
    (
        Provider::Commands,
        "meshtruncatedcone",
        CommandId::MeshTruncatedCone,
    ),
];

/// `alias_table._MACROS`, verbatim and in source order.
pub const DEFAULT_MACROS: &[(&str, &str)] = &[
    ("Z", "'_Zoom"),
    ("ZE", "'_Zoom _Extents"),
    ("ZT", "'_Zoom _Target"),
    ("ZEA", "'_Zoom _All _Extents"),
    ("ZS", "'_Zoom _Selected"),
    ("ZSA", "'_Zoom _All _Selected"),
    ("S", "'_Snap"),
    ("O", "'_Ortho"),
    ("P", "'_Planar"),
    ("M", "! _Move"),
    ("U", "_Undo"),
    ("POn", "! _PointsOn"),
    ("POff", "! _PointsOff"),
    ("C", "'_SelCrossing"),
    ("W", "'_SelWindow"),
    ("COn", "'_CurvatureGraph"),
    ("COff", "'_CurvatureGraphOff"),
    ("Break", "! _DeleteSubCrv"),
    ("SelPolysurface", "'_SelPolysrf"),
    ("PlugInManager", "! _OptionsPage _PlugIns"),
    ("AdvancedDisplay", "! _OptionsPage _DisplayModes"),
    ("DisplayAttrsMgr", "! _OptionsPage _DisplayModes"),
];

/// Who executes an entry. Never `Native` unless `command_core` implements the
/// command AND the host reported its document adapter enabled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Executor {
    Native(CommandId),
    HostCompatibility,
    /// Known to the catalog but not runnable; the reason is reported verbatim.
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// `name.lower()`, the registry key.
    pub key: String,
    pub name: String,
    pub provider: Provider,
    pub executor: Executor,
}

/// One parsed alias (`alias_table.Alias`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alias {
    pub name: String,
    pub macro_text: String,
    pub prefix: Option<String>,
    pub command: String,
    pub options: Vec<String>,
}

/// Facts the host reports before the catalog is built.
#[derive(Clone, Debug, Default)]
pub struct HostFacts {
    /// `native_document_adapter.configured()`.
    pub document_adapter: bool,
    /// Late providers whose module failed to load, with the reason.
    pub failed_providers: Vec<(Provider, String)>,
    /// The order the late providers actually registered in, when it differs from
    /// [`LATE`]: Python registers each module when it is first imported, so a host
    /// that imports `export_commands` before `state` registers Export first. Unlisted
    /// providers follow in [`LATE`] order.
    pub late_order: Vec<Provider>,
    /// The host performs `EffectKind::CreatePolyline` (the native host does; the
    /// Blender host still runs its compatibility `PolylineCmd`).
    pub native_polyline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogError {
    MalformedAliasName(String),
    MalformedMacro(String),
    AliasCollision(String),
}

#[derive(Clone, Debug)]
pub struct Catalog {
    entries: Vec<Entry>,
    index: HashMap<String, usize>,
    aliases: Vec<Alias>,
    alias_index: HashMap<String, usize>,
    document_adapter: bool,
    native_polyline: bool,
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// Commands `command_core` executes only for hosts that report they perform the effect.
pub const HOST_GATED: &[(Provider, &str, CommandId)] = &[
    (Provider::Commands, "polyline", CommandId::Polyline),
    (Provider::Commands, "planarsrf", CommandId::PlanarSrf),
    (Provider::Commands, "edgesrf", CommandId::EdgeSrf),
    (Provider::Solid, "cap", CommandId::Cap),
    (Provider::Commands, "extrudesrf", CommandId::ExtrudeSrf),
    (
        Provider::Commands,
        "extrudecrvtopoint",
        CommandId::ExtrudeCrvToPoint,
    ),
    (
        Provider::Commands,
        "extrudecrvtapered",
        CommandId::ExtrudeCrvTapered,
    ),
    (Provider::Solid, "sweep1", CommandId::Sweep1),
    (Provider::Commands, "offsetsrf", CommandId::OffsetSrf),
    (Provider::Commands, "shell", CommandId::Shell),
    (Provider::Surface, "srfpt", CommandId::SrfPt),
    (Provider::Commands, "dupedge", CommandId::DupEdge),
    (Provider::Commands, "dupborder", CommandId::DupBorder),
    (Provider::Commands, "curve", CommandId::Curve),
    (
        Provider::Commands,
        "curvethroughpt",
        CommandId::CurveThroughPt,
    ),
    (
        Provider::Commands,
        "curvethroughpolyline",
        CommandId::CurveThroughPolyline,
    ),
    (
        Provider::Commands,
        "extractwireframe",
        CommandId::ExtractWireframe,
    ),
    (Provider::Commands, "catenary", CommandId::Catenary),
    (Provider::Commands, "conic", CommandId::Conic),
    (
        Provider::Commands,
        "curvethroughsrfcontrolpt",
        CommandId::CurveThroughSrfControlPt,
    ),
    (Provider::Solid, "moveface", CommandId::MoveFace),
    (Provider::Solid, "moveedge", CommandId::MoveEdge),
    (Provider::Solid, "sweep2", CommandId::Sweep2),
    (
        Provider::Commands,
        "extrudesrftopoint",
        CommandId::ExtrudeSrfToPoint,
    ),
    (
        Provider::Commands,
        "extrudesrfalongcrv",
        CommandId::ExtrudeSrfAlongCrv,
    ),
    (Provider::Commands, "slab", CommandId::Slab),
    (Provider::Commands, "blendsrf", CommandId::BlendSrf),
    (Provider::Commands, "matchsrf", CommandId::MatchSrf),
    (Provider::Commands, "wirecut", CommandId::WireCut),
];

/// Commands the native host starts BY NAME: the measured app registry has no row for
/// them (the reference application documents ArcBlend, but the registry this catalog
/// mirrors never registered it), so they can never be catalog entries -- the host's
/// name dispatch owns them and `tests/catalog.rs` excludes them from its coverage.
/// The unified Extrude (#1219) is one too: the measured registry has no entry for it,
/// so the native host starts it by name (#1303).
pub const HOST_ONLY: &[CommandId] = &[
    CommandId::ArcBlend,
    CommandId::Extrude,
    CommandId::ConvertToSingleSpans,
    CommandId::MakeNonPeriodic,
    CommandId::MakeUniform,
    CommandId::MakePeriodic,
    // MitCad-style constrained sketching (sketch_session over the
    // vendored mitcad-sketch): no measured-registry row, started by name.
    CommandId::Sketch,
    // OURS: a new native command with no registry row.
    CommandId::BooleanSplit,
    CommandId::CreateSolid,
    CommandId::OrientOnSrf,
    CommandId::Pull,
    CommandId::ClosestPt,
    CommandId::OffsetNormal,
];

/// Native commands with no catalog row yet and no native-host effect handler. Empty
/// since the native host runs the unified Extrude (#1303); a new entry must say why.
pub const NATIVE_ONLY: &[CommandId] = &[];

fn executor_for(
    provider: Provider,
    key: &str,
    document_adapter: bool,
    native_polyline: bool,
) -> Executor {
    if document_adapter && native_polyline {
        if let Some((_, _, id)) = HOST_GATED
            .iter()
            .find(|(p, native, _)| *p == provider && *native == key)
        {
            return Executor::Native(*id);
        }
    }
    if document_adapter {
        if let Some((_, _, id)) = NATIVE
            .iter()
            .find(|(p, native, _)| *p == provider && *native == key)
        {
            return Executor::Native(*id);
        }
    }
    Executor::HostCompatibility
}

/// `alias_table.parse_macro`, through the native grammar.
pub fn parse_macro(name: &str, macro_text: &str) -> Option<Alias> {
    let cps: Vec<u32> = macro_text.chars().map(u32::from).collect();
    let text = |span: alias_owned::Span| -> String {
        cps[span.start as usize..span.end as usize]
            .iter()
            .filter_map(|cp| char::from_u32(*cp))
            .collect()
    };
    match alias_owned::parse_macro(&cps) {
        alias_owned::Parsed::Invalid => None,
        alias_owned::Parsed::Ok {
            prefix,
            command,
            options,
        } => Some(Alias {
            name: name.to_owned(),
            macro_text: macro_text.to_owned(),
            prefix: prefix.map(text),
            command: text(command),
            options: options.into_iter().map(text).collect(),
        }),
    }
}

/// Indices into `names` from pure-core's prefix search (best first). A query the
/// native search refuses (non-ASCII) matches nothing: every registry name is ASCII,
/// which is also the Python fallback's answer.
fn prefix_matches(query: &str, names: &[&str]) -> Vec<usize> {
    let concat: Vec<u8> = names.iter().flat_map(|n| n.bytes()).collect();
    let lens: Vec<i64> = names.iter().map(|n| n.len() as i64).collect();
    let mut out = vec![0u64; names.len()];
    let mut count = 0u64;
    // SAFETY: every span is a live, correctly sized local buffer; none overlap.
    let status = unsafe {
        command_search::narwhal_pure_core_command_prefix(
            query.as_ptr(),
            query.len(),
            concat.as_ptr(),
            concat.len(),
            lens.as_ptr(),
            lens.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut count,
        )
    };
    if status != 0 {
        return Vec::new();
    }
    out.truncate(count as usize);
    out.into_iter().map(|i| i as usize).collect()
}

/// The inexact (subsequence) list from pure-core's fuzzy search, usage all zero as
/// `resolve_command` passes none.
fn fuzzy_inexact(query: &str, names: &[&str]) -> Vec<usize> {
    let concat: Vec<u8> = names.iter().flat_map(|n| n.bytes()).collect();
    let lens: Vec<i64> = names.iter().map(|n| n.len() as i64).collect();
    let usage = vec![0i64; names.len()];
    let mut out = vec![0u64; names.len()];
    let (mut exact, mut count) = (0u64, 0u64);
    // SAFETY: every span is a live, correctly sized local buffer; none overlap.
    let status = unsafe {
        command_search::narwhal_pure_core_command_fuzzy(
            query.as_ptr(),
            query.len(),
            concat.as_ptr(),
            concat.len(),
            lens.as_ptr(),
            usage.as_ptr(),
            lens.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut exact,
            &mut count,
        )
    };
    if status != 0 {
        return Vec::new();
    }
    // Only `resolve` calls this, after the prefix step found nothing, so the exact
    // list is empty here (MEASURED: an equivalent mutant); kept to mirror `inexact`.
    out[exact as usize..count as usize]
        .iter()
        .map(|i| *i as usize)
        .collect()
}

impl Catalog {
    /// The registry the host builds: `_build_registry()` then every late provider.
    /// A failed provider keeps whatever it would have replaced (Python keeps the
    /// earlier instance) and its new names are present but `Unavailable`.
    pub fn build(facts: &HostFacts) -> Self {
        let mut catalog = Self {
            entries: Vec::new(),
            index: HashMap::new(),
            aliases: Vec::new(),
            alias_index: HashMap::new(),
            document_adapter: facts.document_adapter,
            native_polyline: facts.native_polyline,
        };
        for name in BASE {
            catalog.register(Provider::Commands, name);
        }
        let mut order: Vec<&(Provider, &[&str])> = facts
            .late_order
            .iter()
            .filter_map(|p| LATE.iter().find(|(q, _)| q == p))
            .collect();
        for late in LATE {
            if !order.iter().any(|(p, _)| *p == late.0) {
                order.push(late);
            }
        }
        for (provider, names) in order {
            let failure = facts.failed_providers.iter().find(|(p, _)| p == provider);
            for name in *names {
                match failure {
                    None => catalog.register(*provider, name),
                    Some((_, reason)) => catalog.register_unavailable(*provider, name, reason),
                }
            }
        }
        for (name, macro_text) in DEFAULT_MACROS {
            catalog
                .add_alias(name, macro_text)
                .expect("the default alias table parses and has no collisions");
        }
        catalog
    }

    /// `COMMANDS[name.lower()] = instance`: replace in place (keeping the original
    /// position) or append.
    pub fn register(&mut self, provider: Provider, name: &str) {
        let key = lower(name);
        let entry = Entry {
            executor: executor_for(provider, &key, self.document_adapter, self.native_polyline),
            key: key.clone(),
            name: name.to_owned(),
            provider,
        };
        self.put(entry);
    }

    /// A provider that failed to load. Its names stay resolvable so typing them is
    /// refused with the reason, but an entry another provider already supplies is
    /// kept (Python keeps the instance the failed module would have replaced).
    pub fn register_unavailable(&mut self, provider: Provider, name: &str, reason: &str) {
        let key = lower(name);
        if self.index.contains_key(&key) {
            return;
        }
        self.put(Entry {
            key,
            name: name.to_owned(),
            provider,
            executor: Executor::Unavailable(reason.to_owned()),
        });
    }

    fn put(&mut self, entry: Entry) {
        match self.index.get(&entry.key) {
            Some(&at) => self.entries[at] = entry,
            None => {
                self.index.insert(entry.key.clone(), self.entries.len());
                self.entries.push(entry);
            }
        }
    }

    /// Metadata availability is independent of whether the current host can execute it.
    pub fn descriptor(&self, entry: &Entry) -> Option<std::sync::Arc<crate::protocol::Descriptor>> {
        NATIVE
            .iter()
            .find(|(provider, key, _)| *provider == entry.provider && *key == entry.key)
            .map(|(_, _, id)| id.descriptor())
    }

    /// Entries in registry (dict insertion) order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.index.get(key).map(|&at| &self.entries[at])
    }

    pub fn document_adapter(&self) -> bool {
        self.document_adapter
    }

    /// `AliasTable.create`: a malformed name or macro, or a name that collides
    /// case-insensitively with an existing alias, is refused and changes nothing.
    pub fn add_alias(&mut self, name: &str, macro_text: &str) -> Result<&Alias, CatalogError> {
        let trimmed = strip(name);
        if trimmed.is_empty()
            || trimmed
                .chars()
                .any(|c| strip(c.encode_utf8(&mut [0; 4])).is_empty())
            || name.contains(['=', '\n', '\r'])
        {
            return Err(CatalogError::MalformedAliasName(name.to_owned()));
        }
        if strip(macro_text).is_empty() || macro_text.contains(['\n', '\r']) {
            return Err(CatalogError::MalformedMacro(name.to_owned()));
        }
        let alias = parse_macro(trimmed, macro_text)
            .ok_or_else(|| CatalogError::MalformedMacro(name.to_owned()))?;
        let key = macro_plan::casefold(trimmed);
        if self.alias_index.contains_key(&key) {
            return Err(CatalogError::AliasCollision(name.to_owned()));
        }
        self.alias_index.insert(key, self.aliases.len());
        self.aliases.push(alias);
        Ok(self.aliases.last().expect("just pushed"))
    }

    /// Aliases in insertion order.
    pub fn aliases(&self) -> &[Alias] {
        &self.aliases
    }

    /// `alias_table.resolve_alias`: exact, case-insensitive (casefold) alias match.
    pub fn resolve_alias(&self, name: &str) -> Option<&Alias> {
        let name = strip(name);
        if name.is_empty() {
            return None;
        }
        self.alias_index
            .get(&macro_plan::casefold(name))
            .map(|&at| &self.aliases[at])
    }

    /// `Alias.implemented`: its target is a registered command. MEASURED equal to
    /// `alias_table._KNOWN_COMMANDS` for every default alias (tests/catalog.rs).
    pub fn alias_implemented(&self, alias: &Alias) -> bool {
        self.index.contains_key(&lower(&alias.command))
    }

    /// `AppState.alias_inline_options`.
    pub fn alias_inline_options(&self, name: &str) -> String {
        match self.resolve_alias(&lower(strip(name))) {
            Some(alias) if self.alias_implemented(alias) => alias.options.join(" "),
            _ => String::new(),
        }
    }

    /// `AppState.alias_message`: the honest line for an alias whose target is not built.
    pub fn alias_message(&self, name: &str) -> Option<String> {
        let alias = self.resolve_alias(&lower(strip(name)))?;
        if self.alias_implemented(alias) {
            return None;
        }
        Some(format!(
            "{} -> {} is not implemented yet (the target command is not built)",
            alias.name, alias.command
        ))
    }

    /// `AppState.resolve_command`. `None` when nothing matches or the fuzzy match
    /// is ambiguous. The returned entry may be `Unavailable`; callers refuse it.
    pub fn resolve(&self, typed: &str) -> Option<&Entry> {
        let key = lower(strip(typed));
        if key.is_empty() {
            return None;
        }
        // 1. exact command name
        if let Some(entry) = self.get(&key) {
            return Some(entry);
        }
        // 2. an exact alias wins over prefix matching. OURS: an alias whose target is
        // not built resolves to nothing, so the caller reports "<Target> is not
        // implemented yet" (`alias_message`) instead of silently running a prefix
        // neighbour (P would otherwise run Parabola, C CageEdit, W What).
        if let Some(alias) = self.resolve_alias(&key) {
            if self.alias_implemented(alias) {
                return self.get(&lower(&alias.command));
            }
            return None;
        }
        // Python passes `sorted(names)`; no sort is needed here because pure-core's
        // rankings are total over distinct lowercased names (MEASURED by mutation:
        // removing a sort left all 1255 differential inputs green).
        let names: Vec<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
        // 3. best prefix match (cmdbar.autocomplete: the head of the prefix list)
        if let Some(&best) = prefix_matches(&key, &names).first() {
            return self.get(&lower(names[best]));
        }
        // 4. a single inexact fuzzy match, last; ambiguity resolves to nothing
        match fuzzy_inexact(&key, &names).as_slice() {
            [only] => self.get(&lower(names[*only])),
            _ => None,
        }
    }
}
