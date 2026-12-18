# host_snaps — scoped native snap query API

GPL-3.0-or-later. No host/core changes. Exact input geometry stays immutable;
this crate returns snap coordinates, never replacement document geometry.

`query(&[Target], &Query) -> Result<Outcome, Error>` admits host-visible targets,
optionally locked targets, and returns a best snap plus **explicit unsupported
requests**. Consumers MUST surface/check `Outcome.unsupported`; `best == None`
alone does not mean there is no geometric solution. Target carries stable object
and edge IDs. Query carries physical-pixel event mouse, row-major world-to-clip
camera/viewport, CPlane axes, aperture, enabled modes, optional previous point,
and world residual tolerance. `Snap` includes source identity, curve parameter,
world/screen location, mode, pixel distance and optional second target for Int.
`marker` returns the measured square outline and mode label, or hides on pane
mismatch; no invented per-mode glyphs. Projection is bottom-left physical pixels.

## Exactness and coverage

| Input | Implemented modes | Explicit gaps |
|---|---|---|
| Point | Point | Other modes inapplicable |
| Exact line segment | End, Mid, Quad, Near, Perp, Int | Tan continuum refused |
| Exact circular arc/circle | End/seam, Mid, Cen, Quad, Perp, Tan, Near, line Int | Near only orthographic similarity on circle plane; no circle-circle Int; Knot needs source NURBS metadata |
| Validated openNURBS NURBS (trimmed) | End/corners, interior Knot | Mid, Cen classification, Quad, Near, Perp, Tan and Int refused |

Line and circle points are evaluated with `pure_core::nearest::Nurbs`, including
rational quadratic circle evaluation (not chord interpolation). Circle axes must
be orthonormal; circles use CCW radians and a sweep <= 2pi. Generic NURBS accepts
openNURBS homogeneous CVs and its reduced knot convention. A host can split a
polycurve into exact segments but must provide seam/corner metadata; this is not
an archive parser or exact OCCT edge extractor. Ellipses and unknown conics are
not silently classified as circles. No sampled display-polyline input exists.

Solves are floating point, analytic-to-residual-tolerance, NOT certified symbolic
or interval geometry. Unstable/parallel line intersections, overlaps, noncoplanar
line/circle pairs and perpendicular/tangent continua are explicitly refused.
Endpoint Perp feet are excluded like the measured app. An off-plane circle Tan
has no solution. Circle Quad uses CPlane extrema; constant-axis extrema continua
are skipped. No promise of general NURBS root completeness is made.

## Measured policy / source provenance (base 2b31ba99)

- `narwhal3d/osnap.py:76-118,648-746`: discrete beats Near; ascending pixel
  distance rounded to nine decimal places, then Cen/End/Int/Knot/Mid/Near/Perp/
  Point/Quad/Tan order; stable source ties; Perp/Tan suppressed without base;
  locked admission. Defaults/priority are application policy, not Rhino defaults.
- `native/selection_core/src/lib.rs:3871-3990`: line Mid 5 rather than unequal
  samples' middle 2; inclusive 10px radius witness at world x=.2 in 100px view.
  `:5392-5483`: intersection/strict Perp witnesses. Tests use independent line
  coordinates from these witnesses and `spike/test_osnap_native_parity.py:90-136`.
- `native/ui_core/src/ui_snap_marker.rs:228-285`: eight box endpoints, label
  baseline x+h+4,y+h-2; half-size already physical pixels; no filled triangles.
- `native/pure_core/src/nearest.rs`: evaluator provenance / homogeneous convention.
- Read-only help queries: `PYTHONDONTWRITEBYTECODE=1 python3 spike/rhino_help.py
  Osnap` resolves to NoSnap stub. Explicit `user_interface/object_snaps --raw`
  provides actual definitions. Quad is CPlane extrema; closed seams are End;
  interior knots differ from corners; Perp/Tan require previous point.

This is a **partial T8 checkpoint**, not full app parity. Current app Perp/Tan/Int
use approximate sampled candidates; exact line/circle solves intentionally do
not reproduce those errors. Generic NURBS modes, full polycurve per-segment Mid,
closed planar-polyline Cen, ellipse extra quadrants, visibility extraction,
ProjectOsnap, UI enable/one-shot state, occlusion, host wiring and Blender float32
projection bit parity remain unimplemented/unqualified. Camera math here is f64,
not the application's Blender float32 boundary. Existing golden hashes dependent
on that boundary are not claimed to match. Tests use analytic expectations and
existing line/marker witnesses, not regenerated implementation goldens.

Limits: at most 1024 admitted/input targets and 65536 CVs per NURBS; callers must
also cap source data allocation before constructing inputs. Pairwise Int is O(n²).
Circle Knot is explicitly refused without source NURBS knot metadata: analytic classification alone does not establish the source knot vector. Supply NurbsData for Knot queries. Only geometry requiring a requested mode is solved. Unsupported Near is reported
only if Near is reached (the app deliberately skips it when discrete snaps win).

Offline qualification (resource wrapper/lock must be supplied by caller):
`cargo +1.95.0 test --offline --manifest-path native/host_snaps/Cargo.toml`;
`cargo +1.95.0 fmt --manifest-path native/host_snaps/Cargo.toml -- --check`;
`cargo +1.95.0 clippy --offline --manifest-path native/host_snaps/Cargo.toml
--all-targets -- -D warnings`. Full host/app gate is integration responsibility.

### Parameter convention

`Line` parameters are normalized linear [0,1]. `Circle` parameters are normalized
angular [0,1] mapped to `start + t*sweep`; these are **not** a source file's
rational NURBS parameters. `NurbsData` preserves the supplied source parameter
and trim interval. A host must not apply an analytic-circle parameter directly
to an unrelated source NURBS knot domain.
