# Narwhal 3D — technical reference

[← Back to the overview](../README.md)

Narwhal 3D is a free, open-source, command-driven CAD application for exact curves, surfaces and
solids, released under **[GPL-3.0-or-later](../LICENSE)**. Build commands below run from the
repository root.

> **Project status:** extremely early prerelease. Save important work often and verify
> manufacturing output before production use.

[Status](../STATUS.md) · [Roadmap](../ROADMAP.md) · [Feature gaps](gaps.md) · [Windows notes](windows-build.md) · [macOS notes](macos-build.md) · [Compatibility and independence](../COMPATIBILITY.md) · [Contributing](../CONTRIBUTING.md) · [Support](../SUPPORT.md) · [Security](../SECURITY.md)

## Architecture

Narwhal is a native application written in Rust. A welcome launcher checks the installation and
starts `narwhal-host`, which owns the window (winit), GPU drawing (wgpu), commands and the
document. C++ is used at the Open CASCADE and openNURBS SDK boundaries.

| Crate under `native/` | Role |
|---|---|
| `welcome` | welcome window, startup checks, host supervision, update check |
| `narwhal_host` | application: window, viewports, input, commands, printing |
| `host_chrome`, `ui_core`, `ui_paint_wgpu` | menus, toolbars, panels and their drawing |
| `command_core` | command sessions, prompts and typed effects |
| `host_document` | objects, layers, exact geometry, Undo history, open, save, import, export, AutoSave |
| `geometry_core` | exact solid modelling on the patched Open CASCADE kernel |
| `host_scene` | display-only tessellation of exact geometry |
| `host_select`, `host_snaps`, `host_gumball` | picking, object snaps, move/rotate/scale handles |
| `pure_core`, `cdr_core`, `cdr_multiversion`, `smart_patch`, `detmath` | parsing, interchange and numeric code |
| `automation_core`, `host_automation` | AI Assistant and MCP server |
| `converter_supervisor` | time and memory limits for helper processes |
| `document_core`, `library_core`, `picture_trace`, `picture_pdf`, `brep_writer` | helper programs |
| `source_tools`, `narwhal_host_bundle`, `narwhal_windows_setup` | build, verification and packaging tools |

One document and one Undo history are shared by typed commands, menus, toolbars, viewport picks
and AI batches.

## Geometry model

Narwhal keeps document geometry separate from viewport tessellation:

- Curves and surfaces are NURBS or analytic objects; solids are boundary representations.
- Open CASCADE provides exact booleans, fillets, sweeps, STEP exchange and other solid
  operations. Each exact solid carries a master and, where it was built by the application, the
  recipe that rebuilds it.
- Triangles generated for shaded display are not treated as manufacturing geometry.
- STEP export refuses geometry that has no exact analytic representation.
- Mesh commands are intentional mesh geometry; nothing else is silently turned into a mesh.

## Exact surface Join

Join and JoinCopy sew exact surfaces and polysurfaces, as well as joining curves. Surface sewing
uses twice the document absolute tolerance once (the default 0.01 supplies 0.02). Open groups
stay open; closed oriented shells become checked solids with unchanged faces. Mesh, invalid,
duplicate, non-manifold or surface-changing cases are refused by name. This is exact sewing, not
a boolean, cap or healing operation.

## Exact planar Cap and typed AI Join/Cap

Cap adds planar lids without changing the existing analytic or NURBS surfaces. Non-planar,
invalid or ambiguous openings are refused; it is not a fitted hole fill. Cap runs in a separate
supervised worker with time, memory and output limits, and its result is verified before it
enters the document.

The typed AI batch catalog includes `join` (2–16 exact polysurfaces forming exactly one connected
group) and `cap` (one verified airtight result). Join may produce an open surface.

## Command workflow

Every tool is a named command with options on the command line. Menus, toolbars and viewport
picks enter the same command system. An unsupported command or option reports that it is not
implemented. See [the changelog](../CHANGELOG.md) for command details and
[the gap inventory](gaps.md) for what is missing.

## Supported interchange

| Format | Open / Import | Export | Notes |
|---|---|---|---|
| `.narwhal` | open | save | native project, exact |
| `.3dm` | open, import | yes | openNURBS |
| STEP | import | yes | exact solids through Open CASCADE |
| IGES | not implemented | yes | |
| STL, OBJ | import | yes | meshes |
| DXF, SVG | import | yes | vector curves |
| PDF, Adobe Illustrator | import | yes | native vector reader and writer; text is not imported; encrypted files are refused |
| CorelDRAW `.cdr` | v15 curve subset | v15 curve subset | Print can also write v17 |

SVG, PDF, AI and CDR export accept polynomial curves and refuse anything they cannot write
exactly. Imports run locally; no file is uploaded and no vector file is silently rasterized.
STEP is the recommended format for exchanging exact solids.

A `.3dm` file can hold only some exact multi-face solids. When a solid cannot be stored exactly,
the application reports it rather than presenting a faceted save as exact; use `.narwhal` or STEP.

## Saved-file contract

`.narwhal` is a versioned container: a `.3dm` document payload plus one checksum-protected exact
Open CASCADE BRep per analytic master, with a manifest. Opening checks each master's SHA-256 and
carries the stored masters byte for byte. Newer versions of the application must keep reading
existing files; an unknown format is refused and the file is left unchanged.

AutoSave writes recovery copies (every 20 minutes by default) without changing the document's
path, Undo history or unsaved state, and offers the newest one at the next start after a crash.

## Install

Downloads and `.sha256` files are on the
[latest release](https://github.com/ContributionRich/Narwhal3D/releases/latest).

- **Linux x86_64:** `chmod +x Narwhal_3D-*-x86_64.AppImage`, then run it. Needs GLIBC 2.35
  (Ubuntu 22.04) or newer and the system's display and GPU drivers.
- **Windows x86_64:** run `Setup.exe`, or extract the portable ZIP and run `Narwhal3D.cmd`. See
  [Windows notes](windows-build.md).
- **macOS (experimental):** see [macOS notes](macos-build.md).

## Release source and integrity

All assets of a release are built from one public source commit, recorded in the package
manifests and identified by the release tag. SHA-256 files check integrity; the packages are not
code-signed. The steps and the checks each package must pass are in
[the release procedure](../packaging/RELEASING.md).

## Develop from source

Requirements (Linux x86_64): Bash, Git, curl, a C/C++ toolchain, CMake, `make`, Ninja and Rust
1.95.0 through `rustup`.

```bash
rustup toolchain install 1.95.0 --component rustfmt,clippy
./scripts/setup_dev_native.sh          # Rust crates, patched kernel, native host
./narwhal3d.sh                         # launch
./scripts/setup_dev_native.sh --gate   # components the test run needs
./run_tests.sh
```

Downloads are pinned by hash. See [CONTRIBUTING.md](../CONTRIBUTING.md) for the rules and
[the AI contributor guide](contributing-with-ai.md) for details.

## AI assistant and MCP

The in-app AI Assistant accepts four provider identifiers: `openai`, `anthropic`,
`openai_compatible` and `openai_responses` (see the
[provider registry](../native/automation_core/src/provider.rs)). Sharing workspace information
needs explicit consent for the configured recipient, which can be withdrawn in AI Settings with
**Forget workspace-sharing permission**. Viewport images need separate, one-time approval.

The assistant runs bounded, typed exact modelling batches (primitives, curves and NURBS,
transforms, extrusion, loft, pipe, revolve, booleans, Join and Cap, and follow-up edits), not
arbitrary scripts or commands. **Review** asks for approval of each batch; **Build** is a local
opt-in that does not grant access to other files. Each batch is one Undo step.

The external MCP server is started with `narwhal-automation --mcp-launch --read-only` or
`--modeling`. It starts one new, visible app per launch and cannot attach to a running one.
`--read-only` exposes read tools only (listed in the
[tool catalog](../native/automation_core/src/catalog.rs)); `--modeling` adds reviewed modelling
and locally approved export. It is not available on Windows yet.

## Report a bug

![Narwhal 3D bug report](images/bugreport.png)

Open the **Bug Report** tab in the right dock, choose a category and describe what happened. The
report and any attachments you select are saved locally, a sanitized copy goes to the clipboard,
and a prefilled GitHub issue opens for you to review. Nothing is submitted or uploaded
automatically.

## License and third-party software

Narwhal 3D project code is licensed under **GPL-3.0-or-later**. Packages also contain separately
licensed open-source components, including openNURBS and Open CASCADE Technology; see
`THIRD_PARTY_NOTICES` and `licenses/`.

Narwhal 3D is an independent project and is not affiliated with the vendors of the supported file
formats or third-party libraries.
