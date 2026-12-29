# Gate 32 B8: packaging/ABI test transfer to Rust

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

Python tests whose behaviour is owned by Rust move to Rust integration tests.
Python stays only where the test drives Python production code or a host SDK.

## spike/test_pure_core_packaging.py -> native/source_tools/tests/pure_packaging_closure.rs

Moved (62,414 -> 40,089 bytes): the public-closure, frozen-capture and
copied-library admission cases (base, OBJ, owned-export and preview closure, DXF legacy closure,
DXF23 frozen-capture audit, STL capture audit, real-library parser/retirement
probes, stale-library and no-write ELF faults, wrong-owned-version aliases).
The Python "goes RED when the manifest is trimmed" cases are now Rust mutants of
the same policy values (`load_bearing`). Required-export membership is derived
from the built library's dynamic symbols and the retirement identity, not a
pinned count.

Production mutants observed RED in Rust, then restored GREEN:
- `lib.rs` `frozen_scan`: drop the provenance-hash comparison ->
  `exact_dxf_capture_audit_preserves_path_hash_and_raw_secret_guards` RED.
- `pure_gate.rs` `decode_probe_reply`: admit `required export` refusals ->
  `stale_libraries_missing_any_new_export_refused_with_parser_working` RED.
- `pure_gate_config.json`: drop `spike/test_native_obj.py` from
  `PURE_CORE_PYTESTS` -> `base_*` and `obj_*` RED.

Kept in Python, and why: every case that calls `scripts/build_linux_native.py`
or `scripts/check_pure_core.py` (still Python production code, so a Rust test
cannot exercise them), and the AST check of `spike/test_import.py`. Release
assembly and verification are no longer Python: they moved to
`native/source_tools` (`linux_release.rs`, `windows_release.rs`) later in gate 32.

Runs in `./run_tests.sh` under "source-tools Rust contracts"
(`scripts/source_tools.sh test` runs every source_tools integration test), so no
new run line was needed; the Python run line stays for the retained cases.

## scripts/test_release_ui_core.py and scripts/test_release_application_core.py

The remaining cases in these two suites drive `scripts/build_linux_native.py`
(including `verify_ui_core_source`) through fakes, PE fixtures and executed
Python probes. That script is Python production code, so the cases stay until it
moves to Rust. The release assembly/verification scripts they used to drive were
deleted later in gate 32; their export and ABI contracts now live in
`native/source_tools` (`windows_release.rs`, `release_ui_core.json`). The two cases that only read Rust-owned policy or a
PowerShell contract moved to `native/source_tools/tests/contracts.rs`:

- `ui_core_host_sources_public_and_retired_data_fixture_absent` (from
  `test_required_host_sources_and_retired_data_fixture`, with its four omission
  mutants plus a re-admission mutant). Production mutant: drop
  `native/ui_core/tests/data/host_ui31.json` from publication/audit policy -> RED.
- `windows_build_probe_drives_a_command_session` (from the test of the same
  name, with its Point-session mutant). Production mutant: feed `"1,2"` instead
  of `"1,2,3"` in `scripts/build_windows_preview.ps1` -> RED.
