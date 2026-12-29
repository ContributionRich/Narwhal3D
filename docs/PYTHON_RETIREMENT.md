# Retiring Python after a native replacement

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

Many native (Rust) features land as direct replacements for an older Python
implementation. Until the old Python is removed, the repository carries two engines
for the same behavior, and the Python one can quietly keep running whenever the
native path declines. This document is the process that takes such a Python "twin"
from shipped replacement to deletion, and the check that keeps the process honest.

## The ledger

Every Python implementation that has a shipped native replacement is recorded in
[`native/source_tools/src/python_retirement.json`](../native/source_tools/src/python_retirement.json).
One entry per retirement slice, including build tooling and tests under `scripts/`
and `spike/` (not just production modules under `narwhal3d/`):

| field | meaning |
|---|---|
| `id` | unique slug |
| `python_file`, `symbols` | the Python file and the top-level functions, classes, `Class.method`s or module constants that form the twin |
| `bytes` | measured size of those symbols when the entry was written (informational) |
| `native_adapter` | the `narwhal3d/native_*.py` adapter whose decline reaches the twin, or `null` |
| `native_replacement` | the Rust file (first token must exist) and export that replaces it; a `retired` entry for dead code (Python no production path could reach) instead says `none: <why>` |
| `status` | `twin`, `retire-ready` or `retired` |
| `reachable` | how production can still reach the Python (what blocks retirement) |
| `evidence.tests` | tests that prove parity; paths must exist (`path::case` is allowed) |
| `evidence.mutants` | mutants that were observed RED against those tests |
| `issue` | the tracking issue number |
| `inline` | optional; `true` on a `retired` entry whose fallback was a body inside host functions that remain (the symbols must then still exist, and `note` names what was deleted) |

## Lifecycle

1. **`twin`** — a native replacement ships, but a production path can still run the
   Python: an optional library that may be absent, a platform outside the qualified
   set, an input cap, an unsupported case, or an error path that replays Python. The
   entry names the issue that will remove the route and the tests that exist today.
2. **`retire-ready`** — all retirement criteria below hold and the mutants are
   recorded. Nothing production-visible changes yet; this is the state a reviewer
   signs off.
3. **`retired`** — the Python symbols are deleted, Python-only tests made redundant
   are deleted (real host/API coverage stays), and the entry stays in the ledger so
   that the check refuses any reintroduction.

## Retirement criteria

A twin may be deleted only when **all** of these hold:

* **The native path is the only production route.** No fallback, feature flag,
  platform gate, input limit or error path can reach the Python. A missing or stale
  library is a named, actionable error, never a silent replay. Show the `git grep`
  evidence for every symbol before and after.
* **Parity is proven with independent expected values.** Tests assert literal
  values derived by hand, from a closed form, or captured from the Python
  implementation *before* it is deleted. Native-versus-Python or native-versus-native
  comparisons alone are not evidence once one side is gone.
* **Mutants go RED.** Break the native behavior the twin used to provide, watch the
  independent test fail, restore it, watch it pass. Record each mutant in the entry.
* **Exact geometry, saved-file compatibility and the single Undo history are
  unchanged.** Display acceleration never becomes document geometry.
* **Accounting.** Report whole-repository tracked Python bytes and production
  (`narwhal3d/`) bytes before and after.

Originals may be kept in a local, ignored backup for reference; never as a public
parallel engine.

## The check

`scripts/source_tools.sh python-retirement` (run by `./run_tests.sh`) fails when:

* a `retired` symbol is still defined in its file;
* a `twin` or `retire-ready` symbol no longer exists (the entry is stale: mark it
  `retired` with its evidence, or correct it);
* an entry has no test evidence, names a test or native replacement that does not
  exist (`none:` is accepted only on a `retired` dead-code entry, with a reason), or
  (`twin`/`retire-ready`) has no tracking issue;
* a `retire-ready` or `retired` entry records no mutants;
* a `narwhal3d/native_*.py` adapter shows an established Python fallback pattern —
  a broad `except` documented as handing control back to Python, or a docstring
  returning `None` so the caller runs Python — and no non-retired ledger entry names
  it as `native_adapter`. (A bare `available()` probe is not a fallback by itself.)

The check's own contracts and mutants live in
`native/source_tools/tests/python_retirement.rs`.

## Pull requests

A pull request that adds or activates a native replacement for Python must do one
of two things:

* remove the Python twin in the same pull request (and add a `retired` entry), or
* add a `twin` ledger entry linked to an issue that tracks the removal.

The pull request template carries the matching checkbox.

## Retired tooling files

`tooling_entries` records complete deleted Python tooling files separately from
production twins. These entries must have `status: retired`, a measured positive
byte count, a repository-relative `.py` path under `scripts/`, `spike/` or
`native/` (no traversal), an existing Rust replacement, existing parity tests and
observed RED mutation evidence. Reintroducing even a comment-only file fails the
check. Original source hashes and Git references make the accounting reproducible.
Production adapter fallback rules are unchanged; tooling entries do not authorize
new Python fallbacks or removal of actual SDK/host coverage.

## Blender dependency budget (#1257)

`cargo run --manifest-path native/source_tools/Cargo.toml --bin narwhal-source-tools -- blender-inventory table`
emits tracked source file/line, canonical symbol, kind and replacement issue. Unknown
ownership is explicitly `unassigned`; #1257 is not used as a fake replacement.
Known patch boundaries map to #1253–#1256. Kinds are deterministic lexical routing
hints, not proof of a native replacement's completeness.

`blender-inventory check` checks the committed per-file/symbol occurrence budget in
`native/source_tools/fixtures/blender_inventory.json`. New sites fail even when an
unrelated site is removed. Line movement alone is allowed. After a retirement,
`blender-inventory refresh` must lower the baseline (stale budgets fail); `check --base REV`
compares against a base revision, so refreshing cannot admit new sites or raise the budget
(run locally; the Blender-era CI workflow was retired with Blender). The initial baseline
bootstrap requires review. CI does not run Blender or need geometry libraries.

Scope: all Git-tracked `.py`, `.pyi`, `.rs`, C/C++ headers/sources, `.patch`, `.sh`
and `.ps1` files, including tests, vendor sources and embedded code strings. Counted
roots are bpy, bpy_extras, bmesh, mathutils, bgl, blf, gpu and gpu_extras, dotted
accesses, Python module aliases, and Blender C API prefixes BKE/BLI/BLO/DEG/DNA/ED/
GPU/RNA/WM. Strings and comments intentionally count conservatively. This can
include non-Blender GPU identifiers; it is a reproducible lexical upper bound,
not a semantic call graph. Dynamic construction of arbitrary API names and bare
names imported via `from` cannot be resolved statically; the module import itself
is counted. Missing tracked files count as retirements; unreadable or non-UTF-8 source files fail.
Untracked files do not enter CI's source inventory until staged/tracked. No Python
runtime or Blender process is invoked. Exact geometry and save/history behavior are
untouched.

Qualification for the initial inventory: eight Rust contracts in
`native/source_tools/tests/blender_inventory.rs` cover table/CLI output, categories,
module aliases, explicit unassigned rows, a tracked fixture import, malformed
source, stale budgets, PR-base laundering and the five-second full-tree limit.
Observed temporary implementation/configuration faults were wrong category,
disabled new-site refusal, changed unassigned label, skipped Python extension,
six-second scan delay, removed patch mapping, stale-budget bypass, skipped PR-base
comparison and removed workflow base argument: each was assertion RED, restored
GREEN. A real tracked lifetime fixture's added import also made the actual CLI
fail with its file/line, then passed after restoration. The final debug CLI check
measured 0.964 seconds on the full tracked source tree (warm local filesystem;
not a cross-machine performance guarantee). Scoped tests, Rust formatting and
all-target Clippy passed. An additional existing Python-retirement suite attempt
hit its 350-second process limit; it is not reported as a full-suite pass. No
Blender runtime or full application gate qualification is claimed.

Retirement 2026-12-20 (picking BVH): `narwhal3d/pick_candidates.py` no longer imports
Blender's Python BVH tree, `bmesh` or `mathutils`. Face-interior and occlusion rays use
`native/selection_core/src/ray_bvh.rs` (binary64 BVH, Blender's two-sided
`FLT_EPSILON` barycentric rule) through `native_selection.TriangleBvh`; boundary/wire
display edges are counted from loop edge indices; view rays and bounds use numpy.
Inventory 4827 -> 4818. Two mutation probes that targeted binary32 BVH error no longer
go RED under binary64 and were replaced or dropped with a note in the test.

Retirement 2026-12-23 (overlapping picks, #1232): what a click or crossing window takes from
overlapping objects is decided in `native/selection_core/src/pick_order.rs`: view rays,
visibility at each hit, candidate order, padded reach bounds and crossing touches. Python
reads the display data and builds the candidates. Depths are binary64 instead of
Blender's binary32, so parts that rounding hid on their own silhouette stay pickable.
