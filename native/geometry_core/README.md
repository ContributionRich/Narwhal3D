# Narwhal geometry-core

`narwhal-geometry-core` is a dependency-free Rust `cdylib`/`staticlib` whose public,
versioned C ABI is the ownership and validation boundary for a private C++17 OCCT
adapter. It constructs, inspects, and topology-locally edits exact OCCT BReps. It
never creates viewport meshes or substitutes approximate N-sided filling.

## ABI 4

All storage crossing the public ABI is caller-owned. No Rust or C++ allocation is
returned to the caller. Byte lengths and capacities are bounded to 512 MiB.
Negative return values are stable failures:

| value | meaning |
|---:|---|
| `-1` | invalid argument, pointer, capacity, or dimensions |
| `-2` | 512 MiB limit exceeded |
| `-3` | reserved buffer-too-small error |
| `-4` | OCCT construction failure |
| `-5` | malformed/unreadable BinTools BRep |
| `-6` | unexpected adapter failure |
| `-7` | exact local-move policy refusal |
| `-8` | boundary-exact candidates exceed the strict smoothness gate |
| `-9` | invalid, stale, released, or random edit-session handle |

```c
uint32_t narwhal_geometry_core_abi_version(void);
uint64_t narwhal_geometry_core_capabilities(void);

int64_t narwhal_geometry_core_make_box_brep(
    double dx, double dy, double dz, uint8_t *out, size_t capacity);

int32_t narwhal_geometry_core_inspect_brep(
    const uint8_t *input, size_t input_length,
    struct NarwhalBrepInspectionV1 *out);

int64_t narwhal_geometry_core_move_component_brep(
    const uint8_t *input, size_t input_length,
    uint32_t component_kind, uint64_t one_based_index,
    double dx, double dy, double dz,
    uint8_t *out, size_t capacity,
    struct NarwhalLocalMoveCertificateV3 *certificate);

int32_t narwhal_geometry_core_edit_session_import(
    const uint8_t *input, size_t input_length, uint64_t *output_handle);
int64_t narwhal_geometry_core_edit_session_move_mode(
    uint64_t handle, uint32_t validation_mode,
    uint32_t component_kind, uint64_t component_index,
    double dx, double dy, double dz, uint8_t *out, size_t capacity,
    struct NarwhalLocalMoveCertificateV3 *certificate);
int64_t narwhal_geometry_core_edit_session_move(
    uint64_t handle, uint32_t component_kind, uint64_t component_index,
    double dx, double dy, double dz, uint8_t *out, size_t capacity,
    struct NarwhalLocalMoveCertificateV3 *certificate);
int32_t narwhal_geometry_core_edit_session_release(uint64_t handle);
```

`make_box_brep` uses a two-pass contract. Call it with `out == NULL` and
`capacity == 0` to obtain the required byte count, allocate that many bytes, then
call again. If a nonzero capacity is too small, it returns the required count and
leaves the buffer untouched. Dimensions must be finite and strictly positive.

`NarwhalBrepInspectionV1` is a 136-byte `repr(C)` record containing its byte size,
ABI version, validity and airtight flags, unique face/edge/vertex counts, exact
OCCT volume, and counts for plane, cylinder, cone, sphere, torus, Bezier,
B-spline, revolution, extrusion, offset, and other faces. Inspection zeros the
record before parsing and again after an adapter error. Its binary layout remains
ABI-1; ABI 4 adds rather than changes exports.

`move_component_brep` uses the same caller-owned two-pass convention. Component
kinds are `1=face`, `2=edge`, and `3=vertex`; indices are OCCT stable-map, one-based
indices. Rust validates all spans, limits, kinds, indices, finite nonzero translations,
and owns the policy constants: 25 candidate combinations, 33 boundary samples,
`1e-14` zero-vector threshold, and `2e-6` radian internal-normal-jump limit.

The 248-byte `NarwhalLocalMoveCertificateV3` records status/refusal reason,
validity, airtightness, self-intersection, topology-count preservation, uniquely
mapped moved vertices, mapped edge/face incidence, unchanged edge/face geometry,
selected-match count and translation error, comparison/build/sewing tolerances,
maximum boundary error and applicable internal-knot normal jump, topology counts,
volume, and every face-type count.

`quality_scope_bits` says which checks apply and `quality_checked_bits` says which
were completed. In particular, a zero normal jump is meaningful only when
`QUALITY_INTERNAL_KNOT` is set. Counts separately report all reconstructed faces,
reconstructed B-spline faces whose complete boundary correspondence was measured in
both directions, and reconstructed faces with applicable full-multiplicity internal
knots. The certificate does not claim abstract topology equivalence: it names the
narrowly verified count, vertex-map, incidence, unchanged-geometry, and selected-part
properties independently. Refused candidates may report the internal
`verification_failure_stage/detail` that prevented acceptance; successful certificates
set both fields to zero.

The private implementation translates only the selected final component, rebuilds
incident exact line/B-spline edges at moved endpoints, reconstructs affected faces
as exact planar faces or boundary-interpolating 3/4-curve Coons surfaces, and handles
five-edge faces only by joining one adjacent curve pair before the same natural Coons
construction. Every candidate is sewn into one solid and must preserve validity,
airtightness, topology counts, a unique moved/unmoved vertex map, mapped edge/face
incidence, unchanged edge/face geometry, exact selected-part translation, low-degree
reconstructed NURBS representation, and self-intersection validity. A
boundary-exact five-edge candidate above the angular gate refuses explicitly.
Untouched faces are not restricted to a whitelist; exact cone, torus, Bezier,
revolution, extrusion, offset, and other OCCT families are accepted when their mapped
geometry and incidence survive unchanged. Hidden regressions currently construct and
move fused solids with untouched cone and torus faces.

Every decoded BRep must consume the input exactly—trailing bytes are malformed—and
is capped before expensive validation at 100,000 faces, 500,000 edges, and 500,000
vertices. Input/output/certificate overlap is rejected. Edge identity uses an exact
`GeomConvert_CurveToAnaCurve` semantic classifier for LINE, CIRCLE, ELLIPSE, and
BSPLINE, followed by bidirectional geometric checks.

The private `narwhal_occt_adapter_*` symbols catch `Standard_Failure`,
`std::exception`, and all other C++ exceptions. BReps are encoded with OCCT
`BinTools` format version `CURRENT`, with both triangulation and triangulation
normals disabled. Exact mass properties also explicitly disable triangulation.

The canonical C/C++ declaration is
`include/narwhal_geometry_core.h`. It contains all public constants, enums, structures,
prototypes, C++ guards, and C/C++ static layout assertions. Every build compiles,
links, and executes C and C++ consumers against both static and shared smoke providers.

## Physical station preparation (additive ABI-4 capability)

The headless preparation suite checks native station parameters against physical
points measured by rhino3dm and independently projects source samples onto the
requested section isocurve. It does not trust the preparation error report.

Capability bit `1 << 8` exposes `narwhal_geometry_core_prepare_freeform_v1`.
Exact OCCT curve projection supplies candidates including endpoints; Rust resolves
unique physical stations, checks order/endpoints/placement and refuses ambiguity.
This does not equate original application parameters with typed arc angles. The
176-byte station report and input spans remain caller-owned; no surface is created.
Python's immutable source snapshot preserves IDs/content hashes and re-resolves
sources before/after construction. It is not a document-generation or authorization
service. See `docs/surfacing/SWEEP1_COMMAND_READINESS.md`. ABI stays 4; current full
capability mask is 511. Existing constructors, edits and record layouts are unchanged.

## Freeform surfacing (additive ABI-4 capability)

Capability bit `1 << 7` exposes `narwhal_geometry_core_sweep1_freeform_approx_v1`.
The exact BinTools input compound contains one open C2 rail and 2..4 compatible
rational quadratic sections; explicit native rail parameters and reversal flags
travel separately. Rust interpolates local section poles, OCCT fits their corrected-
Frenet transport, and independent original-section/rail/law checks enforce the
requested tolerance. Output is one rational C2 BRep face, never a mesh. The `approx`
name discloses fitted frame composition rather than claiming symbolic interpolation
of the world-space sweep. A 72-byte report records errors, sampling scope, patch
count and interval qualification. See `docs/surfacing/SWEEP1_FREEFORM.md` for the
strict supported domain and proof limits; in particular sampled errors and floating
Bezier extraction are not end-to-end formal certificates. Existing parallel and
local-edit exports/layouts are unchanged; ABI stays 4 with bits 0..7 retained.

The native `pipeshell_fit_does_not_bound_independent_section_residual` test
retains the rejected PipeShell candidate: direct projection of the frozen
nonplanar sections and rail exposes a middle-section miss above 1e-3 despite
a reported fit error below 1e-7. This is a regression diagnostic, not a
production Sweep1 algorithm.

## Parallel-section surfacing (additive ABI-4 capability)

The parallel regression oracle derives expected rail and section points from
literal polynomials, independently projects those points onto the result, and
samples the Jacobian and two-sided normals. The native replay test and headless
host suite share this oracle; the sampled diagnostics are not certificates.

Capability bit `1 << 6` exposes `narwhal_geometry_core_sweep1_parallel_v1`.
This is a bounded **OURS parallel-section mode**, not Freeform: an open cubic rail
and two to four exact quadratic rational sections with shared weights produce one
valid degree-2 x degree-3 rational BRep face. Rust constructs and qualifies the
control net; the private C++ adapter only creates/validates/serializes OCCT geometry.
The 48-byte `NarwhalSweepReportV1` carries section control residual plus a numerical
allowance, monotonicity margins and a projected Jacobian lower bound. The header
specifies packed input, orientation and refusal contracts. Existing exports and
ABI layouts are unchanged. Old libraries do not advertise the capability.

See `docs/surfacing/SWEEP1_PARALLEL.md` and
`docs/agent_tasks/SURFACING_PROGRESS.md` for mathematical scope, independent error
measurements, runnable tests, and the pending Main-owned integration. No sampled
mesh, implicit fitting, capped-solid claim or alternate geometry store is used.

## Edit sessions and current performance

ABI 4 adds Rust-owned edit sessions. Import parses one exact BinTools BRep once and
caches its immutable OCCT shape, stable topology maps, edge→vertex and face→edge
incidence, semantic component types, measures/centroids, vertex positions, and derived
tolerances. The public handle is a generation-checked `uint64_t`; no C++ pointer crosses
the public ABI. Rust stores private adapter pointers in a mutex-protected registry,
serializes access per session, rejects stale/double-release/random handles, and releases
the C++ state through Rust ownership. Registry/session poison and unwinding fail closed.

No move chains from a prior result. COMMIT starts from a topology-isolated copy of the
immutable commit template. LIVE uses the cached original topology read-only and copies
unchanged faces/boundary edges before construction. A direction plan keyed by component,
active-axis mask, and normalized direction caches selected topology closure, moved
vertices, changed-edge reconstruction set, affected-face strategies, and the uniquely
certified five-edge merge choice. Every changed distance still rebuilds geometry and
reruns validity, airtightness, self-intersection, topology-count, boundary/smoothness,
and selected-translation checks.

`NARWHAL_GEOMETRY_VALIDATION_LIVE` may defer only mapped-incidence and unchanged-geometry
certification; their V3 scope bits and verdict fields remain clear. The legacy session
move export always routes through `NARWHAL_GEOMETRY_VALIDATION_COMMIT`, which performs
the full V3 checks. The last exact mode/kind/index/vector result remains memoized, but
identical-request timing is reported separately and is not the distinct-drag gate.

Release distinct-drag measurements use one 0.45 warm-up followed by the five distinct
+X distances 0.70, 0.65, 0.60, 0.55, and 0.50 with preallocated output:

| component | LIVE median / mean | COMMIT median / mean | Python baseline |
|---|---:|---:|---:|
| face2 | 599.14 / 541.90 ms | 247.94 / 301.96 ms | 1,381 ms |
| edge20 | 238.71 / 240.33 ms | 332.69 / 364.45 ms | 1,128 ms |
| vertex1 | 139.89 / 189.64 ms | 464.75 / 469.67 ms | 195 ms |

Face and edge clear the 10% LIVE target by both median and mean. Vertex clears it by
median (28.3%) but not mean (2.7%); the exact 0.70 reconstruction is the measured
outlier. COMMIT remains faster than Python for face/edge but not vertex. Exact-repeat
memoized calls are about 0.0004 ms. The stateless ABI remains the fallback/parity path.

## Reproducible OCCT source identity

The crate is pinned to official OCCT tag `V8_0_1`, whose annotated tag peels to
commit `b8f597c677811d1f9f4d8a97f5ae2825c0353a42`. `NARWHAL_OCCT_SOURCE_DIR` is
mandatory and must name that official source root. A pre-flattened include directory
is deliberately not accepted as the primary input.

Without invoking Git, `build.rs` verifies:

- `adm/cmake/version.cmake` declares exactly 8.0.1;
- SHA-256 identities of the version file, `Standard_Version.hxx.in`,
  `BinTools.hxx`, and the OCCT license exception match the pinned source after
  normalizing Git's platform-dependent CRLF checkout form to LF;
- when checkout metadata is present, `.git/HEAD` or its direct ref resolves to the
  pinned peeled commit.

It recursively discovers every `.hxx`, `.lxx`, and `.gxx` beneath `<source>/src`,
rejects basename collisions when contents differ, and creates a deterministic flat
include tree in Cargo's `OUT_DIR`. On Unix it uses symlinks with a copy fallback;
other platforms copy. Because official source stores `Standard_Version.hxx` as a
CMake template, the builder generates that header in the flat tree and verifies its
macros say exactly 8.0.1.

## Build and test

`NARWHAL_OCCT_LIB_DIR` is also mandatory. On Unix, `build.rs` invokes system `c++`
and `ar`, archives the private adapter, and links exact absolute OCCT shared-library
paths. Toolkits are resolved by stable prefixes such as `libTKBin`, so the
source-built patched kernel (`tools/occt-patched/lib`) and hashed DLL names both resolve; missing or ambiguous matches abort the build.

The Windows release target is `x86_64-pc-windows-gnu`: `scripts/cross_build_windows_exact.sh`
(in `scripts/windows-cross.Containerfile`) cross-compiles the patched kernel with MinGW-w64 and
`build.rs` links its static OCCT archives into `narwhal_geometry_core.dll`
(`-DNARWHAL_OCCT_PATCHED=1`), so no OCCT DLL ships beside it.

For `x86_64-pc-windows-msvc` (not used for releases), the same builder uses `cl.exe`,
`lib.exe /BREPRO`, and `dumpbin.exe` from the active Visual Studio x64 environment. Given OCCT
DLLs without import libraries, it reads each DLL's named export table, sorts and deduplicates it,
writes a deterministic `.def`, and generates the import library with MSVC itself. It never
accepts an unversioned system OCCT SDK. The public C/C++ header is compiled and linked against
both static and shared smoke providers on Windows as it is on Unix.

The produced shared library contains the relocatable runtime path `$ORIGIN/occt`.
Integration must place required OCCT shared libraries in an `occt` directory beside
`libnarwhal_geometry_core.so`: the Linux release ships the patched kernel built by
`scripts/build_patched_occt.sh` in `runtime/linux-x86_64/lib/occt/` beside
`lib/libnarwhal_geometry_core.so` (`native/narwhal_host_bundle`); no Python wheel
supplies it. Development tests instead set `LD_LIBRARY_PATH` to
the patched kernel built by `scripts/build_patched_occt.sh` (`tools/occt-patched/lib`).

Run these exact commands from the repository root:

```sh
scripts/build_patched_occt.sh
export NARWHAL_OCCT_SOURCE_DIR="$PWD/tools/occt-patched/src"
export NARWHAL_OCCT_LIB_DIR="$PWD/tools/occt-patched/lib"
export LD_LIBRARY_PATH="$NARWHAL_OCCT_LIB_DIR"

cargo fmt --check --manifest-path native/geometry_core/Cargo.toml
cargo clippy --manifest-path native/geometry_core/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path native/geometry_core/Cargo.toml
cargo test --release --manifest-path native/geometry_core/Cargo.toml \
  benchmark_local_move_direct_abi -- --ignored --nocapture
cargo build --release --manifest-path native/geometry_core/Cargo.toml
```

Linux release outputs are
`native/geometry_core/target/release/libnarwhal_geometry_core.so` and
`native/geometry_core/target/release/libnarwhal_geometry_core.a`.

The Windows release output is `narwhal_geometry_core.dll` for `x86_64-pc-windows-gnu`, built
from the patched kernel (`scripts/build_windows_release_exact.sh`, see `docs/windows-build.md`).
The Winboat acceptance build executes ABI 4
against a real BinTools box, moves a face, decodes the result through OCCT, and requires
one valid airtight solid before packaging succeeds.

## Imported tolerance metadata qualification

Over-budget imported sources are not accepted by raising the existing edit
tolerance ceiling. A topology-isolated copy retains its exact surfaces, 3D curves,
pcurves, ranges, locations and incidence. For supported nondegenerate edges with
stored 3D curves and existing SameParameter/SameRange flags, OCCT full-range
numerical curve/surface checks cover both seam branches and located endpoints.
A measured requirement plus margin must fit inside one quarter of the unchanged
source ceiling. Only copied tolerance metadata is reassigned; exact-method
BRep validation and all existing output certificates remain mandatory.

This is OCCT numerical qualification, not a formal interval enclosure. Degenerate
and pcurve-only over-budget sources remain refused. Inputs already within budget
retain the existing path. Both session and stateless editing share preparation.
Linux development qualification includes positive located/curved fixtures, valid
loose-metadata fixtures hiding real gaps, unsupported representations, immutable
input and refusal output, collapse refusal and producer mutations. No new Windows
runtime qualification or release-package acceptance is claimed by this change.

Snapshot-origin native edits persist their exact certified result as a
`native_master` recipe rather than adding a replay dependency on opaque source
history. This does not create another Undo history or change historical readers.

## Exact surface Join

ABI4 capability bit9 provides bounded exact sewing, not a boolean, mesh join,
healing or general compatibility claim. The mapped and verification exports are
required together; older cores refuse this route explicitly. At most 256 direct
inputs and 256 non-solid faces are admitted. Connected groups consuming at least
two source inputs are returned; singletons and existing solids stay separate.
Surfaces, locations, trim domains/coefficient representations and orientation
must remain unchanged. Valid closed oriented shells become checked solids; open
groups remain open. Duplicate/nonmanifold/invalid/unsupported results refuse.

The command supplies twice the document absolute tolerance; the backend uses the
supplied distance exactly once. Values must be finite, at least 1e-9, square-safe,
consistent with source metadata and no larger than one quarter of the largest finite bounding
span of each source face and each nondegenerate edge arc length. This unit-covariant source-feature guard
is not a fixed 0.01 ceiling; default 0.01 document tolerance supplies 0.02.
OCCT numerical validity/length checks are not interval proofs for arbitrary
self-intersecting freeform surfaces. Topology admission is resource-bounded.

Mapped native membership, not spatial heuristics, records a recipe tree with
nested operands and a frozen exact result. Reload rebuilds the operands and
requires native reproduction of the bound result. Equivalent reordering or a
changed kernel representation can conservatively refuse; kernel migration must
be qualified rather than bypassing that binding. The outer transform applies
after verification, so composed/moved solids retain exact manufacturing geometry.

Current qualification is Linux source/native/SDK only. New Windows runtime
and release-package qualification is not implied. The Join command does not add
an AI modeling action.

## Exact planar Cap candidate

ABI4 additive capability bit10 requires both `narwhal_geometry_core_cap_exact_v1`
and `narwhal_geometry_core_verify_cap_v1`; no old symbol is renamed. The first
accepts one exact BinTools face/shell (or an already valid outward solid), an
explicit absolute document tolerance, and caller-owned output storage. Query/fill
semantics and negative errors match the existing ABI. The tolerance is **not**
Join's command-layer 2x tolerance. It must be finite, square-safe and >=1e-9,
cover source face/edge/vertex metadata, and satisfy the existing unit-covariant
quarter-feature guard. There is no fixed document-unit ceiling.

Only planar free boundaries are closed, and only one valid outward airtight
solid is published. Strictly separated coplanar simple loops form a containment
forest; odd-depth loops remain holes in their enclosing even-depth planar lid.
Touching/crossing/ambiguous loops, nonplanar/open wires, changed source surfaces,
locations, UV bounds or trim coefficients, nonmanifold/invalid/self-intersecting
results and unsupported topology refuse. No healing, surface fitting, boundary
extension, geometry triangulation or partial cap result is available. OCCT's
numerical validity/interference checks are not a formal mathematical proof for
arbitrary pathological NURBS.

Admission bounds are 256 faces, 4096 edges, 8192 vertices, 64 free closed wires,
512 MiB transport spans, 65536 aggregate direct BSpline/Bezier surface and edge
poles, 16384 direct surface knots, and spline degree <=25. Resource exhaustion
returns -2, not a partially constructed result. Shape decoding has the existing
core limits before these stricter operation limits. Operations use private
copied topology/geometry; source masters and document objects are untouched.

The bridge entry point is `cap_planar_holes_occt(geom, tolerance=1e-6)`: pass the
actual document tolerance explicitly. Success returns an exact document Brep with
a registered master and verified `kind=cap, version=1` recipe; refusal returns
None and `last_occt_decline()` explains why. An unavailable native capability or
exact document writer refuses rather than falling back to facets. New recipes
nest `a` plus explicit `tolerance`, a frozen native `source`, and frozen `result`.
Replay must prove both source/tree correspondence and exact reproduced result.
Outer transforms apply after this proof. Historical unversioned cap trees still
read with their legacy default 1e-6. Existing closed-solid command behavior and
Join's contract are unchanged.

MEASURED: a Normal loft through four closed circles of varying radii already
registers an exact one-face degree-(2,3) rational BSpline master at the base
revision; no producer-registration repair was needed. It caps to one unchanged
BSpline wall plus two planes. Exact trimmed patches of that loft also Join then
Cap successfully. Independently interpolated quarter-curve lofts were refused by
the preexisting strict Join contract; this candidate does not loosen Join.

Qualification entry point: `spike/test_cap_surfaces.py:run_admission_probe()`.
Startup/build/package qualification must run it against the candidate before activation. The minimal
actual-SDK suite covers smooth rational lofts, joined loft patches, cylinders,
annular bore preservation, refusal/tolerance/source immutability, old/new/tampered
recipe trees, and fresh-process .3dm reload after transform followed by exact
booleans and analytic/NURBS STEP export. Native `cap::` tests cover ABI metadata,
untouched short output buffers, limits, planar/nonplanar/self-crossing inputs,
exact cylinder/annular volumes and byte-exact snapshot binding. Deliberate native
and producer/glue mutations were observed red and restored. This is Linux source
qualification only, not Windows or portable release-binary admission.

### Cap hostile-input containment (source review follow-up)

The native post-decode geometry budget is **not** an allocation bound on
`BinTools::Read`. Direct C ABI callers MUST isolate untrusted decoding. Production
Cap now always uses `narwhal3d/cap_worker.py` behind the existing Rust converter
supervisor, including bridge creation without a live master, old/new cap recipe
replay, source-tree rebuilds, and three-operand snapshot verification. The app
never decodes the supplied cap source/snapshot/result bytes itself. Private local
ABI helpers fail closed unless executing in the canonical worker entry. Nested
cap recipes stay in that same process; no document/environment flag can opt into
local decoding. No Python supervisor fallback is reachable.

The worker has a 30-second Rust deadline and 4096 MiB memory ceiling (Linux address
space / Windows job memory), bounded output draining, and process-tree teardown.
Requests are limited to
32 MiB aggregate JSON/binary inputs; freshly generated binary output to 32 MiB,
recipe/report output to 64 MiB. Writes are fixed-name files in a private temporary
directory; it is removed after success/refusal. Parent-side decoding is restricted
to the freshly serialized output of a successful supervised operation: native
admission, exact cap validity and source/snapshot/result correspondence completed
before emission. This provenance is not a hash-based permission to decode an
arbitrary input file. Source-only checks do not certify a release/package.

`cpp/exact_budget.inc` is shared with Join, without changing Join's policy-refusal
status. Before validity, FreeBounds, sewing or trim conversion it counts topology
**occurrences**, not just unique TShapes: 32768 total nodes, 16384 edge occurrences,
4096 wire occurrences, depth 32, 256 cap face occurrences (4096 for Join's aggregate
admission), and the existing unique edge/vertex limits. It checks raw surface/3-D
curve handles without transformed copies, both stored seam pcurves and vertex
pcurve representations, regularity surfaces, spline basis wrappers (depth 8),
degree <=25, <=4096 poles per curve / surface direction, <=65536 aggregate geometry
poles and <=16384 aggregate knots. Edge/vertex representation lists together are
limited to 16384 entries. Unsupported geometry representations refuse. All three
Cap binding operands and the sewn result are admitted before canonical encoding
or trim conversion; source geometry and exact trim checks remain unchanged.

Qualification adds native first/second seam and vertex pcurves, aggregate 2-D
knots, occurrence DAGs and all binding slots. Actual-SDK faults run malformed
BinTools counts only inside the supervised child, including a tiny stream asking
for >32 GiB before reading pole data. Parent decoder spies prove no attempted
source/replay decode in the app; injected worker sleep and allocation failures
prove timed/memory-limited named refusal. Source bytes/objects remain unchanged.
New pcurve, occurrence, binding-slot and parent-route mutations were seen red,
restored, then rerun green. The supervisor implementation and conservative Join command policy are unchanged;
source inventories, startup and package admission require the new Cap contract.

### Shifted-seam exact document conversion

`narwhal_geometry_core_nurbs_convert_seam_safe_v1` is an additive ABI4 export,
used by `occt_backend._nurbs_convert` for the exact document conversion boundary.
An old binary lacking it fails closed; activation/package symbol admission must
include it. The Rust module is `src/exact_conversion.rs`, the OCCT-only boundary
`cpp/exact_conversion.inc`. No capability bit or existing export was renamed.

MEASURED OCCT 8.0.1 defect: `GeomConvert_1.cxx` creates a periodic rational
cone/cylinder/sphere support, then calls `CheckAndSegment` with angular UV bounds.
Rational U is not angle U. On the two-circle Straight loft (radii 5 and 3,
height 6), this displaces the support's seam locus by up to 0.192343275 units;
subsequent stock pcurve projection moves the seam 0.0375927 UV units off the
surface boundary, so openNURBS correctly refuses its seam classification.

The boundary overrides only elementary full-U-period support construction at
nonzero U origins, using OCCT's explicit bounded cone/cylinder/sphere/torus
constructors. These construct the exact rational net at the actual angular
endpoints; no guessed affine angular-to-rational map, projection-based repair,
seam flag forcing, tolerance widening, faceting or analytic-master change is
introduced. The existing OCCT edge/pcurve conversion runs against that coherent
support. The private geometry copy has no display mesh; stored recipes, native
Cap, the analytic manufacturing master and the exact writer are unchanged.

Qualification: the conical regression was red at both 1e-6 and .01, then green;
17-point seam-coordinate and 3-D seam-curve checks pass at 1e-11 (not document
tolerance). Native regressions cover shifted cone/cylinder/sphere/torus endpoint
loci and transport admission. Re-enabling stock periodic segmentation was seen
red in both native and actual SDK tests, then restored. The unchanged manufacturing
audit passes Gate 6's fresh-process conical loft+cap round trip. Capped cone
volume, face counts, exact document validity, transformed fresh .3dm replay,
booleans and CONICAL_SURFACE STEP output are also checked. No writer rebuild or
binary activation is part of this source qualification.

## Native recipe replay (capability bit 11)

`narwhal_geometry_core_recipe_replay_v1` rebuilds a solid from its persisted recipe tree
(the same JSON the document stores) without Python. Rust (`src/recipe.rs`) owns parsing,
validation, the depth limit (64) and the construction order; `cpp/recipe_adapter.inc`
executes each node on OCCT exactly as `narwhal3d/kernel/occt_backend.py::from_recipe` does
(same OCCT 8.0.1 binaries), including post-boolean same-domain unification with the
raw-result fallback, similarity transforms through `gp_Trsf`, and non-uniform transforms
through `gp_GTrsf` with analytic face recognition at 1e-9.

Native kinds today: `box`, `cylinder`, `sphere`, `cone`, `torus`, `truncated_cone`, `tube`,
`boolean` (UNION/DIFFERENCE/INTERSECTION), `native_master` (BinTools passthrough), and the
curve-driven `extrusion` (untapered), `prism`, `revolve` and `planar_face`. Profiles
(`src/recipe_profiles.rs`, `cpp/recipe_profiles.inc`) cover every serialized curve type:
circle, trimmed-circle arc, line, polyline, rational NURBS (rhino3dm knots, optional exact G1
kink splitting) and flat polycurves. `src/recipe_composite.rs` composes existing native
operations: `cap` (historical and versioned snapshot-bound), `join_exact` verification,
`sweep1_parallel`, `sweep1_freeform_approx`, tapered `extrusion` (`BRepOffsetAPI_MakeDraft`
then exact Cap), and checked `native_master` wrapper types. Exact Cap closure decodes
untrusted data, so it runs only with `NARWHAL_GEOMETRY_REPLAY_FLAG_SUPERVISED` (the
caller is a memory/time-supervised worker); otherwise it is refused by name. A cap with no
cap ancestor reproduces the worker transport (serialize, read back) exactly. JSON numbers
are parsed with correct rounding (`serde_json` `float_roundtrip`), as Python's `json` does. Any
other kind is refused by name with `-10`; it is never approximated.
`spike/test_native_recipe_replay.py` requires byte-identical BinTools output against the
Python kernel for every native case.

### Several recipes at once

`narwhal_geometry_core_recipe_replay_batch_v1` (`src/recipe_batch.rs`) replays the independent
recipes of a document on scoped threads. The OCCT libraries are shared with the host's own
bindings, so their process-wide state is shared too. Only trees made entirely of operations that
write none are run beside each other: primitives, `native_master`, `planar_face`, `prism` and
`extrusion` without a tangent split or draft, `boolean`, and similarity transforms. A boolean
whose face merge could approximate a closed surface stops before the merge. Everything else is
returned as deferred (`-11`) for the caller to replay alone. Each result is the single replay's
bytes under its own index, at any thread count; threads, recipe size and held bytes are bounded.
A test makes every writable page of the OCCT libraries above the base library read-only and
replays each of these operations, so one that starts writing shared state fails the suite.

## Native STEP export (capability bit 12)

The Freeform STEP round-trip regression inspects the actual reader result,
matching exact spline coefficients, trim intervals and face-edge incidence and
checking closed-solid orientation, bounds, landmark, volume and centroid.
The host driver retains the millimetre/inch and corruption witnesses without
requiring Python OCP.

`narwhal_geometry_core_step_export_v1` writes exact BinTools input as a STEP file with
`STEPControl_AsIs` (a drilled box keeps its `CYLINDRICAL_SURFACE`), declaring and assuming
the given unit, and restores OCCT's process-global unit statics. It reproduces
`occt_backend.export_step` byte for byte apart from the header timestamp.

## Native IGES export (capability bit 13)

`narwhal_geometry_core_iges_export_v1` (`src/iges.rs`, `cpp/iges_adapter.inc`) writes exact
BinTools shapes as one IGES file. `options` is a JSON object with exactly these keys:

| key | value |
| --- | --- |
| `version` | `1` |
| `type` | `"solids"`: entity 186 with analytic surfaces (190 to 198); `"surfaces"`: trimmed surfaces (144) |
| `model_unit`, `file_unit` | a STEP unit name (`MM`, `INCH`, ...); the numbers are converted |
| `resolution` | the header's tolerance, in model units |
| `author`, `organization`, `file_name` | plain ASCII, at most 120 characters |
| `notes` | start-section lines |
| `colors` | per shape `[r, g, b]` (0 to 255) or `null` (entity 314) |
| `max_degree` | 1 to 25 or `null`: a shape that needs a higher spline degree is refused |
| `line_ending` | `"lf"` or `"crlf"` |

Loose faces are trimmed surfaces in both types; edges and vertices are curves and points. OCCT's
writer fits a complete ellipse and an offset curve approximately. A complete ellipse is replaced
by its exact rational form first; an offset curve, and a surface swept from either, are refused.
Curves in the parameter space of a face may still be refitted, as in STEP. Numbers have 16
significant digits. The date is always the Unix epoch, and OCCT's default author (the operating
system's user name) is never written.

## Native IGES import (capability bit 14)

`narwhal_geometry_core_iges_import_v1` (`src/iges_import.rs`, `cpp/iges_import.inc`) reads an IGES
file as exact pieces, with lengths in units of `unit_mm` millimetres (0: the unit of the file). The
result is `[u32 LE header length][header JSON][piece bytes...]`:

| key | value |
| --- | --- |
| `file_unit`, `unit_mm` | the STEP name of the file's unit; millimetres in one unit of the result |
| `resolution` | the header's tolerance, in units of the result |
| `model_scale` | the header's drawing scale, not applied |
| `levels` | `[level, name]` rows (entity 406 form 3) |
| `pieces` | `[kind, length, level, entity type, directory number]` rows |
| `failed` | `[entity type, directory number]` of entities without an exact transfer |
| `left_out` | `[entity type, count]` of entities that are not read (annotation, finite elements, CSG) |

`solids`, `shells` and `faces` are BinTools shapes with the surfaces of the file. `curves` is a JSON
list of exact NURBS segments head to tail (`degree`, `poles`, `weights`, `knots`), `points` is
`[x, y, z]`. Groups (402) give their members, each on its own level. OCCT's reader takes out knots
within a tolerance and splits splines by default; that is off here. Offset curves have no exact
spline, and OCCT does not scale their distance, so they are in `failed` (as a boundary, only when
the unit changes). A file without a known unit is refused. A refusal is -7 with
`{"object": null, "reason": text}` in `detail`.

An entity that was loaded with an error, that refers to one or to itself, or that has an index past
the end of an edge or vertex list, is in `failed` without a transfer. That may not cover every fault
of OCCT's reader on a damaged file, and a fault ends the process. A file of unknown origin should
therefore be read in a worker process. `narwhal_host` does so (`src/supervised.rs`:
`narwhal-converter-supervisor`, 120 s, 8 GiB) and refuses the file by name after a fault.

## Document masters for the native host (additive ABI-4 exports)

`src/document_master.rs` + `cpp/document_master.inc` serve `native/host_document`, which
moves, copies and creates the exact OCCT masters of a document. No capability bit; both
symbols are additive and nothing existing is renamed.

```c
int32_t narwhal_geometry_core_shape_summary_v1(
    const uint8_t* brep, size_t brep_len, double* out /* 24 doubles */);
int32_t narwhal_geometry_core_shape_bounds_v1(
    const uint8_t* brep, size_t brep_len, double* out /* 8 doubles */);
int64_t narwhal_geometry_core_transform_brep_v1(
    const uint8_t* brep, size_t brep_len, const double* matrix /* 16, row-major */,
    uint32_t bintools_format /* 1..=4 */, uint8_t* out, size_t capacity);
```

* `shape_summary_v1` measures BinTools bytes as `occt_backend.py` does for a `.narwhal`
  schema-1 summary: `[0]` TopAbs shape enum, `[1]` valid, `[2]` airtight, `[3..15)` face
  counts by `GeomAbs_SurfaceType`, `[15..21)` tight bounds (lo, hi), `[21]` volume (NaN
  unless airtight), `[22]` face count. A face type outside GeomAbs 0..11 is refused (-7).
  Returns 0 on success.
* `shape_bounds_v1` (OURS, Library placement) is the summary's bounds alone: `[0]` valid,
  `[1..7)` the tight bounds -- bit-identical to the summary's `[15..21)`, one shared C++
  routine -- and `[7]` the highest `GeomAbs_SurfaceType` index present (-1 without faces),
  with no airtightness or volume (MEASURED kk: the full summary was 177 ms of a drop).
* `transform_brep_v1` applies an affine map (last row `0 0 0 1`, finite, |det| >= 1e-15,
  otherwise -1) and writes BinTools without triangles at the caller's format, with the
  two-pass buffer contract of `cap_exact_v1` (capacity 0 returns the size). A similarity
  goes through `gp_Trsf`; a non-uniform scale or shear goes through `gp_GTrsf` +
  `BRepBuilderAPI_GTransform`, which converts the touched faces to EXACT B-splines (an
  X-stretched cylinder becomes one elliptic BSPLINE face, never facets), then re-runs the
  app's analytic recognition at 1e-9. If OCCT fails or the result is invalid it returns -4
  (kernel failure); nothing is approximated.

```c
int64_t narwhal_geometry_core_faces_from_nurbs_v1(
    const uint8_t* nhf, size_t nhf_len, uint32_t bintools_format, uint8_t* out, size_t capacity);
```

* `faces_from_nurbs_v1` imports openNURBS brep faces ("NHF1", written by
  `native/host_document` and documented at `narwhal_occt_adapter_faces_from_nurbs`) EXACTLY
  as an OCCT compound of trimmed faces. A face is either a B-spline surface or a revolution
  (OCCT's angle/profile parameters, with the host mapping the trims through the exact
  affine angle map). Each face is bounded by wires of its trim pcurves. The result is
  BinTools for `volume_properties_v1` with `only_closed = 0`, which gives the signed volume
  of a trimmed closed brep (positive = outward). The same two-pass buffer contract applies;
  malformed input returns -5.

```c
int64_t narwhal_geometry_core_document_proxy_mesh_v1(
    const uint8_t* brep, size_t brep_len, uint32_t codec /* 1..=4 */, uint8_t* out, size_t capacity);
```

* `document_proxy_mesh_v1` produces the DISPLAY mesh that the app stores as a master's
  triangulated proxy. It uses the frozen schema-1 document-proxy codecs of
  `occt_backend.document_proxy_tessellation`, which the app's Open re-meshes to validate
  such a proxy:
  * codec 1 is 0.02 / 0.3;
  * codec 2 is codec 1 after the extrusion-face policy;
  * codecs 3 and 4 are codecs 1 and 2 at 0.08.

  The output is `u32` vertices, `u32` triangles, the vertex doubles, then the 0-based
  `u32` triangle indices. A REVERSED face's winding is flipped. When OCCT produces no
  triangles the call returns -4. This needs `TKMesh`, which is now in `REQUIRED_LIBRARIES`.
  It is display only and never the geometry.

```c
int64_t narwhal_geometry_core_brep_description_v1(
    const uint8_t* brep, size_t brep_len, uint8_t* out, size_t capacity);
```

* `brep_description_v1` writes the master as brep_writer's `ONBREP 1` text, the same as
  `occt_backend.brep_description`. It runs after the seam-safe exact NURBS conversion,
  and numbers are written with 17 significant digits, so they parse to the app's
  `repr(float)` values.
* `native/host_document` builds the EXACT openNURBS document form from this text, in
  process. It uses brep_writer's own parser and validation (`native/brep_writer/main.cpp`,
  compiled unchanged), with the same Two-pass buffer contract as the other calls here.
