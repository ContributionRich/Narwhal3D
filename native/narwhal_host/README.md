# narwhal-host

The native (winit + wgpu) Narwhal3D host. Build and test instructions live in
`docs/NATIVE_STARTUP.md`.

## Licence notes for crates not yet in the release list

`licenses/Native-Rust-Dependencies.txt` lists what ships today. The host is not
in a release yet, so the third-party crates it adds (with the `dialogs` and
`exact` features) are recorded here and move to the release list when the host
ships. Generated with
`cargo tree -e normal --features dialogs,exact --prefix none -f '{p} {l}'`,
minus every crate the release list already names. Every licence is permissive
(MIT, Apache-2.0, BSD-2/3-Clause, Zlib).

| crate | version | licence |
|---|---|---|
| ab_glyph_rasterizer | 0.1.10 | Apache-2.0 |
| ab_glyph | 0.2.32 | Apache-2.0 |
| allocator-api2 | 0.2.21 | MIT OR Apache-2.0 |
| alloc-no-stdlib | 3.0.0 | BSD-3-Clause |
| arrayref | 0.3.9 | BSD-2-Clause |
| ash | 0.38.0+1.3.281 | MIT OR Apache-2.0 |
| brotli-decompressor | 6.4.2 | BSD-3-Clause/MIT |
| core_maths | 0.1.1 | MIT |
| cosmic-text | 0.19.0 | MIT OR Apache-2.0 |
| etagere | 0.3.1 | MIT OR Apache-2.0 |
| glyphon | 0.12.0 | MIT OR Apache-2.0 OR Zlib |
| gpu-allocator | 0.28.0 | MIT OR Apache-2.0 |
| khronos-egl | 6.0.0 | MIT/Apache-2.0 |
| ordered-float | 5.5.0 | MIT |
| owned_ttf_parser | 0.25.1 | Apache-2.0 |
| presser | 0.3.1 | MIT OR Apache-2.0 |
| rangemap | 1.9.0 | MIT/Apache-2.0 |
| rfd | 0.18.0 | MIT |
| sctk-adwaita | 0.10.1 | MIT |
| spirv | 0.4.0+sdk-1.4.341.0 | Apache-2.0 |
| strict-num | 0.1.1 | MIT |
| swash | 0.2.11 | Apache-2.0 OR MIT |
| sys-locale | 0.3.2 | MIT OR Apache-2.0 |
| tiny-skia-path | 0.11.4 | BSD-3-Clause |
| tiny-skia | 0.11.4 | BSD-3-Clause |
| unicode-bidi | 0.3.18 | MIT OR Apache-2.0 |
| unicode-linebreak | 0.1.5 | Apache-2.0 |
| unicode-script | 0.5.9 | MIT OR Apache-2.0 |
| wuff | 0.2.10 | MIT |
| yazi | 0.2.2 | Apache-2.0 OR MIT |
| zeno | 0.3.3 | Apache-2.0 OR MIT |

`rfd` (native Open/Save dialogs) is built with `default-features = false` and
`xdg-portal` only, so on Linux it talks to the desktop portal over D-Bus and
links no GTK. The in-tree crates (`narwhal-host-chrome`, `narwhal-host-document`,
`narwhal-host-automation`, `narwhal-automation` and the other `native/` crates)
are this project's own code under the repository licence.

## THIRD_PARTY_NOTICES entries for the Windows build

The Windows (x86_64-pc-windows-gnu) cross build of the openNURBS glue
(`scripts/build_opennurbs_cross.sh`) links the C++ runtime statically. When the
Windows host ships, THIRD_PARTY_NOTICES needs:

- **libstdc++ and libgcc (GCC runtime)**: GPL-3.0 with the GCC Runtime Library
  Exception 3.1. The exception permits distributing the statically linked
  runtime under our own terms; include the exception text.
- **mingw-w64 runtime (CRT, winpthreads)**: mingw-w64 is under the ZPL-2.1 and
  MIT-style permissive licences, with public-domain headers. winpthreads is
  MIT/BSD-style. Include the `COPYING.MinGW-w64-runtime` text shipped with the
  toolchain.
