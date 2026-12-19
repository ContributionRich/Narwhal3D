# Smart Patch

A standalone Rust workspace for filling a boundary loop with a smooth NURBS
surface: constrained energy minimisation, continuity analysis against
neighbour surfaces, automatic knot refinement, a live egui popup, a headless
CLI and a C ABI.

This workspace is a rework of the Smart Patch engine from PR #1102 into one
self-contained native workspace.  It contains no Python, does not touch
`native/pure_core`, and keeps all geometry and solving in Rust.

![popup](docs/screenshots/popup_default.png)

## Crates

| crate | what it is |
|---|---|
| `patch_core` | Pure Rust geometry, solver and analysis. `#![forbid(unsafe_code)]`, deterministic, no UI or host dependencies. |
| `patch_ui` | The egui/eframe popup with a live preview. Talks to the core only through the controller command interface. |
| `patch_cli` | Headless runner: `solve`, `render`, `fuzz`, `bench`, `report`, `demo`. |
| `patch_ffi` | `cdylib` + `rlib` C ABI: opaque handle, JSON in/out, `catch_unwind`, explicit free/destroy. |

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
cargo run -p patch_ui                  # the always-on-top popup
cargo run -p patch_ui -- --headless     # window-free UI smoke run
cargo run -p patch_ui -- --screenshot popup.ppm   # capture one frame

cargo test --workspace                 # all tests
cargo run -p patch_cli -- report       # metrics table for every demo
cargo run -p patch_cli -- solve --demo four-g2 --output result.json
cargo run -p patch_cli -- render --demo tube --shading zebra --out tube.ppm
cargo run -p patch_cli -- fuzz --cases 1000 --seed 0
cargo bench -p patch_core --bench solve
```

The popup persists its spec and display settings in
`~/.config/smart-patch/popup.json` (override with `--config FILE`).  The CLI
writes PPM previews; convert them with any image tool.

The popup is always-on-top of the 3D viewport, keeps all solves on a worker
thread and all preview renders on a second latest-only worker.  New slider
input supersedes an in-flight solve; Escape cancels, Enter applies, Cmd+Z /
Cmd+Y undo and redo.

## Mathematical formulation

The result is one polynomial tensor-product B-spline patch

```text
S(u, v) = sum_i sum_j N_i(u) M_j(v) P_ij,   (u, v) in [0,1]^2
```

with clamped knot vectors.  Rational input curves are sampled and fitted to
this polynomial patch (the patch itself carries unit weights); this is a
documented limitation, not a silent approximation.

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
parameterisation warnings are reported separately.

## Results

Release build, Apple Silicon, default settings unless noted.  `ms` is the
solve time reported by the solver.

| demo | mode | pass | max dev | rms | spans | CVs | solve ms |
|---|---|---|---:|---:|---|---:|---:|
| four | explicit | pass | 5.1e-16 | 2.2e-16 | 4x4 | 49 | 3.2 |
| four | auto | pass | 3.1e-16 | 7.5e-17 | 1x1 | 16 | 2.4 |
| three (collapsed edge) | explicit | pass | 4.5e-16 | 1.6e-16 | 4x4 | 49 | 1.8 |
| three | auto | pass | 2.2e-16 | 4.6e-17 | 1x1 | 16 | 1.6 |
| five | explicit | approximation¹ | 2.8e-2 | 5.1e-3 | 4x4 | 49 | 2.5 |
| five | auto | approximation¹ | 2.2e-3 | 2.8e-4 | 16x16 | 361 | 129.6 |
| sweep (2 rails) | explicit | pass | 5.4e-16 | 2.1e-16 | 4x4 | 49 | 2.0 |
| sweep | auto | pass | 0.0 | 0.0 | 1x1 | 16 | 1.3 |
| tube (periodic) | explicit | coarse² | 2.9e-2 | 1.2e-2 | 4x4 | 49 | 2.1 |
| tube | auto | pass | 7.5e-4 | 2.5e-4 | 14x1 | 68 | 26.5 |
| four + interior | explicit | pass | 6.7e-16 | 2.2e-16 | 4x4 | 49 | 15.5 |
| four + interior | auto | pass | 4.6e-16 | 7.5e-17 | 1x1 | 16 | 17.4 |
| four G1 neighbour | explicit | pass | 5.1e-16 | 2.2e-16 | 4x4 | 49 | 34.6 |
| four G1 neighbour | auto | pass | 5.0e-16 | 1.4e-16 | 4x1 | 28 | 148.1 |
| four G2 neighbour | explicit | pass | 5.1e-16 | 2.2e-16 | 4x4 | 49 | 42.2 |
| four G2 neighbour | auto | pass | 5.0e-16 | 1.4e-16 | 4x1 | 28 | 152.5 |

¹ A five-edge loop grouped onto four tensor-product sides puts a composite
curve (G0/G1 junction) on one side; a smooth B-spline side approximates it.
The error is bounded, monotone under refinement and the parameterisation is
regular.  Exactness would need a multi-span C0 knot at the junction.
² Four spans are simply too coarse for the rational circle rails; auto fit
reaches 7.5e-4.

G1/G2 neighbour tests: G1 angle 0.00°, G2 curvature mismatch 3.0e-6 at 4x4.
Continuity was verified for neighbour curvatures -0.4, 0.0, 0.2 and 0.6.

### Benchmarks

```text
Median solve time (criterion, release, 2 s measurement window):

| benchmark | median |
|---|---:|
| 1x1 spans | 2.61 ms |
| 2x2 spans | 3.61 ms |
| 4x4 spans | 3.13 ms |
| 6x6 spans | 3.36 ms |
| 8x8 spans | 3.43 ms |
| 4x4 + 0 interior constraints | 3.13 ms |
| 4x4 + 4 interior constraints | 5.13 ms |
| 4x4 + 12 interior constraints | 10.02 ms |
| 4x4 + 24 interior constraints | 16.43 ms |
| auto four | 2.68 ms |
| auto tube | 29.49 ms |
| auto five | 132.91 ms |
| `solve_json` (G1 neighbour) | 35.54 ms |

Solve time grows roughly linearly with the number of hard constraints (the
dense Schur complement is at most `max_constraints` square) and stays
sub-linear in span count for these sizes.  Auto five is the heaviest case
because it refines to 16x16 before hitting the span cap.
```

### Fuzzing

`patch_cli fuzz --cases 1000 --seed 0` (release): 1000 generated cases across
3/4/5-sided loops, sweeps, tubes, noisy loops, degenerate loops and
deliberately conflicting constraints, at scales 1e-3, 1 and 1e3:

| cases | solved | typed failures | panics | non-finite | deviation bound exceeded | max ms | mean ms |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000 | 681 | 319 | 0 | 0 | 0 | 616.9 | 16.2 |

Every failure was a typed `PatchError` (open loop, degenerate edge,
conflicting constraints, span cap, …).  The same generator runs as a
200-case debug test in `crates/patch_core/tests/fuzz.rs` and is fully
reproducible from the seed.

## Testing

```sh
cargo test --workspace        # core, CLI, FFI, UI
cargo test -p patch_core --lib
cargo test -p patch_core --test geometry      # 3/4/5-sided, periodic, continuity, scale, stress
cargo test -p patch_core --test proptest      # property-based invariants
cargo test -p patch_core --test fuzz          # 200 randomized cases
cargo run -p patch_ui -- --headless           # real UI code, every command
```

| suite | coverage |
|---|---|
| `patch_core` unit | basis/derivative finite differences, knot insertion shape preservation, rational circle, banded/KKT solves, projection, layout |
| `geometry` | 3/4/5-sided, collapsed edge, periodic tube seam, G0/G1/G2/G3 against neighbours at several curvatures, locks, conflicts, duplicate constraints, all-CVs-pinned, tiny/huge scale, typed invalid input, JSON roundtrip, dense/noisy/near-degenerate stress |
| `proptest` | random four-sided loops (finite results or typed errors), curve and surface knot-insertion invariance |
| `fuzz` | 200 cases in debug; 1000 in the CLI run above |
| `patch_ui` | controller state machine (undo/redo, coalescing, bounded history, worker supersede, cancel, locks), headless egui UI pass, every control, CV picking, persistence roundtrip |
| `patch_cli` | binary end-to-end: help, demo JSON, solve output, PPM render, a small fuzz run, typed invalid input |
| `patch_ffi` | C ABI roundtrip, error codes, invalid UTF-8/JSON/geometry, null pointers |

## Known limitations

1. Output is a polynomial B-spline patch: rational boundary curves (circles)
   are approximated by fitting.  A rational patch representation is the
   principled fix.
2. A loop with more than four edges mapped onto four tensor-product sides
   puts a composite curve on one side; a C0/G1 junction is approximated by a
   smooth side (five-sided demo).  A C0 knot with full multiplicity at the
   junction would make it exact.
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
8. `patch_ui` preview rendering is a software rasteriser; it is on a worker
   thread but has no GPU acceleration.
9. This new workspace is not yet registered in `native/source_tools`
   publication/audit sets (that registration belongs with the upstream
   commit).  `native/pure_core` is untouched.

## Prioritized improvements

1. Exact rational output patches (carry weights through the solve) to remove
   the circle/rail approximation.
2. C0 knot multiplicities at composite side junctions so N-sided loops are
   represented exactly.
3. True n-sided (Gregory / multi-patch) mapping instead of forcing four sides,
   eliminating corner singularities for smooth loops.
4. Parallel energy assembly and banded factorisation (`rayon`), targeting
   large auto-span patches.
5. Continuity as hard KKT rows on the normal derivative instead of predicted
   fixed rows, letting the solver distribute corner error optimally.
6. GPU preview (wgpu backend) and interactive edge/CV picking with a real
   3D viewport.
7. Trim evaluation and surface-surface intersection for projection workflows.
8. Register the workspace in `source_tools` publication/audit manifests and
   add a long-running fuzz corpus to CI.

## PR #1102 context

PR #1102 proposed a Python smart-patch engine.  The maintainers asked for no
new Python, geometry in `native/geometry_core` and commands in
`native/command_core`, exact NURBS, and a split from the view-cube PR #1098.
This workspace keeps the functionality native and self-contained: geometry and
solving in `patch_core`, UI in `patch_ui`, host integration points in the CLI
and FFI.  It does not modify `native/pure_core` or any existing source set.
