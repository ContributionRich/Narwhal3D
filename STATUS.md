# Narwhal 3D project status

Narwhal 3D is an early prerelease. Version 0.5 is the first release of the fully native application, written in Rust. This page records what works and what remains incomplete, so that visible UI does not imply unsupported behavior. Save important work often and verify manufacturing output.

## Platforms

| Platform | State |
|---|---|
| Linux x86_64 (AppImage) | primary platform; needs GLIBC 2.35 or newer |
| Windows x86_64 (installer and portable ZIP) | cross-built on Linux; unsigned; less tested than Linux |
| macOS arm64 and x86_64 | experimental; cross-built on Linux, not tried on a real Mac |

Each release's checks are described in [the release procedure](packaging/RELEASING.md). Downloads are on the [releases page](https://github.com/ContributionRich/Narwhal3D/releases).

## What works

- Four model viewports with a command line (prompts, options, typed coordinates, autocomplete), menus, toolbars, object snaps, Gumball, layers, properties and one Undo/Redo history.
- Exact curves, surfaces and solids: primitives, extrusion, revolve, loft, sweeps, pipe, booleans, edge fillets and chamfers, exact Join and planar Cap.
- Curve, surface, transform, selection and analysis commands, plus mesh primitives and mesh clean-up tools. See [the changelog](CHANGELOG.md).
- Blocks, text, leaders, dimensions and hatches, each with limits (see [gaps](docs/gaps.md)).
- Open, save, AutoSave with crash recovery, Library, printing and [file interchange](docs/technical-reference.md#supported-interchange).
- AI Assistant and, on Linux, an MCP server with reviewed, typed modelling batches.

## Command completeness

Narwhal is **not at full parity with established NURBS CAD workflows**. A command that runs does not necessarily have every option or selection route, and unavailable menu and toolbar entries say "Not implemented". Examples of what is missing: `Twist`, `Patch`, SubD modelling, paper layouts and detail views, materials, lights and rendering output, and many less common options. The [gap inventory](docs/gaps.md) is the detailed list, and the issue tracker holds bounded work; fully specified tasks carry the [`agent-ready`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3Aagent-ready) label.

Unsupported behavior must be reported explicitly. Narwhal never silently runs a different command or substitutes faceted manufacturing geometry.

## Viewport display modes

Wireframe, Shaded, Rendered, Ghosted, X-Ray, Technical, Artistic, Pen and Monochrome are available from the viewport-title menu, the Display tab and `SetDisplayMode`; `Ctrl+Alt+W`, `S`, `R`, `G` and `X` switch the most used ones. Arctic and Raytraced are refused as not implemented. Rendered mode is not a photorealistic renderer.

## Geometry and interchange limits

- Viewport tessellation is display only and never becomes document or manufacturing geometry.
- `.narwhal` is the native project format and keeps exact solids. Use STEP to exchange exact solids with other software.
- A `.3dm` file cannot hold every exact multi-face solid; the application says so when it cannot store one exactly.
- IGES can be exported but not imported.
- CorelDRAW import and export cover a version 15 curve subset.
- PDF and Adobe Illustrator import bring in vector paths, not text.
- PDF reference pictures (first page only) are available on Linux.
- The external MCP server is not available on Windows.
- Packages are not code-signed.
