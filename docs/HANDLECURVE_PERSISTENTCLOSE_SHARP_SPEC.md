# HandleCurve `PersistentClose` and `Sharp` State and Seam Specification

This document specifies **only** the `PersistentClose` and `Sharp` options for `HandleCurve`, including continuation semantics, prompt transitions, seam continuity, control-net and knot layout, and refusal behavior (Issue `#198`, parent `#42`).

`AutoClose` and successful `Close` remain unchanged. For incomplete or `< 2`-pair invocations, `OURS:` specifies non-terminating refusals for both `Sharp` and early `Close` (replacing the existing `done = True` error exit on early `Close` so in-progress picks are preserved). This specification does **not** alter `narwhal3d/handlecurve.py` or `narwhal3d/commands.py`. It is **not** disjoint from the R4 numeric retirement (`#183`): its `Open` and `SmoothClosed` control nets and knots must stay bit-identical to `plan_handle_curve` in [`native/pure_core/src/handlecurve.rs`](../native/pure_core/src/handlecurve.rs) (PR `#250`, the Rust port of the measured `make_handle_curve` arithmetic), and a unit test enforces that equality; only the `Sharp` seam rule is new. Independent Rust-testable state and control-net fixtures live in [`native/pure_core/src/handlecurve_spec.rs`](../native/pure_core/src/handlecurve_spec.rs).

---

## 1. Sources and Policy Markers

- **Public behavior baseline (the reference CAD application's `HandleCurve` command documentation):**
  - `PersistentClose`: closes the curve as soon as two points are placed; continuing to pick points dynamically updates the curve's shape while remaining closed.
  - `Close`: closes the curve smoothly, creating a periodic curve (see Section 5 for Narwhal3D's clamped compatibility difference).
  - `Sharp`: closes the curve with a kink, creating a non-periodic curve.
  - `Undo`: reverses the last action without cancelling the command.
- **Measured repo baseline:**
  - `narwhal3d/commands.py` (`HandleCurveCmd`): declares `AutoClose` (`TOGGLE`, default `False`), `PersistentClose` (currently `MODE` placeholder), `Close` (`MODE`), `Sharp` (`MODE`), and `Undo` (`MODE`), with measured prompts `"Curve point:"`, `"Handle location:"`, and `"Next curve point:"`, and `_document_tolerance` (document tolerance, `0.01` fallback).
  - `narwhal3d/handlecurve.py` (`make_handle_curve`): constructs a clamped non-rational cubic NURBS (`degree = 3`, `order = 4`, unit weights) from alternating `(anchor_i, handle_i)` pairs, with interior incoming handle `I_j = 2 * A_j - H_j` for exact parametric `C1` continuity across every interior joint.
  - `spike/test_handlecurve.py`: pins 2-anchor `Close` (`IsClosed == True`), `AutoClose`, `Undo`, live preview, and explicit refusals for `PersistentClose` and `Sharp`.
- **`OURS:` project choices:** every rule marked `OURS:` below specifies a deterministic contract where public documentation omits internal Bézier control-net equations, option gating, or degenerate/refusal edge cases.

---

## 2. Input Model and Baseline Control Net

A `HandleCurve` session collects alternating 3D anchor and outgoing-handle picks:

```text
(A_0, H_0), (A_1, H_1), ..., (A_{n-1}, H_{n-1})
```

- Session capacity is bounded by `MAX_ANCHOR_PAIRS`, re-exported from `crate::handlecurve::MAX_ANCHOR_PAIRS` (`MAX_POINTS / 2 = 50_000` pairs) so the specification and `plan_handle_curve` share one limit. Non-finite coordinates (`NaN` or `±Inf`) in inputs or generated controls are refused immediately without modifying state.
- **Spans `S` and control points (`3S + 1`):**
  - Open (`n >= 2`): `S = n - 1` spans, `3n - 2` control points.
  - Closed (`n >= 2`, smooth or sharp): `S = n` spans, `3n + 1` control points, with `C_0 = C_{3n} = A_0`.
  - Span `i` (`0 <= i < S`) connects `A_i` to `A_j` where `j = i + 1` (open) or `(i + 1) mod n` (closed), with cubic Bézier control polygon `(A_i, H_i, I_j, A_j)` (`span[0..4]` for `i = 0`, `span[1..4]` appended for `i > 0`).
  - For every interior joint `j` (`1 <= j <= n - 1`), `I_j = 2 * A_j - H_j`, evaluated exactly as `2.0 * A_j - H_j` (separate IEEE-754 `f64` multiply then subtract, no FMA, never re-associated as `A_j + (A_j - H_j)`, which differs by 1 ULP for inputs such as `A = 0.1`, `H = 0.7`). Saved-geometry parity with the measured baseline requires this exact form; a reflection that overflows to a non-finite value (for example `A_j = 1e308`) is refused with `NonFiniteCoordinate`.
- **Knot vector (`3S + 3` openNURBS clamped knots):**
  - Start: `[0.0, 0.0, 0.0]`
  - Interior boundaries `b = 1 .. S - 1`: `[b / S, b / S, b / S]`
  - End: `[1.0, 1.0, 1.0]`
  - Equal parameter span widths `1 / S` ensure `P'(b/S^-) = 3 * S * (A_b - I_b) = 3 * S * (H_b - A_b) = P'(b/S^+)` in exact real arithmetic (`C1` at all interior anchors; in finite-precision IEEE-754 `f64`, extreme sub-ULP handle offsets relative to `A_b` can round `I_b` back to `A_b`).

---

## 3. Bounded State Machine and Continuation

### 3.1 State Fields

| Field | Type / Bound | Initial | Meaning |
|---|---|---|---|
| `pairs` | `Vec<AnchorHandle>` (`0..=MAX_ANCHOR_PAIRS`) | `[]` | Complete `(A_i, H_i)` pairs |
| `pending_anchor` | `Option<[f64; 3]>` | `None` | Placed `A_k` awaiting outgoing `H_k` |
| `auto_close` | `bool` | `false` | Existing `AutoClose` toggle |
| `persistent_close` | `bool` | `false` | Armed/active persistent closure toggle |
| `auto_close_tol` | `f64` (`> 0`, finite) | `0.01` | Document tolerance (`0.01` default fallback) for `AutoClose` |
| `status` | `Active \| Committed(ControlNetSpec) \| Refused(SpecError) \| Cancelled` | `Active` | Bounded terminal or active state |

### 3.2 `PersistentClose` Semantics

- **Option kind (`OURS:`):** Model `PersistentClose` as a boolean toggle (`default = false`, rendered `PersistentClose=No` / `PersistentClose=Yes`), accepting both bare `PersistentClose` (flipping `false <-> true`) and inline `PersistentClose=Yes` / `PersistentClose=No`. (In `narwhal3d/commands.py`, this upgrades the placeholder `opts.MODE` declaration to `opts.TOGGLE`, matching `AutoClose` while preserving bare `PersistentClose` invocation.)
- **Non-terminating toggle:** Toggling `PersistentClose` never terminates the command (`done = false`).
- **Two-point activation threshold:**
  - When `persistent_close == true` and `pairs.len() < 2`, the session is armed; live preview remains open/guide (including while dragging `H_1` for the second pair) because two complete pairs are required before the curve closes.
  - As soon as `H_1` completes the second pair (`pairs.len() == 2`), live preview immediately switches to `SmoothClosed` (`S = 2` spans, `7` control points).
- **Continuation (`pairs.len() >= 2` with `persistent_close == true`):**
  - Picking `A_k` (`k >= 2`) at `"Next curve point:"` sets `pending_anchor = Some(A_k)` (`done = false`) and advances to `"Handle location:"`.
  - `OURS:` Mid-pair live preview at `"Handle location:"` when `pairs.len() >= 2` uses the live cursor `C` as candidate `H_k`, rendering committed open spans `0..k-2`, candidate span `k - 1` `(A_{k-1}, H_{k-1}, 2 * A_k - C, A_k)`, and candidate closing span `k` `(A_k, C, 2 * A_0 - H_0, A_0)`, so the closed loop updates continuously while dragging `H_k`.
  - Picking `H_k` commits `(A_k, H_k)` to `pairs`, clears `pending_anchor`, keeps `done = false`, and updates the live closed preview to `k + 1` spans (`3(k + 1) + 1` control points).
- **Disarming (`PersistentClose=No`):** Flips `persistent_close` to `false` without dropping any picks; live preview reverts to `Open` (`n - 1` spans), and `Enter` commits an open curve only when `pairs.len() >= 2 && pending_anchor.is_none()`. If an anchor (for example `A_2`) is still pending when disarmed, that pending anchor is preserved and pressing `Enter` returns a terminal `MissingHandleForAnchor` refusal.
- **Finishing via `Enter` while `persistent_close == true`:**
  - If `pairs.len() >= 2 && pending_anchor.is_none()`: commits `SmoothClosed` (`IsClosed = true`, `done = true`).
  - If `pending_anchor.is_some()` or `pairs.len() < 2`: terminates with a terminal refusal (`SessionStatus::Refused`, `done = true` in the command adapter). `OURS:` distinguishes missing handle (`"pick a handle for every curve point"` when `pending_anchor.is_some()`, including 0 pairs + pending `A_0`) from insufficient complete pairs (`"at least two curve points are required"` when `pairs.len() < 2` with `pending_anchor.is_none()`, whereas legacy `make_handle_curve` checks `len(values) < 4` first and emits `"pick a handle for every curve point"` for 1 complete pair).
- **Interaction with `AutoClose` (`OURS:`):** When `auto_close == true` and `pairs.len() >= 2 && pending_anchor.is_none()`, picking an anchor within `auto_close_tol` of `A_0` still commits `SmoothClosed` without keeping the closing pick (`done = true`), regardless of `persistent_close`. At `"Handle location:"` (`pending_anchor.is_some()`), `AutoClose` never fires.
- **Interaction with `Undo`:**
  - If `pending_anchor.is_some()`: clears `pending_anchor`. When `pairs.is_empty()` (undoing the very first anchor `A_0`), this restores the initial `"Curve point:"` prompt; when at least one complete pair remains, the prompt returns to `"Next curve point:"` (`done = false`).
  - Else if `pairs` is non-empty: pops `H_{n-1}` from the last pair and restores `pending_anchor = Some(A_{n-1})` (`"Handle location:"`, `done = false`).
  - If `pairs.len()` drops below `2` (for example, undoing `H_1` back to `1` complete pair plus pending `A_1`), live closed preview immediately drops back to `Open`/guide while `persistent_close` stays `true`.
  - If empty: refuses (`"HandleCurve: nothing to undo"`, `done = false`).

### 3.3 `Sharp` Semantics

- **Option kind:** `MODE` action (`"Close with a kink."`), symmetric with `Close` (`"Close smoothly."`).
- **Precondition (`can_close`):** `pairs.len() >= 2 && pending_anchor.is_none()`.
- **When `can_close` is `true`:**
  - `can_close` permits attempting `Close` or `Sharp`. Only successful control-net construction commits the curve (`IsClosed = true`, `IsPeriodic = false`, `SeamMode::SharpClosed` for `Sharp` or `SeamMode::SmoothClosed` for `Close`) and finishes (`done = true`). If construction refuses (for example `DegenerateClosingSpan`), the session stays `Active` with all picks preserved.
  - Applies identically whether `persistent_close` is `false` or `true`.
- **When `can_close` is `false` (`OURS:` non-terminating refusal):**
  - Preserves all collected picks and keeps `status = Active` (`done = false`):
    - If `pending_anchor.is_some()`: `"HandleCurve: pick a handle for every curve point before closing"`.
    - Else (`pairs.len() < 2`): `"HandleCurve: Sharp needs at least 2 curve point/handle pairs"`.
  - `OURS:` Early `Close` follows the same non-terminating refusal (`"HandleCurve: Close needs at least 2 curve point/handle pairs"` or `"HandleCurve: pick a handle for every curve point before closing"`), keeping `status = Active` (`done = false`).

---

## 4. Prompt and Option-Visibility Transitions

Base prompt (measured `research_preview_14` P39):
- `pairs.is_empty() && pending_anchor.is_none()` -> `"Curve point:"`
- `pending_anchor.is_some()` -> `"Handle location:"`
- `!pairs.is_empty() && pending_anchor.is_none()` -> `"Next curve point:"`

Option visibility (`OURS:` closable gating matching `_close_gated_prompt` adapted to HandleCurve's 2-pair minimum):
- Always shown: `AutoClose=<Yes|No>`, `PersistentClose=<Yes|No>`, `Undo`.
- Shown **only when `can_close()`** (`pairs.len() >= 2 && pending_anchor.is_none()`): `Close`, `Sharp`.

| State (`pairs`, `pending`) | `PersistentClose` | Base Prompt | Visible Options | Preview Mode |
|---|---|---|---|---|
| `(0, None)` | `No` / `Yes` | `Curve point` | `AutoClose`, `PersistentClose`, `Undo` | None |
| `(0, Some(A_0))` | `No` / `Yes` | `Handle location` | `AutoClose`, `PersistentClose`, `Undo` | Guide line |
| `(1, None)` | `No` / `Yes` | `Next curve point` | `AutoClose`, `PersistentClose`, `Undo` | Guide line |
| `(1, Some(A_1))` | `No` / `Yes` | `Handle location` | `AutoClose`, `PersistentClose`, `Undo` | `Open` candidate (`1` span) |
| `(>= 2, None)` | `No` | `Next curve point` | `AutoClose`, `PersistentClose`, `Close`, `Sharp`, `Undo` | `Open` (`n - 1` spans) |
| `(>= 2, None)` | `Yes` | `Next curve point` | `AutoClose`, `PersistentClose`, `Close`, `Sharp`, `Undo` | `SmoothClosed` (`n` spans) |
| `(>= 2, Some(A_k))` | `No` | `Handle location` | `AutoClose`, `PersistentClose`, `Undo` | `Open` (`k` spans with cursor) |
| `(>= 2, Some(A_k))` | `Yes` | `Handle location` | `AutoClose`, `PersistentClose`, `Undo` | `SmoothClosed` (`k + 1` spans with cursor) |

---

## 5. Seam Continuity and `Sharp` Control-Net Rule

For a closed `n`-anchor handle curve (`S = n` spans), span `n - 1` connects `(A_{n-1}, H_{n-1})` back to `A_0` via control points `(A_{n-1}, H_{n-1}, C_{3n-1}, A_0)`:

- **Smooth seam (`Close`, `AutoClose`, `PersistentClose` + `Enter`):**
  - **Compatibility difference:** Whereas the reference `Close` command creates a periodic NURBS curve, Narwhal3D's existing `make_handle_curve(..., closed=True)` and this specification create a **clamped, non-periodic** NURBS (`IsClosed = true`, `is_periodic = false`, multiplicity-3 clamped seam knots at `0.0` and `1.0`). Do not treat `SmoothClosed` as a periodic representation.
  - `C_{3n-1} = I_0 = 2 * A_0 - H_0`, evaluated exactly as `2.0 * A_0 - H_0` like every interior joint (Section 2); an overflowing (non-finite) reflection is refused.
  - Position: `P(0) = P(1) = A_0` (`G0`).
  - One-sided first derivatives: `P'(0^+) = 3n * (H_0 - A_0)` and `P'(1^-) = 3n * (A_0 - I_0) = 3n * (H_0 - A_0)`.
  - Continuity: in exact real arithmetic, `P'(1^-) == P'(0^+)` establishes parametric `C1`; when `||H_0 - A_0|| > 0`, both tangents share the same nonzero unit direction (`G1`, zero tangent angle). (As at interior joints, extreme sub-ULP handle offsets relative to `A_0` in finite-precision `f64` can round `I_0` to `A_0`.)

- **Sharp seam (`Sharp`):**
  - Because `H_{n-1}` is already committed at `A_{n-1}`, `C_{3n-3} = A_{n-1}` and `C_{3n-2} = H_{n-1}` **must** remain unchanged so every interior anchor `A_1 .. A_{n-1}` keeps exact `C1` continuity.
  - **`OURS:` Regular one-third incoming handle (`C_{3n-1}`):**
    - Primary rule when `||A_0 - H_{n-1}|| > 1e-12`:
      ```text
      C_{3n-1} = (2 / 3) * A_0 + (1 / 3) * H_{n-1}
      ```
      (computed without intermediate overflow; rejected if IEEE-754 rounding still yields `C_{3n-1} == A_0`).
    - Degenerate-handle fallback when `||A_0 - H_{n-1}|| <= 1e-12` (or primary rounded to `A_0`) and `||A_0 - A_{n-1}|| > 1e-12`:
      ```text
      C_{3n-1} = (2 / 3) * A_0 + (1 / 3) * A_{n-1}
      ```
    - If neither branch yields a finite control point distinct from `A_0` (for example, `A_0`, `A_{n-1}`, and `H_{n-1}` coincide within `1e-12`): refuse with `DegenerateClosingSpan`.
  - **Resulting mathematical properties at the seam (`t = 0 / 1`):**
    1. **Closed position:** `P(0) = P(1) = A_0` (`IsClosed = true`, `IsPeriodic = false`).
    2. **Non-singular incoming first derivative:** `P'(1^-) = 3n * (A_0 - C_{3n-1}) = n * (A_0 - H_{n-1})` on the regular branch (or `n * (A_0 - A_{n-1})` on the fallback branch), nonzero in exact real arithmetic whenever `C_{3n-1} != A_0`. For ordinary coordinates, `DerivativeAt(T1, 1)` and `TangentAt(T1)` in openNURBS and OCCT stay well-defined; for extreme coordinates near `f64::MAX` (such as `A_0 = (0,0,0)` and `A_1 = H_1 = (1e308,0,0)`), the computed derivative magnitude can overflow `f64`.
    3. **Endpoint zero arrival curvature (regular branch only):** On the regular branch, `B_1 = H_{n-1}`, `B_2 = (2 / 3) * A_0 + (1 / 3) * H_{n-1}`, and `B_3 = A_0` are collinear in `2 : 1` ratio, so `P''(1^-) = -2 n^2 (A_0 - H_{n-1})` is parallel to `P'(1^-)`, giving `||P'(1^-) x P''(1^-)|| = 0` at `t = 1^-`. On the fallback branch (`B_1 = H_{n-1}` off the `A_{n-1}--A_0` line), endpoint curvature need not be zero.
    4. **`G0` corner criterion (`#42`):** When both seam derivatives are nonzero, the kink angle is `theta = acos(dot(hat(P'(1^-)), hat(P'(0^+))))`, where `P'(0^+) = 3n * (H_0 - A_0)` and `P'(1^-) = 3n * (A_0 - C_{3n-1})` (`n * (A_0 - H_{n-1})` on the regular branch, `n * (A_0 - A_{n-1})` on the fallback branch). `OURS:` If the user places aligned handles whose nonzero seam derivatives share the same unit direction (for example, x-axis pairs `(0, 1)` and `(-4, -3)` giving `theta == 0`), `Sharp` still permits and commits the clamped non-periodic curve rather than refusing it; test fixtures assert `theta > 1e-6` rad for corner geometries whose handles do not align.
  - **Rejected alternative (`C_{3n-1} = A_0`):** Setting `C_{3n-1} = A_0` produces the same limiting incoming direction `A_0 - H_{n-1}` on the regular branch, but yields `P'(1^-) = (0, 0, 0)`, which causes zero-magnitude first-derivative failures in normalized tangent checks (`DerivativeAt(T1, 1)`).

---

## 6. Independent Rust Test Fixtures

[`native/pure_core/src/handlecurve_spec.rs`](../native/pure_core/src/handlecurve_spec.rs) is declared via `pub mod handlecurve_spec;` in [`native/pure_core/src/lib.rs`](../native/pure_core/src/lib.rs), so its unit tests run inside the standard `narwhal-pure-core` library test target (`cargo +1.95.0 test --manifest-path native/pure_core/Cargo.toml --locked --lib`). It provides the standalone specification state machine (`HandleCurveSpecSession`), control-net/knot builder (`build_control_net`), piecewise-cubic Bernstein span evaluators (`eval_span_point`, `eval_span_deriv`, `eval_span_d2`, taking a 0-based `span_idx` and local parameter `local_t in [0.0, 1.0]`), and hand-computed fixtures covering:

1. Baseline `Open` and `SmoothClosed` control nets/knots (2-anchor and 3-anchor).
2. `SharpClosed` 2-anchor teardrop and 3-anchor asymmetric loop control nets, verifying `C_{3n-1}`, non-zero `P'(1^-)`, `theta > 1e-6` rad, exact interior `C1` continuity, regular-branch zero arrival curvature, degenerate-handle and rounding-to-seam fallbacks, overflow-safe Sharp interpolation, refusal of overflowing (non-finite) baseline reflections, and double-degenerate refusal.
3. `PersistentClose` arming before 2 pairs, keeping the second-pair cursor candidate `Open` while `H_1` is pending, automatic closed transition on pair 2, continuation to 3+ pairs, mid-pair `Handle location:` closed cursor preview for `pairs.len() >= 2`, disarming back to open, and `Enter` commit.
4. Prompt transitions and `can_close` option visibility across `0`, `1`, `2+` pairs and `Undo`.
5. `AutoClose` (including underflow-safe distance checks), `Undo`, terminal invalid `Enter`, and non-terminating early `Close`/`Sharp` refusal cases.
6. Bit-identical (`f64::to_bits`) `Open` and `SmoothClosed` control nets and knots versus `crate::handlecurve::plan_handle_curve` over a deterministic pseudo-random input set plus the 1-ULP reflection case, and a shared pair limit accepted/refused identically by both builders.
