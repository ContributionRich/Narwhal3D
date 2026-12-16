# Narwhal document core

`narwhal-document-core` is a dependency-free Rust executable for creating, validating,
examining, and extracting the built-in `.narwhal` document container. The packaged
executable has no external language runtime requirement. Version 1 stores members
without compression.

The crate is licensed under `GPL-3.0-or-later`.

## Command-line protocol

```text
narwhal-document-core --version
narwhal-document-core pack <staging-dir> <target-file>
narwhal-document-core unpack <source-file> <output-dir>
narwhal-document-core inspect <source-file>
```

`--version` writes exactly:

```text
narwhal-document-core 1
```

`pack` recursively includes regular files and rejects symbolic links, sockets, devices,
and every other special file. Members are opened without following links and those open
handles are retained for hashing and payload copying; member paths are never reopened for
content. Linux directory traversal uses pinned directory handles. File and directory
identities are checked before and after copying, so replacement, symlink-swap, and source
mutation races fail closed. The resulting table and payloads are ordered by canonical
member path, so identical staging content produces identical bytes. The destination is
written to a uniquely named sibling temporary file, synchronized, and atomically renamed
over the destination. A failed pack removes its temporary file and leaves an existing
destination intact.

`unpack` requires that the output path **does not exist** and that its parent is an
existing real directory. This is intentionally different from accepting an existing empty
directory: a complete tree cannot be atomically published into such a directory on every
supported platform. The command validates the entire container, extracts and synchronizes
all members in a unique sibling temporary directory, then performs one no-replace atomic
directory rename to the requested output path. It never publishes individual members. If
validation, extraction, or publication fails, the temporary tree is removed and the tool
does not create the requested output path. It never interprets a member path as an absolute
or parent-relative filesystem path.

`inspect` performs the same complete validation as `unpack`, then writes one line per
member in table order:

```text
<lowercase-sha256>\t<decimal-size>\t<canonical-path>
```

Invalid input and I/O failures produce a diagnostic on standard error and exit status 1.
Invalid command syntax produces exit status 2.

## Version 1 binary layout

All integers are unsigned and little-endian. There is no alignment padding.

### Fixed 32-byte header

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | Magic bytes `4e 41 52 57 48 41 4c 00` (`NARWHAL\0`) |
| 8 | 4 | Format version, exactly `1` |
| 12 | 4 | Entry count |
| 16 | 8 | Total byte size of the entry table |
| 24 | 8 | Total byte size of the payload area |

The entry table begins at byte 32. It contains exactly `entry_count` records with this
variable-length layout:

| Size | Field |
|---:|---|
| 4 | UTF-8 path byte length |
| path length | Canonical UTF-8 member path |
| 8 | Absolute byte offset of the member payload from the start of the container |
| 8 | Member payload size |
| 32 | SHA-256 of the exact member payload bytes |

The payload area begins at `32 + table_size`. Payloads are concatenated without gaps in
the same sorted order as their records. The first payload offset must equal the payload
area start; every later offset must equal the end of the preceding payload; the final end
must equal the container length. Extra table bytes, payload gaps, overlaps, reordered
ranges, and trailing bytes are invalid.

## Canonical member paths and required members

A canonical member path:

- is valid UTF-8 and between 1 and 1024 bytes;
- is relative and uses `/` separators only;
- has no empty, `.` or `..` component;
- has no colon (including Windows alternate-data-stream syntax), backslash, or NUL;
- is not Unix-absolute or Windows drive-qualified; and
- appears in strictly increasing byte order with no duplicate.

The encoded path-length field and the canonical path are both bounded to 1024 bytes before
allocation or filesystem use.

Every container has exactly one root `manifest.json` and exactly one root `document.3dm`.
Exact master BREP members are allowed only as
`masters/<lowercase-uuid>.brep`, where the UUID has the `8-4-4-4-12` lowercase hexadecimal
shape. Nothing else may be stored below `masters/`, and a `.brep` member may not appear
elsewhere.

## Resource and validation limits

Version 1 enforces these inclusive ceilings:

- 10,000 members;
- 1024-byte encoded and canonical path;
- 512 MiB per member;
- 4 GiB total payload and 4 GiB total container.

Lengths, offsets, table sizes, payload sums, range ends, allocation sizes, and platform
`usize` conversions are checked before use. SHA-256 is implemented within this crate and
covered by published standard vectors, including empty input, `abc`, a multi-block vector,
and one million `a` bytes.

## Build and test

The toolchain is pinned by `rust-toolchain.toml`:

```text
cargo build --release --locked
cargo test --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
```

The Cargo manifest has no dependencies. Linux builds omit the linker build ID and Windows
GNU builds disable PE timestamp insertion for deterministic packaged artifacts. Build
output remains under the ignored local `target/` directory; this source tree does not
contain packaged binaries.


## Display-proxy compatibility capability

The container protocol remains version 1. `--capabilities` additionally advertises
`display-proxy-equivalence-v1`; `compare-display-proxies saved.bin canonical.bin` compares
whole oriented display surfaces and returns `equal` or `different`. Inputs have an eight-byte
`NWPX0001` header, a little-endian u64 triangle count, and nine little-endian f64 coordinates
per triangle. Size is exact, finite coordinates are required, and one million triangles is
the maximum. The comparison ignores face numbering and diagonals internal to coplanar
patches, not missing faces, changed curved facets, winding or duplicate triangles.

This is DISPLAY validation only. Exact manufacturing masters retain independent hashes,
recipes and kernel validation. The fixed legacy float32 rounding budget is never applied
to those masters. See `docs/technical-reference.md` for the permanent reader contract.

## File-preview capability

`--capabilities` also advertises `file-preview-v1`:

```text
narwhal-document-core thumbnail <file.3dm|file.narwhal> <output.png> <size>
narwhal-document-core embed-preview <document.3dm> <capture.png>
```

A `.3dm` archive keeps its file-explorer preview in the openNURBS properties table
(`TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE`: a BITMAPINFOHEADER and a compressed DIB). A
`.narwhal` project keeps the same record inside its `document.3dm` member, so the container
format and its member set are unchanged and older readers still open new projects.

`thumbnail` reads only the archive header, the properties table and (for a project) the
container entry table, never the geometry, and writes a PNG no larger than `size` (1..=1024)
pixels; it exits 1 when the file has no preview. It is the freedesktop thumbnailer that
`narwhal3d.sh --install` registers (`launch/narwhal3d.thumbnailer.in`) and `--uninstall`
removes. `embed-preview` scales a PNG capture to at most 256 pixels and rewrites the archive
atomically with that preview record, replacing any earlier one; it refuses archives whose
structure or end mark it does not fully recognise and leaves them untouched. Previews are
display-only: they never contribute to geometry, recipes or exactness checks.

`file-preview-prepare-v1` adds the form the running app uses after a Save has finished:

```text
narwhal-document-core prepare-preview <file.3dm|file.narwhal> <image.png> tile|capture <output>
```

It only reads the document and writes a complete, synchronized copy with that preview to the
new file `output`; a project's members are verified against their checksums and everything but
`document.3dm` is carried over unchanged. The app swaps it in with one rename, and only if the
saved file is still exactly the one it saved. Prepared files over an hour old that a crashed
process left beside the same document are removed.

The compression helpers (`zlib.rs`, `png.rs`) are bounded and local to keep the crate
dependency-free. The reference preview records in `tests/support/mod.rs` were cut from
archives the openNURBS writer itself produced (`tests/support/opennurbs_preview_probe.cpp`),
and that probe's reader accepts this crate's rewritten archives with no CRC or critical
errors.

## Custom-unit capability

`--capabilities` also advertises `custom-units-v1`:

```text
narwhal-document-core read-units <document.3dm> [metadata]
narwhal-document-core write-units <document.3dm> <meters-per-unit> <name>
```

rhino3dm can put a document in custom units but has no setter or getter for the unit's scale
and name. `write-units` completes the archive's units record
(`TCODE_SETTINGS_UNITSANDTOLS`: meters per unit, then the UTF-16 name) in a file that is
already in custom units, rewriting it atomically like `embed-preview`; every other byte is kept
apart from the end mark. `read-units` prints that unit as one ASCII line of JSON, or `null` when
the caller should keep the unit it has stored in document metadata. `metadata` says there is
one: then the writer's defaults (its `custom units` stand-in name, one meter) count as unset, which is how files saved
before these fields were written keep their scale.

### Windows (design, not implemented)

Explorer thumbnails will come from an in-process `IThumbnailProvider` COM server (a small
Rust `cdylib`, registered per-user under `HKCU\Software\Classes` for `.narwhal` and, only
when the user chooses Narwhal as the `.3dm` handler, `.3dm`). `IInitializeWithStream`
supplies an `IStream`; the provider reads it through the same bounded `preview` module (an
`IStream`-backed reader in place of `File`), scales with `preview::fit` to the requested
`cx`, and returns a 32-bit top-down `HBITMAP` with `WTSAT_RGB`. It must never execute other
code, never write, and must fail with `E_FAIL` on any parse error so Explorer shows the
default icon. The portable installer registers and unregisters it symmetrically; the
Recent grid of the welcome window already uses the same reader on every platform.
