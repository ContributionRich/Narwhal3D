//! Curve tools the host runs itself: Points, Lines, EvaluatePt, CloseCrv, MatchCrvDir,
//! InsertKnot, InsertControlPoint (#1290), InsertKink (#1209), RemoveKnot (#1208),
//! RemoveControlPoint (#1291, in `remove_point.rs`), ExtractSubCrv (#1206), DeleteSubCrv
//! (#91), InsertLineIntoCrv (#1368), CrvSeam (#91), SrfSeam (#1372), MergeCrv (#1211),
//! JoinCopy and Align (#94, in `align.rs`), Connect (#1435) and Smash (#1432, in
//! `connect_smash.rs`).
//! Weight (#1441), SetPt (#1431) and Fair (#1434).
//! ExtractSubCrv (#1206), DeleteSubCrv (#91), InsertLineIntoCrv (#1368), CrvSeam (#91),
//! SrfSeam (#1372), Bend (#1437), MergeCrv (#1211), JoinCopy and Align (#94, in `align.rs`).
//!
//! Ported from `narwhal3d/commands.py` (PointsCmd, LinesCmd, EvaluatePtCmd, CloseCrvCmd,
//! MatchCrvDirCmd, InsertKnotCmd, JoinCopyCmd): the same prompts, options, defaults,
//! report lines, object names (`next_name`) and layers. Every edit is exact on the
//! curve's own NURBS (an endpoint CV moved, a knot inserted by Boehm's algorithm, a curve
//! reversed) and is ONE Undo record; nothing is tessellated.
//!
//! OURS (intended differences, reported):
//! - Typed object names answer by the object's name, else its id string (as measure.rs).
//! - InsertKnot's closest parameter is pure_core's exact `nearest::search`; Python samples.
use super::{App, Changed};
use narwhal_pure_core::curve_regions::Planar;
// The affine transform commands (ScaleNU, Shear, ArrayCrv): a child module sharing the running-tool state.
#[path = "xform_cmds.rs"]
mod xform_cmds;
// DupMeshEdge, ExtractMeshFaces, SwapMeshEdge: a child module sharing the running-tool state.
#[path = "meshpick.rs"]
mod meshpick;
// Align (#94): a child module, so it shares this module's running-tool state.
#[path = "align.rs"]
mod align;
// SrfSeam (#1372): a child module, so it shares this module's running-tool state.
#[path = "srf_seam.rs"]
mod srf_seam;
// SrfPtGrid (#1371): a child module, so it shares this module's running-tool state.
#[path = "srf_pt_grid.rs"]
mod srf_pt_grid;
// MeshPlane, MeshCylinder, MeshCone (#1451-#1453): a child module sharing the running-tool state.
#[path = "mesh_prims.rs"]
pub(crate) mod mesh_prims;
// PointsFromUV (#1463): a child module, so it shares this module's running-tool state.
#[path = "points_uv.rs"]
pub(super) mod points_uv;
// DraftAnglePoint (#1900): a child module, as PointsFromUV.
#[path = "draft_angle_point.rs"]
mod draft_angle_point;
// InterpCrvOnSrf (#1558): a child module, so it shares this module's running-tool state.
#[path = "interp_on_srf.rs"]
mod interp_on_srf;
// ShortPath (#91): the same.
#[path = "short_path.rs"]
mod short_path;
// ExtendCrvOnSrf (#1559): a child module, so it shares this module's running-tool state.
#[path = "extend_crv_on_srf.rs"]
mod extend_crv_on_srf;
// CenterMark (#1428): a child module, so it shares this module's running-tool state.
#[path = "center_mark_cmd.rs"]
mod center_mark_cmd;
// RemoveControlPoint (#1291): a child module, so it shares this module's running-tool state.
#[path = "remove_point.rs"]
mod remove_point;
// MoveUVN (#1533): the same as Weight.
#[path = "move_uvn.rs"]
mod move_uvn;
// Weight (#1441): a child module, so it shares this module's running-tool state.
#[path = "weight.rs"]
mod weight;
// SetPt (#1431): a child module, so it shares this module's running-tool state.
#[path = "set_pt.rs"]
mod set_pt;
// Fair (#1434): a child module, so it shares this module's running-tool state.
#[path = "fair.rs"]
mod fair;
// ModifyRadius (#1580) and AlignProfiles (#1581): the same.
#[path = "align_profiles.rs"]
mod align_profiles;
#[path = "modify_radius.rs"]
mod modify_radius;
// SoftEditCrv (#1586): the same.
#[path = "soft_edit_crv.rs"]
mod soft_edit_crv;
// SoftMove (#1826): the same.
#[path = "soft_move.rs"]
mod soft_move;
// HBar (#91): the same.
#[path = "hbar.rs"]
mod hbar;
// EndBulge (#1645): the same.
#[path = "end_bulge.rs"]
mod end_bulge;
// Bend (#1437): a child module, so it shares this module's running-tool state.
#[path = "bend.rs"]
pub(in crate::app) mod bend;
// OffsetMultiple (#1532): the same.
#[path = "offset_multiple.rs"]
mod offset_multiple;
// Maelstrom (#1884): the same.
#[path = "maelstrom.rs"]
mod maelstrom;
// Taper (#94): the same.
#[path = "taper.rs"]
mod taper;
// Stretch (#94): the same.
#[path = "stretch.rs"]
mod stretch;
// InsertControlPoint with ChangeShape=Yes (#1436): a child module, so it shares this
// module's running-tool state.
#[path = "insert_moved.rs"]
mod insert_moved;
// PolygonCount (#1456): a child module, so it shares this module's running-tool state.
#[path = "polygon_count.rs"]
mod polygon_count;
// AddNgonsToMesh, DeleteMeshNgons (#1793, #1794): a child module, so it shares this
// module's running-tool state.
#[path = "mesh_ngons.rs"]
mod mesh_ngons;
// TiltView (#1464): a child module, so it shares this module's running-tool state.
#[path = "tilt_view.rs"]
mod tilt_view;
// LayerBook (#1546): a child module, so it shares this module's running-tool state.
#[path = "layer_book.rs"]
mod layer_book;
// GCon (#1485): a child module, so it shares this module's running-tool state.
#[path = "gcon.rs"]
mod gcon;
// ShowEnds (#1457): a child module, so it shares this module's running-tool state.
#[path = "show_ends.rs"]
mod show_ends;
// RemoveMultiKnot (#91): a child module, so it shares this module's running-tool state.
#[path = "remove_line.rs"]
mod remove_line;
// ExtractLineTypeSegments (#1888): a child module, so it shares this module's running-tool state.
#[path = "ltseg.rs"]
mod ltseg;

#[path = "remove_multi_knot.rs"]
mod remove_multi_knot;
// PlanarMesh (#1566): a child module, so it shares this module's running-tool state.
#[path = "planar_mesh.rs"]
mod planar_mesh;
// DivideAlongCreases (#1582): a child module, for the same reason.
#[path = "divide_creases.rs"]
mod divide_creases;
// MeshOutline (#1556): a child module, for the same reason.
#[path = "mesh_outline.rs"]
mod mesh_outline;
// InsertEditPoint (#1632): a child module, so it shares this module's running-tool state.
#[path = "insert_edit_point.rs"]
mod insert_edit_point;
// MeshPolyline (#1455): a child module, so it shares this module's running-tool state.
#[path = "mesh_polyline.rs"]
mod mesh_polyline;
// MeshFromPoints (#1653): a child module, so it shares this module's running-tool state.
#[path = "mesh_from_points.rs"]
mod mesh_from_points;
// PointCloud (#1738 family): a child module, so it shares this module's running-tool state.
#[path = "point_cloud.rs"]
mod point_cloud;
// ReducePointCloud (#1886): a child module, so it shares this module's running-tool state.
#[path = "reduce_point_cloud.rs"]
mod reduce_point_cloud;
// ZoomTarget (#1822): a child module, so it shares this module's running-tool state.
#[path = "zoom_target.rs"]
mod zoom_target;
// AddGuide, RemoveGuide (#91): the same.
#[path = "guides.rs"]
pub(super) mod guides;
// MeshTorus (#1454): a child module, so it shares this module's running-tool state.
#[path = "mesh_torus.rs"]
mod mesh_torus;
// ExtractMeshEdges (#1517): a child module, so it shares this module's running-tool state.
#[path = "extract_mesh_edges.rs"]
mod extract_mesh_edges;
// CollapseMeshFace(s), Unweld(Edge), WeldEdge (#1673-#1683): a child module.
#[path = "mesh_collapse.rs"]
pub(in crate::app) mod mesh_collapse;
// OffsetMesh (#1742): a child module, for the same reason.
#[path = "offset_mesh.rs"]
pub(in crate::app) mod offset_mesh;
// MergeFaces (#1790): a child module.
#[path = "mesh_merge_faces.rs"]
mod mesh_merge_faces;
// RepairMesh (#1792): a child module, for the same reason.
#[path = "repair_mesh.rs"]
mod repair_mesh;
// BoxEdit (#1841): a child module, for the same reason.
#[path = "box_edit.rs"]
mod box_edit;
// AlignVertices (#1518): a child module, for the same reason.
#[path = "align_vertices.rs"]
mod align_vertices;
// MatchMeshEdge (#1747): the same.
#[path = "match_mesh_edge.rs"]
mod match_mesh_edge;
// TextObject (#1751): the same.
#[path = "text_object.rs"]
mod text_object;
// SelNakedMeshEdgePt and SelConnectedMeshFaces (#1686, #1687): the same.
#[path = "sel_mesh.rs"]
pub(super) mod sel_mesh;
// SelMeshEdges (#1912) and SelEdgeLoop (#1911): the same.
#[path = "sel_mesh_edges.rs"]
pub(super) mod sel_mesh_edges;

// ExtractConnectedMeshFaces and ExtractMeshFacesBy... (#1665-#1670): the same.
#[path = "mesh_extract_cmds.rs"]
mod mesh_extract_cmds;
// SelBox and SelVolumeSphere (#95): a child module, for the same reason.
#[path = "select_volume.rs"]
mod select_volume;
// PointGrid (#1295): a child module, for the same reason.
#[path = "point_grid.rs"]
mod point_grid;
// SelRectangular, SelCircular, SelFence, Lasso (#1729-#1732): the same.
#[path = "select_region.rs"]
mod select_region;
// ScaleTextHeight (#1226): the same.
#[path = "scale_text_height.rs"]
mod scale_text_height;
// SplitKink and EqualizeKnots (#1846, #1845), ChamferCorners (#1840): the same.
#[path = "chamfer_corners.rs"]
mod chamfer_corners;
#[path = "split_kink.rs"]
mod split_kink;
// DrapePt (#1771): the same.
#[path = "drape_pt.rs"]
mod drape_pt;
// Drape (#1770): the same.
#[path = "drape.rs"]
mod drape;
// HatchScale (#1752): the same.
#[path = "hatch_scale.rs"]
mod hatch_scale;
// DevLoft (#1720): a child module, so it shares this module's running-tool state.
#[path = "dev_loft.rs"]
mod dev_loft;
// Ribbon (#1459): a child module, so it shares this module's running-tool state.
#[path = "ribbon.rs"]
mod ribbon;
// MeshFromLines (#1506), RevCloud (#1507), 3DFace (#1509): child modules sharing the
// running-tool state.
#[path = "face3d.rs"]
mod face3d;
#[path = "mesh_from_lines.rs"]
mod mesh_from_lines;
// Mesh, ReduceMesh, MeshToNURB: a child module sharing the running-tool state.
#[path = "mesh_convert.rs"]
mod mesh_convert;
// ShrinkWrap (#1885), QuadRemesh (#1883), CreateRegions (#1876): the same.
#[path = "create_regions.rs"]
mod create_regions;
#[path = "rev_cloud.rs"]
mod rev_cloud;
#[path = "shrink_wrap.rs"]
mod shrink_wrap;
// IntersectTwoSets (#91): a child module sharing the running-tool state.
#[path = "intersect_two_sets.rs"]
mod intersect_two_sets;
// CSec (#1869): the same.
#[path = "csec.rs"]
mod csec;
// PolylineOnMesh (#1648), MeshSplit (#1654): a child module sharing the running-tool state.
#[path = "mesh_on_split.rs"]
mod mesh_on_split;
// MeshTrim (#1744): the same.
#[path = "mesh_trim.rs"]
mod mesh_trim;
// Radius and Diameter SubCrv (#62): the same.
#[path = "radius_part.rs"]
mod radius_part;
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
pub(super) use center_mark_cmd::Options as CenterMarkOptions;
pub(super) use mesh_extract_cmds::Options as MeshExtractOptions;
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::Nurbs;
pub(super) use set_pt::Options as SetPtOptions;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Points,
    Lines,
    EvaluatePt,
    CloseCrv,
    MatchCrvDir,
    InsertKnot,
    InsertControlPoint,
    InsertKink,
    InsertEditPoint,
    RemoveKnot,
    RemoveMultiKnot,
    SplitKink,
    EqualizeKnots,
    ChamferCorners,
    ExtractLineTypeSegments,
    RemoveControlPoint,
    ExtractSubCrv,
    DeleteSubCrv,
    InsertLineIntoCrv,
    CrvSeam,
    SrfSeam,
    JoinCopy,
    FillMeshHoles,
    MergeCrv,
    Radius,
    Diameter,
    /// CurvatureCircle (#1849): Radius's exact curvature, MarkCurvature.
    CurvatureCircle,
    Distribute,
    Dir,
    ScaleNU,
    /// BoxEdit (#1841; `box_edit`).
    BoxEdit,
    /// ScalePositions (NEW, #94; `scale_positions`).
    ScalePositions,
    ScaleByPlane,
    Shear,
    ArrayCrv,
    ArrayCrvOnSrf,
    Align,
    DupMeshEdge,
    ExtractMeshFaces,
    ExtractMeshPart,
    SwapMeshEdge,
    FillMeshHole,
    SplitMeshEdge,
    InsertPoint,
    PatchSingleFace,
    DupMeshHoleBoundary,
    SrfPtGrid,
    SrfControlPtGrid,
    Weight,
    MoveUVN,
    SetPt,
    Fair,
    Bend,
    Maelstrom,
    Taper,
    OffsetMultiple,
    OffsetMesh,
    Stretch,
    PointsFromUV,
    DraftAnglePoint,
    Ribbon,
    DevLoft,
    SelChain,
    Symmetry,
    ExtendSrf,
    CenterMark,
    PolygonCount,
    AddNgonsToMesh,
    DeleteMeshNgons,
    ExtractMeshEdges,
    ExtractNonManifoldMeshEdges,
    AlignVertices,
    MatchMeshEdge,
    TextObject,
    RepairMesh,
    TiltView,
    OneView,
    LayerBook,
    ZoomTarget,
    AddGuide,
    RemoveGuide,
    ShowEnds,
    MeshPolyline,
    MeshFromPoints,
    PointCloud,
    ReducePointCloud,
    PlanarMesh,
    DivideAlongCreases,
    PlanarUnion,
    MeshOutline,
    MeshTorus,
    SelBox,
    PointGrid,
    SelVolumeSphere,
    SelRectangular,
    SelCircular,
    SelFence,
    Lasso,
    SelBrush,
    ZoomWindow,
    DrapePt,
    Drape,
    HatchScale,
    ScaleTextHeight,
    MergeSrf,
    RailRevolve,
    CurveBoolean,
    PlanarDifference,
    PlanarIntersection,
    Connect,
    Smash,
    Flow,
    FlowAlongSrf,
    Reparameterize,
    MakeUniformUV,
    MeshPlane,
    MeshCylinder,
    MeshCone,
    OrientOnCrv,
    GCon,
    DeleteFaces,
    MeshFromLines,
    RevCloud,
    Face3D,
    Mesh,
    ReduceMesh,
    MeshToNURB,
    ModifyRadius,
    AlignProfiles,
    SoftEditCrv,
    SoftMove,
    HBar,
    EndBulge,
    CollapseMeshVertex,
    CollapseMeshEdge,
    CollapseMeshFace,
    ExtrudeMesh,
    SetSurfaceTangent,
    Heightfield,
    MergeFaces,
    UnweldEdge,
    UnweldVertex,
    WeldEdge,
    CollapseMeshFacesByArea,
    CollapseMeshFacesByEdgeLength,
    CollapseMeshFacesByAspectRatio,
    Unweld,
    ExtractRenderMesh,
    ShrinkWrap,
    QuadRemesh,
    CreateRegions,
    InterpCrvOnSrf,
    ShortPath,
    ExtendCrvOnSrf,
    PolylineOnMesh,
    MeshSplit,
    IntersectTwoSets,
    CSec,
    MeshTrim,
    ExtractConnectedMeshFaces,
    SelConnectedMeshFaces,
    // SelMeshPart (#1931): `sel_mesh`.
    SelMeshPart,
    // SelControlPointRegion (#1935): `sel_cp_region`; RibbonOffset (#1910): `ribbon`.
    SelControlPointRegion,
    RibbonOffset,
    SelNakedMeshEdgePt,
    SelMeshEdges,
    SelEdgeLoop,
    DeleteMeshFaces,
    ExtractDuplicateMeshFaces,
    ExtractMeshFacesByArea,
    ExtractMeshFacesByAspectRatio,
    ExtractMeshFacesByDraftAngle,
    ExtractMeshFacesByEdgeLength,
    SelMeshFacesByArea,
    SelMeshFacesByAspectRatio,
    SelMeshFacesByDraftAngle,
    SelMeshFacesByEdgeLength,
}

const NAMES: &[(&str, Kind)] = &[
    ("Points", Kind::Points),
    ("Lines", Kind::Lines),
    ("EvaluatePt", Kind::EvaluatePt),
    ("CloseCrv", Kind::CloseCrv),
    ("MatchCrvDir", Kind::MatchCrvDir),
    ("InsertKnot", Kind::InsertKnot),
    ("InsertControlPoint", Kind::InsertControlPoint),
    ("InsertKink", Kind::InsertKink),
    ("InsertEditPoint", Kind::InsertEditPoint),
    ("RemoveKnot", Kind::RemoveKnot),
    ("RemoveMultiKnot", Kind::RemoveMultiKnot),
    ("SplitKink", Kind::SplitKink),
    ("EqualizeKnots", Kind::EqualizeKnots),
    ("ChamferCorners", Kind::ChamferCorners),
    ("ExtractLineTypeSegments", Kind::ExtractLineTypeSegments),
    ("RemoveControlPoint", Kind::RemoveControlPoint),
    ("ExtractSubCrv", Kind::ExtractSubCrv),
    ("DeleteSubCrv", Kind::DeleteSubCrv),
    ("InsertLineIntoCrv", Kind::InsertLineIntoCrv),
    ("CrvSeam", Kind::CrvSeam),
    ("SrfSeam", Kind::SrfSeam),
    ("JoinCopy", Kind::JoinCopy),
    ("FillMeshHoles", Kind::FillMeshHoles),
    ("MergeCrv", Kind::MergeCrv),
    ("Radius", Kind::Radius),
    ("Diameter", Kind::Diameter),
    ("CurvatureCircle", Kind::CurvatureCircle),
    ("Distribute", Kind::Distribute),
    ("Dir", Kind::Dir),
    ("ScaleNU", Kind::ScaleNU),
    ("ScalePositions", Kind::ScalePositions),
    ("ScaleByPlane", Kind::ScaleByPlane),
    ("Shear", Kind::Shear),
    ("ArrayCrv", Kind::ArrayCrv),
    ("ArrayCrvOnSrf", Kind::ArrayCrvOnSrf),
    ("Align", Kind::Align),
    ("DupMeshEdge", Kind::DupMeshEdge),
    ("ExtractMeshFaces", Kind::ExtractMeshFaces),
    ("ExtractMeshPart", Kind::ExtractMeshPart),
    ("SwapMeshEdge", Kind::SwapMeshEdge),
    ("FillMeshHole", Kind::FillMeshHole),
    ("SplitMeshEdge", Kind::SplitMeshEdge),
    // InsertPoint (#1789) and PatchSingleFace (#1791): `meshpick::one_face`.
    ("InsertPoint", Kind::InsertPoint),
    ("PatchSingleFace", Kind::PatchSingleFace),
    ("SrfPtGrid", Kind::SrfPtGrid),
    ("SrfControlPtGrid", Kind::SrfControlPtGrid),
    ("Weight", Kind::Weight),
    ("MoveUVN", Kind::MoveUVN),
    ("SetPt", Kind::SetPt),
    ("Fair", Kind::Fair),
    ("Bend", Kind::Bend),
    ("Maelstrom", Kind::Maelstrom),
    ("Taper", Kind::Taper),
    ("OffsetMultiple", Kind::OffsetMultiple),
    ("OffsetMesh", Kind::OffsetMesh),
    ("Stretch", Kind::Stretch),
    ("PointsFromUV", Kind::PointsFromUV),
    ("DraftAnglePoint", Kind::DraftAnglePoint),
    ("Ribbon", Kind::Ribbon),
    ("RibbonOffset", Kind::RibbonOffset),
    ("DevLoft", Kind::DevLoft),
    ("DupMeshHoleBoundary", Kind::DupMeshHoleBoundary),
    ("SelChain", Kind::SelChain),
    ("Symmetry", Kind::Symmetry),
    ("ExtendSrf", Kind::ExtendSrf),
    ("CenterMark", Kind::CenterMark),
    ("PolygonCount", Kind::PolygonCount),
    ("AddNgonsToMesh", Kind::AddNgonsToMesh),
    ("DeleteMeshNgons", Kind::DeleteMeshNgons),
    ("ExtractMeshEdges", Kind::ExtractMeshEdges),
    (
        "ExtractNonManifoldMeshEdges",
        Kind::ExtractNonManifoldMeshEdges,
    ),
    ("BoxEdit", Kind::BoxEdit),
    ("AlignVertices", Kind::AlignVertices),
    // #1847: another name of AlignVertices.
    ("AlignMeshVertices", Kind::AlignVertices),
    ("MatchMeshEdge", Kind::MatchMeshEdge),
    ("TextObject", Kind::TextObject),
    ("RepairMesh", Kind::RepairMesh),
    ("TiltView", Kind::TiltView),
    ("OneView", Kind::OneView),
    ("LayerBook", Kind::LayerBook),
    ("ZoomTarget", Kind::ZoomTarget),
    // AddGuide, RemoveGuide (#91): `guides`.
    ("AddGuide", Kind::AddGuide),
    ("RemoveGuide", Kind::RemoveGuide),
    ("ShowEnds", Kind::ShowEnds),
    ("MeshPolyline", Kind::MeshPolyline),
    ("MeshFromPoints", Kind::MeshFromPoints),
    ("PointCloud", Kind::PointCloud),
    ("ReducePointCloud", Kind::ReducePointCloud),
    ("PlanarMesh", Kind::PlanarMesh),
    ("DivideAlongCreases", Kind::DivideAlongCreases),
    ("PlanarUnion", Kind::PlanarUnion),
    ("MeshOutline", Kind::MeshOutline),
    ("MeshTorus", Kind::MeshTorus),
    ("SelBox", Kind::SelBox),
    ("PointGrid", Kind::PointGrid),
    ("SelVolumeSphere", Kind::SelVolumeSphere),
    ("SelRectangular", Kind::SelRectangular),
    ("SelCircular", Kind::SelCircular),
    ("SelFence", Kind::SelFence),
    ("Lasso", Kind::Lasso),
    ("SelBrush", Kind::SelBrush),
    ("ZoomWindow", Kind::ZoomWindow),
    ("DrapePt", Kind::DrapePt),
    ("Drape", Kind::Drape),
    ("HatchScale", Kind::HatchScale),
    ("ScaleTextHeight", Kind::ScaleTextHeight),
    ("MergeSrf", Kind::MergeSrf),
    ("RailRevolve", Kind::RailRevolve),
    ("CurveBoolean", Kind::CurveBoolean),
    ("PlanarDifference", Kind::PlanarDifference),
    ("PlanarIntersection", Kind::PlanarIntersection),
    ("Connect", Kind::Connect),
    ("Smash", Kind::Smash),
    ("Flow", Kind::Flow),
    ("FlowAlongSrf", Kind::FlowAlongSrf),
    ("Reparameterize", Kind::Reparameterize),
    ("MakeUniformUV", Kind::MakeUniformUV),
    ("MeshPlane", Kind::MeshPlane),
    ("MeshCylinder", Kind::MeshCylinder),
    ("MeshCone", Kind::MeshCone),
    ("OrientOnCrv", Kind::OrientOnCrv),
    ("GCon", Kind::GCon),
    ("DeleteFaces", Kind::DeleteFaces),
    ("MeshFromLines", Kind::MeshFromLines),
    ("RevCloud", Kind::RevCloud),
    ("3DFace", Kind::Face3D),
    ("Mesh", Kind::Mesh),
    ("ReduceMesh", Kind::ReduceMesh),
    ("MeshToNURB", Kind::MeshToNURB),
    ("ModifyRadius", Kind::ModifyRadius),
    ("AlignProfiles", Kind::AlignProfiles),
    ("SoftEditCrv", Kind::SoftEditCrv),
    ("SoftMove", Kind::SoftMove),
    ("HBar", Kind::HBar),
    ("EndBulge", Kind::EndBulge),
    ("CollapseMeshVertex", Kind::CollapseMeshVertex),
    ("CollapseMeshEdge", Kind::CollapseMeshEdge),
    ("CollapseMeshFace", Kind::CollapseMeshFace),
    ("ExtrudeMesh", Kind::ExtrudeMesh),
    ("SetSurfaceTangent", Kind::SetSurfaceTangent),
    ("Heightfield", Kind::Heightfield),
    ("MergeFaces", Kind::MergeFaces),
    ("UnweldEdge", Kind::UnweldEdge),
    ("UnweldVertex", Kind::UnweldVertex),
    ("WeldEdge", Kind::WeldEdge),
    ("CollapseMeshFacesByArea", Kind::CollapseMeshFacesByArea),
    (
        "CollapseMeshFacesByEdgeLength",
        Kind::CollapseMeshFacesByEdgeLength,
    ),
    (
        "CollapseMeshFacesByAspectRatio",
        Kind::CollapseMeshFacesByAspectRatio,
    ),
    ("Unweld", Kind::Unweld),
    ("ExtractRenderMesh", Kind::ExtractRenderMesh),
    ("ShrinkWrap", Kind::ShrinkWrap),
    ("QuadRemesh", Kind::QuadRemesh),
    ("CreateRegions", Kind::CreateRegions),
    ("InterpCrvOnSrf", Kind::InterpCrvOnSrf),
    ("ShortPath", Kind::ShortPath),
    ("ExtendCrvOnSrf", Kind::ExtendCrvOnSrf),
    ("PolylineOnMesh", Kind::PolylineOnMesh),
    ("MeshSplit", Kind::MeshSplit),
    ("IntersectTwoSets", Kind::IntersectTwoSets),
    ("CSec", Kind::CSec),
    ("MeshTrim", Kind::MeshTrim),
    ("ExtractConnectedMeshFaces", Kind::ExtractConnectedMeshFaces),
    ("SelConnectedMeshFaces", Kind::SelConnectedMeshFaces),
    ("SelMeshPart", Kind::SelMeshPart),
    ("SelControlPointRegion", Kind::SelControlPointRegion),
    ("SelNakedMeshEdgePt", Kind::SelNakedMeshEdgePt),
    ("SelMeshEdges", Kind::SelMeshEdges),
    ("SelEdgeLoop", Kind::SelEdgeLoop),
    ("DeleteMeshFaces", Kind::DeleteMeshFaces),
    ("ExtractDuplicateMeshFaces", Kind::ExtractDuplicateMeshFaces),
    ("ExtractMeshFacesByArea", Kind::ExtractMeshFacesByArea),
    (
        "ExtractMeshFacesByAspectRatio",
        Kind::ExtractMeshFacesByAspectRatio,
    ),
    (
        "ExtractMeshFacesByDraftAngle",
        Kind::ExtractMeshFacesByDraftAngle,
    ),
    (
        "ExtractMeshFacesByEdgeLength",
        Kind::ExtractMeshFacesByEdgeLength,
    ),
    ("SelMeshFacesByArea", Kind::SelMeshFacesByArea),
    ("SelMeshFacesByAspectRatio", Kind::SelMeshFacesByAspectRatio),
    ("SelMeshFacesByDraftAngle", Kind::SelMeshFacesByDraftAngle),
    ("SelMeshFacesByEdgeLength", Kind::SelMeshFacesByEdgeLength),
];

/// The command names this module runs (for `HOST_RUN_COMMANDS`).
#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    NAMES.iter().map(|(n, _)| *n).collect()
}

/// NEW: session defaults measured on the reference app: Off, Dot, World.
#[derive(Clone, Copy, Default)]
pub(super) struct EvaluateOptions {
    label: bool,
    leader: bool,
    cplane: bool,
}

/// Where InsertKnot puts a knot.
#[derive(Clone, Copy)]
enum KnotAt {
    /// At the parameter closest to a point.
    Near(P3),
    /// At a typed parameter.
    Param(f64),
    /// Halfway along every span.
    Automatic,
}

/// A running curve tool.
pub(super) struct Running {
    pub(super) kind: Kind,
    points: Vec<P3>,
    /// MatchCrvDir: the curve to match (step 1 done). InsertKnot, InsertControlPoint,
    /// InsertKink, RemoveKnot, ExtractSubCrv: the curve.
    first: Option<hd::Id>,
    /// ExtractSubCrv: the parameter where the part starts.
    from: Option<f64>,
    /// ExtractSubCrv Copy: keep the curve whole (Yes) or take the part out of it (No).
    extract_copy: bool,
    reported: usize,
    /// CloseCrv options.
    close_wide: bool,
    tolerance: f64,
    /// InsertKnot options.
    midpoints: bool,
    symmetrical: bool,
    /// InsertKnot: the Undo records this run made (its `Undo` takes them back one by one).
    knot_records: usize,
    /// Radius / Diameter: `SelectCurve` asked for the curve (`limit` once chosen),
    /// `Mark<primary>`, and `Units`.
    select_curve: bool,
    limit: Option<hd::Id>,
    /// Radius / Diameter: `SubCrv`.
    part: radius_part::Session,
    mark: bool,
    units: &'static str,
    /// Radius / Diameter: a bare `Units` (a clicked option) asks for the unit next.
    units_ask: bool,
    /// Distribute `Mode=Center`, and the objects to distribute.
    center: bool,
    set: Vec<hd::Id>,
    /// NEW Distribute `Spacing=Distance` (None: Automatic), the distance being typed,
    /// and the `Direction` pick (its start point in `points`).
    spacing: Option<f64>,
    asking_spacing: bool,
    dir_pick: bool,
    evaluate: EvaluateOptions,
    /// FillMeshHoles `KeepOriginal`.
    keep_original: bool,
    /// JoinCopy `JoinDisjointMeshes` (reference help; default No).
    join_disjoint: bool,
    /// MergeCrv `DeleteInput`.
    delete_input: bool,
    /// MergeCrv `Roundness` (0~1; its `Tolerance` is `tolerance`).
    roundness: f64,
    /// HatchScale: the Scaling choice (the document's when the run starts).
    hatch_scaling: bool,
    /// Dir's session.
    dir: Option<Box<super::dir::Session>>,
    /// CrvSeam: the closed curves being adjusted (empty: at the object step), and the
    /// one adjusted last (`Flip` reverses it).
    seams: Vec<SeamCurve>,
    seam_last: usize,
    /// SrfSeam: the chosen surface (None: at the object step).
    srf: Option<Box<srf_seam::Session>>,
    /// The affine transform commands' session.
    xf: Option<Box<xform_cmds::Session>>,
    /// Align: the chosen alignment (None: at the Alignment step) and `AlignTo=World`.
    align_mode: Option<narwhal_pure_core::align::AlignMode>,
    align_world: bool,
    /// The mesh-part commands' session (`meshpick`).
    mesh: Option<Box<meshpick::Session>>,
    /// The face filters' options and picked meshes.
    mx: mesh_extract_cmds::Session,
    /// MoveUVN's direction.
    uvn: move_uvn::Session,
    /// SetPt's options and control points.
    set_pt: set_pt::Session,
    /// Fair's tolerance and option.
    fair: fair::Session,
    /// ModifyRadius' options.
    modify_radius: modify_radius::Session,
    /// SoftEditCrv's options and picks.
    soft_edit: soft_edit_crv::Session,
    /// SoftMove's options and picks.
    soft_move: soft_move::Session,
    /// HBar's bar and edits so far.
    hbar: hbar::Session,
    /// EndBulge's option, edits so far and pick.
    end_bulge: end_bulge::Session,
    /// Bend's options.
    bend: bend::Session,
    /// Maelstrom's options and radii.
    maelstrom: maelstrom::Session,
    /// OffsetMultiple's option, distance and sides.
    offsets: offset_multiple::Session,
    /// Taper's options and distances.
    taper: taper::Session,
    /// Stretch leaves the original.
    stretch_copy: bool,
    /// InsertControlPoint's options (#1436).
    moved: insert_moved::Session,
    /// RemoveKnot's direction on a surface.
    remove_line: remove_line::Session,
    /// PointsFromUV's surface, options and points.
    points_uv: points_uv::Session,
    /// DraftAnglePoint's options.
    draft_pt: draft_angle_point::Session,
    /// InterpCrvOnSrf's surface and points.
    interp_srf: interp_on_srf::Session,
    /// ShortPath's faces and start.
    short_path: short_path::Session,
    /// ExtendCrvOnSrf's option and curves.
    ecos: extend_crv_on_srf::Session,
    /// DevLoft's options, second rail and result.
    dev_loft: dev_loft::Session,
    /// Ribbon's options.
    ribbon: ribbon::Session,
    /// SrfPtGrid's counts and options.
    grid: srf_pt_grid::Grid,
    /// MeshTorus' answers and options.
    mesh_torus: mesh_torus::Session,
    /// DivideAlongCreases' options.
    divide_creases: divide_creases::Session,
    /// ReducePointCloud's answer kind and the picked cloud's size.
    reduce_cloud: reduce_point_cloud::Session,
    /// The answers and options of SelBox and SelVolumeSphere.
    select_volume: select_volume::Session,
    /// PointGrid's counts and rectangle.
    point_grid: point_grid::Session,
    /// The points and mode of SelRectangular, SelCircular, SelFence, Lasso and SelBrush.
    select_region: select_region::Session,
    /// The first corner and the spacing of DrapePt.
    drape_pt: drape_pt::Session,
    /// The corners and options of Drape.
    drape: drape::Session,
    chain: super::sel_chain::Options,
    /// SplitKink's AngleTolerance.
    split_kink: split_kink::Session,
    /// ChamferCorners' distances and step.
    chamfer: chamfer_corners::Session,
    symmetry: super::symmetry::Session,
    extend_srf: super::extend_srf::Session,
    /// ExtractMeshEdges' options.
    mesh_edges: extract_mesh_edges::Session,
    /// RepairMesh: the mesh and what is asked about it.
    repair_mesh: Option<repair_mesh::Session>,
    /// SelMeshEdges' options.
    sel_mesh_edges: sel_mesh_edges::Session,
    /// BoxEdit's measured box and options.
    box_edit: box_edit::Session,
    /// AlignVertices' options.
    align_vertices: align_vertices::Session,
    /// MatchMeshEdge's options.
    match_mesh_edge: match_mesh_edge::Session,
    /// TextObject's answers and options.
    text_object: text_object::Session,
    mesh_collapse: mesh_collapse::Options,
    /// OffsetMesh's options.
    offset_mesh: offset_mesh::Options,
    /// TiltView's view and how far it is tilted.
    tilt: Option<tilt_view::Session>,
    /// The guides picked for RemoveGuide.
    guides: Vec<usize>,
    /// OneView's options being set (applied on Enter).
    pub(super) one_view: Option<super::one_view::OneView>,
    /// ShowEnds' curves and what is shown of them.
    show_ends: show_ends::Session,
    /// CenterMark's options.
    cmark: center_mark_cmd::Options,
    /// ExtractLineTypeSegments' options.
    ltseg: ltseg::Options,
    /// MergeSrf: its options and the document's tolerance.
    merge_srf: super::merge_srf::Session,
    pub(super) document_tolerance: f64,
    rail_revolve: super::rail_revolve::Session,
    curve_boolean: super::curve_boolean::Session,
    planar_bool: super::planar_bool::Session,
    planar_boolean: super::planar_boolean::Session,
    edit_points: insert_edit_point::Session,
    pub(super) connect: super::connect_crv::Connect,
    /// MeshPlane / MeshCylinder / MeshCone answers and options.
    mesh_prim: mesh_prims::Session,
    gcon: gcon::Session,
    mesh_from_lines: mesh_from_lines::Session,
    mesh_from_points: mesh_from_points::Session,
    point_cloud: point_cloud::Session,
    mesh_convert: mesh_convert::Session,
    /// ShrinkWrap and QuadRemesh; CreateRegions.
    wrap: shrink_wrap::Session,
    regions: create_regions::Session,
    rev_cloud: rev_cloud::Session,
    face3d: face3d::Session,
    /// PolylineOnMesh's mesh and picks.
    on_mesh: mesh_on_split::OnMesh,
    mesh_trim: mesh_trim::Session,
    /// SetSurfaceTangent and Heightfield picks (B38.14, B38.15).
    pub(super) sdc: super::surface_dir_cmds::Pick,
    /// CSec's profiles and sections.
    csec: csec::Session,
    /// Points: each placed point is in the document at once, as the run's ONE Undo
    /// record (replaced on every pick); the names stay stable across replacements.
    point_attrs: Vec<crate::authority::NewAttrs>,
    points_committed: bool,
}

impl Running {
    pub(super) fn curve_boolean(&mut self) -> &mut super::curve_boolean::Session {
        &mut self.curve_boolean
    }

    pub(super) fn planar_bool(&mut self) -> &mut super::planar_bool::Session {
        &mut self.planar_bool
    }
}

/// CrvSeam: one closed curve, as it was when chosen and as it is now.
#[derive(Clone)]
pub(super) struct SeamCurve {
    id: hd::Id,
    name: String,
    original: NurbsCurve,
    current: NurbsCurve,
}

impl Running {
    pub(super) fn dir_session(&self) -> Option<&super::dir::Session> {
        self.dir.as_deref()
    }
    pub(super) fn dir_session_mut(&mut self) -> Option<&mut super::dir::Session> {
        self.dir.as_deref_mut()
    }
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn edited() -> Changed {
    Changed {
        redraw: true,
        geometry: true,
        upload: true,
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dist(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// The one wording of an approximate result, used by every command that approximates
/// (LineThroughPt, FitCrv, Fair, Ribbon, Bend, Convert): "approximate: largest deviation 0.01".
pub(super) fn approx_deviation(deviation: f64) -> String {
    format!(
        "approximate: largest deviation {}",
        narwhal_pure_core::coords_message::py_format_g(deviation)
    )
}

/// Python `_num`: `%.10g`, no -0.
pub(super) fn num(v: f64) -> String {
    let v = if v == 0.0 { 0.0 } else { v };
    let s = format!("{v:.9e}");
    let (m, e) = s.split_once('e').expect("exponent");
    let e: i32 = e.parse().expect("exponent");
    if (-5..10).contains(&e) {
        let decimals = (9 - e).max(0) as usize;
        let t = format!("{v:.decimals$}");
        if t.contains('.') {
            t.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            t
        }
    } else {
        let m = if m.contains('.') {
            m.trim_end_matches('0').trim_end_matches('.')
        } else {
            m
        };
        format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
    }
}

fn xyz(p: P3) -> String {
    p.iter().map(|c| num(*c)).collect::<Vec<_>>().join(",")
}

/// A typed `x,y[,z]` point.
pub(super) fn typed_point(text: &str) -> Option<P3> {
    let v: Vec<f64> = text
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .collect();
    (v.len() == text.split(',').count() && (v.len() == 2 || v.len() == 3))
        .then(|| [v[0], v[1], v.get(2).copied().unwrap_or(0.0)])
}

fn nurbs(c: &NurbsCurve) -> Option<Nurbs<'_>> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}

/// `ON_NurbsCurve::IsClosed`: at least four CVs, coincident ends, and the points at a
/// third and two thirds of the domain distinct from the start and each other.
pub(super) fn is_closed(c: &NurbsCurve) -> bool {
    let Some(n) = nurbs(c) else { return false };
    if c.cvs.len() / 4 < 4 {
        return false;
    }
    let (t0, t1) = n.domain();
    let (a, b) = (n.point(t0), n.point(t1));
    let scale = 1.0 + a.iter().chain(b.iter()).fold(0.0f64, |m, v| m.max(v.abs()));
    let near = |p: P3, q: P3| dist(p, q) <= 1e-12 * scale;
    if !near(a, b) {
        return false;
    }
    let p = n.point(t0 + (t1 - t0) / 3.0);
    let q = n.point(t0 + 2.0 * (t1 - t0) / 3.0);
    !near(a, p) && !near(a, q) && !near(p, q)
}

/// CrvSeam: the closed curve `c` with its seam at `t`, `None` when it is already there.
fn seam_moved(c: &NurbsCurve, t: f64) -> Result<Option<NurbsCurve>, &'static str> {
    use narwhal_pure_core::crv_seam::{move_seam, SeamError};
    match move_seam(c.order, c.rational, &c.knots, &c.cvs, t) {
        Ok(Some((knots, cvs))) => Ok(Some(NurbsCurve {
            knots,
            cvs,
            ..c.clone()
        })),
        Ok(None) => Ok(None),
        Err(SeamError::OutOfDomain) => Err("that point is not on the curve"),
        Err(_) => Err("the seam could not be moved; nothing changed"),
    }
}

/// The seam point of a curve and its unit direction there.
fn seam_and_direction(c: &NurbsCurve) -> Option<(P3, P3)> {
    let n = nurbs(c)?;
    let [p, d] = n.point_and_tangent(n.domain().0);
    let len = dist(d, [0.0; 3]);
    (len > 0.0).then(|| (p, [d[0] / len, d[1] / len, d[2] / len]))
}

/// CrvSeam display (OURS sizes): an arrow from each seam point along its curve's
/// direction, a tenth of the curve's size long, and a tracking line through the seams.
fn seam_wires(seams: &[SeamCurve]) -> Vec<Vec<P3>> {
    let mut out = Vec::new();
    let mut track = Vec::new();
    for c in seams {
        let Some((p, d)) = seam_and_direction(&c.current) else {
            continue;
        };
        let pts: Vec<P3> = c
            .current
            .cvs
            .chunks(4)
            .map(|h| {
                let w = if c.current.rational { h[3] } else { 1.0 };
                [h[0] / w, h[1] / w, h[2] / w]
            })
            .collect();
        let (mut lo, mut hi) = (pts[0], pts[0]);
        for q in &pts {
            for k in 0..3 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        }
        let size = 0.1 * dist(lo, hi).max(1e-9);
        let tip = [0, 1, 2].map(|k| p[k] + size * d[k]);
        // A side direction for the arrow head: across `d`, in the plane it shares with z
        // (or x when `d` is along z).
        let other = if d[2].abs() < 0.9 {
            [0.0, 0.0, 1.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        let side = [
            d[1] * other[2] - d[2] * other[1],
            d[2] * other[0] - d[0] * other[2],
            d[0] * other[1] - d[1] * other[0],
        ];
        let sl = dist(side, [0.0; 3]);
        let head =
            |s: f64| [0, 1, 2].map(|k| tip[k] - 0.3 * size * d[k] + s * 0.15 * size * side[k] / sl);
        out.push(vec![p, tip]);
        out.push(vec![head(1.0), tip, head(-1.0)]);
        track.push(p);
    }
    if track.len() > 1 {
        out.push(track);
    }
    out
}

/// Boehm knot insertion (multiplicity 1) into an openNURBS curve at `t`; `None` when `t`
/// is outside the open domain or already a knot of full multiplicity (openNURBS
/// `InsertKnot` refuses both).
pub(super) fn insert_knot(c: &NurbsCurve, t: f64) -> Option<NurbsCurve> {
    let p = c.order - 1;
    let n = nurbs(c)?;
    let (t0, t1) = n.domain();
    if !(t > t0 && t < t1) {
        return None;
    }
    // Full knot vector U (openNURBS drops the two end knots).
    let mut u = Vec::with_capacity(c.knots.len() + 2);
    u.push(c.knots[0]);
    u.extend_from_slice(&c.knots);
    u.push(*c.knots.last()?);
    let s = u.iter().filter(|k| **k == t).count();
    if s >= p {
        return None;
    }
    // Span k: U[k] <= t < U[k+1].
    let k = (0..u.len() - 1)
        .rev()
        .find(|&i| u[i] <= t && t < u[i + 1])?;
    let cv = |i: usize| -> [f64; 4] {
        let h = &c.cvs[i * 4..i * 4 + 4];
        [h[0], h[1], h[2], h[3]]
    };
    let count = c.cvs.len() / 4;
    let mut out = Vec::with_capacity((count + 1) * 4);
    for i in 0..=count {
        let q = if i + p <= k {
            cv(i)
        } else if i > k - s {
            cv(i - 1)
        } else {
            let a = (t - u[i]) / (u[i + p] - u[i]);
            let (x, y) = (cv(i), cv(i - 1));
            [
                a * x[0] + (1.0 - a) * y[0],
                a * x[1] + (1.0 - a) * y[1],
                a * x[2] + (1.0 - a) * y[2],
                a * x[3] + (1.0 - a) * y[3],
            ]
        };
        out.extend_from_slice(&q);
    }
    let mut knots = c.knots.clone();
    let at = knots.iter().position(|k| *k > t).unwrap_or(knots.len());
    knots.insert(at, t);
    Some(NurbsCurve {
        order: c.order,
        knots,
        cvs: out,
        rational: c.rational,
    })
}

/// The parameter where the curve is drawn nearest to pixel (`x`, `y`), or `None` when it
/// passes no closer than the curve pick radius.
pub(super) fn under_cursor(
    cam: &crate::camera::Camera,
    c: &NurbsCurve,
    x: f64,
    y: f64,
) -> Option<f64> {
    let (t, away) = nearest_drawn(cam, c, x, y)?;
    (away <= crate::pick::CURVE_PICK_PX).then_some(t)
}

/// The parameter where the curve is drawn nearest to pixel (`x`, `y`), and how many pixels
/// away that is.
fn nearest_drawn(
    cam: &crate::camera::Camera,
    c: &NurbsCurve,
    x: f64,
    y: f64,
) -> Option<(f64, f64)> {
    /// Samples per knot span to find the nearest stretch of the curve.
    const PER_SPAN: usize = 32;
    let n = nurbs(c)?;
    let (t0, t1) = n.domain();
    let away = |t: f64| {
        crate::snap::project(cam, n.point(t))
            .map_or(f64::INFINITY, |(px, py)| (px - x).hypot(py - y))
    };
    let mut ts = vec![t0];
    for w in c.knots.windows(2) {
        let (a, b) = (w[0].max(t0), w[1].min(t1));
        if b > a {
            ts.extend((1..=PER_SPAN).map(|i| a + (b - a) * i as f64 / PER_SPAN as f64));
        }
    }
    let k = (0..ts.len()).min_by(|&i, &j| away(ts[i]).total_cmp(&away(ts[j])))?;
    let (mut lo, mut hi) = (ts[k.saturating_sub(1)], ts[(k + 1).min(ts.len() - 1)]);
    for _ in 0..80 {
        let (a, b) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
        if away(a) <= away(b) {
            hi = b;
        } else {
            lo = a;
        }
    }
    [ts[k], (lo + hi) / 2.0]
        .into_iter()
        .map(|t| (t, away(t)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// Python `_direction_samples`: open curves 33 points start to end, closed 64 as a loop.
fn direction_samples(c: &NurbsCurve) -> Option<(bool, Vec<P3>)> {
    let n = nurbs(c)?;
    let (t0, t1) = n.domain();
    let closed = is_closed(c);
    let count = if closed { 64 } else { 33 };
    let steps = if closed { count } else { count - 1 } as f64;
    Some((
        closed,
        (0..count)
            .map(|i| n.point(t0 + (t1 - t0) * i as f64 / steps))
            .collect(),
    ))
}

/// `native_curve_direction._REFUSALS`.
fn direction_refusal(code: i32) -> &'static str {
    match code {
        -2 => "an open curve cannot be matched with a closed curve",
        -3 => "is closed but has no usable plane to compare orientation in",
        -4 => "the curve to match is closed but has no usable plane to compare orientation in",
        _ => "has no direction (its start and end coincide and so does its middle)",
    }
}

/// `TryGetArc` / `TryGetCircle` on the exact NURBS: `(radius, centre)` when the curve IS
/// an arc or circle -- one centre equidistant from, and coplanar with, every evaluated
/// point to 1e-10 relative -- else `None` (a line, a free-form curve).
pub(super) fn try_get_arc(c: &NurbsCurve) -> Option<(f64, P3)> {
    let n = nurbs(c)?;
    let cross = |a: P3, b: P3| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let norm = |a: P3| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let (t0, t1) = n.domain();
    let samples: Vec<P3> = (0..=32)
        .map(|i| n.point(t0 + (t1 - t0) * i as f64 / 32.0))
        .collect();
    let (a, m, b) = (samples[0], samples[11], samples[21]);
    if crate::geom::arc3(a, m, b).is_some() {
        let centre_of = || {
            // The arc's centre: equidistant from its three points, in their plane.
            let (u, v) = (sub(m, a), sub(b, a));
            let nn = cross(u, v);
            let d = 2.0 * (nn[0] * nn[0] + nn[1] * nn[1] + nn[2] * nn[2]);
            let uu = u[0] * u[0] + u[1] * u[1] + u[2] * u[2];
            let vv = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
            let k = cross(nn, u);
            let l = cross(v, nn);
            [
                a[0] + (vv * k[0] + uu * l[0]) / d,
                a[1] + (vv * k[1] + uu * l[1]) / d,
                a[2] + (vv * k[2] + uu * l[2]) / d,
            ]
        };
        let ctr = centre_of();
        let r = dist(a, ctr);
        let nrm = cross(sub(m, a), sub(b, a));
        let on = samples.iter().all(|p| {
            let d = sub(*p, ctr);
            (dist(*p, ctr) - r).abs() <= 1e-10 * r
                && (d[0] * nrm[0] + d[1] * nrm[1] + d[2] * nrm[2]).abs() <= 1e-10 * r * norm(nrm)
        });
        if on {
            return Some((r, ctr));
        }
    }
    None
}

/// FromCurve (Variable*Srf): `(distance, radius)` of curve `c` at its point nearest `p`
/// (the radius exact there, infinite where straight); None for an unreadable curve.
pub(super) fn radius_near(c: &NurbsCurve, p: P3) -> Option<(f64, f64)> {
    let n = nurbs(c)?;
    let hit = narwhal_pure_core::nearest::search(&n, p, is_closed(c));
    Some((hit.distance, curvature_radius(c, hit.t).0))
}

/// `count + 1` points evenly spaced in parameter along `c` (for a screen pick).
pub(super) fn curve_samples(c: &NurbsCurve, count: usize) -> Vec<P3> {
    let Some(n) = nurbs(c) else {
        return Vec::new();
    };
    let (t0, t1) = n.domain();
    (0..=count)
        .map(|i| n.point(t0 + (t1 - t0) * i as f64 / count as f64))
        .collect()
}

/// `analysis.curvature_radius`: `(radius, centre)` of the osculating circle at `t`;
/// infinite (no centre) where the curve is straight. An arc or circle answers its OWN
/// radius (Python `TryGetArc`).
pub(super) fn curvature_radius(c: &NurbsCurve, t: f64) -> (f64, Option<P3>) {
    let n = nurbs(c).expect("a curve");
    let pts: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let size = pts.iter().map(|p| dist(*p, pts[0])).fold(0.0, f64::max);
    let cross = |a: P3, b: P3| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let norm = |a: P3| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    // IsLinear: every control point on the chord.
    let chord = sub(pts[pts.len() - 1], pts[0]);
    if norm(chord) > 0.0
        && pts
            .iter()
            .all(|p| norm(cross(sub(*p, pts[0]), chord)) / norm(chord) <= 1e-12 * size.max(1.0))
    {
        return (f64::INFINITY, None);
    }
    if let Some((r, ctr)) = try_get_arc(c) {
        return (r, Some(ctr));
    }
    let [p, d1, d2] = n.derivatives(t);
    let s2 = d1[0] * d1[0] + d1[1] * d1[1] + d1[2] * d1[2];
    if s2 == 0.0 {
        return (f64::INFINITY, None);
    }
    // Curvature vector: (d2 - (d2.T)T) / |d1|^2.
    let dt = (d2[0] * d1[0] + d2[1] * d1[1] + d2[2] * d1[2]) / s2;
    let k = [
        (d2[0] - dt * d1[0]) / s2,
        (d2[1] - dt * d1[1]) / s2,
        (d2[2] - dt * d1[2]) / s2,
    ];
    let mag = norm(k);
    if mag <= 1e-12 {
        return (f64::INFINITY, None);
    }
    let r = 1.0 / mag;
    (
        r,
        Some([
            p[0] + k[0] * r * r,
            p[1] + k[1] * r * r,
            p[2] + k[2] * r * r,
        ]),
    )
}

/// One object's radius measurement at a pick (Python `_measure_at`).
struct Measured {
    /// `inf` on a straight curve or a plane; None where a face has no single radius.
    radius: Option<f64>,
    centre: Option<P3>,
    /// The curvature circle's plane normal (a curve's radial x tangent, a face's axis).
    normal: Option<P3>,
    foot: P3,
    /// "curve", or the face's surface type.
    kind: &'static str,
}

impl Kind {
    fn name(self) -> &'static str {
        NAMES.iter().find(|(_, k)| *k == self).expect("named").0
    }
    fn options(self, r: &Running) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        match self {
            Kind::PolylineOnMesh => r.on_mesh.options(),
            Kind::MeshTrim => r.mesh_trim.options(),
            Kind::Points => vec!["Undo".into()],
            Kind::Lines if r.points.len() >= 3 => vec!["Close".into(), "Undo".into()],
            Kind::Lines => vec!["Undo".into()],
            // NEW: Label (leader labels; Style=Dot is refused by name).
            Kind::EvaluatePt if r.evaluate.label => vec![
                "Label=On".into(),
                format!("Style={}", if r.evaluate.leader { "Leader" } else { "Dot" }),
                format!(
                    "CoordinateSystem={}",
                    if r.evaluate.cplane { "CPlane" } else { "World" }
                ),
            ],
            Kind::EvaluatePt => vec!["Label=Off".into()],
            Kind::FillMeshHoles => vec![format!("KeepOriginal={}", yn(r.keep_original))],
            Kind::JoinCopy => vec![format!("JoinDisjointMeshes={}", yn(r.join_disjoint))],
            Kind::Distribute if r.asking_spacing || r.dir_pick => Vec::new(),
            Kind::ExtractLineTypeSegments => r.ltseg.shown(),
            // MEASURED commands/mergecrv.htm: Tolerance, Roundness (0~1), DeleteInput.
            Kind::MergeCrv => vec![
                format!(
                    "Tolerance={}",
                    narwhal_pure_core::coords_message::py_format_g(r.tolerance)
                ),
                format!(
                    "Roundness={}",
                    narwhal_pure_core::coords_message::py_format_g(r.roundness)
                ),
                format!("DeleteInput={}", yn(r.delete_input)),
            ],
            Kind::ExtractSubCrv => vec![
                format!("Copy={}", yn(r.extract_copy)),
                "Join=No".into(),
                "OutputLayer=Input".into(),
            ],
            Kind::SrfPtGrid | Kind::SrfControlPtGrid => srf_pt_grid::options(r),
            k if mesh_prims::is_mesh_prim(k) => mesh_prims::options(r),
            Kind::PointsFromUV => r.points_uv.options(),
            Kind::DraftAnglePoint => r.draft_pt.options(),
            Kind::DevLoft => r.dev_loft.options(),
            Kind::InterpCrvOnSrf => r.interp_srf.options(),
            Kind::ShortPath => Vec::new(),
            Kind::ExtendCrvOnSrf => r.ecos.options(),
            Kind::MeshTorus => r.mesh_torus.options(),
            Kind::HatchScale => vec![format!(
                "Scaling={}",
                if r.hatch_scaling {
                    "Enabled"
                } else {
                    "Disabled"
                }
            )],
            Kind::DivideAlongCreases => r.divide_creases.options(),
            Kind::SplitKink => r.split_kink.options(),
            Kind::ChamferCorners => r.chamfer.options(),
            Kind::SelBox | Kind::SelVolumeSphere => r.select_volume.options(),
            Kind::PointGrid => r.point_grid.options(),
            k if k.is_region() => r.select_region.options(k),
            Kind::DrapePt => r.drape_pt.options(),
            Kind::Drape => r.drape.options(),
            Kind::SelChain => r.chain.shown(),
            Kind::Symmetry => r.symmetry.shown(),
            Kind::ExtendSrf => r.extend_srf.shown(),
            Kind::CenterMark => r.cmark.shown(),
            Kind::TiltView => tilt_view::options(r),
            Kind::RemoveGuide => vec!["All".into()],
            Kind::OneView => r.one_view.as_ref().map(|s| s.options()).unwrap_or_default(),
            Kind::LayerBook => layer_book::options(),
            Kind::ExtractMeshEdges => r.mesh_edges.options(),
            Kind::SelMeshEdges => r.sel_mesh_edges.options(),
            Kind::BoxEdit if r.first.is_some() => r.box_edit.options(),
            Kind::AlignVertices => r.align_vertices.options(),
            Kind::MatchMeshEdge => r.match_mesh_edge.options(),
            Kind::OffsetMesh if r.first.is_some() => r.offset_mesh.options(),
            Kind::TextObject => r.text_object.options(),
            Kind::RepairMesh => r
                .repair_mesh
                .as_ref()
                .map(|s| s.options())
                .unwrap_or_default(),
            k if k.is_face_filter() => r.mx.options(k),
            k if k.is_mesh_reduce() => r.mesh_collapse.options(k),
            Kind::ShowEnds => r.show_ends.options(),
            Kind::MeshFromLines => r.mesh_from_lines.options(),
            Kind::MeshFromPoints => r.mesh_from_points.options(),
            Kind::PointCloud => r.point_cloud.options(),
            Kind::ReducePointCloud => r.reduce_cloud.options(r.first.is_some()),
            Kind::Mesh | Kind::ReduceMesh | Kind::MeshToNURB => mesh_convert::options(r),
            Kind::ShrinkWrap => r.wrap.options(false),
            Kind::QuadRemesh => r.wrap.options(true),
            Kind::CreateRegions => r.regions.options(),
            Kind::RevCloud => r.rev_cloud.options(r.points.len()),
            Kind::Face3D => r.face3d.options(),
            Kind::MergeSrf => r.merge_srf.shown(r.document_tolerance),
            Kind::RailRevolve => r.rail_revolve.shown(),
            Kind::CurveBoolean => r.curve_boolean.shown(),
            k if k.planar().is_some() => r.planar_bool.shown(),
            Kind::PlanarUnion => r.planar_boolean.shown(),
            Kind::InsertEditPoint => r.edit_points.shown(r.first.is_some()),
            Kind::Smash => super::connect_smash::SMASH_OPTIONS.map(String::from).into(),
            Kind::Connect => r.connect.shown(),
            Kind::Dir => r.dir.as_ref().map(|d| d.options()).unwrap_or_default(),
            k if k.is_affine() => r.xf.as_ref().map(|s| s.options(k)).unwrap_or_default(),
            Kind::MoveUVN => r.uvn.options(),
            Kind::SetPt if r.first.is_some() => r.set_pt.options(),
            Kind::Fair if r.first.is_some() => r.fair.options(),
            Kind::ModifyRadius if r.first.is_some() => r.modify_radius.options(),
            Kind::AlignProfiles => vec!["SubCrv".to_string()],
            Kind::SoftEditCrv if r.first.is_some() => r.soft_edit.options(),
            Kind::SoftMove if r.first.is_some() => r.soft_move.options(),
            Kind::EndBulge if r.first.is_some() => r.end_bulge.options(),
            Kind::HBar => r.hbar.options(),
            // MEASURED (help): Angle sets the bend amount, once the spine is drawn.
            Kind::Bend if r.first.is_some() => {
                let mut out = r.bend.options();
                if r.points.len() == 2 {
                    out.push("Angle".to_string());
                }
                out
            }
            Kind::Maelstrom if r.first.is_some() => r.maelstrom.options(),
            Kind::Taper if r.first.is_some() => r.taper.options(),
            Kind::OffsetMultiple => r.offsets.options(),
            // MEASURED (help): Length is the new overall length of the stretch axis.
            Kind::Stretch if r.first.is_some() => {
                let mut out = vec![format!("Copy={}", yn(r.stretch_copy))];
                if r.points.len() == 2 {
                    out.push("Length".to_string());
                }
                out
            }
            Kind::InsertControlPoint => r.moved.options(),
            Kind::RemoveKnot => r.remove_line.options(),
            Kind::Ribbon if r.first.is_some() => r.ribbon.options(r.document_tolerance),
            Kind::RibbonOffset if r.first.is_some() => r.ribbon.offset_options(),
            Kind::Align => align::options(r.first.is_some(), r.align_mode, r.align_world),
            Kind::CloseCrv => vec![
                format!("CloseWideGapsWithLine={}", yn(r.close_wide)),
                format!(
                    "Tolerance={}",
                    narwhal_pure_core::coords_message::py_format_g(r.tolerance)
                ),
            ],
            Kind::CrvSeam if !r.seams.is_empty() => {
                vec!["Flip".into(), "Automatic".into(), "Natural".into()]
            }
            Kind::InsertKnot if r.first.is_some() => vec![
                "Undo".into(),
                "Automatic".into(),
                format!("Midpoints={}", yn(r.midpoints)),
                format!("Symmetrical={}", yn(r.symmetrical)),
            ],
            // MEASURED commands/curvature.htm: the one option MarkCurvature.
            Kind::SrfSeam => r.srf.as_ref().map(|s| s.options()).unwrap_or_default(),
            Kind::CurvatureCircle => vec![format!("MarkCurvature={}", yn(r.mark))],
            Kind::Radius | Kind::Diameter if r.part.asking() => Vec::new(),
            Kind::Radius | Kind::Diameter => vec![
                "SelectCurve".into(),
                format!("Mark{}={}", self.name(), yn(r.mark)),
                format!("Units={}", r.units),
                "SubCrv".into(),
            ],
            Kind::Distribute => vec![
                "XAxis".into(),
                "YAxis".into(),
                "ZAxis".into(),
                "Direction".into(),
                format!("Mode={}", if r.center { "Center" } else { "Gap" }),
                format!(
                    "Spacing={}",
                    if r.spacing.is_some() {
                        "Distance"
                    } else {
                        "Automatic"
                    }
                ),
            ],
            _ => Vec::new(),
        }
    }
    fn base_prompt(self, r: &Running) -> &'static str {
        let n = r.points.len() + 1;
        match self {
            // OURS prompts (#1648, #1654).
            Kind::PolylineOnMesh => r.on_mesh.prompt(),
            Kind::MeshTrim => r.mesh_trim.prompt(),
            Kind::MeshSplit if r.set.is_empty() => "Select meshes to split. Press Enter when done:",
            Kind::MeshSplit => "Select cutting objects. Press Enter when done:",
            // OURS prompts (#91).
            Kind::IntersectTwoSets => intersect_two_sets::prompt(r.set.is_empty()),
            // OURS prompts (#1869).
            Kind::CSec => r.csec.prompt(!r.points.is_empty()),
            Kind::Points if n == 1 => "Location of point object:",
            Kind::Points => "Location of point object. Press Enter when done:",
            Kind::Lines if n == 1 => "Start of line:",
            Kind::Lines if n == 2 => "End of line:",
            Kind::Lines => "End of line. Press Enter when done:",
            Kind::EvaluatePt => "Point to evaluate. Press Enter when done:",
            Kind::CloseCrv => "Select open curves to close:",
            Kind::MatchCrvDir if r.first.is_some() => "Select curves to change:",
            Kind::MatchCrvDir => "Select curve to match:",
            Kind::InsertKnot if r.first.is_some() => {
                "Point on curve to add knot. Press Enter when done:"
            }
            Kind::InsertKnot => "Select curve or surface for knot insertion:",
            // NEW (OURS prompts, #1290 and #1209).
            Kind::InsertControlPoint if r.first.is_some() && r.moved.change => {
                "Location of the new control point or row. Press Enter when done:"
            }
            Kind::InsertControlPoint if r.moved.change => {
                "Select curve or surface for control point insertion:"
            }
            Kind::InsertControlPoint if r.first.is_some() => {
                "Point on curve to add control point. Press Enter when done:"
            }
            Kind::InsertControlPoint => "Select curve for control point insertion:",
            Kind::InsertKink if r.first.is_some() => {
                "Point on curve to add kink. Press Enter when done:"
            }
            Kind::InsertKink => "Select curve for kink insertion:",
            // NEW (OURS prompts, #1632).
            Kind::InsertEditPoint => r.edit_points.prompt(r.first.is_some()),
            // NEW (OURS prompts, #1208).
            Kind::RemoveKnot if r.remove_line.surface => {
                "Point on surface near the knot line to remove. Press Enter when done:"
            }
            Kind::RemoveKnot if r.first.is_some() => {
                "Point on curve near the knot to remove. Press Enter when done:"
            }
            Kind::RemoveKnot => "Select curve or surface for knot removal:",
            Kind::RemoveMultiKnot => "Select curves to simplify by their repeated knots:",
            // OURS prompts (#1846, #1845, #1840).
            Kind::SplitKink => "Select curves to split at kinks:",
            Kind::EqualizeKnots => "Select curves to equalize knots:",
            Kind::ChamferCorners => r.chamfer.prompt(!r.set.is_empty()),
            Kind::ExtractLineTypeSegments => "Select curves to extract linetype segments from:",
            // NEW (OURS prompts, #1291).
            Kind::RemoveControlPoint if r.first.is_some() => {
                "Control point to remove. Press Enter when done:"
            }
            Kind::RemoveControlPoint => "Select curve for control point removal:",
            // NEW (OURS prompts, #1206).
            Kind::ExtractSubCrv if r.from.is_some() => {
                "End of the part. Pick a point on the curve or type a parameter:"
            }
            Kind::ExtractSubCrv if r.first.is_some() => {
                "Start of the part. Pick a point on the curve or type a parameter:"
            }
            Kind::ExtractSubCrv => "Select curve to extract a part from:",
            // NEW (OURS prompts, #91).
            Kind::DeleteSubCrv if r.from.is_some() => {
                "End of the deletion. Pick a point on the curve or type a length:"
            }
            Kind::DeleteSubCrv if r.first.is_some() => {
                "Start of the deletion. Pick a point on the curve:"
            }
            Kind::DeleteSubCrv => "Select curve to delete a part from:",
            // NEW (OURS prompts, #1368).
            Kind::InsertLineIntoCrv if r.from.is_some() => {
                "End of the line. Pick a point on the curve or type a parameter:"
            }
            Kind::InsertLineIntoCrv if r.first.is_some() => {
                "Start of the line. Pick a point on the curve or type a parameter:"
            }
            Kind::InsertLineIntoCrv => "Select curve to insert a line into:",
            // NEW (OURS prompts, #91).
            Kind::CrvSeam if !r.seams.is_empty() => {
                "New seam point. Pick a point on a curve. Press Enter when done:"
            }
            Kind::CrvSeam => "Select closed curves to adjust seam:",
            // OURS prompts (#1372).
            Kind::SrfSeam if r.srf.is_some() => "New seam location:",
            Kind::SrfSeam => "Select surface to adjust seam:",
            Kind::JoinCopy => "Select objects to join:",
            // NEW (OURS prompt, #1225).
            Kind::FillMeshHoles => "Select meshes to fill:",
            // NEW (OURS prompt, #1211).
            Kind::MergeCrv => "Select curves connected end to end:",
            // NEW (OURS prompt, #1388).
            Kind::DupMeshHoleBoundary => "Select an edge on an open mesh boundary:",
            // NEW (OURS prompt, #1393).
            Kind::SelChain => "Select a curve of the chain:",
            Kind::SelBox | Kind::SelVolumeSphere => r.select_volume.prompt(),
            Kind::PointGrid => r.point_grid.prompt(),
            Kind::ZoomTarget => zoom_target::prompt(r),
            Kind::AddGuide | Kind::RemoveGuide => guides::prompt(r),
            Kind::SelRectangular
            | Kind::SelCircular
            | Kind::SelFence
            | Kind::Lasso
            | Kind::SelBrush
            | Kind::ZoomWindow => r.select_region.prompt(self),
            Kind::DrapePt => r.drape_pt.prompt(),
            Kind::ScaleTextHeight if r.set.is_empty() => "Select text to scale:",
            Kind::ScaleTextHeight => "Scale factor:",
            Kind::Drape => r.drape.prompt(),
            // NEW (OURS prompts, #1383).
            Kind::Symmetry => r.symmetry.prompt(r.first.is_some(), r.points.len()),
            // NEW (OURS prompts, #1213).
            Kind::ExtendSrf => r.extend_srf.prompt(r.first.is_some()),
            // OURS prompt (#1428).
            Kind::CenterMark => "Select circles or arcs for center marks:",
            // OURS prompt (#1456).
            Kind::PolygonCount => "Select objects to count polygons of:",
            // NEW (OURS prompts, #1793, #1794).
            Kind::AddNgonsToMesh => "Select meshes to add n-gons to:",
            Kind::DeleteMeshNgons => "Select meshes to remove n-gons from:",
            Kind::ExtractMeshEdges => "Select meshes to extract edges from:",
            // OURS prompt (#1687).
            Kind::SelNakedMeshEdgePt => "Select meshes:",
            // OURS prompt (#1912).
            Kind::SelMeshEdges => "Select meshes to select edges of:",
            // OURS prompt (#1672).
            Kind::ExtractNonManifoldMeshEdges => {
                "Select meshes to extract non-manifold edges from:"
            }
            // OURS prompts (#1742).
            Kind::OffsetMesh if r.first.is_some() => {
                "Offset distance. Press Enter to offset the mesh:"
            }
            Kind::OffsetMesh => "Select mesh to offset:",
            // OURS prompts (#1841).
            Kind::BoxEdit if r.first.is_some() => box_edit::READY,
            Kind::BoxEdit => box_edit::SELECT,
            // OURS prompts (#1518).
            Kind::AlignVertices if r.first.is_some() => {
                "Distance to adjust. Press Enter to align the vertices:"
            }
            Kind::AlignVertices => "Select meshes to align vertices of:",
            // OURS prompts (#1747).
            Kind::MatchMeshEdge if r.first.is_some() => {
                "Distance to adjust. Press Enter to match the mesh edges:"
            }
            Kind::MatchMeshEdge => "Select meshes to match the edges of:",
            // OURS prompts (#1751).
            Kind::TextObject => r.text_object.prompt(),
            // OURS prompt (#1792).
            Kind::RepairMesh => "Select mesh to repair:",
            // OURS prompts (#1666-#1670).
            Kind::ExtractDuplicateMeshFaces
            | Kind::ExtractMeshFacesByArea
            | Kind::ExtractMeshFacesByAspectRatio
            | Kind::ExtractMeshFacesByDraftAngle
            | Kind::ExtractMeshFacesByEdgeLength
            | Kind::SelMeshFacesByArea
            | Kind::SelMeshFacesByAspectRatio
            | Kind::SelMeshFacesByDraftAngle
            | Kind::SelMeshFacesByEdgeLength => r.mx.prompt(r.kind, r.points.len()),
            k @ (Kind::CollapseMeshFacesByArea
            | Kind::CollapseMeshFacesByEdgeLength
            | Kind::CollapseMeshFacesByAspectRatio
            | Kind::Unweld) => mesh_collapse::prompt(k, r.first.is_some()),
            // OURS prompts (#1464).
            Kind::TiltView => tilt_view::prompt(r),
            Kind::OneView if r.one_view.is_some_and(|s| s.asking_angle) => {
                super::one_view::ANGLE_PROMPT
            }
            Kind::OneView => super::one_view::PROMPT,
            // OURS prompt (#1546).
            Kind::LayerBook => layer_book::PROMPT,
            // OURS prompts (#1457).
            Kind::ShowEnds => r.show_ends.prompt(),
            // OURS prompt (#1455).
            Kind::MeshPolyline => "Select closed polylines to mesh:",
            Kind::MeshFromPoints => "Select points to mesh:",
            // OURS prompt.
            Kind::PointCloud => r.point_cloud.prompt(),
            // OURS prompt (MEASURED step: select a point cloud).
            Kind::ReducePointCloud => "Select point cloud to reduce:",
            // DERIVED (help steps), OURS wording.
            Kind::PlanarMesh => "Select closed planar curves to mesh:",
            // OURS prompts (#1582).
            Kind::DivideAlongCreases if r.first.is_some() => {
                "Press Enter to divide the surfaces along their creases:"
            }
            Kind::DivideAlongCreases => "Select surfaces to divide along their creases:",
            Kind::MeshOutline => "Select meshes, surfaces or polysurfaces to outline:",
            // NEW (OURS prompt, #1214).
            Kind::MergeSrf => "Select two surfaces to merge:",
            // NEW (OURS prompts, #1376).
            Kind::RailRevolve => r.rail_revolve.prompt(),
            // NEW (OURS prompts, #1369).
            Kind::CurveBoolean => r.curve_boolean.prompt(),
            // NEW (OURS prompts, #1642-#1644).
            Kind::PlanarDifference => r.planar_bool.prompt(Planar::Difference),
            Kind::PlanarIntersection => r.planar_bool.prompt(Planar::Intersection),
            // NEW (OURS prompt, #1642).
            Kind::PlanarUnion => "Select two or more closed planar curves to unite:",
            // NEW (OURS prompts, #1435, #1432).
            Kind::Connect => r.connect.prompt(),
            Kind::Smash => "Select surfaces to smash. Press Enter when done:",
            Kind::GCon => r.gcon.prompt(),
            Kind::Radius | Kind::Diameter if r.part.asking() => r.part.prompt(),
            Kind::Radius | Kind::Diameter if r.select_curve && r.limit.is_none() => "Select curve:",
            // OURS: the prompt wording (MEASURED steps: select a curve, then pick).
            Kind::CurvatureCircle if r.limit.is_none() => "Select curve for curvature evaluation:",
            Kind::CurvatureCircle => {
                "Pick to mark the curvature with a circle. Press Enter when done:"
            }
            Kind::Radius => "Select point on curve for radius measurement. Press Enter when done:",
            Kind::Diameter => {
                "Select point on curve for diameter measurement. Press Enter when done:"
            }
            // NEW (OURS prompts): Spacing=Distance and the Direction pick.
            Kind::Distribute if r.asking_spacing => "Spacing distance:",
            Kind::Distribute if r.dir_pick && r.points.is_empty() => "Start of direction:",
            Kind::Distribute if r.dir_pick => "End of direction:",
            Kind::Distribute if r.first.is_some() => "Direction:",
            Kind::Distribute => "Select objects to distribute:",
            // NEW (OURS prompts, #1431).
            Kind::SetPt if r.first.is_some() => "Location to match:",
            Kind::SetPt => "Select objects to set:",
            // NEW (OURS prompts, #1434): the tolerance step has a number in it.
            Kind::Fair => "Select curves to fair:",
            // NEW (OURS prompts, #1580, #1581).
            Kind::ModifyRadius => "Select arcs or circles to change the radius of:",
            Kind::AlignProfiles if r.first.is_some() => "Select curve to change:",
            Kind::AlignProfiles => "Select curve to align to:",
            Kind::SoftEditCrv => "Select curve to edit:",
            Kind::SoftMove | Kind::HBar => "Select curve or surface to edit:",
            Kind::EndBulge => "Select curve or surface to adjust near its end:",
            // NEW (OURS prompts, #1437).
            Kind::Bend if r.first.is_some() => bend::prompt(r.points.len()),
            Kind::Bend => "Select objects to bend:",
            // NEW (OURS prompts, #1884).
            Kind::Maelstrom if r.first.is_some() => r.maelstrom.prompt(r.points.len()),
            Kind::Maelstrom => "Select objects to twist around an axis:",
            // NEW (OURS prompts, #1459).
            Kind::Ribbon => ribbon::prompt(r),
            Kind::RibbonOffset if r.first.is_none() => "Select a closed curve to offset:",
            Kind::RibbonOffset => "Side to offset:",
            // OURS prompts (#1935).
            Kind::SelControlPointRegion if r.first.is_none() => "Select a curve or surface:",
            Kind::SelControlPointRegion if r.points.is_empty() => "First corner of the region:",
            Kind::SelControlPointRegion => "Second corner of the region:",
            // NEW (OURS prompts, #1720).
            Kind::DevLoft => r.dev_loft.prompt(r.first.is_some()),
            Kind::Taper if r.first.is_some() => r.taper.prompt(r.points.len()),
            Kind::Taper => "Select objects to taper:",
            Kind::Stretch if r.first.is_some() => stretch::prompt(r.points.len()),
            Kind::Stretch => "Select objects to stretch:",
            Kind::Align => align::prompt(r.first.is_some(), r.align_mode),
            Kind::Dir => r
                .dir
                .as_ref()
                .map_or(super::dir::SHOW_PROMPT, |d| d.prompt()),
            // The session's own prompt (`curve_tool_prompt`).
            Kind::ScaleNU
            | Kind::ScaleByPlane
            | Kind::Shear
            | Kind::ArrayCrv
            | Kind::ArrayCrvOnSrf
            | Kind::Flow
            | Kind::FlowAlongSrf
            | Kind::Reparameterize
            | Kind::MakeUniformUV
            | Kind::ScalePositions
            | Kind::OrientOnCrv => "",
            Kind::DupMeshEdge
            | Kind::ExtractMeshFaces
            | Kind::ExtractMeshPart
            | Kind::SwapMeshEdge
            | Kind::FillMeshHole
            | Kind::SplitMeshEdge
            | Kind::InsertPoint
            | Kind::PatchSingleFace
            | Kind::DeleteFaces
            | Kind::DeleteMeshFaces
            | Kind::ExtractConnectedMeshFaces
            | Kind::SelConnectedMeshFaces
            | Kind::SelEdgeLoop
            | Kind::SelMeshPart
            | Kind::CollapseMeshVertex
            | Kind::CollapseMeshEdge
            | Kind::CollapseMeshFace
            | Kind::ExtrudeMesh
            | Kind::MergeFaces
            | Kind::UnweldEdge
            | Kind::UnweldVertex
            | Kind::WeldEdge => "",
            Kind::SetSurfaceTangent | Kind::Heightfield => "",
            // Its prompt has numbers in it (`curve_tool_prompt`).
            Kind::SrfPtGrid
            | Kind::SrfControlPtGrid
            | Kind::Weight
            | Kind::OffsetMultiple
            | Kind::MoveUVN
            | Kind::PointsFromUV
            | Kind::DraftAnglePoint
            | Kind::InterpCrvOnSrf
            | Kind::ShortPath
            | Kind::ExtendCrvOnSrf
            | Kind::MeshTorus
            | Kind::HatchScale
            | Kind::Face3D => "",
            // OURS prompts (#1506, #1507).
            Kind::MeshFromLines => "Select lines to mesh:",
            // DERIVED (help steps), OURS wording.
            Kind::Mesh => "Select surfaces, polysurfaces or solids to mesh:",
            Kind::ReduceMesh => "Select mesh objects to reduce:",
            Kind::MeshToNURB => "Select meshes to convert to NURBS:",
            // DERIVED (help step), OURS wording (#1596).
            Kind::ExtractRenderMesh => {
                "Select surfaces, polysurfaces or solids to extract render meshes from:"
            }
            // OURS wording (#1885, #1883, #1876).
            Kind::ShrinkWrap => {
                "Select surfaces, polysurfaces, meshes, point clouds or points to wrap:"
            }
            Kind::QuadRemesh => "Select closed surfaces, polysurfaces or meshes to remesh:",
            Kind::CreateRegions => "Select polysurfaces to divide into regions:",
            Kind::RevCloud if r.points.is_empty() => "Start of revision cloud:",
            Kind::RevCloud => "Next point of revision cloud. Press Enter when done:",
            Kind::MeshPlane | Kind::MeshCylinder | Kind::MeshCone => mesh_prims::prompt(r),
        }
    }
    /// The mesh-part commands (`meshpick`).
    fn is_mesh_pick(self) -> bool {
        matches!(
            self,
            Kind::DupMeshEdge
                | Kind::ExtractMeshFaces
                | Kind::ExtractMeshPart
                | Kind::SwapMeshEdge
                | Kind::FillMeshHole
                | Kind::SplitMeshEdge
                | Kind::InsertPoint
                | Kind::PatchSingleFace
                | Kind::DeleteFaces
                | Kind::DeleteMeshFaces
                | Kind::ExtractConnectedMeshFaces
                | Kind::SelConnectedMeshFaces
                | Kind::SelEdgeLoop
                | Kind::SelMeshPart
                | Kind::CollapseMeshVertex
                | Kind::CollapseMeshEdge
                | Kind::CollapseMeshFace
                | Kind::ExtrudeMesh
                | Kind::MergeFaces
                | Kind::UnweldEdge
                | Kind::UnweldVertex
                | Kind::WeldEdge
        )
    }
    /// The mesh commands that pick objects and then set a value (`mesh_collapse`).
    fn is_mesh_reduce(self) -> bool {
        matches!(
            self,
            Kind::CollapseMeshFacesByArea
                | Kind::CollapseMeshFacesByEdgeLength
                | Kind::CollapseMeshFacesByAspectRatio
                | Kind::Unweld
        )
    }
    /// The commands that take faces of whole meshes (`mesh_extract_cmds`).
    fn is_face_filter(self) -> bool {
        matches!(
            self,
            Kind::ExtractDuplicateMeshFaces
                | Kind::ExtractMeshFacesByArea
                | Kind::ExtractMeshFacesByAspectRatio
                | Kind::ExtractMeshFacesByDraftAngle
                | Kind::ExtractMeshFacesByEdgeLength
                | Kind::SelMeshFacesByArea
                | Kind::SelMeshFacesByAspectRatio
                | Kind::SelMeshFacesByDraftAngle
                | Kind::SelMeshFacesByEdgeLength
        )
    }
    /// SelMeshFacesBy* (#1920-#1922): the ExtractMeshFacesBy* filter each one selects by.
    pub(super) fn face_filter_base(self) -> Kind {
        match self {
            Kind::SelMeshFacesByArea => Kind::ExtractMeshFacesByArea,
            Kind::SelMeshFacesByAspectRatio => Kind::ExtractMeshFacesByAspectRatio,
            Kind::SelMeshFacesByDraftAngle => Kind::ExtractMeshFacesByDraftAngle,
            Kind::SelMeshFacesByEdgeLength => Kind::ExtractMeshFacesByEdgeLength,
            k => k,
        }
    }
    /// SrfPtGrid and SrfControlPtGrid (`srf_pt_grid`).
    fn is_region(self) -> bool {
        matches!(
            self,
            Kind::SelRectangular
                | Kind::SelCircular
                | Kind::SelFence
                | Kind::Lasso
                | Kind::SelBrush
                | Kind::ZoomWindow
        )
    }

    fn is_grid(self) -> bool {
        matches!(self, Kind::SrfPtGrid | Kind::SrfControlPtGrid)
    }
    /// The affine transform commands (`xform_cmds`).
    fn is_affine(self) -> bool {
        matches!(
            self,
            Kind::ScaleNU
                | Kind::ScaleByPlane
                | Kind::Shear
                | Kind::ArrayCrv
                | Kind::ArrayCrvOnSrf
                | Kind::Flow
                | Kind::FlowAlongSrf
                | Kind::Reparameterize
                | Kind::MakeUniformUV
                | Kind::ScalePositions
                | Kind::OrientOnCrv
        )
    }
    /// The tools that take one curve, then points on it.
    fn picks_on_curve(self) -> bool {
        matches!(
            self,
            Kind::InsertKnot
                | Kind::InsertControlPoint
                | Kind::InsertKink
                | Kind::InsertEditPoint
                | Kind::RemoveKnot
                | Kind::RemoveControlPoint
        )
    }
    /// The planar boolean this command runs (#1642-#1644).
    pub(super) fn planar(self) -> Option<Planar> {
        match self {
            Kind::PlanarDifference => Some(Planar::Difference),
            Kind::PlanarIntersection => Some(Planar::Intersection),
            _ => None,
        }
    }

    fn wants_points(self, r: &Running) -> bool {
        matches!(
            self,
            Kind::Points
                | Kind::Lines
                | Kind::EvaluatePt
                | Kind::DupMeshHoleBoundary
                | Kind::MeshTorus
                | Kind::RevCloud
                | Kind::Face3D
                | Kind::SelBox
                | Kind::PointGrid
                | Kind::SelVolumeSphere
                | Kind::ZoomTarget
                | Kind::AddGuide
                | Kind::DrapePt
                | Kind::Drape
        ) || self.is_region()
            || ((self.picks_on_curve()
                || self == Kind::ExtractSubCrv
                || self == Kind::DeleteSubCrv
                || self == Kind::InsertLineIntoCrv)
                && r.first.is_some())
            || (self == Kind::CrvSeam && !r.seams.is_empty())
            || (self == Kind::SrfSeam && r.srf.is_some())
            || (self == Kind::TextObject && r.text_object.wants_point())
            || (self == Kind::Symmetry && r.first.is_some())
            || (self == Kind::SoftEditCrv && r.first.is_some())
            || (self == Kind::SoftMove && r.first.is_some())
            || (self == Kind::EndBulge && r.first.is_some())
            || (self == Kind::HBar && r.first.is_some())
            || (self == Kind::ExtendSrf && r.first.is_some() && r.extend_srf.edge.is_none())
            || (self == Kind::RailRevolve && r.rail_revolve.wants_points())
            || (self == Kind::CurveBoolean && r.curve_boolean.wants_points())
            || (self == Kind::Connect && r.connect.chosen.is_some())
            || (self == Kind::GCon && r.gcon.chosen.is_some())
            || r.xf.as_ref().is_some_and(|s| s.wants_point())
            || (self == Kind::Distribute && r.first.is_some() && !r.asking_spacing)
            || (self == Kind::Align && r.align_mode.is_some())
            || (matches!(
                self,
                Kind::SetPt | Kind::Ribbon | Kind::RibbonOffset | Kind::SelControlPointRegion
            ) && r.first.is_some())
            || (self == Kind::OffsetMultiple && r.offsets.wants_side())
            || (matches!(
                self,
                Kind::Bend | Kind::Maelstrom | Kind::Taper | Kind::Stretch
            ) && r.first.is_some())
            || (self.is_grid() && srf_pt_grid::wants_points(r))
            || (self.face_filter_base() == Kind::ExtractMeshFacesByDraftAngle
                && !r.mx.ids.is_empty())
            || mesh_prims::is_mesh_prim(self)
            || (self == Kind::PointsFromUV && r.first.is_some() && r.points_uv.wants_face())
            || (self == Kind::DraftAnglePoint && r.first.is_some())
            || (self == Kind::InterpCrvOnSrf && !r.interp_srf.wants_object())
            || (self == Kind::ShortPath && !r.short_path.wants_object())
            || (self == Kind::PolylineOnMesh && r.on_mesh.chosen())
            || (self == Kind::PointCloud && r.point_cloud.wants_points())
            || (self == Kind::MeshTrim && r.mesh_trim.wants_part())
            || (self == Kind::CSec && r.csec.wants_points())
            || (matches!(self, Kind::Radius | Kind::Diameter)
                && !r.part.wants_curve()
                && (!r.select_curve || r.limit.is_some() || r.part.wants_point()))
            || (self == Kind::CurvatureCircle && r.limit.is_some())
    }
}

/// `opts.format_prompt`: `base ( A  B=C ):`.
fn prompt(base: &str, options: &[String]) -> String {
    if options.is_empty() {
        return base.to_string();
    }
    let head = base.strip_suffix(':').unwrap_or(base);
    format!("{head} ( {} ):", options.join("  "))
}

/// The visible option `text` names (case-insensitive, a unique prefix), and its value.
pub(super) fn match_option(text: &str, options: &[String]) -> Option<(String, Option<String>)> {
    let (name, value) = match text.split_once('=') {
        Some((n, v)) => (n.trim(), Some(v.trim().to_string())),
        None => (text.trim(), None),
    };
    if name.is_empty() {
        return None;
    }
    let names: Vec<&str> = options
        .iter()
        .map(|o| o.split('=').next().unwrap_or(o))
        .collect();
    if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(name)) {
        return Some((n.to_string(), value));
    }
    let low = name.to_ascii_lowercase();
    let hits: Vec<&&str> = names
        .iter()
        .filter(|n| n.to_ascii_lowercase().starts_with(&low))
        .collect();
    (hits.len() == 1).then(|| (hits[0].to_string(), value))
}

fn yes(value: Option<String>, current: bool) -> Option<bool> {
    match value {
        None => Some(!current),
        Some(v) => narwhal_pure_core::options_coerce::parse_bool(&v),
    }
}

/// The curve tool typed in full. InsertControlPoint (#1290), InsertKink (#1209) and RemoveKnot (#1208) have no
/// catalog row, so without this Tab would hand the name to the catalog, whose fuzzy match is `InsertKnot`.
pub(super) fn exact_name(typed: &str) -> Option<&'static str> {
    let word = typed.trim().trim_start_matches(['_', '-']);
    NAMES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(word))
        .map(|(n, _)| *n)
}

impl App {
    /// Starts a curve tool by name.
    pub(super) fn curve_tool_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let &(name, kind) = NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if kind == Kind::RemoveGuide && self.guides.lines.is_empty() {
            self.hud
                .cmd
                .message(format!("{name}: there are no guides to remove"));
            return Some(quiet());
        }
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let ids = self.selected_ids();
        let mut r = Running {
            point_attrs: Vec::new(),
            points_committed: false,
            kind,
            points: Vec::new(),
            first: None,
            from: None,
            reported: 0,
            close_wide: true,
            // B28/7 (DERIVED, help CloseCrv): curves "within joining tolerance" are closed
            // by moving the end point, wider gaps get a line -- so the default is the
            // document's absolute tolerance, not 0 (0 = "always move endpoints", which is
            // only what the user gets by typing it). Exact reference default not measured.
            tolerance: self.model_tolerance(),
            midpoints: false,
            symmetrical: false,
            knot_records: 0,
            // OURS: 1, so a corner is not joined unless Roundness=0 is asked for.
            roundness: 1.0,
            select_curve: false,
            limit: None,
            part: radius_part::Session::default(),
            mark: false,
            units: "ModelUnits",
            units_ask: false,
            center: false,
            set: Vec::new(),
            spacing: None,
            asking_spacing: false,
            dir_pick: false,
            evaluate: self.evaluate_options,
            keep_original: false,
            join_disjoint: false,
            delete_input: true,
            hatch_scaling: false,
            split_kink: Default::default(),
            chamfer: Default::default(),
            dir: (kind == Kind::Dir).then(Box::default),
            seams: Vec::new(),
            seam_last: 0,
            srf: None,
            xf: kind
                .is_affine()
                .then(|| Box::new(xform_cmds::Session::new(kind))),
            align_mode: None,
            align_world: false,
            mesh: kind.is_mesh_pick().then(|| {
                let mut s = meshpick::Session::new(kind);
                s.connected = self.mesh_extract.connected;
                if kind == Kind::UnweldVertex {
                    // Ctrl+Shift picked mesh vertices answer the prompt.
                    s.vertices = self
                        .sel_parts
                        .iter()
                        .filter(|p| p.1 == narwhal_host_select::PartKind::Vertex)
                        .map(|p| (hd::Id(p.0.to_le_bytes()), p.2))
                        .collect();
                }
                Box::new(s)
            }),
            mx: mesh_extract_cmds::Session::new(self.mesh_extract),
            grid: Default::default(),
            uvn: Default::default(),
            set_pt: set_pt::Session::new(self.set_pt_options),
            fair: Default::default(),
            modify_radius: Default::default(),
            soft_edit: Default::default(),
            soft_move: Default::default(),
            hbar: Default::default(),
            end_bulge: Default::default(),
            bend: Default::default(),
            maelstrom: Default::default(),
            taper: Default::default(),
            offsets: Default::default(),
            stretch_copy: false,
            moved: Default::default(),
            remove_line: Default::default(),
            points_uv: Default::default(),
            draft_pt: Default::default(),
            interp_srf: Default::default(),
            short_path: Default::default(),
            ecos: Default::default(),
            mesh_torus: Default::default(),
            divide_creases: Default::default(),
            reduce_cloud: Default::default(),
            select_volume: select_volume::Session::new(kind),
            point_grid: Default::default(),
            select_region: Default::default(),
            drape_pt: Default::default(),
            drape: Default::default(),
            dev_loft: Default::default(),
            ribbon: Default::default(),
            chain: Default::default(),
            symmetry: Default::default(),
            extend_srf: Default::default(),
            cmark: self.center_mark_options,
            ltseg: Default::default(),
            tilt: (kind == Kind::TiltView).then(|| self.tilt_view_start()),
            guides: Vec::new(),
            one_view: (kind == Kind::OneView).then(|| self.one_view_start()),
            mesh_edges: Default::default(),
            sel_mesh_edges: Default::default(),
            box_edit: Default::default(),
            align_vertices: Default::default(),
            match_mesh_edge: Default::default(),
            text_object: Default::default(),
            repair_mesh: None,
            mesh_collapse: self.mesh_collapse,
            offset_mesh: self.offset_mesh,
            show_ends: Default::default(),
            merge_srf: Default::default(),
            document_tolerance: self.model_tolerance(),
            rail_revolve: Default::default(),
            curve_boolean: Default::default(),
            planar_bool: super::planar_bool::Session::with_delete(self.planar_delete_input),
            planar_boolean: Default::default(),
            edit_points: Default::default(),
            connect: Default::default(),
            extract_copy: true,
            mesh_prim: Default::default(),
            gcon: Default::default(),
            mesh_from_lines: Default::default(),
            mesh_from_points: Default::default(),
            point_cloud: Default::default(),
            mesh_convert: Default::default(),
            wrap: Default::default(),
            regions: Default::default(),
            rev_cloud: Default::default(),
            face3d: Default::default(),
            on_mesh: Default::default(),
            mesh_trim: Default::default(),
            sdc: Default::default(),
            csec: Default::default(),
        };
        match kind {
            // preselect_names = 1: a preselection answers the object step at once.
            Kind::CloseCrv if !ids.is_empty() => return Some(self.close_curves(&r, &ids)),
            Kind::JoinCopy if !ids.is_empty() => return Some(self.join_copy(&ids, false)),
            Kind::Weight => return Some(self.weight_begin(r)),
            Kind::MoveUVN => return Some(self.move_uvn_begin(r)),
            Kind::LayerBook => {
                self.crv_tool = Some(r);
                return Some(self.layer_book_turn("Resume"));
            }
            Kind::DeleteFaces => {
                self.crv_tool = Some(r);
                if let Some(done) = self.delete_faces_start() {
                    return Some(done);
                }
                self.ask_curve_tool();
                return Some(quiet());
            }
            Kind::MergeFaces => {
                self.crv_tool = Some(r);
                if let Some(done) = self.merge_faces_start(&ids) {
                    return Some(done);
                }
                self.ask_curve_tool();
                return Some(quiet());
            }
            Kind::UnweldVertex if r.mesh.as_ref().is_some_and(|s| s.has_vertices()) => {
                self.crv_tool = Some(r);
                return Some(self.mesh_pick_input(""));
            }
            Kind::SetPt => return Some(self.set_pt_begin(r, ids)),
            Kind::HatchScale => return Some(self.hatch_scale_begin(r)),
            Kind::OffsetMultiple if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.offsets_begin(ids));
            }
            Kind::Fair if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.fair_begin(ids));
            }
            Kind::SoftEditCrv if ids.len() == 1 => {
                self.crv_tool = Some(r);
                return Some(self.soft_edit_begin(ids));
            }
            Kind::SoftMove if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.soft_move_begin(ids));
            }
            Kind::HBar if ids.len() == 1 => {
                self.crv_tool = Some(r);
                return Some(self.hbar_begin(ids));
            }
            Kind::EndBulge if ids.len() == 1 => {
                self.crv_tool = Some(r);
                return Some(self.end_bulge_begin(ids));
            }
            Kind::ModifyRadius if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.modify_radius_begin(ids));
            }
            Kind::DevLoft if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.dev_loft_objects(&ids));
            }
            Kind::Ribbon | Kind::RibbonOffset if ids.len() == 1 => {
                self.crv_tool = Some(r);
                return Some(self.ribbon_begin(&ids));
            }
            Kind::SelControlPointRegion => {
                if let Some(c) = self.sel_cp_region_preselected() {
                    return Some(c);
                }
                if ids.len() == 1 {
                    self.crv_tool = Some(r);
                    return Some(self.cp_region_begin(&ids));
                }
            }
            Kind::CrvSeam if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.crv_seam_begin(&ids));
            }
            Kind::SrfSeam if ids.len() == 1 => {
                self.crv_tool = Some(r);
                return Some(self.srf_seam_begin(ids[0]));
            }
            Kind::FillMeshHoles if !ids.is_empty() => {
                return Some(self.fill_mesh_holes(&ids, false))
            }
            Kind::MergeCrv if ids.len() >= 2 => return Some(self.merge_curves(&ids, &r)),
            Kind::Symmetry if ids.len() == 1 => {
                self.crv_tool = Some(r);
                return Some(self.symmetry_preselected(&ids));
            }
            Kind::PolylineOnMesh | Kind::MeshSplit | Kind::IntersectTwoSets | Kind::MeshTrim
                if !ids.is_empty() =>
            {
                self.crv_tool = Some(r);
                return Some(match kind {
                    Kind::PolylineOnMesh => self.polyline_on_mesh_object(&ids),
                    Kind::IntersectTwoSets => self.two_sets_objects(&ids),

                    Kind::MeshTrim => self.mesh_trim_objects(&ids),
                    _ => self.mesh_split_objects(&ids),
                });
            }
            Kind::CSec if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.csec_objects(&ids));
            }
            Kind::PointsFromUV if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.points_uv_objects(&ids));
            }
            Kind::DraftAnglePoint if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.draft_pt_objects(&ids));
            }
            Kind::InterpCrvOnSrf if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.interp_srf_objects(&ids));
            }
            Kind::ShortPath if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.short_path_objects(&ids));
            }
            Kind::ExtendCrvOnSrf if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.ecos_objects(&ids));
            }
            Kind::ExtendSrf if ids.len() == 1 => {
                self.crv_tool = Some(r);
                return Some(self.extend_srf_object(&ids));
            }
            Kind::PolygonCount if !ids.is_empty() => return Some(self.polygon_count(&ids)),
            Kind::AddNgonsToMesh if !ids.is_empty() => return Some(self.mesh_ngons(&ids, true)),
            Kind::DeleteMeshNgons if !ids.is_empty() => return Some(self.mesh_ngons(&ids, false)),
            Kind::ScaleTextHeight if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.scale_text_height_objects(ids));
            }
            // No options: a preselection answers at once. The filters with values show
            // them first; Enter then takes the selection.
            Kind::ExtractDuplicateMeshFaces if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.mesh_filter_objects(ids));
            }
            Kind::SelNakedMeshEdgePt if !ids.is_empty() => {
                return Some(self.sel_naked_mesh_points(&ids))
            }
            Kind::ExtractMeshEdges if !ids.is_empty() => {
                return Some(self.extract_mesh_edges(&ids))
            }
            Kind::SelMeshEdges if !ids.is_empty() => return Some(self.sel_mesh_edges(&ids)),
            Kind::ExtractNonManifoldMeshEdges if !ids.is_empty() => {
                return Some(self.extract_non_manifold_edges(&ids))
            }
            Kind::OffsetMesh if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.offset_mesh_begin(&ids));
            }
            Kind::RepairMesh if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.repair_mesh_begin(&ids));
            }
            Kind::BoxEdit if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.box_edit_begin(ids));
            }
            Kind::AlignVertices if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.align_vertices_begin(ids));
            }
            Kind::MatchMeshEdge if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.match_mesh_edge_begin(ids));
            }
            k if k.is_mesh_reduce() && !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.mesh_reduce_begin(ids));
            }
            Kind::ShowEnds if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.show_ends_objects(&ids));
            }
            Kind::MeshPolyline if !ids.is_empty() => return Some(self.mesh_polylines(&ids)),
            Kind::MeshFromPoints if !ids.is_empty() => {
                return Some(self.mesh_from_points(&ids, r.mesh_from_points))
            }
            Kind::PointCloud if !ids.is_empty() => {
                let mut s = r.point_cloud.clone();
                match self.point_cloud_start(&ids, &mut s) {
                    Some(done) => return Some(done),
                    None => {
                        r.point_cloud = s;
                        self.crv_tool = Some(r);
                        self.scene.selected.clear();
                        self.ask_curve_tool();
                        return Some(quiet());
                    }
                }
            }
            Kind::ReducePointCloud if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.reduce_cloud_begin(ids));
            }
            Kind::PlanarMesh if !ids.is_empty() => return Some(self.planar_mesh(&ids)),
            Kind::DivideAlongCreases if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.divide_creases_begin(ids));
            }
            Kind::MeshOutline if !ids.is_empty() => return Some(self.mesh_outline(&ids)),
            Kind::MeshFromLines if !ids.is_empty() => {
                return Some(self.mesh_from_lines(&ids, r.mesh_from_lines))
            }
            Kind::Mesh | Kind::ReduceMesh if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.mesh_convert_begin(ids));
            }
            Kind::MeshToNURB if !ids.is_empty() => return Some(self.mesh_to_nurb(&ids)),
            Kind::ExtractRenderMesh if !ids.is_empty() => {
                return Some(self.extract_render_meshes(&ids))
            }
            Kind::ShrinkWrap if !ids.is_empty() => return Some(self.shrink_wrap(&ids, r.wrap)),
            Kind::QuadRemesh if !ids.is_empty() => return Some(self.quad_remesh(&ids, r.wrap)),
            Kind::CreateRegions if !ids.is_empty() => {
                return Some(self.create_regions(&ids, r.regions))
            }
            Kind::RemoveMultiKnot if !ids.is_empty() => return Some(self.remove_multi_knots(&ids)),
            Kind::SplitKink if !ids.is_empty() => {
                return Some(self.split_kinks(&ids, r.split_kink.angle))
            }
            Kind::EqualizeKnots if !ids.is_empty() => return Some(self.equalize_knots(&ids)),
            Kind::ChamferCorners if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.chamfer_corners_objects(ids));
            }
            Kind::ExtractLineTypeSegments if !ids.is_empty() => {
                return Some(self.extract_linetype_segments(&ids, r.ltseg))
            }
            Kind::CenterMark if !ids.is_empty() => {
                return Some(self.center_marks(&ids, self.center_mark_options))
            }
            Kind::MergeSrf if ids.len() == 2 => {
                return Some(self.merge_surfaces(&ids, Default::default()))
            }
            Kind::RailRevolve if matches!(ids.len(), 1 | 2) => {
                r.rail_revolve = self.rail_revolve_objects(r.rail_revolve, &ids);
            }
            Kind::PlanarDifference | Kind::PlanarIntersection if !ids.is_empty() => {
                let op = kind.planar().expect("planar");
                self.crv_tool = Some(r);
                return Some(self.planar_bool_objects(op, &ids));
            }
            Kind::CurveBoolean if ids.len() > 1 => {
                self.crv_tool = Some(r);
                return Some(self.curve_boolean_objects(&ids));
            }
            Kind::PlanarUnion if ids.len() > 1 => {
                return Some(self.planar_union(&ids, r.planar_boolean))
            }
            Kind::Smash if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.smash_run(&ids));
            }
            Kind::RemoveControlPoint if !self.sel_points.is_empty() => {
                return Some(self.remove_selected_points())
            }
            Kind::RemoveControlPoint if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.remove_point_begin(ids[0]));
            }
            k if k.picks_on_curve() && !ids.is_empty() => {
                r.first = Some(ids[0]);
                r.remove_line.surface = kind == Kind::RemoveKnot && self.removes_lines(ids[0]);
            }
            Kind::ExtractSubCrv | Kind::DeleteSubCrv | Kind::InsertLineIntoCrv
                if !ids.is_empty() =>
            {
                self.crv_tool = Some(r);
                return Some(self.extract_from(ids[0]));
            }
            // Distribute stores the set in `first` (non-None: at the Direction step).
            Kind::Distribute if !ids.is_empty() => {
                r.first = Some(ids[0]);
                r.set = ids.clone();
            }
            Kind::Align | Kind::Bend | Kind::Maelstrom | Kind::Taper | Kind::Stretch
                if !ids.is_empty() =>
            {
                r.first = Some(ids[0]);
                r.set = ids.clone();
            }
            // preselect_names = 1: the selection is shown at once.
            Kind::Dir if !ids.is_empty() => {
                self.crv_tool = Some(r);
                return Some(self.dir_enter(&ids));
            }
            // MEASURED steps: a preselected curve is the curve.
            Kind::CurvatureCircle if ids.len() == 1 => r.limit = Some(ids[0]),
            Kind::Radius | Kind::Diameter if ids.len() == 1 => {
                if let Some(msg) = self.preselected_circle(ids[0]) {
                    self.hud.cmd.message(msg);
                    self.sync();
                    return Some(quiet());
                }
            }
            _ => {}
        }
        self.crv_tool = Some(r);
        if kind.is_affine() {
            self.xf_preselected(ids);
        }
        self.ask_curve_tool();
        Some(quiet())
    }

    /// Symmetry: `id` is the object, and `place` the end or edge when that is known too.
    pub(super) fn symmetry_chosen(
        &mut self,
        id: hd::Id,
        place: Option<super::symmetry::Place>,
    ) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        r.first = Some(id);
        r.symmetry.place = place;
        self.ask_curve_tool();
        quiet()
    }

    /// ExtendSrf: `id` is the surface, and `edge` its edge when that is known too.
    pub(super) fn extend_srf_chosen(
        &mut self,
        id: hd::Id,
        edge: Option<super::extend_srf::Edge>,
    ) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        r.first = Some(id);
        r.extend_srf.set_pull_at(edge);
        self.ask_curve_tool();
        quiet()
    }

    fn rail_revolve_goes_on(&mut self, session: super::rail_revolve::Session) -> Changed {
        self.crv_tool.as_mut().expect("running").rail_revolve = session;
        self.ask_curve_tool();
        quiet()
    }

    /// Display wires of the running tool (Dir's arrows and hover arrow).
    pub(super) fn curve_tool_wires(&self, cursor: Option<P3>) -> Vec<Vec<P3>> {
        match &self.crv_tool {
            Some(r) if r.kind == Kind::Dir => self.dir_wires(cursor),
            Some(r) if r.kind == Kind::CrvSeam => seam_wires(&r.seams),
            Some(r) if r.kind == Kind::EndBulge => self.end_bulge_wires(cursor),
            Some(r) if r.kind == Kind::HBar => self.hbar_wires(),
            Some(r) if r.kind == Kind::CurveBoolean => r.curve_boolean.wires(),
            Some(r) if r.kind == Kind::InsertEditPoint => r.edit_points.wires(),
            Some(r) if r.mesh.is_some() => self.mesh_pick_wires(),
            Some(Running { srf: Some(s), .. }) => cursor.map_or_else(Vec::new, |q| s.preview(q)),
            Some(r) if r.kind.is_grid() => srf_pt_grid::wires(r),
            Some(r) if r.kind == Kind::PointsFromUV => r.points_uv.wires(0.1),
            Some(r) if r.kind == Kind::InterpCrvOnSrf => self.interp_srf_wires(cursor),
            Some(r) if r.kind == Kind::PolylineOnMesh => r.on_mesh.wires(),
            Some(r) if r.kind == Kind::MeshTrim => r.mesh_trim.wires(),
            Some(r) if r.kind == Kind::CSec => r.csec.wires(r.points.first().copied(), cursor),
            Some(r) if r.kind == Kind::ShowEnds => r.show_ends.wires(self.scene.camera()),
            Some(r) if r.kind == Kind::MeshTorus => {
                r.mesh_torus.wires(cursor, self.mesh_torus_axes())
            }
            Some(r) if r.kind == Kind::PointGrid => {
                r.point_grid.wires(cursor, self.select_volume_axes())
            }
            Some(r) if matches!(r.kind, Kind::SelBox | Kind::SelVolumeSphere) => {
                r.select_volume.wires(cursor, self.select_volume_axes())
            }
            Some(r) if r.kind == Kind::SelBrush => self.sel_brush_wires(),
            Some(r) if r.kind.is_region() => r.select_region.wires(r.kind, cursor),
            Some(r) if r.kind == Kind::DrapePt => r.drape_pt.wires(self.scene.camera(), cursor),
            Some(r) if r.kind == Kind::Drape => r.drape.wires(self.scene.camera(), cursor),
            Some(r) if r.kind == Kind::ExtendSrf => r.first.map_or_else(Vec::new, |id| {
                self.extend_srf_wires(id, r.extend_srf, cursor)
            }),
            Some(r) if r.kind == Kind::DevLoft => r.dev_loft.wires(),
            Some(r) if matches!(r.kind, Kind::Ribbon | Kind::RibbonOffset) => {
                self.ribbon_wires(r, cursor)
            }
            Some(r) if r.kind == Kind::OffsetMultiple => self.offsets_wires(r, cursor),
            _ => Vec::new(),
        }
    }

    pub(super) fn ask_curve_tool(&mut self) {
        // MEASURED today (QA run8 mouse/buttons_nav 01): the step's prompt shows on the
        // prompt line (`session_prompt`), never as a history line.
        self.sync();
    }

    /// The running tool's prompt, for the prompt line.
    pub(super) fn curve_tool_prompt(&self) -> Option<String> {
        let r = self.crv_tool.as_ref()?;
        if matches!(r.kind, Kind::SetSurfaceTangent | Kind::Heightfield) {
            return self.surface_pick_prompt();
        }
        if let Some(s) = &r.xf {
            return Some(prompt(&s.prompt(r.kind), &r.kind.options(r)));
        }
        if let Some(s) = &r.mesh {
            return Some(s.prompt());
        }
        if let Some(s) = &r.repair_mesh {
            return Some(prompt(&s.prompt(), &s.options()));
        }
        if r.kind == Kind::BoxEdit && r.first.is_some() {
            return Some(prompt(&r.box_edit.prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::Weight {
            return Some(self.weight_prompt());
        }
        if r.kind == Kind::MoveUVN {
            return Some(prompt(&self.move_uvn_prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::Fair && r.first.is_some() {
            return Some(prompt(&self.fair_prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::SoftEditCrv && r.first.is_some() {
            return Some(prompt(self.soft_edit_prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::SoftMove && r.first.is_some() {
            return Some(prompt(self.soft_move_prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::HBar && r.first.is_some() {
            return Some(prompt(r.hbar.prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::EndBulge && r.first.is_some() {
            return Some(prompt(self.end_bulge_prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::ModifyRadius && r.first.is_some() {
            return Some(prompt(&self.modify_radius_prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::ReducePointCloud && r.first.is_some() {
            return Some(prompt(&self.reduce_cloud_prompt(), &r.kind.options(r)));
        }
        if let Some(p) = self.mesh_convert_prompt() {
            return Some(p);
        }
        if r.kind == Kind::OffsetMultiple {
            return Some(prompt(&self.offsets_prompt(r), &r.kind.options(r)));
        }
        if r.kind == Kind::PointsFromUV {
            let ask = r.points_uv.prompt(r.first.is_some());
            return Some(prompt(&ask, &r.kind.options(r)));
        }
        if r.kind == Kind::DraftAnglePoint {
            let ask = draft_angle_point::Session::prompt(r.first.is_some());
            return Some(prompt(ask, &r.kind.options(r)));
        }
        if r.kind == Kind::ShortPath {
            return Some(r.short_path.prompt().into());
        }
        if r.kind == Kind::InterpCrvOnSrf {
            return Some(prompt(r.interp_srf.base_prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::ExtendCrvOnSrf {
            return Some(prompt(r.ecos.base_prompt(), &r.kind.options(r)));
        }
        if r.kind.is_grid() {
            return Some(prompt(&srf_pt_grid::prompt(r), &r.kind.options(r)));
        }
        if r.kind == Kind::MeshTorus {
            return Some(prompt(&r.mesh_torus.prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::HatchScale {
            return Some(prompt(&self.hatch_scale_prompt(), &r.kind.options(r)));
        }
        if r.kind == Kind::Face3D {
            return Some(prompt(&r.face3d.prompt(), &r.kind.options(r)));
        }
        if matches!(r.kind, Kind::Radius | Kind::Diameter) && r.units_ask {
            // The unit choices (Liter is a volume unit, refused for a length).
            let choices: Vec<String> = super::measure::AREA_UNIT_CHOICES
                .iter()
                .map(|c| c.0.to_string())
                .filter(|c| c != "Liter")
                .collect();
            return Some(prompt(&format!("Units <{}>", r.units), &choices));
        }
        Some(prompt(r.kind.base_prompt(r), &r.kind.options(r)))
    }

    pub(super) fn curve_tool_end(&mut self, msg: String, changed: bool) -> Changed {
        self.crv_tool = None;
        let paged = self.layer_book_close();
        if !msg.is_empty() {
            self.hud.cmd.message(msg);
        }
        self.sync();
        if changed {
            edited()
        } else {
            Changed {
                upload: paged,
                ..quiet()
            }
        }
    }

    /// Reports `msg` and keeps the tool running.
    pub(super) fn curve_tool_say(&mut self, msg: String, changed: bool) -> Changed {
        self.hud.cmd.message(msg);
        self.ask_curve_tool();
        if changed {
            edited()
        } else {
            quiet()
        }
    }

    pub(super) fn curve_tool_cancel(&mut self) -> Changed {
        // Dir: Esc closes the session's ONE Undo record; its flips stand.
        let changed = self
            .crv_tool
            .as_ref()
            .and_then(Running::dir_session)
            .is_some_and(|d| d.committed);
        self.curve_tool_end("Cancelled".into(), changed)
    }

    /// Esc. MEASURED today (buttons_nav 02): "Lines cancelled", the controller's
    /// "<name> cancelled" (`Machine::cancel`).
    pub(super) fn curve_tool_escape(&mut self) -> Changed {
        self.tilt_view_restore();
        // MEASURED: Esc ends Points and keeps every point placed (one Undo record);
        // with none placed it is a plain cancel.
        if self
            .crv_tool
            .as_ref()
            .is_some_and(|r| r.kind == Kind::Points && !r.points.is_empty())
        {
            return self.points_finish();
        }
        // AddGuide keeps the guides placed, as Points does.
        if self
            .crv_tool
            .as_ref()
            .is_some_and(|r| r.kind == Kind::AddGuide && r.reported > 0)
        {
            return self.add_guide_end();
        }
        self.offsets_restore();
        let name = self.crv_tool.as_ref().map_or("", |r| r.kind.name());
        let changed = self
            .crv_tool
            .as_ref()
            .and_then(Running::dir_session)
            .is_some_and(|d| d.committed);
        self.curve_tool_end(format!("{name} cancelled"), changed)
    }

    /// A viewport click: a point for the point steps, else an object for the set steps.
    pub(super) fn curve_tool_click(&mut self, x: f64, y: f64) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        if r.mesh.is_some() {
            return self.mesh_pick_click(x, y);
        }
        if r.kind == Kind::RemoveGuide {
            return self.remove_guide_click(x, y);
        }
        if r.kind.is_face_filter() && r.mx.picking.is_some() {
            return self.mesh_filter_face_click(x, y);
        }
        if matches!(r.kind, Kind::SetSurfaceTangent | Kind::Heightfield) {
            return self.surface_pick_click(x, y);
        }
        if self.sel_fence_wants_curve() {
            return self.sel_fence_curve_click(x, y);
        }
        if r.kind == Kind::Symmetry && r.symmetry.place.is_none() {
            return self.symmetry_click(r.first, x, y);
        }
        if r.kind == Kind::Connect {
            return self.connect_click(x, y);
        }
        if r.kind == Kind::PolylineOnMesh && r.on_mesh.chosen() {
            return self.polyline_on_mesh_click(x, y);
        }
        if r.kind == Kind::MeshTrim && r.mesh_trim.wants_part() {
            return self.mesh_trim_click(x, y);
        }
        if r.kind == Kind::PointCloud && r.point_cloud.wants_points() {
            return self.point_cloud_click(x, y);
        }
        if r.kind == Kind::PointsFromUV {
            return self.points_uv_click(x, y);
        }
        if r.kind == Kind::DraftAnglePoint {
            return self.draft_pt_click(x, y);
        }
        if r.kind == Kind::ShortPath {
            return self.short_path_click(x, y);
        }
        if r.kind == Kind::InterpCrvOnSrf {
            return self.interp_srf_click(x, y);
        }
        if r.kind == Kind::ExtendCrvOnSrf && r.ecos.wants_surface() {
            return self.ecos_click(x, y).unwrap_or_default();
        }
        if r.kind == Kind::GCon {
            return self.gcon_click(x, y);
        }
        if r.kind == Kind::ExtendSrf {
            if r.extend_srf.edge.is_some() {
                // Past the edge, a click pulls the nearest of the three points (#1619).
                let (id, session) = (r.first.expect("surface chosen"), r.extend_srf);
                return match self.snapped(x, y) {
                    Some(s) => self.extend_srf_click_pull(id, session, s.point),
                    None => quiet(),
                };
            }
            return self.extend_srf_click(r.first, x, y);
        }
        if let (Kind::InsertControlPoint, Some(id), false) = (r.kind, r.first, r.moved.change) {
            return self.insert_control_point_click(id, x, y);
        }
        if matches!(r.kind, Kind::Weight | Kind::MoveUVN) {
            return quiet();
        }
        if r.kind == Kind::DevLoft && r.dev_loft.ready() {
            return quiet();
        }
        if r.kind == Kind::Fair && r.first.is_some() {
            return quiet();
        }
        if r.kind == Kind::ModifyRadius && r.first.is_some() {
            return quiet();
        }
        if matches!(
            r.kind,
            Kind::Mesh
                | Kind::ReduceMesh
                | Kind::BoxEdit
                | Kind::AlignVertices
                | Kind::MatchMeshEdge
                | Kind::OffsetMesh
                | Kind::RepairMesh
                | Kind::DivideAlongCreases
                | Kind::ReducePointCloud
        ) && r.first.is_some()
            || r.kind.is_mesh_reduce() && r.first.is_some()
        {
            return quiet();
        }
        if r.kind == Kind::OffsetMultiple && r.offsets.wants_distance() {
            return quiet();
        }
        if r.kind == Kind::TextObject && !r.text_object.wants_point() {
            return quiet();
        }
        if r.kind == Kind::DupMeshHoleBoundary {
            return self.mesh_boundary_click(x, y);
        }
        if matches!(r.kind, Kind::TiltView | Kind::LayerBook | Kind::OneView) {
            return quiet();
        }
        if r.kind == Kind::ShowEnds && !r.show_ends.picks() {
            return quiet();
        }
        if let (Kind::RemoveKnot, Some(id)) = (r.kind, r.first) {
            let Some(cam) = self.view_camera(x, y).copied() else {
                return Changed::default();
            };
            if r.remove_line.surface {
                return self.remove_line_near(id, |c| {
                    nearest_drawn(&cam, c, x, y).map_or(f64::INFINITY, |(_, away)| away)
                });
            }
            // The knot drawn nearest to the cursor, wherever the curve lies.
            return self.remove_knot_near(id, |p| {
                crate::snap::project(&cam, p)
                    .map_or(f64::INFINITY, |(px, py)| (px - x).hypot(py - y))
            });
        }
        if r.kind == Kind::CurveBoolean && r.curve_boolean.wants_points() {
            return self.curve_boolean_click(x, y);
        }
        if let (Kind::RemoveControlPoint, Some(id)) = (r.kind, r.first) {
            let Some(cam) = self.view_camera(x, y).copied() else {
                return Changed::default();
            };
            // The control point drawn nearest to the cursor.
            return self.remove_point_near(id, |p| {
                crate::snap::project(&cam, p)
                    .map_or(f64::INFINITY, |(px, py)| (px - x).hypot(py - y))
            });
        }
        if r.kind == Kind::SelBrush {
            return self.sel_brush_press(x, y);
        }
        if r.kind == Kind::EndBulge && r.first.is_some() && !r.end_bulge.picked() {
            // The press that picks the place may be held and dragged: the release
            // gives the new location (end_bulge_release).
            // On a surface the place is the exact ray hit of the click.
            let on = if r.end_bulge.srf {
                self.end_bulge_srf_hit(x, y)
            } else {
                None
            };
            let c = match on.or_else(|| self.snapped(x, y).map(|s| s.point)) {
                Some(p) => self.curve_tool_point(p),
                None => return Changed::default(),
            };
            if let Some(r) = self.crv_tool.as_mut() {
                if r.end_bulge.picked() {
                    r.end_bulge.press = Some([x, y]);
                }
            }
            return c;
        }
        if r.kind == Kind::HBar && r.first.is_some() {
            return self.hbar_click(x, y);
        }
        if r.kind == Kind::SoftMove && r.first.is_some() && r.soft_move.wants_place() {
            return match self.seen_place(x, y) {
                Some(p) => self.curve_tool_point(p),
                None => Changed::default(),
            };
        }
        if r.kind.wants_points(r) {
            return match self.snapped(x, y) {
                Some(s) => {
                    self.hud
                        .cmd
                        .message(format!("> {}", super::world_pick_text(s.point)));
                    self.curve_tool_point(s.point)
                }
                None => Changed::default(),
            };
        }
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        if let Some(s) = r.xf.as_deref() {
            if s.picks_path() {
                return self.xf_path_click(k, x, y);
            }
            if !s.takes_objects() {
                return quiet();
            }
        }
        if r.kind == Kind::Dir {
            return self.dir_click(k);
        }
        let single = r.kind.picks_on_curve()
            || r.kind == Kind::ExtractSubCrv
            || r.kind == Kind::DeleteSubCrv
            || r.kind == Kind::InsertLineIntoCrv
            || r.kind == Kind::SrfSeam
            || r.kind == Kind::SelChain
            || r.kind == Kind::Ribbon
            || r.kind == Kind::RibbonOffset
            || (r.kind == Kind::SelControlPointRegion && r.first.is_none())
            || r.kind == Kind::OffsetMesh
            || r.kind == Kind::DevLoft
            || r.kind == Kind::RepairMesh
            || r.kind == Kind::RailRevolve
            || r.kind == Kind::AlignProfiles
            || (r.kind == Kind::SoftEditCrv && r.first.is_none())
            || (r.kind == Kind::SoftMove && r.first.is_none())
            || (r.kind == Kind::HBar && r.first.is_none())
            || (r.kind == Kind::EndBulge && r.first.is_none())
            || r.part.wants_curve()
            || (r.kind == Kind::MatchCrvDir && r.first.is_none());
        if single {
            let id = hd::Id(self.scene.doc.objects[k as usize].id);
            return self.curve_tool_objects(vec![id]);
        }
        if !self.scene.selected.contains(&k) {
            self.scene.selected.push(k);
        }
        self.sync();
        quiet()
    }

    fn curve_tool_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        match r.kind {
            Kind::SrfPtGrid | Kind::SrfControlPtGrid => self.srf_pt_grid_point(q),
            k if mesh_prims::is_mesh_prim(k) => self.mesh_prim_point(q),
            Kind::PointsFromUV => {
                let id = r.first.expect("polysurface chosen");
                self.points_uv_place(id, q)
            }
            Kind::DraftAnglePoint => {
                let id = r.first.expect("surface chosen");
                self.draft_pt_solve(id, q)
            }
            Kind::InterpCrvOnSrf => self.interp_srf_point(q),
            Kind::ShortPath => self.short_path_point(q),
            Kind::MeshTorus => self.mesh_torus_point(q),
            Kind::TextObject => self.text_object_point(q),
            Kind::PolylineOnMesh => self.polyline_on_mesh_point(q),
            Kind::MeshTrim => self.mesh_trim_point(q),
            Kind::CSec => self.csec_point(q),
            Kind::SoftEditCrv => self.soft_edit_point(q),
            Kind::SoftMove => self.soft_move_point(q),
            Kind::HBar => self.hbar_point(q),
            Kind::EndBulge => self.end_bulge_point(q),
            Kind::Face3D => self.face3d_point(q),
            Kind::PointCloud => self.point_cloud_point(q),
            Kind::Points => {
                r.points.push(q);
                let attr = self.history.named("Point", [None]);
                let r = self.crv_tool.as_mut().expect("running");
                r.point_attrs.extend(attr);
                self.points_recommit()
            }
            Kind::SelBox | Kind::SelVolumeSphere => self.select_volume_point(q),
            Kind::PointGrid => self.point_grid_point(q),
            Kind::ZoomTarget => self.zoom_target_point(q),
            Kind::AddGuide => self.add_guide_point(q),
            k if k.is_region() => self.select_region_point(q),
            Kind::DrapePt => self.drape_pt_point(q),
            Kind::Drape => self.drape_point(q),
            Kind::Lines | Kind::RevCloud => {
                r.points.push(q);
                self.ask_curve_tool();
                quiet()
            }
            Kind::EvaluatePt => {
                r.reported += 1;
                let [o, x, y, z] = self.scene.camera().cplane;
                let d = sub(q, o);
                let dot = |a: P3| a[0] * d[0] + a[1] * d[1] + a[2] * d[2];
                let local = [dot(x), dot(y), dot(z)];
                let mut msg = format!(
                    "Point in world coordinates = {}    CPlane coordinates = {}",
                    xyz(q),
                    xyz(local)
                );
                if !r.evaluate.label {
                    return self.curve_tool_say(msg, false);
                }
                // OURS: use report precision/model units, not annotation style units.
                // NEW: a leader from the point, its text the coordinates (OURS: the
                // leader's elbow 2 units along the CPlane's x and y).
                let text = xyz(if r.evaluate.cplane { local } else { q });
                let end = [0, 1, 2].map(|k| q[k] + 2.0 * (x[k] + y[k]));
                let plane = narwhal_host_document::annotation::AnnotationPlane {
                    origin: q,
                    x_axis: x,
                    y_axis: y,
                };
                let made = match self.history.authority.as_mut() {
                    Some(a) => a.step("EvaluatePt", |tx| {
                        if r.evaluate.leader {
                            tx.add_leader(&[q, end], &text, &plane)
                        } else {
                            tx.add_text_dot(q, &text)
                        }
                    }),
                    None => Err("no document".into()),
                }
                .and_then(|id| self.history.refresh_all(&mut self.scene.doc).map(|_| id));
                self.scene.rebuild();
                match made {
                    Ok(id) => {
                        let kind = if r.evaluate.leader {
                            "leader"
                        } else {
                            "text dot"
                        };
                        self.hud.cmd.message(msg);
                        if let Some(k) = self.scene.doc.objects.iter().position(|o| o.id == id.0) {
                            self.scene.selected = vec![k as u32];
                            // Already rebuilt above. A second rebuild clears selection.
                            self.curve_tool_say(format!("1 {kind} added to selection."), false);
                            Changed {
                                geometry: false,
                                ..edited()
                            }
                        } else {
                            self.curve_tool_say(format!("1 {kind} created."), true)
                        }
                    }
                    Err(e) => {
                        msg += &format!("\nEvaluatePt: the label was not added: {e}");
                        self.curve_tool_say(msg, false)
                    }
                }
            }
            Kind::InsertKnot => {
                let id = r.first.expect("curve chosen");
                self.insert_knots(id, KnotAt::Near(q))
            }
            Kind::RemoveKnot => {
                let id = r.first.expect("curve chosen");
                if r.remove_line.surface {
                    return self.remove_line_near(id, |c| {
                        nurbs(c).map_or(f64::INFINITY, |n| {
                            narwhal_pure_core::nearest::search(&n, q, is_closed(c)).distance
                        })
                    });
                }
                self.remove_knot_near(id, |p| dist(p, q))
            }
            Kind::RemoveControlPoint => {
                let id = r.first.expect("curve chosen");
                self.remove_point_near(id, |p| dist(p, q))
            }
            Kind::InsertControlPoint => {
                let id = r.first.expect("curve chosen");
                if r.moved.change {
                    return self.insert_moved_at(id, q);
                }
                self.insert_control_point_near(id, q)
            }
            Kind::InsertKink => {
                let id = r.first.expect("curve chosen");
                self.insert_kink_at(id, q)
            }
            Kind::InsertEditPoint => {
                let id = r.first.expect("curve chosen");
                self.edit_point_at(id, q)
            }
            Kind::ExtractSubCrv | Kind::DeleteSubCrv | Kind::InsertLineIntoCrv => {
                let id = r.first.expect("curve chosen");
                match self.whole_curve(id) {
                    Ok((_, c)) => {
                        let n = nurbs(&c).expect("checked");
                        let t = narwhal_pure_core::nearest::search(&n, q, is_closed(&c)).t;
                        self.extract_at(id, t)
                    }
                    Err(e) => self.curve_tool_end(e, false),
                }
            }
            Kind::Radius | Kind::Diameter if r.part.asking() => self.radius_part_point(q),
            Kind::Radius | Kind::Diameter | Kind::CurvatureCircle => self.radius_at(q),
            Kind::CrvSeam => self.crv_seam_at(q),
            Kind::SrfSeam => self.srf_seam_at(q),
            Kind::RailRevolve => {
                let session = r.rail_revolve;
                match self.rail_revolve_point(session, q) {
                    Ok(s) => self.rail_revolve_goes_on(s),
                    Err(done) => done,
                }
            }
            Kind::CurveBoolean => self.curve_boolean_point(q),
            k if k.is_affine() => self.xf_point(q),
            Kind::DupMeshHoleBoundary => self.mesh_boundary_at(q),
            Kind::Symmetry => {
                let (id, points) = (r.first.expect("chosen"), r.points.clone());
                let session = r.symmetry;
                if let Some(done) = self.symmetry_point(id, session, &points, q) {
                    return done;
                }
                self.crv_tool.as_mut().expect("running").points.push(q);
                self.ask_curve_tool();
                quiet()
            }
            Kind::ExtendSrf => {
                let id = r.first.expect("chosen");
                self.extend_srf_point(id, q)
            }
            Kind::Connect => self.connect_point(q),
            Kind::GCon => self.gcon_point(q),
            // NEW Direction pick: two points, the direction constrained to the CPlane.
            Kind::Distribute if r.points.is_empty() => {
                r.dir_pick = true;
                r.points.push(q);
                self.ask_curve_tool();
                quiet()
            }
            Kind::Distribute => {
                let [_, _, _, z] = self.scene.camera().cplane;
                let d = sub(q, r.points[0]);
                let dz = d[0] * z[0] + d[1] * z[1] + d[2] * z[2];
                let d = [d[0] - dz * z[0], d[1] - dz * z[1], d[2] - dz * z[2]];
                r.points.clear();
                r.dir_pick = false;
                if dist(d, [0.0; 3]) <= 1e-12 {
                    return self.curve_tool_say(
                        "Distribute: the direction has no length in the CPlane".into(),
                        false,
                    );
                }
                let ids = std::mem::take(&mut r.set);
                let (center, spacing) = (r.center, r.spacing);
                self.distribute(&ids, "Direction", Some(d), center, spacing)
            }
            Kind::Align => self.align_run(Some(q)),
            Kind::SetPt => self.set_pt_run(q),
            Kind::Bend => self.bend_point(q),
            Kind::Maelstrom => self.maelstrom_point(q),
            Kind::Ribbon | Kind::RibbonOffset => self.ribbon_run(q),
            Kind::SelControlPointRegion => self.cp_region_point(q),
            Kind::Taper => self.taper_point(q),
            Kind::OffsetMultiple => self.offsets_side(q),
            Kind::Stretch => self.stretch_point(q),
            Kind::ExtractMeshFacesByDraftAngle | Kind::SelMeshFacesByDraftAngle => {
                self.draft_point(q)
            }
            _ => quiet(),
        }
    }

    /// The object step answered (a click, Enter on the selection, or typed names).
    fn curve_tool_objects(&mut self, ids: Vec<hd::Id>) -> Changed {
        let not_curve = ids
            .first()
            .is_some_and(|id| !matches!(self.geometry_of(*id), Some(Geometry::Curve(_))));
        let r = self.crv_tool.as_mut().expect("running");
        match r.kind {
            Kind::CloseCrv => {
                let r = self.crv_tool.take().expect("running");
                self.close_curves(&r, &ids)
            }
            Kind::JoinCopy => {
                let disjoint = r.join_disjoint;
                self.crv_tool = None;
                self.join_copy(&ids, disjoint)
            }
            Kind::FillMeshHoles => {
                let keep = r.keep_original;
                self.fill_mesh_holes(&ids, keep)
            }
            Kind::MergeCrv => {
                let r = self.crv_tool.take().expect("running");
                self.merge_curves(&ids, &r)
            }
            Kind::PolygonCount => self.polygon_count(&ids),
            // No pick step: a click answers nothing (MEASURED: "Specify the hatch scale value").
            Kind::HatchScale => quiet(),
            Kind::AddNgonsToMesh => self.mesh_ngons(&ids, true),
            Kind::DeleteMeshNgons => self.mesh_ngons(&ids, false),
            Kind::ScaleTextHeight => self.scale_text_height_objects(ids),
            Kind::ExtractMeshEdges => self.extract_mesh_edges(&ids),
            Kind::SelNakedMeshEdgePt => self.sel_naked_mesh_points(&ids),
            Kind::SelMeshEdges => self.sel_mesh_edges(&ids),
            Kind::ExtractNonManifoldMeshEdges => self.extract_non_manifold_edges(&ids),
            Kind::BoxEdit => self.box_edit_begin(ids),
            Kind::AlignVertices => self.align_vertices(&ids),
            Kind::MatchMeshEdge => self.match_mesh_edge(&ids),
            Kind::OffsetMesh => self.offset_mesh_begin(&ids),
            Kind::RepairMesh => self.repair_mesh_begin(&ids),
            k if k.is_face_filter() => self.mesh_filter_objects(ids),
            k if k.is_mesh_reduce() => self.mesh_reduce(&ids),
            Kind::ShowEnds => self.show_ends_objects(&ids),
            Kind::MeshPolyline => self.mesh_polylines(&ids),
            Kind::MeshFromPoints => {
                let s = r.mesh_from_points;
                self.mesh_from_points(&ids, s)
            }
            Kind::PointCloud => {
                let s = r.point_cloud.clone();
                self.point_cloud_make(&ids, s)
            }
            Kind::PlanarMesh => self.planar_mesh(&ids),
            Kind::DivideAlongCreases => self.divide_creases(&ids),
            Kind::ReducePointCloud => self.reduce_cloud_begin(ids),
            Kind::MeshOutline => self.mesh_outline(&ids),
            Kind::MeshFromLines => {
                let s = r.mesh_from_lines;
                self.mesh_from_lines(&ids, s)
            }
            Kind::Mesh | Kind::ReduceMesh => self.mesh_convert_begin(ids),
            Kind::MeshToNURB => self.mesh_to_nurb(&ids),
            Kind::ExtractRenderMesh => self.extract_render_meshes(&ids),
            Kind::ShrinkWrap => {
                let s = r.wrap;
                self.shrink_wrap(&ids, s)
            }
            Kind::QuadRemesh => {
                let s = r.wrap;
                self.quad_remesh(&ids, s)
            }
            Kind::CreateRegions => {
                let s = r.regions;
                self.create_regions(&ids, s)
            }
            Kind::RemoveMultiKnot => self.remove_multi_knots(&ids),
            Kind::SplitKink => {
                let angle = r.split_kink.angle;
                self.split_kinks(&ids, angle)
            }
            Kind::EqualizeKnots => self.equalize_knots(&ids),
            Kind::ChamferCorners => self.chamfer_corners_objects(ids),
            Kind::ExtractLineTypeSegments => {
                let options = r.ltseg;
                self.extract_linetype_segments(&ids, options)
            }
            Kind::CenterMark => {
                let options = r.cmark;
                self.center_marks(&ids, options)
            }
            Kind::SelChain => {
                let options = r.chain;
                self.sel_chain(&ids, options)
            }
            Kind::Symmetry => self.symmetry_object(&ids),
            Kind::ExtendSrf => self.extend_srf_object(&ids),
            Kind::PointsFromUV => self.points_uv_objects(&ids),
            Kind::DraftAnglePoint => self.draft_pt_objects(&ids),
            Kind::InterpCrvOnSrf => self.interp_srf_objects(&ids),
            Kind::ShortPath => self.short_path_objects(&ids),
            Kind::ExtendCrvOnSrf => self.ecos_objects(&ids),
            Kind::PolylineOnMesh => self.polyline_on_mesh_object(&ids),
            Kind::MeshSplit => self.mesh_split_objects(&ids),
            Kind::IntersectTwoSets => self.two_sets_objects(&ids),
            Kind::CSec => self.csec_objects(&ids),
            Kind::MeshTrim => self.mesh_trim_objects(&ids),
            Kind::MergeSrf => {
                let session = r.merge_srf;
                self.merge_surfaces(&ids, session)
            }
            Kind::RailRevolve => {
                let session = r.rail_revolve;
                let session = self.rail_revolve_objects(session, &ids);
                self.rail_revolve_goes_on(session)
            }
            Kind::Connect => self.connect_object(&ids),
            Kind::GCon => self.gcon_object(&ids),
            Kind::Smash => self.smash_run(&ids),
            Kind::MatchCrvDir if r.first.is_none() => {
                r.first = Some(ids[0]);
                self.scene.selected.clear();
                self.ask_curve_tool();
                quiet()
            }
            Kind::MatchCrvDir => {
                let reference = r.first.expect("chosen");
                self.crv_tool = None;
                self.match_curve_direction(reference, &ids)
            }
            // A surface runs the surface curvature tool (MEASURED curvature help: "Select
            // a surface... two half-circles display... Maximum and Minimum principal
            // curvature, Gaussian curvature, Mean curvature"), MarkCurvature carried.
            Kind::Radius | Kind::Diameter if r.part.asking() => self.radius_part_curve(&ids),
            Kind::CurvatureCircle if not_curve => {
                let mark = r.mark;
                self.crv_tool = None;
                let id = ids[0];
                self.scene.selected = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .position(|o| o.id == id.0)
                    .map(|k| vec![k as u32])
                    .unwrap_or_default();
                self.sync();
                let mut c = self.run_name("Curvature");
                if mark {
                    let o = self.prompt_option_clicked("MarkCurvature=Yes");
                    c.redraw |= o.redraw;
                    c.geometry |= o.geometry;
                    c.upload |= o.upload;
                }
                c
            }
            Kind::Radius | Kind::Diameter | Kind::CurvatureCircle => {
                r.limit = Some(ids[0]);
                self.ask_curve_tool();
                quiet()
            }
            Kind::Distribute => {
                r.first = Some(ids[0]);
                r.set = ids;
                self.ask_curve_tool();
                quiet()
            }
            Kind::ExtractSubCrv | Kind::DeleteSubCrv | Kind::InsertLineIntoCrv => {
                self.extract_from(ids[0])
            }
            Kind::Fair => self.fair_begin(ids),
            Kind::ModifyRadius => self.modify_radius_begin(ids),
            Kind::AlignProfiles => self.align_profiles_objects(ids),
            Kind::SoftEditCrv => self.soft_edit_begin(ids),
            Kind::SoftMove => self.soft_move_begin(ids),
            Kind::HBar => self.hbar_begin(ids),
            Kind::EndBulge => self.end_bulge_begin(ids),
            Kind::OffsetMultiple => self.offsets_begin(ids),
            Kind::Ribbon | Kind::RibbonOffset => self.ribbon_begin(&ids),
            Kind::SelControlPointRegion => self.cp_region_begin(&ids),
            Kind::DevLoft => self.dev_loft_objects(&ids),
            Kind::CrvSeam => self.crv_seam_begin(&ids),
            Kind::SrfSeam => self.srf_seam_begin(ids[0]),
            Kind::CurveBoolean => self.curve_boolean_objects(&ids),
            k if k.planar().is_some() => {
                self.planar_bool_objects(k.planar().expect("planar"), &ids)
            }
            Kind::PlanarUnion => {
                let s = r.planar_boolean;
                self.planar_union(&ids, s)
            }
            Kind::Align
            | Kind::SetPt
            | Kind::Bend
            | Kind::Maelstrom
            | Kind::Taper
            | Kind::Stretch => {
                r.first = Some(ids[0]);
                r.set = ids;
                self.ask_curve_tool();
                quiet()
            }
            Kind::RemoveControlPoint => self.remove_point_begin(ids[0]),
            Kind::RemoveKnot => {
                let surface = self.removes_lines(ids[0]);
                let r = self.crv_tool.as_mut().expect("running");
                (r.first, r.remove_line.surface) = (Some(ids[0]), surface);
                self.scene.selected.clear();
                self.ask_curve_tool();
                quiet()
            }
            Kind::InsertKnot
            | Kind::InsertControlPoint
            | Kind::InsertKink
            | Kind::InsertEditPoint => {
                r.first = Some(ids[0]);
                self.scene.selected.clear();
                if r.midpoints {
                    return self.mark_knot_midpoints(ids[0]);
                }
                self.ask_curve_tool();
                quiet()
            }
            _ => quiet(),
        }
    }

    /// A typed answer: a point, an option, an object name or Enter.
    pub(super) fn curve_tool_input(&mut self, line: &str) -> Changed {
        let text = line.trim().to_string();
        let Some(r) = self.crv_tool.as_mut() else {
            return Changed::default();
        };
        let kind = r.kind;
        if kind == Kind::Dir {
            return self.dir_input(&text);
        }
        if matches!(kind, Kind::SetSurfaceTangent | Kind::Heightfield) {
            return self.surface_pick_input(&text);
        }
        if kind.is_affine() {
            return self.xf_input(&text);
        }
        if kind == Kind::TiltView {
            return self.tilt_view_input(&text);
        }
        if kind == Kind::OneView {
            return self.one_view_input(&text);
        }
        if kind == Kind::RemoveGuide {
            return self.remove_guide_input(&text);
        }
        if kind == Kind::LayerBook {
            return self.layer_book_input(&text);
        }
        if kind.is_mesh_pick() {
            return self.mesh_pick_input(&text);
        }
        if kind == Kind::Weight {
            return self.weight_input(&text);
        }
        if mesh_prims::is_mesh_prim(kind) {
            return self.mesh_prim_input(&text);
        }
        if kind == Kind::TextObject {
            // Before the options: the text may be any words.
            if let Some(c) = self.text_object_input(&text) {
                return c;
            }
        }
        let r = self.crv_tool.as_mut().expect("running");
        if matches!(kind, Kind::Radius | Kind::Diameter) && r.units_ask {
            r.units_ask = false;
            if text.is_empty() {
                // Enter keeps the current unit.
                self.ask_curve_tool();
                return quiet();
            }
            return self.curve_tool_option("Units", Some(text));
        }
        if kind == Kind::BoxEdit {
            if let Some(done) = self.box_edit_answer(&text) {
                return done;
            }
        }
        let r = self.crv_tool.as_mut().expect("running");
        if kind == Kind::Distribute && r.asking_spacing {
            return match text.parse::<f64>() {
                Ok(v) if v.is_finite() && v >= 0.0 => {
                    r.spacing = Some(v);
                    r.asking_spacing = false;
                    self.ask_curve_tool();
                    quiet()
                }
                _ => {
                    self.curve_tool_say("Spacing distance: type a number (0 or more)".into(), false)
                }
            };
        }
        let name = kind.name();
        let options = kind.options(r);
        if let Some((opt, value)) = match_option(&text, &options) {
            return self.curve_tool_option(&opt, value);
        }
        if kind == Kind::ShowEnds && self.show_ends_goes_back(&text) {
            return self.show_ends_input(&text);
        }
        if kind == Kind::MoveUVN {
            return self.move_uvn_input(&text);
        }
        let r = self.crv_tool.as_ref().expect("running");
        if kind == Kind::Fair && r.first.is_some() {
            return self.fair_input(&text);
        }
        if kind == Kind::ModifyRadius && r.first.is_some() {
            return self.modify_radius_input(&text);
        }
        if matches!(kind, Kind::Mesh | Kind::ReduceMesh) && r.first.is_some() {
            return self.mesh_convert_input(&text);
        }
        if kind == Kind::OffsetMultiple && r.offsets.wants_distance() {
            return self.offsets_distance(&text);
        }
        if kind.is_mesh_reduce() && r.first.is_some() {
            return self.mesh_reduce_input(&text);
        }
        if kind == Kind::OffsetMesh && r.first.is_some() {
            return self.offset_mesh_input(&text);
        }
        if kind == Kind::RepairMesh && r.first.is_some() {
            return self.repair_mesh_input(&text);
        }
        if kind == Kind::BoxEdit && r.first.is_some() {
            return self.box_edit_input(&text);
        }
        if kind == Kind::AlignVertices && r.first.is_some() {
            return self.align_vertices_input(&text);
        }
        if kind == Kind::MatchMeshEdge && r.first.is_some() {
            return self.match_mesh_edge_input(&text);
        }
        if let (Kind::Ribbon | Kind::RibbonOffset, Some(_), Ok(width)) =
            (kind, r.first, text.parse::<f64>())
        {
            return self.ribbon_width(width);
        }
        if kind == Kind::DevLoft && r.dev_loft.ready() {
            return self.dev_loft_input(&text);
        }
        if kind == Kind::PointsFromUV && !r.points_uv.wants_face() {
            return self.points_uv_input(&text);
        }
        if kind.is_grid() && !srf_pt_grid::wants_points(r) {
            return self.srf_pt_grid_count(&text);
        }
        if kind == Kind::MeshTorus {
            return self.mesh_torus_input(&text);
        }
        if kind == Kind::DivideAlongCreases && r.first.is_some() {
            return self.divide_creases_input(&text);
        }
        if kind == Kind::PointGrid {
            return self.point_grid_input(&text);
        }
        if kind == Kind::ReducePointCloud && r.first.is_some() {
            return self.reduce_cloud_input(&text);
        }
        if kind == Kind::ZoomTarget {
            return self.zoom_target_input(&text);
        }
        if kind == Kind::AddGuide {
            return self.add_guide_input(&text);
        }
        if matches!(kind, Kind::SelBox | Kind::SelVolumeSphere) {
            return self.select_volume_input(&text);
        }
        if kind == Kind::ChamferCorners && !r.set.is_empty() && !text.contains('=') {
            return self.chamfer_corners_input(&text);
        }
        if kind == Kind::ScaleTextHeight && !r.set.is_empty() {
            return self.scale_text_height_input(&text);
        }
        if kind == Kind::HatchScale {
            return self.hatch_scale_input(&text);
        }
        if kind.is_region() {
            return self.select_region_input(&text);
        }
        if kind == Kind::DrapePt {
            return self.drape_pt_input(&text);
        }
        if kind == Kind::Drape {
            return self.drape_input(&text);
        }
        if let (Kind::ExtendSrf, Some(id), Some(_)) = (kind, r.first, r.extend_srf.edge) {
            let session = r.extend_srf;
            return self.extend_srf_length(id, session, &text);
        }
        if kind.wants_points(r) {
            let mut point = text.as_str();
            if kind == Kind::EvaluatePt {
                let key = text.split('=').next().unwrap_or_default();
                if !r.evaluate.label
                    && ["Style", "CoordinateSystem"]
                        .iter()
                        .any(|k| key.eq_ignore_ascii_case(k))
                {
                    return self.curve_tool_say(format!("Unknown command: {key}"), false);
                }
                point = point.strip_prefix(['w', 'W']).unwrap_or(point);
            }
            // MEASURED commands/insertknot.htm: "You can also type a parameter value".
            if let (Kind::InsertKnot, Some(id), Ok(t)) = (kind, r.first, text.parse::<f64>()) {
                return self.insert_knots(id, KnotAt::Param(t));
            }
            if let Some(q) = typed_point(point) {
                return self.curve_tool_point(q);
            }
            if let (Kind::Bend, 2, Ok(degrees)) = (kind, r.points.len(), text.parse::<f64>()) {
                return self.bend_angle(degrees);
            }
            if let (Kind::Maelstrom, 1, Ok(number)) = (kind, r.points.len(), text.parse::<f64>()) {
                return self.maelstrom_number(number);
            }
            if let (Kind::Taper, 2, Ok(distance)) = (kind, r.points.len(), text.parse::<f64>()) {
                return self.taper_distance(distance);
            }
            if let (Kind::Stretch, 2, Ok(factor)) = (kind, r.points.len(), text.parse::<f64>()) {
                return self.stretch_factor(factor);
            }
            if let (Kind::ExtractSubCrv | Kind::InsertLineIntoCrv, Some(id), Ok(t)) =
                (kind, r.first, text.parse())
            {
                return self.extract_at(id, t);
            }
            if let (Kind::DeleteSubCrv, Some(id), Some(from), Ok(length)) =
                (kind, r.first, r.from, text.parse::<f64>())
            {
                return self.delete_length(id, from, length);
            }
            if !text.is_empty() {
                return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
            }
            // Enter.
            let r = self.crv_tool.as_ref().expect("running");
            return match kind {
                Kind::Points => self.points_finish(),
                Kind::Lines => {
                    let pts = r.points.clone();
                    self.add_lines(pts)
                }
                Kind::RevCloud => self.rev_cloud_finish(false),
                Kind::InterpCrvOnSrf => self.interp_srf_finish(false),
                Kind::Face3D => self.face3d_finish(),
                Kind::PointCloud => self.point_cloud_remove_finish(),
                Kind::PolylineOnMesh => self.polyline_on_mesh_finish(),
                Kind::CSec => self.csec_finish(),
                Kind::EndBulge => self.end_bulge_finish(),
                Kind::HBar => self.hbar_finish(),
                // "Press Enter when done": after a report Enter finishes.
                Kind::EvaluatePt | Kind::Radius | Kind::Diameter | Kind::CurvatureCircle
                    if r.reported > 0 =>
                {
                    self.curve_tool_end(String::new(), false)
                }
                Kind::InsertEditPoint => self.edit_points_commit(),
                k if k.picks_on_curve() => self.curve_tool_end(String::new(), false),
                Kind::CrvSeam => self.crv_seam_commit(),
                Kind::CurveBoolean => self.curve_boolean_commit(),
                Kind::Align => self.align_run(None),
                Kind::RailRevolve if r.rail_revolve.axis_start().is_some() => {
                    let o = r.rail_revolve.axis_start().expect("checked");
                    let z = self.scene.camera().cplane[3];
                    self.curve_tool_point([o[0] + z[0], o[1] + z[1], o[2] + z[2]])
                }
                Kind::ExtractMeshFacesByDraftAngle | Kind::SelMeshFacesByDraftAngle => {
                    self.extract_filtered_faces()
                }
                Kind::SrfPtGrid | Kind::SrfControlPtGrid => {
                    let missing =
                        format!("{}: the grid is not complete (Esc cancels)", kind.name());
                    self.curve_tool_say(missing, false)
                }
                _ => self.curve_tool_cancel(),
            };
        }
        if kind == Kind::Align && r.first.is_some() {
            // The Alignment step: an option (handled above), else Enter cancels.
            if text.is_empty() {
                return self.curve_tool_cancel();
            }
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        }
        // An object step.
        if !text.is_empty() {
            let mut ids = Vec::new();
            for word in text.split_whitespace() {
                match self.object_named(word) {
                    Some((_, id)) => ids.push(id),
                    None => return self.curve_tool_say(format!("No object named '{word}'"), false),
                }
            }
            return self.curve_tool_objects(ids);
        }
        let ids = self.selected_ids();
        if ids.is_empty() {
            // cancel_on_empty_set (CloseCrv, MatchCrvDir); an empty set ends the others.
            let _ = name;
            return self.curve_tool_cancel();
        }
        self.curve_tool_objects(ids)
    }

    fn curve_tool_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let name = r.kind.name();
        match (r.kind, opt) {
            (Kind::SrfPtGrid | Kind::SrfControlPtGrid, _) => self.srf_pt_grid_option(opt, value),
            (k, _) if mesh_prims::is_mesh_prim(k) => self.mesh_prim_option(opt, value),
            (Kind::InterpCrvOnSrf, _) => {
                let opt = opt.to_string();
                self.interp_srf_option(&opt)
            }
            (Kind::ExtendCrvOnSrf, _) => {
                let opt = opt.to_string();
                self.ecos_option(&opt, value)
            }
            (Kind::PointsFromUV, _) => {
                if let Err(e) = r.points_uv.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::DraftAnglePoint, _) => {
                if let Err(e) = r.draft_pt.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::ShowEnds, _) => self.show_ends_option(opt, value),
            (Kind::ShrinkWrap | Kind::QuadRemesh, _) => {
                let remesh = r.kind == Kind::QuadRemesh;
                if let Err(e) = r.wrap.set(remesh, opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::CreateRegions, _) => {
                if let Err(e) = r.regions.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Mesh | Kind::ReduceMesh | Kind::MeshToNURB, _) => {
                self.mesh_convert_option(opt, value)
            }
            (Kind::MeshFromPoints, _) => {
                if let Err(e) = r.mesh_from_points.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::PointCloud, _) => {
                if let Err(e) = r.point_cloud.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::MeshFromLines, _) => {
                if let Err(e) = r.mesh_from_lines.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::RevCloud, "Close") => self.rev_cloud_finish(true),
            (Kind::RevCloud, "Undo") if !r.points.is_empty() => {
                r.points.pop();
                let left = r.points.len();
                self.curve_tool_say(
                    format!("{name}: removed the last point ({left} left)"),
                    false,
                )
            }
            (Kind::RevCloud, _) => {
                if let Err(e) = r.rev_cloud.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::PolylineOnMesh, _) => self.polyline_on_mesh_option(opt, value),
            (Kind::MeshTrim, _) => self.mesh_trim_option(opt, value),
            (Kind::Face3D, _) => {
                if let Err(e) = r.face3d.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::ExtractMeshEdges, _) => self.mesh_edges_option(opt, value),
            (Kind::SelMeshEdges, _) => self.sel_mesh_edges_option(opt, value),
            (Kind::OffsetMesh, _) => self.offset_mesh_option(opt, value),
            (Kind::BoxEdit, _) => self.box_edit_option(opt, value),
            (Kind::AlignVertices, _) => self.align_vertices_option(opt, value),
            (Kind::MatchMeshEdge, _) => self.match_mesh_edge_option(opt, value),
            (Kind::TextObject, _) => self.text_object_option(opt, value),
            (Kind::RepairMesh, _) => self.repair_mesh_input(opt),
            (k, _) if k.is_face_filter() => self.mesh_filter_option(opt, value),
            (k, _) if k.is_mesh_reduce() => self.mesh_reduce_option(opt, value),
            (Kind::MeshTorus, _) => self.mesh_torus_option(opt, value),
            (Kind::HatchScale, _) => self.hatch_scale_option(value),
            (Kind::DivideAlongCreases, _) => self.divide_creases_option(opt, value),
            (Kind::ReducePointCloud, _) => self.reduce_cloud_option(opt, value),
            (Kind::Points, "Undo") => {
                if r.points.pop().is_none() {
                    return self
                        .curve_tool_say(format!("{name}: there is no point to undo"), false);
                }
                r.point_attrs.pop();
                let left = r.points.len();
                self.hud
                    .cmd
                    .message(format!("{name}: removed the last point ({left} left)"));
                self.points_recommit()
            }
            (Kind::SelBox | Kind::SelVolumeSphere, _) => self.select_volume_option(opt, value),
            (Kind::PointGrid, _) => {
                let opt = opt.to_string();
                self.point_grid_option(&opt, value)
            }
            (k, _) if k.is_region() => self.select_region_option(opt, value),
            (Kind::DrapePt, _) => self.drape_pt_option(opt, value),
            (Kind::Drape, _) => self.drape_option(opt, value),
            (Kind::Lines, "Undo") => {
                if r.points.pop().is_none() {
                    return self
                        .curve_tool_say(format!("{name}: there is no point to undo"), false);
                }
                let left = r.points.len();
                self.curve_tool_say(
                    format!("{name}: removed the last point ({left} left)"),
                    false,
                )
            }
            (Kind::Lines, "Close") => {
                let mut pts = r.points.clone();
                if dist(*pts.last().expect("three"), pts[0]) > 1e-9 {
                    pts.push(pts[0]);
                }
                self.add_lines(pts)
            }
            (Kind::CloseCrv, "CloseWideGapsWithLine") => {
                match yes(value, r.close_wide) {
                    Some(b) => r.close_wide = b,
                    None => {
                        return self.curve_tool_say(
                            "CloseWideGapsWithLine must be Yes or No".into(),
                            false,
                        )
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::SplitKink, _) => {
                if let Err(e) = r.split_kink.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::ChamferCorners, _) => {
                if let Err(e) = r.chamfer.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::JoinCopy, "JoinDisjointMeshes") => {
                match yes(value, r.join_disjoint) {
                    Some(b) => r.join_disjoint = b,
                    None => {
                        return self
                            .curve_tool_say("JoinDisjointMeshes must be Yes or No".into(), false)
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::FillMeshHoles, "KeepOriginal") => {
                match yes(value, r.keep_original) {
                    Some(b) => r.keep_original = b,
                    None => {
                        return self.curve_tool_say("KeepOriginal must be Yes or No".into(), false)
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::MergeCrv, "Tolerance") => {
                match value.as_deref().map(str::parse::<f64>) {
                    Some(Ok(v)) if v.is_finite() && v >= 0.0 => r.tolerance = v,
                    _ => {
                        return self
                            .curve_tool_say("Tolerance: type a number (0 or more)".into(), false)
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::MergeCrv, "Roundness") => {
                match value.as_deref().map(str::parse::<f64>) {
                    Some(Ok(v)) if (0.0..=1.0).contains(&v) => r.roundness = v,
                    _ => {
                        return self
                            .curve_tool_say("Roundness: type a number from 0 to 1".into(), false)
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::ExtractSubCrv, "Copy") => {
                match yes(value, r.extract_copy) {
                    Some(b) => r.extract_copy = b,
                    None => return self.curve_tool_say("Copy must be Yes or No".into(), false),
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::ExtractSubCrv, "Join" | "OutputLayer") => {
                let kept = if opt == "Join" { "no" } else { "input" };
                if value.as_deref().map(str::to_ascii_lowercase).as_deref() != Some(kept) {
                    return self.curve_tool_say(
                        format!(
                            "ExtractSubCrv: {opt}={} is not implemented yet",
                            value.as_deref().unwrap_or("?")
                        ),
                        false,
                    );
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::MergeCrv, "DeleteInput") => {
                match yes(value, r.delete_input) {
                    Some(b) => r.delete_input = b,
                    None => {
                        return self.curve_tool_say("DeleteInput must be Yes or No".into(), false)
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::ExtractLineTypeSegments, _) => {
                if let Err(e) = r.ltseg.set(opt, value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::CenterMark, _) => {
                if let Err(e) = r.cmark.set(opt, value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.center_mark_options = r.cmark;
                self.ask_curve_tool();
                quiet()
            }
            (Kind::SelChain, _) => {
                if let Err(e) = r.chain.set(opt, value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Symmetry, _) => {
                if let Err(e) = r.symmetry.set(value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Connect, _) => {
                if let Err(e) = r.connect.set(opt, value.as_deref()) {
                    return self.curve_tool_say(format!("Connect: {e}"), false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Smash, _) => {
                if value.as_deref().map(str::to_ascii_lowercase).as_deref() != Some("no") {
                    return self.smash_option(opt);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::ExtendSrf, _) => {
                if let Err(e) = r.extend_srf.set(opt, value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::MergeSrf, _) => {
                let document = r.document_tolerance;
                if let Err(e) = r.merge_srf.set(opt, value.as_deref(), document) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::RailRevolve, _) => {
                if let Err(e) = r.rail_revolve.set(value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (k, _) if k.planar().is_some() => {
                if let Err(e) = r.planar_bool.set(opt, value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.planar_delete_input = r.planar_bool.delete_input();
                self.ask_curve_tool();
                quiet()
            }
            (Kind::CurveBoolean, _) => {
                if let Err(e) = r.curve_boolean.set(opt, value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::PlanarUnion, _) => {
                if let Err(e) = r.planar_boolean.set(opt, value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::CloseCrv, "Tolerance") => {
                match value.as_deref().map(str::parse::<f64>) {
                    Some(Ok(v)) if v.is_finite() => r.tolerance = v,
                    _ => return self.curve_tool_say("Tolerance: type a number".into(), false),
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::InsertEditPoint, "Undo") => self.edit_point_back(),
            (Kind::InsertEditPoint, "SubCrv") => {
                r.edit_points.sub_curve();
                self.ask_curve_tool();
                quiet()
            }
            (Kind::InsertKnot, "Midpoints") => {
                match yes(value, r.midpoints) {
                    Some(b) => r.midpoints = b,
                    None => {
                        return self.curve_tool_say("Midpoints must be Yes or No".into(), false)
                    }
                }
                if r.midpoints {
                    let id = r.first.expect("curve chosen");
                    return self.mark_knot_midpoints(id);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::InsertKnot, "Symmetrical") => {
                match yes(value, r.symmetrical) {
                    Some(b) => r.symmetrical = b,
                    None => {
                        return self.curve_tool_say("Symmetrical must be Yes or No".into(), false)
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::InsertKnot, "Undo") => self.knot_back(),
            (Kind::InsertKnot, "Automatic") => {
                let id = r.first.expect("curve chosen");
                self.insert_knots(id, KnotAt::Automatic)
            }
            (Kind::Radius | Kind::Diameter, "SelectCurve") => {
                if r.select_curve {
                    let m = format!("{name}: SelectCurve is chosen before the first pick");
                    return self.curve_tool_say(m, false);
                }
                r.select_curve = true;
                // The whole of the curve that is chosen next, not a part chosen before.
                r.part = radius_part::Session::default();
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Radius | Kind::Diameter, "SubCrv") => {
                // The part takes the place of a curve chosen with SelectCurve.
                r.select_curve = false;
                r.limit = None;
                r.part.start();
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Radius | Kind::Diameter | Kind::CurvatureCircle, o) if o.starts_with("Mark") => {
                match yes(value, r.mark) {
                    Some(b) => r.mark = b,
                    None => return self.curve_tool_say(format!("{o} must be Yes or No"), false),
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Radius | Kind::Diameter, "Units") if value.is_none() => {
                r.units_ask = true;
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Radius | Kind::Diameter, "Units") => {
                // A clicked (bare) `Units` steps to the next length unit (OURS).
                let v = value.unwrap_or_else(|| {
                    let all = &super::measure::AREA_UNIT_CHOICES;
                    let at = all.iter().position(|c| c.0 == r.units).unwrap_or(0);
                    let next = (1..all.len())
                        .map(|k| all[(at + k) % all.len()].0)
                        .find(|c| *c != "Liter")
                        .unwrap_or("ModelUnits");
                    next.to_string()
                });
                let msg = match super::measure::AREA_UNIT_CHOICES
                    .iter()
                    .find(|c| c.0.eq_ignore_ascii_case(&v))
                {
                    Some(("Liter", ..)) => {
                        r.units = "ModelUnits";
                        Some(format!("{name}: Liter is a volume unit, not a length unit"))
                    }
                    Some((c, ..)) => {
                        r.units = c;
                        None
                    }
                    None => Some(format!("Unknown answer \"{v}\"")),
                };
                if let Some(m) = msg {
                    return self.curve_tool_say(m, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Align, _) => self.align_option(opt, value),
            (Kind::MoveUVN, _) => {
                if let Err(e) = r.uvn.set(value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::SetPt, _) => {
                if let Err(e) = r.set_pt.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.set_pt_options = r.set_pt.remembered();
                self.ask_curve_tool();
                quiet()
            }
            (Kind::DevLoft, _) => {
                let opt = opt.to_string();
                self.dev_loft_option(&opt, value)
            }
            (Kind::Ribbon, _) => {
                if let Err(e) = r.ribbon.set(opt, value) {
                    return self.curve_tool_say(format!("Ribbon: {e}"), false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::RibbonOffset, _) => {
                if let Err(e) = r.ribbon.set_offset(opt, value) {
                    return self.curve_tool_say(format!("RibbonOffset: {e}"), false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::AlignProfiles, _) => {
                self.curve_tool_say("AlignProfiles: SubCrv is not implemented yet".into(), false)
            }
            (Kind::EndBulge, _) => {
                if let Err(e) = r.end_bulge.set(opt, value) {
                    return self.curve_tool_say(format!("EndBulge: {e}"), false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::HBar, _) => self.hbar_back(),
            (Kind::SoftMove, _) => {
                if let Err(e) = r.soft_move.set(opt, value) {
                    return self.curve_tool_say(format!("SoftMove: {e}"), false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::SoftEditCrv, _) => {
                if let Err(e) = r.soft_edit.set(opt, value) {
                    return self.curve_tool_say(format!("SoftEditCrv: {e}"), false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::ModifyRadius, _) => {
                if let Err(e) = r.modify_radius.set(opt, value) {
                    return self.curve_tool_say(format!("ModifyRadius: {e}"), false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Fair, _) => {
                if let Err(e) = r.fair.set(value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Bend, "Angle") => match value.as_deref().map(str::parse::<f64>) {
                Some(Ok(v)) if v.is_finite() => self.bend_angle(v),
                _ => self.curve_tool_say("Angle: type Angle=<degrees>".into(), false),
            },
            (Kind::Bend, _) => {
                if let Err(e) = r.bend.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Maelstrom, _) => {
                if let Err(e) = r.maelstrom.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::OffsetMultiple, _) => {
                if let Err(e) = r.offsets.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Stretch, "Length") => match value.as_deref().map(str::parse::<f64>) {
                Some(Ok(v)) if v.is_finite() => self.stretch_length(v),
                _ => self.curve_tool_say("Length: type Length=<number>".into(), false),
            },
            (Kind::Stretch, _) => {
                match yes(value, r.stretch_copy) {
                    Some(on) => r.stretch_copy = on,
                    None => return self.curve_tool_say("Copy must be Yes or No".into(), false),
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Taper, _) => {
                if let Err(e) = r.taper.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::SrfSeam, _) if r.srf.is_some() => {
                let opt = opt.to_string();
                self.srf_seam_option(&opt)
            }
            (Kind::RemoveKnot, "Undo") => self.remove_knot_undo(),
            (Kind::RemoveKnot, "Toggle") => {
                r.remove_line.toggle();
                self.ask_curve_tool();
                quiet()
            }
            (Kind::RemoveKnot, _) => {
                if let Err(e) = r.remove_line.set(value.as_deref()) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::InsertControlPoint, _) => {
                if let Err(e) = r.moved.set(opt, value) {
                    return self.curve_tool_say(e, false);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Distribute, "Mode") => {
                match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    Some("gap") => r.center = false,
                    Some("center") => r.center = true,
                    _ => return self.curve_tool_say("Mode must be Gap or Center".into(), false),
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Distribute, "Spacing") => {
                match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    Some("automatic") => r.spacing = None,
                    // NEW: Spacing=Distance asks for the distance.
                    Some("distance") => r.asking_spacing = true,
                    _ => {
                        return self
                            .curve_tool_say("Spacing must be Automatic or Distance".into(), false)
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::Distribute, "Direction") if r.first.is_none() => {
                self.curve_tool_say("Distribute: select objects before Direction".into(), false)
            }
            (Kind::Distribute, "Direction") => {
                r.dir_pick = true;
                r.points.clear();
                self.ask_curve_tool();
                quiet()
            }
            (Kind::EvaluatePt, "Label") => {
                match yes(value, r.evaluate.label) {
                    Some(b) => r.evaluate.label = b,
                    None => return self.curve_tool_say("Label must be On or Off".into(), false),
                }
                self.evaluate_options = r.evaluate;
                self.ask_curve_tool();
                quiet()
            }
            (Kind::EvaluatePt, "Style") => {
                r.evaluate.leader = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    Some("dot") => false,
                    Some("leader") => true,
                    None => !r.evaluate.leader,
                    _ => return self.curve_tool_say("Style must be Dot or Leader".into(), false),
                };
                self.evaluate_options = r.evaluate;
                self.ask_curve_tool();
                quiet()
            }
            (Kind::EvaluatePt, "CoordinateSystem") => {
                match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    Some("world") => r.evaluate.cplane = false,
                    Some("cplane") => r.evaluate.cplane = true,
                    None => r.evaluate.cplane = !r.evaluate.cplane,
                    _ => {
                        return self.curve_tool_say(
                            "CoordinateSystem must be World or CPlane".into(),
                            false,
                        )
                    }
                }
                self.evaluate_options = r.evaluate;
                self.ask_curve_tool();
                quiet()
            }
            (Kind::CrvSeam, "Flip") => {
                let k = r.seam_last;
                let c = &mut r.seams[k];
                c.current = crate::authority::reversed(&c.current);
                let msg = format!("{}: direction reversed", c.name);
                self.curve_tool_say(msg, false)
            }
            (Kind::CrvSeam, "Natural") => {
                for c in &mut r.seams {
                    c.current = c.original.clone();
                }
                self.curve_tool_say("CrvSeam: every seam is back where it was".into(), false)
            }
            (Kind::CrvSeam, "Automatic") => self.crv_seam_automatic(),
            (Kind::Distribute, axis) if r.first.is_none() => {
                self.curve_tool_say(format!("Distribute: select objects before {axis}"), false)
            }
            (Kind::Distribute, axis) => {
                let ids = std::mem::take(&mut r.set);
                let (center, spacing) = (r.center, r.spacing);
                let axis = axis.to_string();
                self.distribute(&ids, &axis, None, center, spacing)
            }
            _ => self.curve_tool_say(
                format!("{name}: the {opt} option is not implemented yet"),
                false,
            ),
        }
    }

    /// Adds `geometry` named `base<n>` on `layers` (None: the current layer) as ONE record.
    pub(super) fn add_named(
        &mut self,
        base: &str,
        geometry: Vec<Geometry>,
        layers: Vec<Option<hd::Id>>,
    ) -> Result<Vec<String>, String> {
        let attrs = self.history.named(base, layers);
        self.history.set_new_attrs(attrs, Vec::new());
        let r = self
            .history
            .add_all(&mut self.scene.doc, geometry, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        r
    }

    /// Points: replaces the run's ONE Undo record by one holding every placed point.
    fn points_recommit(&mut self) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let (pts, attrs, was) = (r.points.clone(), r.point_attrs.clone(), r.points_committed);
        if was {
            if !self.history.undo(&mut self.scene.doc) {
                return self.curve_tool_end(
                    "Points: the run's Undo record could not be replaced".into(),
                    true,
                );
            }
            self.crv_tool.as_mut().expect("running").points_committed = false;
        }
        if !pts.is_empty() {
            self.history.set_new_attrs(attrs, Vec::new());
            let added = self.history.add_all(
                &mut self.scene.doc,
                pts.into_iter().map(Geometry::Point).collect(),
                crate::edit::DEFAULT_COLOR,
            );
            if let Err(e) = added {
                self.scene.rebuild();
                return self.curve_tool_end(format!("Points: {e}"), was);
            }
            self.crv_tool.as_mut().expect("running").points_committed = true;
        }
        self.scene.rebuild();
        self.ask_curve_tool();
        if was || !self.crv_tool.as_ref().is_some_and(|r| r.points.is_empty()) {
            edited()
        } else {
            quiet()
        }
    }

    /// Points, Enter or Esc: the placed points are already in the document.
    fn points_finish(&mut self) -> Changed {
        let n = self.crv_tool.as_ref().map_or(0, |r| r.points.len());
        if n == 0 {
            return self.curve_tool_end("Points: pick at least one location first".into(), false);
        }
        let s = if n != 1 { "s" } else { "" };
        self.curve_tool_end(format!("Created {n} point object{s}"), true)
    }

    fn add_lines(&mut self, pts: Vec<P3>) -> Changed {
        if pts.len() < 2 {
            return self.curve_tool_end("Lines: need at least 2 points".into(), false);
        }
        let lines: Vec<Geometry> = pts
            .windows(2)
            .map(|w| Geometry::Curve(crate::edit::line_curve(w[0], w[1])))
            .collect();
        let count = lines.len();
        let closed = if pts.len() >= 3 && dist(pts[pts.len() - 1], pts[0]) < 1e-9 {
            ", closed"
        } else {
            ""
        };
        if let Err(e) = self.add_named("Line", lines, vec![None; count]) {
            return self.curve_tool_end(format!("Lines: {e}"), false);
        }
        self.curve_tool_end(format!("Created {count} line object(s){closed}"), true)
    }

    pub(super) fn display_name(&self, id: hd::Id) -> Option<String> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id.0)
            .map(|o| o.id_string())
    }

    /// CloseCrv (Python CloseCrvCmd.execute).
    fn close_curves(&mut self, r: &Running, ids: &[hd::Id]) -> Changed {
        let tol = if r.tolerance > 0.0 { r.tolerance } else { 0.0 };
        let (mut moved, mut added, mut left_open) = (0, 0, 0);
        let (mut not_curves, mut already_closed) = (0, 0);
        let mut modified: Vec<(String, NurbsCurve)> = Vec::new();
        let mut segments: Vec<super::effects_curves::CloseSegment> = Vec::new();
        for &id in ids {
            let Some(g) = self.geometry_of(id) else {
                continue;
            };
            let Geometry::Curve(c) = g else {
                not_curves += 1;
                continue;
            };
            let Some(n) = nurbs(&c) else {
                not_curves += 1;
                continue;
            };
            if is_closed(&c) {
                already_closed += 1;
                continue;
            }
            let (t0, t1) = n.domain();
            let (start, end) = (n.point(t0), n.point(t1));
            let gap = dist(start, end);
            let display = self.display_name(id).expect("listed");
            if tol == 0.0 || gap <= tol {
                let count = c.cvs.len() / 4;
                if count < 2 {
                    left_open += 1;
                    continue;
                }
                let mut m = c.clone();
                let w = m.cvs[(count - 1) * 4 + 3];
                m.cvs[(count - 1) * 4..count * 4].copy_from_slice(&[
                    start[0] * w,
                    start[1] * w,
                    start[2] * w,
                    w,
                ]);
                if is_closed(&m) {
                    modified.push((display, m));
                    moved += 1;
                    continue;
                }
                // BH-0019 (OURS in Python): the move left the curve open -- close it with
                // a segment instead.
            }
            if !r.close_wide && tol > 0.0 && gap > tol {
                left_open += 1;
                continue;
            }
            segments.push((display, c, end, start, self.layer_id_of(id)));
        }
        // ONE Undo record: the moved endpoints and the joined replacements together.
        let changed = !modified.is_empty() || !segments.is_empty();
        if changed {
            match self.close_with_segments(&modified, &segments, tol.max(1e-9)) {
                Ok(n) => {
                    added += n;
                    left_open += segments.len() - n;
                }
                Err(e) => return self.curve_tool_end(format!("CloseCrv: {e}"), false),
            }
        }
        let mut parts = Vec::new();
        if added > 0 {
            parts.push(format!("{added} by adding segments"));
        }
        if moved > 0 {
            parts.push(format!("{moved} by moving endpoints"));
        }
        let mut extras = Vec::new();
        if left_open > 0 {
            extras.push(format!("{left_open} left open"));
        }
        if not_curves > 0 {
            extras.push(format!("{not_curves} not a curve"));
        }
        if already_closed > 0 {
            extras.push(format!("{already_closed} already closed"));
        }
        if added == 0 && moved == 0 {
            let mut msg = "CloseCrv: no open curves closed".to_string();
            if !extras.is_empty() {
                msg += &format!(" ({})", extras.join(", "));
            }
            return self.curve_tool_end(msg, false);
        }
        parts.extend(extras);
        self.curve_tool_end(format!("Closed {}.", parts.join(" and ")), true)
    }

    /// MatchCrvDir (Python MatchCrvDirCmd.execute): every target decided first; any
    /// refusal changes nothing; one Undo record reverses the rest.
    fn match_curve_direction(&mut self, reference: hd::Id, targets: &[hd::Id]) -> Changed {
        use narwhal_pure_core::curve_direction::{must_reverse, Samples};
        let ref_name = self.label_of(reference);
        let Some(Geometry::Curve(rc)) = self.geometry_of(reference) else {
            return self.curve_tool_end(format!("MatchCrvDir: {ref_name} is not a curve"), false);
        };
        let targets: Vec<hd::Id> = targets
            .iter()
            .copied()
            .filter(|t| *t != reference)
            .collect();
        if targets.is_empty() {
            return self.curve_tool_end(
                "MatchCrvDir: no curves to change (the curve to match was skipped)".into(),
                false,
            );
        }
        let Some((ref_closed, ref_points)) = direction_samples(&rc) else {
            return self.curve_tool_end(format!("MatchCrvDir: {ref_name} is not a curve"), false);
        };
        let (mut reverse, mut matching, mut refused) = (Vec::new(), 0, Vec::new());
        for id in targets {
            let name = self.label_of(id);
            match self.geometry_of(id) {
                Some(Geometry::Curve(c)) => {
                    let Some((closed, points)) = direction_samples(&c) else {
                        refused.push(format!(
                            "{name}: is not a curve -- MatchCrvDir applies to curves"
                        ));
                        continue;
                    };
                    match must_reverse(
                        Samples {
                            closed: ref_closed,
                            points: &ref_points,
                        },
                        Samples {
                            closed,
                            points: &points,
                        },
                    ) {
                        Ok(true) => reverse.push(self.display_name(id).expect("listed")),
                        Ok(false) => matching += 1,
                        Err(code) => refused.push(format!("{name}: {}", direction_refusal(code))),
                    }
                }
                None => refused.push(format!("{name}: no object by that name")),
                _ => refused.push(format!(
                    "{name}: is not a curve -- MatchCrvDir applies to curves"
                )),
            }
        }
        if !refused.is_empty() {
            let head = format!("MatchCrvDir: nothing changed -- {} refused", refused.len());
            return self.curve_tool_end(
                [head]
                    .into_iter()
                    .chain(refused)
                    .collect::<Vec<_>>()
                    .join("\n"),
                false,
            );
        }
        if !reverse.is_empty() {
            let r = self.history.modify(&mut self.scene.doc, &reverse, |g| {
                if let Geometry::Curve(c) = g {
                    *c = crate::authority::reversed(c);
                }
                Ok(())
            });
            self.scene.rebuild();
            if let Err(e) = r {
                return self.curve_tool_end(format!("MatchCrvDir: {e}"), false);
            }
        }
        let plural = if reverse.len() == 1 {
            "curve"
        } else {
            "curves"
        };
        let n = reverse.len();
        self.curve_tool_end(
            format!("MatchCrvDir: {n} {plural} reversed, {matching} already matching"),
            n > 0,
        )
    }

    /// InsertKnot's curve, or the refusal.
    fn knot_curve(&self, id: hd::Id) -> Result<(String, NurbsCurve), String> {
        let name = self.label_of(id);
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if nurbs(&c).is_some() => Ok((name, c)),
            None => Err(format!("No object named '{name}'")),
            _ => Err(format!(
                "InsertKnot: '{name}' is not a curve (knot insertion on surfaces needs a \
                 direction, which this command does not take)"
            )),
        }
    }

    /// `Midpoints=Yes`: a point object midway along each span; the command finishes.
    fn mark_knot_midpoints(&mut self, id: hd::Id) -> Changed {
        let c = match self.knot_curve(id) {
            Ok((_, c)) => c,
            Err(e) => return self.curve_tool_end(e, false),
        };
        let n = nurbs(&c).expect("checked");
        let mut knots = c.knots.clone();
        knots.dedup();
        let pts: Vec<Geometry> = knots
            .windows(2)
            .filter(|w| w[1] > w[0])
            .map(|w| Geometry::Point(n.point((w[0] + w[1]) / 2.0)))
            .collect();
        let count = pts.len();
        if let Err(e) = self.add_named("Point", pts, vec![None; count]) {
            return self.curve_tool_end(format!("InsertKnot: {e}"), false);
        }
        self.curve_tool_end(format!("InsertKnot: {count} midpoint markers placed"), true)
    }

    /// One knot at the parameter closest to `at` (with `Symmetrical` its mirror too), or
    /// with `at` None (Automatic) one halfway along every span: ONE Undo record, and the
    /// loop asks for the next point.
    fn insert_knots(&mut self, id: hd::Id, at: KnotAt) -> Changed {
        let (name, c) = match self.knot_curve(id) {
            Ok(v) => v,
            Err(e) => return self.curve_tool_end(e, false),
        };
        let symmetrical = self.crv_tool.as_ref().is_some_and(|r| r.symmetrical);
        let n = nurbs(&c).expect("checked");
        let (t0, t1) = n.domain();
        let params: Vec<f64> = match at {
            KnotAt::Param(t) if !(t > t0 && t < t1) => {
                let said = format!(
                    "InsertKnot: parameter {} is not inside the curve's domain {} to {}",
                    narwhal_pure_core::coords_message::py_format_g(t),
                    narwhal_pure_core::coords_message::py_format_g(t0),
                    narwhal_pure_core::coords_message::py_format_g(t1)
                );
                return self.curve_tool_say(said, false);
            }
            KnotAt::Near(_) | KnotAt::Param(_) => {
                let t = match at {
                    KnotAt::Near(q) => narwhal_pure_core::nearest::search(&n, q, is_closed(&c)).t,
                    KnotAt::Param(t) => t,
                    KnotAt::Automatic => unreachable!(),
                };
                let mirror = t0 + t1 - t;
                let mut ps = vec![t];
                if symmetrical && (mirror - t).abs() > 1e-12 {
                    ps.push(mirror);
                }
                ps.sort_by(f64::total_cmp);
                ps
            }
            KnotAt::Automatic => {
                let mut knots = c.knots.clone();
                knots.dedup();
                knots
                    .windows(2)
                    .filter(|w| w[1] > w[0])
                    .map(|w| (w[0] + w[1]) / 2.0)
                    .collect()
            }
        };
        let mut out = c.clone();
        for &t in &params {
            if let Some(k) = insert_knot(&out, t) {
                out = k;
            }
        }
        let display = self.display_name(id).expect("listed");
        if out != c {
            let r = self.history.modify(&mut self.scene.doc, &[display], |g| {
                *g = Geometry::Curve(out.clone());
                Ok(())
            });
            self.scene.rebuild();
            if let Err(e) = r {
                return self.curve_tool_end(format!("InsertKnot: {e}"), false);
            }
            if let Some(r) = self.crv_tool.as_mut() {
                r.knot_records += 1;
            }
        }
        let shown = params
            .iter()
            .map(|t| narwhal_pure_core::coords_message::py_format_g(*t))
            .collect::<Vec<_>>()
            .join(", ");
        let s = if params.len() != 1 { "s" } else { "" };
        self.curve_tool_say(format!("{name}: knot{s} inserted at {shown}"), out != c)
    }

    /// InsertKnot `Undo`: takes back this run's last insertion; the command keeps running.
    fn knot_back(&mut self) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if r.knot_records == 0 {
            return self.curve_tool_say("InsertKnot: nothing to undo".into(), false);
        }
        if !self.history.undo(&mut self.scene.doc) {
            return self
                .curve_tool_end("InsertKnot: the insertion could not be undone".into(), true);
        }
        self.scene.rebuild();
        let r = self.crv_tool.as_mut().expect("running");
        r.knot_records -= 1;
        let left = r.knot_records;
        self.curve_tool_say(format!("InsertKnot: last knot undone ({left} left)"), true)
    }

    /// InsertControlPoint's curve, or the refusal.
    fn control_point_curve(&self, id: hd::Id) -> Result<NurbsCurve, String> {
        let name = self.label_of(id);
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if nurbs(&c).is_some() => Ok(c),
            None => Err(format!("No object named '{name}'")),
            _ => Err(format!(
                "InsertControlPoint: '{name}' is not a curve; nothing changed"
            )),
        }
    }

    /// A click while InsertControlPoint waits for a point: the point of the curve under the
    /// cursor. An object snap that found a point of the curve gives that point exactly.
    fn insert_control_point_click(&mut self, id: hd::Id, x: f64, y: f64) -> Changed {
        let c = match self.control_point_curve(id) {
            Ok(c) => c,
            Err(e) => return self.curve_tool_end(e, false),
        };
        let n = nurbs(&c).expect("checked");
        if let Some(s) = self.snapped(x, y).filter(|s| s.kind.is_some()) {
            let hit = narwhal_pure_core::nearest::search(&n, s.point, is_closed(&c));
            if hit.distance <= self.model_tolerance() {
                return self.insert_control_point_near(id, s.point);
            }
        }
        let Some(cam) = self.view_camera(x, y) else {
            return Changed::default();
        };
        match under_cursor(cam, &c, x, y) {
            Some(t) => {
                let at = n.point(t);
                self.hud
                    .cmd
                    .message(format!("> {}", super::world_pick_text(at)));
                self.insert_control_point_at(id, &c, t)
            }
            None => self.off_curve(id),
        }
    }

    /// InsertControlPoint at a point given by its coordinates, which must lie on the curve
    /// within the document tolerance.
    fn insert_control_point_near(&mut self, id: hd::Id, at: P3) -> Changed {
        let c = match self.control_point_curve(id) {
            Ok(c) => c,
            Err(e) => return self.curve_tool_end(e, false),
        };
        let n = nurbs(&c).expect("checked");
        let hit = narwhal_pure_core::nearest::search(&n, at, is_closed(&c));
        // The slack covers the rounding of the search, not of the point.
        if hit.distance > self.model_tolerance() + 1e-9 {
            return self.off_curve(id);
        }
        self.insert_control_point_at(id, &c, hit.t)
    }

    fn off_curve(&mut self, id: hd::Id) -> Changed {
        let name = self.label_of(id);
        self.curve_tool_say(
            format!("InsertControlPoint: that point is not on '{name}'; nothing changed"),
            false,
        )
    }

    /// The document's absolute tolerance.
    pub(super) fn model_tolerance(&self) -> f64 {
        self.history
            .authority
            .as_ref()
            .map_or(crate::commands::DOCUMENT_TOLERANCE, |a| a.doc.units().1)
    }

    /// InsertControlPoint (#1290): one more knot at `t`, exactly
    /// (`narwhal_pure_core::nurbs_kinks::insert_control_point`), as ONE Undo record; the loop
    /// then asks for the next point. An end of the curve, or a corner that cannot take
    /// another control point, is reported and changes nothing.
    fn insert_control_point_at(&mut self, id: hd::Id, c: &NurbsCurve, t: f64) -> Changed {
        use narwhal_pure_core::nurbs_kinks::{insert_control_point, InsertedKink};
        let name = self.label_of(id);
        let shown = narwhal_pure_core::coords_message::py_format_g;
        let (t, out) = match insert_control_point(c.order, &c.knots, &c.cvs, c.rational, t) {
            Some(InsertedKink::Inserted { t, knots, cvs }) => (
                t,
                NurbsCurve {
                    knots,
                    cvs,
                    ..c.clone()
                },
            ),
            Some(InsertedKink::AlreadySharp(t)) => {
                return self.curve_tool_say(
                    format!(
                        "{name}: already passes through a control point at {}; nothing changed",
                        shown(t)
                    ),
                    false,
                )
            }
            Some(InsertedKink::AtEnd(_)) => {
                return self.curve_tool_say(
                    format!(
                        "{name}: a control point cannot go at the end of the curve; \
                         nothing changed"
                    ),
                    false,
                )
            }
            None => {
                return self.curve_tool_end(
                    format!("InsertControlPoint: '{name}' has invalid curve data; nothing changed"),
                    false,
                )
            }
        };
        let count = out.cvs.len() / 4;
        let display = self.display_name(id).expect("listed");
        let r = self.history.modify(&mut self.scene.doc, &[display], |g| {
            *g = Geometry::Curve(out.clone());
            Ok(())
        });
        self.scene.rebuild();
        if let Err(e) = r {
            return self.curve_tool_end(format!("InsertControlPoint: {e}"), false);
        }
        self.curve_tool_say(
            format!(
                "{name}: control point inserted at {}; {count} control points",
                shown(t)
            ),
            true,
        )
    }

    /// RemoveKnot (#1208): the interior knot whose point on the curve is the nearest by
    /// `away` loses one of its occurrences
    /// (`narwhal_pure_core::remove_knot::remove_knot`), as ONE Undo record; the loop then
    /// asks for the next point. When the curve could move by more than the document
    /// tolerance, the knot stays and nothing changes.
    fn remove_knot_near(&mut self, id: hd::Id, away: impl Fn(P3) -> f64) -> Changed {
        use narwhal_pure_core::remove_knot::{interior_knots, remove_knot};
        let name = self.label_of(id);
        let c = match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if nurbs(&c).is_some() => c,
            None => return self.curve_tool_end(format!("No object named '{name}'"), false),
            _ => {
                return self.curve_tool_end(
                    format!("RemoveKnot: '{name}' is not a curve; nothing changed"),
                    false,
                )
            }
        };
        let n = nurbs(&c).expect("checked");
        let shown = narwhal_pure_core::coords_message::py_format_g;
        let knot = interior_knots(c.order, &c.knots, &c.cvs, c.rational)
            .unwrap_or_default()
            .into_iter()
            .min_by(|a, b| away(n.point(*a)).total_cmp(&away(n.point(*b))));
        let Some(t) = knot else {
            return self.curve_tool_end(
                format!("RemoveKnot: '{name}' has no knot between its ends; nothing changed"),
                false,
            );
        };
        let tolerance = self
            .history
            .authority
            .as_ref()
            .map_or(crate::commands::DOCUMENT_TOLERANCE, |a| a.doc.units().1);
        let removed = match remove_knot(c.order, &c.knots, &c.cvs, c.rational, t) {
            Some(r) if r.deviation <= tolerance => r,
            Some(r) => {
                return self.curve_tool_say(
                    format!(
                        "RemoveKnot: without the knot at {} '{name}' could move by {}, more \
                         than the tolerance {}; nothing changed",
                        shown(t),
                        shown(r.deviation),
                        shown(tolerance)
                    ),
                    false,
                )
            }
            None => {
                return self.curve_tool_say(
                    format!(
                        "RemoveKnot: the knot at {} of '{name}' cannot be removed; nothing \
                         changed",
                        shown(t)
                    ),
                    false,
                )
            }
        };
        let count = removed.cvs.len() / 4;
        let display = self.display_name(id).expect("listed");
        let r = self.history.modify(&mut self.scene.doc, &[display], |g| {
            *g = Geometry::Curve(NurbsCurve {
                knots: removed.knots.clone(),
                cvs: removed.cvs.clone(),
                ..c.clone()
            });
            Ok(())
        });
        self.scene.rebuild();
        if let Err(e) = r {
            return self.curve_tool_end(format!("RemoveKnot: {e}"), false);
        }
        if let Some(r) = self.crv_tool.as_mut() {
            r.remove_line.removed += 1;
        }
        self.curve_tool_say(
            format!(
                "{name}: knot removed at {}; {count} control points",
                shown(t)
            ),
            true,
        )
    }

    /// InsertKink (#1209): the knot closest to `at` raised to full multiplicity, exactly
    /// (`narwhal_pure_core::nurbs_kinks::insert_kink`), as ONE Undo record; the loop then
    /// asks for the next point. A point that is a kink already, or an end of the curve,
    /// is reported and changes nothing.
    fn insert_kink_at(&mut self, id: hd::Id, at: P3) -> Changed {
        use narwhal_pure_core::nurbs_kinks::{insert_kink, InsertedKink};
        let name = self.label_of(id);
        let c = match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if nurbs(&c).is_some() => c,
            None => return self.curve_tool_end(format!("No object named '{name}'"), false),
            _ => {
                return self.curve_tool_end(
                    format!("InsertKink: '{name}' is not a curve; nothing changed"),
                    false,
                )
            }
        };
        let n = nurbs(&c).expect("checked");
        let t = narwhal_pure_core::nearest::search(&n, at, is_closed(&c)).t;
        let shown = narwhal_pure_core::coords_message::py_format_g;
        let (t, knots, cvs) = match insert_kink(c.order, &c.knots, &c.cvs, c.rational, t) {
            Some(InsertedKink::Inserted { t, knots, cvs }) => (t, knots, cvs),
            Some(InsertedKink::AlreadySharp(t)) => {
                return self.curve_tool_say(
                    format!("{name}: already sharp at {}; nothing changed", shown(t)),
                    false,
                )
            }
            Some(InsertedKink::AtEnd(_)) => {
                return self.curve_tool_say(
                    format!("{name}: a kink cannot go at the end of the curve; nothing changed"),
                    false,
                )
            }
            None => {
                return self.curve_tool_end(
                    format!("InsertKink: '{name}' has invalid curve data; nothing changed"),
                    false,
                )
            }
        };
        let display = self.display_name(id).expect("listed");
        let r = self.history.modify(&mut self.scene.doc, &[display], |g| {
            *g = Geometry::Curve(NurbsCurve {
                knots: knots.clone(),
                cvs: cvs.clone(),
                ..c.clone()
            });
            Ok(())
        });
        self.scene.rebuild();
        if let Err(e) = r {
            return self.curve_tool_end(format!("InsertKink: {e}"), false);
        }
        self.curve_tool_say(format!("{name}: kink inserted at {}", shown(t)), true)
    }

    /// ExtractSubCrv (#1206): the chosen object as a curve, or why it is not one.
    fn whole_curve(&self, id: hd::Id) -> Result<(String, NurbsCurve), String> {
        let name = self.label_of(id);
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if nurbs(&c).is_some() => Ok((name, c)),
            None => Err(format!("No object named '{name}'")),
            _ => Err(format!(
                "{}: '{name}' is not a curve; nothing changed",
                self.crv_tool
                    .as_ref()
                    .map_or("ExtractSubCrv", |r| r.kind.name())
            )),
        }
    }

    /// ExtractSubCrv: the curve is chosen; asks for the start of the part.
    fn extract_from(&mut self, id: hd::Id) -> Changed {
        if let Err(e) = self.whole_curve(id) {
            return self.curve_tool_end(e, false);
        }
        self.crv_tool.as_mut().expect("running").first = Some(id);
        self.scene.selected.clear();
        self.ask_curve_tool();
        quiet()
    }

    /// ExtractSubCrv: the start, then the end of the part. The end adds the exact part
    /// (`narwhal_pure_core::subcrv::extract`) on the curve's layer as ONE Undo record and
    /// leaves the curve as it is. A closed curve gives the part that runs in its direction
    /// from the start to the end. A refused answer is reported and asked for again.
    fn extract_at(&mut self, id: hd::Id, t: f64) -> Changed {
        use narwhal_pure_core::subcrv::{extract, SubCrvError};
        let (name, c) = match self.whole_curve(id) {
            Ok(v) => v,
            Err(e) => return self.curve_tool_end(e, false),
        };
        let shown = narwhal_pure_core::coords_message::py_format_g;
        let (t0, t1) = nurbs(&c).expect("checked").domain();
        if !(t0..=t1).contains(&t) {
            let (t0, t1) = (shown(t0), shown(t1));
            return self.curve_tool_say(
                format!("{name}: the parameter must be from {t0} to {t1}; nothing changed"),
                false,
            );
        }
        let Some(from) = self.crv_tool.as_ref().expect("running").from else {
            self.crv_tool.as_mut().expect("running").from = Some(t);
            self.ask_curve_tool();
            return quiet();
        };
        let closed = is_closed(&c);
        if self.crv_tool.as_ref().expect("running").kind == Kind::DeleteSubCrv {
            return self.delete_part(id, name, c, from, t);
        }
        if self.crv_tool.as_ref().expect("running").kind == Kind::InsertLineIntoCrv {
            return self.insert_line_between(id, name, c, from, t);
        }
        let (knots, cvs) = match extract(c.order, c.rational, &c.knots, &c.cvs, closed, from, t) {
            Ok(part) => part,
            Err(SubCrvError::Coincident) => {
                return self.curve_tool_say(
                    format!("{name}: the start and the end are the same point; nothing changed"),
                    false,
                )
            }
            Err(_) => {
                return self.curve_tool_end(
                    format!("ExtractSubCrv: '{name}' could not be cut; nothing changed"),
                    false,
                )
            }
        };
        if !self.crv_tool.as_ref().expect("running").extract_copy {
            return self.extract_out(id, name, c, (from, t), (knots, cvs));
        }
        let part = Geometry::Curve(NurbsCurve { knots, cvs, ..c });
        let layer = self.layer_id_of(id);
        match self.add_named("Curve", vec![part], vec![layer]) {
            Ok(_) => self.curve_tool_end(
                format!(
                    "{name}: extracted the part from {} to {}",
                    shown(from),
                    shown(t)
                ),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("ExtractSubCrv: {e}"), false),
        }
    }

    /// ExtractSubCrv Copy=No: the curve keeps its remaining exact pieces (its id on the
    /// first) and the part becomes a new curve beside them, as ONE Undo record.
    fn extract_out(
        &mut self,
        id: hd::Id,
        name: String,
        c: NurbsCurve,
        (from, to): (f64, f64),
        (knots, cvs): (Vec<f64>, Vec<f64>),
    ) -> Changed {
        let closed = is_closed(&c);
        let rest = narwhal_pure_core::subcrv::delete(
            c.order, c.rational, &c.knots, &c.cvs, closed, from, to,
        );
        let Ok(rest) = rest else {
            return self.curve_tool_say(
                format!("{name}: taking that part out would leave nothing; nothing changed"),
                false,
            );
        };
        let mut pieces: Vec<NurbsCurve> = rest
            .into_iter()
            .map(|(knots, cvs)| NurbsCurve {
                knots,
                cvs,
                ..c.clone()
            })
            .collect();
        let left = pieces.len();
        pieces.push(NurbsCurve { knots, cvs, ..c });
        match self.replace_curve_with_pieces("ExtractSubCrv", id, pieces) {
            Ok(_) => self.curve_tool_end(
                format!("{name}: extracted a part; {left} piece(s) left"),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("ExtractSubCrv: {e}"), false),
        }
    }

    /// DeleteSubCrv (#91): a typed length at the end step is measured along the curve,
    /// in its own direction, from the start of the deletion.
    fn delete_length(&mut self, id: hd::Id, from: f64, length: f64) -> Changed {
        use narwhal_pure_core::subcrv::parameter_at_length;
        let (name, c) = match self.whole_curve(id) {
            Ok(v) => v,
            Err(e) => return self.curve_tool_end(e, false),
        };
        let closed = is_closed(&c);
        match parameter_at_length(c.order, c.rational, &c.knots, &c.cvs, closed, from, length) {
            Ok(t) => self.delete_part(id, name, c, from, t),
            Err(_) => self.curve_tool_say(
                format!("{name}: the length must be more than 0 and fit on the curve"),
                false,
            ),
        }
    }

    /// DeleteSubCrv (#91): the part from `from` to `to` is removed and the curve is replaced
    /// by the exact pieces that are left (`narwhal_pure_core::subcrv::delete`) as ONE Undo
    /// record. An open curve keeps the pieces before and after the part; a closed curve
    /// loses the part that runs in its direction from the start to the end.
    fn delete_part(
        &mut self,
        id: hd::Id,
        name: String,
        c: NurbsCurve,
        from: f64,
        to: f64,
    ) -> Changed {
        use narwhal_pure_core::subcrv::{delete, SubCrvError};
        let closed = is_closed(&c);
        let pieces = match delete(c.order, c.rational, &c.knots, &c.cvs, closed, from, to) {
            Ok(p) => p,
            Err(SubCrvError::Coincident) => {
                return self.curve_tool_say(
                    format!("{name}: the start and the end are the same point; nothing changed"),
                    false,
                )
            }
            Err(SubCrvError::Domain) if !closed => {
                return self.curve_tool_say(
                    format!("{name}: that would delete the whole curve; nothing changed"),
                    false,
                )
            }
            Err(_) => {
                return self.curve_tool_end(
                    format!("DeleteSubCrv: '{name}' could not be cut; nothing changed"),
                    false,
                )
            }
        };
        let pieces: Vec<NurbsCurve> = pieces
            .into_iter()
            .map(|(knots, cvs)| NurbsCurve {
                knots,
                cvs,
                ..c.clone()
            })
            .collect();
        let count = pieces.len();
        match self.replace_curve_with_pieces("DeleteSubCrv", id, pieces) {
            Ok(_) => self.curve_tool_end(
                format!("{name}: deleted a part; {count} piece(s) left"),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("DeleteSubCrv: {e}"), false),
        }
    }

    /// InsertLineIntoCrv (#1368): the part from `from` to `to` becomes a straight line and
    /// the curve is replaced, keeping its id and attributes, by ONE curve of the exact kept
    /// pieces and the line (`narwhal_pure_core::insert_line`), as ONE Undo record.
    fn insert_line_between(
        &mut self,
        id: hd::Id,
        name: String,
        c: NurbsCurve,
        from: f64,
        to: f64,
    ) -> Changed {
        use narwhal_pure_core::insert_line::insert_line;
        use narwhal_pure_core::subcrv::SubCrvError;
        let tol = self
            .history
            .authority
            .as_ref()
            .map_or(0.001, |a| a.doc.units().1);
        let closed = is_closed(&c);
        let got = insert_line(c.order, c.rational, &c.knots, &c.cvs, closed, from, to, tol);
        let got = match got {
            Ok(v) => v,
            Err(SubCrvError::Coincident) => {
                return self.curve_tool_say(
                    format!("{name}: the start and the end are the same point; nothing changed"),
                    false,
                )
            }
            Err(_) => {
                return self.curve_tool_end(
                    format!("InsertLineIntoCrv: '{name}' could not be cut; nothing changed"),
                    false,
                )
            }
        };
        let piece = |(knots, cvs)| NurbsCurve {
            knots,
            cvs,
            ..c.clone()
        };
        let mut parts: Vec<NurbsCurve> = got.before.map(piece).into_iter().collect();
        parts.push(crate::edit::line_curve(got.line[0], got.line[1]));
        parts.extend(got.after.map(piece));
        match self.replace_curve_with_chain("InsertLineIntoCrv", id, &parts, tol) {
            Ok(()) => self.curve_tool_end(format!("{name}: inserted a line"), true),
            Err(e) => {
                self.curve_tool_end(format!("InsertLineIntoCrv: {e}; nothing changed"), false)
            }
        }
    }

    /// CrvSeam (#91): the curves are chosen. Each must be a closed curve; any other object
    /// is refused by name. Asks for the new seam points.
    fn crv_seam_begin(&mut self, ids: &[hd::Id]) -> Changed {
        let (mut seams, mut refused) = (Vec::new(), Vec::new());
        for id in ids {
            match self.whole_curve(*id) {
                Ok((name, c)) if is_closed(&c) => seams.push(SeamCurve {
                    id: *id,
                    name,
                    original: c.clone(),
                    current: c,
                }),
                Ok((name, _)) => refused.push(format!("{name}: is not a closed curve")),
                Err(e) => refused.push(e),
            }
        }
        for line in refused {
            self.hud.cmd.message(line);
        }
        if seams.is_empty() {
            return self.curve_tool_end("CrvSeam: no closed curves; nothing changed".into(), false);
        }
        let r = self.crv_tool.as_mut().expect("running");
        r.seams = seams;
        r.seam_last = 0;
        self.scene.selected.clear();
        self.ask_curve_tool();
        quiet()
    }

    /// CrvSeam: a picked point moves the seam of the nearest chosen curve to the point on
    /// it closest to the pick (`narwhal_pure_core::crv_seam::move_seam`, exact).
    fn crv_seam_at(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let nearest = r
            .seams
            .iter()
            .enumerate()
            .filter_map(|(k, c)| {
                let n = nurbs(&c.current)?;
                let t = narwhal_pure_core::nearest::search(&n, q, true).t;
                Some((k, t, dist(n.point(t), q)))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2));
        let Some((k, t, _)) = nearest else {
            return self.curve_tool_say("CrvSeam: no curve to move a seam on".into(), false);
        };
        r.seam_last = k;
        let c = &mut r.seams[k];
        let msg = match seam_moved(&c.current, t) {
            Ok(Some(moved)) => {
                c.current = moved;
                format!("{}: seam moved", c.name)
            }
            Ok(None) => format!("{}: the seam is already there", c.name),
            Err(e) => format!("{}: {e}", c.name),
        };
        self.curve_tool_say(msg, false)
    }

    /// CrvSeam `Automatic` (OURS: the reference does not say how it aligns): each curve
    /// after the first gets its seam at its point closest to the seam of the curve before
    /// it, and is reversed when its direction there runs against that curve's.
    fn crv_seam_automatic(&mut self) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        for k in 1..r.seams.len() {
            let Some((p, dir)) = seam_and_direction(&r.seams[k - 1].current) else {
                continue;
            };
            let c = &mut r.seams[k];
            let Some(n) = nurbs(&c.current) else { continue };
            let t = narwhal_pure_core::nearest::search(&n, p, true).t;
            if let Ok(Some(moved)) = seam_moved(&c.current, t) {
                c.current = moved;
            }
            if let Some((_, d)) = seam_and_direction(&c.current) {
                if d[0] * dir[0] + d[1] * dir[1] + d[2] * dir[2] < 0.0 {
                    c.current = crate::authority::reversed(&c.current);
                }
            }
        }
        r.seam_last = r.seams.len() - 1;
        self.curve_tool_say("CrvSeam: seams and directions aligned".into(), false)
    }

    /// CrvSeam: Enter. Every curve whose seam or direction changed is replaced in ONE
    /// Undo record.
    fn crv_seam_commit(&mut self) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let changed: Vec<SeamCurve> = r
            .seams
            .iter()
            .filter(|c| c.current != c.original)
            .cloned()
            .collect();
        if changed.is_empty() {
            return self.curve_tool_end("CrvSeam: no seam changed; nothing changed".into(), false);
        }
        let names: Vec<String> = changed
            .iter()
            .filter_map(|c| self.display_name(c.id))
            .collect();
        let done = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let c = changed
                    .iter()
                    .find(|c| c.id.0 == *id)
                    .ok_or("CrvSeam: a curve vanished")?;
                *g = Geometry::Curve(c.current.clone());
                Ok(())
            });
        self.scene.rebuild();
        match done {
            Ok(n) => {
                let plural = if n == 1 { "curve" } else { "curves" };
                self.curve_tool_end(format!("CrvSeam: {n} {plural} changed"), n > 0)
            }
            Err(e) => self.curve_tool_end(format!("CrvSeam: {e}"), false),
        }
    }

    fn unit_code(&self) -> u32 {
        self.history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.units().0)
    }

    /// Radius / Diameter `begin`: ONE preselected circle reports at once.
    fn preselected_circle(&mut self, id: hd::Id) -> Option<String> {
        let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
            return None;
        };
        if !is_closed(&c) {
            return None;
        }
        let (r, Some(_)) = curvature_radius(&c, nurbs(&c)?.domain().0) else {
            return None;
        };
        // An arc answer for a closed curve is its circle (curvature alone is not).
        let n = nurbs(&c)?;
        let (t0, t1) = n.domain();
        let probe = curvature_radius(&c, (t0 + t1) / 2.0);
        let circle = (0..8).all(|i| {
            let t = t0 + (t1 - t0) * i as f64 / 8.0;
            let [p, ..] = n.derivatives(t);
            probe
                .1
                .is_some_and(|ctr| (dist(p, ctr) - r).abs() <= 1e-10 * r)
        });
        if !circle {
            return None;
        }
        let unit = format!(" {}", super::measure::unit_name(self.unit_code()));
        Some(format!(
            "Diameter = {}{unit}\nRadius = {}{unit}",
            num(2.0 * r),
            num(r)
        ))
    }

    /// One Radius / Diameter pick (Python `_CurvatureRadiusCmd.execute`).
    fn radius_at(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (kind, mark, units) = (r.kind, r.mark, r.units);
        let part = r.part.chosen().cloned();
        let limit = part.as_ref().map(|(id, _)| *id).or(r.limit);
        let cmd = kind.name();
        let candidates: Vec<hd::Id> = match limit {
            Some(id) => vec![id],
            None => {
                let sel = self.selected_ids();
                if sel.is_empty() {
                    self.scene
                        .doc
                        .objects
                        .iter()
                        .map(|o| hd::Id(o.id))
                        .collect()
                } else {
                    sel
                }
            }
        };
        // Python `_measure_at` per candidate: a curve's exact curvature at its closest
        // point, a surface's / solid's nearest face through OCCT (geometry_core
        // `nearest_face_v1`, the face's own analytic radius). Nearest wins; on a TIE (the
        // document tolerance) a curve beats a surface -- a curve drawn on a face is what
        // a pick on it means.
        let tol = self
            .history
            .authority
            .as_ref()
            .map_or(0.0, |a| a.doc.units().1);
        // (distance, id, measurement, size, is_curve)
        let mut best: Option<(f64, hd::Id, Measured, f64, bool)> = None;
        for id in candidates {
            let geometry = match &part {
                Some((_, c)) => Some(Geometry::Curve(c.clone())),
                None => self.geometry_of(id),
            };
            let (d, m, size, is_curve) = match geometry {
                Some(Geometry::Curve(c)) if nurbs(&c).is_some() => {
                    let n = nurbs(&c).expect("checked");
                    let hit = narwhal_pure_core::nearest::search(&n, q, is_closed(&c));
                    let (t0, t1) = n.domain();
                    let pts: Vec<P3> = (0..=64)
                        .map(|i| n.point(t0 + (t1 - t0) * i as f64 / 64.0))
                        .collect();
                    let (mut lo, mut hi) = (pts[0], pts[0]);
                    for p in &pts {
                        for k in 0..3 {
                            lo[k] = lo[k].min(p[k]);
                            hi[k] = hi[k].max(p[k]);
                        }
                    }
                    let (radius, centre) = curvature_radius(&c, hit.t);
                    let [_, tan] = n.point_and_tangent(hit.t);
                    // The curvature circle's plane normal: radial x tangent.
                    let normal = centre.map(|ctr| {
                        let x = sub(hit.point, ctr);
                        [
                            x[1] * tan[2] - x[2] * tan[1],
                            x[2] * tan[0] - x[0] * tan[2],
                            x[0] * tan[1] - x[1] * tan[0],
                        ]
                    });
                    let m = Measured {
                        radius: Some(radius),
                        centre,
                        normal,
                        foot: hit.point,
                        kind: "curve",
                    };
                    (hit.distance, m, dist(lo, hi), true)
                }
                Some(Geometry::Brep { .. } | Geometry::Solid(_)) => {
                    let Some(m) = self.face_radius_at(id, q) else {
                        continue;
                    };
                    m
                }
                _ => continue,
            };
            let better = match &best {
                None => true,
                Some(b) => d < b.0 - tol || (d <= b.0 + tol && is_curve && !b.4),
            };
            if better {
                best = Some((d, id, m, size, is_curve));
            }
        }
        let Some((d, id, m, size, _)) = best else {
            return self.curve_tool_say(
                format!("{cmd}: no curve or surface to measure there"),
                false,
            );
        };
        let name = self.label_of(id);
        if d > (0.05 * size).max(1e-9) {
            return self.curve_tool_say(
                if part.is_some() {
                    format!(
                        "{cmd}: that point is not on the chosen part of {name} ({} away)",
                        num(d)
                    )
                } else {
                    format!(
                        "{cmd}: that point is not on a curve or surface (nearest is {name}, {} away)",
                        num(d)
                    )
                },
                false,
            );
        }
        if let Some(r) = self.crv_tool.as_mut() {
            r.reported += 1;
        }
        let Some(radius) = m.radius else {
            return self.curve_tool_say(
                format!(
                    "{cmd}: {name}'s {} surface has no single radius there",
                    m.kind.to_lowercase()
                ),
                false,
            );
        };
        if radius.is_infinite() {
            // MEASURED commands/curvature.htm: MarkCurvature gives permanent feedback
            // where the radius is infinite -- the point alone (no circle exists).
            if kind == Kind::CurvatureCircle && mark {
                let layer = self.layer_id_of(id);
                if let Err(e) = self.add_named(cmd, vec![Geometry::Point(m.foot)], vec![layer]) {
                    return self.curve_tool_say(format!("{cmd}: {e}"), false);
                }
                return self.curve_tool_say(
                    "Radius of curvature is infinite. (point marked)".into(),
                    true,
                );
            }
            return self.curve_tool_say("Radius of curvature is infinite.".into(), false);
        }
        let (factor, unit) = match super::measure::AREA_UNIT_CHOICES
            .iter()
            .find(|c| c.0 == units)
        {
            Some((_, plural, m)) if *m > 0.0 => {
                let model = super::measure::meters_per_unit(self.unit_code());
                (model / m, format!(" {plural}"))
            }
            _ => (1.0, String::new()),
        };
        let v = radius * factor;
        let (rad, dia) = (
            format!("Radius = {}{unit}", num(v)),
            format!("Diameter = {}{unit}", num(2.0 * v)),
        );
        let mut msg = if kind == Kind::CurvatureCircle {
            // OURS: the report wording.
            format!("Curvature radius = {}{unit}", num(v))
        } else if kind == Kind::Radius {
            format!("{rad}    {dia}")
        } else {
            format!("{dia}    {rad}")
        };
        if mark {
            // Python `_mark`: a point at the foot + the curvature circle through it.
            let layer = self.layer_id_of(id);
            let foot = m.foot;
            let mut out = vec![Geometry::Point(foot)];
            match (m.centre, m.normal) {
                (Some(ctr), Some(nrm)) => {
                    let x = sub(foot, ctr);
                    let y = [
                        nrm[1] * x[2] - nrm[2] * x[1],
                        nrm[2] * x[0] - nrm[0] * x[2],
                        nrm[0] * x[1] - nrm[1] * x[0],
                    ];
                    let (lx, ly) = (dist(x, [0.0; 3]), dist(y, [0.0; 3]));
                    if lx > 0.0 && ly > 0.0 {
                        let ux = [x[0] / lx, x[1] / lx, x[2] / lx];
                        let uy = [y[0] / ly, y[1] / ly, y[2] / ly];
                        out.push(Geometry::Curve(crate::geom::circle(ctr, radius, ux, uy)));
                        msg += " (marked)";
                    } else {
                        msg += " (point marked)";
                    }
                }
                _ => msg += " (point marked; no single curvature circle here)",
            }
            let k = out.len();
            if let Err(e) = self.add_named(cmd, out, vec![layer; k]) {
                return self.curve_tool_say(format!("{cmd}: {e}"), false);
            }
            return self.curve_tool_say(msg, true);
        }
        self.curve_tool_say(msg, false)
    }

    /// A surface's or solid's nearest face at `q` (Python `nearest_face_radius` on the
    /// object's exact OCCT shape): `(distance, measurement, size, false)`, or None when no
    /// face can be measured (Python skips the object).
    fn face_radius_at(&self, id: hd::Id, q: P3) -> Option<(f64, Measured, f64, bool)> {
        let a = self.history.authority.as_ref()?;
        let bytes = a.doc.exact_shape_of(id).ok()?;
        let source = crate::exact::Source::Master(bytes.to_vec());
        let f = crate::exact::nearest_face_radius(&source, q).ok()??;
        let (lo, hi) = crate::exact::tight_bounds(&source).ok()?;
        let m = Measured {
            radius: f.radius,
            centre: f.center,
            normal: f.axis,
            foot: f.foot,
            kind: crate::exact::FACE_TYPES
                .get(f.kind as usize)
                .copied()
                .unwrap_or("OTHERSURFACE"),
        };
        Some((f.distance, m, dist(lo, hi), false))
    }

    /// Distribute along a CPlane axis (Python `DistributeCmd._distribute_along`): each
    /// object (groups move together) translated exactly, ONE Undo record.
    /// `direction`: NEW, a picked CPlane direction (`axis` "Direction"); `spacing`: NEW
    /// `Spacing=Distance`.
    fn distribute(
        &mut self,
        ids: &[hd::Id],
        axis: &str,
        direction: Option<P3>,
        center: bool,
        spacing: Option<f64>,
    ) -> Changed {
        use narwhal_pure_core::bounding_box::Frame;
        use narwhal_pure_core::distribute::{distribute_spaced, DistributeAxis, DistributeMode};
        let a = self.history.authority.as_ref().expect("ensured");
        // The selection plus its transitive group closure, in document order.
        let objects: Vec<(hd::Id, Vec<hd::Id>)> = self
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| {
                let id = hd::Id(o.id);
                a.doc.object(id).map(|d| (id, d.attributes.groups.clone()))
            })
            .collect();
        let mut wanted: Vec<hd::Id> = ids.to_vec();
        let mut groups: Vec<hd::Id> = Vec::new();
        loop {
            let before = (wanted.len(), groups.len());
            for (id, gs) in &objects {
                if wanted.contains(id) || gs.iter().any(|g| groups.contains(g)) {
                    if !wanted.contains(id) {
                        wanted.push(*id);
                    }
                    for g in gs {
                        if !groups.contains(g) {
                            groups.push(*g);
                        }
                    }
                }
            }
            if (wanted.len(), groups.len()) == before {
                break;
            }
        }
        let targets: Vec<&(hd::Id, Vec<hd::Id>)> = objects
            .iter()
            .filter(|(id, _)| wanted.contains(id))
            .collect();
        if targets.len() < 3 {
            return self.curve_tool_end(
                format!(
                    "Distribute: requires at least 3 objects (groups count as one; got {})",
                    targets.len()
                ),
                false,
            );
        }
        let mut bounds = Vec::new();
        let (mut offsets, mut gids) = (vec![0usize], Vec::new());
        for (id, gs) in &targets {
            match a.doc.exact_bounds(*id) {
                Ok(b) => bounds.extend_from_slice(&b),
                Err(e) => {
                    let m = format!("Distribute: {}: {}", self.label_of(*id), e.message());
                    return self.curve_tool_end(m, false);
                }
            }
            gids.extend(
                gs.iter()
                    .filter_map(|g| groups.iter().position(|x| x == g))
                    .map(|k| k as i32),
            );
            offsets.push(gids.len());
        }
        let [o, x, y, z] = self.scene.camera().cplane;
        let frame = match direction {
            // The picked direction as the frame's x axis, in the CPlane.
            Some(d) => {
                let l = dist(d, [0.0; 3]);
                let u = [d[0] / l, d[1] / l, d[2] / l];
                Frame {
                    origin: o,
                    xaxis: u,
                    yaxis: [
                        z[1] * u[2] - z[2] * u[1],
                        z[2] * u[0] - z[0] * u[2],
                        z[0] * u[1] - z[1] * u[0],
                    ],
                    zaxis: z,
                }
            }
            None => Frame {
                origin: o,
                xaxis: x,
                yaxis: y,
                zaxis: z,
            },
        };
        let ax = match axis {
            "Direction" => DistributeAxis::X,
            "XAxis" => DistributeAxis::X,
            "YAxis" => DistributeAxis::Y,
            _ => DistributeAxis::Z,
        };
        let mode = if center {
            DistributeMode::Center
        } else {
            DistributeMode::Gap
        };
        let (deltas, units) =
            match distribute_spaced(&bounds, &offsets, &gids, frame, ax, mode, spacing) {
                Ok(v) => v,
                Err(-5) => {
                    return self.curve_tool_end(
                        "Distribute: Distribute requires at least 3 objects (groups count as one)"
                            .into(),
                        false,
                    )
                }
                Err(-2) => {
                    return self.curve_tool_end(
                        "Distribute: invalid bounding-box coordinates, groups, or CPlane frame"
                            .into(),
                        false,
                    )
                }
                Err(c) => {
                    return self.curve_tool_end(
                        format!("Distribute: Distribute native protocol failure ({c})"),
                        false,
                    )
                }
            };
        let moves: Vec<(hd::Id, P3)> = targets
            .iter()
            .zip(&deltas)
            .filter(|(_, d)| **d != [0.0; 3])
            .map(|((id, _), d)| (*id, *d))
            .collect();
        let names: Vec<String> = moves
            .iter()
            .filter_map(|(id, _)| self.display_name(*id))
            .collect();
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_xforms = moves
                .iter()
                .map(|(id, d)| (id.0, crate::geom::translation(*d)))
                .collect();
        }
        let r = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let d = moves.iter().find(|(k, _)| k.0 == *id).map(|(_, d)| *d);
                crate::geom::translate(g, d.unwrap_or([0.0; 3]))
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_xforms.clear();
        }
        self.scene.rebuild();
        if let Err(e) = r {
            return self.curve_tool_end(format!("Distribute: {e}"), false);
        }
        let mode = match (center, spacing) {
            (true, None) => "Center".to_string(),
            (false, None) => "Gap".to_string(),
            (true, Some(s)) => format!("Center, spacing {}", num(s)),
            (false, Some(s)) => format!("Gap, spacing {}", num(s)),
        };
        let moved = moves.len();
        self.curve_tool_end(
            format!("Distributed {units} item(s) along {axis} ({mode}; moved {moved})"),
            moved > 0,
        )
    }

    /// MergeCrv (#1211): two curves that meet with one tangent as one curve
    /// (`narwhal_pure_core::merge_curves`) on the first curve's layer, in place of them
    /// unless `delete_input` is off, as ONE Undo record.
    fn merge_curves(&mut self, ids: &[hd::Id], r: &Running) -> Changed {
        let delete_input = r.delete_input;
        let options = narwhal_pure_core::merge_curves::Options {
            tolerance: r.tolerance,
            corners: r.roundness == 0.0,
        };
        let count = ids.len();
        let merged = self.merged_curve(ids, &options).and_then(|c| {
            let names: Vec<String> = ids.iter().filter_map(|i| self.display_name(*i)).collect();
            let remove: &[String] = if delete_input { &names } else { &[] };
            self.add_curve_exact("MergeCrv", remove, c, self.layer_id_of(ids[0]))
        });
        match merged {
            Ok(name) => {
                let kept = if delete_input { "" } else { "; inputs kept" };
                self.curve_tool_end(
                    format!("MergeCrv: merged {count} curves into {name}{kept}"),
                    true,
                )
            }
            Err(e) => self.curve_tool_end(format!("MergeCrv: {e}; nothing changed"), false),
        }
    }

    fn merged_curve(
        &self,
        ids: &[hd::Id],
        options: &narwhal_pure_core::merge_curves::Options,
    ) -> Result<NurbsCurve, String> {
        use narwhal_pure_core::merge_curves::{merge_all, Curve, Refused};
        let shown = narwhal_pure_core::coords_message::py_format_g;
        if ids.len() < 2 {
            return Err("select at least two curves".into());
        }
        if ids.iter().enumerate().any(|(k, i)| ids[..k].contains(i)) {
            return Err("select different curves".into());
        }
        let read = |id: &hd::Id| match self.geometry_of(*id) {
            Some(Geometry::Curve(c)) => Ok(Curve {
                order: c.order,
                knots: c.knots,
                cvs: c.cvs,
                rational: c.rational,
            }),
            _ => Err(format!("'{}' is not a curve", self.label_of(*id))),
        };
        let curves = ids.iter().map(read).collect::<Result<Vec<_>, _>>()?;
        let c = merge_all(&curves, options).map_err(|e| match e {
            Refused::Invalid => "a curve has invalid data".to_string(),
            Refused::Closed => "a closed curve has no end to merge at".to_string(),
            Refused::Apart(d) => {
                format!(
                    "the curves do not meet; their nearest ends are {} apart",
                    shown(d)
                )
            }
            Refused::Corner(d) => {
                format!(
                    "the curves meet at a corner of {} degrees (rounding a corner with \
                     Roundness above 0 is not implemented yet; Roundness=0 joins it as it is)",
                    shown(d)
                )
            }
        })?;
        Ok(NurbsCurve {
            order: c.order,
            knots: c.knots,
            cvs: c.cvs,
            rational: c.rational,
        })
    }

    /// JoinCopy (Python JoinCopyCmd): Join, keeping the inputs.
    fn join_copy(&mut self, ids: &[hd::Id], disjoint: bool) -> Changed {
        if ids.len() >= 2 {
            if let Some((msg, changed)) = self.join_copy_meshes(ids, disjoint) {
                return self.curve_tool_end(msg, changed);
            }
        }
        let names: Vec<String> = ids.iter().filter_map(|id| self.display_name(*id)).collect();
        let msg = if names.len() < 2 {
            "JoinCopy: select at least two objects to join".to_string()
        } else {
            match self.join_as(names, "JoinCopy", true) {
                Ok((m, _)) => m,
                Err(e) => e,
            }
        };
        let changed = msg.starts_with("Joined copies of");
        self.curve_tool_end(msg, changed)
    }
}

impl App {
    /// SelControlPointRegion (#1935) with nothing preselected: the curve or surface.
    fn cp_region_begin(&mut self, ids: &[hd::Id]) -> Changed {
        self.scene.selected.clear();
        let [id] = ids else {
            return self.curve_tool_say(
                "SelControlPointRegion: select one curve or surface".into(),
                false,
            );
        };
        if let Err(e) = self.cp_region_object(&id.0) {
            let name = self.label_of(*id);
            return self.curve_tool_say(format!("SelControlPointRegion: '{name}': {e}"), false);
        }
        self.crv_tool.as_mut().expect("running").first = Some(*id);
        self.ask_curve_tool();
        quiet()
    }

    /// A corner of the region; the second one selects.
    fn cp_region_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let Some(id) = r.first else {
            return quiet();
        };
        r.points.push(q);
        if r.points.len() < 2 {
            self.ask_curve_tool();
            return quiet();
        }
        let (a, b) = (r.points[0], r.points[1]);
        let said = self.sel_cp_region_points(id.0, a, b);
        self.curve_tool_end(said, false)
    }
}

#[cfg(test)]
impl Running {
    pub(super) fn sdc_edge_name(&self) -> Option<&'static str> {
        self.sdc.edge_name()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
            || a.prompts_seen.iter().any(|l| l.starts_with(line))
    }

    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    #[test]
    fn every_tool_is_host_run() {
        for n in names() {
            assert!(super::super::HOST_RUN_COMMANDS.contains(&n), "{n}");
        }
    }

    #[test]
    fn num_is_python_10g() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(-0.0), "0");
        assert_eq!(num(2.5), "2.5");
        assert_eq!(num(1.0 / 3.0), "0.3333333333");
        assert_eq!(num(1e-7), "1e-07");
        assert_eq!(num(12345678901.0), "1.23456789e+10");
    }

    #[test]
    fn points_and_lines_like_python() {
        let mut a = app();
        typed(&mut a, "Points\n");
        assert!(said(&a, "Location of point object ( Undo ):"));
        typed(&mut a, "1,2,3\n4,5,6\nUndo\n7,8,9\n");
        assert!(said(&a, "Points: removed the last point (1 left)"));
        assert!(said(
            &a,
            "Location of point object. Press Enter when done ( Undo ):"
        ));
        typed(&mut a, "\n");
        assert!(said(&a, "Created 2 point objects"));
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(
            a.scene.doc.objects[1].geometry,
            Geometry::Point([7.0, 8.0, 9.0])
        );
        // One Undo removes both.
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 0);

        // Each pick is in the document at once; Esc keeps them, still ONE Undo record.
        typed(&mut a, "Points\n1,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "2,0,0\n3,0,0\n4,0,0\n");
        let fourth = a.label_of(hd::Id(a.scene.doc.objects[3].id));
        typed(&mut a, "Undo\n5,0,0\n");
        // The new pick has its own name, not the undone point's.
        assert_ne!(a.label_of(hd::Id(a.scene.doc.objects[3].id)), fourth);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
        a.curve_tool_escape();
        assert!(said(&a, "Created 3 point objects"));
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.doc.objects.len(), 3);
        assert_eq!(
            a.scene.doc.objects[1].geometry,
            Geometry::Point([2.0, 0.0, 0.0])
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 0);

        // Esc keeps the placed points, as one Undo record.
        typed(&mut a, "Points\n1,1,0\n2,2,0\n");
        a.curve_tool_escape();
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(
            a.scene.doc.objects[1].geometry,
            Geometry::Point([2.0, 2.0, 0.0])
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 0);
        // Esc with nothing placed still cancels.
        typed(&mut a, "Points\n");
        a.curve_tool_escape();
        assert!(said(&a, "Points cancelled"));
        assert_eq!(a.scene.doc.objects.len(), 0);

        typed(&mut a, "Lines\n0,0,0\n");
        assert!(said(&a, "End of line ( Undo ):"));
        typed(&mut a, "4,0,0\n4,3,0\n");
        assert!(said(
            &a,
            "End of line. Press Enter when done ( Close  Undo ):"
        ));
        typed(&mut a, "Close\n");
        assert!(said(&a, "Created 3 line object(s), closed"));
        assert_eq!(a.scene.doc.objects.len(), 3);
        let c = curve(&a, 2);
        assert_eq!(c.order, 2);
        assert_eq!(&c.cvs[4..7], &[0.0, 0.0, 0.0]);
        typed(&mut a, "Lines\n1,1,1\n\n");
        assert!(said(&a, "Lines: need at least 2 points"));
    }

    #[test]
    fn evaluate_pt_dot_gating_persistence_and_draw() {
        let mut a = app();
        typed(&mut a, "EvaluatePt\nStyle\nCoordinateSystem\n");
        assert!(said(&a, "Unknown command: Style"));
        assert!(said(&a, "Unknown command: CoordinateSystem"));
        typed(&mut a, "Label=On\nStyle=Leader\nStyle=Dot\nw1,2,3\n");
        assert!(said(&a, "1 text dot added to selection."));
        assert_eq!(a.scene.selected, [0]);
        a.sync();
        assert!(a.hud.marks.labels.iter().any(|l| l.2 == "1,2,3"));
        typed(&mut a, "CoordinateSystem\n\nEvaluatePt\n");
        // X points north, Y west: (1,2,3) projects to (2,-1,3).
        a.scene.camera_mut().cplane = [[0.; 3], [0., 1., 0.], [-1., 0., 0.], [0., 0., 1.]];
        typed(&mut a, "w1,2,3\n");
        assert!(said(
            &a,
            "Point in world coordinates = 1,2,3    CPlane coordinates = 2,-1,3"
        ));
        assert_eq!(a.scene.doc.objects.len(), 2);
        let k = a.scene.selected[0] as usize;
        let Geometry::Annotation { text, .. } = &a.scene.doc.objects[k].geometry else {
            panic!("expected a dot");
        };
        assert_eq!(
            text.as_ref().unwrap(),
            &([1., 2., 3.], "2,-1,3".to_string())
        );
        typed(&mut a, "Label=Off\n4,5,6\n\nUndo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn evaluate_pt_world_and_cplane() {
        let mut a = app();
        typed(&mut a, "EvaluatePt\n");
        assert!(said(
            &a,
            "Point to evaluate. Press Enter when done ( Label=Off ):"
        ));
        typed(&mut a, "1.5,-2,3\n");
        assert!(said(
            &a,
            "Point in world coordinates = 1.5,-2,3    CPlane coordinates = 1.5,-2,3"
        ));
        assert_eq!(a.scene.doc.objects.len(), 0, "no label unless asked");
        // NEW Label: a leader per point carrying the coordinates; ONE Undo each.
        typed(&mut a, "Label\n");
        assert!(said(
            &a,
            "Point to evaluate. Press Enter when done ( Label=On  Style=Dot  CoordinateSystem=World ):"
        ));
        typed(&mut a, "Style\n");
        assert!(said(
            &a,
            "Point to evaluate. Press Enter when done ( Label=On  Style=Leader"
        ));
        typed(&mut a, "4,5,6\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(said(&a, "1 leader added to selection."));
        let au = a.history.authority.as_ref().unwrap();
        let id = au.doc.objects().next().expect("leader").id;
        let info = au.doc.annotation_info(id).expect("an annotation");
        assert_eq!(info.text, "4,5,6");
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 0);
    }

    #[test]
    fn close_crv_moves_or_adds_like_python() {
        let mut a = app();
        // B28/7: the default Tolerance is the document tolerance, not 0 -- a gap of 0.1
        // is wider than it, so it gets a line; only Tolerance=0 always moves endpoints.
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n0,0.1,0\n\n");
        a.scene.selected = vec![0];
        a.sync();
        let tol = a.model_tolerance();
        assert!(tol > 0.0 && tol < 0.1);
        typed(&mut a, "CloseCrv\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Closed 1 by adding segments."), "{t}");
        typed(&mut a, "Undo\n");
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "CloseCrv\n");
        assert!(
            said(
                &a,
                &format!(
                    "Select open curves to close ( CloseWideGapsWithLine=Yes  Tolerance={} ):",
                    narwhal_pure_core::coords_message::py_format_g(tol)
                )
            ),
            "{}",
            a.hud.cmd.transcript().join("\n")
        );
        let mut a = app();
        // An open 4-point polyline (gap 0.1) and a 3-point one.
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n0,0.1,0\n\n");
        typed(&mut a, "Polyline\n10,0,0\n14,0,0\n14,3,0\n\n");
        typed(&mut a, "Circle\n0,0,5\n2\n");
        let n = a.scene.doc.objects.len();
        assert_eq!(n, 3);
        // Tolerance=0: every open curve is closed by moving endpoints (MEASURED help).
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(
            &mut a,
            &format!("CloseCrv\nTolerance=0\n{}\n", ids.join(" ")),
        );
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(
                &a,
                "Closed 1 by adding segments and 1 by moving endpoints and 1 already closed."
            ),
            "{t}"
        );
        // The moved curve is closed exactly at its start; the 3-point one became a
        // closed 4-CV polyline (named Curve<n>, on its layer).
        let moved = a
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(c.clone()),
                _ => None,
            })
            .filter(is_closed)
            .count();
        assert_eq!(moved, 3, "{t}");
        typed(&mut a, "Undo\n");
        let open = a
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| matches!(&o.geometry, Geometry::Curve(c) if !is_closed(c)))
            .count();
        assert_eq!(open, 2, "one Undo restores both");

        // Tolerance > gap 0.1 and CloseWideGapsWithLine=No: the wide one stays open.
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "CloseCrv\n");
        assert!(said(
            &a,
            &format!(
                "Select open curves to close ( CloseWideGapsWithLine=Yes  Tolerance={} ):",
                narwhal_pure_core::coords_message::py_format_g(a.model_tolerance())
            )
        ));
        typed(&mut a, "CloseWideGapsWithLine=No\nTolerance=0.01\n");
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(&mut a, &format!("{}\n", ids[..2].join(" ")));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(&a, "CloseCrv: no open curves closed (2 left open)"),
            "{t}"
        );
    }

    #[test]
    fn insert_knot_keeps_the_shape() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let before = curve(&a, 0);
        let n0 = nurbs(&before).unwrap();
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "InsertKnot\n");
        assert!(said(
            &a,
            "Point on curve to add knot. Press Enter when done ( Undo  Automatic  Midpoints=No  Symmetrical=No ):"
        ));
        typed(&mut a, "1,-3,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(": knot inserted at "), "{t}");
        let after = curve(&a, 0);
        assert_eq!(after.cvs.len() / 4, 10, "{t}");
        let n1 = nurbs(&after).unwrap();
        for i in 0..=40 {
            let s = i as f64 / 40.0;
            let (t0, t1) = n0.domain();
            let p = n0.point(t0 + (t1 - t0) * s);
            let q = n1.point(t0 + (t1 - t0) * s);
            assert!(dist(p, q) < 1e-12, "shape changed at {s}");
        }
        typed(&mut a, "Automatic\n");
        assert!(said(&a, "Point on curve to add knot"));
        assert!(curve(&a, 0).cvs.len() / 4 > 10);
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0).cvs.len() / 4, 10, "one Undo per insertion");
    }

    /// InsertKnot: a typed parameter puts the knot there; `Undo` takes back the last
    /// insertion and the command keeps running.
    #[test]
    fn insert_knot_takes_a_typed_parameter_and_undo() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let before = curve(&a, 0);
        let (t0, t1) = nurbs(&before).unwrap().domain();
        let id = a.scene.doc.objects[0].id_string();
        let mid = (t0 + t1) / 2.0;
        typed(&mut a, &format!("InsertKnot\n{id}\n{mid}\n"));
        let after = curve(&a, 0);
        assert_eq!(after.cvs.len() / 4, 3, "{:?}", a.hud.cmd.transcript());
        assert!(after.knots.contains(&mid), "{:?}", after.knots);
        let quarter = t0 + (t1 - t0) / 4.0;
        typed(&mut a, &format!("{quarter}\n"));
        assert_eq!(curve(&a, 0).cvs.len() / 4, 4);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), after, "the last knot only");
        assert!(a.crv_tool.is_some(), "still running");
        assert!(said(&a, "InsertKnot: last knot undone (1 left)"));
        typed(&mut a, &format!("{}\n", t1 + 1.0));
        assert!(said(
            &a,
            &format!(
                "InsertKnot: parameter {} is not inside the curve's domain",
                narwhal_pure_core::coords_message::py_format_g(t1 + 1.0)
            )
        ));
        typed(&mut a, "Undo\nUndo\n");
        assert_eq!(curve(&a, 0), before);
        assert!(said(&a, "InsertKnot: nothing to undo"));
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
    }

    /// InsertControlPoint (#1290): one control point more, the same shape, and one Undo
    /// brings back the exact original.
    #[test]
    fn insert_control_point_keeps_the_shape_and_one_undo_restores_it() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n\n");
        let before = curve(&a, 0);
        assert_eq!((before.order, before.cvs.len() / 4), (4, 4));
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, "InsertControlPoint\nChangeShape=No\n");
        assert!(said(
            &a,
            "Select curve for control point insertion ( ChangeShape=No ):"
        ));
        typed(&mut a, &format!("{id}\n"));
        assert!(said(
            &a,
            "Point on curve to add control point. Press Enter when done ( ChangeShape=No ):"
        ));
        typed(&mut a, "3,4.5,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(": control point inserted at "), "{t}");
        assert!(t.contains("; 5 control points"), "{t}");
        let after = curve(&a, 0);
        // By hand: the middle of the arch splits each leg of its polygon in half.
        let want = [[0., 0.], [0., 3.], [3., 6.], [6., 3.], [6., 0.]];
        assert_eq!(after.cvs.len() / 4, want.len(), "{t}");
        for (cv, p) in after.cvs.chunks(4).zip(want) {
            assert!(
                dist([cv[0], cv[1], cv[2]], [p[0], p[1], 0.]) < 1e-6,
                "{cv:?}"
            );
        }
        let (n0, n1) = (nurbs(&before).unwrap(), nurbs(&after).unwrap());
        assert_eq!(n0.domain(), n1.domain());
        let (t0, t1) = n0.domain();
        for i in 0..200 {
            let s = t0 + (t1 - t0) * f64::from(i) / 199.0;
            assert!(
                dist(n0.point(s), n1.point(s)) < 1e-9,
                "shape changed at {s}"
            );
        }
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before, "one Undo, the exact original");
    }

    /// Off the curve, beyond its ends, at an end and at a corner: each is named, nothing
    /// changes, and the command goes on.
    #[test]
    fn insert_control_point_refuses_points_that_cannot_take_one() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n6,0,0\n6,6,0\n\n");
        let before = curve(&a, 0);
        let id = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("InsertControlPoint\nChangeShape=No\n{id}\n"),
        );
        for (point, message) in [
            ("3,0.1,0", "InsertControlPoint: that point is not on '"),
            ("-1,0,0", "InsertControlPoint: that point is not on '"),
            ("0,0,0", "a control point cannot go at the end of the curve"),
            ("6,0,0", "already passes through a control point at "),
        ] {
            let seen = a.hud.cmd.transcript().len();
            typed(&mut a, &format!("{point}\n"));
            let t = a.hud.cmd.transcript()[seen..].join("\n");
            assert!(t.contains(message), "{point}: {t}");
            assert!(t.contains("nothing changed"), "{point}: {t}");
            assert_eq!(curve(&a, 0), before, "{point}");
            assert!(a.crv_tool.is_some(), "{point}: the command goes on");
        }
        typed(&mut a, "3,0,0\n");
        assert_eq!(curve(&a, 0).cvs.len(), before.cvs.len() + 4);
    }

    #[test]
    fn insert_control_point_refuses_an_object_that_is_not_a_curve() {
        let mut a = app();
        typed(&mut a, "Point\n1,2,0\n");
        let id = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("InsertControlPoint\nChangeShape=No\n{id}\n1,2,0\n"),
        );
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("is not a curve; nothing changed"), "{t}");
        assert!(a.crv_tool.is_none());
    }

    /// A click takes the point of the curve under the cursor, also for a curve above the
    /// construction plane; a click away from the curve is refused.
    #[test]
    fn insert_control_point_click_takes_the_curve_under_the_cursor() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,3\n8,2,5\n");
        let before = curve(&a, 0);
        let id = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("InsertControlPoint\nChangeShape=No\n{id}\n"),
        );
        // 0.3 along: between the samples of the first search.
        let at = [2.4, 0.6, 3.6];
        let (x, y) = crate::snap::project(a.scene.camera(), at).unwrap();
        a.click(x, y + 40.0);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("that point is not on '"), "{t}");
        assert_eq!(curve(&a, 0), before);
        a.click(x, y);
        let after = curve(&a, 0);
        assert_eq!(after.cvs.len() / 4, 3, "{:?}", a.hud.cmd.transcript());
        let cv = &after.cvs[4..8];
        assert!(dist([cv[0], cv[1], cv[2]], at) < 1e-6, "{cv:?}");
    }

    /// RemoveKnot (#1208): a knot put in by InsertKnot comes out again and gives back the
    /// original control points; Undo returns the knot.
    #[test]
    fn remove_knot_takes_an_inserted_knot_out_again() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n\n");
        let first = curve(&a, 0);
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("InsertKnot\n{id}\n3,4.5,0\n3,4.5,0\n\n"));
        let held = |c: &NurbsCurve| c.knots.len() - first.knots.len();
        let twice = curve(&a, 0);
        assert_eq!(held(&twice), 2, "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "RemoveKnot\n");
        assert!(said(&a, "Select curve or surface for knot removal:"));
        typed(&mut a, &format!("{id}\n"));
        assert!(said(
            &a,
            "Point on curve near the knot to remove. Press Enter when done:"
        ));
        typed(&mut a, "3,4.5,0\n");
        let once = curve(&a, 0);
        assert_eq!(held(&once), 1, "one knot at a time");
        assert_eq!(once.cvs.len(), twice.cvs.len() - 4);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("; 5 control points"), "{t}");
        typed(&mut a, "3,4.5,0\n");
        let back = curve(&a, 0);
        assert_eq!(back.knots, first.knots);
        assert!(
            back.cvs
                .iter()
                .zip(&first.cvs)
                .all(|(x, y)| (x - y).abs() < 1e-9),
            "{back:?}"
        );
        // Nothing is left to remove, which ends the command.
        typed(&mut a, "3,4.5,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("has no knot between its ends"), "{t}");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), once, "one Undo record per knot");
    }

    /// The corner of a polyline is needed: refused with the distance, and the curve stays.
    /// A straight join next to it is not needed, and the picked one goes.
    #[test]
    fn remove_knot_refuses_a_knot_the_curve_needs() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n3,0,0\n6,0,0\n6,6,0\n\n");
        let before = curve(&a, 0);
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("RemoveKnot\n{id}\n6,1,0\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("RemoveKnot: without the knot at "), "{t}");
        assert!(
            t.contains("more than the tolerance 0.01; nothing changed"),
            "{t}"
        );
        assert_eq!(curve(&a, 0), before);
        assert!(a.crv_tool.is_some(), "the command goes on");
        typed(&mut a, "2,0,0\n");
        let after = curve(&a, 0);
        assert_eq!(after.cvs.len() / 4, 3, "{:?}", a.hud.cmd.transcript());
        assert_eq!(after.cvs[4..7], [6.0, 0.0, 0.0]);
    }

    /// A click takes the knot drawn nearest to it, also for a curve above the construction
    /// plane.
    #[test]
    fn remove_knot_click_takes_the_nearest_knot_on_screen() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,9\n2,0,9\n4,0,9\n6,0,9\n8,0,9\n\n");
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("RemoveKnot\n{id}\n"));
        let (x, y) = crate::snap::project(a.scene.camera(), [4.2, 0.0, 9.0]).unwrap();
        a.click(x, y);
        let xs: Vec<f64> = curve(&a, 0).cvs.chunks(4).map(|c| c[0]).collect();
        assert_eq!(xs, [0.0, 2.0, 6.0, 8.0], "{:?}", a.hud.cmd.transcript());
    }

    #[test]
    fn remove_knot_refuses_an_object_that_is_not_a_curve() {
        let mut a = app();
        typed(&mut a, "Point\n1,2,0\n");
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("RemoveKnot\n{id}\n1,2,0\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("is not a curve; nothing changed"), "{t}");
        assert!(a.crv_tool.is_none());
    }

    /// InsertKink (#1209): a smooth cubic arch gets a control point of its own where it was
    /// picked, keeps its shape, and one Undo brings back the exact original.
    #[test]
    fn insert_kink_keeps_the_shape_and_one_undo_restores_it() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n\n");
        let before = curve(&a, 0);
        assert_eq!((before.order, before.cvs.len() / 4), (4, 4));
        let id = a.scene.doc.objects[0].id_string();

        typed(&mut a, "InsertKink\n");
        assert!(said(&a, "Select curve for kink insertion:"));
        typed(&mut a, &format!("{id}\n"));
        assert!(said(
            &a,
            "Point on curve to add kink. Press Enter when done:"
        ));
        // The arch's middle, by hand: (0 + 3 * 6 + 3 * 6 + 0) / 8 = 4.5 high.
        typed(&mut a, "3,4.5,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(": kink inserted at "), "{t}");
        let after = curve(&a, 0);
        let want = [[0., 3.], [1.5, 4.5], [3., 4.5], [4.5, 4.5], [6., 3.]];
        assert_eq!(after.cvs.len() / 4, 7, "{t}");
        for (k, p) in want.iter().enumerate() {
            let cv = &after.cvs[4 * (k + 1)..4 * (k + 2)];
            assert!(
                dist([cv[0], cv[1], cv[2]], [p[0], p[1], 0.]) < 1e-6,
                "{cv:?}"
            );
        }
        let (n0, n1) = (nurbs(&before).unwrap(), nurbs(&after).unwrap());
        assert_eq!(n0.domain(), n1.domain());
        let (t0, t1) = n0.domain();
        let inner = |k: &&f64| **k > t0 && **k < t1;
        let kink: Vec<f64> = after.knots.iter().filter(inner).copied().collect();
        assert_eq!(kink, [kink[0]; 3], "multiplicity is the degree");
        for i in 0..=100 {
            let s = t0 + (t1 - t0) * f64::from(i) / 100.0;
            assert!(
                dist(n0.point(s), n1.point(s)) < 1e-9,
                "shape changed at {s}"
            );
        }

        // The loop goes on: the same point is a kink now, and an end takes none.
        typed(&mut a, "3,4.5,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(": already sharp at "), "{t}");
        typed(&mut a, "0,-1,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("a kink cannot go at the end of the curve"),
            "{t}"
        );
        assert_eq!(curve(&a, 0), after, "neither changed the curve");
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());

        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before, "one Undo, the exact original");
    }

    /// Tab on the whole name starts InsertKink, not its catalog neighbour InsertKnot.
    #[test]
    fn tab_on_insert_kink_does_not_start_insert_knot() {
        let mut a = app();
        typed(&mut a, "insertkink\t");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "> InsertKink"), "{t}");
        assert!(!t.contains("InsertKnot"), "{t}");
    }

    #[test]
    fn insert_kink_refuses_an_object_that_is_not_a_curve() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, "Point\n1,2,0\n");
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("InsertKink\n{id}\n1,2,0\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("is not a curve; nothing changed"), "{t}");
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    fn needs_opennurbs() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
    }

    /// ExtractSubCrv (#1206): the middle third of a line, picked beside it, is a new line on
    /// the same layer. The line itself stays, and one Undo removes only the part.
    #[test]
    fn extract_sub_crv_adds_the_middle_third_of_a_line_in_one_undo() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n9,3,-6\n");
        let whole = curve(&a, 0);
        let line = hd::Id(a.scene.doc.objects[0].id);
        let au = a.history.authority.as_mut().unwrap();
        let settings = au.doc.layers()[0].clone();
        let mut tx = au.doc.begin("Layer");
        let layer = tx.add_layer_path("Other", &settings).unwrap();
        tx.commit();
        au.set_properties(&[line], None, Some(layer)).unwrap();
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, "ExtractSubCrv\n");
        assert!(said(&a, "Select curve to extract a part from"));
        typed(&mut a, &format!("{id}\n"));
        assert!(said(&a, "Start of the part."));
        // (3, 1, -2) and (6, 2, -4), each moved square to the line.
        typed(&mut a, "2,4,-2\n");
        assert!(said(&a, "End of the part."));
        typed(&mut a, "7,-1,-4\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(a.crv_tool.is_none(), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 2, "{t}");
        assert_eq!(curve(&a, 0), whole, "the line stays");
        let part = curve(&a, 1);
        assert_eq!((part.order, part.cvs.len() / 4), (2, 2));
        for (cv, want) in part.cvs.chunks(4).zip([[3., 1., -2.], [6., 2., -4.]]) {
            assert!(dist([cv[0], cv[1], cv[2]], want) < 1e-9, "{cv:?}");
        }
        let new = hd::Id(a.scene.doc.objects[1].id);
        assert_eq!(a.layer_id_of(new), Some(layer), "not the current layer");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(curve(&a, 0), whole);
    }

    /// ExtractSubCrv Copy=No: the line loses its middle third (two pieces remain, the
    /// first keeping its id) and the part exists once, in one Undo; Join=Yes and
    /// OutputLayer=Current are refused by name.
    #[test]
    fn extract_sub_crv_copy_no_takes_the_part_out_and_refuses_unbuilt_options() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n9,0,0\n");
        let whole = curve(&a, 0);
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, "ExtractSubCrv\nJoin=Yes\n");
        assert!(said(&a, "ExtractSubCrv: Join=Yes is not implemented yet"));
        typed(&mut a, "OutputLayer=Current\n");
        assert!(said(
            &a,
            "ExtractSubCrv: OutputLayer=Current is not implemented yet"
        ));
        typed(&mut a, &format!("Copy=No\n{id}\n3,1,0\n6,1,0\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(a.crv_tool.is_none(), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 3, "{t}");
        let ends = |c: &NurbsCurve| {
            let n = c.cvs.len();
            (c.cvs[0] / c.cvs[3], c.cvs[n - 4] / c.cvs[n - 1])
        };
        let mut got: Vec<(f64, f64)> = (0..3).map(|k| ends(&curve(&a, k))).collect();
        got.sort_by(|p, q| p.0.total_cmp(&q.0));
        let r = |v: f64| (v * 1e9).round() / 1e9;
        let got: Vec<(f64, f64)> = got.into_iter().map(|(p, q)| (r(p), r(q))).collect();
        assert_eq!(got, vec![(0., 3.), (3., 6.), (6., 9.)], "{t}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(curve(&a, 0), whole);
    }

    /// DeleteSubCrv (#91): the middle of a line is removed; the line is replaced by the two
    /// exact pieces before and after it, the first keeping the line's id, in one Undo.
    #[test]
    fn delete_sub_crv_leaves_both_ends_of_a_line_and_one_undo_restores_it() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n9,0,0\n");
        let whole = curve(&a, 0);
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, "DeleteSubCrv\n");
        assert!(said(&a, "Select curve to delete a part from:"));
        typed(&mut a, &format!("{id}\n"));
        assert!(said(&a, "Start of the deletion."));
        typed(&mut a, "6,1,0\n");
        assert!(said(&a, "End of the deletion."));
        typed(&mut a, "3,-1,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(a.crv_tool.is_none(), "{t}");
        assert!(t.contains("deleted a part; 2 piece(s) left"), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 2, "{t}");
        assert_eq!(
            a.scene.doc.objects[0].id_string(),
            id,
            "the first piece keeps the id"
        );
        let ends = |c: &NurbsCurve| {
            let n = nurbs(c).unwrap();
            let (t0, t1) = n.domain();
            (n.point(t0), n.point(t1))
        };
        let mut got: Vec<(P3, P3)> = (0..2).map(|k| ends(&curve(&a, k))).collect();
        got.sort_by(|p, q| p.0[0].total_cmp(&q.0[0]));
        for ((s, e), (ws, we)) in got
            .into_iter()
            .zip([([0., 0., 0.], [3., 0., 0.]), ([6., 0., 0.], [9., 0., 0.])])
        {
            assert!(dist(s, ws) < 1e-9 && dist(e, we) < 1e-9, "{s:?} {e:?}");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(curve(&a, 0), whole);
    }

    /// DeleteSubCrv on a circle removes the part in the circle's direction from the start
    /// to a typed length, and the rest is one closed-curve piece.
    #[test]
    fn delete_sub_crv_takes_a_typed_length_on_a_circle() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let id = a.scene.doc.objects[0].id_string();
        let whole = narwhal_pure_core::arclength::nurbs_curve_length(
            curve(&a, 0).order,
            &curve(&a, 0).knots,
            &curve(&a, 0).cvs,
            true,
        )
        .unwrap();
        typed(&mut a, &format!("DeleteSubCrv\n{id}\n0,9,0\n0\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("the length must be more than 0"),
            "asked again: {t}"
        );
        assert!(a.crv_tool.is_some());
        typed(&mut a, &format!("{}\n", whole / 4.0));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("deleted a part; 1 piece(s) left"), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 1);
        let left = curve(&a, 0);
        let length = narwhal_pure_core::arclength::nurbs_curve_length(
            left.order,
            &left.knots,
            &left.cvs,
            true,
        )
        .unwrap();
        assert!((length - 0.75 * whole).abs() < 1e-6, "{length} of {whole}");
        let (s, _) = {
            let n = nurbs(&left).unwrap();
            let (t0, t1) = n.domain();
            (n.point(t0), n.point(t1))
        };
        // A quarter on from (0, 5), whichever way the circle runs, starts on the x axis.
        assert!(
            s[1].abs() < 1e-6 && (s[0].abs() - 5.0).abs() < 1e-6,
            "{s:?}"
        );
    }

    /// The start point of curve `k` and its points at `n + 1` even parameters.
    fn start_and_points(a: &App, k: usize, n: usize) -> (P3, Vec<P3>) {
        let c = curve(a, k);
        let m = nurbs(&c).unwrap();
        let (t0, t1) = m.domain();
        let pts = (0..=n)
            .map(|i| m.point(t0 + (t1 - t0) * i as f64 / n as f64))
            .collect();
        (m.point(t0), pts)
    }

    /// Every point of `pts` lies on curve `k` within 1e-12.
    fn all_on(a: &App, k: usize, pts: &[P3]) {
        let c = curve(a, k);
        let m = nurbs(&c).unwrap();
        for q in pts {
            let t = narwhal_pure_core::nearest::search(&m, *q, true).t;
            assert!(dist(m.point(t), *q) < 1e-12, "{q:?} is off the curve");
        }
    }

    /// CrvSeam (#91): a picked point moves a circle's seam there; Enter replaces the
    /// circle in one Undo record with the same shape, and Undo restores the old seam.
    #[test]
    fn crv_seam_moves_a_circle_seam_exactly_in_one_undo() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let whole = curve(&a, 0);
        let (start, before) = start_and_points(&a, 0, 64);
        assert!(dist(start, [5.0, 0.0, 0.0]) < 1e-9, "{start:?}");
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, "CrvSeam\n");
        assert!(said(&a, "Select closed curves to adjust seam:"));
        typed(&mut a, &format!("{id}\n"));
        assert!(said(&a, "New seam point."));
        assert!(
            !a.curve_tool_wires(None).is_empty(),
            "the seam arrow is drawn"
        );
        typed(&mut a, "-1,7,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("seam moved"), "{t}");
        typed(&mut a, "\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(a.crv_tool.is_none(), "{t}");
        assert!(t.contains("CrvSeam: 1 curve changed"), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(a.scene.doc.objects[0].id_string(), id, "same object");
        let (start, after) = start_and_points(&a, 0, 64);
        let r = (-1.0f64).hypot(7.0);
        let want = [-5.0 / r, 35.0 / r, 0.0];
        assert!(
            dist(start, want) < 1e-9,
            "the seam is at the pick: {start:?}"
        );
        // The same point set: every old point is on the new curve and back.
        all_on(&a, 0, &before);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), whole);
        all_on(&a, 0, &after);
    }

    /// CrvSeam refuses an open curve by name; Flip reverses, Natural puts every curve
    /// back, and Enter with nothing changed changes nothing.
    #[test]
    fn crv_seam_refuses_open_curves_and_natural_undoes_the_session() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n9,0,0\n");
        let line = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("CrvSeam\n{line}\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("is not a closed curve"), "{t}");
        assert!(
            t.contains("CrvSeam: no closed curves; nothing changed"),
            "{t}"
        );
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Circle\n20,0,0\n5\n");
        let whole = curve(&a, 1);
        let id = a.scene.doc.objects[1].id_string();
        typed(&mut a, &format!("CrvSeam\n{id}\n20,5,0\nFlip\nNatural\n\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("direction reversed"), "{t}");
        assert!(
            t.contains("CrvSeam: no seam changed; nothing changed"),
            "{t}"
        );
        assert_eq!(curve(&a, 1), whole);
        // Flip alone keeps the seam point and reverses the direction.
        typed(&mut a, &format!("CrvSeam\n{id}\nFlip\n\n"));
        let c = curve(&a, 1);
        let n = nurbs(&c).unwrap();
        let [p, d] = n.point_and_tangent(n.domain().0);
        assert!(
            dist(p, [25.0, 0.0, 0.0]) < 1e-9 && d[1] < 0.0,
            "{p:?} {d:?}"
        );
    }

    /// CrvSeam Automatic: the second circle's seam goes to its point nearest the first
    /// circle's seam, in the same direction.
    #[test]
    fn crv_seam_automatic_lines_up_the_seams() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        typed(&mut a, "Circle\n0,0,3\n8\n");
        let (c0, c1) = (
            a.scene.doc.objects[0].id_string(),
            a.scene.doc.objects[1].id_string(),
        );
        // Move and flip the second, move the first seam to (0, -5), then align.
        typed(
            &mut a,
            &format!("CrvSeam\n{c0} {c1}\n0,8,3\nFlip\n0,-5,0\nAutomatic\n\n"),
        );
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("CrvSeam: 2 curves changed"), "{t}");
        let (s0, _) = start_and_points(&a, 0, 1);
        let (s1, _) = start_and_points(&a, 1, 1);
        assert!(dist(s0, [0.0, -5.0, 0.0]) < 1e-9, "{s0:?}");
        assert!(dist(s1, [0.0, -8.0, 3.0]) < 1e-9, "{s1:?}");
        let along = |k: usize| {
            let c = curve(&a, k);
            let n = nurbs(&c).unwrap();
            n.point_and_tangent(n.domain().0)[1][0]
        };
        assert!(along(0) > 0.0 && along(1) > 0.0, "the same direction");
    }

    /// On a closed circle the order of the picks chooses the arc; the seam is at (5, 0).
    #[test]
    fn extract_sub_crv_on_a_circle_runs_from_the_first_pick_to_the_second() {
        needs_opennurbs();
        // (picks, a point halfway along the arc between them)
        for (picks, middle, away) in [
            ("0,-9,0\n0,9,0\n", [5., 0.], [-5., 0.]),
            ("0,9,0\n0,-9,0\n", [-5., 0.], [5., 0.]),
        ] {
            let mut a = app();
            typed(&mut a, "Circle\n0,0,0\n5\n");
            let whole = curve(&a, 0);
            let id = a.scene.doc.objects[0].id_string();
            typed(&mut a, &format!("ExtractSubCrv\n{id}\n{picks}"));
            let t = a.hud.cmd.transcript().join("\n");
            assert_eq!(a.scene.doc.objects.len(), 2, "{t}");
            assert_eq!(curve(&a, 0), whole, "the circle stays");
            let part = curve(&a, 1);
            assert_eq!((part.order, part.rational), (whole.order, true));
            let n = nurbs(&part).unwrap();
            let (t0, t1) = n.domain();
            let (mut near, mut far) = (f64::MAX, f64::MAX);
            for i in 0..=200 {
                let p = n.point(t0 + (t1 - t0) * f64::from(i) / 200.0);
                assert!((dist(p, [0.; 3]) - 5.0).abs() < 1e-9, "exact radius {p:?}");
                near = near.min(dist(p, [middle[0], middle[1], 0.]));
                far = far.min(dist(p, [away[0], away[1], 0.]));
            }
            assert!(near < 1e-9 && far > 7.0, "the wrong arc: {near} {far}");
        }
    }

    /// The same point twice, a parameter off the curve and Esc add nothing; the running
    /// command then still takes good typed parameters, in either order on an open curve.
    #[test]
    fn extract_sub_crv_reports_bad_answers_and_changes_nothing() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n\n");
        let whole = curve(&a, 0);
        let (t0, t1) = nurbs(&whole).unwrap().domain();
        let (low, high) = (t0 + 0.25 * (t1 - t0), t0 + 0.75 * (t1 - t0));
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("ExtractSubCrv\n{id}\n{}\n", t1 + 1.0));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(": the parameter must be from "), "{t}");
        assert!(said(&a, "Start of the part."), "asked again");
        typed(&mut a, &format!("{high}\n{high}\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains(": the start and the end are the same point"),
            "{t}"
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, &format!("{low}\n"));
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.doc.objects.len(), 2);
        let part = curve(&a, 1);
        assert_eq!((part.order, part.cvs.len() / 4), (4, 4));
        let (n, m) = (nurbs(&whole).unwrap(), nurbs(&part).unwrap());
        assert_eq!(m.domain(), (low, high));
        for i in 0..=200 {
            let t = low + (high - low) * f64::from(i) / 200.0;
            assert!(dist(n.point(t), m.point(t)) < 1e-9, "moved at {t}");
        }
        typed(&mut a, &format!("ExtractSubCrv\n{id}\n{low}\n"));
        a.curve_tool_escape();
        assert!(said(&a, "ExtractSubCrv cancelled"));
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// Tab on the whole name starts it, a selected curve answers the first step, and an
    /// object that is not a curve is refused.
    #[test]
    fn extract_sub_crv_takes_a_selected_curve_and_refuses_a_point() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n9,0,0\n");
        typed(&mut a, "Point\n1,2,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "extractsubcrv\t");
        assert!(said(&a, "> ExtractSubCrv"));
        assert!(said(&a, "Start of the part."));
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none(), "Enter ends it");
        for start in ["selected", "typed"] {
            a.scene.selected.clear();
            let id = a.scene.doc.objects[1].id_string();
            if start == "selected" {
                a.scene.selected = vec![1];
                typed(&mut a, "ExtractSubCrv\n");
            } else {
                typed(&mut a, &format!("ExtractSubCrv\n{id}\n"));
            }
            let t = a.hud.cmd.transcript();
            let last = t.last().expect("a message");
            assert!(last.contains("is not a curve; nothing changed"), "{t:?}");
            assert!(a.crv_tool.is_none());
        }
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// InsertLineIntoCrv (#1368): the arch of a curve between two picks becomes its chord.
    /// The result is ONE object with the source's id and layer; the kept parts lie on the
    /// source, the middle is on the chord, and one Undo restores the curve.
    #[test]
    fn insert_line_into_crv_keeps_the_ends_and_one_undo_restores() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n\n");
        let whole = curve(&a, 0);
        let n = nurbs(&whole).unwrap();
        let (t0, t1) = n.domain();
        let (low, high) = (t0 + 0.25 * (t1 - t0), t0 + 0.75 * (t1 - t0));
        let (p, q) = (n.point(low), n.point(high));
        let id = a.scene.doc.objects[0].id_string();
        // The later pick first: the order does not matter on an open curve.
        typed(&mut a, &format!("InsertLineIntoCrv\n{id}\n{high}\n{low}\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(a.crv_tool.is_none(), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 1, "{t}");
        assert_eq!(a.scene.doc.objects[0].id_string(), id);
        let out = curve(&a, 0);
        let m = nurbs(&out).unwrap();
        let (u0, u1) = m.domain();
        let samples: Vec<P3> = (0..=4000)
            .map(|i| m.point(u0 + (u1 - u0) * f64::from(i) / 4000.0))
            .collect();
        for s in &samples {
            let on_source = narwhal_pure_core::nearest::search(&n, *s, false);
            let along =
                (0..3).map(|k| (s[k] - p[k]) * (q[k] - p[k])).sum::<f64>() / dist(p, q).powi(2);
            let foot: P3 = std::array::from_fn(|k| p[k] + along * (q[k] - p[k]));
            let on_chord = (0.0..=1.0).contains(&along) && dist(*s, foot) < 1e-9;
            let kept =
                on_source.distance < 1e-9 && !(low + 1e-6..high - 1e-6).contains(&on_source.t);
            assert!(kept || on_chord, "{s:?}");
        }
        for want in [n.point(t0), p, q, n.point(t1)] {
            assert!(
                nurbs(&out).map(|c| narwhal_pure_core::nearest::search(&c, want, false).distance)
                    < Some(1e-9),
                "{want:?} is missing"
            );
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(curve(&a, 0), whole);
    }

    /// On a circle the picked part becomes a chord and the result stays closed. The same
    /// point twice and a point object change nothing.
    #[test]
    fn insert_line_into_crv_on_a_circle_and_its_refusals() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let whole = curve(&a, 0);
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("InsertLineIntoCrv\n{id}\n0,9,0\n0,9,0\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains(": the start and the end are the same point"),
            "{t}"
        );
        assert_eq!(curve(&a, 0), whole);
        assert!(said(&a, "End of the line."), "asked again");
        // From the top to the left side, a quarter turn in the circle's direction.
        typed(&mut a, "-9,0,0\n");
        assert!(a.crv_tool.is_none());
        let out = curve(&a, 0);
        assert!(is_closed(&out));
        let m = nurbs(&out).unwrap();
        let (u0, u1) = m.domain();
        let mut on_chord = 0;
        for i in 0..=2000 {
            let s = m.point(u0 + (u1 - u0) * f64::from(i) / 2000.0);
            if (dist(s, [0.; 3]) - 5.0).abs() < 1e-9 {
                assert!(
                    !(s[0] < -1e-6 && s[1] > 1e-6),
                    "the arc is still there {s:?}"
                );
            } else {
                assert!((s[1] - s[0] - 5.0).abs() < 1e-9, "off the chord {s:?}");
                on_chord += 1;
            }
        }
        assert!(on_chord > 100, "{on_chord}");
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), whole);
        typed(&mut a, "Point\n1,2,0\n");
        a.scene.selected = vec![1];
        typed(&mut a, "insertlineintocrv\t");
        let t = a.hud.cmd.transcript();
        assert!(t.last().unwrap().contains("InsertLineIntoCrv: "), "{t:?}");
        assert!(
            t.last()
                .unwrap()
                .contains("is not a curve; nothing changed"),
            "{t:?}"
        );
        assert!(a.crv_tool.is_none());
    }

    #[test]
    fn match_crv_dir_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        typed(&mut a, "Line\n5,1,0\n0,1,0\n");
        typed(&mut a, "Line\n0,2,0\n5,2,0\n");
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(&mut a, "MatchCrvDir\n");
        assert!(said(&a, "Select curve to match:"));
        typed(&mut a, &format!("{}\n", ids[0]));
        assert!(said(&a, "Select curves to change:"));
        typed(&mut a, &format!("{} {} {}\n", ids[0], ids[1], ids[2]));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(&a, "MatchCrvDir: 1 curve reversed, 1 already matching"),
            "{t}"
        );
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id_string() == ids[1])
            .unwrap();
        assert_eq!(&curve(&a, k).cvs[0..3], &[0.0, 1.0, 0.0]);
    }

    #[test]
    fn join_copy_keeps_inputs() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        typed(&mut a, "Line\n5,0,0\n5,3,0\n");
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "JoinCopy\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Joined copies of 2 curves into 1: "), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 3, "inputs kept");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "JoinCopy\n");
        assert!(said(&a, "JoinCopy: select at least two objects to join"));
    }

    /// Python `nearest_face_radius`: a solid's / surface's face radius through OCCT.
    #[cfg(feature = "exact")]
    #[test]
    fn radius_on_solid_and_surface_faces_is_the_exact_face_radius() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        typed(&mut a, "Box\n10,0,0\n13,2,0\n4\n");
        typed(&mut a, "Sphere\n20,0,0\n1.5\n");
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Radius\n2,0,2.5\n");
        assert!(
            said(&a, "Radius = 2    Diameter = 4"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "0.5,0,5\n");
        assert!(said(&a, "Radius of curvature is infinite."));
        typed(&mut a, "21.5,0,0\n");
        assert!(
            said(&a, "Radius = 1.5    Diameter = 3"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "\n");
        let n = a.scene.doc.objects.len();
        // A box face (a document brep, measured through its exact OCCT form): a plane.
        typed(&mut a, "Diameter\nMarkDiameter=Yes\n13,1,2\n");
        assert!(said(&a, "Radius of curvature is infinite."));
        // MarkDiameter on the cylinder wall: a point and the exact circle through it.
        typed(&mut a, "0,-2,1\n");
        assert!(
            said(&a, "Diameter = 4    Radius = 2 (marked)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), n + 2);
        let c = curve(&a, n + 1);
        let e = nurbs(&c).expect("circle");
        let (t0, t1) = e.domain();
        for i in 0..8 {
            let p = e.point(t0 + (t1 - t0) * i as f64 / 8.0);
            assert!(
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs() < 1e-9
                    && (p[2] - 1.0).abs() < 1e-9,
                "{p:?}"
            );
        }
        typed(&mut a, "\n");
    }

    #[test]
    fn radius_and_diameter_like_python() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Radius\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("Diameter = 4 millimeters\nRadius = 2 millimeters"),
            "{t}"
        );
        assert!(a.crv_tool.is_none());
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Radius\n0,2,0\n\n");
        assert!(said(&a, "Radius = 2    Diameter = 4"));
        // A degree-3 curve through points: the analytic curvature at the pick.
        typed(&mut a, "Line\n10,0,0\n20,0,0\n");
        typed(&mut a, "Diameter\n");
        assert!(said(
            &a,
            "Select point on curve for diameter measurement. Press Enter when done ( SelectCurve  MarkDiameter=No  Units=ModelUnits  SubCrv ):"
        ));
        typed(&mut a, "0,2,0\n");
        assert!(
            said(&a, "Diameter = 4    Radius = 2"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "15,0,0\n");
        assert!(said(&a, "Radius of curvature is infinite."));
        typed(&mut a, "Units=Liter\n");
        assert!(said(
            &a,
            "Diameter: Liter is a volume unit, not a length unit"
        ));
        typed(&mut a, "Units=Centimeter\nMarkDiameter=Yes\n0,-2,0\n");
        assert!(
            said(
                &a,
                "Diameter = 0.4 centimeters    Radius = 0.2 centimeters (marked)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 4, "a point and a circle");
        let Geometry::Point(p) = a.scene.doc.objects[2].geometry else {
            panic!("a point")
        };
        assert!(dist(p, [0.0, -2.0, 0.0]) < 1e-9);
        let c = curve(&a, 3);
        let (r, ctr) = curvature_radius(&c, 0.0);
        assert!((r - 2.0).abs() < 1e-12 && dist(ctr.unwrap(), [0.0; 3]) < 1e-12);
        typed(&mut a, "50,50,0\n");
        assert!(said(
            &a,
            "Diameter: that point is not on a curve or surface (nearest is "
        ));
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none(), "Enter after a report finishes");
    }

    /// MEASURED commands/curvature.htm: the help's command is `Curvature` (menu "Curvature
    /// Circle"), and it takes curves AND surfaces. That command already exists in
    /// command_core (curvature.rs, #978), so typing Curvature must start it, never this
    /// curve-only tool (CurvatureCircle is OURS, a host alias).
    #[test]
    fn curvature_is_the_command_core_tool_not_curvature_circle() {
        let mut a = app();
        typed(&mut a, "Curvature\n");
        assert!(
            a.crv_tool.is_none(),
            "Curvature is not the host CurvatureCircle tool"
        );
        assert!(
            a.prompt()
                .starts_with("Select curve or surface for curvature measurement"),
            "{}",
            a.prompt()
        );
    }

    /// CurvatureCircle (#1849): a circle of radius 7 reports 7; MarkCurvature adds the
    /// point and the exact circle (one Undo step); a line reports an infinite radius and
    /// adds nothing without MarkCurvature; a surface runs the surface curvature tool and marks.
    #[test]
    fn curvature_circle_reports_and_marks_the_exact_circle() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n7\n");
        typed(&mut a, "CurvatureCircle\n");
        assert!(said(
            &a,
            "Select curve for curvature evaluation ( MarkCurvature=No ):"
        ));
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("{id}\n"));
        typed(&mut a, "0,7,0\n");
        assert!(
            said(&a, "Curvature radius = 7"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "nothing marked");
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "MarkCurvature=Yes\n-7,0,0\n");
        assert!(said(&a, "Curvature radius = 7 (marked)"));
        assert_eq!(a.scene.doc.objects.len(), 3, "a point and a circle");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos + 1
        );
        let c = curve(&a, 2);
        assert!(c.rational, "an exact (rational) circle");
        let (r, ctr) = curvature_radius(&c, 0.0);
        assert!((r - 7.0).abs() < 1e-12 && dist(ctr.unwrap(), [0.0; 3]) < 1e-12);
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());

        typed(&mut a, "Line\n10,0,0\n20,0,0\n");
        let n = a.scene.doc.objects.len();
        a.scene.selected = vec![(n - 1) as u32];
        a.sync();
        typed(&mut a, "CurvatureCircle\nMarkCurvature=No\n15,0,0\n\n");
        assert!(said(&a, "Radius of curvature is infinite."));
        assert_eq!(a.scene.doc.objects.len(), n, "a line adds nothing");

        typed(&mut a, "Plane\n30,0,0\n32,2,0\n");
        let plane = a.scene.doc.objects.last().unwrap().id_string();
        a.scene.selected.clear();
        a.sync();
        let n = a.scene.doc.objects.len();
        typed(
            &mut a,
            &format!("CurvatureCircle\nMarkCurvature=Yes\n{plane}\n"),
        );
        assert!(a.crv_tool.is_none(), "the surface tool takes over");
        typed(&mut a, "31,1,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("Gaussian") && t.contains("Mean"), "{t}");
        assert!(a.scene.doc.objects.len() > n, "marked: {t}");
    }

    #[test]
    fn curvature_of_a_free_curve() {
        // y = x^2 as a degree-2 Bezier: curvature at the vertex is 2, radius 1/2.
        let c = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![-1.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0],
            rational: false,
        };
        let (r, ctr) = curvature_radius(&c, 0.5);
        assert!((r - 0.5).abs() < 1e-12, "{r}");
        assert!(dist(ctr.unwrap(), [0.0, 0.5, 0.0]) < 1e-12);
    }

    /// NEW: Distribute along a picked Direction, and Spacing=Distance.
    #[test]
    fn distribute_direction_pick_and_spacing_distance() {
        let start_x = |a: &App, y: f64| {
            let k = a
                .scene
                .doc
                .objects
                .iter()
                .position(|o| matches!(&o.geometry, Geometry::Curve(c) if c.cvs[1] == y))
                .unwrap();
            curve(a, k).cvs[0]
        };
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        typed(&mut a, "Line\n2,1,0\n5,1,0\n");
        typed(&mut a, "Line\n8,2,0\n10,2,0\n");
        a.scene.selected = vec![0, 1, 2];
        a.sync();
        typed(&mut a, "Distribute\nDirection\n");
        assert!(said(&a, "Start of direction:"));
        // A diagonal direction, with a z component the CPlane drops. Along u = (x+y)/sqrt2
        // the middle line's box starts at 2.121 and must start at 2.828: it moves 0.5 in x
        // AND in y (along XAxis it would move 1 in x only).
        typed(&mut a, "1,1,0\n3,3,7\n");
        assert!(
            said(&a, "Distributed 3 item(s) along Direction (Gap; moved 1)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let mid = a
            .scene
            .doc
            .objects
            .iter()
            .find_map(|o| match &o.geometry {
                Geometry::Curve(c) if c.cvs[0] > 1.5 && c.cvs[0] < 7.0 => Some(c.clone()),
                _ => None,
            })
            .unwrap();
        assert!(
            dist([mid.cvs[0], mid.cvs[1], mid.cvs[2]], [2.5, 1.5, 0.0]) < 1e-6,
            "{mid:?}"
        );
        typed(&mut a, "Undo\n");
        assert!((start_x(&a, 1.0) - 2.0).abs() < 1e-12);
        // Spacing=Distance 0.5, Gap along X: the 2nd starts at 1.5, the 3rd at 5.
        a.scene.selected = vec![0, 1, 2];
        a.sync();
        typed(&mut a, "Distribute\nSpacing=Distance\n");
        assert!(said(&a, "Spacing distance:"));
        typed(&mut a, "x\n");
        assert!(said(&a, "Spacing distance: type a number"));
        typed(&mut a, "0.5\n");
        assert!(said(
            &a,
            "Direction ( XAxis  YAxis  ZAxis  Direction  Mode=Gap  Spacing=Distance ):"
        ));
        typed(&mut a, "XAxis\n");
        assert!(said(
            &a,
            "Distributed 3 item(s) along XAxis (Gap, spacing 0.5; moved 2)"
        ));
        // (OCCT's exact bounds carry a 1e-7 gap.)
        assert!((start_x(&a, 1.0) - 1.5).abs() < 1e-6);
        assert!((start_x(&a, 2.0) - 5.0).abs() < 1e-6);
        // One Undo restores both.
        typed(&mut a, "Undo\n");
        assert!((start_x(&a, 2.0) - 8.0).abs() < 1e-12);
        assert!((start_x(&a, 1.0) - 2.0).abs() < 1e-12);
    }

    /// MEASURED in today's app (mouse_qa geom_ptp_dist): circles r=1 at x=20, 23, 40,
    /// SelCrv, Distribute, XAxis -> "Distributed 3 item(s) along XAxis (Gap; moved 1)";
    /// the gap is (41 - 19 - 6) / 2 = 8, so the middle circle's centre lands at x=30.
    #[test]
    fn distribute_circles_like_today() {
        let mut a = app();
        for x in [20, 23, 40] {
            typed(&mut a, &format!("Circle\n{x},0,0\n1\n"));
        }
        typed(&mut a, "SelCrv\nDistribute\nXAxis\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(&a, "Distributed 3 item(s) along XAxis (Gap; moved 1)"),
            "{t}"
        );
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let mut centres: Vec<f64> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| doc.exact_bounds(hd::Id(o.id)).unwrap())
            .map(|b| (b[0] + b[3]) / 2.0)
            .collect();
        centres.sort_by(f64::total_cmp);
        assert_eq!(centres.len(), 3);
        for (c, want) in centres.iter().zip([20.0, 30.0, 40.0]) {
            assert!((c - want).abs() < 1e-9, "{centres:?}");
        }
    }

    #[test]
    fn distribute_gap_along_x() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        typed(&mut a, "Line\n2,1,0\n5,1,0\n");
        typed(&mut a, "Line\n8,2,0\n10,2,0\n");
        a.scene.selected = vec![0, 1, 2];
        a.sync();
        typed(&mut a, "Distribute\n");
        assert!(said(
            &a,
            "Direction ( XAxis  YAxis  ZAxis  Direction  Mode=Gap  Spacing=Automatic ):"
        ));
        typed(&mut a, "XAxis\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(&a, "Distributed 3 item(s) along XAxis (Gap; moved 1)"),
            "{t}"
        );
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| matches!(&o.geometry, Geometry::Curve(c) if c.cvs[1] == 1.0))
            .unwrap();
        let c = curve(&a, k);
        // Gap: (10 - 6) / 2 between the boxes, so the middle line starts at 3.
        assert!(dist([c.cvs[0], c.cvs[1], c.cvs[2]], [3.0, 1.0, 0.0]) < 1e-12);
        // The authoritative document moved too (not only the display).
        let id = hd::Id(a.scene.doc.objects[k].id);
        let b = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .exact_bounds(id)
            .unwrap();
        assert!((b[0] - 3.0).abs() < 1e-6, "{b:?}");
        typed(&mut a, "Undo\n");
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Distribute\nXAxis\n");
        assert!(said(
            &a,
            "Distribute: requires at least 3 objects (groups count as one; got 2)"
        ));
    }

    /// MergeCrv (#1211): two lines in one direction become one line, in one Undo step.
    #[test]
    fn merge_crv_makes_one_line_and_one_undo_restores_both() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,4,0\nLine\n9,12,0\n3,4,0\n");
        let before = [curve(&a, 0), curve(&a, 1)];
        a.scene.selected.clear();
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(&mut a, "MergeCrv\n");
        assert!(said(
            &a,
            &format!(
                "Select curves connected end to end ( Tolerance={}  Roundness=1  DeleteInput=Yes ):",
                narwhal_pure_core::coords_message::py_format_g(a.model_tolerance())
            )
        ));
        typed(&mut a, &format!("{} {}\n", ids[0], ids[1]));
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let c = curve(&a, 0);
        assert_eq!(
            c.cvs,
            [0., 0., 0., 1., 9., 12., 0., 1.],
            "from the first line's start"
        );
        assert_eq!(c.knots[1] - c.knots[0], 15.0);
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Undo\n");
        assert_eq!([curve(&a, 0), curve(&a, 1)], before);
    }

    /// Two selected arcs of one circle become one arc of it; with DeleteInput=No the inputs
    /// stay. The new curve is on the first input's layer.
    #[test]
    fn merge_crv_makes_one_arc_and_can_keep_the_inputs() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let on = |x: f64, y: f64| [5.0 * x, 5.0 * y, 2.0];
        for p in [
            [on(1., 0.), on(half, half), on(0., 1.)],
            [on(0., 1.), on(-half, half), on(-1., 0.)],
        ] {
            let c = crate::geom::arc3(p[0], p[1], p[2]).unwrap();
            a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        }
        a.scene.rebuild();
        a.scene.selected.clear();
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        // Another layer is current when the arcs are merged.
        let authority = a.history.authority.as_mut().unwrap();
        let other = hd::Layer {
            id: hd::Id::new_random(),
            name: "Other".into(),
            ..authority.doc.layers()[0].clone()
        };
        let other = authority.step("Layer", |t| t.add_layer(other)).unwrap();
        authority.set_current_layer(other).unwrap();
        typed(&mut a, "MergeCrv\nDeleteInput=No\n");
        typed(&mut a, &format!("{} {}\n", ids[0], ids[1]));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert!(said(&a, "MergeCrv: merged 2 curves into "));
        let c = curve(&a, 2);
        assert_eq!((c.order, c.cvs.len() / 4), (3, 5));
        let n = nurbs(&c).unwrap();
        let (t0, t1) = n.domain();
        for i in 0..=100 {
            let p = n.point(t0 + (t1 - t0) * f64::from(i) / 100.0);
            assert!((p[0].hypot(p[1]) - 5.0).abs() < 1e-9 && (p[2] - 2.0).abs() < 1e-9);
            assert!(p[1] > -1e-9, "the upper half: {p:?}");
        }
        assert!(dist(n.point(t0), on(1., 0.)) < 1e-9 && dist(n.point(t1), on(-1., 0.)) < 1e-9);
        let layers: Vec<_> = (0..3)
            .map(|k| a.layer_id_of(hd::Id(a.scene.doc.objects[k].id)))
            .collect();
        assert_eq!(layers[2], layers[0]);
        assert_ne!(layers[2], Some(other));
        // Selected first, it runs at once and replaces them.
        typed(&mut a, "Undo\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "MergeCrv\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert!(a.crv_tool.is_none());
    }

    /// MergeCrv: four lines end to end, in any order, with Roundness=0 become one curve
    /// with its corners; Tolerance lets a small gap merge.
    #[test]
    fn merge_crv_merges_a_chain_with_corners_and_a_gap() {
        let mut a = app();
        typed(
            &mut a,
            "Line\n4,0,0\n4,3,0\nLine\n0,0,0\n4,0,0\nLine\n0,3,0\n4,3,0\nLine\n-5,3,0\n0,3,0\n",
        );
        a.scene.selected.clear();
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(
            &mut a,
            &format!("MergeCrv\nRoundness=0\n{}\n", ids.join(" ")),
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert!(said(&a, "MergeCrv: merged 4 curves into "));
        let c = curve(&a, 0);
        assert_eq!((c.order, c.cvs.len() / 4), (2, 4), "{c:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 4);
        // A gap of 0.004: refused at the default tolerance, merged at 0.01.
        let mut b = app();
        typed(&mut b, "Line\n0,0,0\n4,0,0\nLine\n4.004,0,0\n9,0,0\n");
        b.scene.selected.clear();
        let ids: Vec<String> = b.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(
            &mut b,
            &format!("MergeCrv\nTolerance=0.001\n{}\n", ids.join(" ")),
        );
        assert!(said(
            &b,
            "MergeCrv: the curves do not meet; their nearest ends are 0.004 apart"
        ));
        typed(
            &mut b,
            &format!("MergeCrv\nTolerance=0.01\n{}\n", ids.join(" ")),
        );
        assert_eq!(b.scene.doc.objects.len(), 1, "{:?}", b.hud.cmd.transcript());
        let c = curve(&b, 0);
        assert_eq!(c.cvs[..3], [0., 0., 0.]);
        assert_eq!(c.cvs[c.cvs.len() - 4..c.cvs.len() - 1], [9., 0., 0.]);
    }

    #[test]
    fn merge_crv_refuses_corners_gaps_and_other_objects() {
        let mut a = app();
        typed(
            &mut a,
            "Line\n0,0,0\n3,0,0\nLine\n3,0,0\n3,5,0\nLine\n4,0,0\n9,0,0\nPoint\n3,0,0\n",
        );
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        for (pick, message) in [
            (vec![0, 1], "the curves meet at a corner of 90 degrees"),
            (vec![0, 2], "their nearest ends are 1 apart"),
            (vec![0, 3], "is not a curve"),
            (vec![0], "select at least two curves"),
            (vec![0, 0], "select different curves"),
            (vec![0, 1, 2], "the curves meet at a corner of 90 degrees"),
        ] {
            a.scene.selected.clear();
            let names: Vec<&str> = pick.iter().map(|k| ids[*k].as_str()).collect();
            let seen = a.hud.cmd.transcript().len();
            typed(&mut a, &format!("MergeCrv\n{}\n", names.join(" ")));
            let t = a.hud.cmd.transcript()[seen..].join("\n");
            assert!(t.contains(message), "{pick:?}: {t}");
            assert!(t.contains("nothing changed"), "{pick:?}: {t}");
            assert_eq!(a.scene.doc.objects.len(), 4);
            assert!(a.crv_tool.is_none());
        }
    }
}
