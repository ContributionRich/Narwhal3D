# Narwhal pure-core

> **Note.** References below to a Python or Blender host, tooling or test are historical: that code has been removed, and the application is now the native Rust host only.

This dependency-free Rust crate contains checked implementations for Narwhal 3D's
pure interchange and parsing modules. Optional accelerators are performance-qualified.
Owner-approved native-only retirements additionally consolidate complete computation and
rejection ownership in Rust; their small-call FFI costs are reported, never hidden behind
a duplicate Python implementation. See `docs/RUST_RETIREMENT_11.md`.

Current production routing:

| operation | production route | measured reason |
|---|---|---|
| STL encode | Rust | 1.31× faster at 100k triangles |
| OBJ decode | Rust | 1.67× faster on a 1.8 MB file |
| DXF decode | required Rust, exact ordered results and errors | 20k LINEs: 157.7 ms original Python, 87.5 ms required native; old optional native 53.0 ms but different dictionary order; layer-heavy and tiny inputs can regress |
| length parsing | Rust | about 1.14× faster |
| calculator | Rust only, including grammar errors and domain/overflow classification | exact owned literals; no Python expression replay; mixed corpus faster, tiny literals retain FFI overhead |
| coordinate/scalar/angle parsing | Rust only, including all grammar failures and top-level split | exact CPython-compatible norm, finite-result safety; CPlane callbacks/presentation stay host glue |
| Blend endpoint control-point solve | required Rust for all25 continuity pairs | exact Bernstein endpoint identities; high orders faster, low-order FFI cost intentionally retained without duplicate Python solver |
| Join endpoint chaining | Rust only (empty sets still check binding) | indexed search replaces Python quadratic scans; compensated distance preserves exact tolerance decisions |
| macro tokenize | Rust only at every supported length | Python tokenizer retired; ~259-byte probe about 1.4× faster, tiny 5-byte repeated probe about 3.6× slower (~8 µs versus ~2 µs), not a universal speedup |
| macro string plan | checked Rust at every size and semantic refusal | no tokenization/build-plan replay; separate public hand-built-token compatibility API remains |
| print-width file parsing | Rust only | short-file Python bypass and parser retired; Python retains file decoding |
| length display formatting | Rust only | decimal/fraction/feet-inch rounding, reduction, rendering and rejection in Rust; Python retains coercion/exception mapping |
| closed (periodic) curve interpolation | Rust from 3 points | 1.4× faster end to end at 4 points, 3.3× at 64 |
| Curve control-point preview sampling | required Rust at all supported sizes | full adapter: 52.7 to 10.8 us at four controls, 1488.8 to 49.7 at thirty; exact platform captures |
| planar-loop ear clipping and signed area | required Rust at all supported sizes | exact partial/order results; 100-point star 1752 to 45.4 us; tiny square 1.70 to 6.25 us |
| Near snap nearest point on a curve | Rust for a `NurbsCurve` (its analytic line/arc/circle targets included); other curves stay in Python | 8× faster on a circle, 45× on a 4-point cubic, 44× at 40 points; bit-identical point (openNURBS evaluation order) |
| Exact nearest point on a line, arc or circle, and whether the search reached it (`nearest.closest_point_on_curve`, `PreparedCurve`, `near_point` through `native_nearest.primitive_target` / `accept`) | required Rust (`nearest_primitive.rs`) | the point is the search target, so the parameter still comes from the original curve; circles repeat openNURBS' arithmetic bit for bit; the host reports the shape the SDK recognises |
| uniform curve samples for previews and wireframes (`bridge.sample_curve_xyz`) | Rust for a `NurbsCurve`; other curves stay in Python | 5.7× faster at 49 samples, 11× at 217, 14× at 553 (InterpCrv preview); bit-identical to `PointAt` |
| curve display tessellation (`bridge._display_samples`) | Rust only, for every curve class: a `NurbsCurve` from its knots and control points, an `ArcCurve`, `LineCurve`, `PolylineCurve` or `PolyCurve` from its `Encode()` record with the class's own openNURBS evaluator; the retired Python route's answers are frozen in `tests/nurbs_golden.rs` and `tests/display_record_frozen.rs`; a curve Rust does not read is refused by name and draws nothing | 11.9× faster over 300 open cubics, 5.7× on a circle, 14.8× on a 40-point zigzag (against the retired route); bit-identical parameters and points on Linux/glibc, see below |
| Rebuild least-squares fit (`rebuild._fit`) | required Rust; no Python numeric replay | 30× faster per fit (40 points, 801 samples: 21.7 → 0.73 ms); bit-identical control points |
| arc length of a curve or a part of it (`native_arclength.length_of`, `PreparedLength.total`) | Rust only, read from the curve's `Encode()` record (`narwhal_pure_core_curve_length_table_record_v1`): a line and an arc in closed form, any other curve by one 24-point Gauss-Legendre rule per piece between its breaks, as the retired route did; a whole curve of another class that openNURBS reads as a line or an arc keeps openNURBS's closed form (host); an unread curve or a range outside the curve is refused by name | not timed |
| point at arc length (`native_arclength.PreparedLength.parameters_at`) | Rust only, for every curve class read from its `Encode()` record (`narwhal_pure_core_parameters_at_lengths_record`), the table's end branch included; a length outside the curve is refused by name (ValueError); the retired route's answers are frozen in `tests/arclength_golden.rs` and `tests/arclength_record_frozen.rs` | 58× faster for 799 lengths on a 30-point cubic (against the retired route); Rebuild to 40 points 2.0 s → 0.64 s; bit-identical parameters on Linux/glibc (only `+ − × ÷` and `sqrt`, no libm transcendental) |
| STL decode API | Python | generic triangle-tuple reshaping was 24.9% slower |
| STL Import parse+weld | Rust at ≥50 kB | fused indexed output measured 3.8–4.3× faster at 1k–100k triangles |
| OBJ encode | Python | native path was 2.18× slower |
| curve/curve intersection recursion (`intersect.curve_curve` after its overlap test; `native_intersect.point_hits`, behind Trim, Split, Intersect, Chamfer and Extend) | Rust only, on every platform: two `NurbsCurve`s as arrays; any pair with an `ArcCurve`, `PolylineCurve`, `LineCurve` or `PolyCurve` of these (nested up to 8 deep) read from its `Encode()` record (user data skipped). A `BrepEdge`, an invalid curve or a declined record is refused by name (`CurveIntersectRefused`); the Python recursion, platform gates and runtime parity are retired | two 20-point cubics 54.9 → 0.66 ms, Polyline × 12-point cubic 442 → 1.2 ms, 60 polycurve pairs 17.2 s → 70 ms; bit-identical hits to the retired Python recursion, frozen in `curvex_arc_frozen.rs` (245 arc pairs), `curvex_record_witnesses.rs` and `curvex_host_cases.rs` (`Split`, `GetBBox` and `Evaluate` of `ON_NurbsCurve`, `ON_ArcCurve` (via `ON_Arc::GetNurbForm`), `ON_PolylineCurve`, `ON_LineCurve` and `ON_PolyCurve`, and `Intersection.LineLine`, ported from the openNURBS rhino3dm 8.35.0 pins, no fused multiply-add) |
| closest points on a `PolylineCurve` (what Polyline and Rectangle make; `native_nearest.search` / `search_many`, behind Near, overlap tests and `nearest.PreparedCurve`) | Rust for a valid `PolylineCurve`, read from its `Encode()` record, on a qualified platform (Linux x86-64; `check_pure_core.py` pins the witness answers) whose loaded rhino3dm passes a one-time PointAt/DerivativeAt parity check (~12 ms); any refusal, other curves, platforms and SDK builds use the SDK callback search | 121 queries on a Rectangle 71 → 0.4 ms (`closest_many`, one call); bit-identical to the callback search (same Rust search; `ON_PolylineCurve::Evaluate` for the point and first derivative, no fused multiply-add) |
| NURBS curve read for the Rust adapters (`nurbs_data.arrays`) | Rust checks the whole `curve.Encode()` record (framing, CRCs, every `ON_NurbsCurve::Write` field) on a qualified platform (Linux; `check_pure_core.py` pins the witness doubles); unrecognised records, other platforms and a missing library read point by point | 9.3× faster at 67 control points (481 → 52 µs), 12.6× at 200; byte copies only, bit-identical to `Knots`/`Points` |
| LineCurve samples for snap targets, previews and wireframes (`native_nearest.sample`) | Rust for a `LineCurve` on a qualified platform (Linux x86-64; `check_pure_core.py` pins the witness samples) whose loaded rhino3dm passes a one-time `PointAt` parity check on witness lines; other curves, platforms and SDK builds call `PointAt` | 17× faster for 129 samples (827 → 48 µs), parity check ~9 ms once; bit-identical to rhino3dm's `PointAt` (openNURBS `ON_LineCurve::Evaluate` / `ON_Line::PointAt` order, no fused multiply-add) |
| PolylineCurve samples for snap targets, previews and wireframes (what Polyline and Rectangle make; `native_nearest.sample`) | Rust for a `PolylineCurve` of at most 8 points per sample, read from its `Encode()` record, on a qualified platform (Linux x86-64; `check_pure_core.py` pins the witness samples) whose loaded rhino3dm passes a one-time `PointAt` parity check on witness polylines; longer polylines (their record costs more than `PointAt` saves), other curves, platforms and SDK builds call `PointAt` | 25× faster for 129 samples on a Rectangle (828 → 34 µs; its snap target 885 → 111 µs), parity check ~6 ms once; bit-identical to rhino3dm's `PointAt` (openNURBS `ON_PolylineCurve::Evaluate`, ported in `curvex.rs`, no fused multiply-add) |
| PolyCurve samples for snap targets, previews and wireframes (what Join and Trace Picture make; `native_nearest.sample`) | Rust for a `PolyCurve` of `LineCurve`, `PolylineCurve`, `NurbsCurve` and nested `PolyCurve` segments with at most one span per 2 samples, read from its `Encode()` record, on a qualified platform (Linux x86-64; `check_pure_core.py` pins the witness samples) whose loaded rhino3dm passes a one-time `PointAt` parity check on witness polycurves; other segment classes (an `ArcCurve` from a file), more spans (their record costs more than `PointAt` saves), invalid `m_t`, other curves, platforms and SDK builds call `PointAt` | 18× faster for 129 samples of a line + polyline + cubic (849 → 48 µs; its snap target 858 → 89 µs), 2.3× at 64 cubic segments, parity check ~5 ms once; bit-identical to rhino3dm's `PointAt` (openNURBS `ON_PolyCurve::Evaluate` over the line, polyline and NURBS evaluators, no fused multiply-add) |
| free-form curve offset fit (`offset._compact_offset` through `native_nearest.offset_fit`, behind Offset and its preview) | Rust for a `NurbsCurve` of degree >= 2 read from its `Encode()` record: the smooth fit, and the boundary-preserving fit for full-multiplicity interior knots, offset cusps and kinked closed seams (`offset_boundary.rs`, with `ON_NurbsCurve::Trim` and the Sharp apex's line-line intersection in `nurbs_trim.rs`), including its refusals; on a qualified platform (Linux x86-64; `check_pure_core.py` pins the witness fits) whose loaded rhino3dm passes a one-time parity check against the Python route (~0.57 s); degenerate tangents, near-singular apexes and every other curve keep the Python route | 52x faster for a 12-point open cubic (162 -> 3.1 ms), 45x for a 14-point closed cubic (230 -> 5.1 ms), 82x for a cubic with two C0 corners (146 -> 1.8 ms), 66x for a wave through two cusps (168 -> 2.6 ms); bit-identical control points, knots and deviation |
| DXF curve approximation (`export_commands._approx_points` through `native_nearest.dxf_approx_points`, the POLYLINE Export writes for a free-form curve) | Rust for a curve whose `Encode()` record is an `ON_NurbsCurve`: the chord test at the quarter, half and three-quarter points and the halving to depth 18, with `nearest::Nurbs` as `PointAt`; on a qualified platform (Linux x86-64; `check_pure_core.py` pins the witness points) whose loaded rhino3dm passes a one-time parity check against the Python route (~0.1 s, on the first DXF export); other curves, platforms and SDK builds keep the Python route | 80-90x faster over random curves (a 20-point cubic at 1e-3: 36 -> 0.4 ms); bit-identical points |
| curve input rules (`curve_inputs.py` through `native_pure.curve_input`, the rail, section and other curve prompts) | Required Rust with no Python fallback: which name, segment, edge and viewport references are well formed, the ends of a straight segment under its original index, which sources may supply an edge, when a remembered pick is stale, and the order of individually picked curves. The launcher refuses a library without these functions; without the launcher the adapter raises `NativeCurveInputError`, which is not a `CurveInputError`, so no command skips it as a bad curve. Reading the document and copying the exact curve stay in the host |
| surface offset (`native_nearest.surface_offset_fit`, behind OffsetSrf) | Rust for a `NurbsSurface` read from its `Encode()` record: the refinement rounds (`ON_NurbsSurface::InsertKnot`), the control net moved along `ON_Surface::EvNormal` (with its singular-point branch) at the Greville abscissae, the 25 x 25 check against the true offset and the fold test, returned as an archive record `CommonObject.Decode` reads; the only route (the Python twin is retired; its answers on 187 offsets are frozen in `tests/fixtures/surface_offset_random_linux.txt`); periodic knot vectors are refined in Rust too (`ON_NurbsCurve::InsertKnot` restores periodic form); a zero weight, a non-finite evaluation or a record it does not read is refused by name (`SURFACE_OFFSET_DECLINED`), and a refinement past `MAX_SURFACE_CVS` (4M control points) too (`SURFACE_OFFSET_TOO_LARGE`) | 36x faster for a 6x6 cubic bump at tolerance 1e-2 (137 -> 3.8 ms), 33x for a 10x10 bump (276 -> 8.3 ms), 37x for a sphere (134 -> 3.7 ms); measured against the retired Python route |
| closed planar curve area, centroid and measurement arithmetic (`analysis.planar_curve_area_centroid`, `curve_plane`, `combine_centroids`, `angle_between` through `native_nearest`, behind Area, AreaCentroid, Angle and the object details' Area row) | Required Rust on all platforms with no Python fallback (missing library raises `NativeNearestError`): Newell's plane fit (`narwhal_pure_core_curve_plane_v1`), Green's theorem at 12- and 24-point Gauss-Legendre per knot span (`narwhal_pure_core_planar_area_centroid`), every control point checked against that plane, centroid combination with error propagation (`narwhal_pure_core_combine_centroids_v1`) and vector angle (`narwhal_pure_core_angle_between_v1`); `IsClosed`/point sampling stay rhino3dm SDK reads; frozen witness captures in `check_pure_core.py` qualify Linux x86-64 and Windows MSVC | 75x faster for a periodic cubic through 12 points (8.7 -> 0.12 ms), 103x through 300 points (197 -> 1.9 ms), 45x for a rectangle (3.4 -> 0.08 ms), 60x for a 40-segment joined curve (28 -> 0.47 ms); bit-identical area, centroid and errors |
| Library asset placement and subset (`library_geometry._insert_prepared`, `_clone_subset` through `native_pure.library_*`) | Required Rust with no Python fallback: the base point (bottom centre of the exact world box), the unit factor (openNURBS' own values, and a custom unit's stored scale), the placement on the insertion plane (`narwhal_pure_core_library_insertion_v1`), which objects an asset copy keeps (`narwhal_pure_core_library_subset_v1`) and which copies record their exact master (`narwhal_pure_core_library_snapshot_actions_v1`); the host reads boxes and copies geometry | not a speed route |
| surface display grid (`bridge._build_grid` through `native_nearest.surface_grid`, the display mesh of a surface and of each curved brep face OCCT does not tessellate) | Rust for a `NurbsSurface`, or a `BrepFace` whose underlying `NurbsSurface` gives the face's own bits at an off-diagonal node and four grid nodes, read from its `Encode()` record with the surface offset's `Evaluate` / `EvNormal` ports; on a qualified platform (Linux x86-64; `check_pure_core.py` pins the witness grids) whose loaded rhino3dm passes a one-time parity check (~3 ms); other surface types and transposed faces keep `PointAt` / `NormalAt` | 12x faster for a sphere's 73 x 73 display grid (80 -> 6.8 ms, as a surface or a brep face); bit-identical points and normals |
| single untrimmed surface parameter samples (`ai_modeling.sample_surface` through `native_nearest.surface_samples_v1`, `narwhal_pure_core_surface_samples_v1`) | Rust only, for up to 32 explicit raw `(u, v)` pairs on an `ON_NurbsSurface`, `ON_PlaneSurface`, `ON_RevSurface`, or `ON_Extrusion` read from its `Encode()` record, reusing the internal `surface_offset::evaluate` / `Analytic::evaluate` evaluators to return `[P.xyz, dP/du.xyz, dP/dv.xyz, N.xyz]` with zero/parallel/singular/out-of-domain/invalid-record refusals writing nothing; no Python fallback | exact closed-form derivative & normal controls verified via `tests/surface_samples_v1.rs` and `PURE_CORE_SURFACE_SAMPLES_PROBE` |
| surface display grid lines (`bridge._surface_axis_params` through `native_nearest.surface_display_params`, where the display grid of a surface and of each curved brep face OCCT does not tessellate falls in each direction) | Rust only, for a `NurbsSurface`, `PlaneSurface`, `RevSurface` or `Extrusion`, or a `BrepFace` with its underlying surface's domains and closure that evaluates as it at two off-diagonal points, read from its `Encode()` record: the middle iso-curve's length, the knot lines, and the turn route over three iso-curves with its bisection, with `ON_NurbsSurface::IsoCurve` / `IsClosed` ported in `surface_display.rs`; the retired Python route's answers are frozen in `tests/surface_records_frozen.rs`; a record Rust does not read or a transposed face is refused by name and draws no grid | 35x faster for a sphere's two directions (5.1 -> 0.15 ms), 40x for a 14x14 cubic bump (18.1 -> 0.45 ms), 16x as a brep face; bit-identical parameters |
| DXF encode | required Rust, analytic entity dictionaries retained | exact original captures; large workloads improve, tiny calls retain explicit FFI cost |
| standalone number / bearing / surveyor parsing | Rust only | grammar and rejection classification owned natively; host type/error presentation only |
| SVG path parsing | required Rust owned ABI14 | tokenizer, numeric conversion, cubic construction and error identity native-only; historical elliptical-arc cubic approximation unchanged; tiny calls retain FFI overhead |
| alias macro grammar | required Rust identity1 | prefix/command/option spans and invalid classification native-only; AliasTable state/CRUD remain host code |
| Divide polyline placement (`divide.by_count` / `by_length` / `by_chord`) | required Rust (`divide.rs`, ABI 1) | equal-count, equal-length (tail left unmarked), and equal-chord placement plus all geometric refusals owned natively; Python keeps only SDK curve sampling and tuple marshaling |
| Sweep1/Sweep2 station frames and scaling (`sweep.sweep1_sections`, `sweep.sweep2_sections` through `native_sweep_frames`) | required Rust (`sweep_frames.rs`, reusing `arclength.rs`) | arc-length stationing, Freeform double-reflection RMF, Roadlike fixed-up (plane normal for planar, world Z for non-planar), and Sweep2 correspondence/scaling native-only; host orients sections with `bridge.transform_geometry` and skins with existing loft |
| Sweep style, exact or sampled route, pipe start circle and caps, and section placement (`sweep.sweep1`, `sweep.sweep2`, `sweep.pipe` through `native_sweep_frames`) | required Rust (`sweep_plan.rs`) | station matrices repeat openNURBS' plane, plane-to-plane and scale arithmetic bit for bit; host evaluates the rail start, reports whether the rail is planar and applies the matrices |
| conic, parabola, and hyperbola control nets (`native_conic_modes.conic_net`) | required Rust (`narwhal_pure_core_conic_net_v1`) | exact rational-quadratic homogeneous control points, weights, knots, and derived analytic metadata (vertex, focus, rho, hyperbola `a`/`b`) in Rust; Python keeps only `rhino3dm.NurbsCurve` assembly |
| display segment counts (`screen_segments_for`) | Python | 0.5 µs per call, below one ctypes call; not ported |

**Math-library parity.** Curve display tessellation (`src/display.rs`) repeats the retired
Python route's arithmetic, including CPython's float `x ** 2` as libm `pow(|x|, 2.0)` (not
`x * x`; on glibc the two differ by one ulp in about 1 of 1500 values) with an opaque
exponent so the compiler cannot fold it, and `math.atan2` as libm `atan2` after CPython's
special cases. The retired route's answers are frozen for Linux glibc in
`tests/nurbs_golden.rs` and `tests/display_record_frozen.rs`. Rust is the only route on
every platform (`narwhal3d/native_display.py`); another platform's libm may round a `pow`
or `atan2` differently (the Windows GNU DLL under Wine moved three of 586 reference cases,
up to 227 ulp). A difference would only move a display vertex or change a segment count, never
document geometry.

Optional slower Rust prototypes remain directly tested but inactive. Native-only retirement
choices above intentionally remove duplicate engines; consult their measured cost rather
than treating all Rust routes as performance wins.

Unit scales have one definition: `UNIT_SYSTEM_MM` in `src/numparse.rs` (all 24 fixed-scale
unit systems). The typed-length parser's model units read it, and `narwhal3d/units.py` builds
`UNIT_SCALE_MM` through the required `native_unit_table` adapter; no Python scale literal
or no-library fallback remains. Typed unit matching, angle factors and conversion
arithmetic are required Rust operations too; `spike/test_native_unit_table.py` and
`spike/test_unit_ops_owned.py` retain independent exact fixtures.

The CPython adapter is `narwhal3d/native_pure.py`. It loads the crate only from
the `NARWHAL_PURE_CORE` environment path or an adjacent packaged slot. Every active
optional acceleration route may retain a complete Python fallback. Required native-only
entry points do not replay Python on missing, stale or failed native support. Matching
platform libraries must be staged and qualified before live entry hooks are activated. The stable
C ABI (version 1, additive) lets Blender's CPython 3.13 and other CPython
versions load the same platform library through `ctypes`.

The crate never receives, creates, or modifies document geometry. Its inputs
are packed numeric copies of triangles already produced for export; its output
is an encoded file body. This must never replace analytic OCCT/openNURBS
geometry — the display and kernel routes are untouched.

The crate is held to a **mandatory source gate** (``scripts/source_tools.sh pure-gate``,
registered in ``run_tests.sh`` beside the welcome-window gate) that runs, in order:
``cargo fmt --check``; ``cargo clippy --all-targets -- -D warnings``;
``cargo test --offline --locked``; one Linux ``--release`` build (a temporary
build, not a committed artifact); Rust-supervised typed C-ABI probes;
the dedicated pure-core Python suites (an explicit manifest, not a
``test_native_*.py`` glob); and a Windows GNU ``cargo check`` when the pinned
target is installed. A skipped clippy step is a hard gate failure. The gate's
load-bearing self-test is ``native/source_tools/tests/pure_gate.rs``
(``actual_gate_refuses_a_clippy_mutation_on_a_copied_crate``), which proves on a
temporary copied crate that a clippy ``-D warnings`` mutation fails the gate and
that a skipped clippy step fails it -- the live tree is never mutated.

Build and validate from the repository root:

```text
scripts/source_tools.sh pure-gate  # the mandatory native source gate (all steps above)
cargo +1.95.0 test --offline --manifest-path native/pure_core/Cargo.toml
cargo +1.95.0 build --release --locked --offline --manifest-path native/pure_core/Cargo.toml --target x86_64-unknown-linux-gnu
tools/blender-patched/5.2/python/bin/python3.13 spike/test_native_stl.py
tools/blender-patched/5.2/python/bin/python3.13 spike/test_native_obj.py
tools/blender-patched/5.2/python/bin/python3.13 spike/test_native_dxf.py
```

The verified output remains ignored. A later release-integration task must
explicitly own AppImage/Windows package copying, public allowlists, and
native-Windows acceptance.

The coordinate and Join ownership qualification includes 20,293 exact coordinate
comparisons and 184,015 exact CPython norm/distance witnesses. Sequential hypot
was not safe at Join thresholds: see `docs/RUST_COORDINATE_JOIN_OWNERSHIP.md`.
The compensated norm port is under the PSF license (retained source attribution
and packaged `licenses/CPython-PSF-License.txt`). No tolerance is widened.

## Required round-21 owners

STL codecs/safe mesh import, coil planning and public interpolation helpers require matching Rust support. The additive retirement probe21 checks six STL exports and interpolate_helper_v1, including errors, capacity and failure atomicity, separate from stable core ABI 1. Old libraries refuse explicitly. Exact independent Linux/MSVC captures and source/package checks are mandatory. See ../../docs/RUST_RETIREMENT_21.md for scope and performance tradeoffs.

Catenary and OBJ ownership extend the auxiliary required-retirement probe to 22 with 9 exports, including typed catenary v2 and OBJ serialization. Stable core ABI 1 does not change. Old libraries lacking v2 refuse explicitly; Linux and actual MSVC original captures qualify the new owner. See ../../docs/RUST_RETIREMENT_22.md.

Required vector/DXF encoders and Tween plans extend the auxiliary retirement probe to 23 with 22 exports; core ABI 1 and parser identity stay stable. Real-consumer startup admission requires 26 exports, including legacy solver/coil entry points. See ../../docs/RUST_RETIREMENT_23.md for exact outputs, ordinary file I/O, platform qualification and performance tradeoffs.

Required DXF reading, triangulation and selected preview sampling extend the retirement identity to 24 with 28 semantic exports and startup admission to 32 symbols. Platform-specific exact captures preserve Linux/MSVC answers. See ../../docs/RUST_RETIREMENT_24.md for scope, host boundaries and performance costs.
