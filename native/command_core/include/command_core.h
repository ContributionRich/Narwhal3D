#ifndef NARWHAL_COMMAND_CORE_H
#define NARWHAL_COMMAND_CORE_H
/* Native command sessions, ABI 1 (#203 engine, #205 shared-protocol subset). Shipped
 * inside the application-core library; the production Point command uses it.
 *
 * Every record starts with {version, size}; size must equal sizeof(record) and
 * version NC_ABI_VERSION. Reserved fields must be zero. No call retains a caller
 * pointer, and no panic unwinds across this boundary (a poisoned registry fails
 * closed with NC_FAILED). Any status other than NC_OK leaves the session
 * unchanged; on NC_CAPACITY only prompt_len/message_len are written (required
 * byte counts) and the SAME request may be retried with larger buffers.
 * Text is UTF-8, not NUL-terminated, at most NC_MAX_TEXT bytes, no NUL bytes.
 * Calls are thread-safe; distinct sessions are fully independent. */
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

#define NC_ABI_VERSION 1u
#define NC_MAX_TEXT 4096u
#define NC_SESSION_LIMIT 64u

#define NC_OK 0
#define NC_MALFORMED 1        /* bad record, value, text or incoherent outcome */
#define NC_VERSION_MISMATCH 2
#define NC_CAPACITY 3         /* reply buffers too small; retry same request */
#define NC_STALE 4            /* unknown handle/effect or revision older than observed */
#define NC_BUSY 5             /* an effect is pending: only its outcome is accepted */
#define NC_FAILED 6           /* internal failure; registry fails closed */
#define NC_CLOSED 7           /* session finished; destroy it */
#define NC_DUPLICATE 8        /* request or effect outcome already accepted */
#define NC_OUT_OF_ORDER 9     /* request id below one already accepted */
#define NC_UNSUPPORTED 10     /* valid but unimplemented command/input; nothing changed */
#define NC_LIMIT 11           /* session table full or handle generations exhausted */

#define NC_COMMAND_POINT 1u
#define NC_COMMAND_DELETE 2u  /* #234: objects only; control points stay in the host */
#define NC_COMMAND_HIDE 3u    /* #234: selection set; silent */
#define NC_COMMAND_LOCK 4u    /* #234: selection set; silent */
#define NC_COMMAND_SHOW 5u    /* #234: no steps; every Hidden object */
#define NC_COMMAND_UNLOCK 6u  /* #234: no steps; every Locked object */
#define NC_COMMAND_MOVE 7u    /* #234/#224: set, from, to; Vertical, Normal and SubCrv refusal implemented */
#define NC_COMMAND_LINE 8u    /* #219: start, end, BothSides, Vertical, Angled, FourPoint, Bisector; curve/surface modes are the host's (NC_UNSUPPORTED) */
#define NC_COMMAND_COPY 9u    /* #224: set, from, repeated to; Vertical/InPlace/FromLastPoint/UseLastDistance/UseLastDirection implemented */
#define NC_COMMAND_ROTATE 10u /* #225: set, centre, angle or two reference points; Copy and UseLastCenter native */
#define NC_COMMAND_SCALE 11u  /* #226: set, base, factor or two reference points; Copy, Rigid, Enter factor native */
#define NC_COMMAND_MIRROR 12u /* #227: set, plane start/end, 3Point, Copy, XAxis/YAxis/ZAxis, Object */
#define NC_COMMAND_CIRCLE 13u /* #220: exact circles, size/2Point/3Point/Vertical modes; Deformable/Tangent: host */
#define NC_COMMAND_FILLET_EDGE 24u  /* #232: every option native; the host answers geometry queries with NC_BEVEL_OP_* */
#define NC_COMMAND_CHAMFER_EDGE 25u /* #232: as FILLET_EDGE, one distance per edge */
#define NC_COMMAND_BOX 14u    /* #487: corner, other corner or length/width, height; #221: Diagonal, 3Point, EdgeMidpoint, Vertical, Center */
#define NC_COMMAND_CYLINDER 15u /* #488: base, radius/diameter, end and sticky defaults in the active CPlane; construction modes: host */
#define NC_COMMAND_ARC 16u /* #322: Center, StartPoint, ThroughPoint, Direction, Midpoint; Tangent: host */
#define NC_COMMAND_POLYGON 19u /* #321: Inscribed/Circumscribed, Edge/Flip, Star/Enter-auto; Vertical/AroundCurve unimplemented */
#define NC_COMMAND_BOOLEAN_UNION 20u        /* #228: one set, DeleteInput=Yes */
#define NC_COMMAND_BOOLEAN_DIFFERENCE 21u   /* #228: targets + cutters, DeleteInput=Yes, DeleteCutters=No */
#define NC_COMMAND_BOOLEAN_INTERSECTION 22u /* #228: two sets, DeleteInput=Yes */
/* RESERVED, not implemented (NC_UNSUPPORTED until the family lands; table in README.md):
 * none. */
#define NC_COMMAND_ELLIPSE 17u /* #323: Default/Corner/Diameter/Vertical/FromFoci+MarkFoci native; AroundCurve: host compatibility path */
#define NC_COMMAND_EXTRUDE_CRV 18u /* #229: curve set, every option and step, the axis, the signed distance and its default */
#define NC_COMMAND_LOFT 23u /* #230: curves, Style/Closed/Point options -> CREATE_LOFT */
#define NC_COMMAND_RECTANGLE 26u /* #320: corners, length/width, Center, 3Point, Vertical, EdgeMidpoint, AroundCurve, Rounded in active CPlane */
#define NC_COMMAND_PLANE 27u /* #713: Rectangle's corner machine (no Center/Rounded) -> one exact planar surface */
#define NC_COMMAND_PIPE 28u /* #231: rails, Cap/Thick/Diameter/ShapeBlending/Multiple, radius steps and stations */
#define NC_COMMAND_POLYLINE 39u /* points, Close/Undo; one exact degree-1 curve (CREATE_POLYLINE) */
#define NC_COMMAND_ARRAY 30u /* #006: X/Y/Z counts, spacings or unit cell in the active CPlane */
#define NC_COMMAND_ARRAY_LINEAR 35u /* count (Number, original included), two reference points, Preview */
#define NC_COMMAND_ARRAY_POLAR 31u /* #705: centre, count, fill angle about the active CPlane normal */
#define NC_COMMAND_DIVIDE 32u /* curves, count/Length/EqualChordLength, Split/DeleteRemainder/MarkEnds/GroupOutput/SubCrv */
#define NC_COMMAND_EXTEND 33u /* boundaries or a length, curves near an end; or dynamic; Type/Join */
#define NC_COMMAND_SPLIT 34u /* objects, cutting curves or Point / Isocurve picks; Shrink, Direction */
#define NC_COMMAND_SCALE2D 36u /* Scale's protocol, uniform in the CPlane x/y; Copy, Rigid, Enter factor native */
#define NC_COMMAND_SCALE1D 37u /* base, factor then direction (XAxis/YAxis/ZAxis) or two reference points along base->first */
#define NC_COMMAND_OFFSET 44u /* one curve, a side point; Distance (a number at the side prompt), Corner/Cap/...; SubCrv: host */
#define NC_COMMAND_JOIN 42u /* the objects to join (a multi-object set step); curves and surfaces joined exactly by the host */
#define NC_COMMAND_ROTATE3D 38u /* axis start/end, angle or two reference points; SurfaceNormal and a remembered UseLastAxis: host */
#define NC_COMMAND_FILLET 40u /* two curves (a click also gives its pick point), then each curve's data: FILLET_CURVES */
#define NC_COMMAND_CHAMFER 41u /* Fillet's protocol with Distances; effect CHAMFER_CURVES */
#define NC_COMMAND_TRIM 43u /* cutting curves, then picks: each pick trims (TRIM_CURVES) and the session continues */
#define NC_COMMAND_CRV_DEVIATION 46u /* two curves (with SubCrv), report min/max deviation and markers until Enter */
#define NC_COMMAND_SPHERE 47u /* exact solid primitive */
#define NC_COMMAND_CONE 48u /* exact solid primitive */
#define NC_COMMAND_TORUS 49u /* exact solid primitive */
#define NC_COMMAND_ELLIPSOID 50u /* exact solid primitive */
#define NC_COMMAND_TRUNCATED_CONE 51u /* exact solid primitive */
#define NC_COMMAND_PYRAMID 52u /* exact solid primitive */
#define NC_COMMAND_TRUNCATED_PYRAMID 53u /* exact solid primitive */
#define NC_COMMAND_TUBE 54u /* exact solid primitive */
#define NC_COMMAND_PLANAR_SRF 57u /* surface_cmds */
#define NC_COMMAND_EDGE_SRF 58u /* surface_cmds */
#define NC_COMMAND_CAP 59u /* surface_cmds */
#define NC_COMMAND_EXTRUDE_SRF 60u /* surface_cmds */
#define NC_COMMAND_EXTRUDE_CRV_TO_POINT 61u /* surface_cmds */
#define NC_COMMAND_EXTRUDE_CRV_TAPERED 62u /* surface_cmds */
#define NC_COMMAND_SWEEP1 63u /* surface_cmds */
#define NC_COMMAND_OFFSET_SRF 64u /* surface_cmds */
#define NC_COMMAND_SHELL 65u /* surface_cmds */
#define NC_COMMAND_SRF_PT 66u /* surface_cmds */
#define NC_COMMAND_DUP_EDGE 67u /* surface_cmds */
#define NC_COMMAND_DUP_BORDER 68u /* surface_cmds */
#define NC_COMMAND_CURVE 84u /* curve_cmds */
#define NC_COMMAND_CURVE_THROUGH_PT 85u /* curve_cmds */
#define NC_COMMAND_CURVE_THROUGH_POLYLINE 86u /* curve_cmds */
#define NC_COMMAND_EXTRACT_WIREFRAME 87u /* curve_cmds */
#define NC_COMMAND_CATENARY 88u /* curve_cmds */
#define NC_COMMAND_CONIC 89u /* curve_cmds */
#define NC_COMMAND_CURVE_THROUGH_SRF_CONTROL_PT 90u /* curve_cmds */
#define NC_COMMAND_MOVE_FACE 55u /* surface_cmds */
#define NC_COMMAND_MOVE_EDGE 56u /* surface_cmds */
#define NC_COMMAND_SWEEP2 69u /* surface_cmds */
#define NC_COMMAND_EXTRUDE 92u /* #1219: curves or surfaces, straight or tapered, with the popup's parameter set */
#define NC_COMMAND_REVOLVE 29u /* #52: profile, axis, start/revolution angles, FullCircle/DeleteInput/SplitAtTangents */
#define NC_COMMAND_ORIENT 71u /* two reference points onto two target points; Scale No/1D/3D; TRANSFORM_OBJECTS / COPY_TRANSFORMED */
#define NC_COMMAND_ORIENT3PT 72u /* three reference points onto three target points; Scale; TRANSFORM_OBJECTS / COPY_TRANSFORMED */
#define NC_COMMAND_ARC_BLEND 73u /* two curves (with SubCrv), then each curve's data: two exact tangent arcs; CREATE_ARC_BLEND */
#define NC_COMMAND_CURVATURE 45u /* #978: exact curve/surface curvature reporting and MarkCurvature */
#define NC_COMMAND_EVALUATE_UV_PT 91u /* #979: surface (u,v) inverse evaluation, CreatePoint/Normalized options */
#define NC_COMMAND_CONVERT_TO_SINGLE_SPANS 93u /* #1287: select multi-span curves (DeleteInput option, default No); each curve's exact NURBS form is fed with nc_session_feed_curve and split exactly at its interior knots into single-span Beziers; CREATE_CONVERT_TO_SINGLE_SPANS */
#define NC_COMMAND_MESH_SPHERE 94u /* #1223: mesh sphere from centre and radius, vertical/around counts */
#define NC_COMMAND_MESH_ELLIPSOID 305u /* #1486: mesh ellipsoid from centre and three axes, vertical/around counts */
#define NC_COMMAND_MESH_TRUNCATED_CONE 306u /* #1487: mesh truncated cone from base and top circles, vertical/around counts */

#define NC_INPUT_ENTER 1u
#define NC_INPUT_CANCEL 2u
#define NC_INPUT_TEXT 3u      /* one typed line, parsed natively (coordinates, numbers, options) */
#define NC_INPUT_POINT 4u     /* host-resolved WORLD point (a viewport pick); finite */
/* 5 is reserved/unused. */
#define NC_INPUT_TEXT_CURSOR 6u /* typed line (empty: Enter) with live WORLD cursor in point[]; finite */
#define NC_INPUT_CURVE_POINT 7u /* Rectangle AroundCurve centre: snapped WORLD curve point in point[], tangent "x,y,z" in text */
#define NC_INPUT_UNKNOWN_NAMES 8u /* the context's selection lists typed operand names that are not in the
                                  * document: refused by name, the typed set dropped, still prompting.
                                  * Only at Loft's curve step and only names nc_session_loft_state gave. */
#define NC_INPUT_NURBS_CURVE 9u /* NcCurveInput.kind, fed through nc_session_feed_curve only */
#define NC_CURVE_CLOSED 1u      /* the curve's start meets its end */
#define NC_CURVE_NOT_A_CURVE 2u /* the named object is not a curve: degree, rational and arrays zero */
#define NC_CURVE_NO_NURBS 4u    /* a curve with no NURBS form: degree, rational and arrays zero */
#define NC_CURVE_MISSING 8u     /* no object has that name: degree, rational and arrays zero */
#define NC_CURVE_KIND_POLYLINE 16u /* hint: the host reads a line or polyline */
#define NC_CURVE_KIND_ARC 32u   /* hint: the host reads an arc */
#define NC_CURVE_SEGMENT_START 64u /* the first segment of the polycurve fed next, same name */
#define NC_CURVE_SEGMENT_END 128u  /* the last segment of the polycurve fed next, same name */
#define NC_CURVE_SINGLE_SURFACE 256u /* with NC_CURVE_NOT_A_CURVE: one single surface (Split) */
#define NC_CURVE_HOST_SPLITS_EXACT 512u /* with NC_CURVE_NOT_A_CURVE: the host splits/trims this polysurface or solid exactly */
#define NC_CURVE_PICKED_NEAR_END 1024u /* the curve was picked nearer its end (Divide measures from that end) */
#define NC_CURVE_MAX_DEGREE 31u
#define NC_CURVE_MAX_CVS 65536u

#define NC_TRANSITION_PROMPT 1u
#define NC_TRANSITION_EFFECT 2u
#define NC_TRANSITION_DONE 3u
#define NC_TRANSITION_CANCELLED 4u
#define NC_TRANSITION_FAILED 5u
#define NC_TRANSITION_CONTINUE 6u /* the effect's outcome was accepted and the session continues */

#define NC_EFFECT_CREATE_POINT 1u
#define NC_EFFECT_DELETE_OBJECTS 2u /* names via nc_session_effect_names */
#define NC_EFFECT_HIDE_OBJECTS 3u   /* Mode Hidden on every object with each name */
#define NC_EFFECT_LOCK_OBJECTS 4u   /* Mode Locked on every object with each name */
#define NC_EFFECT_SHOW_HIDDEN 5u    /* Mode Normal on every Hidden object; no names */
/* Edge bevel effects (#232): nc_session_effect_names gives {owner_name}; nc_session_effect_points
 * gives {[default_size, NC_BEVEL_EFFECT_* flags, edge_count], [edge_id, r0, r1], ...}, the
 * complete build and publication input; point[] = the first row. APPLIED: revision > base, text = display
 * name. FAILED: revision == base, text = kernel reason. */
#define NC_EFFECT_FILLET_EDGES 26u
#define NC_EFFECT_CHAMFER_EDGES 27u
#define NC_BEVEL_EFFECT_TRIM_AND_JOIN 1u
#define NC_BEVEL_EFFECT_REPLACE_INPUT 2u      /* else add the result beside the owner */
#define NC_BEVEL_EFFECT_REMEMBER_SELECTION 4u /* for PreviousEdgeSelection */

/* NC_INPUT_POINT of a bevel session is {edge_id, NC_BEVEL_OP_*, value}. Ops -1..6 need the
 * owner as selection[0]; BEGIN_EDIT needs the edited solid there. Ops 7..11 take edge_id 0.
 * A refused operation replies with a message and changes nothing. */
#define NC_BEVEL_OP_REMOVE (-1)
#define NC_BEVEL_OP_ADD 1            /* at the next size; a re-add keeps the edge's law */
#define NC_BEVEL_OP_SET_BOTH 2
#define NC_BEVEL_OP_SET_START 3      /* fillet, EDIT_HANDLES */
#define NC_BEVEL_OP_SET_END 4        /* fillet, EDIT_HANDLES */
#define NC_BEVEL_OP_RESTORE_START 5  /* fillet, any phase */
#define NC_BEVEL_OP_RESTORE_END 6    /* fillet, any phase */
#define NC_BEVEL_OP_END_QUERY 7      /* the face's or previous edges were fed */
#define NC_BEVEL_OP_BEGIN_EDIT 8     /* value = the recipe's size */
#define NC_BEVEL_OP_COMMIT_EDIT 9    /* value = the number of edges fed */
#define NC_BEVEL_OP_DOCUMENT_ANGLE 10 /* degrees; kept only while the option is unset */
#define NC_BEVEL_OP_DOCUMENT_GAP 11
#define NC_EFFECT_UNLOCK_LOCKED 6u  /* Mode Normal on every Locked object; no names */
#define NC_EFFECT_TRANSLATE_OBJECTS 7u /* first object per name, by the vector in point[] */
#define NC_EFFECT_CREATE_LINE 8u    /* exact line start->end via nc_session_effect_points; point[] = start */
#define NC_EFFECT_COPY_OBJECTS 9u   /* names x vectors (nc_session_effect_points); point[] = first vector */
/* Affine matrix effects: nc_session_effect_points gives the 3x4 matrix's four COLUMNS (the
 * bottom row is 0 0 0 1), then the command's defining points (Rotate: its centre); point[]
 * is zero. TRANSLATE_OBJECTS stays: it is TRANSFORM_OBJECTS with a translation matrix. */
#define NC_EFFECT_TRANSFORM_OBJECTS 10u /* in place, first object per name; APPLIED as TRANSLATE */
#define NC_EFFECT_COPY_TRANSFORMED 11u  /* transformed copies; APPLIED as COPY_OBJECTS */
/* One exact rational circle: nc_session_effect_points gives {centre, frame x axis, frame y axis,
 * {radius, 0, 0}}; point[] = centre. APPLIED as CREATE_POINT; the message adds " (r=<%g>)". */
#define NC_EFFECT_CREATE_CIRCLE 12u
/* Exact curve extrusion (#229): operand curve names via nc_session_effect_names;
 * nc_session_effect_points gives {{signed distance, flags, 0}, unit direction}, the whole
 * build; point[] = points[0]. With NC_EXTRUDE_TO_BOUNDARY the last name is the boundary object
 * and the distance is 0. APPLIED revision > effect_revision, text = created display names
 * joined by ", ".
 * The host answers one query, with NC_INPUT_CURVE_POINT once a curve is chosen: point = the
 * reference curve's start, text = its plane normal "x,y,z" ("0,0,0": no plane, the CPlane's z
 * is used). NC_INPUT_TEXT_CURSOR's point is the cursor the preview last showed: a positive
 * typed distance goes to that side. */
#define NC_EFFECT_EXTRUDE_CRV 19u

#define NC_EXTRUDE_BOTH_SIDES 1u
#define NC_EXTRUDE_SOLID 2u
#define NC_EXTRUDE_DELETE_INPUT 4u
#define NC_EXTRUDE_SPLIT_AT_TANGENTS 8u
#define NC_EXTRUDE_TO_BOUNDARY 16u
#define NC_EXTRUDE_DIRECTION 32u /* with TO_BOUNDARY: the direction was picked, never turned round */
/* One exact lofted NURBS surface (#230): nc_session_effect_names gives the curve names in pick
 * order; nc_session_effect_points gives {{style, closed, point_flags}, [start_point], [end_point]}
 * where style is 0=Normal 1=Loose 2=Tight 3=Straight 4=Uniform, closed is 0|1, and point_flags
 * is bit 0 = has_start_point, bit 1 = has_end_point; point[] = {style, closed, point_flags}.
 * APPLIED requires revision > effect_revision and display name; formats "Created <name> (<tags>)". */
#define NC_EFFECT_CREATE_LOFT 25u
/* Rigid scaling (#226): nc_session_effect_points gives the 3x4 scale matrix's four COLUMNS,
 * like TRANSFORM_OBJECTS/COPY_TRANSFORMED, but each object translates by the image of its
 * bounding-box centre rather than scaling its geometry. */
#define NC_EFFECT_RIGID_TRANSFORM_OBJECTS 13u /* in place; APPLIED as TRANSLATE ("Moved <n> object(s) rigidly") */
#define NC_EFFECT_COPY_RIGID_TRANSFORMED 14u  /* copies; APPLIED as COPY_OBJECTS ("Moved <n> copy(ies) rigidly: <names>") */
/* One exact regular polygon (#321, center Inscribed/Circumscribed): nc_session_effect_points
 * gives {centre, oriented x axis, oriented y axis, {radius, sides, inscribed_flag}};
 * point[] = centre. APPLIED as CREATE_POINT; message: "Created <name> (<n> sides, r=<%g>)". */
#define NC_EFFECT_CREATE_POLYGON 20u
/* One exact closed polygon polyline (#321, Edge or Star): nc_session_effect_points gives the
 * closed world vertices; point[] = first vertex. APPLIED as CREATE_POINT. */
#define NC_EFFECT_CREATE_POLYGON_POLYLINE 21u
/* Exact Boolean operations (#228): nc_session_effect_names gives the ordered, deduplicated
 * operand object names (for DIFFERENCE: targets followed by cutters). point[] (and the single
 * point from nc_session_effect_points) carries {target_count, delete_input ? 1.0 : 0.0,
 * delete_cutters ? 1.0 : 0.0}. APPLIED: revision > effect_revision, text = created display
 * names joined by ", "; message is "Created <text>". FAILED: revision == effect_revision,
 * text = exact kernel/host refusal reason (verbatim). */
#define NC_EFFECT_BOOLEAN_UNION 22u
#define NC_EFFECT_BOOLEAN_DIFFERENCE 23u
#define NC_EFFECT_BOOLEAN_INTERSECTION 24u
/* One exact box (#487): nc_session_effect_points gives {corner1, corner2, {height, 0, 0},
 * plane.origin, plane.x, plane.y, plane.z}; point[] = corner1. APPLIED as CREATE_POINT. */
#define NC_EFFECT_CREATE_BOX 15u
/* One exact cylinder (#488): nc_session_effect_points gives {centre, frame x axis, frame y axis,
 * {radius, height, 0}}; point[] = centre. APPLIED as CREATE_POINT. */
#define NC_EFFECT_CREATE_CYLINDER 16u
/* One exact rational arc (#322): nc_session_effect_points gives {start, on_arc, end} in
 * world coordinates; point[] = start. APPLIED as CREATE_POINT. */
#define NC_EFFECT_CREATE_ARC 17u
/* One exact rational ellipse (#323): nc_session_effect_points gives {centre, axis1, axis2}
 * (or {centre, axis1, axis2, focus1, focus2} when FromFoci + MarkFoci=Yes); point[] = centre.
 * APPLIED as CREATE_POINT; the message adds " (a=<%g>, b=<%g>)". */
#define NC_EFFECT_CREATE_ELLIPSE 18u
/* RESERVED effect kinds, never emitted yet:
 * none. */

/* One exact rectangle (#320): nc_session_effect_points gives the four ordered world corners
 * {c0, c1, c2, c3} and, when Rounded is active, a fifth entry {radius, 0, 0}; point[] = c0.
 * APPLIED as CREATE_POINT; when Rounded is active the message adds " (corners R<%g>)". */
#define NC_EFFECT_CREATE_RECTANGLE 28u
/* One exact planar surface (#713 Plane): nc_session_effect_points gives the four ordered world
 * corners {c0, c1, c2, c3} of its rectangular boundary; point[] = c0. The host caps the closed
 * boundary into ONE planar face. APPLIED as CREATE_POINT; the message is
 * "Created <name> (planar surface, area <%g>)". */
#define NC_EFFECT_CREATE_PLANAR_SURFACE 29u
/* Exact pipes (#231): nc_session_effect_names = the rails in order; nc_session_effect_points =
 * {cap, blend, NC_PIPE_EFFECT_*}, {outer_start, outer_end, inner_start},
 * {inner_end, station_count, 0}, then {t, outer radius, inner radius} per station (t: normalized
 * arc length; inner 0 without THICK). FIT_RAIL: fit each rail to one smooth curve first.
 * APPLIED revision > effect_revision, text = the created display names joined by ", " (one per
 * rail). The host answers one query with NC_INPUT_CURVE_POINT at a radius or station step:
 * point = the closest point on the first rail, text = "t,d,0" (t its normalized arc-length
 * position, d the picked point's distance from the rail). A bare NC_INPUT_POINT is UNSUPPORTED. */
#define NC_EFFECT_CREATE_PIPE 30u
#define NC_PIPE_EFFECT_THICK 1u
#define NC_PIPE_EFFECT_TAPERED 2u
#define NC_PIPE_EFFECT_FIT_RAIL 4u
#define NC_PIPE_CAP_NONE 0u
#define NC_PIPE_CAP_FLAT 1u
#define NC_PIPE_CAP_ROUND 2u
#define NC_PIPE_BLEND_LOCAL 0u
#define NC_PIPE_BLEND_GLOBAL 1u
#define NC_PIPE_THICK 1u
#define NC_PIPE_DIAMETER 2u
#define NC_PIPE_MULTIPLE 4u
#define NC_PIPE_ESCAPE_COMMITS 8u /* Esc at this prompt builds the pipe: feed NC_INPUT_ENTER */
#define NC_PIPE_HAS_START 16u
#define NC_PIPE_HAS_END 32u
#define NC_PIPE_OUTPUT_SUBD 64u
/* Exact surfaces of revolution (#52): nc_session_effect_names = the profile;
 * nc_session_effect_points = axis start, axis end, {start, end, revolution} in degrees,
 * {NC_REVOLVE_EFFECT_*, 0, 0}. APPLIED revision > effect_revision, text = the created display
 * name. At an angle step the host answers a pick with NC_INPUT_CURVE_POINT: point = the picked
 * point, text = "x,y,z" = the angle's zero direction (axis toward the profile). A bare
 * NC_INPUT_POINT there is UNSUPPORTED. */
#define NC_EFFECT_CREATE_REVOLVE 31u
#define NC_REVOLVE_EFFECT_SPLIT_AT_TANGENTS 1u
#define NC_REVOLVE_EFFECT_DELETE_INPUT 2u
#define NC_REVOLVE_FULL_CIRCLE 1u
#define NC_REVOLVE_DELETE_INPUT 2u
#define NC_REVOLVE_SPLIT_AT_TANGENTS 4u
#define NC_REVOLVE_HAS_AXIS_START 8u
#define NC_REVOLVE_HAS_AXIS_END 16u
#define NC_REVOLVE_HAS_START_ANGLE 32u
/* Rectangular arrays (#006): nc_session_effect_names = the objects; nc_session_effect_points =
 * the translation of every copy (original excluded). APPLIED revision > effect_revision,
 * text = the created copy count in canonical decimal. A click is accepted at the unit-cell
 * corner steps. */
#define NC_EFFECT_CREATE_ARRAY 32u
#define NC_ARRAY_HAS_CORNER 1u
#define NC_ARRAY_HAS_X 2u
#define NC_ARRAY_HAS_Y 4u
#define NC_ARRAY_HAS_Z 8u
/* Polar arrays (#705): nc_session_effect_names = the objects; nc_session_effect_points = four
 * rows per copy (original excluded): the three rows of its rotation, then its translation.
 * APPLIED revision > effect_revision, text = the created copy count in canonical decimal. */
#define NC_EFFECT_CREATE_ARRAY_POLAR 33u
#define NC_ARRAY_POLAR_HAS_CENTER 1u
#define NC_ARRAY_POLAR_HAS_COUNT 2u
#define NC_ARRAY_POLAR_HAS_FILL 4u
/* Linear arrays: nc_session_effect_names = the objects; nc_session_effect_points = the
 * translation of every copy (original excluded), k times (second - first) for k = 1..count-1.
 * APPLIED revision > effect_revision, text = the created copy count in canonical decimal.
 * Number/Preview become the next session's defaults only after APPLIED. */
#define NC_EFFECT_CREATE_ARRAY_LINEAR 37u
/* One exact degree-1 polyline: nc_session_effect_points = the ordered world vertices (a closed
 * polyline repeats its start); point[] = the first vertex. */
#define NC_EFFECT_CREATE_POLYLINE 38u
#define NC_EFFECT_CREATE_OFFSET_CURVE 43u /* Offset: names = the curve; points = side, {distance, tolerance, flags}, {corner, cap, 0}, InCPlane normal */
#define NC_EFFECT_JOIN_CURVES 41u /* Join: names = the objects in selection order (active first); no points */
#define NC_ARRAY_LINEAR_HAS_COUNT 1u
#define NC_ARRAY_LINEAR_HAS_FIRST 2u
#define NC_ARRAY_LINEAR_PREVIEW 4u
/* Divide: once the number is entered the role is NC_DIVIDE_ROLE_CURVES and the host feeds every
 * selected object, in NcDivideState.names order, with nc_session_feed_curve (a non-curve by
 * NC_CURVE_NOT_A_CURVE); the last one yields the effect. At NC_DIVIDE_ROLE_SUBCRV the host's
 * sub-curve picker runs: feed the source curve's name as text when it finishes (the fed curve
 * is then the picked part), Enter when it gave up. Effect: nc_session_effect_names = the divided
 * curves; nc_session_effect_points = [curves, NC_DIVIDE_EFFECT_* flags, 0], then per curve
 * [items, marks, delete_last], its items (points, or [t, 0, 0] cut parameters on the fed
 * curve when splitting) and its end marks. APPLIED revision > effect_revision, text =
 * "<pieces made>" or "<pieces made> <group name>" (group only with NC_DIVIDE_EFFECT_GROUP). */
#define NC_EFFECT_CREATE_DIVIDE 34u
/* Extend: every object answer (a name, with the pick as INPUT_TEXT_CURSOR) is followed by
 * NcDivideState role NC_EXTEND_ROLE_CURVES and names = {that name}: feed its segments (a
 * polycurve's first and last, NC_CURVE_SEGMENT_*) and then the whole curve, with the
 * NC_CURVE_KIND_* hints (NC_CURVE_MISSING for an unknown name). The effect:
 * nc_session_effect_names = the extended curves; nc_session_effect_points = per curve
 * [replace, length, 0]; nc_session_effect_curve = the exact outputs, group = the curve's index
 * (NC_OUT_JOIN_MERGE replaces it, NC_OUT_JOIN_JOINED with NC_OUT_CURVE_SOURCE joins with it,
 * NC_OUT_JOIN_NEW adds beside it). APPLIED text = the added objects' display names, one line
 * per extended curve. When nothing extends there is no effect. */
#define NC_EFFECT_CREATE_EXTEND 35u
#define NC_EXTEND_ROLE_ANSWER 0u
#define NC_EXTEND_ROLE_CURVES 2u
/* Split: NcDivideState role NC_SPLIT_ROLE_CURVES asks for names[curve_count] (the objects to
 * split once chosen -- a surface as NC_CURVE_NOT_A_CURVE, | NC_CURVE_SINGLE_SURFACE when it is
 * one -- then the cutting objects); ROLE_POINTS / ROLE_ISOCURVE collect picks (on the curves /
 * on surface names[0]). The effect: names = the split objects, then (when a surface is cut)
 * the cutting curves; points = [items, mode, flags], per object [kind, rows, 0] and its rows
 * (NC_SPLIT_ITEM_CURVE: cut parameters [t, 0, 0] on the fed NURBS, split with the closed-curve
 * seam rule; NC_SPLIT_ITEM_ISOCURVE: the picked points). APPLIED (something split) or FAILED
 * (nothing published) text = one line per object: the pieces made (0 = unchanged) or '!' and a
 * refusal. When nothing can split there is no effect. */
#define NC_EFFECT_CREATE_SPLIT 36u
#define NC_SPLIT_ROLE_SELECT 0u
#define NC_SPLIT_ROLE_POINTS 1u
#define NC_SPLIT_ROLE_CURVES 2u
#define NC_SPLIT_ROLE_ISOCURVE 3u
#define NC_SPLIT_ROLE_OPTION 4u /* a value sub-prompt is open during the picks */
#define NC_SPLIT_POINT 1u
#define NC_SPLIT_ISOCURVE 2u
#define NC_SPLIT_SHRINK 4u
#define NC_SPLIT_DIRECTION_V 8u
#define NC_SPLIT_DIRECTION_BOTH 16u
#define NC_SPLIT_ITEM_CURVE 0u
#define NC_SPLIT_ITEM_SURFACE 1u
#define NC_SPLIT_ITEM_ISOCURVE 2u
/* Trim: NcDivideState role NC_TRIM_ROLE_CURVES asks for names[curve_count] (a cutting object;
 * value = the trims made so far). At NC_TRIM_ROLE_PICK a point is fed (typed or clicked); then
 * NC_TRIM_ROLE_TARGET asks for the object under it (nc_session_preview_points gives the pick):
 * feed its exact data with nc_session_feed_curve (a single surface as NC_CURVE_NOT_A_CURVE |
 * NC_CURVE_SINGLE_SURFACE), or NC_INPUT_TEXT = why nothing trimmable is there. The effect:
 * names = the object, then (surface) the cutting curves; points = [kind, spans, flags], the
 * kept spans [a, b, 0] on the fed NURBS (NC_TRIM_JOINED: one curve joined across the seam),
 * [removed_lo, removed_hi, 0], the pick. APPLIED text = the pieces' display names, one per line
 * (empty: nothing left); FAILED text = the refusal. Both answer NC_TRANSITION_CONTINUE. */
#define NC_EFFECT_TRIM_CURVES 42u
/* Fillet/Chamfer: NcDivideState role NC_CORNER_ROLE_CURVES asks for names[curve_count]: feed a
 * joined curve's segments first (flags NC_CURVE_SEGMENT_START | NC_CURVE_SEGMENT_END, in
 * order), then the whole curve. The effect: names = the first and second curve; points row 0 =
 * [action_a, action_b, flags] (NC_CORNER_KEEP/REPLACE/DELETE; NC_CORNER_ADD_CORNER);
 * nc_session_effect_curve group 0/1 = each name's replacement (joined in order), group 2 = the
 * new arc or line. APPLIED text = the display name the message shows. */
#define NC_EFFECT_CREATE_FILLET_CURVES 39u
#define NC_EFFECT_CREATE_CHAMFER_CURVES 40u
#define NC_CORNER_ROLE_SELECT 0u
#define NC_CORNER_ROLE_VALUE 1u
#define NC_CORNER_ROLE_CURVES 2u
#define NC_CORNER_KEEP 0u
#define NC_CORNER_REPLACE 1u
#define NC_CORNER_DELETE 2u
#define NC_CORNER_ADD_CORNER 1u
#define NC_TRIM_ROLE_SELECT 0u
#define NC_TRIM_ROLE_PICK 1u
#define NC_TRIM_ROLE_CURVES 2u
#define NC_TRIM_ROLE_TARGET 3u
#define NC_TRIM_ROLE_OPTION 4u
#define NC_TRIM_ITEM_CURVE 0u
#define NC_TRIM_ITEM_SURFACE 1u
#define NC_TRIM_JOINED 1u
#define NC_TRIM_REMOVED_WRAPS 2u
/* The unified Extrude (#1219). nc_session_effect_names = the profiles in selection
 * order. nc_session_effect_points = [[distance, flags, taper_deg], unit direction];
 * flags use NC_EXTRUDE_CMD_* and bits 8-9 hold the corner style (0 Sharp, 1 Round,
 * 2 Smooth). taper_deg is the effective draft in degrees, positive growing outward;
 * the host negates it for the kernel's inward-positive draft. APPLIED revision >
 * effect_revision, text = created display names joined by ", ". */
#define NC_EFFECT_EXTRUDE 88u
#define NC_EXTRUDE_CMD_BOTH_SIDES 1u
#define NC_EXTRUDE_CMD_SOLID 2u
#define NC_EXTRUDE_CMD_DELETE_INPUT 4u
#define NC_EXTRUDE_CMD_KEEP_ORIGINAL 8u
#define NC_EXTRUDE_CMD_CLAMPED 16u
#define NC_EXTRUDE_CMD_SPLIT_HALVES 32u
#define NC_EXTRUDE_CMD_CORNERS_SHIFT 8u
#define NC_DIVIDE_ROLE_SELECT 0u
#define NC_DIVIDE_ROLE_VALUE 1u
#define NC_DIVIDE_ROLE_CURVES 2u
#define NC_DIVIDE_ROLE_SUBCRV 3u
#define NC_DIVIDE_LENGTH 1u
#define NC_DIVIDE_CHORD 2u
#define NC_DIVIDE_SPLIT 4u
#define NC_DIVIDE_DELETE_REMAINDER 8u
#define NC_DIVIDE_MARK_ENDS 16u
#define NC_DIVIDE_GROUP_OUTPUT 32u
#define NC_DIVIDE_SUBCRV 64u
#define NC_DIVIDE_HAS_VALUE 128u
#define NC_DIVIDE_EFFECT_SPLIT 1u
#define NC_DIVIDE_EFFECT_GROUP 2u
/* MarkCurvature (#978): nc_session_effect_points gives {evaluated_point, center_0, x_0, y_0,
 * {radius_0, 0, 0}, ...} for 0, 1, or 2 curvature circles; point[] = evaluated_point.
 * APPLIED: revision > effect_revision, text = display name(s). */
/* Surface commands: names = inputs (Sweep1 rail then sections); points = {distance, draft_deg, flags}, cplane z, [apex]. APPLIED: text = display names. */
#define NC_EFFECT_MARK_CURVATURE 44u
/* Solid primitives: nc_session_effect_points gives {center, x, y, z, params...} (primitives.rs). */
#define NC_EFFECT_CREATE_SPHERE 45u
#define NC_EFFECT_CREATE_CONE 46u
#define NC_EFFECT_CREATE_TORUS 47u
#define NC_EFFECT_CREATE_ELLIPSOID 48u
#define NC_EFFECT_CREATE_TRUNCATED_CONE 49u
#define NC_EFFECT_CREATE_PYRAMID 50u
#define NC_EFFECT_CREATE_TRUNCATED_PYRAMID 51u
#define NC_EFFECT_CREATE_TUBE 52u
#define NC_EFFECT_CREATE_PLANAR_SRF 55u
#define NC_EFFECT_CREATE_EDGE_SRF 56u
#define NC_EFFECT_CAP_OBJECTS 57u
#define NC_EFFECT_EXTRUDE_SRF 58u
#define NC_EFFECT_EXTRUDE_CRV_TO_POINT 59u
#define NC_EFFECT_EXTRUDE_CRV_TAPERED 60u
#define NC_EFFECT_CREATE_SWEEP1 61u
#define NC_EFFECT_OFFSET_SRF 62u
#define NC_EFFECT_SHELL_SOLID 63u
#define NC_EFFECT_CREATE_SRF_PT 64u
#define NC_EFFECT_DUPLICATE_EDGES 65u
#define NC_EFFECT_DUPLICATE_BORDER 66u
#define NC_EFFECT_CREATE_CONTROL_CURVE 80u
#define NC_EFFECT_CREATE_CURVE_THROUGH_PT 81u
#define NC_EFFECT_CREATE_CURVE_THROUGH_POLYLINE 82u
#define NC_EFFECT_EXTRACT_WIREFRAME 83u
#define NC_EFFECT_CREATE_CATENARY 84u
#define NC_EFFECT_CREATE_CONIC 85u
#define NC_EFFECT_CREATE_CURVE_THROUGH_SRF_CONTROL_PT 86u
#define NC_EFFECT_MOVE_FACE 53u
#define NC_EFFECT_MOVE_EDGE 54u
#define NC_EFFECT_CREATE_SWEEP2 67u
#define NC_EFFECT_CREATE_ARC_BLEND 68u
#define NC_EFFECT_CONVERT_TO_SINGLE_SPANS 89u
/* MakeNonPeriodic (#1207): select periodic curves or surfaces (DeleteInput option, default
 * No); the host feeds each one with nc_session_feed_curve (a surface without data, flagged
 * NC_CURVE_SINGLE_SURFACE). nc_session_effect_names = the converted curves, then the selected
 * surfaces, which the host clamps; nc_session_effect_curve = the clamped curve for each
 * converted curve; point[] = {converted curves, unchanged curves, delete input}. APPLIED:
 * revision > effect_revision, text = how many objects were added (a surface that is not
 * periodic is not). */
#define NC_COMMAND_MAKE_NON_PERIODIC 95u
#define NC_COMMAND_MESH_BOX 97u /* #1222: quad mesh box from a base rectangle, height and X/Y/Z face counts */
#define NC_EFFECT_MAKE_NON_PERIODIC 91u
/* MakeUniform (#91): select curves (no options); the host feeds each one with
 * nc_session_feed_curve. nc_session_effect_names = the curves to replace,
 * nc_session_effect_curve = the uniform curve for each, point[] = {changed, unchanged, 0}.
 * APPLIED: revision > effect_revision, text = how many curves were replaced. */
#define NC_COMMAND_MAKE_UNIFORM 98u
#define NC_EFFECT_MAKE_UNIFORM 94u

/* MakePeriodic (#1288): select closed curves (DeleteInput option, default No); each
 * curve's exact NURBS form is fed with nc_session_feed_curve and converted exactly
 * into a periodic curve of the same shape; CREATE_MAKE_PERIODIC. */
#define NC_COMMAND_MAKE_PERIODIC 96u /* #1288: make closed non-periodic curves periodic, same shape */
#define NC_EFFECT_MAKE_PERIODIC 92u

/* BooleanSplit, CreateSolid, OrientOnSrf, Pull, ClosestPt and OffsetNormal: surface_cmds
 * sessions (their numbers were already fixed in engine.rs; named here so the reserved
 * tables never claim them). */
#define NC_COMMAND_BOOLEAN_SPLIT 99u
#define NC_COMMAND_ORIENT_ON_SRF 100u
#define NC_COMMAND_PULL 101u
#define NC_COMMAND_CREATE_SOLID 102u
#define NC_COMMAND_CLOSEST_PT 120u
#define NC_COMMAND_OFFSET_NORMAL 121u
#define NC_EFFECT_BOOLEAN_SPLIT 95u
#define NC_EFFECT_CREATE_SOLID 96u
#define NC_EFFECT_ORIENT_ON_SRF 100u
#define NC_EFFECT_PULL 101u
#define NC_EFFECT_CLOSEST_PT 120u
#define NC_EFFECT_OFFSET_NORMAL 121u

/* ExtrudeSrfToPoint (#1216), ExtrudeSrfAlongCrv (#1375) and Slab (#1218): surface_cmds
 * sessions; nc_session_effect_names gives the surface (then the path) or the curve. */
#define NC_COMMAND_EXTRUDE_SRF_TO_POINT 145u
#define NC_COMMAND_EXTRUDE_SRF_ALONG_CRV 146u
#define NC_COMMAND_SLAB 147u
#define NC_EFFECT_EXTRUDE_SRF_TO_POINT 145u
#define NC_EFFECT_EXTRUDE_SRF_ALONG_CRV 146u
#define NC_EFFECT_CREATE_SLAB 147u

/* BlendSrf (#1413) and MatchSrf (#1414): surface_cmds sessions; nc_session_effect_names gives
 * the two surfaces (BlendSrf: first, second; MatchSrf: changed, target). */
#define NC_COMMAND_BLEND_SRF 215u
#define NC_COMMAND_MATCH_SRF 216u
#define NC_EFFECT_BLEND_SRF 215u
#define NC_EFFECT_MATCH_SRF 216u

/* WireCut (#1382): a surface_cmds session; nc_session_effect_names gives the solids, then
 * the cutting curve. Rows: [depth, 0, flags], the CPlane normal, then the picked depth point
 * (neither a typed depth nor flag 4096 = cut through) and the pick on the part to cut away
 * (no flag 8192 = KeepAll). */
#define NC_COMMAND_WIRE_CUT 217u
#define NC_EFFECT_WIRE_CUT 217u

/* CrvDeviation: role 0/1 select first/second curve (option SubCrv), role 2 host feeds
 * both curves via nc_session_feed_curve, role 3 SubCrv picker active, role 4 markers
 * active until Enter. */
#define NC_CRV_DEVIATION_ROLE_FIRST 0u
#define NC_CRV_DEVIATION_ROLE_SECOND 1u
#define NC_CRV_DEVIATION_ROLE_CURVES 2u
#define NC_CRV_DEVIATION_ROLE_SUBCRV 3u
#define NC_CRV_DEVIATION_ROLE_SHOWING 4u
#define NC_CRV_DEVIATION_SUBCRV_ACTIVE 1u
#define NC_CRV_DEVIATION_SUBCRV_FIRST 2u
#define NC_CRV_DEVIATION_SUBCRV_SECOND 4u
#define NC_CRV_DEVIATION_HAS_RESULT 8u
/* Surface (u, v) inverse evaluation (#979): nc_session_effect_names gives {target_name};
 * nc_session_effect_points gives {point, {create_point, normalized, 0}}; point[] = point.
 * When create_point is 1, APPLIED requires revision > base_revision and non-empty text;
 * when 0, revision >= base_revision is accepted. */
#define NC_EFFECT_EVALUATE_UV_PT 87u
/* MeshSphere (#1223): nc_session_effect_points gives {center, x, y, z,
 * {radius, vertical_count, around_count}}; point[] = center.
 * APPLIED: revision > effect_revision, text = created display name. */
#define NC_EFFECT_CREATE_MESH_SPHERE 90u
/* MeshBox (#1222): nc_session_effect_points gives {corner, x, y, z, size, counts};
 * point[] = corner.
 * APPLIED: revision > effect_revision, text = created display name. */
#define NC_EFFECT_CREATE_MESH_BOX 93u
/* MeshEllipsoid (#1486): nc_session_effect_points gives {center, first, second,
 * {third, vertical_count, around_count}}; point[] = center.
 * APPLIED: revision > effect_revision, text = created display name. */
#define NC_EFFECT_CREATE_MESH_ELLIPSOID 305u
/* MeshTruncatedCone (#1487): nc_session_effect_points gives {base, top, x,
 * {base_radius, top_radius, 0}, {vertical_count, around_count, 0}}; point[] = base.
 * APPLIED: revision > effect_revision, text = created display name. */
#define NC_EFFECT_CREATE_MESH_TRUNCATED_CONE 306u

#define NC_POLYGON_FLAG_INSCRIBED 1u
#define NC_POLYGON_FLAG_EDGE 2u
#define NC_POLYGON_FLAG_STAR 4u
#define NC_POLYGON_FLAG_FLIP 8u

#define NC_LINE_MODE_PLAIN 0u
#define NC_LINE_MODE_VERTICAL 1u
#define NC_LINE_MODE_ANGLED 2u
#define NC_LINE_MODE_FOUR_POINT 3u
#define NC_LINE_MODE_BISECTOR 4u

#define NC_LINE_FLAG_BOTH_SIDES 1u
#define NC_LINE_FLAG_HAS_AXIS 2u

#define NC_LINE_ARG_NONE 0u
#define NC_LINE_ARG_POINT 1u
#define NC_LINE_ARG_NUMBER 2u

#define NC_REPLY_CLEAR_SELECTION 1u /* host must clear the viewport selection */

/* Active Rectangle or Plane session state (#320, #713): read-only snapshot for host preview,
 * command-bar step kind, ortho permission and axis constraint. */
#define NC_RECT_MODE_DEFAULT 0u
#define NC_RECT_MODE_CENTER 1u
#define NC_RECT_MODE_3POINT 2u
#define NC_RECT_MODE_VERTICAL 3u
#define NC_RECT_MODE_EDGE_MIDPOINT 4u
#define NC_RECT_MODE_AROUND_CURVE 5u

#define NC_RECT_STEP_FIRST_CORNER 0u
#define NC_RECT_STEP_OTHER_OR_LENGTH 1u
#define NC_RECT_STEP_WIDTH 2u
#define NC_RECT_STEP_CENTER 3u
#define NC_RECT_STEP_CENTER_CORNER 4u
#define NC_RECT_STEP_3POINT_CORNER1 5u
#define NC_RECT_STEP_3POINT_CORNER2 6u
#define NC_RECT_STEP_3POINT_OPPOSITE 7u
#define NC_RECT_STEP_VERT_START 8u
#define NC_RECT_STEP_VERT_END 9u
#define NC_RECT_STEP_VERT_HEIGHT 10u
#define NC_RECT_STEP_VERT_SIDE 11u
#define NC_RECT_STEP_ROUNDED_RADIUS 12u
#define NC_RECT_STEP_EDGE_MIDPOINT 13u
#define NC_RECT_STEP_EDGE_END 14u
#define NC_RECT_STEP_EDGE_OPPOSITE 15u
#define NC_RECT_STEP_CURVE_SELECT 16u
#define NC_RECT_STEP_CURVE_CENTER 17u
#define NC_RECT_STEP_CURVE_CORNER 18u
#define NC_RECT_MAX_STEPS 8u

#define NC_RECT_FLAG_ROUNDED 1u
#define NC_RECT_FLAG_STEP_DISTANCE 2u
#define NC_RECT_FLAG_PERMITS_ORTHO 4u
#define NC_RECT_FLAG_HAS_TYPED_LENGTH 8u
#define NC_RECT_FLAG_HAS_VERT_HEIGHT 16u
#define NC_RECT_FLAG_STEP_OBJECTS 32u /* the current step selects one curve */

typedef struct {
    uint32_t version, size;
    uint32_t mode, step;
    uint32_t flags, point_count;
    double scalar;       /* typed length or vertical height, else 0.0 */
    double points[4][3]; /* accepted world points in order (0..point_count) */
    uint32_t step_index, step_count; /* current step and the number of valid steps[] */
    uint32_t steps[8];   /* the whole NC_RECT_STEP_* list, so the host shows every prompt */
} NcRectangleState;

/* ExtrudeCrv (#229). Step 0 selects the curves, the last step is the distance (the boundary
 * object under NC_EXTRUDE_TO_BOUNDARY), every step between them is a point. */
typedef struct {
    uint32_t version, size;
    uint32_t step_index, step_count;
    uint32_t pending_option; /* 1-based option whose value is being asked, 0: none */
    uint32_t flags;          /* NC_EXTRUDE_* */
    uint32_t direction_index, base_index; /* step of the first Direction point / of the last SetBasePoint, 0: none */
    uint32_t name_count, point_count;
    uint32_t reserved[2];    /* zero */
    double default_distance; /* what Enter takes at the distance step; 0: Enter cancels */
    uint8_t *names; size_t names_capacity, names_len; /* chosen curves, NUL-separated UTF-8 */
    double (*points)[3]; size_t points_capacity;      /* accepted points in step order */
} NcExtrudeState;
#define NC_LOFT_CLOSED 1u
#define NC_LOFT_POINT 2u /* a taper point is set or being asked */
#define NC_LOFT_START 4u /* start[] is the accepted start point */

typedef struct {
    uint32_t version, size;
    uint32_t step;           /* 0 the curves, 1 the start point, 2 the end point */
    uint32_t pending_option; /* 1-based option whose value is being asked, 0: none */
    uint32_t flags;          /* NC_LOFT_* */
    uint32_t style;          /* 0=Normal 1=Loose 2=Tight 3=Straight 4=Uniform */
    uint32_t name_count;
    uint32_t reserved;       /* zero */
    double start[3];
    uint8_t *names; size_t names_capacity, names_len; /* curve names typed so far, NUL-separated UTF-8 */
} NcLoftState;

/* Pipe (#231). role: 0 rails, 1 start, 2 second start, 3 end, 4 second end, 5 station point,
 * 6 station size, 7 the station's second wall size (Thick). */
typedef struct {
    uint32_t version, size;
    uint32_t role, step_index, step_count;
    uint32_t pending_option; /* 1-based option whose value is being asked, 0: none */
    uint32_t flags;          /* NC_PIPE_* */
    uint32_t cap, blend;     /* NC_PIPE_CAP_*, NC_PIPE_BLEND_* */
    uint32_t station_count, name_count;
    uint32_t reserved;       /* zero */
    double start_radius, end_radius; /* entered sizes as radii (0: none or not positive) */
    uint8_t *names; size_t names_capacity, names_len; /* chosen rails, NUL-separated UTF-8 */
} NcPipeState;

/* Array (#006). role: 0 objects, 1-3 X/Y/Z count, 4 unit cell or X spacing, 5 other corner,
 * 6 X spacing, 7 Y spacing, 8 Z spacing, 9 accept. */
typedef struct {
    uint32_t version, size;
    uint32_t role, step_index, step_count;
    uint32_t flags;          /* NC_ARRAY_* */
    uint32_t counts[3];      /* zero until all three are entered */
    uint32_t name_count;
    double spacings[3], corner[3];
    uint8_t *names; size_t names_capacity, names_len; /* the objects, NUL-separated UTF-8 */
} NcArrayState;

/* ArrayLinear. step_index: 0 objects, 1 count, 2 first point, 3 second point. */
typedef struct {
    uint32_t version, size;
    uint32_t step_index, step_count;
    uint32_t flags;          /* NC_ARRAY_LINEAR_* */
    uint32_t count;          /* the Number option: total items, original included */
    uint32_t name_count, reserved;
    double first[3];         /* WORLD; valid with NC_ARRAY_LINEAR_HAS_FIRST */
    uint8_t *names; size_t names_capacity, names_len; /* the objects, NUL-separated UTF-8 */
} NcArrayLinearState;

/* ArrayPolar (#705). step_index: 0 objects, 1 centre, 2 count, 3 fill angle, 4 accept. */
typedef struct {
    uint32_t version, size;
    uint32_t step_index, step_count;
    uint32_t flags;          /* NC_ARRAY_POLAR_* */
    uint32_t count;          /* zero until entered */
    uint32_t name_count, reserved;
    double center[3], fill;  /* fill in degrees */
    uint8_t *names; size_t names_capacity, names_len; /* the objects, NUL-separated UTF-8 */
} NcArrayPolarState;

/* Divide. step_index: 0 curves, 1 number. */
typedef struct {
    uint32_t version, size;
    uint32_t step_index, step_count;
    uint32_t role;           /* NC_DIVIDE_ROLE_* */
    uint32_t flags;          /* NC_DIVIDE_* */
    uint32_t name_count;
    uint32_t curve_count;    /* curves fed so far */
    double value;            /* the count, length or chord length; zero until entered */
    uint8_t *names; size_t names_capacity, names_len; /* the objects, NUL-separated UTF-8 */
} NcDivideState;

/* CrvDeviation overlap interval and markers. */
typedef struct {
    double u_start, u_end;
    double min_distance, max_distance;
    double start_a[3], start_b[3];
    double end_a[3], end_b[3];
    double min_a[3], min_b[3];
    double max_a[3], max_b[3];
    double min_u, min_v;
    double max_u, max_v;
} NcCrvDeviationInterval;

/* CrvDeviation. step_index: 0 first curve, 1 second curve, 2 markers until Enter. */
typedef struct {
    uint32_t version, size;
    uint32_t step_index, step_count;
    uint32_t role;           /* NC_CRV_DEVIATION_ROLE_* */
    uint32_t flags;          /* NC_CRV_DEVIATION_* */
    uint32_t name_count;
    uint32_t curve_count;
    uint32_t interval_count;
    uint32_t reserved;       /* zero */
    double min_distance, max_distance;
    uint8_t *names; size_t names_capacity, names_len;
    NcCrvDeviationInterval *intervals; size_t intervals_capacity;
} NcCrvDeviationState;

/* Revolve (#52). step_index: 0 curve, 1 axis start, 2 axis end, 3 start angle, 4 revolution. */
typedef struct {
    uint32_t version, size;
    uint32_t step_index, step_count;
    uint32_t pending_option; /* 1-based option whose value is being asked, 0: none */
    uint32_t flags;          /* NC_REVOLVE_* */
    uint32_t name_count;
    uint32_t reserved;       /* zero */
    double axis_start[3], axis_end[3], start_angle; /* valid with the NC_REVOLVE_HAS_* flags */
    uint8_t *names; size_t names_capacity, names_len; /* the profile, NUL-separated UTF-8 */
} NcRevolveState;

/* APPLIED: CREATE_POINT/CREATE_LINE/CREATE_CIRCLE/CREATE_BOX/CREATE_CYLINDER/CREATE_ELLIPSE/CREATE_RECTANGLE/CREATE_PLANAR_SURFACE revision > effect_revision, text = display name.
 * HIDE/LOCK/SHOW/UNLOCK/TRANSLATE text = changed count in canonical decimal
 * (HIDE/LOCK/TRANSLATE: no more than the name count); revision >= effect_revision (an attribute edit is journalled
 * and published by the next observed capture).
 * COPY_OBJECTS text = the created display names joined by ", " (empty: none); their
 * count <= names x vectors; revision > effect_revision exactly when one was created.
 * DELETE_OBJECTS text = removed count in canonical decimal (<= the effect's name
 * count); revision > effect_revision exactly when that count is nonzero, else equal. */
#define NC_OUTCOME_APPLIED 1u
#define NC_OUTCOME_FAILED 2u    /* revision == effect_revision; text = reason */
#define NC_OUTCOME_CANCELLED 3u /* revision == effect_revision; no text */

typedef struct { uint32_t slot, generation; } NcSession;

typedef struct { const uint8_t *text; size_t len; } NcText;

/* Host facts for one call, copied before the call returns. NULL means World Top
 * CPlane, "Millimeters", nothing selected. Plane values must be finite; the unit
 * is non-empty; selection entries are non-empty object names (<= 65536). */
typedef struct {
    uint32_t version, size;
    double origin[3], xaxis[3], yaxis[3], zaxis[3];
    const uint8_t *model_unit;
    size_t model_unit_len;
    const NcText *selection;
    size_t selection_len;
} NcContext;

typedef struct {
    uint32_t version, size;
    uint32_t command, reserved;
    uint64_t document_revision;
    const NcContext *context; /* read by begin (preselection) */
} NcSessionConfig;

typedef struct { int32_t status; NcSession session; } NcSessionResult;

/* request: nonzero and strictly increasing per session. document_revision: the
 * host's current revision, never below one the session already observed. */
typedef struct {
    uint32_t version, size;
    uint64_t request, document_revision;
    uint32_t kind, reserved;
    double point[3];          /* zero unless kind is NC_INPUT_POINT, NC_INPUT_TEXT_CURSOR or NC_INPUT_CURVE_POINT */
    const uint8_t *text;
    size_t text_len;
    const NcContext *context;
} NcInput;

/* One named curve's exact NURBS data (#curve-input). degree 1..NC_CURVE_MAX_DEGREE, rational 0/1,
 * knot_count = cv_count + degree - 1 (openNURBS form, non-decreasing, finite, increasing domain),
 * cvs = 4 doubles per control point (x*w, y*w, z*w, w; w > 0, exactly 1 when non-rational),
 * cv_count <= NC_CURVE_MAX_CVS. A malformed record returns NC_MALFORMED and, when it fits, its
 * refusal by name in out->message ("curve <name>: <reason>", message_len set either way).
 * Accepted only by a session whose state asks for curves; elsewhere NC_UNSUPPORTED. */
typedef struct {
    uint32_t version, size;
    uint64_t request, document_revision;
    uint32_t kind;            /* NC_INPUT_NURBS_CURVE */
    uint32_t flags;           /* NC_CURVE_* */
    uint32_t degree, rational;
    const uint8_t *name; size_t name_len; /* the document object, UTF-8, non-empty */
    const double *knots; size_t knot_count;
    const double *cvs; size_t cv_count;
    const NcContext *context;
} NcCurveInput;

/* Reports the outcome of the pending effect named by {request, effect}. */
typedef struct {
    uint32_t version, size;
    uint64_t request, effect, document_revision;
    uint32_t outcome, reserved;
    const uint8_t *text;
    size_t text_len;
} NcEffectResult;

/* A native executor's exclusive claim on the pending effect (#234). In: request,
 * effect, document_revision (the host's CURRENT revision, which must equal the
 * effect's base). Out on NC_OK only: effect_kind, effect_revision, point, copied
 * from the session. */
typedef struct {
    uint32_t version, size;
    uint64_t request, effect, document_revision;
    uint32_t effect_kind, reserved;
    uint64_t effect_revision;
    double point[3];
} NcClaim;

/* The object names of a pending effect (#234). In: request, effect. Out: count and
 * names_len (required bytes) on NC_OK and NC_CAPACITY; on NC_OK the names, separated
 * by single NUL bytes, no trailing NUL. Names are the selection the session took. */
typedef struct {
    uint32_t version, size;
    uint64_t request, effect;
    uint32_t count, reserved;
    uint8_t *names;
    size_t names_capacity, names_len;
} NcEffectNames;

/* The points of a pending effect (#219): CREATE_POINT one, CREATE_LINE {start, end},
 * COPY_OBJECTS its copy vectors (#224), every other effect none. In: request, effect, points_capacity (in points). Out:
 * count on NC_OK and NC_CAPACITY; on NC_OK `count` points copied. Read-only; refused
 * exactly as nc_session_effect_names. */
typedef struct {
    uint32_t version, size;
    uint64_t request, effect;
    uint32_t count, reserved;
    double (*points)[3];
    size_t points_capacity;
} NcEffectPoints;

/* One exact curve of a pending effect, or of the session's live preview (request = effect = 0).
 * In: request, effect, index (NC_OUT_CURVE_COUNT_ONLY asks only for count), the knot and cv
 * buffers with their capacities (cvs in control points of 4 doubles: x*w, y*w, z*w, w). Out:
 * count always; for a real index kind (NC_OUT_CURVE_*: the class to rebuild), join
 * (NC_OUT_JOIN_*), group (curves joined into one object share it, in index order), flags,
 * degree, rational and the required knot_count / cv_count (also on NC_CAPACITY); on NC_OK the
 * data copied. NC_OUT_CURVE_SOURCE: no data, the effect's source curve itself, unchanged.
 * An index >= count is NC_MALFORMED. Read-only; an effect refused exactly as
 * nc_session_effect_names. */
#define NC_OUT_CURVE_NURBS 0u
#define NC_OUT_CURVE_LINE 1u
#define NC_OUT_CURVE_ARC 2u
#define NC_OUT_CURVE_POLYLINE 3u
#define NC_OUT_JOIN_NEW 0u
#define NC_OUT_JOIN_MERGE 1u  /* replaces the effect's source curve */
#define NC_OUT_JOIN_JOINED 2u /* one segment of joined curve `group` */
#define NC_OUT_CURVE_SOURCE 1u
#define NC_OUT_CURVE_COUNT_ONLY 0xFFFFFFFFu
typedef struct {
    uint32_t version, size;
    uint64_t request, effect;
    uint32_t index, count;
    uint32_t kind, join, group, flags;
    uint32_t degree, rational;
    double *knots; size_t knot_capacity, knot_count;
    double *cvs; size_t cv_capacity, cv_count;
} NcEffectCurve;

/* Read-only snapshot of live Polygon session state for host preview/UI glue (#321). */
typedef struct {
    uint32_t version, size;
    uint32_t step_index;
    uint32_t pending_option;  /* 0 = none; otherwise 1 + option index */
    uint32_t num_sides;
    uint32_t flags;           /* NC_POLYGON_FLAG_* */
    uint32_t point_count;     /* 0, 1 or 2 */
    uint32_t reserved;
    double points[2][3];
} NcPolygonState;

/* Read-only snapshot of live Line session state for host preview/axis-constraint glue (#219). */
typedef struct {
    uint32_t version, size;
    uint32_t step_index;
    uint32_t pending_option;  /* 0 = none; otherwise 1 + option index */
    uint32_t mode;            /* NC_LINE_MODE_* */
    uint32_t flags;           /* NC_LINE_FLAG_* */
    uint32_t arg_count;       /* 0..=4 */
    uint32_t reserved;
    uint32_t arg_kinds[4];    /* NC_LINE_ARG_* */
    double args[4][3];        /* point xyz, or {number, 0, 0} for NC_LINE_ARG_NUMBER */
    double axis_origin[3];    /* valid when NC_LINE_FLAG_HAS_AXIS is set */
    double axis_dir[3];       /* valid when NC_LINE_FLAG_HAS_AXIS is set */
} NcLineState;

#define NC_BEVEL_PHASE_SELECT_EDGES 0u
#define NC_BEVEL_PHASE_EDIT_HANDLES 1u
#define NC_BEVEL_PICK_EDGES 0u    /* with CHAIN_OPEN and AUTO_CHAIN: the edge's chain */
#define NC_BEVEL_PICK_FACE 1u
#define NC_BEVEL_PICK_EDIT 2u
#define NC_BEVEL_PICK_PREVIOUS 3u /* feed the remembered edges, then END_QUERY */
#define NC_BEVEL_STATE_SHOW 1u
#define NC_BEVEL_STATE_PREVIEW 2u
#define NC_BEVEL_STATE_TRIM_AND_JOIN 4u
#define NC_BEVEL_STATE_AUTO_CHAIN 8u
#define NC_BEVEL_STATE_EDITING 16u
#define NC_BEVEL_STATE_CHAIN_OPEN 32u
#define NC_BEVEL_STATE_HAS_ANGLE 64u
#define NC_BEVEL_STATE_HAS_GAP 128u

/* Read-only snapshot of a live FilletEdge/ChamferEdge session (#232). */
typedef struct {
    uint32_t version, size;
    uint32_t phase, pick;         /* NC_BEVEL_PHASE_*, NC_BEVEL_PICK_* */
    uint32_t pending_option;      /* 0 = none; otherwise 1 + option index */
    uint32_t flags;               /* NC_BEVEL_STATE_* */
    uint32_t continuity;          /* 0 Position, 1 Tangency, 2 Curvature */
    uint32_t direction;           /* 0 Forward, 1 Backward, 2 Both */
    uint32_t edge_count;          /* always written, also on NC_CAPACITY */
    uint32_t reserved;
    double next_size, angle_tolerance, gap_tolerance; /* tolerances valid with HAS_* */
    double (*edges)[3];           /* caller-owned rows {edge_id, r0, r1}, in pick order */
    size_t edges_capacity;
} NcBevelState;

/* Caller-owned. Buffers may be NULL only with zero capacity. On NC_OK all output
 * fields are written: effect/effect_kind/effect_revision/point are zero unless
 * transition is NC_TRANSITION_EFFECT. */
typedef struct {
    uint32_t version, size;
    uint64_t request, document_revision;
    uint32_t transition, effect_kind;
    uint32_t flags, reserved;   /* NC_REPLY_*; reserved written as zero */
    uint64_t effect, effect_revision;
    double point[3];
    uint8_t *prompt;
    size_t prompt_capacity, prompt_len;
    uint8_t *message;
    size_t message_capacity, message_len;
} NcReply;

uint32_t nc_abi_version(void);
/* Creates a session and writes its first prompt (reply request 0). On any
 * failure no session exists. */
NcSessionResult nc_session_create(const NcSessionConfig *config, NcReply *out);
/* An NC_TRANSITION_EFFECT reply obliges the host to perform exactly that effect
 * against effect_revision and report it with nc_session_resolve BEFORE feeding
 * more input (feeds, including Cancel, return NC_BUSY meanwhile). The host must
 * not publish anything for a session it destroys with an effect pending. */
int32_t nc_session_feed(NcSession session, const NcInput *input, NcReply *out);
int32_t nc_session_feed_curve(NcSession session, const NcCurveInput *input, NcReply *out);
int32_t nc_session_resolve(NcSession session, const NcEffectResult *result, NcReply *out);
/* Claim the pending effect BEFORE touching the document, so a repeated or stale
 * delivery is refused before publication. NC_DUPLICATE if already claimed or
 * resolved; NC_STALE for an unknown effect/session or a revision other than the
 * effect's base. Refusals change nothing. The claimant must still resolve it. */
int32_t nc_session_claim(NcSession session, NcClaim *claim);
/* Read-only: never changes the session. Zero names for an effect that carries none.
 * NC_STALE/NC_DUPLICATE/NC_CLOSED as nc_session_resolve would refuse that effect. */
int32_t nc_session_effect_names(NcSession session, NcEffectNames *names);
/* Read-only, like nc_session_effect_names (#219). */
int32_t nc_session_effect_points(NcSession session, NcEffectPoints *points);
int32_t nc_session_effect_curve(NcSession session, NcEffectCurve *curve);
/* Read-only snapshot of live Polygon session state (#321). NC_UNSUPPORTED for other commands. */
int32_t nc_session_polygon_state(NcSession session, NcPolygonState *out);
/* Read-only snapshot of live Line session state (#219). NC_UNSUPPORTED for other commands. */
int32_t nc_session_line_state(NcSession session, NcLineState *out);
/* Read-only snapshot of live bevel session state (#232). NC_UNSUPPORTED for other commands;
 * NC_CAPACITY writes only edge_count. */
int32_t nc_session_bevel_state(NcSession session, NcBevelState *out);
/* Set per-session Cylinder sticky (radius, height) defaults supplied by the host
 * (single source of truth while the host compatibility path exists, #488).
 * Values must be finite and positive (else NC_MALFORMED). Returns NC_STALE for
 * unknown handles, NC_UNSUPPORTED for non-Cylinder sessions, NC_BUSY while an
 * effect is pending, NC_CLOSED if finished. */
int32_t nc_session_set_cylinder_sticky(NcSession session, double radius, double height);
/* The document's absolute tolerance (finite, positive) for a session that measures with it
 * (Extend; before the first answer). NC_UNSUPPORTED for other commands. */
int32_t nc_session_set_document_tolerance(NcSession session, double tolerance);
/* The live viewport cursor (WORLD, finite) for nc_session_effect_curve's preview
 * (request = effect = 0): display only, answers nothing. Extend's dynamic end, the live
 * Rectangle/Plane rectangle and the Box wireframe; NC_UNSUPPORTED
 * for other commands, NC_BUSY while an effect is pending, NC_CLOSED once finished. */
int32_t nc_session_set_preview_cursor(NcSession session, double x, double y, double z);
/* Read-only world points collected so far in an active session (#322, for host preview).
 * request and effect must be zero; NC_CLOSED once finished. */
int32_t nc_session_preview_points(NcSession session, NcEffectPoints *points);
/* Read-only snapshot of an active/awaiting Rectangle or Plane session (#320, #713). */
int32_t nc_session_rectangle_state(NcSession session, NcRectangleState *out);
/* Read-only snapshot of an active/awaiting ExtrudeCrv session (#229). NC_CAPACITY reports
 * name_count/names_len/point_count and writes neither buffer. */
int32_t nc_session_extrude_state(NcSession session, NcExtrudeState *out);
/* Read-only snapshot of an active/awaiting Loft session (#230). NC_CAPACITY reports
 * name_count/names_len and leaves the buffer untouched. */
int32_t nc_session_loft_state(NcSession session, NcLoftState *out);
int32_t nc_session_pipe_state(NcSession session, NcPipeState *out);
int32_t nc_session_revolve_state(NcSession session, NcRevolveState *out);
int32_t nc_session_array_state(NcSession session, NcArrayState *out);
int32_t nc_session_array_polar_state(NcSession session, NcArrayPolarState *out);
int32_t nc_session_array_linear_state(NcSession session, NcArrayLinearState *out);
/* Live preview: the copy offsets for the WORLD cursor as the second reference point; *count = 0
 * at any other step or with Preview=No. NC_CAPACITY when *count > capacity. */
int32_t nc_session_array_linear_preview(NcSession session, const double cursor[3],
                                        double (*out)[3], size_t capacity, size_t *count);
int32_t nc_session_divide_state(NcSession session, NcDivideState *out);
/* Transform family (Move, Copy, Rotate, Scale, Scale2D, Scale1D, Rotate3D, Mirror): the live-preview
 * matrix, four COLUMNS as in TRANSFORM_OBJECTS, for a WORLD cursor answering the current point step.
 * *present = 0: nothing to preview now. NC_UNSUPPORTED for other commands, NC_CLOSED once finished. */
int32_t nc_session_transform_preview(NcSession session, const double cursor[3], double out[4][3],
                                     uint32_t *present);
#define NC_CURVATURE_CURVE 1u
#define NC_CURVATURE_SURFACE 2u
#define NC_CURVATURE_RATIONAL 1u
#define NC_CURVATURE_CLOSED_U 2u
#define NC_CURVATURE_CLOSED_V 4u
/* Exact NURBS curve or surface target for an active `Curvature` session (#978). */
typedef struct {
    uint32_t version, size;
    uint32_t target_kind; /* NC_CURVATURE_CURVE or NC_CURVATURE_SURFACE */
    uint32_t flags;       /* bitmask of NC_CURVATURE_{RATIONAL,CLOSED_U,CLOSED_V} */
    uint32_t order_u;
    uint32_t order_v;     /* ignored when target_kind == NC_CURVATURE_CURVE */
    uint32_t reserved;
    const double *knots_u;
    size_t knots_u_len;
    const double *knots_v; /* NULL/0 when target_kind == NC_CURVATURE_CURVE */
    size_t knots_v_len;
    const double *cvs;
    size_t cvs_len;
} NcCurvatureTarget;
/* Attach an exact NURBS curve or surface target to an active `Curvature` session (#978).
 * Returns NC_STALE for unknown handles, NC_UNSUPPORTED for non-Curvature sessions,
 * NC_BUSY while an effect is pending, NC_CLOSED if finished, NC_MALFORMED on invalid inputs. */
int32_t nc_session_set_curvature_target(NcSession session, const NcCurvatureTarget *target);
/* Read-only snapshot of an active CrvDeviation session (#977). Callers must initialize
 * `version`, `size`, `reserved` (0), `names`, `names_capacity`, `intervals`, and
 * `intervals_capacity`. On NC_CAPACITY (exception to the reply-only rule), `name_count`,
 * `names_len`, and `interval_count` are written without writing either output buffer so
 * callers can reallocate and retry. `names` holds NUL-separated UTF-8 without trailing NUL. */
int32_t nc_session_crv_deviation_state(NcSession session, NcCrvDeviationState *out);
/* Valid in every state; the handle is stale afterwards and is never reissued.
 * Handles are lifetime checks, not capabilities: in-process callers can guess them. */
int32_t nc_session_destroy(NcSession session);
/* Live sessions, finished-but-undestroyed included. Diagnostic only. */
uint32_t nc_session_count(void);

/* Command catalog (#204), additive to ABI 1. One process-wide catalog of every
 * command the host registers, in registry order, with truthful executors. Built on
 * first use as "no adapter, every late provider loaded"; nc_catalog_configure
 * rebuilds it. Out texts are UTF-8 without NUL; on NC_CAPACITY every *_len is the
 * required size and nothing else is written. */
#define NC_NOT_FOUND 12        /* catalog: no command matches / not an alias */

#define NC_EXECUTOR_NATIVE 1u      /* command_core runs it (adapter enabled) */
#define NC_EXECUTOR_HOST 2u        /* the host's compatibility command runs it */
#define NC_EXECUTOR_UNAVAILABLE 3u /* catalogued but not runnable; reason says why */

#define NC_PROVIDER_BASE 0u     /* commands.py _build_registry */
#define NC_PROVIDER_IMPORT 1u   /* late command modules */
#define NC_PROVIDER_SOLID 2u
#define NC_PROVIDER_SURFACE 3u
#define NC_PROVIDER_FILE 4u
#define NC_PROVIDER_PRINT 5u
#define NC_PROVIDER_EXPORT 6u
#define NC_PROVIDER_DISPLAY 7u
#define NC_PROVIDER_LAYER 8u
#define NC_LATE_PROVIDERS 8u

typedef struct {
    uint32_t version, size;
    uint32_t document_adapter;  /* 0 or 1 */
    uint32_t provider_count;    /* <= NC_LATE_PROVIDERS */
    /* NC_PROVIDER_* ids of the late modules that loaded, in the order they
     * registered, each once; unused slots zero. Unlisted modules are unavailable. */
    uint8_t providers[NC_LATE_PROVIDERS];
} NcCatalogConfig;

typedef struct {
    uint32_t version, size;
    uint32_t index;     /* out: registry position */
    uint32_t executor;  /* out: NC_EXECUTOR_* */
    uint32_t command;   /* out: NC_COMMAND_* when native, else 0 */
    uint32_t provider;  /* out: NC_PROVIDER_* id */
    uint8_t *key;       /* out: registry key (lowercase name) */
    size_t key_capacity, key_len;
    uint8_t *name;      /* out: command name */
    size_t name_capacity, name_len;
    uint8_t *reason;    /* out: empty unless NC_EXECUTOR_UNAVAILABLE */
    size_t reason_capacity, reason_len;
} NcCatalogEntry;

typedef struct {
    uint32_t version, size;
    uint32_t implemented; /* out: 1 when the alias target is catalogued */
    uint32_t prefix;      /* out: macro prefix codepoint ('\'', '!', '_'), 0 when none */
    uint8_t *options;     /* out: inline options joined by spaces; empty unless implemented */
    size_t options_capacity, options_len;
    uint8_t *message;     /* out: "not implemented yet" line; empty when implemented */
    size_t message_capacity, message_len;
} NcCatalogAlias;

/* NC_MALFORMED (unknown/repeated id, count > capacity, nonzero unused slot, adapter
 * flag > 1) keeps the previous catalog. */
int32_t nc_catalog_configure(const NcCatalogConfig *config);
uint32_t nc_catalog_count(void);
/* NC_NOT_FOUND when index >= nc_catalog_count(). */
int32_t nc_catalog_entry(uint32_t index, NcCatalogEntry *out);
/* Typed name -> entry: exact name, implemented alias, best prefix, then a single
 * unambiguous fuzzy match. An unavailable entry is returned; the host refuses it. */
int32_t nc_catalog_resolve(const uint8_t *name, size_t len, NcCatalogEntry *out);
/* Default alias for a typed name (case-folded), or NC_NOT_FOUND. */
int32_t nc_catalog_alias(const uint8_t *name, size_t len, NcCatalogAlias *out);

/* Command controller (#206), additive to ABI 1. A returned-action loop: begin a
 * request, perform the returned action, report its outcome, repeat until
 * NC_ACTION_DONE. The host never decides policy (scripted names, alias options,
 * nesting, repeat targets, refusals); it only performs actions. Requests nest: a
 * command run by an action may begin another, and the innermost answers reports.
 * On NC_CAPACITY nothing advances; report NC_OUTCOME_REDELIVER with larger buffers. */
#define NC_REQUEST_LINE 1u   /* text = a submitted line; active = a command is active */
#define NC_REQUEST_START 2u  /* text = name; has_rest/rest = text typed after it */
#define NC_REQUEST_CANCEL 3u /* active = 1 with text = the active command's name */

#define NC_ACTION_LOG 1u      /* text: append to the history */
#define NC_ACTION_REPEAT 2u   /* text: the new Enter/Space repeat target */
#define NC_ACTION_DIALOG 3u   /* key: open its dialog; answer NC_OUTCOME_DIALOG_* */
#define NC_ACTION_CREATE 4u   /* key: fresh instance becomes active, log "<name>: <description>",
                               * clear the input buffer; nested: keep the old one to restore */
#define NC_ACTION_BEGIN 5u    /* call begin; answer STEP (or RAISED, then re-raise after DONE) */
#define NC_ACTION_FEED 6u     /* text: call feed; answer STEP, BAD_INPUT or ERROR */
#define NC_ACTION_GATE 7u     /* text: line, key: candidate; answer GATE with NC_GATE_* bits */
#define NC_ACTION_CLEAR 8u    /* no active command; clear the input buffer */
#define NC_ACTION_RESTORE 9u  /* restore the command a nested CREATE replaced */
#define NC_ACTION_DONE 10u

#define NC_OUTCOME_ACK 1u
#define NC_OUTCOME_STEP 2u          /* done; text = message (empty: none) */
#define NC_OUTCOME_BAD_INPUT 3u     /* text = str(ValueError) */
#define NC_OUTCOME_ERROR 4u         /* text = repr(exception) */
#define NC_OUTCOME_DIALOG_OPENED 5u
#define NC_OUTCOME_DIALOG_NOT_OPENED 6u /* also: no dialog registered */
#define NC_OUTCOME_DIALOG_FAILED 7u /* text = repr(exception) */
#define NC_OUTCOME_GATE 8u
#define NC_OUTCOME_RAISED 9u        /* the action raised; remaining actions undo a nested run */
#define NC_OUTCOME_REDELIVER 10u    /* re-send an action refused with NC_CAPACITY */

#define NC_GATE_PENDING_OPTION 1u
#define NC_GATE_FREE_TEXT 2u        /* the active step is TEXT or NAME */
#define NC_GATE_NAMES_OBJECT 4u     /* a selection step, and an object has this name */
#define NC_GATE_OPTION_MATCH 8u
#define NC_GATE_CANDIDATE_HAS_STEPS 16u
#define NC_CONTROLLER_DEPTH 32u     /* unfinished requests at once; more is NC_LIMIT */

typedef struct {
    uint32_t version, size;
    uint32_t kind, active, has_rest, reserved;
    const uint8_t *text;
    size_t text_len;
    const uint8_t *rest;
    size_t rest_len;
} NcControllerRequest;

typedef struct {
    uint32_t version, size;
    uint32_t kind, done, gate, reserved;
    const uint8_t *text;
    size_t text_len;
} NcControllerOutcome;

typedef struct {
    uint32_t version, size;
    uint32_t kind;     /* out: NC_ACTION_* */
    uint32_t executor; /* out: CREATE's NC_EXECUTOR_* */
    uint32_t nested;   /* out: CREATE inside the active command */
    uint32_t reserved;
    uint8_t *text;
    size_t text_capacity, text_len;
    uint8_t *key;
    size_t key_capacity, key_len;
} NcControllerAction;

/* NC_LIMIT past NC_CONTROLLER_DEPTH; NC_MALFORMED for a bad record or kind. */
int32_t nc_controller_begin(const NcControllerRequest *request, NcControllerAction *out);
/* NC_STALE with no open request; NC_MALFORMED for an outcome that does not answer
 * the last action (nothing changes). */
int32_t nc_controller_report(const NcControllerOutcome *outcome, NcControllerAction *out);

/* Selection family (#223), first slice, additive to ABI 1 (exports 17-18). Stateless:
 * the host reports one row per named document object; the native policy returns the
 * rows to select (the selection is REPLACED) and the report line. */
#define NC_SELECT_ALL 1u
#define NC_SELECT_NONE 2u
#define NC_SELECT_INVERT 3u
#define NC_SELECT_CURVES 4u
#define NC_SELECT_SURFACES 5u
#define NC_SELECT_POLYSURFACES 6u
#define NC_SELECT_POINTS 7u
#define NC_SELECT_CLOSED_CURVES 8u
#define NC_SELECT_OPEN_CURVES 9u
#define NC_SELECT_NAME 10u      /* property family: ADD to the selection; arguments[0] = pattern */
#define NC_SELECT_GROUP 11u     /* arguments[0] = exact group name (groups = the group table) */
#define NC_SELECT_KEY 12u       /* arguments[0] = key pattern (? * ~) */
#define NC_SELECT_VALUE 13u     /* arguments[0] = value pattern */
#define NC_SELECT_KEY_VALUE 14u /* arguments[0..2] = key and value patterns, same row */
#define NC_SELECT_LAYER 15u     /* arguments[0] = layer name/pattern; groups = the LAYER table */
#define NC_SELECT_LAST 16u      /* arguments = {"1"|"0" deselect-others, history names...}; none = no history */
#define NC_SELECT_PREVIOUS 17u
#define NC_SELECT_DUPLICATES 18u
#define NC_SELECT_WORD 19u      /* one answer at Select's prompt; NC_APPLY_NONE + no report = Enter ends */
#define NC_SELECT_CLOSED_SURFACES 21u /* SelClosedSrf: type filter like 4-9 */
#define NC_SELECT_OPEN_SURFACES 22u /* SelOpenSrf: type filter like 4-9 */
#define NC_SELECT_CLOSED_POLYSURFACES 23u /* SelClosedPolysrf: type filter like 4-9 */
#define NC_SELECT_OPEN_POLYSURFACES 24u /* SelOpenPolysrf: type filter like 4-9 */
#define NC_SELECT_EXTRUSIONS 25u /* SelExtrusion: type filter like 4-9 */
#define NC_SELECT_MESHES 26u     /* SelMesh: type filter like 4-9 */
#define NC_SELECT_LINES 27u      /* SelLine: type filter like 4-9 */
#define NC_SELECT_POLYLINES 28u  /* SelPolyline: type filter like 4-9 */
#define NC_SELECT_PLANAR_CURVES 29u /* SelPlanarCrv: type filter like 4-9 */
#define NC_SELECT_PLANAR_SURFACES 30u /* SelPlanarSrf: type filter like 4-9 */
#define NC_SELECT_TRIMMED_SURFACES 31u /* SelTrimmedSrf: type filter like 4-9 */
#define NC_SELECT_UNTRIMMED_SURFACES 32u /* SelUntrimmedSrf: type filter like 4-9 */
#define NC_SELECT_SHORT_CURVES 33u /* SelShortCrv: arguments[0] limit; length text in fingerprint */
#define NC_SELECT_SMALL 34u /* SelSmall: arguments limit, OmitPoints; diagonal in fingerprint */
#define NC_SELECT_ID 20u        /* arguments[0] = object ID; fingerprint carries Attributes.Id */
#define NC_SELECT_BAD_OBJECTS 35u /* visible, unlocked objects failing the validity check (#999) */
#define NC_SELECT_NON_MANIFOLD 36u /* visible, unlocked, non-abnormal non-manifold breps/meshes */
#define NC_SELECT_ALL_DUPLICATES 40u /* SelDupAll: 18 with the first of each group too */
#define NC_SELECT_OPEN_MESHES 48u /* SelOpenMesh: type filter like 4-9 */
#define NC_SELECT_CLOSED_MESHES 49u /* SelClosedMesh: type filter like 4-9 */
/* 15-19 return their report from nc_selection_compute; rows past object_count +
 * before_count are arguments[]. */
#define NC_OBJECT_OTHER 0u      /* kind: the rhino3dm geometry class */
#define NC_OBJECT_CURVE 1u
#define NC_OBJECT_POINT 2u
#define NC_OBJECT_BREP 3u
#define NC_OBJECT_EXTRUSION 4u
#define NC_OBJECT_MESH 5u
#define NC_OBJECT_HIDDEN 1u     /* flags */
#define NC_OBJECT_LOCKED 2u
#define NC_OBJECT_CLOSED 4u
#define NC_OBJECT_CLOSED_UNKNOWN 8u
#define NC_OBJECT_ABNORMAL 16u  /* mode is not Normal, Hidden or Locked */
#define NC_OBJECT_LINEAR 32u    /* curve IsLinear() */
#define NC_OBJECT_POLYLINE 64u  /* curve IsPolyline() */
#define NC_OBJECT_PLANAR 128u   /* curve IsPlanar() / single-face brep Faces[0].IsPlanar() */
#define NC_OBJECT_TRIMMED 256u  /* single-face brep whose IsSurface is false */
#define NC_OBJECT_SHAPE_UNKNOWN 512u /* the four shape facts above were unreadable */
/* NC_OBJECT_CLOSED / _UNKNOWN also carry a brep or extrusion IsSolid. */
#define NC_OBJECT_INVALID 1024u  /* failed kernel/openNURBS validity check */
#define NC_OBJECT_NON_MANIFOLD 2048u /* brep or mesh edge shared by 3 or more faces */
#define NC_APPLY_VIEWPORT 1u    /* apply through the viewport session (refuse without one) */
#define NC_APPLY_DOCUMENT 2u    /* apply on the document context */
#define NC_APPLY_ADD 3u         /* apply on the document context; rows >= object_count are before[] */
#define NC_APPLY_NONE 0u        /* refused: print the report instead */

typedef struct {
    const uint8_t *name;
    size_t name_len;
    uint32_t kind, flags, faces;
    uint32_t layer;             /* Attributes.LayerIndex */
    const uint32_t *groups;     /* group-table indices */
    size_t group_count;
    const NcText *user_text;    /* key, value, key, value, ... */
    size_t user_text_count;
    const uint8_t *fingerprint; /* SelDup: the host's shape+position fingerprint; NULL unreadable */
    size_t fingerprint_len;
} NcSelectionObject;

typedef struct {
    uint32_t version, size;
    uint32_t command;
    uint32_t apply;                 /* out (compute): NC_APPLY_* */
    const NcSelectionObject *objects;
    size_t object_count;
    const NcText *before;           /* the selection before the command */
    size_t before_count;
    const uint32_t *wanted;         /* report: the rows compute returned */
    size_t wanted_count;
    const NcText *found;            /* report: the names the host's apply found */
    size_t found_count;
    uint32_t *rows;                 /* out (compute): rows to select, in order */
    size_t rows_capacity, rows_len; /* rows_len is the required count on NC_CAPACITY */
    uint8_t *report;                /* out (report): the line */
    size_t report_capacity, report_len;
    uint32_t has_report, reserved;  /* has_report 0: the command prints nothing */
    const NcText *groups;           /* property commands: the document group table */
    size_t group_count;
    const NcText *arguments;        /* property commands: the typed answers */
    size_t argument_count;
} NcSelectionRequest;

int32_t nc_selection_compute(NcSelectionRequest *request);
int32_t nc_selection_report(NcSelectionRequest *request);

#define NC_THRESHOLD_PROMPT_ONLY 0u
#define NC_THRESHOLD_LINE 1u
typedef struct NcThresholdRequest {
    uint32_t version, size, command, input;
    const uint8_t *text;
    size_t text_len;
    double limit;          /* in/out */
    uint32_t omit_points;  /* in/out, 0/1 */
    uint32_t done;         /* out */
    uint8_t *prompt;
    size_t prompt_capacity, prompt_len;
    uint8_t *message;
    size_t message_capacity, message_len;
    uint32_t has_message, reserved;
} NcThresholdRequest;
/* SelShortCrv / SelSmall prompt session step; answers persist host-side only when done. */
int32_t nc_selection_threshold(NcThresholdRequest *request);

/* Mode families (#729 HideSwap/LockSwap, #730 ShowSelected/UnlockSelected): one
 * decision over a snapshot of object modes (0 Normal, 1 Hidden, 2 Locked; any other
 * byte never changes). `targets` are snapshot rows: the preselection at BEGIN, the
 * prompt's objects at CONFIRM (selected forms only). On NC_OK `outcome` is READY
 * (`new_modes` holds every row's Mode, `changed` rows differ), NO_CHANGE (no Undo
 * record; an empty message is silent) or PROMPT (open the selection prompt). On
 * NC_CAPACITY only message_len is written. NC_MALFORMED writes nothing. */
#define NC_MODE_PLAN_HIDE_SWAP 1u
#define NC_MODE_PLAN_LOCK_SWAP 2u
#define NC_MODE_PLAN_SHOW_SELECTED 3u
#define NC_MODE_PLAN_UNLOCK_SELECTED 4u
#define NC_MODE_PLAN_BEGIN 0u
#define NC_MODE_PLAN_CONFIRM 1u
#define NC_MODE_PLAN_READY 0u
#define NC_MODE_PLAN_NO_CHANGE 1u
#define NC_MODE_PLAN_PROMPT 2u

typedef struct NcModePlanRequest {
    uint32_t version;
    uint32_t size;
    uint32_t operation;
    uint32_t phase;
    const uint8_t *modes;
    size_t count;
    const uint32_t *targets;
    size_t target_count;
    uint8_t *new_modes;
    uint32_t outcome;
    uint32_t changed;
    uint8_t *message;
    size_t message_capacity;
    size_t message_len;
} NcModePlanRequest;

int32_t nc_mode_plan(NcModePlanRequest *request);

/* PlanarSrf (#715): native/command_core/src/other_commands/planarsrf_plan.rs drives the V1
 * session over the resolved selection. One row per selected item. PLAN: outcome DONE with
 * the message (no usable / no closed curve), or BUILD with build[i] = 1 for the rows the
 * host hands to its exact planar-surface builder. RESULT (after the host built `built`
 * surfaces; names = each row's name followed by NUL): DONE with the message to print
 * (empty = silent). NC_CAPACITY sets message_len; retry with a larger buffer. */
#define NC_PLANARSRF_CURVE 1u
#define NC_PLANARSRF_CLOSED 2u
#define NC_PLANARSRF_PLAN 0u
#define NC_PLANARSRF_RESULT 1u
#define NC_PLANARSRF_BUILD 0u
#define NC_PLANARSRF_DONE 1u

typedef struct NcPlanarSrfPlan {
    uint32_t version;
    uint32_t size;
    uint32_t phase;
    uint32_t outcome;
    const uint8_t *rows;
    size_t count;
    const uint8_t *names;
    size_t names_len;
    size_t built;
    uint8_t *build;
    uint8_t *message;
    size_t message_capacity;
    size_t message_len;
} NcPlanarSrfPlan;

int32_t nc_planarsrf_plan(NcPlanarSrfPlan *request);

/* Dir: native/command_core/src/other_commands/dir_plan.rs decides the offered options, what
 * an option or typed text means, and every message. `kinds` has one byte per object showing
 * a direction; `text` is those objects' names, then the typed text, joined by NUL. Writes
 * the action digit, comma-separated rows, one NUL and the message; returns the length, or a
 * negated NC_MALFORMED / NC_CAPACITY with nothing written. */
#define NC_DIR_CURVE 0u
#define NC_DIR_SURFACE 1u
#define NC_DIR_OPTIONS 0u
#define NC_DIR_SHOWN 1u
#define NC_DIR_OPTION 2u
#define NC_DIR_INPUT 3u
ptrdiff_t nc_dir_plan(uint32_t phase, size_t flipped, const uint8_t *kinds, size_t count,
                      const uint8_t *text, size_t text_len, uint8_t *out, size_t capacity);

/* Layer commands: native/command_core/src/layer_commands.rs decides ChangeToCurrentLayer,
 * CopyToLayer, MatchLayer, SetLayerToObject, OneLayerOn, OneLayerOff, DupLayer and
 * SelLayerNumber from a tab/newline request and writes the encoded plan. Returns the length
 * written, or -NC_MALFORMED / -NC_CAPACITY (nothing written). */
#define NC_LAYER_CHANGE_TO_CURRENT 1u
#define NC_LAYER_COPY_TO_LAYER 2u
#define NC_LAYER_MATCH_LAYER 3u
#define NC_LAYER_SET_LAYER_TO_OBJECT 4u
#define NC_LAYER_ONE_LAYER_ON 5u
#define NC_LAYER_ONE_LAYER_OFF 6u
#define NC_LAYER_DUP_LAYER 7u
#define NC_LAYER_SEL_LAYER_NUMBER 8u
ptrdiff_t nc_layer_plan(const uint8_t *input, size_t len, uint8_t *out, size_t capacity);

#ifdef __cplusplus
}
#endif
#endif
