# Autosave and recovery qualification — #1136

Scoped Linux native-host checkpoint on `d3e2badd`. This fixes the existing
implementation rather than adding a second save engine. Rust only; no geometry,
recipe, document schema or history format changes.

## Root causes and contracts

* A failed/panicked background writer invalidates its attempted revision in BOTH
  explicit `wait` and idle-tick reap paths. Errors still reach the caller; the
  unchanged revision becomes eligible again after the configured interval.
* `NarwhalSnapshot::write` already uses document_core's synchronized temporary
  container, atomic replacement and parent-directory synchronization (Windows uses
  its existing write-through replacement). Autosave now publishes directly through
  that writer. The old second rename occurred AFTER the last directory fsync.
  The stable original-path sidecar is written and synchronized before publication.
* Accepting recovery is NOT a durable ordinary save. The host adopts the existing
  recovery path, including timestamped Untitled names, until clean shutdown or
  document replacement/Save As. A second crash before Save must still offer it.
* Autosave does not add, clear or rewrite live Undo/Redo. Recovery intentionally
  starts a fresh history, as the existing documented API specifies; it does not
  persist the crashed process's Undo stack. Recovered work remains modified.

## Executed witnesses

`host_document/tests/autosave.rs` exercises actual SDK documents and filesystem I/O:
interval/off/unchanged behavior, immutable snapshot while edits continue, worker
responsiveness on 2,000+ objects, clean cleanup, explicit-wait failure/retry,
idle-reaped failure/retry, and preservation of the previous recovery container.
Directory-to-file replacement and an origin-path directory produce real failures,
not permission tests that accidentally succeed as root.

The Linux-only isolated-process fixture `tests/fixtures/autosave_sync.rs` delegates
to real libc fsync/rename, records actual recovery file/directory operations and
injects EIO only on the recovery directory fsync. It proves origin sync, container
data sync, final rename followed by directory sync, and error propagation. It is
not a real power-cut/filesystem-controller certification. Other platforms still
need their runtime durability qualification; no Windows/macOS result is claimed.

`host_document/tests/occt_masters.rs` preserves exact moved B-rep/master bytes,
summary, recipe, UUID and attributes through recovery, while live Undo/Redo keeps
its original byte equality. The recovered openNURBS archive is compared to an
independent ordinary save of the SAME snapshot: saving adds archive metadata, so
pre-save and reopened encodings are not asserted identical. Existing live archive
assertions are retained.

The actual headless App test in `app/docstate.rs` creates a cylinder (three analytic
faces: two planes, one cylinder), autosaves, verifies live Undo/Redo, drops the
session without cleanup, accepts the next startup offer, and compares exact
master/summary/recipe/UUID/attributes/archive against original/ordinary-save
controls. The recovery remains available to a second startup; clean finish removes
it. Existing recovery-offer coverage is updated to assert this safer policy.

## Deliberate production mutations

Each produced assertion RED, then restored GREEN:

1. Keep attempted revision after explicit worker failure: repaired-directory retry
   refuses to start (also reproduced test-first on untouched base).
2. Keep attempted revision after idle reap failure: repaired-sidecar retry refuses.
3. Restore outer rename: observed LAST operation is rename, not directory fsync.
4. Omit origin fsync: actual operation-order assertion fails.
5. Delete recovery upon acceptance: second-crash retention assertion fails (also
   reproduced test-first before the host fix).
6. Adopt wrong recovery filename: clean finish leaves original recovery behind.
7. Omit recovered-state marking: actual recovered App is incorrectly unmodified.

No compile failure, zero-test result or lock-admission timeout counts as RED.
An interrupted mutation batch was restored; remaining pairs completed afterward.

## Validation and limits

Complete exact native-host crate: 407 passed, one existing ignored (390 library
plus 17 integration). Complete host_document crate: 130 passed, none ignored. Formatting
checks pass. Strict Clippy reports unchanged baseline diagnostics: host
`curve_cmds.rs:399/693` (`redundant_closure`, `unnecessary_map_or`) and
`ui.rs:1428/1429` (`doc_lazy_continuation`); document `history.rs:82` and
`lib.rs:1876` (`type_complexity`). Fresh exact-base controls reproduce those
messages/locations. Scoped all-target Clippy passes with ONLY those categories
allowed on the command line and `-D warnings` otherwise. No source suppression or
unrelated lint fix.

All builds/tests/lints use the shared build lock, capped slice, nice 19, jobs 4,
debug 0 and incremental 0, with private builds of geometry_core, host worker and
converter supervisor and existing read-only SDK/OCCT inputs. No GUI window,
Blender, remote host, release publication or full desktop gate was run.

This is NOT completion of all #1136 acceptance: ordered/cancellable startup
load/plugin and shutdown flush/cleanup jobs (#685/#233) are not implemented or
qualified by this checkpoint. Existing application_core LoadJobs are not silently
claimed as native-host lifecycle integration. Multi-process same-basename recovery
ownership/collision and transactional origin+container pairing remain pre-existing
limitations; this patch does not invent a new archive/naming format to hide them.
