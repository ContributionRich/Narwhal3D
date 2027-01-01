# Smart Patch

> **Note.** References below to a Python or Blender host, tooling or test are historical: that code has been removed, and the application is now the native Rust host only.

A native Rust boundary-surface engine: fills a boundary loop with a smooth
NURBS surface using constrained energy minimisation, continuity analysis
against neighbour surfaces and automatic knot refinement.

The solver core is the root `patch_core` crate at `native/smart_patch`, so the
application can link it directly as a path dependency.  The workspace also
contains a headless CLI, a C ABI and a host-neutral UI controller.  There is
no Python in this workspace, `native/pure_core` is untouched, and all geometry
and solving stay in Rust.

## Crates and workspace layout

| crate | path | what it is |
|---|---|---|
| `patch_core` | `native/smart_patch` | Pure Rust geometry, solver and analysis. `#![forbid(unsafe_code)]`, deterministic, no UI or host dependencies. |
| `patch_ui` | `crates/patch_ui` | Host-neutral popup state machine (`Command` / `PatchController`), settings persistence and latest-only preview worker. No egui, winit or wgpu dependency. |
| `patch_cli` | `crates/patch_cli` | Headless runner: `solve`, `render`, `fuzz`, `bench`, `report`, `demo`. |
| `patch_ffi` | `crates/patch_ffi` | `cdylib` + `rlib` C ABI: opaque handle, JSON in/out, `catch_unwind`, explicit free/destroy. |

The repository has no single `native/Cargo.toml` workspace: existing native
crates such as `native/ui_core`, `native/command_core` and
`native/picture_trace` each carry their own workspace root.  This crate
follows that convention and makes the solver core the root package at
`native/smart_patch`, so the application can link it directly as
`patch_core = { path = "../smart_patch" }`.  The workspace pins the same
locked registry versions already used by the existing native crates
(`serde 1.0.230` — 1.0.229 was yanked upstream — `serde_json 1.0.154`,
`thiserror 2.0.21`).  Its
`Cargo.lock` is 155 lines and contains only those dependencies and their
transitive closure.

The popup chrome is driven by the application's own UI layer rather than a
second windowing stack: the host renders controls from `patch_ui`'s
`PatchController` commands and uploads the software-rendered preview image
from `patch_ui`'s preview worker.  The application's UI is `native/ui_core`
plus the Blender host, which is not an egui application, so a separate
eframe window cannot drive it.  `patch_ui` therefore ships the controller
contract, not an egui window.

The native host's `Patch` command links this crate directly
(`patch_core = { path = "../smart_patch" }`): one mixed selection
(boundary curves, adjacent faces, interior curves and points) is
classified by the host, the dialog settings travel as command options
(per-edge continuity, quad-sided/auto-fit, tension, fit tolerance,
quality), the host previews the solved surface's iso-curves live while the
command is open, and Enter creates the result as one exact NURBS surface
object.  Rational boundary edges are refit as polynomial edges by the host
with the deviation reported in the result line.

`patch_core` modules: `math` (Vec3/Vec4, small dense and banded linear
algebra), `nurbs` (rational curves and surfaces, basis derivatives, knot
insertion), `spec` (serde data model), `energy` (assembly and KKT solve),
`boundary` (loop layout, side fitting, Coons initial surface, continuity rows),
`project` (closest points, projection, trim loops), `solver` (pipeline and
metrics), `analyze` (reports), `refine` (auto knot insertion), `render`
(software preview rasteriser), `fuzz` (deterministic random specs), `demo`
(fixtures).

## Build and run

```sh
# from native/smart_patch
cargo test --workspace --locked     # core, CLI, FFI, UI controller
cargo run --locked -p patch_ui      # headless controller + preview smoke
cargo run --locked -p patch_cli -- report
cargo run --locked -p patch_cli -- solve --demo four-g2 --output result.json
cargo run --locked -p patch_cli -- render --demo tube --shading zebra --out tube.ppm
cargo run --locked -p patch_cli -- fuzz --cases 1000 --seed 0
cargo run --locked -p patch_cli -- bench --runs 3
```

`patch_ui` persists its spec and display settings in
`~/.config/smart-patch/popup.json` (override with `--config FILE`) through
the `persist` module.  All solves run on a worker thread and all preview
renders on a second latest-only worker.  New slider input supersedes an
in-flight solve; Escape cancels, Enter applies, Cmd+Z / Cmd+Y undo and redo,
and CV picking uses the controller's selected CV plus `render::ScreenProjector`.

## Mathematical formulation

The result is one polynomial tensor-product B-spline patch

```text
S(u, v) = sum_i sum_j N_i(u) M_j(v) P_ij,   (u, v) in [0,1]^2
```

with clamped knot vectors.  Boundary edges must be polynomial NURBS curves
(weights all one, or omitted).  Rational boundary edges (circles, arcs and
other exact conics) are refused explicitly by edge name with the typed
`PatchError::RationalBoundaryEdge` error: the solver will not resample a
rational edge and pass an approximate G0 fit off as a match.  Exact rational
output is a follow-up, and until then a caller must convert a rational edge
explicitly or supply a polynomial edge.

### Energy

```text
E(S) = 1/2 * [ a * E_membrane(S) + b * E_thin_plate(S) ]
       + sum_k w_k |S(u_k, v_k) - Q_k|^2

E_membrane   = ∫∫ ( |S_u|^2 + |S_v|^2 ) du dv
E_thin_plate = ∫∫ ( |S_uu|^2 + 2 |S_uv|^2 + |S_vv|^2 ) du dv
a = 1 - fairness,   b = fairness
```

`fairness` is the slider in the popup (0 = membrane / minimal area,
1 = thin plate / minimal bending).  Soft interior points, guide samples and
the reference cloud add weighted rank-one terms to the Hessian and the right
hand side.

### Constraints

Hard linear equalities `C x = d` are enforced exactly:

* boundary position rows (every boundary control point equals the fitted
  boundary curve),
* continuity rows: cross-derivative control points predicted from the
  neighbour surface's tangent plane / curvature / torsion (G1/G2/G3),
* hard interior points and guide samples,
* pinned CV locks,
* periodic seam compatibility (`S`, `S_u`, `S_uu` equal across the seam),
* corner twist compatibility where both sides meet.

The KKT system

```text
[ H  C^T ] [ x ]   [ g ]
[ C   0  ] [ l ] = [ d ]
```

is solved directly.  `H` is SPD and banded in tensor-grid ordering, so it is
factorised with a banded Cholesky; multipliers come from the dense Schur
complement `C H^-1 C^T`.  Constraint rows are rank-reduced before the solve:
redundant rows are dropped and inconsistent duplicates become a typed
`ConflictingConstraints` error.  There is no iterative fitting anywhere.

### Automatic spans

`auto_fit` starts from the minimal patch (one span, degree from the settings),
measures boundary fit, hard interior error and continuity error, and inserts
one knot at the worst location.  It stops when the fit tolerance is met or the
span cap is reached (`SpanCapReached` warning).  Toggling to explicit mode
keeps the current result and its knot vectors as editable CVs
(`fixed_knots_u` / `fixed_knots_v`).

### Continuity

Per edge: G0 (position), G1 (tangent plane, degrees), G2 (normal curvature),
G3 (curvature rate, when the neighbour is polynomial).  Corner tangent-plane
mismatch is reported as `TwistConflict` and excluded from the edge metric by
one spline span (`order` spans for Gk), because a corner CV is shared by two
boundary directions and cannot generally satisfy both neighbours.
Inside-surface C0/C1/C2 jumps at knot lines, Jacobian/fold checks and
parameterisation warnings are reported separately.  `MUTATIONS.md` records a
G1 continuity-row mutation that makes `tests/geometry.rs` fail.

## Results

Default settings unless noted.  `ms` is the solve time reported by the solver
and varies with host load.

| demo | mode | pass | max dev | rms | spans | CVs | solve ms |
|---|---|---|---:|---:|---|---:|---:|
| four | explicit | pass | 5.1e-16 | 2.2e-16 | 4x4 | 49 | 2.8 |
| four | auto | pass | 3.1e-16 | 7.5e-17 | 1x1 | 16 | 4.9 |
| three (collapsed edge) | explicit | pass | 4.5e-16 | 1.6e-16 | 4x4 | 49 | 3.0 |
| three | auto | pass | 2.2e-16 | 4.6e-17 | 1x1 | 16 | 2.9 |
| five | explicit | FAIL (composite side)¹ | 2.8e-2 | 5.1e-3 | 4x4 | 49 | 3.2 |
| five | auto | FAIL (composite side)¹ | 2.2e-3 | 2.8e-4 | 16x16 | 361 | 120 |
| sweep (2 rails) | explicit | pass | 5.4e-16 | 2.1e-16 | 4x4 | 49 | 1.9 |
| sweep | auto | pass | 0.0 | 0.0 | 1x1 | 16 | 1.5 |
| tube (polynomial periodic rails) | explicit | FAIL (coarse) | 2.5e-2 | 1.0e-2 | 4x4 | 49 | 2.9 |
| tube | auto | pass | 4.8e-4 | 1.0e-4 | 9x1 | 48 | 14.3 |
| four + interior | explicit | pass | 6.7e-16 | 2.2e-16 | 4x4 | 49 | 17.1 |
| four + interior | auto | pass | 4.6e-16 | 7.5e-17 | 1x1 | 16 | 16.9 |
| four G1 neighbour | explicit | pass | 5.1e-16 | 2.2e-16 | 4x4 | 49 | 26.9 |
| four G1 neighbour | auto | pass | 5.0e-16 | 1.4e-16 | 4x1 | 28 | 114 |
| four G2 neighbour | explicit | pass | 5.1e-16 | 2.2e-16 | 4x4 | 49 | 39.4 |
| four G2 neighbour | auto | pass | 5.0e-16 | 1.4e-16 | 4x1 | 28 | 127 |

¹ A five-edge loop grouped onto four tensor-product sides puts a composite
curve (G0/G1 junction) on one side; a smooth B-spline side approximates it.
The result is reported as `FAIL` against the fit tolerance, not as a G0
match.  Exactness would need a multi-span C0 knot at the junction.

Rational boundary edges are refused with `RationalBoundaryEdge` before any
fitting; see `tests/geometry.rs`.

G1/G2 neighbour tests: G1 angle 0.00°, G2 curvature mismatch 3.0e-6 at 4x4.
Continuity was verified for neighbour curvatures -0.4, 0.0, 0.2 and 0.6.

### Fuzzing

`patch_cli fuzz --cases 1000 --seed 0` (release): 1000 generated cases across
3/4/5-sided loops, sweeps, tubes, noisy loops, degenerate loops and
deliberately conflicting constraints, at scales 1e-3, 1 and 1e3:

| cases | solved | typed failures | panics | non-finite | deviation bound exceeded | max ms | mean ms |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000 | 681 | 319 | 0 | 0 | 0 | 856.0 | 27.1 |

Every failure was a typed `PatchError` (open loop, degenerate edge,
conflicting constraints, span cap, …).  The same generator runs as a
200-case debug test in `tests/fuzz.rs` and is fully reproducible from the
seed.

## Testing

```sh
cargo test --workspace --locked
cargo test -p patch_core --lib
cargo test -p patch_core --test geometry      # 3/4/5-sided, periodic, continuity, scale, stress, rational refusal
cargo test -p patch_core --test proptest      # deterministic property invariants
cargo test -p patch_core --test fuzz          # 200 randomized cases
cargo run --locked -p patch_ui                # host-neutral controller/preview smoke
```

| suite | coverage |
|---|---|
| `patch_core` unit | basis/derivative finite differences, knot insertion shape preservation, rational circle evaluation, banded/KKT solves, projection, layout |
| `geometry` | 3/4/5-sided, collapsed edge, periodic tube seam, rational-edge refusal by name, G0/G1/G2/G3 against neighbours at several curvatures, locks, conflicts, duplicate constraints, all-CVs-pinned, tiny/huge scale, typed invalid input, JSON roundtrip, dense/noisy/near-degenerate stress |
| `proptest` | deterministic random four-sided loops (finite results or typed errors), curve and surface knot-insertion invariance |
| `fuzz` | 200 cases in debug; 1000 in the CLI run above |
| `patch_ui` | controller state machine (undo/redo, coalescing, bounded history, worker supersede, cancel, locks), headless command sweep, preview worker, persistence roundtrip |
| `patch_cli` | binary end-to-end: help, demo JSON, solve output, PPM render, a small fuzz run, typed invalid input |
| `patch_ffi` | C ABI roundtrip, error codes, invalid UTF-8/JSON/geometry, null pointers |

## Known limitations

1. Output is a polynomial B-spline patch: rational boundary curves (circles,
   arcs) are refused by name with `RationalBoundaryEdge` instead of being
   approximated.  A rational patch representation or exact rational edge
   reuse is the principled fix.
2. A loop with more than four edges mapped onto four tensor-product sides
   puts a composite curve on one side; a C0/G1 junction is approximated by a
   smooth side (five-sided demo) and reports `FAIL` when outside tolerance.  A
   C0 knot with full multiplicity at the junction would make it exact.
3. At patch corners the tangent plane is over-determined by two boundary
   directions.  Corner mismatch is reported as `TwistConflict` and excluded
   from the G1 metric; it is not silently solved.
4. A perfectly smooth closed loop has no genuine corners, so any four-sided
   mapping has a corner parameterisation singularity.  The layout therefore
   prefers real loop vertices; a fully smooth loop is flagged, not hidden.
5. G3 is best-effort and skipped for non-polynomial neighbours.
6. Trimming affects display (and projection inputs); the underlying surface
   stays untrimmed and valid.
7. The solve is serial: the banded direct solve is fast for popup-sized
   patches (~50 ms typical, sub-second for 16x16 auto patches) but does not
   yet use multiple cores.
8. `patch_ui` carries the controller and software preview worker only; the
   native host's `Patch` command drives this solver core directly (command
   options plus a cached live iso-curve preview), not the `patch_ui`
   popup controller.
9. The workspace is registered in the `native/source_tools` publication and
   audit sets.

## Prioritized improvements

1. Exact rational output patches (carry weights through the solve) or exact
   rational edge reuse, lifting the `RationalBoundaryEdge` refusal.
2. C0 knot multiplicities at composite side junctions so N-sided loops are
   represented exactly.
3. True n-sided (Gregory / multi-patch) mapping instead of forcing four sides,
   eliminating corner singularities for smooth loops.
4. Parallel energy assembly and banded factorisation (`rayon`), targeting
   large auto-span patches.
5. Continuity as hard KKT rows on the normal derivative instead of predicted
   fixed rows, letting the solver distribute corner error optimally.
6. Wire `patch_ui`'s controller and preview worker into the application's own
   UI layer and trim loop editing.
7. Trim evaluation and surface-surface intersection for projection workflows.
8. Add a long-running fuzz corpus to CI.

## PR #1102 context

PR #1102 proposed a Python smart-patch engine.  The maintainers asked for no
new Python, geometry in native Rust, exact NURBS boundaries (never silently
approximated), and a solver core the application can link.  This workspace
keeps the functionality native and self-contained: geometry and solving in
the linkable `native/smart_patch` root crate, a host-neutral popup controller
in `patch_ui`, headless CLI and C ABI.  It does not modify `native/pure_core`
or add Python.
