# T24 checkpoint — source-built development ELF closure

**The bundler/tool checkpoint is green. Broader native-runtime qualification is
BLOCKED by geometry validation outside this crate's write set.** This is not a
release or full native-host qualification, and is not the old rewritten T23
bundle relabelled as link-time qualification.

## Sources and artifacts

- Production source in the isolated clone: `a16bb3aff195a5866fcce8eb1b7666fa7f538132`,
  followed by T23 tool commit `fc5e5f871e72a532082d2a7aa0c56ce24adc0057` and only
  the T24 bundler changes. No production source was edited. Not latest Main head.
- OCCT: official V8_0_1 source commit
  `b8f597c677811d1f9f4d8a97f5ae2825c0353a42`, clean on inspection. Private CMake
  build with minimal required-toolkit closure, 4,634 C++ translation-unit rules.
  Compilation completed in bounded capped-slice runs, four compiler jobs,
  MemoryMax=6G. No shared build outputs were written.
- All 26 packaged OCCT DSOs came from this source build. FreeImage/Freetype/Xlib/
  OpenGL/TBB/VTK options were disabled. Standard source-built SONAMEs replaced the
  wheel's hashed names; no SONAME or ELF was rewritten for the default bundle.
- Host and geometry core were rebuilt offline/locked from the clone using
  final-target origin RUNPATH and RELRO/NOW link flags. Host debug information
  was stripped at link time, not by the custom rewriter.
- Private artifact: `artifacts/t24/linux-x86_64/`; immutable copied inputs in its
  `.inputs` sibling. Earlier candidates and logs are separate and are not the
  final qualification artifact.
- Generic `INPUTS.tsv` conservatively says source revision UNVERIFIED; its hashes
  identify bytes, not a claimed latest source revision. Local `owned/SOURCE.txt`,
  `owned/BUILD-COMMANDS.txt`, `owned/LINKED-SHA256.tsv`, CMake cache and build logs
  supply the inspected association. This is not a complete compiler/sysroot,
  static-SDK/archive or supply-chain reproducibility attestation.

Final bytes:

| Item | SHA-256 |
|---|---|
| `SHA256SUMS.tsv` | `deb588edac94bab8db6829d04fed0c35e325c3720467fbc51d1aca3112ed0ecc` |
| `bin/narwhal-host` | `d46a40e53d867d01e21b2d4908c8e85cb7563bac7657dd2ed02a009094a952b2` |
| `lib/libnarwhal_geometry_core.so` | `caae38721661f609be2efb32f118b6c69134b7863fa9d4b0d942e98074405c1f` |

## Measured size and dependency proof

| Artifact | T23 wheel/rewrite candidate | T24 native default |
|---|---:|---:|
| Whole bundle file bytes | 751,894,034 | 181,218,070 |
| Host executable bytes | 512,680,272 | 103,968,728 |
| ELF count | 60 | 31 |
| Custom-rewritten ELFs | yes | **0** |
| Unreachable DSOs in admitted ELF closure | 0 | 0 |

Total reduction: **570,675,964 bytes (75.9%)**. The host debug-info removal is a
large part of this; do not describe all savings as DSO pruning or deleted app
features. The source-built dependency graph eliminates the repaired font/image
chain and its padding. Both old and new closure graphs have zero unreachable
DSOs, so deleting a library still named by DT_NEEDED would be wrong.

Top 15 DSOs in the final native bundle (bytes, not MiB):

| DSO | Bytes | Reachable from |
|---|---:|---|
| `libTKDESTEP.so.8.0` | 10,107,400 | geometry core |
| `libTKGeomBase.so.8.0` | 6,257,296 | host |
| `libTKGeomAlgo.so.8.0` | 6,138,256 | host |
| `libTKBool.so.8.0` | 4,835,792 | geometry core |
| `libTKV3d.so.8.0` | 3,873,192 | TKDESTEP |
| `libTKTopAlgo.so.8.0` | 3,762,568 | host |
| `libTKShHealing.so.8.0` | 3,139,976 | TKMesh |
| `libTKBO.so.8.0` | 3,099,008 | geometry core |
| `libTKBRep.so.8.0` | 2,963,872 | host |
| `libstdc++.so.6` | 2,885,072 | host |
| `libTKFillet.so.8.0` | 2,873,800 | geometry core |
| `libTKXSBase.so.8.0` | 2,570,712 | geometry core |
| `libTKMath.so.8.0` | 2,484,608 | host |
| `libTKLCAF.so.8.0` | 2,255,232 | TKDESTEP |
| `libnarwhal_geometry_core.so` | 2,050,296 | explicit exact-runtime root |

`SIZES-AND-NEEDED.tsv` records every direct edge, the top 15 table, and COUNT=0
unreachable candidates. All 15 are necessary in this link graph. TKV3d, for
example, remains reachable through STEP even with OCCT drawing modules not
explicitly selected; it was not dropped on intuition.

29 non-OCCT libraries in the old bundle are absent from the new ELF closure:
the 24 wheel-repaired FreeImage/Freetype/fontconfig/OpenEXR and image-codec
libraries, plus X11/Xau/xcb/expat/zlib. They are not silently deleted from an
unchanged wheel graph: the native build no longer has those DT_NEEDED paths,
and the checker succeeds without them. This is an ELF-closure result, **not** a
claim that a GUI platform never dlopens window libraries. Those remain explicit
host platform boundaries and need separate qualification.

## Green scoped witnesses

- Bundler unit suite: **13 passed**, fmt check and clippy `-D warnings` passed.
- Three source mutations witnessed assertion RED, then restored to 13 GREEN:
  permit implicit rewriting; pass native version aliases through unchanged;
  incorrectly mark every DSO as a graph root (hiding an unused candidate).
- Real native build initially hit the existing geometry discovery's version-alias
  ambiguity. The private hash-checked linker view resolved it without production
  changes. Both owned ELFs passed actual RUNPATH and dynamic-in-RELRO checks.
- Default wheel rewrite attempt refused; explicit third-party-only fallback
  admitted a separate dev candidate. This is not the final native qualification.
- Final default bundle: **31 ELFs, all input bytes unchanged, zero rewriter use**.
  Exact DSOs have per-file origin RUNPATH; the unchanged C++/GCC pair uses only the
  documented executable-context exception. Root clean-loader paths were checked.
- `env -i` runs the packaged checker and real host argument-parser refusal.
- Final relocated copy with spaces: GREEN. Missing geometry core: checker RED
  **and actual clean loader RED**. Restore: GREEN. Missing transitive native
  `libTKService.so.8.0`: both RED; restore: GREEN. Scratch copy removed.

Private logs live under `artifacts/t24/`, including `bundle-final.log`,
`witness-final.log`, `tool-tests-final.log`, `mutation-{policy,aliases,closure}.log`,
`owned-native-build*.log`, and the bounded `occt-subset-build*.log` files.

## Qualification blockers — do not hide them

The unmodified geometry crate was additionally tested against the new source-built
OCCT libraries (not just the loader):

1. First broad invocation: library suite **196 passed, 2 ignored**. The subsequent
   `detmath_lint::no_direct_platform_math_calls` integration test failed on
   existing `.sin_cos()` calls in `src/part_transform.rs` at lines 236/259/304.
2. Repeated `cargo test --lib`: **195 passed, 1 failed, 2 ignored**. Existing
   `recipe_batch::tests::shared_state::safe_operations_write_no_occt_global`
   failed because its unsettled child did not print `protected` in that run.
   A direct child probe subsequently printed `protected` and faulted as that
   negative witness intends. The intermittent failure's root cause is **not
   established**; it must not be labelled a harmless baseline failure or a proven
   production defect from these observations alone.

No geometry source or test was edited, no assertion weakened, no ignore added,
and neither failure is converted into a green claim. The new native source
runtime needs geometry/test ownership to resolve this before broader admission.
`native-geometry-tests.log`, `native-geometry-lib-final.log` and
`shared-state-child.log` retain the evidence. The source-based analytic topology,
cap/volume, display and replay tests passed in those runs, but that does not erase
the failing safety witness or replace final-app/archive qualification.

Host glibc/GPU/window/data, old-distribution ABI, licences/notices, full host
render/save/reopen and the full gate remain unqualified. The input ABI floor is
still GLIBC_2.44 and CXXABI_1.3.15. No release, GUI, push or T21 result is claimed.
No Python was added; tracked Python bytes stay 16,417,508 (net zero for T24).
