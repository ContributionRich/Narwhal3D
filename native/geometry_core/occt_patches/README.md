# OCCT patch series

> **Note.** References below to a Python or Blender host, tooling or test are historical: that code has been removed, and the application is now the native Rust host only.

`mitcad-occt-8.0.1.series` holds 584 patches to the official OpenCASCADE
Technology (OCCT) source at tag `V8_0_1` (commit
`b8f597c677811d1f9f4d8a97f5ae2825c0353a42`, the revision `build.rs` pins), applied
in the order they appear.

## Origin and licence

The patches come from the MitCad project, https://github.com/mitcad/Mitcad,
directory `third_party/vcpkg-ports/opencascade`, commit
`946268f51f7b6e47a353f7806323ef9e3675457b` (2026-12-18). Credit for them goes
to the MitCad contributors. MitCad's own repository is MIT-licensed, but these
patches modify OCCT, so they are under **OCCT's licence**:
`LGPL-2.1-only WITH OCCT-exception-1.0`. Each patch says so in its header. See
`licenses/LGPL-2.1-or-later.txt` and `licenses/OCCT-exception-1.0.txt`.

The series file is the patches' bytes, unchanged. Each patch is preceded by a
`#### PATCH <name> <sha256>` line.

## What they change

Most of them (about 400) fix fillets and chamfers (`ChFi3d`, `ChFiKPart`,
`BRepBlend`, `BlendFunc`). The rest fix:

- offsets and thick solids (`BRepOffset`, about 60);
- `ShapeUpgrade_UnifySameDomain`, `ShapeFix`, `BRepCheck`, booleans and
  classification (speed and correctness);
- safety when memory allocation fails (`Standard`, `NCollection`,
  `OSD_ThreadPool`);
- a few meshing, HLR, STEP-reader, OpenGL and font fixes.

Several patches change public OCCT headers, including `NCollection` containers
in `TKernel` and `CSLib_Class2d`. So the patched libraries are **not ABI-compatible**
with binaries built against unpatched OCCT headers, such as the
`cadquery-ocp-novtk` wheel's Python bindings. Use them only with code built
against these patched headers.

## Left out

Five of MitCad's 589 patches are not in the series:

| patch | why |
|---|---|
| 0001 to 0005 | vcpkg/CMake packaging patches; not needed by our build |

Until 2026-12-20 six more were left out (1521, 2582, 4821, 4863, 5276, 5380); the
history below records why and how that was resolved. The series is now every other
patch in MitCad's portfile order.

### Retrial with `canonical_walked` (2026-12-18): still left out

MEASURED on designserver: OCCT V8_0_1 plus all 584 MitCad patches (the 578
here, 1521 and the five that need it, in MitCad's portfile order; all apply),
built Release with `-Wl,-Bsymbolic-functions`, then `geometry_core`'s whole
suite against it with `cpp/canonical_walked.inc` in place.

- The tolerance regression is fixed. With 1521 the move fixture's second
  fillet leaves 1e-4 on two exact circle edges, the corner sphere's pole
  (a degenerated edge) and their vertices, although they lie within 1e-15 of
  their faces. `canonical_walked` rebuilds them: every edge and vertex is back
  at 1e-7 (`adjacent_fillets_keep_confusion_tolerance`, RED on the patched
  kernel with the pole step removed).
- The stateless move is unchanged. Moving face 2, edge 20 and vertex 1 gives
  the unpatched volumes to within 3e-12.
- The local-move session still differs from the stateless result, so
  `edit_session_matches_stateless_and_uses_immutable_original` fails (its
  1e-8 bar), and five more session tests fail only because that test poisons
  their shared lock. The session differs by 2.4e-7 mm³ on the face-2 move
  (6671.594079703706 against 6671.594079465292) and by 0.0147 mm³ on the
  vertex-1 move (6753.790172680955 against 6753.775440135632). The edge-20
  move matches. Face, edge and vertex counts and face kinds match. So the
  difference is not tolerance: the session's cached plan (`live_source`,
  `face_strategies`, `certified_merge_choices`) rebuilds these moves
  differently on the 1521 fixture. One visible topological difference is the
  corner sphere's parametrization: its axis is +Y with 1521 and -Y without it,
  with the pole on the face boundary either way. Whether that is the cause is
  NOT yet verified.
- Every other test passes with the 584 patches, including the patch-series
  cases and the cylinder/cone blend test.

So the six patches stay out until the session reproduces the stateless move on
the 1521 fixture.

## Checking the series

```bash
scripts/source_tools.sh occt-patches check --source vendor/occt-src   # copies touched files, never edits the source
scripts/source_tools.sh occt-patches apply --source <writable OCCT copy>
```

The `check` command reads the series and verifies the SHA-256 pinned in
`native/source_tools/src/occt_patches.rs`, each patch's own hash and its licence
header. It then applies every patch in order to a scratch copy of the files the
series touches. It fails, naming the first patch that does not apply. Run it on
every OCCT bump. A patch that no longer applies must be re-based, dropped (with
the reason recorded above), or confirmed to be in the new OCCT upstream.

To change the series, update this README and the pinned hash in the same commit.

## Status

The patched kernel is the DEFAULT (2026-12-22, K1 done: no Python file imports
OCP). `patched-occt` is a default feature of geometry_core;
`scripts/build_patched_occt.sh` builds the pinned source plus this series into
`tools/occt-patched/{src,lib}` (unversioned sonames, only the toolkits `build.rs`
links), and `scripts/setup_dev_native.sh` and `run_tests.sh` build and test against
it. The test library finds it through its `$ORIGIN/occt` RUNPATH. Release
packaging still ships the wheel's official libraries and must switch to these
before the next release; the release notices must then name these patches.

MEASURED behaviour changes against the official kernel (geometry_core suite):

- The move fixture's corner fillet left a 1e-4 FACE tolerance after
  `canonical_walked` had rebuilt every edge and vertex to 1e-7; at a 1e-3 scale the
  local-move admission refused the whole solid. `canonical_walked` now gives such a
  face (every edge exact) the confusion tolerance. Same refusals as before at that
  scale (face 2, edge 5, vertex 1).
- Moving the corner sphere's pole (vertex 8) is refused by the official kernel (no
  exact candidate) and succeeds on the patched one; the independent local-move
  oracle accepts the result in full.
- Recipe replay goldens and the representation audit are unchanged.

### Building geometry_core against the patched kernel

The kernel is chosen by the `patched-occt` cargo feature, ON by default, never
inferred (`--no-default-features` selects the official source). With it, `NARWHAL_OCCT_SOURCE_DIR` must hold V8_0_1 with this whole
series applied (`build.rs` checks for every file the series creates) and
`NARWHAL_OCCT_LIB_DIR` the libraries built from that tree. Without it, a patched
source is refused. The patched adapter references functions only the patched
TKernel and TKFillet export, so pairing patched headers with official libraries
fails to link. `narwhal_geometry_core_occt_patched()` is exported only by a
patched build.

### Local retrial with the patched-occt feature (2026-12-20)

MEASURED on Linux: OCCT V8_0_1 plus this series (source identical to
`source_tools occt-patches apply`), Release, `-Wl,-Bsymbolic-functions`, only the
toolkits `build.rs` links. With `--features patched-occt`:

- `geometry_core` tests: 217 passed, 2 ignored (the official build's 216 plus
  `patched_kernel_is_linked`; `occt_patch_series_makes_these_exact` replaces the
  official refusal test). `host_document`: 127 passed.
- `spike/audit_representation.py` and `spike/test_boolean.py`: pass, output
  identical to the official kernel's (face counts, airtightness, volumes). They
  still measure mostly through the Python OCP wheel, which stays official until K1.
- Local-move scale, curved/creased/six-edge moves, movability catalogs, Join and
  Cap admission: pass.
- `spike/test_native_recipe_replay.py` FAILS two byte goldens: #79 (box) and #89
  (cone), both with a mirroring `xform`. The geometry is the same (equal volume and
  face kinds, valid, each minus the other is empty); the bytes differ because
  `3897-breptools-mirror-copy-wires-in-reverse-order` stores a mirrored copy's
  wires in reverse order. MEASURED: the series without 3897 passes. Adopting the
  series therefore needs those two goldens re-frozen, or 3897 dropped.

  Decision: keep 3897 (all 578). MEASURED (2026-12-20) replaying #79 and #89 with the
  official and the patched geometry core and comparing through OCP: equal volume
  (128 and 4π), face kinds, edge counts, tolerances and validity; each minus the other
  has volume 0; vertex sets and every edge's and face's B-spline control-point set are
  equal up to ordering (12 decimals). So the two goldens are re-frozen for the patched
  kernel only: `sha256_patched_occt` in `spike/data/native_recipe_goldens.json`, used
  when the loaded core exports `narwhal_geometry_core_occt_patched()`. The official
  kernel's goldens are unchanged and still checked against it.

The six left-out patches, retried on top of the series in portfile order (each
needs the ones before it: 1521 <- 2582 <- 4821 <- 4863 <- 5380, 4863 <- 5276):
all FAIL `edit_session_matches_stateless_and_uses_immutable_original` with the
same numbers as before, the coaxial-fillet port notwithstanding: face 2 moves
differ by 2.384e-7 mm³ and vertex 1 by 0.0147 mm³ (6753.775440135632 stateless,
6753.790172680955 session). They stay out.

Root-cause attempt (MEASURED 2026-12-20, all 584 patches, `v584` variant; UNRESOLVED):

- The only factor is the session's commit copy. Its move runs on a
  `BRepBuilderAPI_Copy` of the decoded shape (`isolated_move_source`); the stateless
  move runs on the decoded bytes. Passing no cached plan, no face strategies or no
  merge choices changes nothing; running the session on the uncopied source matches
  the stateless volumes exactly. Copying geometry too (`copyGeom=true`) or keeping
  meshes does not help.
- The copy serializes to different bytes of the same size: on three edges `Copy`
  moves the `BRep_CurveOn2Surfaces` (regularity) entry after the two
  `BRep_CurveOnSurface` entries. Putting the copied entries back in the original
  order makes the copy's BinTools bytes IDENTICAL to the source's, yet the vertex-1
  move still gives 6753.790172680955. So the difference lies in in-memory state that
  BinTools does not record (not yet identified; allocation/pointer-ordered iteration
  inside the patched kernel is a candidate, not verified).
- Decoding the session's input bytes for every commit move instead of copying makes
  `geometry_core` pass on the official kernel, the 578 series and all 584 patches,
  but breaks other contracts, so it was rejected: six recipe-replay goldens
  (#1, #2, #24, #26, #27, #28, local moves) change bytes, and `spike/test_bug103_curved_move.py`
  and `spike/test_bug104_subobject_move.py` refuse moves they must perform. A BinTools
  write/read of the cached shape also passes the 1521 case but changes the cylinder
  session tests' bytes by one ulp (the read renormalizes directions).

Neither path is shown to be geometrically wrong: the stateless volume equals the
unpatched kernel's, and the session's differs by 2e-6 relative. The six patches stay out.

Root cause FOUND (MEASURED 2026-12-20, K2 step 3): it was our map orientation, not the
kernel. `TopExp::MapShapes` keys each sub-shape as first met, so the stateless source held
7 faces, 10 edges and 9 vertices of the fixture REVERSED, while the commit copy
(`BRepBuilderAPI_Copy::ModifiedShape`) held all of them FORWARD. Copy-then-prepare gave the
stateless result and prepare-then-copy the session's, with tolerances, indices and
signatures bit-identical; only the keys' orientations differed. The move code builds its
candidates from those keys. Keeping the REVERSED keys in the copy instead makes the session
refuse bug #103/#104 moves and changes goldens #1/#2/#24/#26, so the validated form is
FORWARD. `prepare_move_source` now keys every sub-shape FORWARD (`map_forward_shapes`), and
`isolated_move_source` keeps each key's orientation (defensive: with FORWARD keys the copy
already matches). `move_sources_key_sub_shapes_forward_in_every_path` goes RED on the
official kernel without the FORWARD keying, and `edit_session_matches_stateless` goes RED
on the 584 kernel without it.

With the fix: `geometry_core` passes on the official kernel (217 + 2 ignored), on the 578
series and on all 584 patches (218 + 2 ignored each). `test_native_recipe_replay` (all
goldens, official ones unchanged; #79/#89 patched re-freeze) and bug103/104 pass on all
three. On the official kernel no output changed: the session already used FORWARD keys.
Open: on the 584 kernel the fixture's vertex-1 move gives 6753.790172680955 mm³ where the
official kernel gives 6753.775440135632 (2.2e-6 relative). Both paths now agree on each
kernel, but this fillet-blend fixture has no closed-form volume, so which kernel is closer is
not proven. Adopting the six patches is a separate decision; the series is unchanged.

### Observer suites and narwhal_host on the 578 series (2026-12-20)

MEASURED with the official and the patched geometry core (same application, pure, UI
and document cores; observer pair qualified with `observer-gate --stage-dev`):
`test_join_surface_command`, `test_bug105`, `test_native_geometry`,
`test_native_recipe_replay` (with the re-frozen #79/#89), local-move scale, bug103/104/
106/108/109, movability catalogs: pass on both. `test_bug110` failed 1-4 of 400 moves on
its per-move time limit on BOTH kernels (machine load average about 7; rerun alone on
the patched kernel: 1 of 400), so not attributed to the patches. `test_boolean_multiple` is Blender-hosted
(needs `bpy`) and was not run. `narwhal_host --features exact` (host_scene built against
the patched headers and libraries): all test binaries pass, 417 + 1 ignored in the
library, identical counts to the official kernel.

### All 584 patches (2026-12-20, K2 step 4)

Owner decision: keep every recommended patch, including the six above, now that the
move-source orientation bug is fixed. The series was regenerated from MitCad commit
`946268f5` in portfile order, skipping only 0001-0005; the same generator with the six
skipped reproduces the previous 578-patch file byte for byte. Applied to V8_0_1, the
584-patch tree equals the `v584` variant tree tested above. `source_tools occt-patches
check`: 584 patches apply in order; its pin test now requires exactly 584 including the
six (RED with the 578 file and its pin). The `patched-occt` feature stays OFF by default;
the official kernel and its goldens are unchanged.

MEASURED on the 584 kernel (Release, same toolkits):

| suite | result |
|---|---|
| `geometry_core` (`--features patched-occt`) | 218 passed, 2 ignored |
| `test_native_recipe_replay` (all goldens) | pass; no golden bytes differ from the 578 set, so nothing re-frozen |
| bug103, bug104, bug105, bug106, bug108, bug109 | pass |
| `test_movability_catalog`, `test_surface_movability` | pass |
| `test_join_surface_command`, `test_native_geometry`, `test_local_move_scale` | pass |
| `narwhal_host --features exact` | all binaries pass; library 417 + 1 ignored |
| `test_bug110` (low load) | pass, 400 of 400 moves (slowest 3.88 s, load average about 4-5) |

The vertex-1 volume difference from the official kernel (6753.790172680955 vs
6753.775440135632, 2.2e-6 relative) remains, with no closed form to decide it.
