# Native document runtime: staged, reversible plan

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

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

With `document_writer = native`, the background half of a `.narwhal` save takes the staged
`document.3dm` (rhino3dm's write, preview included) in two steps.

**During the save** (blocking), a job reads that file natively and the native writer writes
the document it read, for the save's own path; nothing is rebuilt. The job reads the native
file back and its object and layer counts must equal the document's (else `refused`, stage
`readback`), and the app re-hashes the file it copies and must get the job's hash (else
`refused`, stage `handover`). Only then does the native file replace the staged document,
before the exact-master validation and the atomic container pack. MEASURED (51-70 MB corpus
documents, median of 3): 4.0-5.6 s against 2.2-2.9 s for rhino3dm's write, at most 1.96x.

**After the save**, a queued `verify` job (never superseded by a newer save) makes the full
check on the same two files:

1. the native and rhino3dm record streams must be equal, or every record that differs must
   be one that rhino3dm's own read+save of the same document also changes, with the native
   writer reproducing that re-save exactly (else `mismatch`; see below);
2. rhino3dm reads the native file back and must see exactly what it saw in its own save,
   under the same rule (else `refused`, stage `verify`).

A failed check is never silent: rhino3dm's own file of that save (the last good file) is
kept in `<data dir>/mirror-shadow/kept/`, the ledger records the outcome, and the next save
notes it ("the native document writer's check of an earlier save reported ...; rhino3dm's
own copy of that save was kept as ..."). A save whose check had not run when the app exited
is recorded as `superseded`. Why reading rhino3dm's file is enough (MEASURED, 100 corpus
documents): native read+write equals rhino3dm's own read+write record for record in 99;
the other differs only in a history record that the source file stores without a persisted
id, which every read assigns afresh (a file either writer has saved keeps its ids).

Any blocking refusal, including a record type the mirror does not carry (refused by name), a
crash or a timeout, is a save note in the command history ("the native document writer
refused this save (...); it was written by rhino3dm") and a ledger line: that save is
rhino3dm's, never silently. Interchange `.3dm` exports stay rhino3dm-written and shadowed.

Revert: set `document_writer` back to `"rhino3dm"` (or `NARWHAL_DOCUMENT_WRITER=rhino3dm`).

Why records rhino3dm itself rewrites are accepted (MEASURED, owner corpus 2026-12-15): a
rhino3dm read+save is not a fixed point. Reopening a save and saving it again, in the app's
own runtime too, reverses the attribute order of the RDK document and render content XML (a
read prepends each attribute) and rewrites cached mesh bytes of geometry authored elsewhere.
The job reads the app's save, so its native file can only equal rhino3dm's own save of what
it read. When the streams differ, the job saves the document it read with rhino3dm and
writes it natively, both in its scratch folder (file references are relative to the
archive's folder, so they are compared like for like); the two must be record-for-record
equal, and every record in which the native file differs from the app's save must also
differ in rhino3dm's own re-save. A changed record rhino3dm does not rewrite stays a
mismatch (mutant `resave-excuses-everything`).

What the record comparison leaves out, and why (MEASURED, same corpus):

* an embedded file's component id: no writer persists it and every read assigns a fresh one;
  embedded files are identified by index, as every writer emits them in component order;
* a SubD's runtime `GeometryContentSerialNumber`, which openNURBS still writes into the SubD
  archive for old readers: two reads of one file recorded different SubD bytes. Exactly those
  8 bytes are zeroed, located by writing the SubD with two known serial numbers; if anything
  else moves, nothing is zeroed.

A field past the 16 MiB record field limit (an owner document holds a 375 MB mesh, another a
41 MB embedded image) is compared through the SHA-256 of every byte instead of being refused.

## S4 flip criteria (exact)

`document_writer` may default to `native` only when ALL of these hold:

1. **Ledger evidence**, evaluated by `narwhal-document-core shadow-evaluate` over the
   compared saves made from the application window with the mirror library of the newest
   such save (evidence restarts whenever that library changes; headless and test saves never
   count; `superseded` and `unavailable` saves are neither evidence nor failures), in ONE of
   two modes:
   * **window saves** (`shadow-evaluate <data dir>/mirror-shadow`): at least **50** compared
     saves on at least **7** distinct days;
   * **automated campaign** (`shadow-evaluate --campaign <manifest.tsv> <data dir>/mirror-shadow`):
     a driver runs the application's own save paths in a window (`.3dm` save, `.narwhal`
     save with each writer) and writes one manifest row per compared save: ledger time,
     mode, outcome, an opaque document key, the object-kind classes the document held and
     its size. Required: the manifest accounts for every compared save, in order; at least
     **500** compared saves; at least **100** distinct documents; at least **50** saves
     written by the native writer; and every kind class saved at least once (`curve`,
     `nurbs-surface`, `extrusion`, `box`, `cylinder`, `cone`, `sphere`, `torus`, `boolean`,
     `fillet`, `chamfer`, `pipe`, `loft`, `mesh`, `text`, `block`, `layer`, `material`,
     `user-text`, `embedded-file`, `corpus`, and `large`, which only a document of at least
     100 MiB counts for);

   and in both modes:
   * **0** mismatches,
   * **0** refusals,
   * **0** failed or timed-out jobs,
   * every job finished, the slowest within **60 s**.
2. **Corpus**: every private corpus document writes natively record-for-record equal to
   rhino3dm's save (S1 exit), re-measured with that same mirror library.
3. **Gate**: a full `./run_tests.sh` is green with that library, including the shadow and
   native-writer suite and all of its mutants RED.
4. **Maintainer approval** of the default after reading the evaluation.

The evaluation prints one `[MET]`/`[NOT MET]` line per ledger criterion and exits 0 only
when all are met (3 otherwise):

```bash
narwhal-document-core shadow-summary  ~/.local/share/narwhal3d/mirror-shadow   # what happened
narwhal-document-core shadow-evaluate ~/.local/share/narwhal3d/mirror-shadow   # window saves
narwhal-document-core shadow-evaluate --campaign campaign.tsv ~/.local/share/narwhal3d/mirror-shadow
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
4. IN PROGRESS (slices 1 and 2 done): object bindings derived natively from document
   publications, not `model.py` table hooks. Design and slices below (*Step 4: bindings
   follow native document edits*);
5. then retire the Python capture/restore glue and its mutants, with Windows qualification.

### Step 4: bindings follow native document edits

**Before step 4.** The object -> master table lived in application_core, but Python
WROTE it: `model.py` hooked rhino3dm's table `Add`/`Delete`, rebound in-place edits when a
snapshot re-copied an object, reconciled removals at each snapshot, projected native
adapter edits, and claimed the whole table on a document switch, with `live`/`ever` sets
saying which UUIDs it had touched.

**Rule.** A binding is a function of the document: object O is bound to handle `(k, g)`
exactly when O is in the document and its geometry names live key `k` at generation `g`
(a key that is not live, or no key, means unbound -- never a guessed handle).

**Witness v2 (`NWIDX02`).** Each index row carries the id, the name and the master key the
geometry names (the `Narwhal3D:KernelShape` user string, up to 256 ASCII bytes, empty for
none). The observer (`index`, and `masters(file, ids)` for named objects) and the native
adapter produce it byte-identically; the key is read through the user-string userdata by
UUID and matched RTTI, case-insensitively; an inadmissible key refuses the observation by
name. `NWIDX01` has no producer left and is refused by name
(`observation_index_v1_retired`).

**Who derives.** application_core, from the binding holder's publications:

| publication | effect | slice |
|---|---|---|
| registry `index` (native adapter edits, `sync`) | every row binds from its key; every bound object it does not list unbinds | 1 (removals), 2 (keys) |
| registry `masters` with `ids` (table Add/Delete: add, replace, paste, insert, delete) | the named rows bind; a named id the witness does not list unbinds; an unnamed row is refused (`unrequested_master_row`) | 2 |
| registry `masters` with `complete` (each snapshot) / `claim_masters` | as `index`, without touching registry rows or revision | 2, step 5 |
| a claim by another owner / owner closed | the bindings start from none | 2, step 5 |
| Undo/Redo | the history restores the payload capture's bindings | 3 |

**Who drives the bindings.** Exactly one registry owner, and application_core decides
which (step 5). The host names the published document with the registry op
`designate_document` whenever the application state's model is set (owner 0: a published
document without a registry). Then only that owner may claim. With no application state
(headless tools and suites), the most recently edited document claims; the test
`claim_masters_enforces_the_published_document_and_headless_rules` pins that rule.
`binding_role` answers `owner`, `claim` or `other`, and `claim_masters` is the claim plus
the document's complete NWIDX02 witness in one request (an empty witness claims without
publishing). A library or import candidate shares the document's UUIDs and is `other`, so
its claims change nothing. Only the process registry (`Registry::process`) drives the
store. When the owning model is collected its registry owner closes and its bindings drop
natively; a closed published document leaves no document that may claim.

**What Python keeps.** Naming the published model (`designate_document`), and WHEN to
publish: one call per table Add/Delete (so a new master is pinned at once), one claim per
snapshot, File > Open/New and committed reload. It reads
no key and writes no binding: `_bind`, `_unbind`, `_bind_added`, `_unbind_deleted`, the
`_entry` rebind, the snapshot stale-unbind loop, `live`, `_claim_bindings`, the owner GC
callback and the kernel's `bind_object`/`unbind_object`/`copy_object_master` are deleted.
The `ever` set that fed the Undo restore's object list is deleted too (slice 3), and so
are the owner weakref `_BINDINGS`, `NarwhalModel.rebind_object_masters` and the kernel's
`set_binding_owner` (step 5).

**Refusals.** A publication whose bindings cannot reach the store invalidates the owner and
is refused by name (`master_bindings_unavailable`). No fallback writes a binding from
Python. One Undo history: captures still come from the history (step 2). The slice-1
check that a native adapter edit names no master (`native_edit_master_not_native`) is
retired: the adapter's own publication now binds whatever its rows name, which
`test_native_add_binds_from_the_published_witness` proves (red when the decoder drops
the key, or when the adapter's index omits it).

**Proof (slices 1-2).** Box, Cylinder, BooleanDifference, Move, FilletEdge, Copy, native
Delete, Paste, Undo x6 and Redo x6 visit SHA256-identical masters with every object bound
to exactly its own master (`spike/test_native_master_store.py`); audit gates 5 and 6
green; Rust, observer, adapter and Python mutants red.

**Staging the v2 observer (gate).** The observer is receipt-pinned, so a gate stages it
only through qualification, from the same commit as the application core:
1. build the application core and place it at
   `artifacts/application-core/linux-x86_64/libnarwhal_application_core.so`;
2. `observer-gate --mutations --stage-dev` from `native/document_observer/tests` (PIC openNURBS build,
   observation checker, `observer-qualify` with its mutations, loader and registry checks; it
   stages `artifacts/document-observer/linux-x86_64/{_narwhal_document_observer.so,
   build.json}`);
3. `observer-qualify-lifetime --receipt <staged build.json> --library
   <staged .so> ... --stage-dev` (as `run_tests.sh` does), which adds the
   `master_lifetime` proof; without it master lifetime stays unqualified and its suites
   skip or refuse;
4. rebuild the native document adapter from the same commit (`build.sh`, the three
   `--fault` builds) and run `test_adapter.py --observer <staged .so>` and `mutate.sh`.
The core, observer and adapter must all be v2: a v1 index anywhere is refused.

**Slice 3 (done).** 3a (#848) added the capture-owned binding-restore delta
(`binding_restore_delta.rs`). 3b makes it the live Undo/Redo route: `NarwhalModel` restore
calls `kernel.restore_bindings(masters)`. For a history payload,
`narwhal_binding_restore_delta_prepare_live_v1` freezes the active domain natively from the
live bindings, and Python reads the delta and checks its header (token, history, payload).
`apply_v1` then unbinds every removal and binds each captured object to its pinned, exact
entry. It refuses `STALE` (14) if the live bindings changed since prepare, if it is given an
offline delta, or if it is applied a second time. `release_v1` always runs.

A failed command's rollback scope uses `narwhal_master_rollback_restore_v1` with
`whole == 2`, which restores every live binding with no host list. The `ever` set,
`_HistoryMasters.restore_objects` and `MasterRollback.restore_objects` are deleted; the
ledger records the two routes as retired. A route without the native delta refuses by
name (`binding_restore_delta_route_unavailable`). There is no fallback.

Proof: the edit chain stays SHA256-identical across Undo x6 and Redo x6. Rust tests cover
live apply, stale, double apply, offline and released tokens, and `rollback_bindings`.
Mutants go red when the delta is never applied, is applied after release, has its header
unchecked, has a refusal swallowed, has its removals skipped or its stale check disabled,
or when `ever` is reintroduced.

**Step 5.**
1. (done) The document switch is native. `AppState` names its model through the
   registry op `designate_document`, and application_core's `binding_role` /
   `claim_masters` decide whether a model may take the bindings. Python keeps no owner, and
   File > Open/New and a committed reload call `model.claim_bindings`, which is one
   native `claim_masters` with the complete witness. The current behavior is preserved
   exactly, including the headless rule that the most recently edited model owns.
2. (done) `_BINDINGS`, `NarwhalModel.rebind_object_masters` and the kernel's
   `set_binding_owner` are deleted (ledger `binding-owner-host-claim`,
   `binding-owner-kernel-call`). `_binding_kernel` is now a role read plus a native
   claim; `_publish_snapshot_masters` is one `claim_masters` call, kept as the
   snapshot's patch point for the cancellation test.
3. (next) Shadow-evaluate S4's flip criteria, then make the native writer the default, with
   `document_writer = rhino3dm` kept as the revert.
4. S5 waits for Windows VM qualification of the same path.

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
