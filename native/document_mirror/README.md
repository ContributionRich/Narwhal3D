# Native document mirror (stage 1 + stage 3 parity) — Linux development only, OFF by default

A private `ONX_Model`, owned by this extension's own hidden PIC openNURBS 8.35 copy, mirrors
the live rhino3dm `File3dm`. **rhino3dm stays the authority.** A mismatch is never repaired in
place: the mirror is dropped and rebuilt, and a rebuild that does not converge leaves no
mirror. Geometry crosses only as exact openNURBS archives; nothing is tessellated.

`mirror.cpp` is the openNURBS glue; `src/lib.rs` (Rust) owns record parsing, SHA-256 digests,
compares, the publication plan, the per-id digest cache, the uncarried-table policy and base64.

## DECLARED LIVE SIDE EFFECT — provisional, blocks default-on and stage 4

Reading document-level state (settings, properties, document strings) in place is unsafe
across the two openNURBS runtimes (MEASURED: copying the other runtime's `ON_wString` frees
its empty-string sentinel — `free(): invalid size`). The mirror therefore asks rhino3dm to
serialize the document in ITS runtime (`File3dm.Encode`) and reads those bytes back. That is
rhino3dm's own save path (`ONX_Model::Write`), and it has these MEASURED effects on the live
document, and no others (`test_parity.py::test_only_declared_live_change`):

| live document | effect of the mirror |
|---|---|
| saved/loaded (revision ≥ 1) | none observable (objects, tables, settings, document strings, RDK XML, revision, times identical) |
| never saved (revision 0) | +1 RDK document user-data entry, and the revision history initialized (`NewRevision`: revision 1, Created/LastEdited stamped) — exactly what its first rhino3dm save would do |

`Encode` runs only at build/rebuild, at full checks (every 64 publications by default,
`full=True`, or `verify`), and when the cheap document fingerprint changes; incremental and
witness publications never call it. rhino3dm exposes no modified/dirty state on `File3dm`.
A later rhino3dm save is record-for-record identical with and without the mirror, except, for
a never-saved document, the revision CREATION time (stamped by the mirror's first `Encode`
instead of by that save) — `test_later_rhino3dm_save_is_semantically_identical`.

Non-mutating routes examined (none adopted): `File3dm.Settings` is not assignable, so a
temporary settings-only `File3dm` cannot be made; rhino3dm's Python settings accessors cover
a subset only; count-and-remove of the RDK entry plus restoring the revision history would
mean our runtime WRITING the other runtime's memory (and `UpdateRDKUserData` also rewrites
render-settings XML), so it was not attempted.

## Carried, refused, derived

Carried: layers, model geometry, dimension styles, plug-in user tables, settings, properties,
document strings. A native write (`write`) REFUSES BY NAME, leaving no file, when the source
document holds anything else: Group, RenderMaterial, LinePattern, TextStyle, HatchPattern,
InstanceDefinition, Image, TextureMapping, HistoryRecord, RenderContent, EmbeddedFile,
SectionStyle. Render lights and layer/dimstyle index gaps refuse at build.

OURS digest rules, each MEASURED and each guarded by a compiled mutant: the path a file was
read from is not document content; dimension styles are keyed by index (a default dimstyle's
id is generated on every read); the RDK document entry is derived (every writer regenerates
it from the render settings, which the settings record covers).

## Publication checks

`publish(mirror, file, changed, witness=None, full=False)`: incremental (tables and object
order in full, records of the changed ids only), witness (the registry's committed NWOBS01
bytes prove every object without serializing), or full. Incremental alone cannot see a
missed publication of an unchanged-marked id; the witness and the periodic full check can.

## Build and test

```
native/document_mirror/build.sh [--out DIR]                       # needs the observer's PIC openNURBS
cargo test --offline --manifest-path native/document_mirror/Cargo.toml
python3.13 -B native/document_mirror/test_mirror.py --library <.so> [--observer <observer .so>]
python3.13 -B native/document_mirror/test_parity.py --library <.so> --document-core <narwhal-document-core>
native/document_mirror/mutate.sh --python <py> --observer <.so> --document-core <cli>   # writes build.json
native/document_mirror/mutate_hooks.sh --blender <blender> --adapter <.so> --fault-adapter <.so>
```

`narwhal3d/native_document_mirror.py` loads the library only when `NARWHAL_DOCUMENT_MIRROR`
names it AND its sibling `build.json` qualifies it for these sources, the pinned rhino3dm host
and this Python ABI. Host proof: `spike/test_native_document_mirror_host.py` (headless).
