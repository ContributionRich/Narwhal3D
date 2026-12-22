# Reference images, object clipboard and capture (#1137)

## Scope and demonstrated correction

Audited the existing Picture, document archive, clipboard and offscreen capture
implementation at `d3e2badddf34a6e7c362b2755f44489e831783c9`; no parallel
implementation was added. A new actual App test failed on that implementation:
a copied Picture pasted its exact planar surface but displayed no image.
`Transaction::insert_file` discarded the foreign material reference and did not
transfer its embedded image.

Insert (including the existing clipboard caller) now imports embedded Picture
materials and assets inside its existing transaction. Materials receive fresh IDs;
conflicting image/material names receive free names, equal image bytes may reuse
an embedded name, and existing destination assets are never overwritten. Multiple
objects sharing a source material share its imported material. Other material and
linetype fallback rules are unchanged. No geometry, recipe, archive schema or
second history implementation was introduced.

## Actual headless acceptance

- `app::picture::tests::ctrl_v_pictures_the_clipboard_image`: existing Clipboard
  trait image API and Ctrl+V routing, exact aspect/placement and RGBA; both `.3dm`
  and `.narwhal` retain UUID, corners, dimensions, image bytes; Picture object
  copy/paste between Apps and one Undo/Redo retain the image.
- `app::picture::tests::a_picture_shows_its_image_survives_save_and_is_captured`:
  source PNG deleted before reopening; placement/scale and RGBA survive both
  formats; Hide/save/reopen retains the asset but hides the picture, Show restores
  it. Actual `ViewCaptureToFile` service writes a 317x193 PNG. All channels match
  a separately rendered `render_readback` frame within 1, with independent
  red/blue interior pixel assertions. This reference is the same native renderer,
  not an independent application's golden or cross-GPU parity claim.
- Existing master-only clipboard witness remains intact. Added
  `exact_recipes_and_faces_travel_and_reopen`: recipe-backed cylinder copies
  between actual Apps with byte-identical BinTools master and recipe; independent
  OCCT extraction yields exactly two planar faces and one cylindrical face;
  both formats reopen with the recipe and three analytic faces, no demotion.
- `host_document/tests/picture.rs`: conflicting `ref.png` and Picture material
  names retain both images, imported material IDs are distinct even for a payload
  from the same document, both archive formats retain the assets, and one
  Undo/Redo or transaction cancellation restores objects/materials/embedded bytes.
  Existing exact placement/archive witness is retained.

## Production mutations

Each deliberate production fault caused an assertion failure (exit 101), followed
by restored GREEN, without changing expected values or weakening a test:

1. Disable the embedded-image/material import: pasted Picture missing.
2. Treat occupied image names as reusable regardless of bytes: destination image
   collision assertion fails.
3. Reuse the source material UUID: same-document identity assertion fails.
4. Remove the copied recipe: recipe assertion fails.
5. Offset a decoded picture corner: exact placement assertion fails.
6. Fill capture RGBA with zero: full-frame reference pixel assertion fails.
7. Omit embedded-file serialization: reopened Picture missing.

The unmodified-base image-loss assertion also failed before the production fix.
All mutations were restored; no compiler error or setup error counted as RED.

## Validation and limits

Using a privately built exact core, native host worker and converter supervisor:

- Full exact native host: **390 library tests passed, 1 existing ignored;
  17 integration tests passed**. Binary/doc targets contain zero tests.
- Full host_document: **127 passed**, including three doctests.
- Both crates' format checks and diff checks passed.
- Strict host all-target Clippy reports four exact-base diagnostics in untouched
  `curve_cmds.rs:399/693` and `ui.rs:1428/1429`. Strict document Clippy reports two
  exact-base `type_complexity` diagnostics in `history.rs:82` and `lib.rs:1876`.
  All messages and locations were reproduced with all four changed Rust files
  restored temporarily to the exact base. Final scoped all-target Clippy passes
  with only those baseline categories allowed on the command line, `-D warnings`
  otherwise. No source suppression or unrelated lint fix was added.

Every build/test/format/Clippy run used the shared build lock, capped slice,
nice 19, four Cargo jobs, debug info disabled and incremental compilation disabled.
The SDK/kernel inputs were read-only; no new kernel build qualification is claimed.
No Python source was changed (whole-repository tracked Python delta zero).

Tests exercise real App/document/OCCT/openNURBS/offscreen GPU APIs, with injected
Clipboard trait providers. **No desktop clipboard ownership, external-application
interchange, platform image formats, or winit/OS delivery was exercised.** The
existing arboard adapter and its in-process fallback are unchanged; their errors
must not be inferred away from these results. No OS window/display server was
created. No desktop, Windows, cross-GPU, release or complete application gate qualification is claimed.

## Capture at a typed size (acceptance item 3)

`ViewCaptureToFile <path>.png [Width=<pixels>] [Height=<pixels>]` renders the active
view at the typed size (`Scene::capture_sized`); it never resamples the viewport's frame.
One option alone keeps the viewport's aspect; neither keeps the viewport's size, as
before. OURS: the frame shows what the viewport would show at that size, so the field of
view spans the larger side; a frame narrower than the viewport can therefore show less
at its sides. Lines keep their pixel width at every size.

- `app::picture::tests::a_capture_has_the_typed_size_and_exact_framing`: five sizes, wide,
  tall and the viewport's own. The expected pixel rectangle of a quad is worked out by hand
  from the 50 mm lens and 36 mm sensor, not read from the renderer. Every pixel more than
  2 pixels from the rectangle's edges must be inside or outside it as expected. Parallel
  (Top) view in Shaded mode only.
- `a_capture_refuses_what_it_cannot_do`: bad sizes, sizes over the GPU's side limit or
  over 7680 x 4320 pixels in all, unknown options, and the reference command's other
  options are refused by name and write no file.
- `a_capture_line_splits_into_path_and_options`: paths with spaces, `=` and quotes.

A failed GPU allocation is reported instead of ending the app, but no test provokes one.
Clipboard capture, other file formats, scale, units, resolution (DPI), aspect lock,
grid and axes switches and transparent background are not implemented.
