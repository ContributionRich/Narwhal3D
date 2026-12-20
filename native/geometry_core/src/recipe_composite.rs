//! Recipe kinds composed from existing native operations: exact `cap` (supervised only),
//! `join_exact` verification, `sweep1_parallel`, `sweep1_freeform_approx`, the tapered
//! `extrusion`, and `native_master` wrapper types. Mirrors `occt_backend.from_recipe` and
//! `surfacing_backend.replay` / `replay_freeform`.
use narwhal_detmath::DetMath;

use crate::recipe::{check_recipe_keys, native_master_bytes, refuse, Refusal, Replay};
use crate::recipe_profiles::{push_curve, truthy, vec3};
use serde_json::{Map, Value};
use std::ffi::c_void;
use std::ptr;

extern "C" {
    fn narwhal_occt_adapter_replay_top_bytes(
        context: *mut c_void,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_pop(context: *mut c_void, count: usize) -> i32;
    fn narwhal_occt_adapter_replay_pack(context: *mut c_void, count: usize, source: u32) -> i32;
    fn narwhal_occt_adapter_replay_bytes(
        context: *mut c_void,
        input: *const u8,
        length: usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_expect_type(context: *mut c_void, expected: u32) -> i32;
    fn narwhal_occt_adapter_replay_draft(
        context: *mut c_void,
        v: *const f64,
        sharp: u32,
        inward: u32,
        solid: u32,
        needs_cap: *mut u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_draft_smooth(
        context: *mut c_void,
        corner_poles: *const f64,
        corner_count: usize,
        solid: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_draft_prism(
        context: *mut c_void,
        d: *const f64,
        angle: f64,
        sharp: u32,
        inward: u32,
        solid: u32,
        needs_cap: *mut u32,
        reason: *mut u32,
    ) -> i32;
}

/// ExtrudeCrvTapered Corners values (the retired Python `occt_backend.DRAFT_CORNERS`).
pub const DRAFT_CORNERS: &[&str] = &["Sharp", "Round", "Smooth"];
/// Default Cap tolerance of `cap_planar_holes` and historical cap trees.
pub const CAP_DEFAULT_TOLERANCE: f64 = 1e-6;

fn top_bytes(replay: &Replay, kind: &str) -> Result<Vec<u8>, Refusal> {
    let mut required = 0usize;
    let status = unsafe {
        narwhal_occt_adapter_replay_top_bytes(replay.context(), ptr::null_mut(), 0, &mut required)
    };
    if status != 0 && status != 1 {
        replay.check(status, kind)?;
    }
    let mut out = vec![0u8; required];
    let status = unsafe {
        narwhal_occt_adapter_replay_top_bytes(
            replay.context(),
            out.as_mut_ptr(),
            out.len(),
            &mut required,
        )
    };
    replay.check(status, kind)?;
    Ok(out)
}

fn pop(replay: &Replay, count: usize, kind: &str) -> Result<(), Refusal> {
    replay.check(
        unsafe { narwhal_occt_adapter_replay_pop(replay.context(), count) },
        kind,
    )
}

fn push_bytes(replay: &Replay, data: &[u8], kind: &str) -> Result<(), Refusal> {
    replay.check(
        unsafe { narwhal_occt_adapter_replay_bytes(replay.context(), data.as_ptr(), data.len()) },
        kind,
    )
}

/// Two-pass caller-owned native producer -> exact bytes.
fn produce(
    kind: &str,
    mut call: impl FnMut(*mut u8, usize) -> i64,
    describe: impl Fn(i64) -> String,
) -> Result<Vec<u8>, Refusal> {
    let required = call(ptr::null_mut(), 0);
    if required <= 0 || required as usize > crate::MAX_BUFFER_BYTES {
        return Err(Refusal {
            code: if required < 0 {
                required
            } else {
                crate::ERROR_UNEXPECTED_FAILURE
            },
            detail: format!(
                "native replay of the {kind:?} recipe failed: {}",
                describe(required)
            ),
        });
    }
    let mut out = vec![0u8; required as usize];
    let written = call(out.as_mut_ptr(), out.len());
    if written != required {
        return Err(Refusal {
            code: crate::ERROR_UNEXPECTED_FAILURE,
            detail: format!("native replay of the {kind:?} recipe changed size between passes"),
        });
    }
    Ok(out)
}

fn exact_cap(source: &[u8], tolerance: f64) -> Result<Vec<u8>, Refusal> {
    produce(
        "cap",
        |out, cap| unsafe {
            crate::cap::narwhal_geometry_core_cap_exact_v1(
                source.as_ptr(),
                source.len(),
                tolerance,
                out,
                cap,
            )
        },
        |code| {
            format!("exact Cap refused unsafe/non-planar/ambiguous topology, tolerance or resource budget ({code})")
        },
    )
}

fn require_supervised(replay: &Replay, kind: &str) -> Result<(), Refusal> {
    if replay.1 {
        Ok(())
    } else {
        Err(refuse(format!(
            "the {kind:?} recipe needs exact Cap closure, which runs only in the supervised worker (REPLAY_FLAG_SUPERVISED)"
        )))
    }
}

fn frozen_master<'a>(recipe: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    let node = recipe.get(key)?.as_object()?;
    let is_master = node.get("kind").and_then(Value::as_str) == Some("native_master");
    let no_xform = matches!(node.get("xform"), None | Some(Value::Null));
    (is_master && no_xform).then_some(node)
}

fn finite(value: Option<&Value>, what: &str) -> Result<f64, Refusal> {
    value
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| refuse(format!("{what} is not a finite number")))
}

fn eval_cap(
    replay: &Replay,
    recipe: &Map<String, Value>,
    operand: &mut dyn FnMut(&Value) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    require_supervised(replay, "cap")?;
    let a = recipe
        .get("a")
        .ok_or_else(|| refuse("the \"cap\" recipe is missing 'a'; it needs ('a',)"))?;
    replay.2.set(replay.2.get() + 1);
    let built = operand(a);
    replay.2.set(replay.2.get() - 1);
    built?;
    if !recipe.contains_key("version")
        && ["source", "result"].iter().any(|k| recipe.contains_key(*k))
    {
        // A historical cap is rebuilt from `a` alone; a snapshot without the version that
        // binds it would be silently ignored.
        return Err(refuse(
            "the \"cap\" recipe carries a 'source'/'result' snapshot but no 'version'; refused rather than closed without its binding",
        ));
    }
    let source = top_bytes(replay, "cap")?;
    let result = if recipe.contains_key("version") {
        let versioned = recipe.get("version").and_then(Value::as_i64) == Some(1)
            && recipe.get("version").is_some_and(Value::is_i64);
        let (Some(snapshot), Some(frozen)) = (
            frozen_master(recipe, "source"),
            frozen_master(recipe, "result"),
        ) else {
            return Err(refuse("unsupported/incomplete exact Cap recipe"));
        };
        if !versioned || !recipe.contains_key("tolerance") {
            return Err(refuse("unsupported/incomplete exact Cap recipe"));
        }
        check_recipe_keys("native_master", snapshot)?;
        check_recipe_keys("native_master", frozen)?;
        let tolerance = finite(recipe.get("tolerance"), "the Cap tolerance")?;
        let result = native_master_bytes(frozen)?;
        let snapshot = native_master_bytes(snapshot)?;
        let status = unsafe {
            crate::cap::narwhal_geometry_core_verify_cap_v1(
                source.as_ptr(),
                source.len(),
                snapshot.as_ptr(),
                snapshot.len(),
                result.as_ptr(),
                result.len(),
                tolerance,
            )
        };
        if status != 0 {
            return Err(Refusal {
                code: i64::from(status),
                detail: format!("exact Cap source snapshot/result binding refused ({status})"),
            });
        }
        result
    } else {
        // Historical kind=cap trees had no explicit tolerance/snapshot.
        let tolerance = match recipe.get("tolerance") {
            None => CAP_DEFAULT_TOLERANCE,
            value => finite(value, "the Cap tolerance")?,
        };
        exact_cap(&source, tolerance)?
    };
    pop(replay, 1, "cap")?;
    push_bytes(replay, &result, "cap")
}

fn eval_join(
    replay: &Replay,
    recipe: &Map<String, Value>,
    operand: &mut dyn FnMut(&Value) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let operands = recipe.get("operands").and_then(Value::as_array);
    let well_formed = recipe.get("version").is_some_and(Value::is_i64)
        && recipe.get("version").and_then(Value::as_i64) == Some(1)
        && operands.is_some_and(|o| (2..=256).contains(&o.len()))
        && frozen_master(recipe, "result").is_some();
    let (true, Some(operands), Some(frozen)) =
        (well_formed, operands, frozen_master(recipe, "result"))
    else {
        return Err(refuse(
            "unsupported/malformed exact Join recipe version/tree/snapshot",
        ));
    };
    check_recipe_keys("native_master", frozen)?;
    for item in operands {
        operand(item)?;
    }
    let target = native_master_bytes(frozen)?;
    let tolerance = match recipe.get("tolerance") {
        None => return Err(refuse("the \"join_exact\" recipe is missing 'tolerance'")),
        value => finite(value, "the Join tolerance")?,
    };
    replay.check(
        unsafe { narwhal_occt_adapter_replay_pack(replay.context(), operands.len(), 0) },
        "join_exact",
    )?;
    let packed = top_bytes(replay, "join_exact")?;
    let status = unsafe {
        crate::join::narwhal_geometry_core_verify_join_v1(
            packed.as_ptr(),
            packed.len(),
            target.as_ptr(),
            target.len(),
            tolerance,
        )
    };
    if status != 0 {
        return Err(Refusal {
            code: i64::from(status),
            detail: format!(
                "exact Join refused unsafe/unsupported topology, orientation, trim change, source tolerance/feature-scale budget, resource limits, disconnected input shell, or snapshot binding ({status})"
            ),
        });
    }
    pop(replay, 1, "join_exact")?;
    push_bytes(replay, &target, "join_exact")
}

/// `surfacing_backend._bezier`: a single-span clamped NURBS Bezier of `degree`.
fn bezier(curve: &Value, degree: i64, label: &str) -> Result<(Vec<[f64; 3]>, Vec<f64>), Refusal> {
    let c = curve
        .as_object()
        .ok_or_else(|| refuse(format!("{label}: expected an exact curve recipe")))?;
    if c.get("ctype").and_then(Value::as_str) != Some("nurbs")
        || c.get("degree").and_then(Value::as_f64) != Some(degree as f64)
    {
        return Err(refuse(format!(
            "{label}: only degree-{degree} single-span NURBS Bezier input is supported"
        )));
    }
    if truthy(c.get("periodic"), false) || truthy(c.get("closed"), false) {
        return Err(refuse(format!(
            "{label}: closed/periodic curves and seam shifts are unsupported"
        )));
    }
    let expected: Vec<f64> = std::iter::repeat_n(0.0, degree as usize)
        .chain(std::iter::repeat_n(1.0, degree as usize))
        .collect();
    let knots: Option<Vec<f64>> = c
        .get("knots")
        .and_then(Value::as_array)
        .and_then(|k| k.iter().map(Value::as_f64).collect());
    if knots.as_deref() != Some(expected.as_slice()) {
        return Err(refuse(format!(
            "{label}: expected clamped single-span domain [0, 1]; no implicit refit"
        )));
    }
    let n = degree as usize + 1;
    let malformed = || refuse(format!("{label}: malformed poles/weights"));
    let poles = c
        .get("poles")
        .and_then(Value::as_array)
        .filter(|p| p.len() == n)
        .ok_or_else(malformed)?
        .iter()
        .map(|p| vec3(Some(p), "pole").map_err(|_| malformed()))
        .collect::<Result<Vec<_>, _>>()?;
    let weights = match c.get("weights") {
        None => vec![1.0; n],
        Some(w) => w
            .as_array()
            .filter(|w| w.len() == n)
            .ok_or_else(malformed)?
            .iter()
            .map(|x| x.as_f64().ok_or_else(malformed))
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok((poles, weights))
}

fn reverse_flags(recipe: &Map<String, Value>, n: usize) -> Result<Vec<bool>, Refusal> {
    let bad = || refuse("one explicit boolean orientation is required per section");
    match recipe.get("reverse") {
        Some(Value::Null) => Ok(vec![false; n]),
        Some(Value::Array(a)) if a.len() == n => {
            a.iter().map(|v| v.as_bool().ok_or_else(bad)).collect()
        }
        _ => Err(bad()),
    }
}

fn numbers(value: Option<&Value>, what: &str) -> Result<Vec<f64>, Refusal> {
    value
        .and_then(Value::as_array)
        .ok_or_else(|| refuse(format!("{what} must be a list")))?
        .iter()
        .map(|v| {
            v.as_f64()
                .ok_or_else(|| refuse(format!("{what} entries must be numbers")))
        })
        .collect()
}

fn eval_sweep1_parallel(replay: &Replay, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    let version_ok = recipe.get("version").is_some_and(Value::is_i64)
        && recipe.get("version").and_then(Value::as_i64) == Some(1);
    if !version_ok {
        return Err(refuse("unsupported parallel-section sweep recipe version"));
    }
    let need = |k: &str| {
        recipe
            .get(k)
            .ok_or_else(|| refuse(format!("the \"sweep1_parallel\" recipe is missing '{k}'")))
    };
    let (rail, rw) = bezier(need("rail")?, 3, "rail")?;
    if rw != [1.0; 4] {
        return Err(refuse(
            "parallel-section sweep requires a nonrational cubic rail",
        ));
    }
    let sections = need("sections")?
        .as_array()
        .filter(|s| (2..=4).contains(&s.len()))
        .ok_or_else(|| refuse("parallel-section sweep supports two to four sections"))?;
    let n = sections.len();
    let parameters = numbers(Some(need("parameters")?), "parameters")?;
    if parameters.len() != n {
        return Err(refuse(
            "one explicit rail parameter is required per section",
        ));
    }
    let reverse = reverse_flags(recipe, n)?;
    let axis = vec3(Some(need("axis")?), "parallel-section axis")?;
    let across = vec3(Some(need("across")?), "parallel-section across")?;
    let tolerance = finite(Some(need("tolerance")?), "tolerance")?;
    let profiles = sections
        .iter()
        .enumerate()
        .map(|(i, s)| bezier(s, 2, &format!("section {}", i + 1)))
        .collect::<Result<Vec<_>, _>>()?;
    let weights = profiles[0].1.clone();
    if weights[0] != 1.0 || weights[2] != 1.0 || profiles.iter().any(|(_, w)| *w != weights) {
        return Err(refuse(
            "sections require common symmetric weights [1, w, 1]; no implicit rebuild",
        ));
    }
    let mut packed = vec![tolerance, n as f64, weights[1]];
    packed.extend(axis);
    packed.extend(across);
    packed.extend(rail.iter().flatten());
    packed.extend(&parameters);
    packed.extend(reverse.iter().map(|&r| f64::from(u8::from(r))));
    for (poles, _) in &profiles {
        packed.extend(poles.iter().flatten());
    }
    if !(1..=65).contains(&packed.len()) {
        return Err(refuse("invalid parallel-section input size"));
    }
    let mut report = crate::surfacing::SweepReport::default();
    let data = produce(
        "sweep1_parallel",
        |out, cap| unsafe {
            crate::surfacing::narwhal_geometry_core_sweep1_parallel_v1(
                packed.as_ptr(),
                packed.len(),
                out,
                cap,
                &mut report,
            )
        },
        |code| format!("native sweep construction refused ({code})"),
    )?;
    push_bytes(replay, &data, "sweep1_parallel")
}

fn eval_sweep1_freeform(replay: &Replay, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    let version_ok = recipe.get("version").is_some_and(Value::is_i64)
        && recipe.get("version").and_then(Value::as_i64) == Some(1);
    if !version_ok {
        return Err(refuse("unsupported Freeform sweep recipe version"));
    }
    let need = |k: &str| {
        recipe.get(k).ok_or_else(|| {
            refuse(format!(
                "the \"sweep1_freeform_approx\" recipe is missing '{k}'"
            ))
        })
    };
    let rail = need("rail")?;
    let sections = need("sections")?
        .as_array()
        .filter(|s| (2..=4).contains(&s.len()))
        .ok_or_else(|| refuse("Freeform requires two to four exact sections"))?;
    let parameters = numbers(Some(need("parameters")?), "parameters")?;
    if parameters.len() != sections.len() {
        return Err(refuse(
            "one explicit native rail parameter is required per section",
        ));
    }
    let reverse = reverse_flags(recipe, sections.len())?;
    let tolerance = finite(Some(need("tolerance")?), "tolerance")?;
    for curve in std::iter::once(rail).chain(sections) {
        let closed = curve
            .as_object()
            .is_none_or(|c| truthy(c.get("closed"), false) || truthy(c.get("periodic"), false));
        if closed {
            return Err(refuse(
                "closed/periodic curves and seam adjustment are unsupported",
            ));
        }
    }
    for curve in std::iter::once(rail).chain(sections) {
        push_curve(replay, curve)?;
    }
    replay.check(
        unsafe { narwhal_occt_adapter_replay_pack(replay.context(), sections.len() + 1, 1) },
        "sweep1_freeform_approx",
    )?;
    let inputs = top_bytes(replay, "sweep1_freeform_approx")?;
    pop(replay, 1, "sweep1_freeform_approx")?;
    if inputs.len() > 16 * 1024 * 1024 {
        return Err(refuse("Freeform inputs exceed 16 MiB"));
    }
    let stations: Vec<f64> = parameters
        .iter()
        .zip(&reverse)
        .flat_map(|(&p, &r)| [p, f64::from(u8::from(r))])
        .collect();
    let mut report = crate::freeform::FreeformReport::default();
    let data = produce(
        "sweep1_freeform_approx",
        |out, cap| unsafe {
            crate::freeform::narwhal_geometry_core_sweep1_freeform_approx_v1(
                inputs.as_ptr(),
                inputs.len(),
                stations.as_ptr(),
                parameters.len(),
                tolerance,
                out,
                cap,
                &mut report,
            )
        },
        |code| format!("native Freeform construction refused ({code})"),
    )?;
    push_bytes(replay, &data, "sweep1_freeform_approx")
}

/// Tapered extrusion (retired Python `make_extrusion_ex`) with a nonzero draft. Returns Ok(false) when not tapered.
pub(crate) fn eval_tapered_extrusion(
    replay: &Replay,
    recipe: &Map<String, Value>,
) -> Result<bool, Refusal> {
    let tapered = match recipe.get("draft") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(v) => v.as_f64() != Some(0.0),
    };
    if !tapered {
        return Ok(false);
    }
    let draft = match recipe.get("draft") {
        Some(Value::Bool(true)) => 1.0,
        value => finite(value, "the draft angle")?,
    };
    let profile = recipe
        .get("profile")
        .ok_or_else(|| refuse("the \"extrusion\" recipe is missing 'profile'"))?;
    let d = vec3(recipe.get("dir"), "dir")?;
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if length <= 0.0 {
        return Err(refuse("the extrusion distance is zero"));
    }
    if truthy(recipe.get("both"), false) {
        return Err(refuse("a tapered extrusion has no BothSides"));
    }
    let corners = match recipe.get("corners") {
        None => "Sharp",
        Some(Value::String(c)) => c.as_str(),
        Some(other) => {
            return Err(refuse(format!(
                "Corners={other} is not implemented yet (only {})",
                DRAFT_CORNERS.join(", ")
            )))
        }
    };
    if !DRAFT_CORNERS.contains(&corners) {
        return Err(refuse(format!(
            "Corners={corners} is not implemented yet (only {})",
            DRAFT_CORNERS.join(", ")
        )));
    }
    let a = draft.abs().to_radians();
    if a >= std::f64::consts::FRAC_PI_2 {
        return Err(refuse("the draft angle must be less than 90 degrees"));
    }
    let inward = (draft > 0.0) != truthy(recipe.get("flip"), false);
    let solid = truthy(recipe.get("solid"), true);
    if corners == "Smooth" {
        return eval_tapered_extrusion_smooth(replay, profile, d, length, a, inward, solid);
    }
    push_curve(replay, profile)?;
    let v = [
        d[0] / length,
        d[1] / length,
        d[2] / length,
        a,
        length / a.dcos(),
    ];
    let mut needs_cap = 0u32;
    let status = unsafe {
        narwhal_occt_adapter_replay_draft(
            replay.context(),
            v.as_ptr(),
            u32::from(corners == "Sharp"),
            u32::from(inward),
            u32::from(solid),
            &mut needs_cap,
        )
    };
    replay.check(status, "extrusion")?;
    if needs_cap == 1 {
        require_supervised(replay, "extrusion")?;
        let shell = top_bytes(replay, "extrusion")?;
        let capped = exact_cap(&shell, CAP_DEFAULT_TOLERANCE)?;
        pop(replay, 1, "extrusion")?;
        push_bytes(replay, &capped, "extrusion")?;
    }
    Ok(true)
}

/// ExtrudeSrfTapered (#1219): draft the outer wire of the operand face by the exact
/// OCCT `MakeDraft`, then cap it when the face is closed and a solid is asked for.
/// Returns Ok(false) when the recipe has no draft, so the plain prism path runs.
/// The draft sign is `extrusion`'s: positive drafts inward; `flip` reverses it.
pub(crate) fn eval_drafted_prism(
    replay: &Replay,
    recipe: &Map<String, Value>,
) -> Result<bool, Refusal> {
    let draft = match recipe.get("draft") {
        None | Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(v) => finite(Some(v), "the draft angle")?,
    };
    if draft == 0.0 {
        return Ok(false);
    }
    if truthy(recipe.get("both"), false) {
        return Err(refuse("a tapered extrusion has no BothSides"));
    }
    let corners = match recipe.get("corners") {
        None => "Sharp",
        Some(Value::String(c)) => c.as_str(),
        Some(other) => {
            return Err(refuse(format!(
                "Corners={other} is not implemented for a surface extrusion (only Sharp, Round)"
            )))
        }
    };
    if corners == "Smooth" {
        return Err(refuse(
            "Corners=Smooth is not implemented for a surface extrusion yet",
        ));
    }
    if !DRAFT_CORNERS.contains(&corners) {
        return Err(refuse(format!(
            "Corners={corners} is not implemented for a surface extrusion (only Sharp, Round)"
        )));
    }
    let d = vec3(recipe.get("dir"), "dir")?;
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if length <= 0.0 {
        return Err(refuse("the extrusion distance is zero"));
    }
    let a = draft.abs().to_radians();
    if a >= std::f64::consts::FRAC_PI_2 {
        return Err(refuse("the draft angle must be less than 90 degrees"));
    }
    let inward = (draft > 0.0) != truthy(recipe.get("flip"), false);
    let solid = truthy(recipe.get("solid"), true);
    let mut needs_cap = 0u32;
    let mut reason = 0u32;
    let status = unsafe {
        narwhal_occt_adapter_replay_draft_prism(
            replay.context(),
            d.as_ptr(),
            a,
            u32::from(corners == "Sharp"),
            u32::from(inward),
            u32::from(solid),
            &mut needs_cap,
            &mut reason,
        )
    };
    if crate::adapter_error(status) == crate::ERROR_POLICY_REFUSED {
        let detail = match reason {
            1 => "a drafted extrusion needs one planar face",
            2 => "a drafted extrusion needs a face without holes",
            3 => "a drafted extrusion needs a closed outer wire",
            4 => "the draft angle collapses the profile",
            _ => "the drafted extrusion was refused",
        };
        return Err(Refusal {
            code: crate::ERROR_POLICY_REFUSED,
            detail: format!("the \"prism\" recipe: {detail}"),
        });
    }
    replay.check(status, "prism")?;
    if needs_cap == 1 {
        require_supervised(replay, "prism")?;
        let shell = top_bytes(replay, "prism")?;
        let capped = exact_cap(&shell, CAP_DEFAULT_TOLERANCE)?;
        pop(replay, 1, "prism")?;
        push_bytes(replay, &capped, "prism")?;
    }
    Ok(true)
}

fn smooth_points_eq(a: [f64; 3], b: [f64; 3]) -> bool {
    (a[0] - b[0]).abs() <= 1e-12 && (a[1] - b[1]).abs() <= 1e-12 && (a[2] - b[2]).abs() <= 1e-12
}

fn parse_point_list(value: Option<&Value>, what: &str) -> Result<Vec<[f64; 3]>, Refusal> {
    let items = value
        .and_then(Value::as_array)
        .ok_or_else(|| refuse(format!("{what} must be a list of points")))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(vec3(Some(item), what)?);
    }
    Ok(out)
}

fn extract_closed_polygon(profile: &Value) -> Result<Option<Vec<[f64; 3]>>, Refusal> {
    let obj = profile
        .as_object()
        .ok_or_else(|| refuse("a profile must be a dict"))?;
    let ctype = obj.get("ctype").and_then(Value::as_str).unwrap_or("");
    match ctype {
        "circle" => Ok(None),
        "polyline" => {
            let mut pts = parse_point_list(obj.get("points"), "points")?;
            if pts.len() < 4 || !smooth_points_eq(pts[0], pts[pts.len() - 1]) {
                return Err(refuse(
                    "Corners=Smooth requires a closed planar polygonal or circular profile",
                ));
            }
            pts.pop();
            Ok(Some(pts))
        }
        "nurbs" => {
            let degree = obj.get("degree").and_then(Value::as_i64).unwrap_or(0);
            if degree != 1 {
                return Err(refuse(
                    "Corners=Smooth requires a closed planar polygonal or circular profile",
                ));
            }
            let mut pts = parse_point_list(obj.get("poles"), "poles")?;
            if pts.len() < 4 || !smooth_points_eq(pts[0], pts[pts.len() - 1]) {
                return Err(refuse(
                    "Corners=Smooth requires a closed planar polygonal or circular profile",
                ));
            }
            pts.pop();
            Ok(Some(pts))
        }
        "polycurve" => {
            let segments = obj
                .get("segments")
                .and_then(Value::as_array)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| refuse("a 'polycurve' profile has no segments"))?;
            let mut pts: Vec<[f64; 3]> = Vec::new();
            for seg in segments {
                let seg_obj = seg
                    .as_object()
                    .ok_or_else(|| refuse("a polycurve segment must be a dict"))?;
                match seg_obj.get("ctype").and_then(Value::as_str).unwrap_or("") {
                    "line" => {
                        let a = vec3(seg_obj.get("a"), "a")?;
                        let b = vec3(seg_obj.get("b"), "b")?;
                        if pts.is_empty() {
                            pts.push(a);
                        } else if !smooth_points_eq(pts[pts.len() - 1], a) {
                            return Err(refuse(
                                "Corners=Smooth requires a continuous closed polygonal profile",
                            ));
                        }
                        pts.push(b);
                    }
                    "polyline" => {
                        let seq = parse_point_list(seg_obj.get("points"), "points")?;
                        if seq.len() < 2 {
                            return Err(refuse("Corners=Smooth: degenerate polyline segment"));
                        }
                        if pts.is_empty() {
                            pts.extend_from_slice(&seq);
                        } else if !smooth_points_eq(pts[pts.len() - 1], seq[0]) {
                            return Err(refuse(
                                "Corners=Smooth requires a continuous closed polygonal profile",
                            ));
                        } else {
                            pts.extend_from_slice(&seq[1..]);
                        }
                    }
                    _ => {
                        return Err(refuse(
                            "Corners=Smooth requires a closed planar polygonal or circular profile",
                        ));
                    }
                }
            }
            if pts.len() < 4 || !smooth_points_eq(pts[0], pts[pts.len() - 1]) {
                return Err(refuse(
                    "Corners=Smooth requires a closed planar polygonal or circular profile",
                ));
            }
            pts.pop();
            Ok(Some(pts))
        }
        _ => Err(refuse(
            "Corners=Smooth requires a closed planar polygonal or circular profile",
        )),
    }
}

fn smooth_segments_intersect_2d(a0: [f64; 2], a1: [f64; 2], b0: [f64; 2], b1: [f64; 2]) -> bool {
    const EPS: f64 = 1e-9;
    let orient = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let on_seg = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        r[0] >= p[0].min(q[0]) - EPS
            && r[0] <= p[0].max(q[0]) + EPS
            && r[1] >= p[1].min(q[1]) - EPS
            && r[1] <= p[1].max(q[1]) + EPS
    };
    if a0[0].max(a1[0]) + EPS < b0[0].min(b1[0])
        || b0[0].max(b1[0]) + EPS < a0[0].min(a1[0])
        || a0[1].max(a1[1]) + EPS < b0[1].min(b1[1])
        || b0[1].max(b1[1]) + EPS < a0[1].min(a1[1])
    {
        return false;
    }
    let o1 = orient(a0, a1, b0);
    let o2 = orient(a0, a1, b1);
    let o3 = orient(b0, b1, a0);
    let o4 = orient(b0, b1, a1);
    if ((o1 > EPS && o2 < -EPS) || (o1 < -EPS && o2 > EPS))
        && ((o3 > EPS && o4 < -EPS) || (o3 < -EPS && o4 > EPS))
    {
        return true;
    }
    if o1.abs() <= EPS && on_seg(a0, a1, b0) {
        return true;
    }
    if o2.abs() <= EPS && on_seg(a0, a1, b1) {
        return true;
    }
    if o3.abs() <= EPS && on_seg(b0, b1, a0) {
        return true;
    }
    if o4.abs() <= EPS && on_seg(b0, b1, a1) {
        return true;
    }
    false
}

fn smooth_polygon_self_intersects_2d(
    verts: &[[f64; 3]],
    origin: [f64; 3],
    u_axis: [f64; 3],
    v_axis: [f64; 3],
) -> bool {
    let m = verts.len();
    if m < 4 {
        return false;
    }
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let pts2d: Vec<[f64; 2]> = verts
        .iter()
        .map(|&p| {
            let rel = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
            [dot(rel, u_axis), dot(rel, v_axis)]
        })
        .collect();
    for i in 0..m {
        let i_next = (i + 1) % m;
        for j in (i + 2)..m {
            let j_next = (j + 1) % m;
            if j_next == i {
                continue;
            }
            if smooth_segments_intersect_2d(pts2d[i], pts2d[i_next], pts2d[j], pts2d[j_next]) {
                return true;
            }
        }
    }
    false
}

/// OURS: Degree-5 G2 smooth corner planner for `ExtrudeCrvTapered Corners=Smooth`.
/// Mirrors `narwhal_pure_core::tapered_smooth_corners::plan_tapered_smooth` so native
/// recipe replay produces identical exact degree-(5, 1) G2 corner blend control nets.
fn compute_smooth_corner_poles(
    raw_points: &[[f64; 3]],
    d: [f64; 3],
    length: f64,
    alpha: f64,
    inward: bool,
) -> Result<(Vec<f64>, usize), Refusal> {
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let add = |a: [f64; 3], b: [f64; 3]| [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
    let scale = |a: [f64; 3], s: f64| [a[0] * s, a[1] * s, a[2] * s];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let norm = |a: [f64; 3]| dot(a, a).sqrt();

    let d_hat = scale(d, 1.0 / length);
    let mut cleaned: Vec<[f64; 3]> = Vec::with_capacity(raw_points.len());
    for &p in raw_points {
        if let Some(&prev) = cleaned.last() {
            if norm(sub(p, prev)) <= 1e-12 {
                continue;
            }
        }
        cleaned.push(p);
    }
    while cleaned.len() > 1 && norm(sub(cleaned[0], cleaned[cleaned.len() - 1])) <= 1e-12 {
        cleaned.pop();
    }
    if cleaned.len() < 3 {
        return Err(refuse(
            "Corners=Smooth: profile has fewer than 3 distinct vertices",
        ));
    }
    let origin = cleaned[0];
    for &p in &cleaned[1..] {
        if dot(sub(p, origin), d_hat).abs() > 1e-6 {
            return Err(refuse(
                "Corners=Smooth: profile must be planar and perpendicular to extrusion direction",
            ));
        }
    }

    let n_clean = cleaned.len();
    let mut verts: Vec<[f64; 3]> = Vec::with_capacity(n_clean);
    for i in 0..n_clean {
        let prev = cleaned[(i + n_clean - 1) % n_clean];
        let curr = cleaned[i];
        let next = cleaned[(i + 1) % n_clean];
        let l_in = norm(sub(curr, prev));
        let l_out = norm(sub(next, curr));
        if l_in <= 1e-12 || l_out <= 1e-12 {
            return Err(refuse(
                "Corners=Smooth: profile contains a zero-length edge",
            ));
        }
        let t_in = scale(sub(curr, prev), 1.0 / l_in);
        let t_out = scale(sub(next, curr), 1.0 / l_out);
        let sin_turn = dot(cross(t_in, t_out), d_hat);
        let cos_turn = dot(t_in, t_out);
        if sin_turn.abs() <= 1e-6 && cos_turn > 0.0 {
            continue;
        }
        if sin_turn.abs() <= 1e-6 && cos_turn <= 0.0 {
            return Err(refuse(
                "Corners=Smooth: profile contains a 180-degree foldback",
            ));
        }
        verts.push(curr);
    }
    if verts.len() < 3 {
        return Err(refuse(
            "Corners=Smooth: profile has fewer than 3 non-collinear corners",
        ));
    }

    let ref_vec = if d_hat[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u_raw = cross(d_hat, ref_vec);
    let u_len = norm(u_raw);
    if u_len <= 1e-12 {
        return Err(refuse("Corners=Smooth: invalid extrusion direction"));
    }
    let u_axis = scale(u_raw, 1.0 / u_len);
    let v_raw = cross(d_hat, u_axis);
    let v_len = norm(v_raw);
    if v_len <= 1e-12 {
        return Err(refuse("Corners=Smooth: invalid extrusion direction"));
    }
    let v_axis = scale(v_raw, 1.0 / v_len);

    let m = verts.len();
    let mut signed_area2 = 0.0_f64;
    for i in 0..m {
        let a = sub(verts[i], origin);
        let b = sub(verts[(i + 1) % m], origin);
        signed_area2 += dot(a, u_axis) * dot(b, v_axis) - dot(a, v_axis) * dot(b, u_axis);
    }
    if !signed_area2.is_finite() || signed_area2.abs() <= 1e-12 {
        return Err(refuse("Corners=Smooth: profile has zero area"));
    }
    if signed_area2 < 0.0 {
        verts.reverse();
    }
    if smooth_polygon_self_intersects_2d(&verts, origin, u_axis, v_axis) {
        return Err(refuse("Corners=Smooth: profile polygon self-intersects"));
    }

    let mut tangents = Vec::with_capacity(m);
    let mut normals = Vec::with_capacity(m);
    let mut base_lens = Vec::with_capacity(m);
    for i in 0..m {
        let edge = sub(verts[(i + 1) % m], verts[i]);
        let len = norm(edge);
        if !len.is_finite() || len <= 1e-9 {
            return Err(refuse("Corners=Smooth: degenerate profile edge"));
        }
        let t = scale(edge, 1.0 / len);
        let n_raw = cross(t, d_hat);
        let n_len = norm(n_raw);
        if n_len <= 1e-12 {
            return Err(refuse("Corners=Smooth: degenerate profile normal"));
        }
        tangents.push(t);
        normals.push(scale(n_raw, 1.0 / n_len));
        base_lens.push(len);
    }

    let delta = length * alpha.dtan();
    let s_tap = if inward { -1.0 } else { 1.0 };
    let lift = scale(d_hat, length);
    let mut top_verts = Vec::with_capacity(m);
    for i in 0..m {
        let i_prev = (i + m - 1) % m;
        let t0 = tangents[i_prev];
        let n0 = normals[i_prev];
        let t1 = tangents[i];
        let n1 = normals[i];
        let p0 = add(verts[i], scale(n0, s_tap * delta));
        let p1 = add(verts[i], scale(n1, s_tap * delta));
        let rhs = sub(p1, p0);
        let t0x = dot(t0, u_axis);
        let t0y = dot(t0, v_axis);
        let t1x = dot(t1, u_axis);
        let t1y = dot(t1, v_axis);
        let rx = dot(rhs, u_axis);
        let ry = dot(rhs, v_axis);
        let det = t0x * (-t1y) - t0y * (-t1x);
        if !det.is_finite() || det.abs() <= 1e-6 {
            return Err(refuse("Corners=Smooth: degenerate corner intersection"));
        }
        let u_param = (rx * (-t1y) - ry * (-t1x)) / det;
        if !u_param.is_finite() {
            return Err(refuse(
                "Corners=Smooth: draft angle collapses the top profile",
            ));
        }
        top_verts.push(add(add(p0, scale(t0, u_param)), lift));
    }

    let mut top_lens = Vec::with_capacity(m);
    for i in 0..m {
        let proj = dot(sub(top_verts[(i + 1) % m], top_verts[i]), tangents[i]);
        if !proj.is_finite() || proj <= 1e-9 {
            return Err(refuse(
                "Corners=Smooth: draft angle collapses the top profile",
            ));
        }
        top_lens.push(proj);
    }
    if smooth_polygon_self_intersects_2d(&top_verts, add(origin, lift), u_axis, v_axis) {
        return Err(refuse(
            "Corners=Smooth: draft angle causes the top profile to self-intersect",
        ));
    }

    let mut flat = Vec::with_capacity(m * 36);
    for i in 0..m {
        let i_prev = (i + m - 1) % m;
        let r0 = delta.min(0.25 * base_lens[i_prev].min(base_lens[i]));
        let r1 = delta.min(0.25 * top_lens[i_prev].min(top_lens[i]));
        if !r0.is_finite() || !r1.is_finite() || r0 <= 1e-9 || r1 <= 1e-9 {
            return Err(refuse(
                "Corners=Smooth: draft angle collapses the top profile",
            ));
        }
        let t_in = tangents[i_prev];
        let t_out = tangents[i];
        for (vtx, r) in [(verts[i], r0), (top_verts[i], r1)] {
            let poles = [
                sub(vtx, scale(t_in, r)),
                sub(vtx, scale(t_in, (2.0 * r) / 3.0)),
                sub(vtx, scale(t_in, r / 3.0)),
                add(vtx, scale(t_out, r / 3.0)),
                add(vtx, scale(t_out, (2.0 * r) / 3.0)),
                add(vtx, scale(t_out, r)),
            ];
            for p in poles {
                flat.extend_from_slice(&p);
            }
        }
    }
    Ok((flat, m))
}

fn eval_tapered_extrusion_smooth(
    replay: &Replay,
    profile: &Value,
    d: [f64; 3],
    length: f64,
    alpha: f64,
    inward: bool,
    solid: bool,
) -> Result<bool, Refusal> {
    match extract_closed_polygon(profile)? {
        None => {
            // Smooth corner-free profile (circle): exact cone frustum via MakeDraft.
            push_curve(replay, profile)?;
            let v = [
                d[0] / length,
                d[1] / length,
                d[2] / length,
                alpha,
                length / alpha.dcos(),
            ];
            let mut needs_cap = 0u32;
            let status = unsafe {
                narwhal_occt_adapter_replay_draft(
                    replay.context(),
                    v.as_ptr(),
                    0,
                    u32::from(inward),
                    u32::from(solid),
                    &mut needs_cap,
                )
            };
            replay.check(status, "extrusion")?;
            if needs_cap == 1 {
                require_supervised(replay, "extrusion")?;
                let shell = top_bytes(replay, "extrusion")?;
                let capped = exact_cap(&shell, CAP_DEFAULT_TOLERANCE)?;
                pop(replay, 1, "extrusion")?;
                push_bytes(replay, &capped, "extrusion")?;
            }
            Ok(true)
        }
        Some(raw_points) => {
            let (poles, corner_count) =
                compute_smooth_corner_poles(&raw_points, d, length, alpha, inward)?;
            let status = unsafe {
                narwhal_occt_adapter_replay_draft_smooth(
                    replay.context(),
                    poles.as_ptr(),
                    corner_count,
                    u32::from(solid),
                )
            };
            replay.check(status, "extrusion")?;
            Ok(true)
        }
    }
}

/// The supervised-worker transport: serialize the replayed subtree and read it back,
/// exactly as `cap_worker.submit` returns `shape_from_bytes(shape_to_bytes(...))`.
pub(crate) fn worker_boundary(replay: &Replay) -> Result<(), Refusal> {
    let data = top_bytes(replay, "cap")?;
    pop(replay, 1, "cap")?;
    push_bytes(replay, &data, "cap")
}

/// `shape_from_bytes(data, wrapper_type)` cast check after a native_master push.
pub(crate) fn check_wrapper_type(replay: &Replay, wrapper: &str) -> Result<(), Refusal> {
    let code = match wrapper {
        "" | "TopoDS_Shape" => 8,
        "TopoDS_Compound" => 0,
        "TopoDS_CompSolid" => 1,
        "TopoDS_Solid" => 2,
        "TopoDS_Shell" => 3,
        "TopoDS_Face" => 4,
        "TopoDS_Wire" => 5,
        "TopoDS_Edge" => 6,
        "TopoDS_Vertex" => 7,
        other => {
            return Err(refuse(format!(
                "cannot read a binary BRep back as a {other}"
            )))
        }
    };
    replay.check(
        unsafe { narwhal_occt_adapter_replay_expect_type(replay.context(), code) },
        "native_master",
    )
}

/// The composite kinds. Returns Ok(false) when `kind` is not one of them.
pub(crate) fn eval_composite_kind(
    replay: &Replay,
    kind: &str,
    recipe: &Map<String, Value>,
    operand: &mut dyn FnMut(&Value) -> Result<(), Refusal>,
) -> Result<bool, Refusal> {
    match kind {
        "cap" => eval_cap(replay, recipe, operand)?,
        "join_exact" => eval_join(replay, recipe, operand)?,
        "sweep1_parallel" => eval_sweep1_parallel(replay, recipe)?,
        "sweep1_freeform_approx" => eval_sweep1_freeform(replay, recipe)?,
        _ => return Ok(false),
    }
    Ok(true)
}
