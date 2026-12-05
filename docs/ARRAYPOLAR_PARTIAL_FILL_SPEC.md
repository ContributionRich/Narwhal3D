# ArrayPolar Partial-Fill & Transform Specification

- **Issue:** [#197](https://github.com/ContributionRich/Narwhal3D/issues/197) (parent [#94](https://github.com/ContributionRich/Narwhal3D/issues/94))
- **Status:** Research and executable transform-vector specification (deliberate non-activation of unproven runtime command behavior)
- **Executable Vectors:** [`native/pure_core/src/array_polar_spec.rs`](../native/pure_core/src/array_polar_spec.rs)

## 1. Scope and Non-Activation Boundary

This document defines the clean-room, public-source-backed geometric transform specification and independent Rust test vectors for `ArrayPolar` across:

- full-circle (`±360°`) vs. partial and multi-turn fill angles (`fill / count` vs. `fill / (count - 1)`),
- item count (`count >= 2`, including original at index `0`) and inclusive end-angle placement,
- `Rotate=Yes` vs. `Rotate=No` orientation behavior on an asymmetric fixture,
- negative, zero, and `±360°` edge cases, and
- Construction Plane (CPlane) rotation axes (`xaxis × yaxis`).

**Explicitly excluded from this deliverable:** `ArrayPolarCmd` in [`narwhal3d/commands.py`](../narwhal3d/commands.py) continues to accept only `360°` fill angles and explicitly refuses any other fill angle by name. Options documented in the reference help (`StepAngle`, `ZOffset`, `Axis`, `UseLastAxis`, `Preview`, `Rotate`) are **not** activated in `narwhal3d/commands.py` by this change.

---

## 2. Public Sources and Evidence

The rules below are derived from public reference documentation, public issue-tracker specifications, public community confirmation threads, and existing measured repository contracts:

1. **Reference CAD Command Help — `commands/array.htm#ArrayPolar`** (redirected from `commands/arraypolar.htm`, McNeel online help, © 2010–2026 Robert McNeel & Associates):
   - `"The ArrayPolar command copies objects around a central location."`
   - `"The rotation axis for the polar array is the z direction of the active construction plane at the chosen point."`
   - `"Type the number of items and press Enter. Enter a value of 2 or more."`
   - `"Type the angle to fill. Copies of the selected objects appear, rotated around the axis defined by the center point."`
   - `StepAngle`: `"Enter the angle between objects."`
   - `Rotate`: `"Rotates the objects as they are arrayed. Rotate=No (left) and Rotate=Yes (right)."`
   - `ZOffset`: `"Moves each arrayed object in the z direction by the value specified."` / `"Type a negative value to offset objects in the negative CPlane-Z direction."`

2. **Public Issue Tracker `RH-61743`** (<https://mcneel.myjetbrains.com/youtrack/issue/RH-61743>):
   - Step-count rule (developer specification comment):
     `"Step count = items when FillAngle is exactly ±360, else items − 1 (always items − 1 in StepAngle mode)."`
   - Published macro test vectors (`_SelAll _ArrayPolar 0,0,0 ...`):
     - `5 360 _StepAngle 90 _FillAngle 180 _Enter` → item angles `0 / 45 / 90 / 135 / 180`
     - `5 _StepAngle _FillAngle 90 _Enter` → item angles `0 / 22.5 / 45 / 67.5 / 90`
     - `5 _StepAngle 90 _Enter` → item angles `0 / 90 / 180 / 270 / 360`
   - Exact `±360°` boundary distinction:
     `"A typed step angle is used exactly as typed. Bug fix: when step × (items − 1) hit exactly ±360 the step was silently recomputed — 5 items + StepAngle 90 said 90 and drew 72°."`

3. **Public Issue Tracker `RH-81869`** (<https://mcneel.myjetbrains.com/youtrack/issue/RH-81869>) & **McNeel Discourse Topic 178938** (<https://discourse.mcneel.com/t/bug-arraypolar-fillangle-360/178938>):
   - `"Make a box, ArrayPolar six items with an angle of -360. The result has one item placed on top of the original - i.e. it looks like 5 items and not six."`
   - Fixed so `-360°` divides by `count` (matching `+360°`) and produces `count` distinct placements without stacking item `count - 1` onto item `0`.

4. **McNeel Discourse Topics 42304 & 121650** (<https://discourse.mcneel.com/t/radial-array-doesnt-work/42304>, <https://discourse.mcneel.com/t/issue-radial-array-doesnt-work-as-expected/121650>):
   - `"When the fill angle in Array Polar is set to 360 degree then it divides 360 by the number of objects desired to get the angle increment."`
   - `"For fill angles less than 360 degrees Array Polar calculates the angle increment dividing the fill angle by (number of objects - 1)"`

5. **Public Issue Tracker `RH-31036`** (<https://mcneel.myjetbrains.com/youtrack/issue/RH-31036>):
   - `"I've modified the 'fill angle' picker to allow you to define negative angles."` (Negative fill angles sweep clockwise relative to the CPlane `+Z` axis.)

6. **Public Issue Tracker `RH-54067`** (<https://mcneel.myjetbrains.com/youtrack/issue/RH-54067>) & **Measured Narwhal3D Baseline** ([`narwhal3d/commands.py`](../narwhal3d/commands.py), [`narwhal3d/cplane.py`](../narwhal3d/cplane.py), [`spike/test_research13_commands.py`](../spike/test_research13_commands.py), [`spike/test_t117.py`](../spike/test_t117.py)):
   - Pressing Enter at the center prompt uses the active CPlane origin.
   - `count < 2` re-prompts with `"Number must be bigger than or equal to 2"`; non-integer counts silently re-prompt.
   - Rotation axis passes through `center` with direction `active_cplane.zaxis = xaxis × yaxis`.

---

## 3. Transform Specification

### 3.1 Inputs and Validation

An `ArrayPolar` transform vector request consists of:

- `center: [f64; 3]` — array center in world coordinates (default in command flow: active CPlane origin).
- `axis: [f64; 3]` — rotation axis direction (default in command flow: `active_cplane.zaxis = xaxis × yaxis`).
- `count: usize` — total item count, **including** the original object at index `0`.
- `fill_deg: f64` — total angular span in degrees.
- `rotate: RotateMode` — `Yes` (rotate each copy about `(center, axis)`) or `No { pivot }` (translate without rotating orientation).

Validation and refusal contract:

| Condition | Result | Source / Policy |
|---|---|---|
| `count < 2` | Refused (`InvalidCount`) | `commands/array.htm#ArrayPolar`, `ArrayPolarCmd` |
| Any component of `center`, `axis`, `pivot`, or `fill_deg` is `NaN` or `±Inf` | Refused (`NonFiniteInput`) | `OURS:` fail closed on non-finite coordinates/angles |
| `\|fill_deg\| <= 1.0e-12` (including `0.0` and `-0.0`) | Refused (`ZeroFillAngle`) | `OURS:` a zero-degree fill cannot distribute copies without collapsing all items onto index `0`; public help does not quote an exact epsilon |
| `‖axis‖ <= 1.0e-12` | Refused (`DegenerateAxis`) | `OURS:` non-zero axis required for unique unit rotation axis `a_hat = axis / ‖axis‖` |

### 3.2 Step Angle and Item Angles (`fill / count` vs. `fill / (count - 1)`)

Let `FULL_CIRCLE_TOL_DEG = 1.0e-12` (`OURS:` matching the existing `1e-12` tolerance in `ArrayPolarCmd` in `narwhal3d/commands.py`).

- **Full-circle fill** (`(|fill_deg| - 360.0).abs() <= 1.0e-12`):
  $$\Delta\theta_{\text{deg}} = \frac{\text{fill\_deg}}{\text{count}}$$
  For $i \in \{0, 1, \dots, \text{count} - 1\}$, item $i$ has angle $\theta_i = i \cdot \Delta\theta_{\text{deg}}$.
  - Item `0` is the original at $0^\circ$.
  - Copies are $i = 1 \dots \text{count} - 1$; the final copy sits at $\text{fill\_deg} \cdot (\text{count} - 1) / \text{count}$ (for example, `4` items over `360°` → `0°, 90°, 180°, 270°`; `6` items over `-360°` → `0°, -60°, -120°, -180°, -240°, -300°`).
  - Applies symmetrically to both `+360°` and `-360°` per `RH-81869` and `RH-61743`.

- **Partial or multi-turn fill** (all other non-zero `fill_deg`, e.g. `90°`, `180°`, `270°`, `359°`, `361°`, `720°`, `-90°`, `-180°`):
  $$\Delta\theta_{\text{deg}} = \frac{\text{fill\_deg}}{\text{count} - 1}$$
  For $i \in \{0, 1, \dots, \text{count} - 1\}$, item $i$ has angle $\theta_i = i \cdot \Delta\theta_{\text{deg}}$.
  - Item `0` is at $0^\circ$ and the final item (`count - 1`) lands **inclusively** at `fill_deg` (for example, `5` items over `180°` → `0°, 45°, 90°, 135°, 180°`; `4` items over `-90°` → `0°, -30°, -60°, -90°`; `5` items over `720°` → `0°, 180°, 360°, 540°, 720°`).

- **Note on `StepAngle` mode (documented, not activated):** Per `RH-61743`, when `StepAngle` is chosen explicitly, the divisor is never overridden even if $\Delta\theta \cdot (\text{count} - 1) = \pm 360^\circ$ (`5` items at `StepAngle = 90°` → `0°, 90°, 180°, 270°, 360°`).

### 3.3 Rotation About CPlane Axis

Let $\hat{\mathbf{a}} = \text{axis} / \|\text{axis}\|$ be the unit CPlane normal (`cplane.zaxis = cplane.xaxis × cplane.yaxis`). For angle $\theta_i = \text{radians}(\theta_{i,\text{deg}})$, the 3×3 right-handed rotation matrix $R(\theta_i, \hat{\mathbf{a}})$ follows Rodrigues' formula:

$$R(\theta, \hat{\mathbf{a}})\mathbf{v} = \mathbf{v}\cos\theta + (\hat{\mathbf{a}} \times \mathbf{v})\sin\theta + \hat{\mathbf{a}}(\hat{\mathbf{a}} \cdot \mathbf{v})(1 - \cos\theta)$$

Sign convention in CPlane coordinates:

- In a right-handed CPlane `(xaxis, yaxis, zaxis)` where `zaxis = xaxis × yaxis`:
  - **Positive** $\theta$ rotates `+xaxis` toward `+yaxis` (counter-clockwise when viewing from `+zaxis` toward the plane).
  - **Negative** $\theta$ rotates `+yaxis` toward `+xaxis` (clockwise when viewing from `+zaxis` toward the plane).
- Verified across standard and tilted frames:
  - `WORLD_TOP` (`xaxis=(1,0,0), yaxis=(0,1,0), zaxis=(0,0,1)`): `+90°` takes `(1,0,0)` → `(0,1,0)`.
  - `WORLD_FRONT` (`xaxis=(1,0,0), yaxis=(0,0,1), zaxis=(0,-1,0)`): `+90°` takes `(2,0,0)` → `(0,0,2)`; `-90°` takes `(2,0,0)` → `(0,0,-2)`.
  - `WORLD_RIGHT` (`xaxis=(0,1,0), yaxis=(0,0,1), zaxis=(1,0,0)`): `+90°` takes `(0,2,0)` → `(0,0,2)`.

### 3.4 `Rotate=Yes` vs. `Rotate=No`

- **`Rotate=Yes` (default):**
  Each point $\mathbf{p}$ on the source geometry maps to:
  $$\mathbf{p}'_i = \mathbf{c} + R(\theta_i, \hat{\mathbf{a}})(\mathbf{p} - \mathbf{c})$$
  In 4×4 row-major affine matrix form: linear part is $R(\theta_i, \hat{\mathbf{a}})$ and translation is $\mathbf{c} - R(\theta_i, \hat{\mathbf{a}})\mathbf{c}$. Every edge vector rotates by $R(\theta_i, \hat{\mathbf{a}})$.

- **`Rotate=No`:**
  Every copy preserves the exact orientation of the original geometry (linear part is $I_3$, so $\mathbf{q}'_i - \mathbf{p}'_i = \mathbf{q} - \mathbf{p}$ for all points $\mathbf{p}, \mathbf{q}$ on the object), and translates by moving a reference pivot point $\mathbf{r}$ along the circular arc about $(\mathbf{c}, \hat{\mathbf{a}})$:
  $$\mathbf{t}_i = R(\theta_i, \hat{\mathbf{a}})(\mathbf{r} - \mathbf{c}) - (\mathbf{r} - \mathbf{c}), \qquad \mathbf{p}'_i = \mathbf{p} + \mathbf{t}_i$$

  - **`OURS:` Pivot choice for `Rotate=No`:** Public documentation (`commands/array.htm#ArrayPolar`) specifies that `Rotate=No` keeps object orientation while copying around the center, but does **not** document the exact pivot formula (individual object bounding-box center vs. combined selection bounding-box center, or world-AABB vs. CPlane-aligned bounding-box center). Accordingly, the Rust transform specification accepts an explicit `pivot: [f64; 3]` under `RotateMode::No { pivot }` and provides `aabb_center(points)` ($\frac{1}{2}(\mathbf{b}_{\min} + \mathbf{b}_{\max})$) as the single-fixture default. Multi-object ungrouped vs. grouped pivot aggregation and CPlane-oriented vs. world-AABB bounding-box centers must be verified against the reference CAD application before activating `Rotate=No` in `narwhal3d/commands.py`.

### 3.5 Asymmetric Fixture Requirement

Point and circle fixtures are invariant under rotation about their own center, making `Rotate=Yes` indistinguishable from `Rotate=No` and masking orientation sign errors on tilted CPlanes. All transform vectors in [`array_polar_spec.rs`](../native/pure_core/src/array_polar_spec.rs) therefore exercise an asymmetric L-bracket fixture:

- Planar asymmetric L-bracket (world XY): `[(10,0,0), (13,0,0), (13,1,0), (11,1,0), (11,2,0), (10,2,0)]` (AABB `[10, 13] × [0, 2] × [0, 0]`, AABB center `(11.5, 1.0, 0.0)`), whose edge vectors `(3,0,0)` and `(0,2,0)` distinguish `Rotate=Yes` from `Rotate=No`, `+θ` from `-θ`, and `fill / count` from `fill / (count - 1)`.
- Tilted/3D asymmetric L-bracket (embedded into arbitrary CPlane `(origin, xaxis, yaxis, zaxis)` with non-zero local `w` offsets) to verify non-origin centers and non-axis-aligned CPlane normals.
