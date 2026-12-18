# Exact-master display scene (Linux checkpoint)

`narwhal-host-scene` is an independent Rust library with one OCCT SDK adapter.
It never reads saved proxy triangles and never returns manufacturing geometry.
No existing core or host source is changed. GPL-3.0-or-later; OCCT retains its
existing LGPL-2.1-with-exception licensing (see repository third-party notices).
No third-party source or binaries are copied into this crate.

## API

```rust,no_run
use narwhal_host_scene::{Master, Scene, View};
# fn example(exact_bintools_bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
let master = Master::from_bytes("document-object-uuid", exact_bintools_bytes)?;
// Alternatively: Master::from_recipe(id, recipe_json_bytes)?
let mut scene = Scene::load(vec![master])?;
let objects = scene.tess(
    View { min_world_units_per_pixel: 0.01 },
    0.75, // target display deflection in pixels
    2,    // isocurves per UV direction, 0..=16
)?;
for object in objects {
    for (face_index, face) in object.faces.iter().enumerate() {
        // vertices are world-space f64 XYZ; triangles are zero-based u32 indices.
        // face_index is the zero-based unique OCCT face index, not a triangle id.
        println!("{} face {}: {} triangles", object.id, face_index, face.triangles.len());
    }
}
# Ok(()) }
```

- `Master::from_bytes` snapshots an OCCT BinTools master (32 MiB maximum); this
  constructor checks transport bounds, not OCCT validity. Native validity is
  checked at tessellation. `bytes()` exposes only an immutable slice.
- `Master::from_recipe` calls existing geometry_core ABI4/capability11 query/fill
  replay, preserving its schema, exact booleans, transforms and named refusals.
  Flags are zero: recipes requiring supervised execution refuse, not bypass it.
- `Scene::load` checks unique nonempty ids, <=10,000 objects and <=64 MiB masters.
- `Scene::tess` privately decodes every master on every refresh. A failure preserves
  the previous complete display. Empty scenes are allowed. No master handle,
  topology, geometry, or existing triangulation cache is changed in the document.
- `Object { id, faces, edges, isos }` is disposable DISPLAY data. Surface types use
  OCCT `GeomAbs_SurfaceType`: PLANE=0, CYLINDER=1, CONE=2, SPHERE=3, TORUS=4,
  BEZIER=5, BSPLINE=6, REVOLUTION=7, EXTRUSION=8, OFFSET=9, OTHER=10.
- Faces retain trim-aware OCCT triangulation, face orientation, and locations.
  Edges are unique topological edges (including periodic seams, excluding
  degenerate point edges); `topology_index` is the zero-based OCCT edge index,
  so skipped degenerate edges can leave gaps. Isocurve `topology_index` is the
  owning face index. Isos are split at pcurve intersections and classified in
  the trimmed face, including inner wires. Curves use OCCT deflection sampling.

## View contract and limits

OURS: the host supplies a **conservative lower bound** on world units per pixel
across the complete visible object bounds. Orthographic views use the exact
scale. Perspective hosts must derive a bound from nearest positive depth and
projection scale; near-plane-crossing objects must be clipped/refused upstream.
A scalar is deliberately not presented as a camera matrix or an automatic
perspective estimator. Deflection is `tolerance_px * min_world_units_per_pixel`,
finite and >=1e-9. Angular mesh target is 0.2 radians. These are OCCT numerical
meshing/sampling targets, **not a certified screen-error proof** for pathological
freeform surfaces. Re-tessellate when view scale changes. No LOD/cache scheduler.

This checkpoint accepts **resolved exact master blobs or recipe JSON**, not raw
`.3dm` or `.narwhal` archive bytes. Archive/object-table decoding and resolution
of `Narwhal3D:KernelShape` / compact `Narwhal3D:Recipe` references remain the host's
job. It does not claim that a reference key alone is a master. Keep original
object UUID strings when assembling masters. No renderer wiring is included.

Native decode is for trusted local application-produced masters. Transport and
post-decode topology/output limits do **not** contain hostile BinTools allocation,
OCCT runtime, or recipe complexity. Use a memory/time-supervised worker before
accepting untrusted documents; this crate is not that supervisor. Native failures
currently report object id + generic OCCT refusal. Seam visibility/smooth-edge
suppression remains rendering policy. Cross-platform linking is not qualified;
this build script explicitly supports Linux only and requires OCCT 8.0.1 headers
and libraries consistent with the supplied geometry_core binary.

## Build and qualification

Set these to existing qualified local installations; nothing is fetched:

- `NARWHAL_OCCT_INCLUDE_DIR`: flattened OCCT 8.0.1 header directory.
- `NARWHAL_OCCT_LIB_DIR`: matching OCCT shared libraries (ordinary or wheel-hashed).
- `NARWHAL_GEOMETRY_CORE_LIBRARY`: absolute existing ABI4 shared-library path.
- `LD_LIBRARY_PATH`: OCCT library directory and geometry_core's parent directory
  as needed by the loader. All transitive OCCT dependencies must match the core.

Run from the checkout root, under the deployment's shared lock/resource wrapper:

```sh
cargo +1.95.0 test --offline --locked --manifest-path native/host_scene/Cargo.toml
cargo +1.95.0 fmt --manifest-path native/host_scene/Cargo.toml -- --check
cargo +1.95.0 clippy --offline --locked --all-targets --manifest-path native/host_scene/Cargo.toml -- -D warnings
```

Measured fixtures use real geometry_core recipe replay + OCCT decode/mesh:

- Cylinder: three faces, PLANE2/CYLINDER1, edges/isos, exact input bytes unchanged.
- Drilled 10x10x4 box: seven faces, PLANE6/CYLINDER1. A Z ray inside the bore
  has zero triangle hits; a control ray through material hits. Cap isocurve
  endpoints **and segment interiors** cannot cross the hole.
- External integration consumer: moved cylinder blob reload, world-space
  positions, exact circular edge samples, finer view gives more triangles,
  preserved master bytes, duplicate UUID refusal.
- Unknown recipe, malformed master, invalid view and transactional refresh refusal.

Deliberate mutations observed RED and restored:

1. Replace trimmed planar triangles with a naive vertex fan, retaining analytic
   face counts: bore-ray assertion fails, 2 hits instead of 0.
2. Bypass trimmed-face isocurve interval classification: cap segment-interior
   assertion fails. Endpoint-only coverage initially survived this mutant;
   coverage was strengthened before the RED/restored run.

The full application/GUI gate is not run here; integration qualification remains
separate. No Python implementation, GUI launch, or geometry approximation added.
