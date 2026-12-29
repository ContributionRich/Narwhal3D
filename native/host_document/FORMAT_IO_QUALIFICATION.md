# Native format I/O — #1139 scoped checkpoint

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](../../docs/technical-reference.md).

Base: `d3e2badddf34a6e7c362b2755f44489e831783c9`.

## Qualified change

Native host DXF export now calls `Document::export_dxf_exact`, using the existing
pure-core R2018 Natural writer. General rational NURBS and tilted arcs become
SPLINE entities, not sampled polylines. Analytic World-XY circles/arcs, lines,
actual source polylines and polycurve segment order retain their existing forms.
NURBS come from exact openNURBS archive control points/weights/knots, not sampled
viewport geometry. Homogeneous poles are dehomogenized and the two superfluous
DXF endpoint knots restored. The writer's approximation report must be empty
before the destination is written. A selected non-curve refuses the entire
export, preserving any existing destination. Export does not mutate the document.

The existing `export_dxf` API remains the explicitly documented legacy app-parity
R12 route, with its original byte-equality test unchanged. It is not the native
host command's default anymore. No new codec, geometry recipe or Undo stack.

## Fresh actual-file witnesses

- Literal independent DXF circle `(3,4,0), r=2`, quarter arc `(5,4,0)` to
  `(3,6,0)`, and rational 3-D cubic poles `(0,0,0), (1,3,1), (4,-2,2),
  `(6,1,3)` with weights `1, 1/2, 2, 1`.
- Real Import → exact Export → real Import, both inch and millimetre source/model
  units, literal `$INSUNITS` assertion, independently expected mm coordinates.
  Circle stays degree-2 rational/9 poles, arc degree-2 rational/3 poles; cubic
  degree-3 rational/4 poles with exact knot vector and independent rational
  Bernstein evaluations at 33 parameters. No POLYLINE/LWPOLYLINE substitution.
- Source geometry archives unchanged; imported batch Undo removes all three,
  Redo restores all three through the existing document history.
- Existing tilted-arc/general-spline/polycurve fixture exports eight exact
  entities, including two SPLINEs; reimport retains higher-degree curves.
- Non-curve refusal leaves an existing destination byte-identical.
- Public headless App command builds a Curve, selects and exports it, checks
  SPLINE output, and verifies SVG/PDF/AI/CDR export is still refused without files.

Production mutations observed assertion RED and restored GREEN: replace weights
with 1; force millimetre output units; select R12 approximation; silently skip a
selected non-curve; route the App back through legacy export. An outer timeout
interrupted the first mutation batch after the final refusal assertion failed;
that fault was explicitly restored and the complete focused suite rerun GREEN.
No compilation failure or lock timeout counted as a killed mutation.

## Audit and remaining assignment (not completed)

| Format | Measured native-host status at this checkpoint |
| --- | --- |
| DXF | Exact curve export connected; existing import and malformed-input tests pass. Non-curve export refuses atomically. |
| SVG | Existing importer passes app-parity/malformed-input tests. Its path-arc conversion reports an approximation; it is **not** qualified as exact general arc import. Export unsupported. |
| PDF/AI | Existing PDF/PDF-compatible-AI importer passes app-parity/malformed-input tests; legacy PostScript AI refused. General exact rational-curve round-trip/export unqualified. |
| CDR | `cdr_core` contains a bounded v15 subset codec, but no native host import/export adapter exists. Native command refuses; **CDR is not implemented in the host**. |

Next work must connect established vector/CDR cores only for exactly representable
curves, refuse unsupported rational/conic cases by name, and qualify actual files
with independent expectations. The existing vector encoder takes cubic Beziers;
passing sampled polylines or fitted cubics is not an exact-NURBS implementation.
No claim that #1139's all-format acceptance is complete.

## Validation boundaries

All builds/tests/lints under shared flock, `nw-cap.slice`, nice 19, jobs 4,
dev/test debug 0 and incremental 0. Fresh own target, pinned openNURBS PIC SDK;
no geometry-core/OCCT rebuild required for these curve-only witnesses. Refreshed
exact-env was inspected; its unavailable OCCT runtime path was not silently reused.

Scoped document Clippy all-targets passes with command-line allowances only for
exact-base dead_code (occt.rs:182/255 in this non-OCCT configuration) and
clippy::type_complexity (history.rs:82, lib.rs:1876). Scoped host lib/tests Clippy
passes with only exact-base redundant_closure, unnecessary_map_or and
doc_lazy_continuation allowances (curve_cmds.rs:399/693, ui.rs:1428/1429).
Exact-base controls reproduced those diagnostics; no source suppression or
unrelated lint change. New test needless_range_loop diagnostic was fixed.

No complete run_tests/desktop/release/cross-platform qualification: GUI/Blender
execution was prohibited. No push, PR/comment, designserver, integration-tree or
personal-tree edits. Whole tracked Python remains 16,612,234 bytes, net zero.

## Checkpoint 2 — native SVG/PDF/PDF-compatible AI polynomial subset

The former unsupported-export entries above describe checkpoint 1. Now the native
host wires `export_vector_exact` through the existing vector encoder. It accepts
World-XY polynomial line/quadratic/cubic Bezier spans (including degree-elevated
lines/quadratics and clamped piecewise Bezier chains), rejects non-Bezier knots,
unequal rational weights, degree >3, nonzero Z and non-curves by object UUID.
Circles/arcs represented by rational NURBS are refused, not fitted. The A4 page
is explicitly OURS, 210x297 mm, origin lower left and model scale 1:1; no print
layout UI or arbitrary document view projection is claimed.

Existing serializers are reused with an additive safe Rust full-precision path:
shortest round-trip decimal coordinates instead of legacy four-decimal PDF and
SVG rounding. Original C ABI formatting remains byte-identical (16 existing
vector-codec/job unit tests pass). AI is explicitly a PDF-compatible file, not
legacy PostScript Illustrator. Existing importers perform the actual roundtrip.

Independent literal line/quadratic/cubic tests check 33 Bernstein evaluations
per curve through every format, mm and inch models, <1e-10 mm absolute error,
exact curve degree/type (a line may stay a line), source archives unchanged and
one existing Import Undo/Redo. Rational/nonplanar/non-Bezier refusal preserves
an existing destination for all three formats. Public App Line->Export confirms
all three production command routes create real SVG/PDF files.

Five production mutations freshly RED/restored GREEN, repeated after formatting:
wrong quadratic elevation coefficient, ignore model unit scale, allow unequal
weights, allow nonzero Z, drop PDF full precision. New needless-range and
single-element-loop/argument-count lints were fixed, not suppressed. Pure-core
lib strict Clippy passes; document all-target and host lib/tests pass with only
the previously recorded exact-base command-line allowances. No source allows.
CDR is still unsupported at this checkpoint; full #1139 acceptance remains open.

## Checkpoint 3 — native CDR v15 fixed-grid curve adapter

The checkpoint-1/2 unsupported-CDR statements are superseded **only for this
bounded subset**. Native `Export file.cdr` now consumes the same exact polynomial
control nets, calls the existing `cdr_core` nine-entry v15 package encoder and
publishes only on success. `Import file.cdr` accepts that package or the existing
raw CDRF v15 RIFF subset via the existing decoder. No alternate ZIP/RIFF engine,
external program or SDK binding was introduced. Safe typed Rust request/result
records expose the established codec; the old C ABI behavior is unchanged.

Before encoding, every page-centred cubic pole must be on CDR's signed fixed
0.0001 mm grid. Any required coordinate quantization is refused by name before
file replacement; rational/non-Bezier/non-World-XY curves retain the shared named
refusals. This deliberately conservative subset can refuse otherwise valid CDR
geometry. General CDR/text/bitmap/fill editing, arbitrary ZIP layouts/versions,
and exact rational circles/arcs are **not implemented**. Import explicitly notes
per-colour layers and that original layer hierarchy and outline widths are not
imported. No external CDR application interoperability qualification is claimed.

Actual independent literal fixtures: line, open cubic, closed cubic, both mm and
inch models. Package decode checks physical mm coordinates before host Import;
Import into the matching model units checks 33 independent Bernstein evaluations
per curve, correct degree/poles, original archives unchanged, one Undo/Redo.
The App command path exports a real PK ZIP file, Imports it and verifies one
Undo/Redo. A fractional-control-net test proves grid refusal preserves an
existing destination; a circle proves named rational refusal. Prefix truncations
and matching-but-corrupt local/central CRC fields refuse with no publication.
CDR input is read with a 64 MiB+1 bounded stream, then the decoder's 64 MiB limit.

Six CDR production mutations freshly assertion RED/restored GREEN: allow grid
rounding, omit import model scaling, zero imported Y poles, bypass CRC checking,
misroute host export and misroute host import. The initial scaling mutant
survived because Import targeted mm; that result was rejected, and the witness
was strengthened with inch-target Import plus independent package-mm checks.
All four core/adapter mutations then failed as intended and restored GREEN,
including a repeat after formatting. The vector host export route was also
mutated independently (write DXF instead) and assertion RED/restored GREEN.

Combined final scoped run: CDR core 27, existing vector codec/job 16, document
DXF export 6 + DXF import 2 + vector import/export/CDR 7, public App native-format
3 — all PASS. Four crate fmt checks pass. Strict CDR all-target and pure-core
lib Clippy pass; document all-target and host lib/tests Clippy pass with only
the exact-base allowances recorded above. New items-after-test-module lint was
fixed, not suppressed. The sole added path dependency is existing `cdr_core`;
all three reverse-dependency lockfiles updated offline without version upgrades.
The two added downstream zlib-rs records already exist in cdr_core's lockfile.

Still not full #1139: no exact SVG path-arc import, SVG rational conic export,
PDF/AI circle/arc or general rational NURBS export, general CDR, full native host
suite/GUI/platform/release qualification. Unsupported export cases refuse rather
than fit. No new Python; whole tracked Python 16,612,234 bytes, net zero.
