# Native host preferences

`narwhal_host_prefs` is the Rust wiring API for the existing application settings
file. It has no UI or Blender dependency. No migration or new filename is needed.

- `path()` uses the shared `app_paths` resolver through `application_core`:
  `NARWHAL3D_SETTINGS_FILE` first, then `$XDG_CONFIG_HOME/narwhal3d/preferences.json`
  (Linux fallback `~/.config`), or `%APPDATA%\Narwhal3D\preferences.json` on Windows
  (fallback `~/AppData/Roaming`).
- `load(&path)` and `save(&path, &prefs)` replace the current native host helpers
  for grid snap, ortho, gumball, and the three osnap settings. Each missing or
  invalid owned value falls back independently. The snap list maps to the native
  `Modes` set. Use `update` directly for a single-key edit if other clients may
  edit the same six settings between load and save.
- `read(&path)` returns the full stored JSON object. `update(&path, |map| …)`
  reads fresh under the shared in-process lock and atomically replaces the file
  after the closure edits just its owned keys. Other values survive intact as
  JSON data, not necessarily as byte-identical formatting. Do not call `update`
  recursively or use the closure to replace the entire map. Coordinate separate
  writers externally if they need a single interprocess transaction.
- `defaults()` lists all 25 defaults measured from `narwhal3d/preferences.py`.
  The crate handles persistence and native-host typed settings; validation of
  other owners' settings (including nested AI and print configuration) stays with
  those owners. A read does not materialize defaults on disk.

The format is a UTF-8 JSON object. Missing, malformed, non-object, or unreadable
input is empty on read. On update, missing or malformed input is repaired by the
next nonempty edit, but an existing file that cannot be read is refused. The
shared writer serializes to a sibling temp file, syncs and closes it before
replacement, and cleans up the temp file. The existing implementation skips an
unchanged update. No new policy on crash durability or platform support is added.

Tests use synthetic data. To additionally verify a real settings file, run
`cargo test --offline --locked --test persistence live_settings_round_trip_without_logging_values -- --ignored`
under the resource cap. The test reads the original without modifying it, works
on a temporary copy (private directory on Unix), and never prints its values.
