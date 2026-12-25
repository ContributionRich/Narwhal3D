# Packaging notices

## Runtime provenance

A published Linux x86_64 AppImage contains the native modeling host (`narwhal-host`, exact + dialogs build) with its geometry core and the patched OCCT toolkits under `usr/lib/narwhal3d/runtime/linux-x86_64/`; the manifest binds the host's SHA-256 and build-features marker. No other application runtime and no interpreter is packaged.

Every AppImage must contain the project-level `LICENSE`, `THIRD_PARTY_NOTICES`, and complete `licenses/` directory under `usr/lib/narwhal3d/`. Verification specifically requires the GPL-3.0-or-later, LGPL-2.1-or-later, OCCT exception, openNURBS and AppImage MIT texts as regular files.

The pinned appimagetool 1.9.1 executable and type2 runtime tag `20251108` are release build inputs. Their exact URLs and SHA-256 digests are locked. Assembly supplies the runtime through `--runtime-file` so appimagetool performs no mutable continuous-runtime download. The runtime is embedded by appimagetool; its MIT notice is carried as `licenses/AppImage-MIT.txt`.

**C/C++ runtime libraries (Linux):** the AppImage ships unmodified conda-forge builds of libstdc++/libgcc_s/libatomic (GCC 16.2.0, GPL-3.0 with the GCC Runtime Library Exception 3.1), zlib 1.3.2 (Zlib), expat 2.11.0 (MIT), libuuid 2.42.4 (BSD-3-Clause) and ncurses 6.6 (X11-style) under `usr/lib/narwhal3d/lib`, pinned by archive and per-library SHA-256 in `packaging/linux-runtime-libs.lock.json` (glibc 2.17 sysroot). License texts: `licenses/Runtime-Libraries-NOTICE.txt`.

## Deliberate exclusions

- **openNURBS exact-save helper:** the Linux AppImage includes Narwhal's ONBREP helper at `narwhal3d/kernel/bin/brep_writer-linux-x86_64`, statically linked with openNURBS revision `eb92af3ba1806b0a34a99aba0d3bda83e3d46083` and built by `scripts/build_brep_writer_source.sh` in the pinned manylinux container. The project owner decided on 2026-11-02 to redistribute it; its license text ships as `licenses/openNURBS-LICENSE.txt`. Assembly takes the helper as a separate, protocol-checked input (`--exact-save-helper-dir`): the source package's `narwhal3d/kernel/bin/` must stay empty, and `launch/build_brep_writer.sh` and `narwhal3d/kernel/brep_writer.cpp` remain forbidden. Verification accepts only that one helper below `kernel/bin/`, bound to its manifest hash. The Windows portable EXE (0.4.10 onward) also includes the exact-save helper as `narwhal3d/kernel/bin/brep_writer-win32-amd64.exe`, built by `scripts/build_brep_writer_windows.ps1` against the same pinned openNURBS revision, with its license text at `licenses/openNURBS-LICENSE.txt`.
- **Optional converter support:** the excluded private `narwhal3d/cdr_reader.py` and `narwhal3d/cdr_writer.py` remain forbidden. Public CDR commands use a locally installed TraceDraw CLI, but the 0.4.0 AppImage does not download or bundle that executable. A future bundle may include TraceDraw only after an immutable release or reproducible pinned source build, license, and platform hashes are reviewed and locked. PDF/AI vector import needs no external tool (native `pdf_import.rs`); LibreOffice remains an optional external tool. Linux PDF reference Pictures now use the separately pinned bundled Poppler payload described below; this does not add a general-purpose converter or qualify Windows PDF.

No excluded component may be inferred to be present merely because the launcher can detect an independently installed copy.

## Linux PDF reference Pictures

`linux-pdf.lock.json` pins the signed AlmaLinux8.10 Poppler20.11.0-14.el8_10 utilities, their native dependency closure, character maps, DejaVu Sans and all shipped files. Assembly requires `--pdf-renderer-dir` and delegates source/license/hash/ELF admission to Rust; extraction verification repeats it. The standard GLIBC2.35 ceiling is unchanged.

The PDF helper selects its sibling `pdfinfo`/`pdftoppm`, `pdf-libs/` and `pdf-data/` from the running executable's identity, never PATH or CWD. Missing/linked/writable bundle inputs fail by name. The Linux helper's `$ORIGIN/pdf-libs` RUNPATH also resolves its own unwind dependency after the native supervisor clears worker environments. `/usr/bin` is available only via the explicit `--developer-system-poppler` CLI option; application calls do not opt in.

GPL corresponding source is included offline in the payload's `pdf-source/` as the exact distro source RPMs (upstream sources, patches, spec/build recipes), with companion notices in `pdf-licenses/` and `licenses/PDF-Poppler-NOTICE.txt`. The HTTPS vault URLs are additional retrieval locations, not our sole source offer. Preserve the complete pinned payload; dropping source/notices is a release-verification failure. These source RPMs add about200MiB before AppImage compression.

The Rust `native/picture_pdf/examples/qualify_package.rs` runner accepts a package bin directory, public two-page fixture, new artifact directory and compiled `containment_probe` example. It runs actual Poppler under the native supervisor in bwrap with only host glibc/loader files visible, exercises the explicit system route as RED then restores GREEN, and separately proves renderer inheritance of CPU/address/file/descriptor limits, no-new-privileges and socket denial. The separate Rust source-tools `qualify_pdf_bundle` example mutates native, data, license and corresponding-source inputs and checks stage/verify/overwrite refusal. These must be repeated on final extracted AppImage bytes; a staged fixture is not final-asset acceptance. Windows PDF remains unsupported/unqualified.
