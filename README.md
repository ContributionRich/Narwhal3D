<p align="center"><img src="artwork/Logo/narwhal_g2_logo.png" width="128" height="128" alt="Narwhal 3D logo"></p>

<h1 align="center">Narwhal 3D</h1>

<p align="center"><strong>Free, open-source CAD for real, manufacturable objects.</strong><br>
Exact curves, surfaces and solids on the OpenCASCADE kernel, in a native Rust app.</p>

<p align="center">
  <a href="https://github.com/ContributionRich/Narwhal3D/releases/latest"><b>Download v0.5</b></a> ·
  <a href="CHANGELOG.md">What's new</a> ·
  <a href="STATUS.md">Status</a> ·
  <a href="ROADMAP.md">Roadmap</a> ·
  <a href="CONTRIBUTING.md">Contribute</a>
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue"></a>
  <img alt="Platforms: Linux, Windows, macOS (experimental)" src="https://img.shields.io/badge/platforms-Linux%20%7C%20Windows%20%7C%20macOS%20(experimental)-lightgrey">
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-orange">
</p>

![Narwhal 3D: a filleted mounting plate with a bored boss and four bolt holes, in four views](docs/images/v05-shaded.png)

## Why Narwhal

Narwhal is a command-line driven 3D modeller for people who build physical things.
A cylinder is three exact faces (two planar discs and one cylindrical surface), not a
pile of triangles. Triangles are used only to draw the viewport; what you save,
measure, boolean and export is the exact geometry.

- **Exact geometry.** NURBS curves and surfaces and B-rep solids on OpenCASCADE.
  A circle is a true rational curve; booleans and fillets keep cylinders, spheres and
  tori analytic and solids airtight.
- **Solids that stay exact through editing.** Boolean union, difference and
  intersection, edge fillets and chamfers, extrusions, lofts, sweeps, pipes and
  revolves produce analytic faces, and each solid records how it was built so it
  survives save and reopen exactly.
- **Type or click.** Every tool is a named command with options on the command line,
  plus menus, toolbars, object snaps and an on-screen gumball for move, rotate and scale.
- **Four views at once**, with shaded, wireframe, ghosted, X-ray, rendered,
  technical, pen and artistic display modes.
- **A native app.** The host is written in Rust (winit + wgpu).
- **AI-ready.** An in-app AI Assistant and an MCP server can inspect the model and
  run reviewed, typed modelling batches, each one approved and one Undo step.
- **Honest about limits.** Something that is not implemented says so; it never
  silently approximates.

<table>
  <tr><td><img src="docs/images/v05-rendered.png" alt="Rendered display mode"></td><td><img src="docs/images/v05-technical.png" alt="Technical display mode"></td></tr>
  <tr><td align="center">Rendered display</td><td align="center">Technical display</td></tr>
</table>

## File formats

| Format | Open / Import | Export |
|---|:---:|:---:|
| `.narwhal` (native project, exact) | ✓ | ✓ (Save) |
| STEP (`.step`, `.stp`) | ✓ | ✓ |
| IGES (`.igs`, `.iges`) | | ✓ |
| 3DM (`.3dm`) | ✓ | ✓ |
| STL | ✓ | ✓ |
| Wavefront OBJ | ✓ | ✓ |
| DXF | ✓ | ✓ |
| SVG | ✓ | ✓ |
| CorelDRAW (`.cdr`) | ✓ ² | ✓ ² |
| PDF / Adobe Illustrator (`.pdf`, `.ai`) | ✓ ¹ | ✓ |

STEP is the recommended format for exchanging exact solids. ¹ Vector paths; text is not
imported. ² Version 15 curve subset. SVG, PDF, AI and CDR export curves. See
[the format details](docs/technical-reference.md#supported-interchange).

## Download and install

Get the files from the [latest release](https://github.com/ContributionRich/Narwhal3D/releases/latest)
and compare each download with its published `.sha256` checksum.

**Linux (x86_64)**: download the AppImage, make it executable and run it:

```bash
chmod +x Narwhal_3D-*-x86_64.AppImage
./Narwhal_3D-*-x86_64.AppImage
```

**Windows (x86_64)**: run the `Setup.exe` installer, or extract the portable ZIP and run
`Narwhal3D.cmd`. The builds are unsigned, so SmartScreen may ask you to choose
**More info → Run anyway**. See [Windows notes](docs/windows-build.md).

**macOS (experimental)**: an experimental build may be attached to the release.
It is unsigned and less tested than Linux and Windows. See [macOS notes](docs/macos-build.md).

Narwhal is an early preview. Save often, and check dimensions and exported geometry
before manufacturing. [What works and what is missing →](docs/gaps.md)

### Your first model

1. Type `Circle` and pick a centre and radius in the Top view.
2. With the circle selected, run `ExtrudeCrv` and type a distance.
3. Run `FilletEdge` and pick an edge to round it.
4. Drag the gumball handles to move, rotate or scale the result.
5. Save as `.narwhal`, or export STEP for a machine shop.

## Build from source

Linux x86_64 with Bash, Git, a C/C++ toolchain, CMake, Ninja and
[rustup](https://rustup.rs):

```bash
git clone https://github.com/ContributionRich/Narwhal3D.git
cd Narwhal3D
rustup toolchain install 1.95.0 --component rustfmt,clippy
./scripts/setup_dev_native.sh      # Rust cores, patched OCCT kernel, native host
./narwhal3d.sh                     # launch
./scripts/setup_dev_native.sh --gate   # components the tests need
./run_tests.sh                     # test suites
```

Windows and macOS packages are cross-built; see [windows-build.md](docs/windows-build.md)
and [macos-build.md](docs/macos-build.md). More detail is in the
[technical reference](docs/technical-reference.md).

## Contributing

Bug reports, testing, documentation and code are all welcome.

- **Found a bug?** Use the **Bug Report** tab in the app, or
  [open an issue](https://github.com/ContributionRich/Narwhal3D/issues/new/choose).
- **Want to code?** Pick an issue labelled
  [`agent-ready`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3Aagent-ready):
  each one is fully specified, so you or an AI coding assistant can claim it and
  work autonomously. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the
  [AI contributor guide](docs/contributing-with-ai.md).
- **The rules in short:** new code is Rust in `native/`, every change has a test you
  have seen fail, and geometry stays exact.

## Community

Chat with users and contributors on the [Narwhal3D Discord](https://discord.gg/s56nPPXC5).

## Roadmap

Next up: completing the most-used commands, deeper exact modelling, mesh and drafting
tools, interchange and print assurance, and maturing the Windows and macOS builds.
See [ROADMAP.md](ROADMAP.md) for the phases and [STATUS.md](STATUS.md) for today's state.

## License

Narwhal 3D is free software under [GPL-3.0-or-later](LICENSE). It builds on
open-source projects including Open CASCADE; see [third-party notices](THIRD_PARTY_NOTICES).
Narwhal 3D is an independent project.
