# .3dm reader fuzz reproducers (#1267)

Found by `examples/fuzz_3dm.rs` (seeded byte mutations of `testing::write_fixture`, each
opened in a child process limited to 4 GiB of address space and 10 s).

- `seek-past-end-chunk-length-*.3dm`: fixed. openNURBS skipped a chunk by seeking forward in
  2 GiB steps over a distance of up to 2^63; the read archive in `cpp/hostdoc.cpp` now fails
  such a seek. Covered by `tests/fuzz_regressions.rs`.
- `open/`: NOT fixed, kept for the maintainers.
  - `brep-read-segfault.3dm`: SIGSEGV in `ON_Brep::Read` -> `ReadFillInMissingBoxes` ->
    `ON_Geometry::BoundingBox` (vendored openNURBS).
  - `hash-table-slow.3dm`: more than 10 s in `ON_Hash32Table::Internal_AdjustTableCapacity`
    via `ON_ManifestMap::AddMapItem` while adding model components.
