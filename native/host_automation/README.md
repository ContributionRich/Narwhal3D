# native/host_automation

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](../../docs/technical-reference.md).

The AI/MCP host-side service for the native host. `automation_core::host_service::Service`
owns the private automation channel and hands every admitted request to one execute
callback. In the Blender host that callback is Python (`narwhal3d/automation_host.py`).
This crate is the same callback for the native host, written against `native/host_document`
and `native/command_core` sessions.

## Wiring (in the host's crate, not this one)

```rust
let mut auto = HostAutomation::new(APP_VERSION, &nonce, modeling_opt_in)?;
auto.set_producer(Box::new(host_solids));        // the host's exact solid kernel (box/sphere/...)
let mut service = Service::new(channel, &nonce, auto.tools(), Instant::now()).unwrap();

// every frame, on the main thread:
let facts = HostFacts { ui_ready, document_generation, title, current_layer,
                        active_command, command_phase, cplane, view };
auto.pump(&mut service, &mut doc, &facts, Instant::now());
if let Some(review) = auto.pending_review() { /* draw the approval card */ }
// the person's click:
auto.decide(&mut doc, &facts, allow)?;
```

* `channel`: the inherited Unix socket (`host_service::unix::Socket`), the same one the
  Blender pump uses. `nonce`: the launcher's 32-hex session.
* `document_generation` must change when the host replaces its document (New/Open); the
  next request then revokes the session (as `_execute` does).
* After `decide` the host re-reads `doc.take_changed()` for display, as after any command.

## What it serves (MEASURED from the Blender path unless marked)

| tool | source of truth |
|---|---|
| the 10 reads (`automation_tools.TOOLS`) | `ApplicationReader`: same argument rules, 48 KiB paging, keys, codes |
| `narwhal.model`, `narwhal.model_result`, `narwhal.model_cancel` | `automation_core` validator + Conversation/Gate stage, decide, consume, publication, lookup |
| EXTENSION `undo`/`redo`/`delete`/`command` ops in `narwhal.model` | issues #1038, #1037, #1044 |
| EXTENSION `narwhal.save`, `narwhal.save_result` | issue #1047 (save to current path only) |
| EXTENSION `update_layer` (#1039), `mirror`/`array` (#1041) ops in `narwhal.model` | single-step batches, one Undo record each |
| `narwhal.groups` | `automation_core::groups::discover_groups` over host_document's group table |
| `create_group` op in `narwhal.model` | `automation_core::group_state::creation` (the Blender path's `validate_create_group`): one group + memberships in one Undo record, members verified |
| `document_settings` op in `narwhal.model` (#1048) | `automation_core::document_settings` validation, scaling plan & receipt check; `host_document` atomic unit/tolerance update (with optional `scale_geometry`) in one Undo record, full rollback on refusal/failure |
| EXTENSION (OURS) `ungroup` op in `narwhal.model` | `{op:"ungroup", sources:[uuid...]}`: locked or ungrouped objects refused before review; the card lists each object's groups; one Undo record |
| EXTENSION `narwhal.sub_objects` (#1261) | read-only: one object's exact `faces` (surface type and parameters), `edges` or `vertices`, paged by `offset`/`limit`. `index` is the 1-based `TopExp::MapShapes` index and `source_revision` pins it: a digest of the object UUID and its numbered topology and geometry, so it is unchanged by save, reopen and edits to other objects. An object without exact geometry is `exact_geometry_required` |
| `bevel` op in `narwhal.model` (#1261) | constant fillet or chamfer of all edges, or of `{edge_index, source_revision}` references from `narwhal.sub_objects` or `narwhal_inspect`. Refused before review: `stale_bevel_source_revision`, `unknown_bevel_edge_index`, `bevel_tangent_edges_not_selected` (a tangent chain would extend the bevel past the requested edges) |
| EXTENSION `narwhal.object_attributes` (#1259) | read-only: name, layer, colour and user text for up to 32 object UUIDs; unknown UUIDs reported per row |
| `attributes` op in `narwhal.model` (#1259) | name, layer, colour, visibility and user text of existing objects; all steps of a batch are one Undo step. Refused before review: `object_not_found`, `object_is_block_member`, `object_locked`, `object_hidden` (object or its layer), `layer_not_found`, `target_layer_locked`, and, naming the limit, `attributes_name_over_96_bytes`, `user_text_over_16_keys`, `invalid_user_text_key_1_to_64_bytes`, `user_text_value_over_1024_bytes`, `user_text_keys_differ_only_by_case`. User text keys are matched without case, as in a .3dm file |
| EXTENSION (OURS) `undo_to` op in `narwhal.model` (#1258) | `{op:"undo_to", step_id}` (an ID from `narwhal.history`): Undo or Redo to that step after local approval, over records this session published only. If any record in between is a user edit or from another session, the op is refused as `step_crosses_record_not_made_by_this_session`, so an approved `undo_to` never undoes a user edit. A step no longer in the history is `stale_step_id`, the current one `step_already_current`. If a step fails partway, the steps already taken are reversed; the result gives `steps_applied` and `rollback_confirmed` |
| EXTENSION `narwhal.events_since`, `narwhal.events_wait` (#1262) | read-only: the change feed. `events_since {revision}` gives the events after that revision: `added`, `changed`, `deleted` (`object_id`), `layer_added`, `layer_changed`, `layer_deleted` (`layer_id`), `selection_changed` (`selected`: how many), `command_started`, `command_ended` (`command`). Every event has the next revision of the session. The feed keeps the last 1,024 events and gives at most 256 in one reply (`more`); a revision it no longer covers gives `resync_required` with the current revision and no events. Every reply carries `session`, new each time the app starts; a reader that passes it back (optional `session` argument) after a restart gets `resync_required` instead of events of another run. Objects are remembered by a fingerprint (attributes and geometry hashed, the master by its SHA-256), not by a copy, so a large document is not held twice. `events_wait {revision, timeout_ms}` answers as soon as there is an event, or empty after `timeout_ms` (at most 4,000); the request is asked again every frame and nothing blocks. The host is compared once a frame, so what begins and ends within one frame is not reported (a command typed with all its answers, for example, shows only what it changed). The in-app agent's feed is compared while a turn is running |
| EXTENSION `narwhal.history` (#1258) | read-only: Undo/Redo records with stable step IDs and the current position |
| EXTENSION `narwhal.blocks`, `narwhal.block_instances` (#1260) | read-only: block definitions (member count, base point, nested definitions, instance counts) and every instance with its row-major 4x4 transform; paged by `offset`/`limit` |
| EXTENSION `insert_block`, `create_block` ops in `narwhal.model` (#1260) | single-step batches. `insert_block` places an existing definition (exact name) on the current layer; `create_block` makes a definition of 1-64 objects, with one instance at `base_point` in their place. One Undo step each |
| EXTENSION `narwhal.view` (#1046), `narwhal.show_panel` + `narwhal.ui_state` (#1049) | view-only: queued `HostAction`s, no Undo |
| `narwhal.inspect` | the host's exact inspector (`set_inspector`): the in-app agent's `narwhal_inspect` facts, revision witness and edges included; without one it is `tool_not_implemented` |

The host drains `auto.take_actions()` every frame and performs each `HostAction`
(standard/named view, projection, display mode, show panel, set current layer). Names
are validated against `HostFacts.named_views/display_modes/panels`; unknown names are
`object_not_found`. Published objects carry `NarwhalAI.Component`/`NarwhalAI.Batch`
(MEASURED token `<conversation>:<serial>` for `narwhal.model`; OURS `<request_id>` for
mirror/array and `command:<name>` for commands). `offset_curve`/`split_curve`/`trim_curve`
are refused (`native_curve_edit_unavailable`): command_core has no such session at this base.

Differences, all refused by name:

* Every other tool the MCP server advertises (`automation_core::modeling::MCP_MODELING_TOOLS`,
  and the reads `narwhal.commands`, `narwhal.context_pack`, `narwhal.operations`) is admitted
  and answered `tool_not_implemented` at once, whatever its arguments. A tool outside the
  allowlist would close the session instead, so every advertised tool must be admitted.
* `host_runtime_version` is `""` (its deprecated alias `blender_version`, also `""`, is kept
  for one release, 0.5.x, then removed); `object_summary.revision_token` is `null`.
* Not built here, refused before review: `point` (`native_point_object_unavailable`),
  interpolated `curve` (`native_interpolated_curve_unavailable`), and every
  kernel op (`extrude`, `boolean`, `loft`, `revolve`, `pipe`, `bevel`, ...:
  `native_kernel_operation_unavailable`); solids without a producer
  (`native_solid_kernel_unavailable`); transforming an object with an OCCT master
  (`analytic_master_transform_unavailable`).
* Undo: the Blender MCP path refuses every external undo. Here local approval is the
  explicit request, and only the latest record this session published may be undone (and
  only that undo redone), while the document is unchanged since.

## Tests

`cargo +1.95.0 test` with `NARWHAL_OPENNURBS_TREE`/`NARWHAL_OPENNURBS_BUILD` (see
run_tests.sh). `tests/e2e.rs` frames real MCP requests through `host_service::Service`.
`./mutate.sh`: every mutant, each must go RED.
