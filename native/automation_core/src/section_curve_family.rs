//! OURS: deterministic section-curve family compiler into ordinary typed
//! `modeling::Batch` (`Action::Nurbs` / `Action::Transform` / optional `Action::Loft`)
//! drafts. No custom code, fitting, random aesthetics, or direct publication.
use crate::{
    catalog,
    modeling::{self, Action, Batch, Step},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub const MIN_SECTIONS: usize = 2;
pub const MAX_SECTIONS: usize = 8;
pub const MAX_CONTROL_POINTS: usize = 64;
const MIN_DEGREE: usize = 2;
const MAX_DEGREE: usize = 7;
const MIN_WEIGHT: f64 = 1e-9;
const MAX_WEIGHT: f64 = 1e9;
const MAX_COORD: f64 = 1e6;
const MAX_HOMOGENEOUS_COORD: f64 = 1e9;
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";
/// Bounded below `Conversation::results`'s 16,384-byte `tool_result_budget`
/// so an accepted draft tool call can never abandon the conversation turn.
pub const MAX_DRAFT_OUTPUT_BYTES: usize = 15_360;

/// How per-section Cartesian translations are compiled into the draft batch.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TranslationMode {
    /// Bake each section's translation directly into its homogeneous control points:
    /// `[(xw / w + tx) * w, (yw / w + ty) * w, (zw / w + tz) * w, w]`.
    #[default]
    Bake,
    /// Emit an unpublished `Action::Nurbs` step with the unbaked homogeneous control
    /// points followed by an ordinary `Action::Transform` step carrying `translation`.
    TransformStep,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SectionSpec {
    pub id: String,
    pub name: String,
    /// Explicit homogeneous weighted control points `[x*w, y*w, z*w, w]`.
    pub points: Vec<[f64; 4]>,
    pub translation: [f64; 3],
    pub publish: bool,
    pub replace: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LoftSpec {
    pub id: String,
    pub name: String,
    pub publish: bool,
    pub replace: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SectionCurveFamilyRequest {
    pub label: String,
    pub degree: usize,
    /// Shared nondecreasing openNURBS knot vector of length `point_count + degree - 1`.
    pub knots: Vec<f64>,
    pub closed: bool,
    pub translation_mode: TranslationMode,
    pub sections: Vec<SectionSpec>,
    pub loft: Option<LoftSpec>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompiledFamily {
    pub batch: Batch,
    pub section_step_ids: Vec<String>,
    pub published_step_ids: Vec<String>,
    pub loft_step_id: Option<String>,
}

pub fn schema() -> Value {
    let p3 = json!({"type":"array","items":{"type":"number","minimum":-1e6,"maximum":1e6},"minItems":3,"maxItems":3});
    let p4 = json!({"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4});
    let id = json!({"type":"string","minLength":1,"maxLength":48,"pattern":"^[A-Za-z0-9_-]+$"});
    let name = json!({"type":"string","minLength":1,"maxLength":96});
    let replace = json!({"type":["string","null"]});
    json!({
        "type":"object",
        "properties":{
            "label":{"type":"string","minLength":1,"maxLength":128},
            "degree":{"type":"integer","minimum":MIN_DEGREE,"maximum":MAX_DEGREE},
            "knots":{"type":"array","minItems":4,"maxItems":70,"items":{"type":"number","minimum":-1e6,"maximum":1e6}},
            "closed":{"type":"boolean"},
            "translation_mode":{"type":"string","enum":["bake","transform_step"]},
            "sections":{
                "type":"array","minItems":MIN_SECTIONS,"maxItems":MAX_SECTIONS,
                "items":{
                    "type":"object",
                    "properties":{
                        "id":id,"name":name,
                        "points":{"type":"array","minItems":3,"maxItems":MAX_CONTROL_POINTS,"items":p4},
                        "translation":p3,"publish":{"type":"boolean"},"replace":replace
                    },
                    "required":["id","name","points","translation","publish","replace"],
                    "additionalProperties":false
                }
            },
            "loft":{
                "type":["object","null"],
                "properties":{"id":id,"name":name,"publish":{"type":"boolean"},"replace":replace},
                "required":["id","name","publish","replace"],
                "additionalProperties":false
            }
        },
        "required":["label","degree","knots","closed","translation_mode","sections","loft"],
        "additionalProperties":false
    })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 96 && !name.chars().any(char::is_control)
}

fn valid_label(label: &str) -> bool {
    !label.trim().is_empty() && label.len() <= 128 && !label.chars().any(char::is_control)
}

fn bounded_coord(v: f64) -> bool {
    v.is_finite() && v.abs() <= MAX_COORD
}

fn non_nil_uuid(id: &str) -> bool {
    catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}

/// Validate a homogeneous control point `[x*w, y*w, z*w, w]` and apply a Cartesian
/// translation `[tx, ty, tz]`, returning exact homogeneous coordinates
/// `[(x + tx) * w, (y + ty) * w, (z + tz) * w, w]`.
fn emit_homogeneous_point(
    point: [f64; 4],
    translation: [f64; 3],
) -> Result<[f64; 4], &'static str> {
    let w = point[3];
    if !w.is_finite() || !(MIN_WEIGHT..=MAX_WEIGHT).contains(&w) {
        return Err("invalid_weight");
    }
    if point[..3]
        .iter()
        .any(|c| !c.is_finite() || c.abs() > MAX_HOMOGENEOUS_COORD)
    {
        return Err("invalid_control_point");
    }
    if translation.iter().any(|t| !bounded_coord(*t)) {
        return Err("invalid_translation");
    }
    let cartesian = [
        point[0] / w + translation[0],
        point[1] / w + translation[1],
        point[2] / w + translation[2],
    ];
    if cartesian.iter().any(|c| !bounded_coord(*c)) {
        return Err("invalid_control_point");
    }
    let emitted = [cartesian[0] * w, cartesian[1] * w, cartesian[2] * w, w];
    if emitted[..3]
        .iter()
        .any(|c| !c.is_finite() || c.abs() > MAX_HOMOGENEOUS_COORD)
    {
        return Err("invalid_control_point");
    }
    Ok(emitted)
}

fn validate_knots(degree: usize, point_count: usize, knots: &[f64]) -> Result<(), &'static str> {
    let expected_knots = point_count
        .checked_add(degree)
        .and_then(|v| v.checked_sub(1))
        .ok_or("invalid_knot_count")?;
    if knots.len() != expected_knots {
        return Err("invalid_knot_count");
    }
    if knots.iter().any(|k| !bounded_coord(*k)) || !knots.windows(2).all(|w| w[0] <= w[1]) {
        return Err("invalid_knots");
    }
    let domain_start = knots.get(degree - 1).ok_or("invalid_knot_count")?;
    let domain_end = knots.get(point_count - 1).ok_or("invalid_knot_count")?;
    if *domain_start >= *domain_end {
        return Err("invalid_knots");
    }
    Ok(())
}

fn validate_replacement(
    replace: Option<&str>,
    publish: bool,
    approved_replacements: &HashSet<String>,
    used_replacements: &mut HashSet<String>,
) -> Result<(), &'static str> {
    let Some(target) = replace else {
        return Ok(());
    };
    if !publish || !non_nil_uuid(target) {
        return Err("invalid_replacement");
    }
    let normalized = target.to_ascii_lowercase();
    if !approved_replacements.contains(&normalized) {
        return Err("unapproved_replacement_uuid");
    }
    if !used_replacements.insert(normalized) {
        return Err("duplicate_replacement");
    }
    Ok(())
}

/// Compile a section-curve family request into a draft `modeling::Batch` with no
/// approved replacement UUIDs (append-only draft).
pub fn compile(request: &SectionCurveFamilyRequest) -> Result<CompiledFamily, &'static str> {
    compile_into_batch(request, Vec::new(), &[])
}

/// Compile a section-curve family request with an explicit host-supplied allowlist
/// of approved replacement UUIDs. Still produces a draft batch only (never applied).
pub fn compile_with_approved_replacements(
    request: &SectionCurveFamilyRequest,
    approved_replacements: &[String],
) -> Result<CompiledFamily, &'static str> {
    compile_into_batch(request, Vec::new(), approved_replacements)
}

/// Compile a section-curve family request onto optional existing `Batch` steps,
/// enforcing `modeling::MAX_STEPS` (48) and full `Batch::validate` invariants.
pub fn compile_into_batch(
    request: &SectionCurveFamilyRequest,
    existing_steps: Vec<Step>,
    approved_replacements: &[String],
) -> Result<CompiledFamily, &'static str> {
    if !valid_label(&request.label) {
        return Err("invalid_label");
    }
    if !(MIN_SECTIONS..=MAX_SECTIONS).contains(&request.sections.len()) {
        return Err("invalid_section_count");
    }
    if !(MIN_DEGREE..=MAX_DEGREE).contains(&request.degree) {
        return Err("invalid_degree");
    }
    let first_section = request.sections.first().ok_or("invalid_section_count")?;
    let point_count = first_section.points.len();
    if point_count <= request.degree || point_count > MAX_CONTROL_POINTS {
        return Err("invalid_point_count");
    }
    validate_knots(request.degree, point_count, &request.knots)?;

    let approved_set: HashSet<String> = approved_replacements
        .iter()
        .filter(|id| non_nil_uuid(id))
        .map(|id| id.to_ascii_lowercase())
        .collect();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut used_replacements: HashSet<String> = HashSet::new();
    let mut steps = existing_steps;
    for step in &steps {
        if !used_ids.insert(step.id.clone()) {
            return Err("duplicate_step_id");
        }
        if let Some(target) = &step.replace
            && !used_replacements.insert(target.to_ascii_lowercase())
        {
            return Err("duplicate_replacement");
        }
    }

    let mut section_step_ids = Vec::with_capacity(request.sections.len());
    let mut published_step_ids = Vec::new();
    for section in &request.sections {
        if section.points.len() != point_count {
            return Err("mismatched_section_point_count");
        }
        if !valid_id(&section.id) {
            return Err("invalid_step_id");
        }
        if !valid_name(&section.name) {
            return Err("invalid_step_name");
        }
        validate_replacement(
            section.replace.as_deref(),
            section.publish,
            &approved_set,
            &mut used_replacements,
        )?;

        match request.translation_mode {
            TranslationMode::Bake => {
                if !used_ids.insert(section.id.clone()) {
                    return Err("duplicate_step_id");
                }
                let mut baked = Vec::with_capacity(point_count);
                for point in &section.points {
                    baked.push(emit_homogeneous_point(*point, section.translation)?);
                }
                steps.push(Step {
                    id: section.id.clone(),
                    name: section.name.clone(),
                    publish: section.publish,
                    replace: section.replace.clone(),
                    action: Action::Nurbs {
                        degree: request.degree,
                        points: baked,
                        knots: request.knots.clone(),
                        closed: request.closed,
                    },
                });
            }
            TranslationMode::TransformStep => {
                if section.translation.iter().any(|t| !bounded_coord(*t)) {
                    return Err("invalid_translation");
                }
                let base_id = format!("{}_base", section.id);
                let base_name = format!("{} base", section.name);
                if !valid_id(&base_id) {
                    return Err("invalid_step_id");
                }
                if !valid_name(&base_name) {
                    return Err("invalid_step_name");
                }
                if !used_ids.insert(base_id.clone()) || !used_ids.insert(section.id.clone()) {
                    return Err("duplicate_step_id");
                }
                let mut unbaked = Vec::with_capacity(point_count);
                for point in &section.points {
                    unbaked.push(emit_homogeneous_point(*point, [0.0, 0.0, 0.0])?);
                }
                steps.push(Step {
                    id: base_id.clone(),
                    name: base_name,
                    publish: false,
                    replace: None,
                    action: Action::Nurbs {
                        degree: request.degree,
                        points: unbaked,
                        knots: request.knots.clone(),
                        closed: request.closed,
                    },
                });
                steps.push(Step {
                    id: section.id.clone(),
                    name: section.name.clone(),
                    publish: section.publish,
                    replace: section.replace.clone(),
                    action: Action::Transform {
                        source: base_id,
                        translation: section.translation,
                        scale: [1.0, 1.0, 1.0],
                        center: [0.0, 0.0, 0.0],
                        rotation_degrees: 0.0,
                        axis: [0.0, 0.0, 1.0],
                    },
                });
            }
        }

        section_step_ids.push(section.id.clone());
        if section.publish {
            published_step_ids.push(section.id.clone());
        }
    }

    let mut loft_step_id = None;
    if let Some(loft) = &request.loft {
        if !valid_id(&loft.id) {
            return Err("invalid_step_id");
        }
        if !valid_name(&loft.name) {
            return Err("invalid_step_name");
        }
        validate_replacement(
            loft.replace.as_deref(),
            loft.publish,
            &approved_set,
            &mut used_replacements,
        )?;
        if !used_ids.insert(loft.id.clone()) {
            return Err("duplicate_step_id");
        }
        steps.push(Step {
            id: loft.id.clone(),
            name: loft.name.clone(),
            publish: loft.publish,
            replace: loft.replace.clone(),
            action: Action::Loft {
                sections: section_step_ids.clone(),
            },
        });
        loft_step_id = Some(loft.id.clone());
        if loft.publish {
            published_step_ids.push(loft.id.clone());
        }
    }

    if steps.len() > modeling::MAX_STEPS {
        return Err("batch_budget");
    }
    let batch = Batch {
        label: request.label.clone(),
        steps,
    };
    batch.validate(0.0)?;
    Ok(CompiledFamily {
        batch,
        section_step_ids,
        published_step_ids,
        loft_step_id,
    })
}

pub fn draft_output(compiled: &CompiledFamily) -> Value {
    json!({
        "kind": "section_curve_family_draft",
        "draft": true,
        "approved": false,
        "applied": false,
        "batch": compiled.batch,
        "section_step_ids": compiled.section_step_ids,
        "published_step_ids": compiled.published_step_ids,
        "loft_step_id": compiled.loft_step_id,
        "guidance": "Draft batch only; not approved or applied. Submit batch through narwhal_model for separate validation and review."
    })
}

pub fn validate_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    compile_draft_args(args)?;
    Ok(())
}

pub fn compile_draft_args(args: &Map<String, Value>) -> Result<Value, &'static str> {
    compile_draft_args_with_approved(args, &[])
}

pub fn compile_draft_args_with_approved(
    args: &Map<String, Value>,
    approved_replacements: &[String],
) -> Result<Value, &'static str> {
    let request: SectionCurveFamilyRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_section_curve_family")?;
    let compiled = compile_with_approved_replacements(&request, approved_replacements)?;
    let output = draft_output(&compiled);
    let serialized_len = serde_json::to_vec(&output)
        .map_err(|_| "draft_output_budget")?
        .len();
    if serialized_len > MAX_DRAFT_OUTPUT_BYTES {
        return Err("draft_output_budget");
    }
    Ok(output)
}
