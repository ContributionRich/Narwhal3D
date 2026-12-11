# Native document runtime: staged, reversible plan

The live document is a rhino3dm `File3dm` today. This plan moves document writing, and later
document ownership, to a native openNURBS model (`native/document_mirror`) in stages. Every
stage is opt-in first, switched on by evidence (never by date), and has a one-setting revert
that leaves rhino3dm writing the file with no data loss.

## Invariants every stage keeps

1. Exact geometry: masters and recipes never become meshes.
2. Historical saves open unchanged. A native save is record-for-record equal to rhino3dm's
   own save of the same document before native writing can become the default.
3. Stable ids: object, layer, group and material UUIDs and indices survive Undo and save.
4. One Undo history (application core); a save never touches it.
5. A native fault (crash, hang, refusal) never costs the user a save or the app.

## Stages

| stage | what | state |
|---|---|---|
| S1 | mirror carries every table of the document | published |
| S2 | every save is also written natively and compared (the *save shadow*) | **on by default**, out of process |
| S3 | exact masters in a native store keyed by object | published |
| S4 | the native writer writes the saved document | implemented, **off** (`document_writer = rhino3dm`) |
| S5 | the native model becomes the live document | later: needs native coverage and Windows qualification |

## S2: the save shadow (on by default)

"On by default" means in the interactive application only: the GUI runtime process that the
native startup entry launched and whose startup hook marked it (`NARWHAL3D_NATIVE_STARTUP`
equal to `1:<its own pid>`, plus `NARWHAL3D_STARTUP_PROTOCOL=1`). Tests, probes, headless
runs and subprocesses default it off so their saves never reach the ledger;
`NARWHAL_DOCUMENT_SHADOW=1` or `=0` still overrides either default.

After every save the app copies the file it just wrote and queues it; nothing else happens
in the app process. A separate process (`narwhal3d/mirror_job.py`, run through the bounded
converter supervisor: 120 s, 4 GiB, its own process group, lowered priority) reads the copy,
builds the native model, writes it natively, reads both files natively and compares their
canonical record streams. The Rust record diff (`narwhal-document-core shadow-diff`) names
every differing record by table, id and field.

* The app never loads the native writer: the job runs under the snapshot rhino3dm the
  mirror is qualified against, while the app keeps its own rhino3dm.
* A crash, hang or invalid report is an outcome (`failed`, `timed_out`) in the ledger; the
  save has already finished and is never touched. A newer save replaces one still waiting
  (`superseded`). Proven by fault injection in `spike/test_native_document_mirror_shadow.py`
  (SIGSEGV inside the job, a hang stopped at its limit while the save returned in
  milliseconds) and by the mutants in `native/document_mirror/mutate_shadow.sh`.
* Results stay on the computer: `<data dir>/mirror-shadow/ledger.tsv` (one line per save:
  time, outcome, stage, whether it came from the application window, library digest,
  record counts, seconds, reason) and one JSON diagnostic per mismatch (table, record id,
  field names, digests). No names, user text, paths or geometry are recorded.
  `<data dir>` is `$NARWHAL3D_DATA_DIR`, else `~/.local/share/narwhal3d`.
* The first save of a session from the application window says, as a save note, that the
  check is on, where its results are and how to turn it off.

Settings (preferences file, `~/.config/narwhal3d/preferences.json` on Linux):

| key | default | meaning |
|---|---|---|
| `document_save_shadow` | `true` | run the save shadow |
| `document_writer` | `"rhino3dm"` | `"native"` makes the native writer write the saved document (S4) |

The environment overrides both: `NARWHAL_DOCUMENT_SHADOW=0|1`, `NARWHAL_DOCUMENT_WRITER`.

The job needs a qualified mirror library and the snapshot rhino3dm it was qualified
against: `$NARWHAL_DOCUMENT_MIRROR` and `$NARWHAL_DOCUMENT_MIRROR_SDK`, else
`artifacts/document-mirror/linux-x86_64/_narwhal_document_mirror.so` (with its `build.json`
receipt) and `artifacts/document-mirror/linux-x86_64/sdk/`. Without them each session
records one `unavailable` line and the app saves exactly as before. The mirror is Linux
x86_64 only.

## S4: the native writer (implemented, off)

With `document_writer = native`, the background half of a `.narwhal` save runs the same job
on the staged `document.3dm` (rhino3dm's write, preview included) and then:

1. the native and rhino3dm record streams must be equal (else `mismatch`);
2. rhino3dm reads the native file back and must see exactly what it saw in its own save
   (else `refused`, stage `verify`);
3. the app re-hashes the native file it copies and must get the hash the job verified
   (else `refused`, stage `handover`);

and only then does the native file replace the staged document, before the exact-master
validation and the atomic container pack. Staging, crash recovery and Undo are unchanged.
Any other outcome, including a record type the mirror does not carry (refused by name at
`build`), a crash or a timeout, is a save note in the command history ("the native document
writer refused this save (...); it was written by rhino3dm") and a ledger line: that save is
rhino3dm's, never silently. Interchange `.3dm` exports stay rhino3dm-written and shadowed.

Revert: set `document_writer` back to `"rhino3dm"` (or `NARWHAL_DOCUMENT_WRITER=rhino3dm`).

## S4 flip criteria (exact)

`document_writer` may default to `native` only when ALL of these hold:

1. **Ledger evidence**, evaluated by `narwhal-document-core shadow-evaluate <data dir>/mirror-shadow`
   over the saves made from the application window with the mirror library of the newest
   such save (evidence restarts whenever that library changes; headless and test saves never
   count; `superseded` and `unavailable` saves are neither evidence nor failures):
   * at least **50** compared saves,
   * on at least **7** distinct days,
   * **0** mismatches,
   * **0** refusals,
   * **0** failed or timed-out jobs,
   * every job finished, the slowest within **60 s**.
2. **Corpus**: every private corpus document writes natively record-for-record equal to
   rhino3dm's save (S1 exit, 21/21), re-measured with that same mirror library.
3. **Gate**: a full `./run_tests.sh` is green with that library, including the shadow and
   native-writer suite and all of its mutants RED.
4. **Owner checkpoint**: the owner approves the default after reading the evaluation.

The evaluation prints one `[MET]`/`[NOT MET]` line per ledger criterion and exits 0 only
when all are met (3 otherwise):

```bash
narwhal-document-core shadow-summary  ~/.local/share/narwhal3d/mirror-shadow   # what happened
narwhal-document-core shadow-evaluate ~/.local/share/narwhal3d/mirror-shadow   # S4 criteria
```

(`narwhal-document-core` is `runtime/linux-x86_64/bin/narwhal-document-core` in a staged
runtime, or `native/document_core/target/release/narwhal-document-core` in a checkout.)

## S3: exact masters owned by application_core history (A1 design)

**Where masters live.** `native/application_core/src/master_store.rs` owns every exact
master: per key (`m-<uuid>`) the OCCT BinTools bytes, their SHA256 (verified on read), the
wrapper type and the recipe tree. Python holds only handles and a decoded-shape cache.

**Identity and versioning.** A master handle is `(key, generation)`. Keys are immutable;
a changed object (Move, Rotate, edit) always gets a NEW key, never a rewritten entry. A
document object (16-byte UUID) is bound to the handle its geometry names, in the same store.

**Undo/Redo.** Each Undo record payload owns an O(1) copy-on-write capture of the
entries and bindings, taken by the native history itself when the payload is registered
(`take_masters`, see `native/application_core/HISTORY.md`); no host ever holds a capture
handle. A pre-command baseline that becomes a record's `before` only after the command
ran (a failed publication keeping an external edit) carries its command's rollback scope
(`NarwhalModel.baseline`), and the history adopts a copy of that scope's capture: the
baseline's state, never the state at record time. Rust releases the capture when the
payload retires (drop, garbage, close). A restore takes the target payload's capture and
reinstates the exact entries and bindings, so Undo/Redo never depends on the Python cache
or on the live entry still existing. A snapshot no history registered has no master route
and its restore is refused by name (`masters_not_history_owned`). One Undo history.

**Save/reload (audit gate 6).** Saving writes each solid's recipe tree; reload rebuilds the
master in OCCT from it (`narwhal_document.commit_masters`), registers a fresh key and binds
the object. Nothing process-local is trusted across a reload.

**What Python keeps (glue only).** Naming which payload or rollback scope a capture
comes from, naming which keys/objects a restore touches, decoding bytes into a shape for
OCCT calls, and the rhino3dm proxy. Remaining for the full switch:
1. DONE: restore driven by the history itself (`narwhal_history_restore_masters_v1`,
   by payload, binary key/object lists, not JSON); an adopted capture has no other
   restore route, and a refusal raises by name;
2. DONE: captures taken in Rust (`take_masters`) when a payload registers;
   `MasterStoreSnapshot` and the handle restore ABI (`narwhal_master_store_snapshot_v1`,
   `restore_v1`, `restore_objects_v1`, `release_v1`) are removed. The six publication
   baselines that may become a record's `before` late (guarded add, Boolean, Join, Cap,
   Sweep1 alignment and Freeform) carry their rollback scope; a closed scope
   (`masters_rollback_closed`) or a re-registered retired snapshot
   (`masters_capture_retired`) is refused by name. Proven byte-identical (SHA256) per
   state across Boolean, Move, Fillet, Undo x3, Redo x3 and the failing-command chain
   (`spike/test_native_master_store.py`);
3. DONE: command rollback owned natively. A failed command (paste/fragment, library
   insert, Point, native edits, CurveThroughPolyline, Project) and every registry
   rollback value (`master_registry_snapshot`) take a scoped rollback token
   (`narwhal_master_rollback_take/restore/release_v1`): application_core owns the
   capture, `model.restore(snap, rollback)` restores only from it, and Rust frees it
   when the scope closes; closing a scope also frees every scope opened inside it, so
   a leaked nested token never waits on Python garbage collection. A history adopts
   only a COPY of an open scope's capture (step 2), never the token itself, and a
   history release never frees one (13);
4. IN PROGRESS: object bindings driven by native document edits (S5), not `model.py`
   table hooks. Design and slices below (*Step 4: bindings follow native edits*);
5. then retire the Python capture/restore glue and its mutants, with Windows qualification.

### Step 4: bindings follow native document edits

**Today.** The object -> master table lives in application_core, but Python WRITES it:
`model.py` hooks rhino3dm's table `Add`/`Delete` (`_bind_added`, `_unbind_deleted`),
rebinds an in-place edit when a snapshot re-copies the object (`_entry`), reconciles
removed objects at each snapshot, projects every native adapter edit
(`note_native_edit`), returns Undo/Redo to the record's bindings
(`master_store_restore(..., objects=ever)`), and claims the whole table on a document
switch or reload (`_claim_bindings`, `rebind_object_masters`). Python also keeps the
`live`/`ever` sets that say which UUIDs a restore must touch.

**Target.** A binding is a function of the document: object O is bound to handle
`(k, g)` exactly when O is in the document and its geometry names live key `k` at
generation `g`. application_core already sees every native edit's membership (the
object registry's `index`/`publish` operations carry the `NWIDX01` witness), so the
registry, not Python, derives the binding change from each publication:

| edit kind | who changes the binding | slice |
|---|---|---|
| native Delete (adapter `apply_delete_objects`) and any published removal | registry `index`/`publish` -> `master_store::document_objects_removed` | **1 (done)** |
| native Create Point/Line/Circle, Move/Copy/Transform of points and curves | nothing: the adapter refuses master-carrying geometry (`NotNative`); a projection naming a master is refused (`native_edit_master_not_native`) | **1 (done)** |
| Add/Replace/Paste/Insert of a solid, in-place transform | the witness carries each object's master key, the registry binds it at publication | 2 |
| Undo/Redo | the history restores the payload capture's bindings for the objects its registry restore touched (no Python `ever` set) | 3 |
| File > Open / New, reload | the registry owner of the published document is named once; its first publication binds every object | 3 |

**Who drives the bindings.** Exactly one registry owner, the published document's
(`narwhal_master_store_binding_owner_v1`, named by `_claim_bindings`, released when that
model is collected or its registry owner closes). A library or import candidate shares
the document's UUIDs: its publications never touch the bindings. Only the process
registry (`Registry::process`) drives the store; a registry a test builds alone does not.

**Refusals.** A publication whose removals cannot reach the store invalidates the owner
and is refused by name (`master_bindings_unavailable`); a native edit that reports an
object naming a master is refused by name. No fallback writes the binding from Python.
One Undo history: the captures still come from the history (step 2), so a native
removal is restored by Undo exactly like a Python one.

**Slice 1 (this step) proves:** the binding owner's published removal unbinds natively
before any Python runs, a candidate's does not, a closed owner stops driving; the
Box, Cylinder, Boolean, Move, Fillet, Copy, native Delete, Paste chain and Undo x6 /
Redo x6 visit byte-identical (SHA256) masters with every object bound to exactly its
own master (`spike/test_native_master_store.py`); audit gates 5 and 6 stay green.

**Next slices.** (2) extend the witness with the master key user string so the registry
binds adds/replaces/in-place edits and the `_bind_added`/`_entry` hooks retire; (3) the
history restores bindings for the objects its registry restore touched and the `live`
/`ever` sets and `_claim_bindings` walk retire. Each slice deletes its Python hook and the
hook's mutant in the same change, after its native mutant is proven red.

## S5 (later)

The native model becomes the live document; rhino3dm objects become read views for the
remaining Python consumers, and mutations go through native commands with one Undo. Python
document code is deleted only after equivalent native coverage, mutation proofs and Windows
qualification of the same path. Revert before deletion: keep S4.

## Risks and how each is caught

* Two openNURBS runtimes in one process: avoided for S2/S4 entirely (the job is its own
  process); the in-process S1 mirror stays opt-in (`NARWHAL_DOCUMENT_MIRROR` only).
* Signed-zero/ULP renormalization on reads: compared in transported form (the mirror's own
  record extraction on both sides).
* The job reads rhino3dm's saved file, so the native writer is proven on what rhino3dm
  persisted; state rhino3dm does not persist is out of scope for both writers.
