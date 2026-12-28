# .3dm reader fuzz reproducers (#1267)

Damaged files that crashed the native .3dm reader, blocked it, or were opened with data missing.
`tests/fuzz_regressions.rs` opens each file here in a child process with 1 GiB and with 4 GiB of
address space, and requires a refusal within 3 s. `native/narwhal_host/tests/damaged_files.rs`
does the same for the display reader, which opens `embedded-file-count.3dm` because embedded
files are not used there. A new file in this folder needs no test code.

Most files come from `examples/fuzz_3dm.rs`; the two index files are fixtures with one changed
index and a recomputed checksum. Dates in the files are set to 1970.

| file | defect | fix |
|---|---|---|
| `seek-past-end-chunk-length-*.3dm` | a damaged chunk length was skipped in 2 GiB steps over a distance of up to 2^63 | `native/narwhal_host/cpp/bounded_read.h` |
| `brep-surface-count.3dm` | crash: the surface array was sized with a damaged count, and the failed allocation was written to | `01-read-bounds.patch` |
| `brep-trim-count.3dm` | more than 10 s and 4 GiB: trims were constructed for a damaged count | `01-read-bounds.patch` |
| `curve-dimension.3dm` | crash: a line curve with dimension 2^28, for which the bounding box code allocates `2 * dimension` numbers | `01-read-bounds.patch` |
| `embedded-file-count.3dm` | no end in sight: up to 2^31 embedded files were added to the model, none of them in the file | `01-read-bounds.patch` |
| `brep-curve-index.3dm` | opened: a brep edge with a curve index outside the curve array | `02-brep-indices.patch` |
| `mesh-face-index.3dm` | opened: a mesh face with a vertex index outside the vertex array | `03-mesh-indices.patch` |

The patches are in `rhino3dm_patches/reader`. Two defects have generated files in the tests
instead of files here: nested objects and nested XML overflowed the stack
(`04-nesting-depth.patch`). A file with an unreadable table record was opened without that record
and without the rest of the table (`05-damaged-tables.patch`); the two index files are the
test for it.
