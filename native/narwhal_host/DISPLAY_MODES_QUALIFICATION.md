# Display modes — focused native qualification (#1251)

The renderer already used analytic OCCT edges/isocurves, per-pane modes, title-menu
and SetDisplayMode routing. This change connects the live viewport table to the
openNURBS writer/reader, using the pinned `ON_StandardDisplayModeId` UUIDs. The
private layout JSON remains compatible. Files without that JSON recover their
pane modes from the standard table. Named views remain a separate table.

The C++ change is only unavoidable ONX_Model table marshalling and camera-frame
validation; mode policy, camera export, routing and tests are Rust. Manufacturing
geometry is unchanged. Ghosted uses the through-lines pipeline for hidden edges.
View changes do not create a second document Undo history.

## Executed evidence

- `tests/display_modes.rs`: 3 passing actual-host integration tests: cylinder
  (3 faces, 3 unique edges), exact wire polyline/segment equality including isos;
  independent pane commands and actual SaveAs/reopen; standard-table-only reopen;
  fixed box/sphere offscreen pixels in Wireframe/Shaded/Ghosted.
- Three new fixed-scene PNG baselines were captured from this native implementation,
  **not** from another application. Per-channel tolerance is 6 (the existing
  renderer's rounding allowance). They are regression witnesses, not independent
  evidence of another renderer's appearance. Repeated frames must also be identical.
- Existing Ghosted/Rendered appearance/depth test: 1 passed. Existing title-menu
  tests: 2 passed (actual title activation/menu choice).
- Document library/settings/roundtrip/preserve: 19 passed in the invoked suites.
  Optional external-corpus paths remain subject to their existing admission rules;
  this is not a claim that an external corpus or full application gate ran.
- Host library + new test strict Clippy; document all-target strict Clippy;
  both crates' fmt checks and diff whitespace check passed.

Temporary production mutations, each observed assertion RED then restored:

| Acceptance | Break | Failing witness |
|---|---|---|
| Exact wires | Replace isos by a second copy of edges | cylinder wire count/set |
| Translucency | Ghosted alpha = 1 | existing Ghosted pixel/blend assertions |
| Pane isolation | set_mode writes every pane | per-pane command test |
| Persistence | save an empty live view table | actual reopened .3dm table count |
| Mode pixels | capture always draws Shaded | Wireframe PNG maximum error 210 |

No mutations remain. A no-op mutation attempt was rejected as surviving, not
counted as RED. Qualification used windowless Vulkan on the local GPU, native
openNURBS and a privately built base-revision geometry_core against cached native
OCCT. No cross-GPU/platform/full-desktop qualification is claimed. Every Cargo
invocation used nw-cap.slice, nice 19, four jobs, debug=0, incremental=0 and the
shared build lock. No Python, GUI, Blender, remote server, publication or release
build was used.
