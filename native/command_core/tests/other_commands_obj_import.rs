//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `other_commands::obj_import::v1` (`OBJImport`, #972).

use narwhal_command_core::other_commands::obj_import::v1::*;
use narwhal_pure_core::obj_import::map_z_to_y_export;

const SESSION: u64 = 77;
const DOCUMENT: [u8; 16] = [9; 16];
const REVISION: u64 = 12;

fn corr(request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: SESSION,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

struct Driver {
    session: Session,
    next_req: u64,
    revision: u64,
}

impl Driver {
    fn new(options: ObjImportOptionsV1) -> Self {
        let (session, step) = Session::begin(InputV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(1, REVISION),
            operands: Vec::new(),
            family: FamilyInputV1 {
                operation: ObjImportOperationV1::ObjImport,
                options,
            },
        })
        .expect("begin succeeds");
        assert!(matches!(
            step.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::FilePath,
                ..
            }
        ));
        Self {
            session,
            next_req: 2,
            revision: REVISION,
        }
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr(self.next_req, self.revision),
                value: EventValueV1::Parsed(parsed),
            })
            .expect("accepted parsed event");
        self.next_req += 1;
        step
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(self.next_req, self.revision),
            value: EventValueV1::Parsed(parsed),
        });
        if res.is_ok() {
            self.next_req += 1;
        }
        res
    }

    fn reply_loaded(
        &mut self,
        req: &ServiceRequestV1,
        obj_bytes: &[u8],
        mtl_libraries: Vec<MtlLibraryPayloadV1>,
    ) -> StepV1 {
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr(self.next_req, self.revision),
                value: EventValueV1::ServiceReply(ServiceReplyV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: req.correlation,
                    result: FamilyServiceResultV1::ObjSourceLoaded {
                        obj_bytes: obj_bytes.to_vec(),
                        mtl_libraries,
                    },
                }),
            })
            .expect("accepted service reply");
        self.next_req += 1;
        step
    }
}

const TWO_GROUP_MTL_OBJ: &[u8] = b"\
mtllib colors.mtl
v 0 0 0
v 1 0 0
v 0 1 0
v 2 0 0
v 3 0 0
v 2 1 0
g LayerOne
usemtl Red
f 1 2 3
g LayerTwo
usemtl Green
f 4 5 6
";

const SAMPLE_MTL: &[u8] = b"\
newmtl Red
Kd 1.0 0.0 0.0
map_Kd red.png

newmtl Green
Kd 0.0 1.0 0.0
map_Kd green.png
";

#[test]
fn two_group_obj_with_groups_as_layers_creates_two_layers_and_applies_mtl_colors() {
    let mut drv = Driver::new(ObjImportOptionsV1::default());
    let step = drv.feed(ParsedInputV1::Text("GroupsAs=Layers".to_owned()));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::FilePath,
            options: ObjImportOptionsV1 {
                groups_as: GroupsAsV1::Layers,
                ..
            },
            diagnostic: None,
        }
    ));

    let step = drv.feed(ParsedInputV1::FilePath("model.obj".to_owned()));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::Options,
            ..
        }
    ));

    let req = match drv.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step = drv.reply_loaded(
        &req,
        TWO_GROUP_MTL_OBJ,
        vec![MtlLibraryPayloadV1 {
            name: "colors.mtl".to_owned(),
            bytes: SAMPLE_MTL.to_vec(),
        }],
    );
    assert_eq!(
        step.outcome.history_intent(),
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");

    match &plan.family {
        FamilyPlanV1::ObjImport {
            layers_to_create,
            groups_to_create,
            meshes,
            textures_ignored,
            ..
        } => {
            assert_eq!(layers_to_create, &["LayerOne", "LayerTwo"]);
            assert!(groups_to_create.is_empty());
            assert_eq!(*textures_ignored, 0);
            assert_eq!(meshes.len(), 2);
            assert_eq!(meshes[0].geometry_tag, MeshTagV1::Mesh);
            assert_eq!(meshes[0].layer_name.as_deref(), Some("LayerOne"));
            assert_eq!(meshes[0].color_rgb, Some([255, 0, 0]));
            assert_eq!(meshes[0].diffuse_texture.as_deref(), Some("red.png"));
            assert_eq!(meshes[1].geometry_tag, MeshTagV1::Mesh);
            assert_eq!(meshes[1].layer_name.as_deref(), Some("LayerTwo"));
            assert_eq!(meshes[1].color_rgb, Some([0, 255, 0]));
            assert_eq!(meshes[1].diffuse_texture.as_deref(), Some("green.png"));
        }
    }
    assert!(drv.session.is_closed());
}

#[test]
fn options_persist_across_prompts_and_control_colors_textures_and_map_y_to_z() {
    let mut drv = Driver::new(ObjImportOptionsV1::default());
    // Set options at FilePath prompt.
    drv.feed(ParsedInputV1::Text("GroupsAs=ObjectNames".to_owned()));
    drv.feed(ParsedInputV1::Text("IgnoreTextures=Yes".to_owned()));
    // Invalid option keeps prior valid options intact and re-prompts cleanly.
    let retry = drv.feed(ParsedInputV1::Text("UnknownOpt=1".to_owned()));
    match &retry.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::FilePath,
            options,
            diagnostic: Some(err),
        } => {
            assert!(err.retryable);
            assert_eq!(err.code, ErrorCodeV1::InvalidOption);
            assert_eq!(options.groups_as, GroupsAsV1::ObjectNames);
            assert!(options.ignore_textures);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Advance to Options prompt and update remaining options.
    drv.feed(ParsedInputV1::FilePath("y_up.obj".to_owned()));
    drv.feed(ParsedInputV1::SetColorFromMaterial(false));
    let after_axis = drv.feed(ParsedInputV1::SetMapYToZ(true));
    match after_axis.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::Options,
            options,
            diagnostic: None,
        } => {
            assert_eq!(options.groups_as, GroupsAsV1::ObjectNames);
            assert!(options.ignore_textures);
            assert!(!options.color_from_material);
            assert!(options.map_y_to_z);
        }
        other => panic!("expected Options AwaitInput, got {other:?}"),
    }
    assert_eq!(
        drv.session.options(),
        ObjImportOptionsV1 {
            groups_as: GroupsAsV1::ObjectNames,
            ignore_textures: true,
            color_from_material: false,
            map_y_to_z: true,
        }
    );

    let p0 = [1.0, 2.0, 3.0];
    let p1 = [4.0, -1.0, 2.0];
    let p2 = [0.0, 5.0, -2.0];
    let e0 = map_z_to_y_export(p0);
    let e1 = map_z_to_y_export(p1);
    let e2 = map_z_to_y_export(p2);
    let obj = format!(
        "mtllib colors.mtl\no Widget\nv {} {} {}\nv {} {} {}\nv {} {} {}\nusemtl Red\nf 1 2 3\n",
        e0[0], e0[1], e0[2], e1[0], e1[1], e1[2], e2[0], e2[1], e2[2]
    );

    let req = match drv.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step = drv.reply_loaded(
        &req,
        obj.as_bytes(),
        vec![MtlLibraryPayloadV1 {
            name: "colors.mtl".to_owned(),
            bytes: SAMPLE_MTL.to_vec(),
        }],
    );
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    match &plan.family {
        FamilyPlanV1::ObjImport {
            options,
            meshes,
            textures_ignored,
            ..
        } => {
            assert!(options.ignore_textures);
            assert!(!options.color_from_material);
            assert!(options.map_y_to_z);
            assert_eq!(*textures_ignored, 2);
            assert_eq!(meshes.len(), 1);
            assert_eq!(meshes[0].object_name.as_deref(), Some("Widget"));
            assert_eq!(meshes[0].color_rgb, None);
            assert_eq!(meshes[0].diffuse_texture, None);
            assert_eq!(meshes[0].vertices, vec![p0, p1, p2]);
        }
    }
}

#[test]
fn cancel_at_any_prompt_leaves_document_unchanged_and_options_persist_before_cancel() {
    // 1. Cancel at FilePath prompt.
    let mut d1 = Driver::new(ObjImportOptionsV1::default());
    d1.feed(ParsedInputV1::SetMapYToZ(true));
    assert!(d1.session.options().map_y_to_z);
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(s1.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(s1.outcome.history_intent(), HistoryIntentV1::NoNewRecord);
    assert!(d1.session.is_closed());
    assert_eq!(
        d1.try_feed(ParsedInputV1::Enter).expect_err("closed").code,
        ErrorCodeV1::AlreadyComplete
    );

    // 2. Enter at FilePath prompt also cancels.
    let mut d2 = Driver::new(ObjImportOptionsV1::default());
    let s2 = d2.feed(ParsedInputV1::Enter);
    assert_eq!(s2.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(s2.outcome.history_intent(), HistoryIntentV1::NoNewRecord);
    assert!(d2.session.is_closed());

    // 3. Cancel at Options prompt.
    let mut d3 = Driver::new(ObjImportOptionsV1::default());
    d3.feed(ParsedInputV1::FilePath("part.obj".to_owned()));
    d3.feed(ParsedInputV1::SetGroupsAs(GroupsAsV1::Groups));
    assert_eq!(d3.session.options().groups_as, GroupsAsV1::Groups);
    let s3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(s3.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(s3.outcome.history_intent(), HistoryIntentV1::NoNewRecord);
    assert!(d3.session.is_closed());

    // 4. Cancel while awaiting service reply.
    let mut d4 = Driver::new(ObjImportOptionsV1::default());
    d4.feed(ParsedInputV1::FilePath("part.obj".to_owned()));
    assert!(matches!(
        d4.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let s4 = d4.feed(ParsedInputV1::Cancel);
    assert_eq!(s4.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(s4.outcome.history_intent(), HistoryIntentV1::NoNewRecord);
    assert!(d4.session.is_closed());
}

#[test]
fn malformed_obj_and_bad_events_refuse_cleanly_with_no_record() {
    let mut drv = Driver::new(ObjImportOptionsV1::default());
    drv.feed(ParsedInputV1::FilePath("bad.obj".to_owned()));
    let req = match drv.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step = drv.reply_loaded(&req, b"v 0 0 0\nv 1 0 0\nf 1 2 99\n", Vec::new());
    assert_eq!(step.outcome.history_intent(), HistoryIntentV1::NoNewRecord);
    match step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::OutOfRangeIndex);
            error.validate().expect("emitted error is valid");
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(drv.session.is_closed());
}

#[test]
fn distinguishes_nonfinite_vs_malformed_and_enforces_stale_revision_and_error_validity() {
    // 1. Non-finite coordinate vs malformed vertex arity.
    let mut d_nan = Driver::new(ObjImportOptionsV1::default());
    d_nan.feed(ParsedInputV1::FilePath("nan.obj".to_owned()));
    let req_nan = match d_nan.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step_nan = d_nan.reply_loaded(
        &req_nan,
        b"v 0 NaN 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        Vec::new(),
    );
    match step_nan.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::NonFiniteCoordinate);
            error.validate().expect("valid error");
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    let mut d_bad = Driver::new(ObjImportOptionsV1::default());
    d_bad.feed(ParsedInputV1::FilePath("short.obj".to_owned()));
    let req_bad = match d_bad.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step_bad = d_bad.reply_loaded(&req_bad, b"v 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n", Vec::new());
    match step_bad.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MalformedObj);
            error.validate().expect("valid error");
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    // 2. Invalid request_id == 0 omits invalid correlation from ErrorV1 so validate() passes.
    let mut d_nil = Driver::new(ObjImportOptionsV1::default());
    let err = d_nil
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(0, REVISION),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .expect_err("request_id 0 refused");
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);
    assert!(err.correlation.is_none());
    err.validate()
        .expect("error with omitted invalid correlation validates");

    // 3. Stale revision when document advances during AwaitService.
    let mut d_stale = Driver::new(ObjImportOptionsV1::default());
    d_stale.feed(ParsedInputV1::FilePath("model.obj".to_owned()));
    let req_stale = match d_stale.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let stale_err = d_stale
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(d_stale.next_req, REVISION + 1),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: req_stale.correlation,
                result: FamilyServiceResultV1::ObjSourceLoaded {
                    obj_bytes: TWO_GROUP_MTL_OBJ.to_vec(),
                    mtl_libraries: Vec::new(),
                },
            }),
        })
        .expect_err("stale revision must be refused");
    assert_eq!(stale_err.code, ErrorCodeV1::StaleRevision);

    // 4. PlanV1::validate rejects oversized layer name.
    let bad_plan = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(1, REVISION),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::ObjImport {
            path: "model.obj".to_owned(),
            options: ObjImportOptionsV1::default(),
            layers_to_create: vec!["x".repeat(MAX_TEXT_BYTES + 1)],
            groups_to_create: Vec::new(),
            meshes: Vec::new(),
            textures_ignored: 0,
        },
    };
    assert_eq!(
        bad_plan.validate().expect_err("oversized layer name").code,
        ErrorCodeV1::LimitExceeded
    );

    // 5. MTL non-finite coordinate reports FamilyFieldV1::MtlPayload.
    let mut d_mtl = Driver::new(ObjImportOptionsV1::default());
    d_mtl.feed(ParsedInputV1::FilePath("mtl_nan.obj".to_owned()));
    let req_mtl = match d_mtl.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step_mtl = d_mtl.reply_loaded(
        &req_mtl,
        b"mtllib bad.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        vec![MtlLibraryPayloadV1 {
            name: "bad.mtl".to_owned(),
            bytes: b"newmtl M\nKd 1.0 inf 0.0\n".to_vec(),
        }],
    );
    match step_mtl.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::NonFiniteCoordinate);
            assert_eq!(error.field, FamilyFieldV1::MtlPayload);
        }
        other => panic!("expected Refused, got {other:?}"),
    }
}
