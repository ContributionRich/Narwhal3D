# Portable math overrides

The frozen captures in `fixtures/` and `data/` were recorded from the original
implementations, whose `sin`, `cos`, `atan2`, `pow`, `hypot`, ... came from the
platform C library. Those libraries round differently in the last bit (glibc
versions differ from each other, and the other platforms' libraries differ
again), so bit-exact answers were tied to one host. Two of these corpora already
failed on a newer glibc before this change (`calc_golden`, `catenary_golden`).

The crate now evaluates every transcendental function through `src/detmath.rs`:
double-double evaluation from correctly rounded IEEE operations only, rounded once.
The result is the correctly rounded value (except within ~2^-100 of a rounding
boundary) and the bits are the same on every platform. `tests/detmath_lint.rs`
fails if a direct platform math call (or a C math declaration) reappears.

Each `*.portable` file lists only the rows whose expected output moved, as full
replacement rows; `tests/portable/mod.rs` applies them over the untouched
original capture. Every platform now checks this one portable answer; the
independent Windows captures stay as records and keep their own checks.

## Evidence

* The change routes calls through `detmath` and nothing else, so every moved
  value is caused by a call whose `detmath` result differs from the C library.
* An audit build recorded every such call across the whole test suite: 5,672
  distinct calls (sin 2,513, cos 2,406, atan2 637, pow 65, tan 15, ln_1p 14,
  log10 6, asinh 4, asin 3, exp 3, exp2 3, ln 2, acos 1). Against a 70-digit
  decimal reference (700 digits for trigonometric arguments above 2^25), the
  `detmath` result is the correctly rounded value in all 5,672 and the C
  library's is not.
* The 13 calculator overrides are single function calls; each was checked
  against the reference directly.
* Random and adversarial samples (powers next to 2^k, exact midpoints, huge
  trigonometric arguments, subnormals, overflow edges): every `detmath` result
  checked was correctly rounded.

Three `svgpath_golden` rows (90, 340, 630) change their Bezier segment count:
each is an arc whose radii are scaled up so the sweep is exactly a half turn,
where the segment count depends on the last bit of the computed sweep.
The sweep's noise is about 2e-8 rad, which comes from a square root of a near-zero
rounding residue, so it is larger than a last-bit effect. With `detmath` it is the
same on every platform. See the comment in `tests/svgpath_golden.rs` for why no
slack rule was adopted.
