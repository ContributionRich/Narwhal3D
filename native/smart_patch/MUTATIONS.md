# Continuity-row mutation evidence

Baseline (`cargo test --locked -p patch_core --test geometry`): all 21 tests
pass, including `g1_continuity_against_neighbour`,
`g2_continuity_against_neighbour` and
`continuity_at_several_neighbour_curvatures`.

## Mutation: break the G1 cross-boundary row

In `src/boundary.rs`, inside `neighbour_desired_derivative`, the G1 arm of the
`match order` chooses the in-tangent-plane perpendicular direction used as
the right-hand side of the G1 continuity row:

```diff
-        1 => Ok(perp),
+        1 => Ok(normal),
```

This leaves the boundary position rows untouched (G0 remains exact) and
breaks only the first-order continuity prediction used to build the G1 row.

## Observed RED result

`cargo test --locked -p patch_core --test geometry`:

```text
running 21 tests
...
test g1_continuity_against_neighbour ... FAILED
test g2_continuity_against_neighbour ... FAILED
test continuity_at_several_neighbour_curvatures ... FAILED

thread 'g1_continuity_against_neighbour' panicked at tests/geometry.rs:147:5:
edge report: EdgeReport { edge: 0, name: "bottom", continuity: G1, neighbour: Some(0),
g0_max: 4.449557262054371e-16, g0_rms: 1.614770260388652e-16,
g1_max_deg: 89.9999999923613, g2_max: 11.059608735843877, g3_max: 0.0,
pass_g0: true, pass_g1: false, pass_g2: true, pass_g3: true,
note: "G1 angle 90.000 deg; G2 curvature 1.106e1;" }

thread 'g2_continuity_against_neighbour' panicked at tests/geometry.rs:157:5:
...
g1_max_deg: 89.99999999611934, ... pass_g0: true, pass_g1: false, pass_g2: false ...

thread 'continuity_at_several_neighbour_curvatures' panicked at tests/geometry.rs:312:17:
curvature -0.4 G1: G1 90.000

test result: FAILED. 18 passed; 3 failed
```

The G0 position error stays at machine precision while the G1 assertion
fails with a 90° tangent-plane mismatch, proving the `geometry` continuity
tests are load-bearing for the G1 row and not passing off a position-only
match as G1.  Restoring `1 => Ok(perp)` returns the suite to 21/21 green.

## Mutation: break the two-edge blend curvature factor (loop-fill/Square PR)

Baseline (`cargo test --locked -p patch_core`): 56 lib tests pass, including
`square::tests::blend_loft_g0_g1_g2_between_cylinder_rails`.

In `src/square.rs`, the measured two-edge blend curvature factor:

```diff
-const REFERENCE_G2_CURVATURE_FACTOR: f64 = 0.25;
+const REFERENCE_G2_CURVATURE_FACTOR: f64 = 1.0;
```

## Observed RED result

`cargo test --locked -p patch_core blend_loft_g0_g1_g2_between_cylinder_rails`:

```text
test square::tests::blend_loft_g0_g1_g2_between_cylinder_rails ... FAILED
thread '...' panicked at src/square.rs:2268:9:
G2 curv_rel 0.0000000000006955547249276606 (0.25 reference factor)
test result: FAILED. 0 passed; 1 failed
```

With the true-Hermite factor 1.0 the blend cross-curve curvature matches the
neighbour (`curv_rel ~ 0`) instead of the reference construction's 0.25x
(`curv_rel ~ 0.75`, asserted within 0.05). The test therefore pins the
measured factor and cannot pass by accident. Restoring 0.25 returns the
suite to green (56 lib tests).

Two further mutations were tried and were **not** load-bearing for their
tests, recorded here so they are not mistaken for coverage: zeroing the
Square LSQ refinement weights `W_G1` (1e3 -> 0) left
`square_g1_coplanar_neighbours` green, and zeroing `W_G2` (1e2 -> 0) left
both paraboloid G2 tests green. In both cases the initial CV-row net
already encodes the requested tangent/curvature rows, so the refinement
weight is not what those tests prove.
