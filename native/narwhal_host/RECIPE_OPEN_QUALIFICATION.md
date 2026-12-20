# Recipe rebuild on Open — scoped qualification (#1138)

Base: `d3e2badddf34a6e7c362b2755f44489e831783c9`.

The implementation already exists: `Authority::open_reported` invokes
`Document::restore_masters` after openNURBS reads a `.3dm`, before building its
host display. Successful replay registers an OCCT-measured exact master without
an edit transaction. `.narwhal` carries master bytes. This checkpoint adds Rust
acceptance coverage, not a second replay engine or changed production policy.

## Actual archive witnesses

The five `app::exchange::recipe_open_*` tests invoke the native App command path
and real openNURBS/OCCT, with no Python or Blender process:

- Drilled box: nested DIFFERENCE tree, translated cutter spanning both ends;
  **7 faces `{PLANE:6, CYLINDER:1}`**, airtight, volume `480 - 6*pi`.
- All-edge radius-one fillet of a 10×8×6 box: **26 faces
  `{PLANE:6, CYLINDER:12, SPHERE:8}`**, airtight, volume `400 + 58*pi/3`.
  Both closed-form volume assertions use absolute tolerance `1e-8`.
- For each shape, actual SaveAs/Open of both `.3dm` and `.narwhal` preserves UUID,
  attributes, complete recipe tree, on-disk geometry archive, master bytes and
  SHA-256 digest. The raw `.3dm` reader has no master before host Open: this tests
  rebuilding, not accidental reuse of an in-memory master. Attribute storage
  provenance (`base`, Archive vs Source) is normalized for pre-save comparison;
  actual attribute values are compared, not only names.
- Open is clean with zero Undo/Redo records. One subsequent Line is one record;
  Undo retains only the original exact solid/master and cannot undo Open; Redo
  restores the line through the existing history.
- Missing and invalid recipes retain the archived geometry/attributes, register
  no master and report the affected object name **on the refusal line**. Matching
  a name elsewhere in the transcript is deliberately insufficient.
- An unresolved `native_master_ref` is named at the restoration boundary, never
  sent to generic replay, and leaves object/history unchanged. The writer refuses
  to create a new `.3dm` with that unresolved reference and creates no output.
  Thus this case is NOT claimed as an on-disk unresolved-reference Open fixture.
- The existing native historical fixture survives actual Open/SaveAs/Open with
  object UUIDs and geometry archives unchanged, including its tagged legacy
  objects and named missing-master reports. This is not an external historical
  corpus qualification. The separate optional corpus gate remains unchanged.

The existing `open_3dm_replays_recipes_into_masters` witness remains intact,
including STEP cylindrical/spherical entities and explicit STL/OBJ exports.
Display tessellation is not document geometry or an exact-master fallback.

## Deliberate production faults

Each temporary fault below produced an assertion RED (exit 101), was restored,
and its focused tests rerun GREEN. No mutation remains in committed production.

| Production fault | Independent assertion that fails |
|---|---|
| Disable Open recipe replay | Missing restored master, for both shapes |
| Replay plain box instead of stored tree | Wrong analytic face map, for both shapes |
| Remove object name from load refusal | Missing/invalid recipe refusal line lacks name |
| Replace measured loaded volume with zero | Loaded volume differs from exact source |
| Remove unresolved-reference reason | Named diagnostic lacks specific missing reference |
| Edit object name in `open_reported` | Historical loaded object differs from archive |
| Replace restored master digest with zeros | Master identity mismatch |
| Mark restoration modified | Open is no longer clean |
| Make document Undo a no-op | Line remains after Undo |
| Return a box master for an invalid recipe | Invalid recipe wrongly gains an exact master |

An initial refusal-name mutation exposed an overly broad transcript assertion;
that assertion now checks only the refusal line, and the mutation was rerun RED.
An initial no-change replacement created no Undo record (correct existing no-op
behavior); it is not counted as a failing mutation. The dirty-load fault above
is the qualified load-state mutation.

## Commands and results

With the pinned native openNURBS SDK and OCCT inputs, an own-built geometry_core
library, converter supervisor and exact host worker:

- `cargo test --locked --manifest-path native/narwhal_host/Cargo.toml --features exact`:
  **394 library passed, 1 existing ignored; 17 integration passed**.
- `cargo test --locked --manifest-path native/host_document/Cargo.toml`:
  **126 passed**, including doctests; optional external corpus still requires its
  existing environment admission and is not claimed newly exercised.
- Final focused `recipe_open` run: **5 passed**.
- Host formatting check, document strict all-target Clippy and `git diff --check`:
  GREEN.
- Host strict all-target Clippy reproduces four unchanged base diagnostics:
  `curve_cmds.rs:399` redundant_closure, `:693` unnecessary_map_or, and
  `ui.rs:1428–1429` doc_lazy_continuation. A fresh run with the exact base `app.rs`
  reproduced them in this clone. Scoped all-target Clippy passes with `-D warnings`
  and only those three baseline lint categories allowed on the command line.
  No source suppression or unrelated correction was added.

All build/test/fmt/Clippy invocations were bounded, serialized by the shared build
lock, inside `nw-cap.slice`, nice 19, jobs 4, dev/test debug 0, incremental 0.
No new kernel/platform certification is implied by using pinned existing OCCT/SDK
inputs. No visible GUI, full desktop gate, Blender build, cross-platform test,
release qualification or comprehensive legacy-file compatibility is claimed.
`run_tests.sh` was not run because it includes prohibited GUI work.
