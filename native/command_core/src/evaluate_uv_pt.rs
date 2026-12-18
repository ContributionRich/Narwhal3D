//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `EvaluateUVPt` command state, options (`CreatePoint`, `Normalized=Yes|No`),
//! and `narwhal_pure_core::evaluate_uv_pt` integration.

use crate::protocol::{Descriptor, OptionKind, OptionSpec, Protocol, StepKind, Value};
use narwhal_pure_core::evaluate_uv_pt::{
    evaluate_nurbs_uv_pt, evaluate_record_uv_pt, format_uv_report, EvaluateUvPtError,
    EvaluateUvPtResult,
};
use narwhal_pure_core::nurbs_record::SurfaceRecord;
use std::sync::{Arc, OnceLock};

/// Persistent option values for `EvaluateUVPt`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvaluateUvPtOptions {
    pub create_point: bool,
    pub normalized: bool,
}

/// Validated `EvaluateUVPt` effect request emitted after selecting a surface/face
/// and picking or typing an evaluation location.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluateUvPtRequest {
    pub target_name: String,
    pub point: [f64; 3],
    pub create_point: bool,
    pub normalized: bool,
}

/// Evaluated surface `(u, v)` report combining `pure_core` inverse evaluation with
/// session option state.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluateUvPtReport {
    pub result: EvaluateUvPtResult,
    pub create_point: bool,
    pub normalized: bool,
    pub message: String,
}

/// Descriptor for `EvaluateUVPt` with default (`CreatePoint=No`, `Normalized=No`)
/// or caller-persisted option defaults.
pub fn descriptor(defaults: EvaluateUvPtOptions) -> Arc<Descriptor> {
    static DEFAULT_DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    let build = |opts: EvaluateUvPtOptions| {
        Arc::new(Descriptor {
            name: "EvaluateUVPt".into(),
            steps: vec![
                ("Select surface or face:".into(), StepKind::Objects),
                ("Point on surface to evaluate:".into(), StepKind::Point),
            ],
            variable_points: false,
            options: vec![
                OptionSpec {
                    name: "CreatePoint".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(opts.create_point)),
                },
                OptionSpec {
                    name: "Normalized".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(opts.normalized)),
                },
            ],
            preselect_names: 1,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        })
    };
    if defaults == EvaluateUvPtOptions::default() {
        DEFAULT_DESC.get_or_init(|| build(defaults)).clone()
    } else {
        build(defaults)
    }
}

/// Read persisted `CreatePoint` and `Normalized` toggle states from a protocol.
#[must_use]
pub fn options_from_protocol(protocol: &Protocol) -> EvaluateUvPtOptions {
    EvaluateUvPtOptions {
        create_point: matches!(
            protocol.option_value("CreatePoint"),
            Some(Value::Bool(true))
        ),
        normalized: matches!(protocol.option_value("Normalized"), Some(Value::Bool(true))),
    }
}

/// Build the validated `EvaluateUVPt` effect request from collected protocol args.
pub fn build_request(protocol: &Protocol) -> Result<EvaluateUvPtRequest, String> {
    let target_name = match protocol.args.first() {
        Some(crate::protocol::Arg::Text(name)) if !name.trim().is_empty() => name.clone(),
        _ => return Err("EvaluateUVPt: select a surface or face first".into()),
    };
    let point = match protocol.args.get(1) {
        Some(crate::protocol::Arg::Point(p)) if p.iter().all(|v| v.is_finite()) => *p,
        _ => return Err("EvaluateUVPt: the picked point is not finite".into()),
    };
    let options = options_from_protocol(protocol);
    Ok(EvaluateUvPtRequest {
        target_name,
        point,
        create_point: options.create_point,
        normalized: options.normalized,
    })
}

/// Evaluate exact `(u, v)` on an untrimmed NURBS surface using `pure_core` and format
/// the report according to `options.normalized`.
pub fn evaluate_nurbs_uv(
    srf: &SurfaceRecord,
    closed_u: bool,
    closed_v: bool,
    point: [f64; 3],
    options: EvaluateUvPtOptions,
    tolerance: f64,
) -> Result<EvaluateUvPtReport, EvaluateUvPtError> {
    let result = evaluate_nurbs_uv_pt(srf, closed_u, closed_v, point, tolerance)?;
    let message = format_uv_report(&result, options.normalized);
    Ok(EvaluateUvPtReport {
        result,
        create_point: options.create_point,
        normalized: options.normalized,
        message,
    })
}

/// Evaluate exact `(u, v)` on an encoded openNURBS surface record using `pure_core`
/// and format the report according to `options.normalized`.
pub fn evaluate_record_uv(
    record: &[u8],
    closed_u: Option<bool>,
    closed_v: Option<bool>,
    point: [f64; 3],
    options: EvaluateUvPtOptions,
    tolerance: f64,
) -> Result<EvaluateUvPtReport, EvaluateUvPtError> {
    let result = evaluate_record_uv_pt(record, closed_u, closed_v, point, tolerance)?;
    let message = format_uv_report(&result, options.normalized);
    Ok(EvaluateUvPtReport {
        result,
        create_point: options.create_point,
        normalized: options.normalized,
        message,
    })
}
