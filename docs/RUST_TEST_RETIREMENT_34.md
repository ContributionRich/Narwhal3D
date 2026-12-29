# Gate 34: test transfer to Rust

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

Python suites whose assertions are about Rust behaviour move beside the crate.
Python stays only where a case drives Python production code, real sockets through
that code, or a host SDK.

## AI conversation policy suites -> native/automation_core/src/workflow_*_tests.rs

The old suites loaded the library through `ctypes` and asserted native policy. The
Rust tests send the same requests through the same C ABI (`narwhal_workflow_json`)
with the same literal provider replies (`workflow_harness.rs`). They are in-crate
modules because the mutation driver copies only `src/`.

| removed | now in |
|---|---|
| `test_ai_plan.py` (21 tests) | `workflow_plan_tests` (same 21 names, which the driver's catalogue selects) |
| `test_ai_box.py` (6) | `workflow_review_tests` (6) |
| `test_ai_v8_plans.py` (2; 48 revision cells) | `workflow_review_tests` |
| `test_ai_v9_races.py` (1; 28 publication cells) | `workflow_review_tests` |
| `test_ai_v8_lifetime.py` (1; 96 disposals) | `workflow_review_tests`, in its own process |
| `test_ai_v8_long_session.py` (3) | `workflow_session_tests`; the binding half is in `test_ai_v9_eviction.py` |
| 15 of 20 tests in `test_ai_responses.py` | `workflow_responses_tests` |
| 8 of 10 tests in `test_ai_sustained_lifecycle.py` | `workflow_session_tests` |
| 4 of 6 tests in `test_ai_v9_protocol.py` | `workflow_session_tests` |

Kept in Python: real loopback HTTP through `ai_transport`, cancellation, recipient
binding, secrets in `repr`, and one case that each thin `WorkflowSession` wrapper
reaches native policy, surfaces a refusal and disposes of the native handle.

Not carried over:
- `test_ai_v8_lifetime.py` printed an evidence JSON (process id, hashes, samples).
  It was a report, not an assertion. The plateau and absolute memory bounds remain.
- The Python binding no longer repeats every policy case; a wrapper that drops an
  argument is caught by the one binding case, not by 40 policy cases.
- `test_ai_v8_long_session.py --mutations` removed opaque replay items in Python.
  The Rust replay assertion covers the native side, which owns that list.

### Mutants

Every production mutant below was RED in both the old Python suite and the Rust
tests, with the same case failing, then GREEN after restoring it: duplicate item
id; missing opaque reasoning; `incomplete_details`; usage cap; per-reply output
(both guards); total output; stored server state; truncation mode; calls per reply;
read consent; action budget; replayed call id; total tokens; reserved result slots;
turn budget; request token cap (both guards); retained history; generation; result
correlation; result budget; failure echo; stale token; Box `expected`, approval and
proposal; display bound and notice; plan revision limit; session disposal;
publication before consumption; review without approval; step dependency.

Not clearing the Box gate on cancellation is GREEN in both: another check still
refuses the old approval. Dropping the complete-time binding check is GREEN in the
Rust tests and stays covered by the retained
`test_new_chat_provider_model_endpoint_and_document_detach_old_receipts` (RED).

Binding mutants RED in the retained Python cases: omitted native close, hidden
publication refusal, inverted Box decision, stubbed plan validation, omitted display
notice.

The mutation driver's 18 plan and 4 box variants now run the Rust tests.
