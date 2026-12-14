# Bundled converter runtime

The intended layout is `runtime/<platform>-<arch>/bin/`, for example
`runtime/linux-x86_64/bin/`. The application uses this app-local directory, then
`tools/runtime/<platform>-<arch>/bin/` in a development checkout. The host `PATH`
is never searched: every external tool must be packaged. Set
`NARWHAL3D_RUNTIME_DIR` to override the runtime root; set
`NARWHAL3D_STRICT_RUNTIME=1` to also require the generated inventory to verify.

The release is **not fully self-contained yet**. PDF/AI vector import no longer uses
any converter program: `native/pure_core/src/pdf_import.rs` parses PDF itself, and
legacy PostScript-only AI/EPS is refused by name. TraceDraw CLI is
pinned to exact nightly revision `821ba1545e3d3f75843fe7d3f912214800929821` after
its v0.9.0 CorelDRAW fixes, with both archive and extracted-executable hashes verified;
its measured maximum requirement is GLIBC 2.35. LibreOffice is no longer declared:
nothing in the application runs it. Do not mark the complete converter runtime
ready until every declared tool is staged and verified. `manifest.json` is
immutable source metadata; staging writes machine-specific state to the ignored
`runtime/<platform>-<arch>/inventory.json`, never back into the source manifest.

Use `python3 scripts/bootstrap_linux_runtime.py --help` for verified portable
artifacts. TraceDraw's exact archive is staged with:

```bash
python3 scripts/bootstrap_linux_runtime.py \
  --artifact tracedraw-cli=/path/to/tracedraw-0.9.0-dev.821ba15-linux-x86_64.tar.gz,08e74a27fa7b5a7350e718fd0660e6926212cf36d29203caab21eaeb130af20c
```

Normal application launch never downloads or installs software.
