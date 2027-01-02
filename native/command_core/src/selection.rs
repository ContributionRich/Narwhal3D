//! Selection command family, first native slice (#223): SelAll, SelNone, Invert and
//! the six object-type filters. Selection never writes the document, so these need
//! no document adapter: the host reports one fact row per named document object, the
//! policy here returns the ordered rows to select (a type filter ADDS) and the report line, and
//! the host applies the selection in one place.
//!
//! Ported from `commands.py` `SelAllCmd`/`_SelKindCmd`/`_added_to_selection`/
//! `_selection_noun` and `sel_commands.py`. MEASURED (Research13 #76/#134): SelAll and
//! Invert only take visible, unlocked objects. MEASURED (help, Lock): "You cannot select
//! locked objects."; (help, Hide): Hide "conceals selected objects from view". So the
//! type filters also skip hidden and locked objects -- a deliberate correction of the
//! Python host, which selected them (README, #223).
use crate::{header_ok, CAPACITY, MALFORMED, OK};
use std::panic::{catch_unwind, AssertUnwindSafe};

pub const SELECT_ALL: u32 = 1;
pub const SELECT_NONE: u32 = 2;
pub const SELECT_INVERT: u32 = 3;
pub const SELECT_CURVES: u32 = 4;
pub const SELECT_SURFACES: u32 = 5;
pub const SELECT_POLYSURFACES: u32 = 6;
pub const SELECT_POINTS: u32 = 7;
pub const SELECT_CLOSED_CURVES: u32 = 8;
pub const SELECT_OPEN_CURVES: u32 = 9;
/// Property family (`property_select.py`, retired): each ADDS to the selection.
pub const SELECT_NAME: u32 = 10;
pub const SELECT_GROUP: u32 = 11;
pub const SELECT_KEY: u32 = 12;
pub const SELECT_VALUE: u32 = 13;
pub const SELECT_KEY_VALUE: u32 = 14;
/// SelLayer: `arguments[0]` = the typed layer name/pattern; `table` = the layer table.
pub const SELECT_LAYER: u32 = 15;
/// SelLast / SelPrev: `arguments` = `["1"|"0" (DeselectOthersBeforeSelect), names...]`
/// from the host's selection history; no arguments = no history at all.
pub const SELECT_LAST: u32 = 16;
pub const SELECT_PREVIOUS: u32 = 17;
/// SelDup: rows carry the host's geometry fingerprint.
pub const SELECT_DUPLICATES: u32 = 18;
/// One answer at Select's "Select objects:" prompt: `arguments[0]` = the typed word.
pub const SELECT_WORD: u32 = 19;
/// SelID: `arguments[0]` = the typed object ID; each row's `fingerprint` carries that object's
/// `Attributes.Id` text. Adds to the selection like SelName.
pub const SELECT_ID: u32 = 20;
/// SelClosedSrf (#1003).
pub const SELECT_CLOSED_SURFACES: u32 = 21;
/// SelOpenSrf (#1012).
pub const SELECT_OPEN_SURFACES: u32 = 22;
/// SelClosedPolysrf (#1002).
pub const SELECT_CLOSED_POLYSURFACES: u32 = 23;
/// SelOpenPolysrf (#1011).
pub const SELECT_OPEN_POLYSURFACES: u32 = 24;
/// SelExtrusion (#1005).
pub const SELECT_EXTRUSIONS: u32 = 25;
/// SelMesh (#1008).
pub const SELECT_MESHES: u32 = 26;
/// SelLine (#1007).
pub const SELECT_LINES: u32 = 27;
/// SelPolyline (#1015).
pub const SELECT_POLYLINES: u32 = 28;
/// SelPlanarCrv (#1013).
pub const SELECT_PLANAR_CURVES: u32 = 29;
/// SelPlanarSrf (#1014).
pub const SELECT_PLANAR_SURFACES: u32 = 30;
/// SelTrimmedSrf (#1018).
pub const SELECT_TRIMMED_SURFACES: u32 = 31;
/// SelUntrimmedSrf (#1019).
pub const SELECT_UNTRIMMED_SURFACES: u32 = 32;
/// SelShortCrv (#1016): curves whose exact arc length is at most the typed limit. The
/// host reports the length as text in the `fingerprint` slot; `arguments[0]` is the limit.
pub const SELECT_SHORT_CURVES: u32 = 33;
/// SelSmall (#1017): objects whose exact bounding-box diagonal is at most the typed size.
/// The host reports the diagonal in the `fingerprint` slot; `arguments` are the size and
/// `OmitPoints` (`Yes`/`No`).
pub const SELECT_SMALL: u32 = 34;
/// SelBadObjects (#999): select visible, unlocked objects that fail the validity check.
pub const SELECT_BAD_OBJECTS: u32 = 35;
/// SelNonManifold (#1010): visible, unlocked, non-abnormal non-manifold polysurfaces and meshes.
pub const SELECT_NON_MANIFOLD: u32 = 36;
/// SelVisible (#1020): visible, unlocked surfaces, polysurfaces, extrusions and meshes in
/// the crossing window that show at a pixel of it (`visible_pixels`). Only the native host
/// runs it; the C interface has no field for its facts. 37 is left for SelColor.
pub const SELECT_VISIBLE: u32 = 38;
/// SelColor (#1004): `arguments[0]` = the chosen RGB/RGBA color (`R,G,B`, `R,G,B,A`, `#RRGGBB`,
/// or `#RRGGBBAA`); each row carries raw color facts (`color_source`, `object_color`,
/// `material_source`, the layer, object and material colors, `parent`), resolved here.
/// Only the native host runs it; the C interface has no fields for its facts.
pub const SELECT_COLOR: u32 = 37;
/// FindText (#1227), whose prompt and match rule are `find_text`. Only the native host
/// runs it.
pub const SELECT_TEXT: u32 = 39;
/// SelDupAll (#1394): SelDup's rows with the first member of each group selected too.
pub const SELECT_ALL_DUPLICATES: u32 = 40;
/// SelControls (#1395): visible, unlocked cage control objects (the cages CageEdit made,
/// flagged [`OBJECT_CAGE_CONTROL`] by the host), applied as the type filters are.
/// Only the native host runs it.
pub const SELECT_CONTROLS: u32 = 41;

/// SelLeader, SelDimLinear, SelDimAngular, SelDimRadial, SelSelfIntersectingCrv and
/// SelLinetype (#1688-#1693): the objects the host flags [`OBJECT_MATCHED`], added to the
/// selection as the type filters are. Only the native host runs them.
pub const SELECT_LEADERS: u32 = 42;
pub const SELECT_LINEAR_DIMENSIONS: u32 = 43;
pub const SELECT_ANGULAR_DIMENSIONS: u32 = 44;
pub const SELECT_RADIAL_DIMENSIONS: u32 = 45;
pub const SELECT_SELF_INTERSECTING: u32 = 46;
pub const SELECT_LINETYPE: u32 = 47;
/// SelOpenMesh (#1684): meshes with a naked edge.
pub const SELECT_OPEN_MESHES: u32 = 48;
/// SelClosedMesh (#1685): meshes whose every edge has exactly two faces.
pub const SELECT_CLOSED_MESHES: u32 = 49;
/// SelDim, SelDot and SelHatch (#1733-#1735): flagged by the host like SelLeader.
pub const SELECT_DIMENSIONS: u32 = 50;
pub const SELECT_TEXT_DOTS: u32 = 51;
pub const SELECT_HATCHES: u32 = 52;
/// SelAnnotationStyle (#1776): the texts, dimensions and leaders of a named annotation style,
/// flagged [`OBJECT_MATCHED`] by the host. Only the native host runs it.
pub const SELECT_ANNOTATION_STYLE: u32 = 53;
/// SelPtCloud (#1738): point cloud objects. Only the native host runs it.
pub const SELECT_POINT_CLOUDS: u32 = 54;
/// SelCircle (#1834): closed curves that are exact circles. Host-matched.
pub const SELECT_CIRCLES: u32 = 66;
/// SelArc (#1835): open curves that are exact circular arcs. Host-matched.
pub const SELECT_ARCS: u32 = 67;
/// SelNonPlanarCrv (#1851): curves whose control points do not lie in one plane.
pub const SELECT_NON_PLANAR_CURVES: u32 = 68;
/// SelEllipse (#1836): closed curves that are exact ellipses (IncludeCircles adds circles).
/// SelPeriodic, SelRational (#1852, #1853): curves and surfaces whose NURBS form is
/// periodic / has unequal weights. SelSingleSpan (#1854): curves with one span.
/// SelDegree (#1837): curves and surfaces of a typed degree. All host-matched
/// ([`OBJECT_MATCHED`]); the options are [`OptionPrompt`].
pub const SELECT_ELLIPSES: u32 = 70;
pub const SELECT_PERIODIC: u32 = 71;
pub const SELECT_RATIONAL: u32 = 72;
pub const SELECT_SINGLE_SPAN: u32 = 73;
pub const SELECT_DEGREE: u32 = 74;
/// SelSolid (#1831): closed surfaces, polysurfaces and meshes. Host-matched.
pub const SELECT_SOLIDS: u32 = 76;
/// SelAnnotation (#1832): texts, dimensions, leaders and dots. Host-matched.
pub const SELECT_ANNOTATIONS: u32 = 77;
/// SelNonPlanarSrf (#1833): single surfaces not flat within a tolerance. Host-matched.
pub const SELECT_NON_PLANAR_SURFACES: u32 = 78;
/// SelKinked (#1855): curves with a kink. Host-matched.
pub const SELECT_KINKED: u32 = 79;
/// SelDimOrdinate, SelDimCentermark (#1936, #1937): ordinate dimensions and centermark
/// objects, flagged [`OBJECT_MATCHED`] by the host from their openNURBS class.
pub const SELECT_ORDINATE_DIMENSIONS: u32 = 90;
pub const SELECT_CENTERMARKS: u32 = 91;
/// SelSubD, SelOpenSubD, SelClosedSubD (#1925, #1923, #1924): SubD objects -- all, those
/// that are not solid, those that are (`ON_SubD::IsSolid`). Host-matched; the host reports
/// them as [`OBJECT_SUBD`].
pub const SELECT_SUBDS: u32 = 92;
pub const SELECT_OPEN_SUBDS: u32 = 93;
pub const SELECT_CLOSED_SUBDS: u32 = 94;

/// The later type filters (#1002-#1019), decided by [`ObjectFacts`] like 4-9.
const TYPE_FILTERS: &[u32] = &[
    SELECT_CLOSED_SURFACES,
    SELECT_OPEN_SURFACES,
    SELECT_CLOSED_POLYSURFACES,
    SELECT_OPEN_POLYSURFACES,
    SELECT_EXTRUSIONS,
    SELECT_MESHES,
    SELECT_LINES,
    SELECT_POLYLINES,
    SELECT_PLANAR_CURVES,
    SELECT_PLANAR_SURFACES,
    SELECT_TRIMMED_SURFACES,
    SELECT_UNTRIMMED_SURFACES,
    SELECT_LEADERS,
    SELECT_LINEAR_DIMENSIONS,
    SELECT_ANGULAR_DIMENSIONS,
    SELECT_RADIAL_DIMENSIONS,
    SELECT_SELF_INTERSECTING,
    SELECT_LINETYPE,
    SELECT_OPEN_MESHES,
    SELECT_CLOSED_MESHES,
    SELECT_DIMENSIONS,
    SELECT_TEXT_DOTS,
    SELECT_HATCHES,
    SELECT_ANNOTATION_STYLE,
    SELECT_POINT_CLOUDS,
    SELECT_CIRCLES,
    SELECT_ARCS,
    SELECT_NON_PLANAR_CURVES,
    SELECT_ELLIPSES,
    SELECT_PERIODIC,
    SELECT_RATIONAL,
    SELECT_SINGLE_SPAN,
    SELECT_DEGREE,
    SELECT_SOLIDS,
    SELECT_ANNOTATIONS,
    SELECT_NON_PLANAR_SURFACES,
    SELECT_KINKED,
    SELECT_ORDINATE_DIMENSIONS,
    SELECT_CENTERMARKS,
    SELECT_SUBDS,
    SELECT_OPEN_SUBDS,
    SELECT_CLOSED_SUBDS,
];

/// Object kinds the host reports (the rhino3dm geometry class).
pub const OBJECT_OTHER: u32 = 0;
pub const OBJECT_CURVE: u32 = 1;
pub const OBJECT_POINT: u32 = 2;
pub const OBJECT_BREP: u32 = 3;
pub const OBJECT_EXTRUSION: u32 = 4;
pub const OBJECT_MESH: u32 = 5;
/// A point cloud (ON_PointCloud). Only the native host reports it.
pub const OBJECT_POINT_CLOUD: u32 = 6;
/// A SubD (ON_SubD), as the SubD filters report it. Only the native host reports it.
pub const OBJECT_SUBD: u32 = 7;

pub const OBJECT_HIDDEN: u32 = 1;
pub const OBJECT_LOCKED: u32 = 2;
/// A curve whose `IsClosed` is true, a brep or extrusion whose `IsSolid` is true, or a mesh
/// whose every edge has exactly two faces.
pub const OBJECT_CLOSED: u32 = 4;
/// `IsClosed` / `IsSolid` could not be read: the object is neither open nor closed. So is a
/// mesh without a naked edge but with an edge of three or more faces.
pub const OBJECT_CLOSED_UNKNOWN: u32 = 8;
/// Mode is neither Normal, Hidden nor Locked (property commands take Normal only).
pub const OBJECT_ABNORMAL: u32 = 16;
/// Shape facts for the curve and surface filters (#1002-#1019). Curves: `IsLinear()`,
/// `IsPolyline()`, `IsPlanar()`; single-face breps: `Faces[0].IsPlanar()`, and TRIMMED
/// when `IsSurface` is false (the face is not its whole underlying surface).
pub const OBJECT_LINEAR: u32 = 32;
pub const OBJECT_POLYLINE: u32 = 64;
pub const OBJECT_PLANAR: u32 = 128;
pub const OBJECT_TRIMMED: u32 = 256;
/// The shape facts above could not be read: the object matches none of their filters,
/// neither the positive nor the negative one.
pub const OBJECT_SHAPE_UNKNOWN: u32 = 512;
/// Object failed the kernel/openNURBS validity check (`SelBadObjects`).
pub const OBJECT_INVALID: u32 = 1024;
/// A brep or mesh with at least one edge shared by three or more faces.
pub const OBJECT_NON_MANIFOLD: u32 = 2048;
/// Every flag a C host may report.
pub const OBJECT_FLAGS: u32 = 4095;
/// SelVisible: the object is inside or crosses the window. Native host only.
pub const OBJECT_IN_CROSSING_WINDOW: u32 = 8192;
/// SelControls: the object is a CageEdit control cage (carries a cage binding). Host
/// fact only, like [`OBJECT_IN_CROSSING_WINDOW`].
pub const OBJECT_CAGE_CONTROL: u32 = 16384;
/// SelLeader and the other host-matched filters: the host found the object to be one the
/// command selects. Host fact only.
pub const OBJECT_MATCHED: u32 = 32768;
/// SelColor: a block instance or a member of a block, which it does not select. Native
/// host only.
pub const OBJECT_IN_INSTANCE: u32 = 4096;
/// A single-face brep whose planarity is known but whose trim state is not (an exact
/// shape read from its OCCT summary): SelTrimmedSrf and SelUntrimmedSrf skip it, the
/// other shape filters still use the known facts. Host fact only.
pub const OBJECT_TRIM_UNKNOWN: u32 = 65536;

/// Where an object takes its color or its material from, for `SelColor`
/// (`ON::object_color_source`, `ON::object_material_source`).
pub const SOURCE_LAYER: u32 = 0;
pub const SOURCE_OBJECT: u32 = 1;
/// A color source only: the color is the material's diffuse color.
pub const COLOR_SOURCE_MATERIAL: u32 = 2;
pub const SOURCE_PARENT: u32 = 3;
/// The host could not read the source (or saw an unknown value); matches nothing.
pub const SOURCE_UNKNOWN: u32 = 4;

/// How the host applies the selection: through the viewport session (refusing
/// without one, as `SelAll` always has) or straight on the document context.
pub const APPLY_VIEWPORT: u32 = 1;
pub const APPLY_DOCUMENT: u32 = 2;
/// Select the rows on the document context, keeping the current selection: rows at
/// or past the object count are entries of `before`.
pub const APPLY_ADD: u32 = 3;
/// Nothing to apply: print the report (a refusal) instead.
pub const APPLY_NONE: u32 = 0;

/// One named document object, as the host sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectFacts {
    pub name: String,
    pub kind: u32,
    pub flags: u32,
    /// Brep face count; for an extrusion, the face count of its brep form (0 when
    /// unreadable).
    pub faces: u32,
    /// Group-table indices this object belongs to (`GetGroupList2`).
    pub groups: Vec<u32>,
    /// User text rows `(key, value)` (`GetUserStrings2`), in order.
    pub user_text: Vec<(String, String)>,
    /// `Attributes.LayerIndex`.
    pub layer: u32,
    /// A host text fact: SelDup's shape-and-position fingerprint, or SelID's object ID text;
    /// `None` when unreadable (or not asked for).
    pub fingerprint: Option<String>,
    /// SelVisible: how many pixels of the window looked at show the object
    /// (`selection_visibility::visible_pixels`).
    pub visible_pixels: u32,
    /// SelColor: where the object takes its color and its material from (`SOURCE_*`).
    pub color_source: u32,
    pub material_source: u32,
    /// The object's own color `[r, g, b, a]`.
    pub object_color: Option<[u8; 4]>,
    /// Its layer's color; `None` when the layer is missing.
    pub layer_color: Option<[u8; 4]>,
    /// The diffuse color of the object's own material and of its layer's material; `None`
    /// without one.
    pub object_material_color: Option<[u8; 4]>,
    pub layer_material_color: Option<[u8; 4]>,
    /// Row index in `objects` of the owning block instance when inside a block instance.
    pub parent: Option<usize>,
}

impl ObjectFacts {
    fn selectable(&self) -> bool {
        self.flags & (OBJECT_HIDDEN | OBJECT_LOCKED) == 0
    }
    /// `property_select.selectable_mode`: Mode is exactly Normal.
    fn normal(&self) -> bool {
        self.flags & (OBJECT_HIDDEN | OBJECT_LOCKED | OBJECT_ABNORMAL) == 0
    }
    fn curve(&self) -> bool {
        self.kind == OBJECT_CURVE
    }
    fn known_closed(&self) -> Option<bool> {
        (self.curve() && self.flags & OBJECT_CLOSED_UNKNOWN == 0)
            .then_some(self.flags & OBJECT_CLOSED != 0)
    }
    /// MEASURED (reference session, 2026-12-17): the surface and polysurface filters
    /// take light-weight extrusions too, classified by their brep form -- a capped
    /// cylinder extrusion is a closed polysurface, an uncapped one an open surface.
    /// OURS: an uncapped extrusion of a kinked profile (several brep-form faces) counts
    /// as an open polysurface; only the smooth-profile case was measured.
    fn surface_like(&self) -> bool {
        self.kind == OBJECT_BREP || self.kind == OBJECT_EXTRUSION
    }
    /// `IsSolid`, when readable. MEASURED: "closed" means closed as a solid -- a tube
    /// closed in one direction only (uncapped cylinder) is OPEN, a sphere is closed.
    fn known_solid(&self) -> Option<bool> {
        (self.surface_like() && self.flags & OBJECT_CLOSED_UNKNOWN == 0)
            .then_some(self.flags & OBJECT_CLOSED != 0)
    }
    /// Whether a mesh is closed (`true`) or has a naked edge (`false`), when it is one of them.
    fn known_closed_mesh(&self) -> Option<bool> {
        (self.kind == OBJECT_MESH && self.flags & OBJECT_CLOSED_UNKNOWN == 0)
            .then_some(self.flags & OBJECT_CLOSED != 0)
    }
    fn polysurface(&self) -> bool {
        self.surface_like() && self.faces > 1
    }
    /// A shape fact, when the host could read the shape facts.
    fn shape(&self, flag: u32) -> Option<bool> {
        let unknown = OBJECT_SHAPE_UNKNOWN
            | if flag == OBJECT_TRIMMED {
                OBJECT_TRIM_UNKNOWN
            } else {
                0
            };
        (self.flags & unknown == 0).then_some(self.flags & flag != 0)
    }
    fn surface(&self) -> bool {
        self.surface_like() && self.faces == 1
    }
    fn non_manifold(&self) -> bool {
        matches!(self.kind, OBJECT_BREP | OBJECT_MESH)
            && (self.flags & OBJECT_SHAPE_UNKNOWN) == 0
            && (self.flags & OBJECT_NON_MANIFOLD) != 0
    }
    fn matches(&self, command: u32) -> bool {
        match command {
            SELECT_CURVES => self.curve(),
            SELECT_SURFACES => self.surface(),
            SELECT_POLYSURFACES => self.polysurface(),
            SELECT_POINTS => self.kind == OBJECT_POINT,
            SELECT_CLOSED_CURVES => self.known_closed() == Some(true),
            SELECT_OPEN_CURVES => self.known_closed() == Some(false),
            SELECT_CLOSED_SURFACES => self.surface() && self.known_solid() == Some(true),
            SELECT_OPEN_SURFACES => self.surface() && self.known_solid() == Some(false),
            SELECT_CLOSED_POLYSURFACES => self.polysurface() && self.known_solid() == Some(true),
            SELECT_OPEN_POLYSURFACES => self.polysurface() && self.known_solid() == Some(false),
            SELECT_EXTRUSIONS => self.kind == OBJECT_EXTRUSION,
            SELECT_MESHES => self.kind == OBJECT_MESH,
            SELECT_POINT_CLOUDS => self.kind == OBJECT_POINT_CLOUD,
            SELECT_OPEN_MESHES => self.known_closed_mesh() == Some(false),
            SELECT_CLOSED_MESHES => self.known_closed_mesh() == Some(true),
            SELECT_LINES => self.curve() && self.shape(OBJECT_LINEAR) == Some(true),
            SELECT_POLYLINES => {
                self.curve()
                    && self.shape(OBJECT_POLYLINE) == Some(true)
                    && self.shape(OBJECT_LINEAR) == Some(false)
            }
            SELECT_PLANAR_CURVES => self.curve() && self.shape(OBJECT_PLANAR) == Some(true),
            SELECT_NON_PLANAR_CURVES => self.curve() && self.shape(OBJECT_PLANAR) == Some(false),
            SELECT_CIRCLES | SELECT_ARCS => self.curve() && self.flags & OBJECT_MATCHED != 0,
            SELECT_PLANAR_SURFACES => self.surface() && self.shape(OBJECT_PLANAR) == Some(true),
            SELECT_TRIMMED_SURFACES => self.surface() && self.shape(OBJECT_TRIMMED) == Some(true),
            SELECT_UNTRIMMED_SURFACES => {
                self.surface() && self.shape(OBJECT_TRIMMED) == Some(false)
            }
            SELECT_BAD_OBJECTS => self.flags & OBJECT_INVALID != 0,
            SELECT_NON_MANIFOLD => self.non_manifold(),
            SELECT_VISIBLE => {
                (self.surface_like() || self.kind == OBJECT_MESH)
                    && self.flags & OBJECT_IN_CROSSING_WINDOW != 0
                    && self.visible_pixels > 0
            }
            SELECT_COLOR => self.normal() && !self.in_instance(),
            SELECT_CONTROLS => self.flags & OBJECT_CAGE_CONTROL != 0,
            c if is_host_matched(c) => self.flags & OBJECT_MATCHED != 0,
            _ => false,
        }
    }
    fn in_instance(&self) -> bool {
        self.flags & OBJECT_IN_INSTANCE != 0 || self.parent.is_some()
    }
    /// Follow a "from parent" attribute (`source` reads it from a row) up the block
    /// instances: the row that decides it and that row's own source. A row outside every
    /// block has no parent, so its layer decides. `None` for a member whose instance is
    /// unknown and for a loop of parents.
    fn inherited<'a>(
        &'a self,
        objects: &'a [ObjectFacts],
        source: fn(&ObjectFacts) -> u32,
    ) -> Option<(&'a ObjectFacts, u32)> {
        let mut row = self;
        // A chain without a loop visits each row at most once.
        for _ in 0..=objects.len() {
            match (source(row), row.parent) {
                (SOURCE_PARENT, Some(parent)) => row = objects.get(parent)?,
                (SOURCE_PARENT, None) if row.in_instance() => return None,
                (SOURCE_PARENT, None) => return Some((row, SOURCE_LAYER)),
                (own, _) => return Some((row, own)),
            }
        }
        None
    }
    /// This object's display color `[r, g, b, a]` from the raw host facts. All precedence
    /// is decided here: the color source, the material source and what
    /// block members take from their instance. A missing fact gives `None`; no other color
    /// is put in its place.
    pub fn resolved_display_color(&self, objects: &[ObjectFacts]) -> Option<[u8; 4]> {
        let (row, source) = self.inherited(objects, |o| o.color_source)?;
        match source {
            SOURCE_LAYER => row.layer_color,
            SOURCE_OBJECT => row.object_color,
            COLOR_SOURCE_MATERIAL => {
                let (row, source) = row.inherited(objects, |o| o.material_source)?;
                match source {
                    SOURCE_LAYER => row.layer_material_color,
                    SOURCE_OBJECT => row.object_material_color,
                    _ => None,
                }
            }
            _ => None,
        }
    }
    /// True when `SelColor` may select this object (visible, unlocked and not in a block;
    /// grouped or not, as for the other filters) and its display color matches `target`.
    pub fn matches_color(&self, objects: &[ObjectFacts], target: ColorQuery) -> bool {
        if !self.matches(SELECT_COLOR) {
            return false;
        }
        let Some([r, g, b, a]) = self.resolved_display_color(objects) else {
            return false;
        };
        match target {
            ColorQuery::Rgb(rgb) => [r, g, b] == rgb,
            ColorQuery::Rgba(rgba) => [r, g, b, a] == rgba,
        }
    }
    /// SelShortCrv's arc length / SelSmall's bounding-box diagonal, reported by the host
    /// as text in the `fingerprint` slot; `None` when unreadable (matches nothing).
    fn measure(&self) -> Option<f64> {
        let value: f64 = strip_py(self.fingerprint.as_deref()?).parse().ok()?;
        (value.is_finite() && value >= 0.0).then_some(value)
    }
    /// `_selection_noun(geom, 1)`.
    fn noun(&self) -> &'static str {
        match self.kind {
            OBJECT_CURVE => "curve",
            OBJECT_BREP if self.faces == 1 => "surface",
            OBJECT_BREP => "polysurface",
            OBJECT_EXTRUSION => "extrusion",
            OBJECT_MESH => "mesh",
            OBJECT_POINT => "point",
            OBJECT_POINT_CLOUD => "point cloud",
            OBJECT_SUBD => "SubD",
            _ => "object",
        }
    }
}

/// The rows to select and how to apply them (APPLY_ADD keeps the selection), or None for
/// an unknown command.
pub fn select(
    command: u32,
    objects: &[ObjectFacts],
    selected: &[&str],
) -> Option<(Vec<usize>, u32)> {
    // `dict.fromkeys` over names: the first row of each name, in document order.
    let distinct = |keep: &dyn Fn(&ObjectFacts) -> bool| -> Vec<usize> {
        let mut seen: Vec<&str> = Vec::new();
        (0..objects.len())
            .filter(|&i| {
                let o = &objects[i];
                keep(o) && !seen.contains(&o.name.as_str()) && {
                    seen.push(&o.name);
                    true
                }
            })
            .collect()
    };
    Some(match command {
        SELECT_ALL => (distinct(&|o| o.selectable()), APPLY_VIEWPORT),
        SELECT_NONE => (Vec::new(), APPLY_VIEWPORT),
        SELECT_INVERT => (
            distinct(&|o| o.selectable() && !selected.contains(&o.name.as_str())),
            APPLY_VIEWPORT,
        ),
        // A type filter adds to the selection ("N curves added to selection."): the
        // current selection rides along as `before` rows, as for APPLY_ADD.
        c if is_type_filter(c) => (
            (0..objects.len())
                .filter(|&i| objects[i].selectable() && objects[i].matches(command))
                .chain((0..selected.len()).map(|i| objects.len() + i))
                .collect(),
            APPLY_ADD,
        ),
        c if c == SELECT_BAD_OBJECTS || c == SELECT_VISIBLE || c == SELECT_CONTROLS => (
            (0..objects.len())
                .filter(|&i| objects[i].selectable() && objects[i].matches(command))
                .collect(),
            APPLY_DOCUMENT,
        ),
        SELECT_NON_MANIFOLD => (
            objects
                .iter()
                .enumerate()
                .filter_map(|(i, o)| (o.normal() && o.matches(command)).then_some(i))
                .collect(),
            APPLY_DOCUMENT,
        ),
        _ => return None,
    })
}

/// The stateless type filters: no prompt, no option, no argument.
pub fn is_type_filter(command: u32) -> bool {
    (SELECT_CURVES..=SELECT_OPEN_CURVES).contains(&command) || TYPE_FILTERS.contains(&command)
}

/// The type filters whose objects the host flags [`OBJECT_MATCHED`].
pub fn is_host_matched(command: u32) -> bool {
    (SELECT_LEADERS..=SELECT_LINETYPE).contains(&command)
        || (SELECT_DIMENSIONS..=SELECT_HATCHES).contains(&command)
        || command == SELECT_ANNOTATION_STYLE
        || matches!(command, SELECT_CIRCLES | SELECT_ARCS)
        || (SELECT_ELLIPSES..=SELECT_DEGREE).contains(&command)
        || (SELECT_SOLIDS..=SELECT_KINKED).contains(&command)
        || matches!(command, SELECT_ORDINATE_DIMENSIONS | SELECT_CENTERMARKS)
        || (SELECT_SUBDS..=SELECT_CLOSED_SUBDS).contains(&command)
}

/// `_added_to_selection`: the report for what the command added. `wanted` are the
/// rows [`select`] returned; `found` the names the host's apply reported. `None`
/// when the command prints nothing (SelNone).
pub fn report(
    command: u32,
    objects: &[ObjectFacts],
    before: &[&str],
    wanted: &[usize],
    found: &[&str],
) -> Option<String> {
    let names: Vec<&str> = match command {
        SELECT_NONE => return None,
        SELECT_ALL | SELECT_INVERT => found.to_vec(),
        _ => wanted
            .iter()
            .filter_map(|&i| {
                objects
                    .get(i)
                    .map(|o| o.name.as_str())
                    .or_else(|| before.get(i.saturating_sub(objects.len())).copied())
            })
            .collect(),
    };
    let line = if is_type_filter(command) || is_threshold(command) {
        added_by_kind(objects, before, &names)
    } else {
        added_line(objects, before, &names)
    };
    if command == SELECT_NON_MANIFOLD {
        let unreadable: Vec<&str> = objects
            .iter()
            .filter(|o| {
                o.normal()
                    && matches!(o.kind, OBJECT_BREP | OBJECT_MESH)
                    && (o.flags & OBJECT_SHAPE_UNKNOWN) != 0
            })
            .map(|o| o.name.as_str())
            .collect();
        if !unreadable.is_empty() {
            return Some(format!(
                "{line} SelNonManifold: {} unreadable {} could not be checked ({}).",
                unreadable.len(),
                plural("object", unreadable.len()),
                unreadable.join(", ")
            ));
        }
    }
    Some(line)
}

/// fnmatch-style match of a SelName pattern, both sides lowercased (`fnmatchcase`
/// on `.lower()`): `*`, `?` and `[...]` classes (`[!...]` negates, `a-z` ranges, a
/// leading `]` is literal; an unclosed `[` is literal).
fn fnmatch(name: &[char], pattern: &[char]) -> bool {
    let Some((&p, rest)) = pattern.split_first() else {
        return name.is_empty();
    };
    match p {
        '*' => (0..=name.len()).any(|i| fnmatch(&name[i..], rest)),
        '?' => !name.is_empty() && fnmatch(&name[1..], rest),
        '[' => {
            let mut j = 0;
            let negate = rest.first() == Some(&'!');
            if negate {
                j += 1;
            }
            if rest.get(j) == Some(&']') {
                j += 1;
            }
            while let Some(&ch) = rest.get(j) {
                if ch == ']' {
                    break;
                }
                j += 1;
            }
            if j >= rest.len() {
                return name.first() == Some(&'[') && fnmatch(&name[1..], rest);
            }
            let Some(class) = rest.get(usize::from(negate)..j) else {
                return false;
            };
            let Some(&c) = name.first() else { return false };
            let mut hit = false;
            let mut k = 0;
            while let Some(&ck) = class.get(k) {
                if class.get(k + 1) == Some(&'-') {
                    if let Some(&ck2) = class.get(k + 2) {
                        hit |= ck <= c && c <= ck2;
                        k += 3;
                        continue;
                    }
                }
                hit |= ck == c;
                k += 1;
            }
            hit != negate
                && rest
                    .get(j + 1..)
                    .is_some_and(|tail| fnmatch(&name[1..], tail))
        }
        _ => name.first() == Some(&p) && fnmatch(&name[1..], rest),
    }
}

fn lower_chars(text: &str) -> Vec<char> {
    text.to_lowercase().chars().collect()
}

/// The user-text wildcard (MEASURED, selection_commands: `?`, `*` and `~`; `~` quotes
/// the next character, a trailing `~` is literal), case-insensitive.
fn text_matches(text: &str, pattern: &str) -> bool {
    enum Tok {
        Any,
        One,
        Lit(char),
    }
    let p: Vec<char> = pattern.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    while let Some(&ch) = p.get(i) {
        toks.push(match ch {
            '~' => {
                if let Some(&next) = p.get(i + 1) {
                    i += 1;
                    Tok::Lit(next)
                } else {
                    Tok::Lit('~')
                }
            }
            '*' => Tok::Any,
            '?' => Tok::One,
            c => Tok::Lit(c),
        });
        i += 1;
    }
    fn go(t: &[char], toks: &[Tok]) -> bool {
        match toks.split_first() {
            None => t.is_empty(),
            Some((Tok::Any, rest)) => (0..=t.len()).any(|i| go(&t[i..], rest)),
            Some((Tok::One, rest)) => !t.is_empty() && go(&t[1..], rest),
            Some((Tok::Lit(c), rest)) => {
                t.first()
                    .is_some_and(|x| x.to_lowercase().eq(c.to_lowercase()))
                    && go(&t[1..], rest)
            }
        }
    }
    go(&text.chars().collect::<Vec<_>>(), &toks)
}

/// A canonical object ID (`8-4-4-4-12` hexadecimal digits), optionally in braces, lowercased.
/// `None` when `text` is not one.
fn canonical_object_id(text: &str) -> Option<String> {
    let t = strip_py(text);
    let t = t
        .strip_prefix('{')
        .map_or(Some(t), |inner| inner.strip_suffix('}'))?;
    let groups: Vec<&str> = t.split('-').collect();
    let widths = [8usize, 4, 4, 4, 12];
    let ok = groups.len() == widths.len()
        && groups
            .iter()
            .zip(widths)
            .all(|(g, w)| g.len() == w && g.chars().all(|c| c.is_ascii_hexdigit()));
    ok.then(|| t.to_ascii_lowercase())
}

/// Target color for `SELECT_COLOR`: RGB (matches any alpha) or explicit RGBA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorQuery {
    Rgb([u8; 3]),
    Rgba([u8; 4]),
}

/// Parse `R,G,B`, `R,G,B,A` (comma or whitespace separated) or `#RRGGBB` / `#RRGGBBAA`.
pub fn parse_color(text: &str) -> Result<ColorQuery, String> {
    let s = strip_py(text);
    if s.is_empty() {
        return Err("no color given".into());
    }
    if let Some(hex) = s.strip_prefix('#') {
        let bytes: Vec<u8> = match hex.len() {
            6 | 8 if hex.is_ascii() => hex
                .as_bytes()
                .chunks_exact(2)
                .map(|pair| {
                    std::str::from_utf8(pair)
                        .ok()
                        .and_then(|digits| u8::from_str_radix(digits, 16).ok())
                })
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| format!("invalid hex color {}", crate::text::repr(s)))?,
            _ => {
                return Err(format!(
                    "invalid hex color {} (expected #RRGGBB or #RRGGBBAA)",
                    crate::text::repr(s)
                ))
            }
        };
        return match *bytes.as_slice() {
            [r, g, b] => Ok(ColorQuery::Rgb([r, g, b])),
            [r, g, b, a] => Ok(ColorQuery::Rgba([r, g, b, a])),
            _ => Err(format!(
                "invalid hex color {} (expected #RRGGBB or #RRGGBBAA)",
                crate::text::repr(s)
            )),
        };
    }
    let parts: Vec<&str> = if s.contains(',') {
        s.split(',').map(strip_py).collect()
    } else {
        s.split_whitespace().collect()
    };
    let mut channels = Vec::with_capacity(parts.len());
    for p in &parts {
        if parts.len() != 3 && parts.len() != 4 {
            break;
        }
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!(
                "invalid color component {} in {} (expected integer 0..255)",
                crate::text::repr(p),
                crate::text::repr(s)
            ));
        }
        let val: u8 = p.parse().map_err(|_| {
            format!(
                "color component {} out of range 0..255 in {}",
                crate::text::repr(p),
                crate::text::repr(s)
            )
        })?;
        channels.push(val);
    }
    match *channels.as_slice() {
        [r, g, b] => Ok(ColorQuery::Rgb([r, g, b])),
        [r, g, b, a] => Ok(ColorQuery::Rgba([r, g, b, a])),
        _ => Err(format!(
            "invalid color {} (expected R,G,B, R,G,B,A, or #RRGGBB)",
            crate::text::repr(s)
        )),
    }
}

/// The property family: `Ok(rows)` (indices into `objects`, then `before`, for
/// [`APPLY_ADD`]) or `Err(refusal line)`. `groups` is the document group table.
pub fn select_property(
    command: u32,
    objects: &[ObjectFacts],
    before: &[&str],
    groups: &[&str],
    args: &[&str],
) -> Option<Result<Vec<usize>, String>> {
    let arg = |i: usize| args.get(i).copied().unwrap_or("");
    let matched: Vec<usize> = match command {
        SELECT_NAME => {
            let pattern = arg(0);
            if pattern.is_empty() {
                return Some(Err("SelName: no object name or pattern given".into()));
            }
            let p = lower_chars(pattern);
            let rows: Vec<usize> = (0..objects.len())
                .filter(|&i| objects[i].normal() && fnmatch(&lower_chars(&objects[i].name), &p))
                .collect();
            if rows.is_empty() {
                return Some(Err(format!(
                    "SelName: no visible, unlocked object matching {}",
                    crate::text::repr(pattern)
                )));
            }
            rows
        }
        SELECT_ID => {
            let typed = arg(0);
            if strip_py(typed).is_empty() {
                return Some(Err("SelID: no object ID given".into()));
            }
            let quoted = crate::text::repr(typed);
            let Some(id) = canonical_object_id(typed) else {
                return Some(Err(format!(
                    "SelID: {quoted} is not an object ID (expected 8-4-4-4-12 hexadecimal digits)"
                )));
            };
            let found: Vec<usize> = (0..objects.len())
                .filter(|&i| {
                    objects[i]
                        .fingerprint
                        .as_deref()
                        .and_then(canonical_object_id)
                        .is_some_and(|other| other == id)
                })
                .collect();
            if found.is_empty() {
                return Some(Err(format!("SelID: no object with ID {quoted}")));
            }
            let rows: Vec<usize> = found.into_iter().filter(|&i| objects[i].normal()).collect();
            if rows.is_empty() {
                return Some(Err(format!(
                    "SelID: the object with ID {quoted} is hidden or locked and cannot be selected"
                )));
            }
            rows
        }
        SELECT_COLOR => {
            let typed = arg(0);
            if strip_py(typed).is_empty() {
                return Some(Err("SelColor: no color given".into()));
            }
            let target = match parse_color(typed) {
                Ok(color) => color,
                Err(reason) => return Some(Err(format!("SelColor: {reason}"))),
            };
            let rows: Vec<usize> = (0..objects.len())
                .filter(|&i| {
                    objects
                        .get(i)
                        .is_some_and(|o| o.matches_color(objects, target))
                })
                .collect();
            if rows.is_empty() {
                return Some(Err("No objects added to selection.".into()));
            }
            rows
        }
        SELECT_GROUP => {
            let name = arg(0);
            if name.is_empty() {
                return Some(Err("SelGroup: no group name given".into()));
            }
            // MEASURED: SelGroup's named lookup is exact and case-sensitive.
            let found: Vec<u32> = (0..groups.len() as u32)
                .filter(|&g| groups[g as usize] == name)
                .collect();
            let quoted = crate::text::repr(name);
            let index = match found.as_slice() {
                [] => return Some(Err(format!("SelGroup: group {quoted} was not found"))),
                [one] => *one,
                many => {
                    return Some(Err(format!(
                        "SelGroup: group name {quoted} is ambiguous ({} matches)",
                        many.len()
                    )))
                }
            };
            let mut seen: Vec<&str> = Vec::new();
            let rows: Vec<usize> = (0..objects.len())
                .filter(|&i| {
                    let o = &objects[i];
                    o.normal() && o.groups.contains(&index) && !seen.contains(&o.name.as_str()) && {
                        seen.push(&o.name);
                        true
                    }
                })
                .collect();
            if rows.is_empty() {
                return Some(Err(format!(
                    "SelGroup: group {quoted} has no visible, unlocked members"
                )));
            }
            rows
        }
        SELECT_KEY | SELECT_VALUE | SELECT_KEY_VALUE => {
            let label = match command {
                SELECT_KEY => "SelKey",
                SELECT_VALUE => "SelValue",
                _ => "SelKeyValue",
            };
            let (key, value) = (arg(0), arg(1));
            if command == SELECT_KEY_VALUE && (key.is_empty() || value.is_empty()) {
                return Some(Err(format!("{label}: key and value are required")));
            }
            if command != SELECT_KEY_VALUE && key.is_empty() {
                return Some(Err(format!("{label}: a pattern is required")));
            }
            let rows: Vec<usize> = (0..objects.len())
                .filter(|&i| {
                    objects[i].normal()
                        && objects[i].user_text.iter().any(|(k, v)| match command {
                            SELECT_KEY => text_matches(k, key),
                            SELECT_VALUE => text_matches(v, key),
                            // the same row, ANDed -- never ORed across rows
                            _ => text_matches(k, key) && text_matches(v, value),
                        })
                })
                .collect();
            if rows.is_empty() {
                // MEASURED (research_preview_14 R6)
                return Some(Err("No objects added to selection.".into()));
            }
            rows
        }
        SELECT_SHORT_CURVES | SELECT_SMALL => {
            let label = if command == SELECT_SHORT_CURVES {
                "SelShortCrv"
            } else {
                "SelSmall"
            };
            let Some(limit) = positive_number(arg(0)) else {
                return Some(Err(format!(
                    "{label}: the limit must be a number greater than 0"
                )));
            };
            let omit_points = command == SELECT_SMALL && arg(1) != "No";
            let rows: Vec<usize> = (0..objects.len())
                .filter(|&i| {
                    let o = &objects[i];
                    o.selectable()
                        && (command == SELECT_SMALL || o.curve())
                        && !(omit_points && o.kind == OBJECT_POINT)
                        // MEASURED: an object exactly at the limit is selected (<=).
                        // OURS for SelSmall: the same inclusive rule as SelShortCrv.
                        && o.measure().is_some_and(|m| m <= limit)
                })
                .collect();
            if rows.is_empty() {
                return Some(Err("No objects added to selection.".into()));
            }
            rows
        }
        _ => return None,
    };
    // Keep the current selection first, then add matches not already in it
    // (case-insensitive; repeated matching names stay, as the host always did).
    let seen: Vec<String> = before.iter().map(|n| n.to_lowercase()).collect();
    let mut rows: Vec<usize> = (0..before.len()).map(|i| objects.len() + i).collect();
    rows.extend(
        matched
            .into_iter()
            .filter(|&i| !seen.contains(&objects[i].name.to_lowercase())),
    );
    Some(Ok(rows))
}

/// What a history/layer/duplicate/word command does: rows to apply (indices into
/// `objects`, then `before`, then `args`) with a mode and the report, a refusal
/// (`APPLY_NONE` + line), or nothing more to do (`APPLY_NONE`, no line: Select's Enter).
pub type Outcome = (Vec<usize>, u32, Option<String>);

/// Whether a layer-table entry (a full path, "Parent::Child") matches a lower-cased
/// SelLayer pattern. A pattern holding "::" is matched against the full path
/// (reference help: `-SelLayer A::B`, `A::*`); a plain name matches the leaf name.
fn layer_entry_matches(entry: &str, pattern: &[char]) -> bool {
    let has_path = pattern.windows(2).any(|w| w == [':', ':']);
    let subject = if has_path {
        entry
    } else {
        entry.rsplit("::").next().unwrap_or(entry)
    };
    fnmatch(&lower_chars(subject), pattern)
}

/// SelLayer, SelLast, SelPrev, SelDup, SelDupAll and Select's typed word.
pub fn select_more(
    command: u32,
    objects: &[ObjectFacts],
    before: &[&str],
    table: &[&str],
    args: &[&str],
) -> Option<Outcome> {
    let (n, b) = (objects.len(), before.len());
    let refuse = |line: &str| Some((Vec::new(), APPLY_NONE, Some(line.to_owned())));
    let plural =
        |count: usize, one: &str, many: &str| if count == 1 { one } else { many }.to_owned();
    Some(match command {
        SELECT_LAYER => {
            let mut raw = strip_py(args.first().copied().unwrap_or(""));
            if raw.chars().count() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
                raw = &raw[1..raw.len() - 1]; // names with spaces are quoted
            }
            if raw.is_empty() {
                return refuse("SelLayer: no layer name given");
            }
            let pattern = lower_chars(raw);
            let matches: Vec<u32> = (0..table.len() as u32)
                .filter(|&i| {
                    table
                        .get(i as usize)
                        .is_some_and(|entry| layer_entry_matches(entry, &pattern))
                })
                .collect();
            let shown = |i: usize| {
                let entry = table.get(i).copied().unwrap_or("");
                if entry.is_empty() {
                    "?"
                } else {
                    entry
                }
            };
            if matches.is_empty() {
                let have: Vec<&str> = (0..table.len()).map(shown).collect();
                return refuse(&format!(
                    "SelLayer: no layer matching {} (the document has: {})",
                    crate::text::repr(raw),
                    have.join(", ")
                ));
            }
            // Every selectable named object on a matching layer. Correction (MEASURED,
            // help Lock: "You cannot select locked objects."; hidden: the recorded Hide
            // inference): the Python host also selected hidden and locked ones.
            let rows: Vec<usize> = (0..n)
                .filter(|&i| objects[i].selectable() && matches.contains(&objects[i].layer))
                .collect();
            let which: Vec<&str> = matches.iter().map(|&i| shown(i as usize)).collect();
            let line = format!(
                "SelLayer: {} {} selected on {}",
                rows.len(),
                plural(rows.len(), "object", "objects"),
                which.join(", ")
            );
            (rows, APPLY_DOCUMENT, Some(line))
        }
        SELECT_LAST | SELECT_PREVIOUS => {
            let Some(&first_arg) = args.first() else {
                return refuse(if command == SELECT_LAST {
                    "SelLast: nothing has been created this session to select (the 'last created objects' set is empty)"
                } else {
                    "SelPrev: there is no previous selection to re-select (a selection has never been made)"
                });
            };
            let history = args.get(1..).unwrap_or(&[]);
            if command == SELECT_LAST && history.is_empty() {
                return refuse(
                    "SelLast: nothing has been created this session to select (the 'last created objects' set is empty)",
                );
            }
            let deselect = first_arg == "1";
            let history_rows = (0..history.len()).map(|i| n + b + 1 + i);
            let (rows, prior): (Vec<usize>, &[&str]) = if deselect {
                (history_rows.collect(), &[])
            } else {
                let seen: Vec<String> = before.iter().map(|x| x.to_lowercase()).collect();
                let mut rows: Vec<usize> = (n..n + b).collect();
                rows.extend(history_rows.filter(|&i| {
                    args.get(i - n - b)
                        .is_some_and(|a| !seen.contains(&a.to_lowercase()))
                }));
                (rows, before)
            };
            let names: Vec<usize> = (0..history.len()).map(|i| n + b + 1 + i).collect();
            let line = added_line(objects, prior, &pool(objects, before, args, &names));
            (
                rows,
                if deselect { APPLY_DOCUMENT } else { APPLY_ADD },
                Some(line),
            )
        }
        SELECT_DUPLICATES | SELECT_ALL_DUPLICATES => {
            // first-seen fingerprint order; every member after the first is a duplicate, and
            // SelDupAll takes the first one as well
            let kept = usize::from(command == SELECT_DUPLICATES);
            let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
            for (i, o) in objects.iter().enumerate() {
                if o.flags & OBJECT_HIDDEN != 0 {
                    continue;
                }
                let Some(fp) = o.fingerprint.as_deref() else {
                    continue;
                };
                match groups.iter_mut().find(|(g, _)| *g == fp) {
                    Some((_, rows)) => rows.push(i),
                    None => groups.push((fp, vec![i])),
                }
            }
            // A locked object still makes its copies duplicates, but is never selected
            // itself (the same Lock correction; hidden objects were always skipped).
            let rows: Vec<usize> = groups
                .into_iter()
                .filter(|(_, rows)| rows.len() > 1)
                .flat_map(|(_, rows)| rows.into_iter().skip(kept))
                .filter(|&i| objects[i].flags & OBJECT_LOCKED == 0)
                .collect();
            let line = match rows.len() {
                0 => "No duplicates found. Nothing added to the selection.".to_owned(),
                k => format!(
                    "Found {k} {}. {k} {} added to selection.",
                    plural(k, "duplicate", "duplicates"),
                    plural(k, "object", "objects")
                ),
            };
            (rows, APPLY_DOCUMENT, Some(line))
        }
        SELECT_WORD => {
            let word = strip_py(args.first().copied().unwrap_or(""));
            if word.is_empty() {
                return Some((Vec::new(), APPLY_NONE, None)); // Enter ends the prompt
            }
            let candidates: Vec<usize> = match word.to_lowercase().as_str() {
                "all" => (0..n).filter(|&i| objects[i].normal()).collect(),
                "none" => return Some((Vec::new(), APPLY_DOCUMENT, None)),
                _ => {
                    let low = word.to_lowercase();
                    if !objects.iter().any(|o| o.name.to_lowercase() == low) {
                        return refuse(&format!("No object named {}", crate::text::repr(word)));
                    }
                    vec![n + b] // the word as typed
                }
            };
            let names = pool(objects, before, args, &candidates);
            let added: Vec<usize> = candidates
                .into_iter()
                .zip(&names)
                .filter(|(_, name)| !before.contains(name))
                .map(|(i, _)| i)
                .collect();
            let line = added_line(objects, &[], &pool(objects, before, args, &added));
            let mut rows: Vec<usize> = (n..n + b).collect();
            rows.extend(added);
            (rows, APPLY_DOCUMENT, Some(line))
        }
        _ => return None,
    })
}

/// Names for combined row indices (objects, then `before`, then `args`).
fn pool<'a>(
    objects: &'a [ObjectFacts],
    before: &[&'a str],
    args: &[&'a str],
    rows: &[usize],
) -> Vec<&'a str> {
    let (n, b) = (objects.len(), before.len());
    rows.iter()
        .filter_map(|&i| match i {
            i if i < n => objects.get(i).map(|o| o.name.as_str()),
            i if i < n + b => before.get(i - n).copied(),
            i => args.get(i - n - b).copied(),
        })
        .collect()
}

/// `_added_to_selection(ctx, names, prior)` over named-object facts.
fn added_line(objects: &[ObjectFacts], prior: &[&str], names: &[&str]) -> String {
    let nouns = added_nouns(objects, prior, names);
    match nouns.as_slice() {
        [] => "No objects added to selection.".to_owned(),
        [first, rest @ ..] if rest.iter().all(|n| n == first) => {
            format!(
                "{} {} added to selection.",
                nouns.len(),
                plural(first, nouns.len())
            )
        }
        _ => format!("{} objects added to selection.", nouns.len()),
    }
}

/// The noun of each named object not already in `prior`.
fn added_nouns(objects: &[ObjectFacts], prior: &[&str], names: &[&str]) -> Vec<&'static str> {
    let prior: Vec<String> = prior.iter().map(|n| n.to_lowercase()).collect();
    names
        .iter()
        .filter(|n| !prior.contains(&n.to_lowercase()))
        // `ctx.geom_by_name`: the first object with that name, case-insensitively
        .filter_map(|n| {
            let low = n.to_lowercase();
            objects.iter().find(|o| o.name.to_lowercase() == low)
        })
        .map(ObjectFacts::noun)
        .collect()
}

/// MEASURED (reference session, 2026-12-17): a type filter that adds objects of more
/// than one kind counts each kind, comma-joined ("1 surface, 1 extrusion added to
/// selection."). OURS: kinds are listed in the order they first appear in `names`.
fn added_by_kind(objects: &[ObjectFacts], prior: &[&str], names: &[&str]) -> String {
    let nouns = added_nouns(objects, prior, names);
    if nouns.is_empty() {
        return "No objects added to selection.".to_owned();
    }
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for noun in nouns {
        match counts.iter_mut().find(|(n, _)| *n == noun) {
            Some((_, c)) => *c += 1,
            None => counts.push((noun, 1)),
        }
    }
    let parts: Vec<String> = counts
        .iter()
        .map(|&(noun, c)| format!("{c} {}", plural(noun, c)))
        .collect();
    format!("{} added to selection.", parts.join(", "))
}

fn plural(noun: &str, count: usize) -> String {
    match (count, noun) {
        (1, _) => noun.to_owned(),
        (_, "mesh") => "meshes".to_owned(),
        _ => format!("{noun}s"),
    }
}

/// A finite number greater than 0, or `None`.
fn positive_number(text: &str) -> Option<f64> {
    let value: f64 = strip_py(text).parse().ok()?;
    (value.is_finite() && value > 0.0).then_some(value)
}

/// SelShortCrv and SelSmall: the commands that take a typed limit.
pub fn is_threshold(command: u32) -> bool {
    command == SELECT_SHORT_CURVES || command == SELECT_SMALL
}

/// The remembered answers of a threshold command: the limit and SelSmall's `OmitPoints`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Threshold {
    pub limit: f64,
    pub omit_points: bool,
}

impl Threshold {
    /// MEASURED: both commands start at 0.001; SelSmall starts with `OmitPoints=Yes`.
    pub const DEFAULT: Threshold = Threshold {
        limit: 0.001,
        omit_points: true,
    };
}

/// What one input did at a threshold prompt.
#[derive(Clone, Debug, PartialEq)]
pub enum ThresholdStep {
    /// Stay at the prompt with these (possibly changed) answers; `message` is a line
    /// to print (a refusal), if any.
    Prompt {
        state: Threshold,
        message: Option<String>,
    },
    /// Run the selection with these answers; the host remembers them only now.
    Done(Threshold),
}

/// The prompt of a threshold command over the current answers. MEASURED text:
/// `Maximum length of curve to select <0.001>:` and
/// `Maximum length of bounding box diagonal <0.001> ( OmitPoints=Yes ):`.
pub fn threshold_prompt(command: u32, state: Threshold) -> Option<String> {
    Some(match command {
        SELECT_SHORT_CURVES => format!("Maximum length of curve to select <{}>:", state.limit),
        SELECT_SMALL => format!(
            "Maximum length of bounding box diagonal <{}> ( OmitPoints={} ):",
            state.limit,
            yes_no(state.omit_points)
        ),
        _ => return None,
    })
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "Yes"
    } else {
        "No"
    }
}

/// One line typed at a threshold prompt (Esc never reaches here: the host cancels the
/// command and keeps its remembered answers). Enter (empty) accepts the default shown; a
/// number > 0 is the limit; SelSmall's `OmitPoints` toggles by any prefix of its name
/// (OURS: typing a toggle option's name flips it, as clicking it does) or takes
/// `OmitPoints=Yes|No`. Anything else re-prompts with a refusal.
pub fn threshold_step(command: u32, state: Threshold, text: &str) -> Option<ThresholdStep> {
    threshold_prompt(command, state)?;
    let text = strip_py(text);
    if text.is_empty() {
        return Some(ThresholdStep::Done(state));
    }
    let stay = |state: Threshold, message: String| {
        Some(ThresholdStep::Prompt {
            state,
            message: Some(message),
        })
    };
    if let Ok(value) = text.parse::<f64>() {
        // OURS refusal text: a non-positive or non-finite limit re-prompts.
        return if value.is_finite() && value > 0.0 {
            Some(ThresholdStep::Done(Threshold {
                limit: value,
                ..state
            }))
        } else {
            stay(state, "The value must be a number greater than 0.".into())
        };
    }
    if command == SELECT_SMALL {
        let (name, value) = match text.split_once('=') {
            Some((n, v)) => (strip_py(n), Some(strip_py(v).to_ascii_lowercase())),
            None => (text, None),
        };
        if !name.is_empty() && "omitpoints".starts_with(&name.to_ascii_lowercase()) {
            let omit_points = match value.as_deref() {
                None => !state.omit_points,
                Some("yes" | "y" | "true") => true,
                Some("no" | "n" | "false") => false,
                Some(_) => return stay(state, "OmitPoints takes Yes or No.".into()),
            };
            return Some(ThresholdStep::Prompt {
                state: Threshold {
                    omit_points,
                    ..state
                },
                message: None,
            });
        }
    }
    // OURS refusal text.
    stay(state, format!("Unknown command: {text}"))
}

/// Python `str.strip()`.
fn strip_py(text: &str) -> &str {
    crate::protocol::strip(text)
}

/// One host object row.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SelectionObject {
    pub name: *const u8,
    pub name_len: usize,
    pub kind: u32,
    pub flags: u32,
    pub faces: u32,
    /// `Attributes.LayerIndex`.
    pub layer: u32,
    /// Group-table indices this object belongs to.
    pub groups: *const u32,
    pub group_count: usize,
    /// User text, flattened `key, value, key, value, ...`.
    pub user_text: *const crate::TextRef,
    pub user_text_count: usize,
    /// SelDup's geometry fingerprint; null means unreadable.
    pub fingerprint: *const u8,
    pub fingerprint_len: usize,
}

/// In: command, object rows, names (selection before), and for the report the
/// wanted rows and found names. Out: rows to select, apply mode, report text.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SelectionRequest {
    pub version: u32,
    pub size: u32,
    pub command: u32,
    /// Out: `APPLY_*`.
    pub apply: u32,
    pub objects: *const SelectionObject,
    pub object_count: usize,
    pub before: *const crate::TextRef,
    pub before_count: usize,
    /// Report only: the rows `nc_selection_compute` returned.
    pub wanted: *const u32,
    pub wanted_count: usize,
    /// Report only: the names the host's apply found.
    pub found: *const crate::TextRef,
    pub found_count: usize,
    /// Compute out: rows to select (`count` is the required length on CAPACITY).
    pub rows: *mut u32,
    pub rows_capacity: usize,
    pub rows_len: usize,
    /// Report out: the line; `has_report` 0 when the command prints nothing.
    pub report: *mut u8,
    pub report_capacity: usize,
    pub report_len: usize,
    pub has_report: u32,
    pub reserved: u32,
    /// Property commands: the document group-table names, and the typed answers.
    pub groups: *const crate::TextRef,
    pub group_count: usize,
    pub arguments: *const crate::TextRef,
    pub argument_count: usize,
}

const MAX_SLICE_LEN: usize = 1 << 20;

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
}

impl Span {
    fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

fn validate_span<T>(
    ptr: *const T,
    len: usize,
    max_len: Option<usize>,
) -> Result<Option<Span>, i32> {
    if let Some(limit) = max_len {
        if len > limit {
            return Err(MALFORMED);
        }
    }
    if len == 0 {
        return Ok(None);
    }
    if ptr.is_null() {
        return Err(MALFORMED);
    }
    let addr = ptr as usize;
    let align = std::mem::align_of::<T>();
    if align > 1 && !addr.is_multiple_of(align) {
        return Err(MALFORMED);
    }
    let bytes = len
        .checked_mul(std::mem::size_of::<T>())
        .filter(|&b| b <= isize::MAX as usize)
        .ok_or(MALFORMED)?;
    let end = addr.checked_add(bytes).ok_or(MALFORMED)?;
    Ok(Some(Span { start: addr, end }))
}

fn validate_disjoint(mutable: &[Span], input: Option<Span>) -> Result<(), i32> {
    if let Some(span) = input {
        if mutable.iter().any(|m| m.overlaps(span)) {
            return Err(MALFORMED);
        }
    }
    Ok(())
}

unsafe fn slice<'a, T>(ptr: *const T, len: usize, mutable: &[Span]) -> Result<&'a [T], i32> {
    let span = validate_span(ptr, len, Some(MAX_SLICE_LEN))?;
    validate_disjoint(mutable, span)?;
    match span {
        None => Ok(&[]),
        Some(_) => Ok(std::slice::from_raw_parts(ptr, len)),
    }
}

unsafe fn text<'a>(ptr: *const u8, len: usize, mutable: &[Span]) -> Result<&'a str, i32> {
    std::str::from_utf8(slice(ptr, len, mutable)?).map_err(|_| MALFORMED)
}

unsafe fn names<'a>(refs: &[crate::TextRef], mutable: &[Span]) -> Result<Vec<&'a str>, i32> {
    refs.iter().map(|r| text(r.text, r.len, mutable)).collect()
}

unsafe fn objects(rows: &[SelectionObject], mutable: &[Span]) -> Result<Vec<ObjectFacts>, i32> {
    rows.iter()
        .map(|r| {
            if r.kind > OBJECT_MESH || r.flags > OBJECT_FLAGS || r.user_text_count % 2 != 0 {
                return Err(MALFORMED);
            }
            let user = names(slice(r.user_text, r.user_text_count, mutable)?, mutable)?;
            let fingerprint = if r.fingerprint.is_null() {
                if r.fingerprint_len != 0 {
                    return Err(MALFORMED);
                }
                None
            } else {
                Some(text(r.fingerprint, r.fingerprint_len, mutable)?.to_owned())
            };
            Ok(ObjectFacts {
                name: text(r.name, r.name_len, mutable)?.to_owned(),
                kind: r.kind,
                flags: r.flags,
                faces: r.faces,
                layer: r.layer,
                fingerprint,
                visible_pixels: 0,
                // The C interface has no color facts: only the native host runs SelColor.
                color_source: SOURCE_UNKNOWN,
                material_source: SOURCE_UNKNOWN,
                object_color: None,
                layer_color: None,
                object_material_color: None,
                layer_material_color: None,
                parent: None,
                groups: slice(r.groups, r.group_count, mutable)?.to_vec(),
                user_text: user
                    .chunks(2)
                    .map(|kv| (kv[0].to_owned(), kv[1].to_owned()))
                    .collect(),
            })
        })
        .collect()
}

unsafe fn read_request(
    request: *mut SelectionRequest,
    need_rows: bool,
) -> Result<(SelectionRequest, Vec<Span>), i32> {
    let req_span = validate_span(request as *const SelectionRequest, 1, None)?.ok_or(MALFORMED)?;
    let req = std::ptr::read(request);
    header_ok(
        req.version,
        req.size,
        std::mem::size_of::<SelectionRequest>(),
    )?;
    if req.reserved != 0 {
        return Err(MALFORMED);
    }
    let rows_span = if need_rows {
        validate_span(req.rows as *const u32, req.rows_capacity, None)?
    } else {
        None
    };
    let report_span = validate_span(req.report as *const u8, req.report_capacity, None)?;
    if let (Some(a), Some(b)) = (rows_span, report_span) {
        if a.overlaps(b) {
            return Err(MALFORMED);
        }
    }
    if let Some(a) = rows_span {
        if req_span.overlaps(a) {
            return Err(MALFORMED);
        }
    }
    if let Some(b) = report_span {
        if req_span.overlaps(b) {
            return Err(MALFORMED);
        }
    }
    let mut mutable = vec![req_span];
    if let Some(s) = rows_span {
        mutable.push(s);
    }
    if let Some(s) = report_span {
        mutable.push(s);
    }
    Ok((req, mutable))
}

fn guarded(f: impl FnOnce() -> Result<i32, i32>) -> i32 {
    catch_unwind(AssertUnwindSafe(|| f().unwrap_or_else(|status| status))).unwrap_or(crate::FAILED)
}

/// Rows to select for `command` (replacing the selection) and the apply mode.
///
/// # Safety
/// `request` must be null or a valid record whose spans are readable/writable.
#[no_mangle]
pub unsafe extern "C" fn nc_selection_compute(request: *mut SelectionRequest) -> i32 {
    guarded(|| {
        let (r, mutable) = read_request(request, true)?;
        let objects = objects(slice(r.objects, r.object_count, &mutable)?, &mutable)?;
        let before = names(slice(r.before, r.before_count, &mutable)?, &mutable)?;
        let groups = names(slice(r.groups, r.group_count, &mutable)?, &mutable)?;
        let args = names(slice(r.arguments, r.argument_count, &mutable)?, &mutable)?;
        let (rows, apply, refusal) = match select(r.command, &objects, &before) {
            Some((rows, apply)) => (rows, apply, None),
            None => match select_property(r.command, &objects, &before, &groups, &args) {
                Some(Ok(rows)) => (rows, APPLY_ADD, None),
                Some(Err(line)) => (Vec::new(), APPLY_NONE, Some(line)),
                None => {
                    select_more(r.command, &objects, &before, &groups, &args).ok_or(MALFORMED)?
                }
            },
        };
        if rows.len() > u32::MAX as usize {
            return Err(MALFORMED);
        }
        let has_report = refusal.is_some();
        let report_bytes = refusal.as_deref().unwrap_or("").as_bytes();
        // Check BOTH output buffer capacities before mutating either buffer.
        if (has_report && report_bytes.len() > r.report_capacity) || rows.len() > r.rows_capacity {
            if has_report {
                (*request).report_len = report_bytes.len();
            }
            (*request).rows_len = rows.len();
            return Ok(CAPACITY);
        }
        if has_report {
            if !report_bytes.is_empty() {
                std::ptr::copy_nonoverlapping(report_bytes.as_ptr(), r.report, report_bytes.len());
            }
            (*request).report_len = report_bytes.len();
            (*request).has_report = 1;
        } else {
            (*request).report_len = 0;
            (*request).has_report = 0;
        }
        for (i, &row) in rows.iter().enumerate() {
            std::ptr::write(r.rows.add(i), row as u32);
        }
        (*request).rows_len = rows.len();
        (*request).apply = apply;
        Ok(OK)
    })
}

/// The report line for what `command` added (`has_report` 0: prints nothing).
///
/// # Safety
/// As for `nc_selection_compute`.
#[no_mangle]
pub unsafe extern "C" fn nc_selection_report(request: *mut SelectionRequest) -> i32 {
    guarded(|| {
        let (r, mutable) = read_request(request, false)?;
        let objects = objects(slice(r.objects, r.object_count, &mutable)?, &mutable)?;
        let before = names(slice(r.before, r.before_count, &mutable)?, &mutable)?;
        let found = names(slice(r.found, r.found_count, &mutable)?, &mutable)?;
        let wanted: Vec<usize> = slice(r.wanted, r.wanted_count, &mutable)?
            .iter()
            .map(|&i| i as usize)
            .collect();
        if wanted.iter().any(|&i| i >= objects.len() + before.len())
            || !((SELECT_ALL..=SELECT_KEY_VALUE).contains(&r.command)
                || r.command == SELECT_ID
                || r.command == SELECT_NON_MANIFOLD
                || is_type_filter(r.command)
                || r.command == SELECT_BAD_OBJECTS
                || is_threshold(r.command))
        // later ids report from compute
        {
            return Err(MALFORMED);
        }
        let line = report(r.command, &objects, &before, &wanted, &found);
        let bytes = line.as_deref().unwrap_or("").as_bytes();
        if line.is_some() && bytes.len() > r.report_capacity {
            (*request).report_len = bytes.len();
            return Ok(CAPACITY);
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), r.report, bytes.len());
        }
        (*request).report_len = bytes.len();
        (*request).has_report = u32::from(line.is_some());
        Ok(OK)
    })
}

/// `input` of [`ThresholdRequest`]: only render the prompt, or feed one typed line.
pub const THRESHOLD_PROMPT_ONLY: u32 = 0;
pub const THRESHOLD_LINE: u32 = 1;

/// One step of SelShortCrv / SelSmall's prompt. In: the command, the current answers
/// and (for [`THRESHOLD_LINE`]) the typed line. Out: `done`, the new answers, the next
/// prompt and an optional line to print.
#[repr(C)]
pub struct ThresholdRequest {
    pub version: u32,
    pub size: u32,
    pub command: u32,
    pub input: u32,
    pub text: *const u8,
    pub text_len: usize,
    /// In/out: the limit (0 = never answered: the defaults) and `OmitPoints` (0/1).
    pub limit: f64,
    pub omit_points: u32,
    /// Out: 1 when the selection should run with the answers now in the record.
    pub done: u32,
    pub prompt: *mut u8,
    pub prompt_capacity: usize,
    pub prompt_len: usize,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub message_len: usize,
    pub has_message: u32,
    pub reserved: u32,
}

unsafe fn put(text: &str, out: *mut u8, capacity: usize, len: &mut usize) -> bool {
    *len = text.len();
    if text.len() > capacity {
        return false;
    }
    if !text.is_empty() {
        std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    }
    true
}

/// Render or advance a threshold prompt.
///
/// # Safety
/// `request` must be null or a valid record whose spans are readable/writable.
#[no_mangle]
pub unsafe extern "C" fn nc_selection_threshold(request: *mut ThresholdRequest) -> i32 {
    guarded(|| {
        let r = request.as_mut().ok_or(MALFORMED)?;
        header_ok(r.version, r.size, std::mem::size_of::<ThresholdRequest>())?;
        if r.omit_points > 1 || r.limit.is_nan() || r.limit.is_infinite() {
            return Err(MALFORMED);
        }
        // A limit of 0 (or less) means "never answered": the measured defaults.
        let state = if r.limit > 0.0 {
            Threshold {
                limit: r.limit,
                omit_points: r.omit_points == 1,
            }
        } else {
            Threshold::DEFAULT
        };
        let (state, done, message) = match r.input {
            THRESHOLD_PROMPT_ONLY => (state, false, None),
            THRESHOLD_LINE => {
                // The prompt/message out-buffers and the record itself are written below;
                // the typed line must not alias any of them.
                let mut mutable = vec![validate_span(
                    r as *const ThresholdRequest as *const u8,
                    std::mem::size_of::<ThresholdRequest>(),
                    None,
                )?
                .ok_or(MALFORMED)?];
                mutable.extend(validate_span(
                    r.prompt as *const u8,
                    r.prompt_capacity,
                    None,
                )?);
                mutable.extend(validate_span(
                    r.message as *const u8,
                    r.message_capacity,
                    None,
                )?);
                let line = text(r.text, r.text_len, &mutable)?;
                match threshold_step(r.command, state, line).ok_or(MALFORMED)? {
                    ThresholdStep::Done(s) => (s, true, None),
                    ThresholdStep::Prompt { state, message } => (state, false, message),
                }
            }
            _ => return Err(MALFORMED),
        };
        let prompt = threshold_prompt(r.command, state).ok_or(MALFORMED)?;
        let fits = put(&prompt, r.prompt, r.prompt_capacity, &mut r.prompt_len)
            & put(
                message.as_deref().unwrap_or(""),
                r.message,
                r.message_capacity,
                &mut r.message_len,
            );
        if !fits {
            return Ok(CAPACITY);
        }
        r.limit = state.limit;
        r.omit_points = u32::from(state.omit_points);
        r.done = u32::from(done);
        r.has_message = u32::from(message.is_some());
        Ok(OK)
    })
}

/// The option prompt of SelEllipse, SelPeriodic, SelRational and SelDegree (#1836,
/// #1837, #1852, #1853): Yes/No toggles and, for SelDegree, the degree. OURS prompt
/// and refusal texts.
#[derive(Clone, Debug, PartialEq)]
pub struct OptionPrompt {
    pub command: u32,
    /// `(name, value)` in prompt order.
    pub toggles: Vec<(&'static str, bool)>,
}

/// What one line did at an [`OptionPrompt`].
#[derive(Clone, Debug, PartialEq)]
pub enum OptionStep {
    /// Stay at the prompt; `message` is a refusal to print, if any.
    Prompt(Option<String>),
    /// Run with the toggles and, for SelDegree, this degree.
    Done(Option<u32>),
    /// Enter at SelDegree's prompt with no degree: cancel.
    Cancel,
}

impl OptionPrompt {
    /// The prompt of `command`, `None` when it has no options.
    pub fn new(command: u32) -> Option<Self> {
        let toggles = match command {
            SELECT_ELLIPSES => vec![("IncludeCircles", false)],
            SELECT_PERIODIC | SELECT_RATIONAL | SELECT_DEGREE => {
                vec![("Curves", true), ("Surfaces", true)]
            }
            _ => return None,
        };
        Some(Self { command, toggles })
    }

    /// A toggle's value (`false` when the command has no such toggle).
    pub fn value(&self, name: &str) -> bool {
        self.toggles.iter().any(|&(n, v)| n == name && v)
    }

    pub fn prompt(&self) -> String {
        let options: Vec<String> = self
            .toggles
            .iter()
            .map(|(n, v)| format!("{n}={}", yes_no(*v)))
            .collect();
        let head = if self.command == SELECT_DEGREE {
            "Degree of curves and surfaces to select"
        } else {
            "Press Enter to select"
        };
        format!("{head} ( {} ):", options.join(" "))
    }

    /// One typed line: a toggle's name (or prefix) flips it, `Name=Yes|No` sets it,
    /// Enter runs (SelDegree: cancels), and at SelDegree a whole number >= 1 runs.
    pub fn step(&mut self, text: &str) -> OptionStep {
        let text = strip_py(text);
        let degree = self.command == SELECT_DEGREE;
        let run = |me: &Self, d: Option<u32>| {
            if me.toggles.len() == 2 && me.toggles.iter().all(|t| !t.1) {
                OptionStep::Prompt(Some(
                    "Curves and Surfaces are both No: nothing to select.".into(),
                ))
            } else {
                OptionStep::Done(d)
            }
        };
        if text.is_empty() {
            return if degree {
                OptionStep::Cancel
            } else {
                run(self, None)
            };
        }
        if degree {
            if let Ok(d) = text.parse::<i64>() {
                return if d >= 1 {
                    run(self, Some(d as u32))
                } else {
                    OptionStep::Prompt(Some(
                        "The degree must be a whole number of 1 or more.".into(),
                    ))
                };
            }
            if text.parse::<f64>().is_ok() {
                return OptionStep::Prompt(Some(
                    "The degree must be a whole number of 1 or more.".into(),
                ));
            }
        }
        let (name, value) = match text.split_once('=') {
            Some((n, v)) => (strip_py(n), Some(strip_py(v).to_ascii_lowercase())),
            None => (text, None),
        };
        let lower = name.to_ascii_lowercase();
        let found = self
            .toggles
            .iter_mut()
            .find(|(n, _)| !lower.is_empty() && n.to_ascii_lowercase().starts_with(&lower));
        let Some((n, v)) = found else {
            return OptionStep::Prompt(Some(format!("Unknown command: {text}")));
        };
        *v = match value.as_deref() {
            None => !*v,
            Some("yes" | "y" | "true") => true,
            Some("no" | "n" | "false") => false,
            Some(_) => return OptionStep::Prompt(Some(format!("{n} takes Yes or No."))),
        };
        OptionStep::Prompt(None)
    }
}
