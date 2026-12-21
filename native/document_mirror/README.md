# Native document mirror (stage 1 + stage 3 parity) — Linux development only, OFF by default

A private `ONX_Model`, owned by this extension's own hidden PIC openNURBS 8.35 copy, mirrors
the live rhino3dm `File3dm`. **rhino3dm stays the authority.** A mismatch is never repaired in
place: the mirror is dropped and rebuilt, and a rebuild that does not converge leaves no
mirror. Geometry crosses only as exact openNURBS archives; nothing is tessellated.

`mirror.cpp` is the openNURBS glue; `src/lib.rs` (Rust) owns record parsing, SHA-256 digests,
compares, the publication plan, the per-id digest cache, the uncarried-table policy, base64
and admission of the host's document snapshot (`src/snapshot.rs`).

**Host requirement:** the mirror runs only on the Narwhal-patched rhino3dm 8.35.0
(`rhino3dm_patches/`: one added translation unit exporting a read-only snapshot entry point;
otherwise the upstream source is unchanged; the built module is separately hash-pinned). A stock rhino3dm is refused
by name.

## Host-runtime snapshot — no live side effect

Reading document-level state (settings, properties, document strings, RDK document XML) in
place is unsafe across the two openNURBS runtimes (MEASURED: copying the other runtime's
`ON_wString` frees its empty-string sentinel — `free(): invalid size`). Asking rhino3dm for
`File3dm.Encode` is not acceptable either: that is `ONX_Model::Write`, the save path, and on
a never-saved document it MUTATES the live document (MEASURED, opennurbs_extensions.cpp:
`m_private->UpdateRDKUserData(version)` appends an RDK document user-data entry via
`GetRDKDocumentUserData`, and `const_cast<ONX_Model*>(this)->m_properties.m_RevisionHistory.NewRevision()`
stamps revision 1 and Created/LastEdited). The mirror never calls it.

Instead the HOST serializes that state with its own CONST writers through ONE supported
entry point that our rhino3dm build exports (`rhino3dm_patches/document_snapshot.patch`):

```
int narwhal_rhino3dm_document_snapshot_v1(PyObject* file3dm,
        int (*sink)(void* ctx, const unsigned char* bytes, size_t size), void* ctx);
```

| state | host writer | section |
|---|---|---|
| properties (revision history as it is) | `ON_3dmProperties::Write` | 1, exactly once |
| settings | `ON_3dmSettings::Write` | 2, exactly once |
| document strings | each `ON_UserStringList`'s `Write` | 3, 0..n in order |
| RDK document XML (sun, ground plane, safe frame, ...) | `ON_XMLNode::WriteToStream` | 4, 0..1 |

The mirror resolves the symbol in the very image that owns the live document's vtables
(`dladdr` → `dlopen(RTLD_NOLOAD)` → `dlsym`), calls it under the GIL, and copies the bytes in
the sink; the host allocates and frees its own buffer, and checks the File3dm through its own
pybind11 registry. Rust admits the framing (`src/snapshot.rs`: magic, version, `wchar_t`
width, archive version 80, canonical section order, properties and settings exactly once,
nothing unknown or trailing); our runtime then reads each section with its own `Read`. No
host memory is written by our code and no offset is pinned. A stock rhino3dm exports no such
symbol: the build is refused by name (`test_stock_host_is_refused_by_name`, which also proves
the refusal leaves the never-saved document untouched — no fallback to Encode).

MEASURED (`test_parity.py`): for saved and never-saved documents the live document is
unchanged — rhino3dm accessors, RDK data count and XML, revision and times, and
byte-for-byte `Encode` of twins (`test_only_declared_live_change`); a later rhino3dm save is
record-for-record identical with and without the mirror, byte-identical for a never-saved
document (`test_later_rhino3dm_save_is_semantically_identical`); and the snapshot carries
everything `Encode` carried — a native save of the mirror equals rhino3dm's `Encode` record
for record, RDK XML included (`test_snapshot_is_complete_against_rhino3dm_encode`).

MEASURED in the host (`spike/test_native_document_mirror_host.py`): rhino3dm's own save
(`model.save`) changes live document state — a first save stamps the revision history. The
Encode path hid that (it had already stamped the live document), so the model now publishes
a `saved` event after every save and the mirror re-reads the document as a whole; dropping
that hook turns the host test RED (`mutate_hooks.sh`, `drop-saved`).

One MEASURED difference from the former Encode path: a never-saved rhino3dm document names
no current layer; `ONX_Model::Read` makes the first visible root layer current, so the
Encode path reported that derived id. The snapshot reports the live value (none). Files
written either way read back identically.

The snapshot runs only at build/rebuild, at full checks (every 64 publications by default,
`full=True`, or `verify`), and when the cheap document fingerprint changes; incremental and
witness publications never take it.

The RDK document XML is digested (closed 2026-12-08; it was a KNOWN GAP): the document record
carries it as field `rdk_document_xml` (tag 15), the text our runtime holds after reading the
snapshot's section 4 (live side) or the mirror's copy of it. MEASURED
(`test_parity.py --case test_render_settings_reach_the_digest`): `ON_3dmSettings::Write` omits
that XML, so a render setting held only there (ground plane altitude, safe frame) reached no
record and a built mirror stayed "equal" after it changed; the test went RED on the previous
module and is GREEN now, and a full publication rebuilds and a native save carries the change.
The content sections stay in the digested text: every writer replaces them from the render
content components (`UpdateRDKUserData`), which are their own records, and both sides hold the
same snapshot text, so they cause no false mismatch. Like settings, the document record is
compared at build, at full checks and when the cheap fingerprint changes; an RDK-only change
does not move that fingerprint, so between full checks it is found at the next full check.

## Carried, refused, derived

Carried: layers, model geometry, dimension styles, plug-in user tables, settings (with the RDK
document XML and the userdata of render settings and views), properties, document strings,
unknown plug-in userdata (goo) on every goo-bearing slot (object geometry and attributes,
layers, dimension styles, annotations and their override styles, model components) and nested
in every container the SDK headers reach, and (record kind 6, exact archives with index and references preserved)
groups, materials, line patterns, text styles, hatch patterns, block definitions, images,
texture mappings, history records (unindexed), section styles, embedded files and render
content. A native write (`write`) REFUSES BY NAME, leaving no file, when the source document
holds a table the mirror does not carry; every table of today's inventory is carried, so
the refusal is held by a native fixture (`test_uncarried_write_refusal`). Table index gaps
(a deleted layer, dimension style, group, material or other indexed entry) are carried: an
openNURBS manifest keeps a deleted entry's slot, so the mirror adds and removes a placeholder
for each gap and every carried entry and reference keeps its live index
(`test_parity.py --case test_index_gaps_are_carried_exactly`,
`test_mirror.py --case test_layer_deletion_rebuilds_with_the_gap`); every record checks that
its index is the one its model's manifest holds. Render lights are carried as object rows:
ONX_Model files an `ON_Light` model-geometry component in its own RenderLight table, and every
writer emits that table from the same geometry and attributes (`test_parity.py --case
test_render_lights_are_carried_exactly`). The document observer observes a document holding
lights (geometry rows only; the light table passes through the SDK, as every table but model
geometry does), so such a document stays on the observed path.

Tables rhino3dm cannot create (it has no Add for hatch patterns, texture mappings or history
records) cross from a version-8 file our runtime writes, holding one hatch pattern used by a
hatch, an embedded image, a planar texture mapping and a history record with real antecedent and
descendant; rhino3dm reads it, and the mirror's native save equals rhino3dm's own save record for
record (`test_parity.py --case test_native_tables_are_carried_exactly`, native fixture).
MEASURED: `ON_Bitmap` is registered as `ON_VIRTUAL_OBJECT_IMPLEMENT(ON_Bitmap, ON_Object, ...)`,
so `ON_ModelComponent::Cast` refused every image and a document holding an embedded image could
not build a mirror at all; the mirror now casts images through `ON_Bitmap`. A bare `ON_Bitmap`
cannot be read back (virtual class) and an `ON_WindowsBitmap` record carries no id or path, which
`ONX_Model::Read` refuses, so the embedded bitmap is the image a file holds. Text styles and
section styles are carried too, but no writer emits either table (`ONX_Model::Write`), so no
document read from a file holds one. `mutate.sh` reverts the image cast and drops a hatch line,
the texture mapping transform and a history descendant; the build's own convergence compare
refuses each.
Userdata on embedded files and on render content or any of its
descendants (no writer persists it, MEASURED below) refuse at build by name; goo nested where
no SDK declaration reaches (below) refuses at build by the exact archive comparison.

Render content (source: `opennurbs_extensions.cpp` `PopulateRDKComponents` /
`UpdateRDKUserData`, `opennurbs_render_content.cpp`, `opennurbs_xml.cpp`): the reader creates
one `ON_RenderContent` component per material/environment/texture node of the RDK document
XML; its state is that XML node hierarchy (children are `ON_RenderContent`s built from
nested content nodes) plus the component identity. Every writer REPLACES the content sections
of the RDK document XML with the components (`CreateXMLFromRenderContent`), first copying
each content's and child's component name and id into its `instance-name`/`instance-id`
(`SetRenderContentNodeRecursive`). So the stale content sections the snapshot's RDK document
XML may hold are never written, and a render content change is not left to that XML: each content is its own record (kind, the owning runtime's `XML(true)` text, and the
identity of the content and of every child), compared at every publication. There is no
archive `Write`: the mirror builds its copy with our runtime's `SetXML` (what the reader's
`NewRenderContentFromNode` does) and restores the identity of content and children, which
may differ from the XML (MEASURED: a content rhino3dm adds holds an id and an empty name its
XML does not). MEASURED: `ReadFromStream` attaches each attribute at the FRONT of a node's
property list (`AttachProperty`) and a node copy keeps order, so one read reverses every
node's attribute order, which the written text follows; the copy is read twice, and the
record compares the text, attribute order included. Userdata on a content or on any child or
grandchild content, and a content of another kind, refuse by name. No writer persists that
userdata (every writer emits only the XML, `CreateXMLFromRenderContent` ->
`SetRenderContentNodeRecursive`, and the reader builds contents from the XML alone); MEASURED
(`nwm_test_render_content_same_runtime`): a save and read by our runtime loses it on the content
and on its child. Before 2026-12-08 only the content itself was checked, so a child's userdata
was dropped silently; `mutate.sh` drops each of the three checks.

MEASURED precision boundary: the XML holds numbers as `%.15g` text (`ConvertDoubleToString`).
A never-saved content's in-memory double (rhino3dm `SetChildSlotAmount(100/3)`: 33.333333333333336)
is carried as the text every writer persists (33.3333333333333), exactly what rhino3dm's own
save and re-read give; the RDK document XML already crosses the runtimes in the same form.
`test_parity.py --case test_render_content_transfer` (native fixture, literal names, kinds,
text, parameters and this boundary) and `test_render_content_is_carried_exactly` (native save
equals rhino3dm's save record for record, RDK document XML included) hold this; `mutate.sh`
drops the carry, the second read, the content and child identity, the child record, and the
Rust CARRIED entry.

Embedded files (source: `opennurbs_extensions.cpp` `GetEntireRDKDocument` and
`SetRDKDocumentInformation`, `opennurbs_embedded_file.cpp`): the reader creates one
`ON_EmbeddedFile` component per file held in the RDK document user data, and every writer
regenerates that user data from the components, in order, through `ON_EmbeddedFile::Write`
(original file name + uncompressed bytes). The mirror copies each file by having OUR runtime
`Read` what the source's own `Write` emits, and keeps, exactly: the name as written
(MEASURED: `Read` cleans it, `C:/a/b.bin` becomes `/a/b.bin`), the bytes, the component id,
name and index (not part of `Write`), and `CompressedLength()`. That length is not written by
anyone: `Read` records the size of the segment it consumed and loading leaves zero. MEASURED:
the same 300 bytes give 298 when read from a version-8 save (the RDK user data archive is
written with the version `Write` was given: 4-byte sizes) and 302 from a version-80 archive.
The copy is read in each archive family and kept only if it reproduces the source's value;
otherwise the build refuses by name, as it does for a file in error state (`Write` refuses
it) and for userdata on an embedded file. No writer persists that userdata: every writer
regenerates the files from `ON_EmbeddedFile::Write` (name and bytes; `SetRDKDocumentInformation`),
and MEASURED (`nwm_test_embedded_file_refusals`) a save and read by our runtime loses it, so it
could not be carried exactly; `mutate.sh` drops the refusal (`embedded-userdata-dropped`). MEASURED: every reader gives
an embedded file a fresh component id; the mirror carries the live one. A file larger than
the 16 MiB object limit refuses. `test_parity.py --case test_embedded_file_transfer` (native
fixture, literal values) and `test_embedded_files_are_carried_exactly` hold this; `mutate.sh`
drops the carry, the exact name, one archive family, the loaded length and the identity.

MEASURED on the private corpus (21 documents, names withheld; before embedded files, render
content and component goo were carried, not re-measured since): 15 build, converge and write
natively record-for-record equal to rhino3dm's own version-8 save of the same document (was
14); 2 build and refuse only RenderContent/EmbeddedFile (both carried since); 4 still refuse
at build (annotation style overrides; Brep archives that re-read differently; unknown plug-in
user data on a block definition, carried since -- synthetic proof only). A save upgrades an
older material archive in both writers alike, so the reference
is rhino3dm's save of the live document, not the original file bytes.

Annotation style overrides (synthetic fixture only; the corpus counts above predate this and
were not re-measured): an annotation with overrides crosses runtimes inside a minimal
complete private archive whose dimension style table holds its parent, because
`Internal_Write3dmDimStyleOverrides` writes overrides only when the writer manifest knows the
parent. The convergence witness writes source and transferred annotation against the SAME
source parent. MEASURED: the private archive's parent never re-reads byte-equal, since
`BeginRead3dmDimStyleTable` applies `SetUnitSystemFromContext` to every table dimstyle and a
`None` unit system becomes Millimeters; every other byte, including the whole object table,
is equal. The mirror's own parent is the separately transferred dimension style row. A missing
parent refuses by name. `mutate.sh --focused test_annotation_override_transfer` holds this
with four compiled mutants.

Unknown plug-in userdata (goo) nested in a Brep (synthetic cross-runtime fixture only; the
corpus counts above were not re-measured): `ON_UnknownUserData::Read` stamps the goo's
`m_3dm_version` with the reading archive's version, so goo first written by a version-70
file came back from our version-80 transport claiming 80. That field is provenance, not
bookkeeping: `ON_UnknownUserData::Convert` and a reader that knows the class both decode the
opaque payload with it. The mirror restores each nested item's version from its source item
(Brep 2d/3d curves and surfaces, revolution and sum surface curves, polycurve segments),
after checking class, item id and payload are equal; anything unreached still meets the exact
archive comparison and refuses. MEASURED: `IsUnknownUserData()` is a class-id pointer compare,
false on the other runtime's goo, and our writer then skips top-level goo; top-level goo on a
live object now refuses by name instead of transferring with its data missing.
`mutate.sh --focused test_unknown_userdata_provenance_transfer` holds both with four mutants.

Unknown plug-in userdata at the top level of a carried MODEL COMPONENT (the block definition
case refused at build on the private corpus) is now carried: the comparison and transport
archives hold our runtime's clone of each goo item (every field: class, item and application
ids, copy count, xform, payload, `m_3dm_version`, openNURBS version), which our writer writes
with its original class id, in the source's place in the userdata list; the copy's version
is then restored as above. MEASURED: reading an object reverses its userdata list
(`ReadObjectUserData` -> `AttachUserData` prepends) and every writer writes the list in
order, so the copy's top-level items are put back in the source's order. A synthetic
version-70 file (block definition holding a user string, then goo) read by rhino3dm proves
it (`test_parity.py --case test_idef_userdata_transfer`): identity, name, user string, order
and version 70 survive, the source is unchanged, and the mirror's native save and rhino3dm's
own save read back record for record equal with exactly one goo header recording version 70
in each file. `mutate.sh` holds this with four mutants (component goo refused in copy and in
record, order not restored, version not restored).

Unknown plug-in userdata on EVERY other goo-bearing slot is now carried the same way (2026-12-08):
top level of object geometry, object attributes, layers, dimension styles and annotations (with
or without dimension style overrides), and nested inside an annotation's override dimension
style. MEASURED before the change, one synthetic version-70 file per slot read by rhino3dm: the
first six refused by name ("unknown native userdata is not mirrored yet", already when the live
record stream was taken) and the nested override goo refused unnamed ("mirror annotation
override archive did not converge": read back stamped version 80). Now: records, build,
incremental and witness publications carry our runtime's clone with every field and in the
source's order. Annotations with overrides cross in their private archive with the clone and
the parent's goo; after the private read, provenance and order are restored on the copy
(top level and the override style) before the convergence check. The override style is
reached through the private member the annotation's writer itself writes, named by an
explicit template instantiation (no hard-coded offset), because the public accessor
`DimensionStyle(parent)` may rewrite the override and must never run on live state; the
pointee is only read. MEASURED for in-place (incremental) updates: `ON_Annotation::operator=`
copies NO userdata, so an annotation updated in place kept its OLD userdata (an edited user
string or a transformed goo xform forced a mismatch rebuild), and copy constructors re-attach
nested userdata in reverse; the update now moves the fresh copy's whole top-level list
(`MoveUserData` into an empty list keeps it as is) and restores nested order and provenance.
`test_parity.py --case test_slot_userdata_transfer` holds this for each slot alone and all
together: build and compare equal, our runtime's goo with version 70 and user-string order on
every slot, the source unchanged, the mirror's native save and rhino3dm's own save record for
record equal with one goo header per slot recording 70, and (all slots) incremental and witness
publications updating in place without a rebuild. `mutate.sh` adds twelve mutants (record,
build and witness refusing goo per slot, annotation carry, annotation/override provenance and
order, in-place userdata assignment and nested restore). Goo on embedded files and render
content still refuses by name (no writer persists it); for nested goo see below.
Not covered, MEASURED on the slot fixtures: the qualified observer's NWOBS01 witness differs
from the mirror's on every row whose geometry or attributes hold goo (the observer's writer
skips the other runtime's top-level goo), and -- pre-existing, goo or not -- on every
annotation with dimension style overrides (the mirror writes those in their private-file
form). A registry witness publication touching such a row therefore rebuilds the mirror:
detected and correct, but not incremental. The observer is outside this change.

Unknown plug-in userdata NESTED in every container openNURBS archives (2026-12-08). MEASURED by
source: every `WriteObject` outside the table writers -- an object a container's own `Write`
archives with its userdata. Read by our runtime, each such goo item claims the transport's
version 80 and each nested list is reversed; the walk (`restore_goo`/`restore_nested`) now
restores provenance and order in: Brep 2d/3d curves, surfaces and per-face render/analysis
meshes; revolution and sum surface curves; polycurve segments; curve-on-surface curves and
surface; extrusion profile and meshes cached under the SDK's named ids (render, analysis,
preview, coarse, fine); hatch loop curves; material textures; texture mapping custom
primitives; an annotation's override style. Settings archive the userdata of the render
settings and of every named and current view's viewport (`WriteObjectUserData`); the host
snapshot carries it, but our read stamped version 80 and reversed it, and the settings
assignment reversed it again (`ON_Object::CopyUserData` prepends). Both sides of the settings
record come from those copies, so a lone goo item there crossed with version 80 unseen by any
comparison (DERIVED from the code path; with two or more items the reversed order made the build
refuse, MEASURED); both copies are now restored from their source (`restore_settings`).
MEASURED before the change, one synthetic version-70 file per container read by rhino3dm: every
container refused at build ("field geometry/archive/settings differs"). Now
`test_parity.py --case test_nested_userdata_transfer` holds each container alone and all
together: build and compare equal, our runtime's goo with version 70 and the source's order,
the source unchanged, and the mirror's native save and rhino3dm's own save record for record
equal with one goo header per nested owner recording 70. NOT reachable through any declaration
the SDK headers make, so left to the exact archive comparison, which refuses at build if their
version changed: history record geometry values (`ON_GeometryValue`, defined only in
`opennurbs_object_history.cpp`; the same test holds this refusal), a linked block definition's
layer copies (`ON_ReferencedComponentSettingsImpl`, only in `opennurbs_instance.cpp`) and
extrusion meshes cached under custom ids (`ON_MeshCacheItem`, only in `opennurbs_mesh.cpp`).
`ON_V5_BrepRegionTopologyUserData` is attached only when writing version-50 archives and never
crosses. `mutate.sh` adds twelve mutants (each container, nested order, the snapshot and copy
settings restores, the view viewports).

RDK document XML attribute order (2026-12-08). MEASURED (`ReadFromStream` attaches each
attribute at the front of its node): one read by our runtime reversed every node's attributes,
and a writer (`UpdateRDKUserData`: `doc_node.String()`) emits the node's order, so a native
save of a mirror wrote the RDK document XML of a node with two or more attributes (outside the
content sections, which are regenerated from the components) reversed relative to rhino3dm's
own save, although both sides of the record agreed. The snapshot's XML is now read, written
and read again, as render content already was. `test_parity.py --case test_rdk_attribute_order`
(a three-attribute node in a file our runtime writes, read by rhino3dm) went RED on the
previous module ("snapshot cba") and is GREEN now; `mutate.sh` restores the single read
(`rdk-xml-one-read`).

OURS digest rules, each MEASURED and each guarded by a compiled mutant: the path a file was
read from is not document content; dimension styles are keyed by index (a default dimstyle's
id is generated on every read); the RDK document user-data entry is derived (every writer
regenerates it from the RDK document XML, which the snapshot carries into the mirror's render
settings, and which the document record digests as `rdk_document_xml`). MEASURED: a render setting
changed through rhino3dm after a read updates the live XML but leaves the live entry stale
until a save (`test_rdk_entry_is_derived_state`).

## Publication checks

`publish(mirror, file, changed, witness=None, full=False)`: incremental (tables and object
order in full, records of the changed ids only), witness (the registry's committed NWOBS01/NWOBS02
bytes -- a field past 16 MiB as the same SHA-256 the record carries -- prove every object without serializing), or full. Incremental alone cannot see a
missed publication of an unchanged-marked id; the witness and the periodic full check can.

## Threads and the GIL

`write`, `read` and `digests`/`records` of a mirror do their native work with the GIL
RELEASED (`without_gil`; nothing inside touches a Python object), so a background save shadow
no longer stalls the UI thread for the whole native write/read/compare. Every access to a
mirror holds its `std::shared_mutex`: `write` holds it exclusively (`ONX_Model::Write` is const
but changes the model: `UpdateRDKUserData`, `NewRevision`), as do `publish` and
`set_full_check_period`; `records`/`digests`, `verify`, `witness`, `document_xml`, `stats` and
`uncarried` share it. A caller holding the GIL waits for the lock without it (`lock_mirror`), and
a GIL-free holder releases the lock before taking the GIL back, so neither order deadlocks. The
Mirror lives as long as its capsule and every call holds a strong reference to the capsule.
`read` builds new objects only. A live File3dm's records still need the GIL (the host snapshot
calls into the host). MEASURED (`test_parity.py`): on the previous module this thread ran 0
times during a 0.37-0.41 s native write, read or digests in a worker
(`test_native_calls_release_the_gil`); now it runs throughout; two threads reading and
digesting at once give exact results, and a mutator started during a write returns only after
it (`test_concurrent_native_calls_are_exact_and_serialized`). `mutate.sh` re-takes the GIL
around the work and drops the write's lock.

## Build and test

```
rhino3dm_patches/build_rhino3dm.sh --out /var/tmp/nw-rhino3dm/patched   # the patched host
native/document_mirror/build.sh [--out DIR]                       # needs the observer's PIC openNURBS
cargo test --offline --manifest-path native/document_mirror/Cargo.toml
python3.13 -B native/document_mirror/test_mirror.py --library <.so> [--observer <observer .so>]
PYTHONPATH=<patched site> python3.13 -B native/document_mirror/test_parity.py --library <.so> --document-core <narwhal-document-core>
native/document_mirror/mutate.sh --python <py> --observer <.so> --document-core <cli> \
    --rhino3dm /var/tmp/nw-rhino3dm/patched/site                 # writes build.json
rhino3dm_patches/mutate.sh --tree-out <kept patched build> --mirror <.so> --python <py> --document-core <cli>
native/document_mirror/mutate_hooks.sh --blender <blender> --adapter <.so> --fault-adapter <.so> \
    --rhino3dm <installed snapshot prefix> --observer-dir <observer pair qualified against it>
```

`narwhal3d/native_document_mirror.py` loads the library only when `NARWHAL_DOCUMENT_MIRROR`
names it AND its sibling `build.json` qualifies it for these sources, the pinned rhino3dm host
and this Python ABI. Host proof: `spike/test_native_document_mirror_host.py` (headless).

Because only the snapshot host is admitted, `run_tests.sh` runs the host proof and the hook
mutations under it: `snapshot-package install` puts the built SDK (and its selection marker)
into a fresh prefix under the run's scratch; a disposable application copy gets an observer
pair qualified against that SDK by `observer-qualify --mutations
--stage-dev` (the checkout's stock-qualified pair is untouched); the adapter contracts,
marker-selection tests and compiled mutations are re-run under the SDK; and Blender runs with
`--python-use-system-env` and the prefix first on `PYTHONPATH`. The host test asserts that the
prefix supplied `rhino3dm` and the marker was honoured. The stock host still refuses by name.
The observer lifetime proof is not re-qualified under the snapshot SDK
(`observer-qualify-lifetime` stages stock only by default), so these runs use ordinary observer admission.


## Final snapshot SDK admission checkpoint — 2026-12-05

The Linux loader now pins final snapshot module
`6a6f8e6df1e62a1ff77275ba74b53a4113a55ed23e697404b8e1f29dbb1df98f`,
coherent with `packaging/linux-x86_64-snapshot-sdk.json`. Independent verification
found the exact patch payload over 5,918 unchanged upstream source/build files,
with 5,919 effective inputs. The final schema-2 SDK receipt is not interchangeable
with the old snapshot or stock baseline. Mirror receipt schema, source binding,
mutant requirements, explicit opt-in and rhino3dm authority remain unchanged.

MEASURED on the final SDK, in disposable prefixes only: 33 mirror component mutants
assertion-RED followed by restored controls; 13 native host and 16 native parity
checks GREEN; 125 real product host checks GREEN through unmodified observer,
registry and mirror sources. These include side-effect-free never-saved snapshots,
Undo/Redo, save/reload, exact cylinder topology, closure, canonical geometry archive,
recipe and volume. The unchanged historical compatibility suite passed 32 checks
with the mirror equal at all 26 observed publications, including fixed schema-1
bytes and real BinTools formats 1–4. Actual stock host and wrong-source receipts
were refused. These are focused development qualifications, not fullgate, release,
non-Linux, native edit-adapter or production lifetime-cleanup qualification.

**Historical private-file support is NOT solved.** Seven private reference `.3dm`
files (identities kept private; measured only on disposable local copies) were tried.
Zero qualify for native writing. In the earliest focused run all seven refused live
mirror build before any native output was written (first refused field: layer archive
in three, Brep attributes in two, Text geometry in two); after exact layer/attribute
reference copying, three converge and four still refuse Text or opaque Brep geometry
divergence.

All seven contain materials; four contain groups; two contain Text annotations.
No table or annotation was dropped or approximated to make them pass. Group,
RenderMaterial and other uncarried-table writer refusals remain in force, separately
from these build-convergence refusals. The RDK XML digest gap documented above also
remained at this checkpoint (closed 2026-12-08). The mirror must stay opt-in and discardable; do not infer historical-file
coverage or authority transfer from synthetic positives.

## Python-free native reader ABI v1 (opt-in)

Feature `native-reader` adds `nwm_reader_abi_version` and `nwm_read_v1` to the
Rust library. `mirror_abi.h` defines the versioned input and owned output. Input
is complete `.3dm` bytes, not a rhino3dm object or a precomputed record stream.
The native openNURBS reader owns its model entirely within one synchronous call;
the existing exact `records` producer returns the **transported** NWMRC01 bytes,
including signed zeros. No save, display mesh, recipe or Undo action is involved.
Successful buffers use the existing `nwm_free` allocator contract. On any error
the output is empty; no Python fallback is attempted.

Rust validates the request prefix/version, nonnull bounded data and file signature,
contains unwinds and admits the final record framing. The SDK glue contains all
native exceptions, requires the file's declared end length to match the buffer
and refuses archive CRC errors. This strict new buffer API does not change the
historical application's file-reader/recovery behavior. Fuzz tests are bounded
qualification evidence, not a proof that upstream openNURBS safely parses every
hostile archive; production untrusted decoding still belongs in its existing
bounded supervisor.

`mirror.cpp` retains the existing SDK record/copy code in place, compiled in
Python-free mode for the native entry and normal mode for the old CPython module. C++ is unavoidable for the SDK's model and
virtual archive methods; no replacement geometry or archive engine is introduced.
The CPython module retains its current live-host/snapshot orchestration. Existing
policy-only builds still work without the new feature or SDK build inputs.

Native clients admit `narwhal_startup::admission::DOCUMENT_MIRROR` before loading
the reader, using `NARWHAL_DOCUMENT_MIRROR_CORE` or its packaged/development slot.
Missing exports and wrong ABI versions are named refusals. This new opt-in
contract is not added to the three existing required startup cores.

Build the feature with explicit `NARWHAL_MIRROR_SDK` (the pinned rhino3dm source
tree) and `NARWHAL_MIRROR_PIC` (its previously qualified PIC archives). Nothing
is downloaded or rebuilt. Source/archive provenance remains packaging's
responsibility; supplying paths alone does not qualify them. `cargo run` with
`--features native-reader --bin mirror-shim -- OUTPUT` and matching
`NARWHAL_PYTHON_INCLUDE` builds the compatibility module plus an origin-relative
ABI dependency for actual parity tests. All outputs are local qualification
artifacts, not staged release replacements.

Qualification uses Rust tests:

* `--features native-reader --lib`: existing policy tests plus actual native
  document records, signed-zero geometry sensitivity, a test executable with no
  Python runtime symbols, wrong-ABI admission, 100,000 malformed buffers and
  every truncation of a real SDK-written fixture;
* `--features python-parity --lib`: the existing CPython mirror's actual native
  `read`/`records` calls must be byte-equal to the new buffer entry for the same
  signed-zero fixture. The test embeds CPython through its C API, not new Python
  test code. Set matching `NARWHAL_MIRROR_PYTHON_LIB`, `PYTHONHOME` and
  `NWM_SHIM_DIR` for the compiled module.

Actual production mutations normalizing negative zero, disabling the native
reader, bypassing ABI admission, and falsely accepting an invalid signature each
made the corresponding acceptance witness RED; sources were then restored.
The initial repeatability test mistakenly regenerated a fixture with a fresh
random default-layer UUID; it now repeats observation of the same input bytes,
while retaining the independent positive/negative-zero geometry assertion.

Strict Clippy at the exact unchanged base already reports eight warnings in
`src/lib.rs`, `src/snapshot.rs` and `src/tests.rs`: three
`manual_is_multiple_of`, four `type_complexity`, one `single_element_loop`.
Scoped Clippy keeps `-D warnings` with only those three baseline lint categories
allowed on the command line. No source lint suppressions or test weakening.
Formatting is scoped to the new Rust reader/build/tool files, rather than
reformatting unrelated legacy modules.

Final focused qualification: native-reader and CPython-parity library runs each
pass 30 tests with the same pre-existing packaging-pin test ignored; policy-only
passes 26 with that one ignored, and startup passes all 26. Strict all-target
Clippy diagnostics were compared against a freshly extracted `ef3f3716` base:
the eight diagnostic messages and source locations match exactly. With only
the three baseline categories above allowed, policy-only, native-reader and
CPython-parity all-target Clippy pass; startup passes without allowances. New
Rust files pass rustfmt, the compatibility build script passes shell syntax,
and the patch passes whitespace checks. No tracked Python bytes are added or
removed. These focused checks do not replace the full application gate.

Serializer anchors remain in `mirror.cpp` for existing mutation tools. Old
source/binary receipts cannot qualify the new artifacts. No corpus-wide,
actual-host save/Undo, Windows or complete release qualification is claimed.
