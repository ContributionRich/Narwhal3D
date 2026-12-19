# Document lifecycle guard

Dependency-free pure Rust; no host wiring, dialogs, IO, or document geometry.
Add a path dependency on `narwhal_host_doc_guard` and keep one `Guard` with each
active document for its entire lifetime. Do not clone it into independent event
handlers: all mutations and completions must pass through the same instance.

## Wiring contract

* `Guard::default()` represents a new/opened clean document. Call `edited()` for
  every committed document mutation (including Undo/Redo, metadata and settings
  changes). Counters are monotonic mutation identities, not an Undo stack index.
  Counter exhaustion returns an error: reject the edit, never reset the counter.
* Before Close/Open/New/Exit call `request(action, doc_title)`. Only
  `Effect::Proceed(action)` authorizes the operation. Preserve Open's target and
  other host arguments in the host until that authorization. Execute Proceed
  synchronously in the serialized event loop, without intervening edits; otherwise
  request fresh approval. If Open/New fails, keep the existing document and guard.
  Replace the guard only after successful document replacement. A failed host
  operation must not mark the current document clean.
* Paint `Effect::Prompt` verbatim. Map Save -> `Answer::Yes`, Don't Save ->
  `Answer::No`, Cancel/Esc/dismissal -> `Answer::Cancel`. Dialog unavailable:
  call `cancel()`. These calls return effects too. Busy requests cannot override
  an active request. Edits after a prompt cause a fresh prompt before accepting
  either save or discard approval.
* `Effect::Save(ticket)` requests a native-project save of exactly
  `ticket.edit_counter()`. Capture the immutable document snapshot synchronously
  before dispatching more edits, then start IO. File picker cancellation, export
  rather than native save, writer failure, or inability to capture that revision
  must report `Cancelled` or `Failed`, **never** `Succeeded`.
* Ordinary Save uses `begin_save()` with the same snapshot/completion contract.
  A lifecycle request during that save returns `WaitForSave(ticket)`; do not
  launch another writer. Report completion with `finish_save(ticket, result)`.
  Success means the complete native project was durably committed by the host's
  writer, not merely queued. Only the captured counter becomes saved. Newer edits
  remain dirty and a waiting lifecycle action prompts again. Failure/cancellation
  vetoes the waiting action. Duplicate/stale callbacks return `StaleSave` without
  changing state. Route tickets only to the originating guard/document instance.
* `cancel()` cancels an active lifecycle request, including while saving. It does
  not abort IO: deliver its eventual completion to the same guard. That completion
  can mark its snapshot saved but cannot revive the cancelled action. `None` means
  no lifecycle action; it never authorizes destruction.
* Handle all errors fail-closed. `Busy`/`NoPrompt`/`StaleSave` are not approvals.
  UI disposal, load/replace races, snapshot serialization, path selection, atomic
  writing and filesystem durability are host responsibilities, not implemented
  or qualified by this crate. No application wiring is claimed here.

## Measured wording

At base `5fc100fbb18c4c0cf6f3c39b41931a376b19ec10`, read-only source
`narwhal3d/file_commands.py:19-20,343-345,724-726` supplies title
`Narwhal 3D`, question `Save changes to {doc_title}?`, detail
`Your changes will be lost if you don't save them.`, and Yes/No labels `Save` /
`Don't Save`. Cancel is the existing question dialog's cancellation label
(`native/ui_core/src/question_dialog.rs:363`).
The caller supplies the already-formatted document title; the crate does not
invent path/title formatting. Waiting/reprompt semantics are conservative native
coordination policy (OURS), not a claim of measured reference-application behaviour.

## Qualification

Run `cargo test --offline --locked`, `cargo fmt --check`, and
`cargo clippy --offline --locked --all-targets -- -D warnings` with the required
resource wrapper. Integration transition tables cover all four lifecycle actions,
ordinary saves, edits during prompts/saves, cancellation, failures and stale saves.
Host integration/full application gate remains separate.
