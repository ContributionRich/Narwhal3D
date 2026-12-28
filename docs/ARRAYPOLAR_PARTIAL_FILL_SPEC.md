# ArrayPolar fill-angle and transform specification

- **Issue:** [#197](https://github.com/ContributionRich/Narwhal3D/issues/197) (parent [#94](https://github.com/ContributionRich/Narwhal3D/issues/94))
- **Command:** [`native/command_core/src/array_polar.rs`](../native/command_core/src/array_polar.rs)
- **Transform vectors:** [`native/pure_core/src/array_polar_spec.rs`](../native/pure_core/src/array_polar_spec.rs)

## 1. Behaviour

`ArrayPolar` copies the selected objects about an axis through a centre point. These are the
project's own rules:

- The axis is the normal of the active construction plane at the centre. Enter at the centre
  prompt uses the construction plane origin.
- The item count includes the original and is at least 2. A smaller count prints
  "Number must be bigger than or equal to 2" and asks again; a non-whole count asks again.
- The fill angle defaults to 360. Negative angles turn the other way.
- The accept step offers `Items`, `Angle`, `StepAngle`, `Rotate`, `ZOffset` and `Preview`.
  `ZOffset` moves copy `i` by `i * ZOffset` along the axis.
- `Rotate=Yes` (default) turns each copy. `Rotate=No` keeps the original orientation and moves a
  reference point, the centre of the selection's bounding box, along the circle.
- A fill angle given directly is divided as in section 3.2. A step angle typed with `StepAngle`
  is used exactly as typed, even when the copies then reach or pass 360 degrees.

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
| `count < 2` | Refused (`InvalidCount`) | command rule |
| Any component of `center`, `axis`, `pivot`, or `fill_deg` is `NaN` or `±Inf` | Refused (`NonFiniteInput`) | `OURS:` fail closed on non-finite coordinates/angles |
| `\|fill_deg\| <= 1.0e-12` (including `0.0` and `-0.0`) | Refused (`ZeroFillAngle`) | `OURS:` a zero-degree fill cannot distribute copies without collapsing all items onto index `0` |
| `‖axis‖ <= 1.0e-12` | Refused (`DegenerateAxis`) | `OURS:` non-zero axis required for unique unit rotation axis `a_hat = axis / ‖axis‖` |

### 3.2 Step Angle and Item Angles (`fill / count` vs. `fill / (count - 1)`)

Let `FULL_CIRCLE_TOL_DEG = 1.0e-12` (`OURS`).

- **Full-circle fill** (`(|fill_deg| - 360.0).abs() <= 1.0e-12`):
  $$\Delta\theta_{\text{deg}} = \frac{\text{fill\_deg}}{\text{count}}$$
  For $i \in \{0, 1, \dots, \text{count} - 1\}$, item $i$ has angle $\theta_i = i \cdot \Delta\theta_{\text{deg}}$.
  - Item `0` is the original at $0^\circ$.
  - Copies are $i = 1 \dots \text{count} - 1$; the final copy sits at $\text{fill\_deg} \cdot (\text{count} - 1) / \text{count}$ (for example, `4` items over `360°` → `0°, 90°, 180°, 270°`; `6` items over `-360°` → `0°, -60°, -120°, -180°, -240°, -300°`).
  - Applies symmetrically to both `+360°` and `-360°`.

- **Partial or multi-turn fill** (all other non-zero `fill_deg`, e.g. `90°`, `180°`, `270°`, `359°`, `361°`, `720°`, `-90°`, `-180°`):
  $$\Delta\theta_{\text{deg}} = \frac{\text{fill\_deg}}{\text{count} - 1}$$
  For $i \in \{0, 1, \dots, \text{count} - 1\}$, item $i$ has angle $\theta_i = i \cdot \Delta\theta_{\text{deg}}$.
  - Item `0` is at $0^\circ$ and the final item (`count - 1`) lands **inclusively** at `fill_deg` (for example, `5` items over `180°` → `0°, 45°, 90°, 135°, 180°`; `4` items over `-90°` → `0°, -30°, -60°, -90°`; `5` items over `720°` → `0°, 180°, 360°, 540°, 720°`).

- **`StepAngle` mode:** the divisor is never overridden, even if $\Delta\theta \cdot (\text{count} - 1) = \pm 360^\circ$ (`5` items at `StepAngle = 90°` → `0°, 90°, 180°, 270°, 360°`).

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

  - **`OURS:` pivot for `Rotate=No`:** the transform specification takes an explicit `pivot`; `aabb_center(points)` ($\frac{1}{2}(\mathbf{b}_{\min} + \mathbf{b}_{\max})$) is the default.

### 3.5 Asymmetric Fixture Requirement

Point and circle fixtures are invariant under rotation about their own center, making `Rotate=Yes` indistinguishable from `Rotate=No` and masking orientation sign errors on tilted CPlanes. All transform vectors in [`array_polar_spec.rs`](../native/pure_core/src/array_polar_spec.rs) therefore exercise an asymmetric L-bracket fixture:

- Planar asymmetric L-bracket (world XY): `[(10,0,0), (13,0,0), (13,1,0), (11,1,0), (11,2,0), (10,2,0)]` (AABB `[10, 13] × [0, 2] × [0, 0]`, AABB center `(11.5, 1.0, 0.0)`), whose edge vectors `(3,0,0)` and `(0,2,0)` distinguish `Rotate=Yes` from `Rotate=No`, `+θ` from `-θ`, and `fill / count` from `fill / (count - 1)`.
- Tilted/3D asymmetric L-bracket (embedded into arbitrary CPlane `(origin, xaxis, yaxis, zaxis)` with non-zero local `w` offsets) to verify non-origin centers and non-axis-aligned CPlane normals.
