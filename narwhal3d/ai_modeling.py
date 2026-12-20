"""Exact-CAD SDK adapter for Rust-approved modeling batches.

Python is unavoidable here: Blender/rhino3dm document wrappers, OCCT producers,
selection and Undo are Python APIs. Rust owns schemas, dependencies, authorization,
resource limits, replay prevention and canonical result acceptance. No text command,
eval, shell, file access or alternative agent/planner lives in this adapter.
"""
from . import ai_assistant


_CURVE_DETAIL_PAGE_CODES = frozenset((
    'object_not_found', 'curve_required', 'curve_nurbs_unavailable',
    'invalid_curve_detail_page_arguments', 'revision_token_required',
    'stale_revision_token', 'start_out_of_range', 'page_byte_budget_exceeded',
    'invalid_object_id', 'invalid_curve_degree', 'invalid_control_point_count',
    'invalid_knot_count', 'invalid_control_point', 'invalid_control_point_weight',
    'invalid_knot_value', 'non_monotonic_knots', 'invalid_document_fingerprint',
))

_ALLOWLISTED_COMMAND_CODES = frozenset((
    'command_not_allowlisted', 'unknown_command_option',
    'invalid_command_option_type', 'invalid_command_option_value',
    'missing_command_option', 'missing_command_point', 'invalid_command_point',
    'unexpected_command_prompt', 'invalid_command_object_id',
    'duplicate_command_object', 'missing_command_object',
    'command_exact_representation_required',
))


class ModelingReader:
    """Opt-in MCP host adapter. Metadata consent alone cannot construct this reader."""
    modeling_tools = frozenset(('narwhal.revolved_profile_design', 'narwhal.model', 'narwhal.negative_space_design', 'narwhal.model_result', 'narwhal.model_cancel', 'narwhal.inspect', 'narwhal.measure', 'narwhal.frame', 'narwhal.view', 'narwhal.curve_samples', 'narwhal.compare_curves', 'narwhal.pinned_read', 'narwhal.export', 'narwhal.export_result', 'narwhal.save', 'narwhal.save_as', 'narwhal.open', 'narwhal.import', 'narwhal.file_action_result', 'narwhal.capture_view', 'narwhal.capture_view_result', 'narwhal.receipt_timeline', 'narwhal.recipe_lineage', 'narwhal.surface_net_variation', 'narwhal.reconcile_resume', 'narwhal.draft', 'narwhal.parameter_template', 'narwhal.parameter_answers', 'narwhal.capabilities', 'narwhal.rail_pipe_design', 'narwhal.compare_candidates', 'narwhal.select', 'narwhal.curve_detail_page', 'narwhal.clearance_report', 'narwhal.surface_samples', 'narwhal.section_curve_family', 'narwhal.loft_input_report', 'narwhal.context_pack'))
    def __init__(self, app, version, document_session, scope_check, *, library_path=None):
        from .automation_tools import ApplicationReader
        self._reader = ApplicationReader(app, version)
        self._app, self._document_session, self._scope_check = app, document_session, scope_check
        state = ai_assistant.AssistantState(provider=ai_assistant.set_provider('openai_compatible', 'mcp-local-reviewed', 'http://localhost/v1'))
        self._workflow = ai_assistant.WorkflowSession(state, document_session, allow_reads=True, library_path=library_path)
        self._export_timer = None
        self._file_action_timer = None
        self._in_file_action = False
        self._close_pending = False
        self._visual_pending = None

    def validate(self, tool, arguments):
        from .automation_tools import ReadError, validate_arguments
        if tool not in self.modeling_tools:
            return validate_arguments(tool,arguments)
        if not self._workflow._handle:
            raise ReadError('read_failed')
        try:
            self._workflow._exchange(dict(op='validate_modeling_mcp', name=tool, arguments=arguments))
        except ai_assistant.WorkflowUnavailable as exc:
            code = str(exc)
            if code == 'capability_manifest_unsupported_version' or code in _ALLOWLISTED_COMMAND_CODES or code in ('path_arguments_not_allowed', 'invalid_file_action_arguments'):
                raise ReadError(code) from None
            raise ReadError('invalid_arguments') from None

    def _retry_advice(self, *, domain, binding, request_id=None, status=None, code=None, is_error=False):
        return self._workflow._exchange(dict(
            op='resolve_retry_guidance',
            binding=binding,
            domain=domain,
            request_id=request_id,
            status=status,
            code=code,
            is_error=is_error,
        ))['advice']

    @staticmethod
    def _operator_registered(bpy_mod, rna_idname, category, name):
        """Probe actual Blender operator registration without invoking it.

        `hasattr(bpy.ops.<category>, <name>)` is not a registration check
        because Blender's `bpy.ops` dynamically constructs a callable wrapper
        for any attribute name. Require both the registered `bpy.types` class
        and a live RNA lookup via `get_rna_type()`, failing closed on absence.
        """
        try:
            types = getattr(bpy_mod, 'types', None)
            if types is None or getattr(types, rna_idname, None) is None:
                return False
            ops = getattr(bpy_mod, 'ops', None)
            sub = getattr(ops, category, None) if ops is not None else None
            op = getattr(sub, name, None) if sub is not None else None
            if op is None:
                return False
            get_rna = getattr(op, 'get_rna_type', None)
            if not callable(get_rna):
                return False
            return get_rna() is not None
        except Exception:
            return False

    def _host_hooks(self):
        """Observe actual current-session host hooks; unobserved = unavailable.

        Probes only, never invokes a dialog or operator: the modeling review
        operator must be registered in a non-background session, a destination
        file-dialog backend must exist, and capture/frame need this app's
        active pane (the conditions capture_view/frame_objects enforce).
        Any probe failure reports the hook unavailable, never present.
        """
        hooks = dict(modeling_review=False, export_destination=False,
                     viewport_capture=False, frame_view=False, file_actions=False)
        try:
            import bpy
            background = bool(getattr(bpy.app, 'background', True))
            from . import filedialog
            dialog_ready = (not background and filedialog.backend() is not None)
            hooks['export_destination'] = dialog_ready
            hooks['file_actions'] = dialog_ready
            hooks['modeling_review'] = (
                not background
                and self._operator_registered(
                    bpy, 'NARWHAL_OT_ai_modeling_approval', 'narwhal', 'ai_modeling_approval'
                )
            )
            if not background:
                from . import ui
                area_of = getattr(ui, 'active_pane_area', None)
                area = area_of() if callable(area_of) else None
                same_app = getattr(ui, 'app_state', None) is self._app
                hooks['viewport_capture'] = bool(same_app and area is not None
                                                 and getattr(area, 'type', None) == 'VIEW_3D')
                hooks['frame_view'] = bool(same_app and area is not None)
        except Exception:
            pass
        return hooks

    def read(self, tool, arguments):
        from .automation_tools import ReadError
        self._scope_check()
        if tool not in self.modeling_tools:
            return self._reader.read(tool, arguments)
        self.validate(tool, arguments)
        if tool == 'narwhal.receipt_timeline':
            return self._workflow._exchange(dict(op='receipt_timeline'))
        if tool == 'narwhal.surface_net_variation':
            try:
                result = self._workflow._exchange(dict(op='surface_net_variation', request=arguments))
                self._scope_check()
                return result
            except ai_assistant.WorkflowUnavailable:
                raise ReadError('invalid_arguments') from None
        if tool == 'narwhal.draft':
            try:
                return self._workflow._exchange(dict(
                    op='candidate_draft',
                    binding=self._workflow._binding(self._document_session),
                    request_id=arguments['request_id'],
                    request=arguments['draft'],
                ))
            except ai_assistant.WorkflowUnavailable as exc:
                code = exc.args[0] if exc.args else 'draft_unavailable'
                return dict(status='refused', applied=False, code=code)
        if tool in ('narwhal.parameter_template', 'narwhal.parameter_answers'):
            op = 'external_parameter_template' if tool == 'narwhal.parameter_template' else 'external_parameter_answers'
            doc_units = context(self._app, self._document_session).get('units')
            try:
                return self._workflow._exchange(dict(
                    op=op,
                    binding=self._workflow._binding(self._document_session),
                    document_units=doc_units,
                    **arguments,
                ))
            except ai_assistant.WorkflowUnavailable as exc:
                code = exc.args[0] if exc.args else 'invalid_arguments'
                raise ReadError(code) from None

        if tool == 'narwhal.capabilities':
            try:
                # This reader exists only under modeling opt-in, so report the
                # modeling scope with hooks observed from this actual host
                # (missing hook = named blocker in Rust) and per-batch local
                # review. Provider arguments cannot inject hooks: only
                # expected_version is forwarded from them.
                result = self._workflow._exchange(dict(
                    op='capability_manifest', scope='modeling',
                    hooks=self._host_hooks(), local_review_required=True,
                    **{key: value for key, value in arguments.items()
                       if key == 'expected_version'}))
                return result['manifest']
            except ai_assistant.WorkflowUnavailable:
                raise ReadError('read_failed') from None
        if tool == 'narwhal.capture_view_result':
            try:
                return self._workflow._exchange(dict(op='external_visual_result',binding=self._workflow._binding(self._document_session),**arguments))
            except ai_assistant.WorkflowUnavailable:
                raise ReadError('object_not_found') from None
        if tool == 'narwhal.capture_view':
            return self._stage_visual(arguments)
        if tool == 'narwhal.export_result':
            try:
                return self._workflow._exchange(dict(op='external_export_result',binding=self._workflow._binding(self._document_session),**arguments))
            except ai_assistant.WorkflowUnavailable:
                raise ReadError('object_not_found') from None
        if tool == 'narwhal.export':
            return self._stage_export(arguments)
        if tool == 'narwhal.file_action_result':
            try:
                return self._workflow._exchange(dict(op='external_file_action_result',binding=self._workflow._binding(self._document_session),**arguments))
            except ai_assistant.WorkflowUnavailable:
                raise ReadError('object_not_found') from None
        if tool in ('narwhal.save', 'narwhal.save_as', 'narwhal.open', 'narwhal.import'):
            return self._stage_file_action(tool, arguments)
        if tool == 'narwhal.compare_candidates':
            try:
                result = self._workflow._exchange(dict(op='compare_candidates', **arguments))
                self._scope_check()
                return result
            except ai_assistant.WorkflowUnavailable as exc:
                code = exc.args[0] if exc.args else 'invalid_arguments'
                raise ReadError(code) from None
        if tool == 'narwhal.curve_detail_page':
            try:
                result = curve_detail_page(self._app, self._workflow, **arguments)
            except (ValueError, ai_assistant.WorkflowUnavailable) as exc:
                code = exc.args[0] if exc.args and type(exc.args[0]) is str else ''
                if code == 'object_not_found':
                    raise ReadError('object_not_found') from None
                if code in _CURVE_DETAIL_PAGE_CODES:
                    self._scope_check()
                    return dict(available=False, code=code, geometry_changed=False)
                raise ReadError('read_failed') from None
            except Exception:
                raise ReadError('read_failed') from None
            self._scope_check()
            return result
        if tool == 'narwhal.section_curve_family':
            try:
                return self._workflow._exchange(dict(op='compile_section_curve_family', arguments=arguments))
            except ai_assistant.WorkflowUnavailable:
                raise ReadError('invalid_arguments') from None
        if tool == 'narwhal.rail_pipe_design':
            try:
                return self._workflow._exchange(dict(op='compile_rail_pipe_design', request=arguments))['packet']
            except ai_assistant.WorkflowUnavailable:
                raise ReadError('read_failed') from None
        if tool in ('narwhal.curve_samples','narwhal.compare_curves'):
            try:
                result = (sample_curve(self._app,**arguments) if tool == 'narwhal.curve_samples' else
                          compare_curves_approx(self._app,self._workflow,**arguments))
                self._scope_check()
                return result
            except Exception:
                raise ReadError('read_failed') from None
        if tool == 'narwhal.surface_samples':
            try:
                result = sample_surface(self._app, self._workflow, self._document_session, **arguments)
                self._scope_check()
                return result
            except Exception:
                raise ReadError('read_failed') from None
        if tool == 'narwhal.loft_input_report':
            try:
                result = loft_input_report(self._app, self._workflow, self._document_session, **arguments)
                self._scope_check()
                return result
            except Exception:
                raise ReadError('read_failed') from None
        if tool == 'narwhal.frame':
            try:
                result = frame_objects(self._app,self._workflow,**arguments)
                self._scope_check()
                return result
            except Exception:
                raise ReadError('read_failed') from None
        if tool == 'narwhal.view':
            try:
                result = set_view(self._app, self._workflow, **arguments)
                self._scope_check()
                return result
            except ValueError as exc:
                code = exc.args[0] if exc.args and type(exc.args[0]) is str else 'view_unavailable'
                raise ReadError('application_unavailable' if code == 'view_unavailable' else 'read_failed') from None
            except Exception:
                raise ReadError('read_failed') from None
        if tool == 'narwhal.select':
            try:
                result = select_objects(self._app,self._workflow,**arguments)
                self._scope_check()
                return result
            except ValueError as exc:
                code = exc.args[0] if exc.args and type(exc.args[0]) is str else 'selection_unavailable'
                if code in ('object_not_found', 'invalid_arguments', 'selection_unavailable'):
                    raise ReadError(code) from None
                raise ReadError('selection_unavailable') from None
            except Exception:
                raise ReadError('selection_unavailable') from None
        if tool == 'narwhal.inspect':
            return inspect_object(self._app, arguments['object_id'], include_edges=True)
        if tool == 'narwhal.pinned_read':
            result = execute_pinned_read(self._app, self._workflow, self._document_session, arguments)
            self._scope_check()
            return result
        if tool == 'narwhal.recipe_lineage':
            try:
                result = read_recipe_lineage(self._app, self._workflow, arguments['object_id'])
                self._scope_check()
                return result
            except Exception:
                raise ReadError('read_failed') from None
        if tool == 'narwhal.reconcile_resume':
            try:
                result = reconcile_resume(
                    self._app, self._workflow, self._document_session,
                    arguments['capsule_json'], read_budget=arguments.get('read_budget'))
                self._scope_check()
                return result
            except Exception:
                raise ReadError('read_failed') from None
        if tool == 'narwhal.measure':
            return measure_objects(self._app, arguments['left'], arguments['right'])
        if tool == 'narwhal.clearance_report':
            return clearance_report(
                self._app, self._workflow, self._document_session,
                arguments['pairs'], arguments['threshold'],
                scope_check=self._scope_check,
            )
        if tool == 'narwhal.context_pack':
            return self._read_context_pack(arguments)
        workflow = self._workflow
        doc = self._document_session
        binding = workflow._binding(doc)
        if tool == 'narwhal.model_result':
            try:
                return workflow._exchange(dict(op='external_modeling_result', binding=binding, **arguments))
            except ai_assistant.WorkflowUnavailable:
                raise ReadError('object_not_found') from None
        if tool == 'narwhal.model_cancel':
            try:
                outcome = workflow._exchange(dict(op='cancel_external_modeling', binding=binding, **arguments))
            except ai_assistant.WorkflowUnavailable:
                raise ReadError('object_not_found') from None
            if outcome.get('status') == 'cancelled':
                from . import ui
                pending = ui._ai.get('modeling_pending')
                if (pending is not None and pending.get('external')
                        and pending.get('workflow') is workflow
                        and pending.get('descriptor', {}).get('ticket', {}).get('call_id') == arguments['request_id']):
                    # Rust reports cancelled only before consume (consumed is
                    # too_late), so an approved-but-unpolled job has not run
                    # consume yet; closing it cannot interrupt publication,
                    # and detaching it prevents the poll timer from failing
                    # consume and invalidating unrelated chat state.
                    job = pending.get('job')
                    if job is not None:
                        try:
                            job.close()
                        except Exception:
                            pass
                    # Identity-guarded detach (cf. ui._ai_finish_modeling): a
                    # job.close() side effect must not lose a newer pending
                    # entry, and only an approved job set state to 'sending'.
                    if ui._ai.get('modeling_pending') is pending:
                        ui._ai.pop('modeling_pending', None)
                        state = ui._ai.get('state')
                        if job is not None and state is not None and getattr(state, 'status', None) == 'sending':
                            state.status = 'connected'
            return outcome
        from . import ui
        if ui._ai.get('external_export_pending') or ui._ai.get('external_file_action_pending') or ui._ai.get('modeling_pending') or ui._ai.get('review_batch') or ui._ai.get('visual_pending') or ui._ai['state'].status == 'sending':
            advice = self._retry_advice(domain='modeling', binding=binding,
                                        request_id=arguments.get('request_id'), status='busy')
            return dict(status='busy', applied=False, recovery_advice=advice)
        stage_op = ('external_revolved_profile_design' if tool == 'narwhal.revolved_profile_design' else
                    'external_negative_space_design'
                    if tool == 'narwhal.negative_space_design' else 'external_modeling')
        try:
            descriptor = workflow._exchange(dict(op=stage_op, binding=binding,
                context=context(self._app, doc), **arguments))
        except ai_assistant.WorkflowUnavailable as exc:
            native_code = str(exc) or 'modeling_replayed_or_unavailable'
            advice = self._retry_advice(domain='modeling', binding=binding,
                                        request_id=arguments.get('request_id'), status='refused',
                                        code=native_code, is_error=True)
            return dict(status='refused', applied=False, code='modeling_replayed_or_unavailable',
                        guidance='Poll model_result using the original request_id; do not retry applied mutations.',
                        recovery_advice=advice)
        pending = dict(external=True, descriptor=descriptor, workflow=workflow,
                       document_session=doc, scope_check=self._scope_check)
        ui._ai['modeling_pending'] = pending
        ui.bpy.ops.narwhal.ai_modeling_approval('INVOKE_DEFAULT')
        return dict(status='awaiting_local_review', request_id=arguments['request_id'],
                    applied=False, poll_tool='narwhal.model_result')

    def _stage_export(self,arguments):
        from . import ui
        binding=self._workflow._binding(self._document_session)
        if self._export_timer is not None or self._file_action_timer is not None or any(ui._ai.get(key) for key in (
                'modeling_pending','review_batch','visual_pending','external_export_pending','external_file_action_pending')):
            advice = self._retry_advice(domain='export', binding=binding,
                                        request_id=arguments.get('request_id'), status='busy')
            return dict(status='busy',exported=False,recovery_advice=advice)
        try:
            descriptor=self._workflow._exchange(dict(op='external_export',binding=binding,
                request_id=arguments['request_id'],request=arguments['export'],context=context(self._app,self._document_session)))
        except ai_assistant.WorkflowUnavailable as exc:
            native_code = str(exc) or 'export_replayed_or_unavailable'
            advice = self._retry_advice(domain='export', binding=binding,
                                        request_id=arguments.get('request_id'), status='refused',
                                        code=native_code, is_error=True)
            return dict(status='refused',exported=False,code='export_replayed_or_unavailable',
                        guidance='Poll export_result with the original request_id; never retry an export after timeout.',
                        recovery_advice=advice)
        pending=dict(reader=self,request_id=arguments['request_id'])
        ui._ai['external_export_pending']=pending
        def run_export():
            try:
                self._scope_check()
                export_with_local_destination(self._app,self._workflow,None,arguments['request_id'],
                    self._document_session,self._scope_check,external=True)
            except Exception:
                try:
                    self._workflow._exchange(dict(op='abort_external_export',binding=binding,request_id=arguments['request_id']))
                except Exception:
                    pass  # a disconnected/closed native session has no surviving authority
            finally:
                self._export_timer=None
                if ui._ai.get('external_export_pending') is pending:
                    ui._ai.pop('external_export_pending',None)
            return None
        self._export_timer=run_export
        try:
            ui.bpy.app.timers.register(run_export,first_interval=.2)
        except Exception:
            self._export_timer=None
            if ui._ai.get('external_export_pending') is pending:
                ui._ai.pop('external_export_pending',None)
            self._workflow._exchange(dict(op='abort_external_export',binding=binding,request_id=arguments['request_id']))
            return self._workflow._exchange(dict(op='external_export_result',binding=binding,request_id=arguments['request_id']))
        return descriptor

    def _stage_file_action(self, tool, arguments):
        from . import ui
        binding = self._workflow._binding(self._document_session)
        kind = tool.split('.', 1)[1]
        if self._file_action_timer is not None or self._export_timer is not None or any(ui._ai.get(key) for key in (
                'modeling_pending', 'review_batch', 'visual_pending', 'external_export_pending', 'external_file_action_pending')):
            advice = self._retry_advice(domain='file_action', binding=binding,
                                        request_id=arguments.get('request_id'), status='busy')
            return dict(status='busy', completed=False, recovery_advice=advice)
        doc_state = _file_action_doc_state(self._app)
        try:
            descriptor = self._workflow._exchange(dict(
                op='external_file_action', binding=binding,
                request_id=arguments['request_id'], kind=kind,
                context=context(self._app, self._document_session), doc_state=doc_state))
        except ai_assistant.WorkflowUnavailable as exc:
            native_code = str(exc) or 'file_action_replayed_or_unavailable'
            advice = self._retry_advice(domain='file_action', binding=binding,
                                        request_id=arguments.get('request_id'), status='refused',
                                        code=native_code, is_error=True)
            return dict(status='refused', completed=False, code='file_action_replayed_or_unavailable',
                        guidance='Poll file_action_result with the original request_id; never replay file actions after timeout.',
                        recovery_advice=advice)
        if descriptor.get('status') == 'refused':
            return descriptor
        pending = dict(reader=self, request_id=arguments['request_id'], kind=kind)
        ui._ai['external_file_action_pending'] = pending
        replay_state = {}

        def run_file_action():
            if self._file_action_timer is not run_file_action or ui._ai.get('external_file_action_pending') is not pending:
                return None
            finished = True
            self._in_file_action = True
            try:
                self._scope_check()
                outcome = file_action_with_local_consent(
                    self._app, self._workflow, None, arguments['request_id'], kind,
                    self._document_session, self._scope_check, external=True,
                    replay=run_file_action, replay_state=replay_state)
                if outcome is _FILE_ACTION_PENDING:
                    finished = False
                    return None
            except Exception:
                try:
                    self._workflow._exchange(dict(
                        op='abort_external_file_action', binding=binding,
                        request_id=arguments['request_id']))
                except Exception:
                    pass
            finally:
                self._in_file_action = False
                if finished:
                    self._file_action_timer = None
                    if ui._ai.get('external_file_action_pending') is pending:
                        ui._ai.pop('external_file_action_pending', None)
                    if self._close_pending:
                        self._close_pending = False
                        self._workflow.close()
            return None

        self._file_action_timer = run_file_action
        try:
            ui.bpy.app.timers.register(run_file_action, first_interval=.2)
        except Exception:
            self._file_action_timer = None
            if ui._ai.get('external_file_action_pending') is pending:
                ui._ai.pop('external_file_action_pending', None)
            self._workflow._exchange(dict(
                op='abort_external_file_action', binding=binding,
                request_id=arguments['request_id']))
            return self._workflow._exchange(dict(
                op='external_file_action_result', binding=binding,
                request_id=arguments['request_id']))
        return descriptor

    def _stage_visual(self,arguments):
        from . import ui
        state=ui._ai.get('state')
        binding=self._workflow._binding(self._document_session)
        if any(ui._ai.get(key) for key in (
                'modeling_pending','review_batch','visual_pending','external_export_pending','external_file_action_pending')) or (
                state is not None and state.status=='sending'):
            advice = self._retry_advice(domain='visual', binding=binding,
                                        request_id=arguments.get('request_id'), status='busy')
            return dict(status='busy',shared=False,recovery_advice=advice)
        ctx=context(self._app,self._document_session)
        try:
            descriptor=self._workflow._exchange(dict(op='external_visual',binding=binding,
                request_id=arguments['request_id'],context=ctx))
        except ai_assistant.WorkflowUnavailable as exc:
            native_code = str(exc) or 'visual_replayed_or_unavailable'
            advice = self._retry_advice(domain='visual', binding=binding,
                                        request_id=arguments.get('request_id'), status='refused',
                                        code=native_code, is_error=True)
            return dict(status='refused',shared=False,code='visual_replayed_or_unavailable',
                        guidance='Poll capture_view_result with the original request_id; never replay image requests.',
                        recovery_advice=advice)
        pending=dict(external=True,reader=self,workflow=self._workflow,
            document_session=self._document_session,scope_check=self._scope_check,
            request_id=arguments['request_id'],context=ctx)
        self._visual_pending=pending
        ui._ai['visual_pending']=pending
        try:
            op_result=ui.bpy.ops.narwhal.ai_visual_consent('INVOKE_DEFAULT')
        except Exception:
            op_result={'CANCELLED'}
        if op_result=={'CANCELLED'} and ui._ai.get('visual_pending') is pending:
            ui._ai.pop('visual_pending',None)
            self._visual_pending=None
            try:
                self._workflow._exchange(dict(op='abort_external_visual',binding=binding,
                    request_id=arguments['request_id'],code='viewport_capture_unavailable'))
            except Exception:
                pass
            return self._workflow._exchange(dict(op='external_visual_result',binding=binding,
                request_id=arguments['request_id']))
        return descriptor

    def close(self):
        if self._export_timer is not None or self._file_action_timer is not None or self._visual_pending is not None:
            from . import ui
            if self._export_timer is not None:
                if ui.bpy.app.timers.is_registered(self._export_timer):
                    ui.bpy.app.timers.unregister(self._export_timer)
                self._export_timer=None
                pending=ui._ai.get('external_export_pending')
                if pending and pending.get('reader') is self:
                    ui._ai.pop('external_export_pending',None)
            if self._file_action_timer is not None:
                if ui.bpy.app.timers.is_registered(self._file_action_timer):
                    ui.bpy.app.timers.unregister(self._file_action_timer)
                self._file_action_timer = None
                pending = ui._ai.get('external_file_action_pending')
                if pending and pending.get('reader') is self:
                    ui._ai.pop('external_file_action_pending', None)
            if self._visual_pending is not None:
                visual_pending=ui._ai.get('visual_pending')
                if visual_pending and visual_pending.get('reader') is self:
                    ui._ai.pop('visual_pending',None)
                    finish_cb=getattr(ui,'_ai_finish_visual_capture',None)
                    if finish_cb is not None and ui.bpy.app.timers.is_registered(finish_cb):
                        ui.bpy.app.timers.unregister(finish_cb)
                self._visual_pending=None
        if self._in_file_action:
            self._close_pending = True
            return
        self._workflow.close()

    def _read_context_pack(self, arguments):
        """MCP consumer for ``narwhal.context_pack``.

        ``arguments`` is the registered selection schema (object_ids /
        read_kinds / budget_bytes / opt-ins only). Trusted reads are gathered
        from the ApplicationReader and assembled by the Rust builder via the
        host-only ``build_context_pack`` op; the returned value is that exact
        bounded native pack, never a raw reads request.
        """
        try:
            return build_context_pack_with_workflow(
                self._workflow, self._reader, self._app, arguments,
                scope_check=self._scope_check)
        except ContextPackRefused as exc:
            return dict(code=exc.code, available=False, applied=False)


class ContextPackRefused(Exception):
    """Native context-pack refusal with its stable Rust code."""

    def __init__(self, code):
        super().__init__(code)
        self.code = code


def _context_pack_fingerprint(app):
    """Local encoded-document digest bracketing a read set; never returned.

    Same SDK Encode image ``context()`` hashes locally. Returns None only
    when no app/Encode is available (offline fixtures); real hosts bracket.
    """
    if app is None:
        return None
    try:
        import hashlib
        image = app.model.file.Encode()
        if isinstance(image, str):
            image = image.encode('ascii')
        if type(image) is not bytes or not image:
            return None
        return hashlib.sha256(image).hexdigest()
    except Exception:
        return None


def validate_context_pack_selection(workflow, arguments):
    """Validate a selection through the native validator; return its normalized form.

    Selection policy (allowed fields, UUID shape, duplicates, read-kind
    enum, object/budget limits) lives solely in Rust
    ``ContextPackSelection`` -- Python mirrors none of it. The native
    ``validate_context_pack_selection`` op applies strict deserialization
    plus ``validate()`` and returns the normalized selection with defaults
    filled. Raises :class:`ContextPackRefused` with the stable native code
    for invalid/forged selections and under-minimum budgets, and
    ``ReadError('invalid_arguments')`` for a non-object transport shape.
    """
    from .automation_tools import ReadError
    if type(arguments) is not dict:
        raise ReadError('invalid_arguments')
    try:
        result = workflow._exchange(
            {'op': 'validate_context_pack_selection', 'arguments': arguments})
    except ai_assistant.WorkflowUnavailable as exc:
        code = str(exc)
        if code in ('invalid_context_pack_arguments', 'context_pack_budget_too_small'):
            raise ContextPackRefused(code) from None
        raise
    selection = result.get('selection') if isinstance(result, dict) else None
    if not isinstance(selection, dict):
        raise ContextPackRefused('context_pack_unavailable')
    return selection


def gather_context_pack_reads(reader, app, selection):
    """Gather trusted SDK observations for exactly the selected IDs.

    Scalar facts come from the existing ``narwhal.object_summary`` reader;
    curve detail, when requested, from ``inspect_object`` on the same app.
    Unavailable objects keep their static read code. Selection/layer facts
    are gathered only when that read kind is requested and opted in.
    """
    from .automation_tools import ReadError
    reads = []
    want_detail = 'curve_detail' in selection['read_kinds']
    for oid in selection['object_ids']:
        try:
            summary = reader.read('narwhal.object_summary', {'object_id': oid})
        except ReadError as exc:
            code = exc.args[0] if exc.args else None
            reads.append({'object_id': oid, 'scalar_facts': None,
                          'detail_facts': None, 'revision_tag': None,
                          'unavailable': code if type(code) is str and code else 'read_failed'})
            continue
        detail = None
        if want_detail and app is not None:
            try:
                inspected = inspect_object(app, oid)
            except Exception:
                inspected = None
            if (isinstance(inspected, dict) and inspected.get('available', True) is not False
                    and inspected.get('code') != 'object_not_found'):
                detail = inspected
        reads.append({'object_id': oid, 'scalar_facts': summary,
                      'detail_facts': detail,
                      'revision_tag': summary.get('revision_token') if isinstance(summary, dict) else None,
                      'unavailable': None})
    selection_facts = layer_facts = None
    if selection['include_selection'] and 'selection' in selection['read_kinds']:
        try:
            selection_facts = reader.read('narwhal.selection_summary', {})
        except Exception:
            selection_facts = None
    if selection['include_layer'] and 'layer' in selection['read_kinds']:
        try:
            layer_facts = reader.read('narwhal.layers', {'offset': 0, 'limit': 32})
        except Exception:
            layer_facts = None
    return reads, selection_facts, layer_facts


def build_context_pack_with_workflow(workflow, reader, app, arguments, *, scope_check=None):
    """Shared bounded-pack delivery for the MCP and in-app consumers.

    Validates the selection via the native validator (no Python selection
    policy), brackets trusted gathering with the local encoded-document
    fingerprint, then returns the Rust builder's exact pack. Raises
    ContextPackRefused for native validation/budget/stale codes.
    """
    from .automation_tools import ReadError
    selection = validate_context_pack_selection(workflow, arguments)
    before = _context_pack_fingerprint(app)
    reads, selection_facts, layer_facts = gather_context_pack_reads(reader, app, selection)
    if scope_check is not None:
        scope_check()
    after = _context_pack_fingerprint(app)
    if app is not None and (before is None or after is None):
        # A real host read set must be bracketed by local document equality;
        # an unbracketed composite is refused, never built.
        raise ReadError('read_failed')
    request = dict(reads=reads, read_kinds=selection['read_kinds'],
                   budget_bytes=selection['budget_bytes'],
                   include_selection=selection['include_selection'],
                   include_layer=selection['include_layer'],
                   document_fingerprint_before=before,
                   document_fingerprint_after=after,
                   selection_facts=selection_facts, layer_facts=layer_facts)
    try:
        result = workflow._exchange({'op': 'build_context_pack', 'request': request})
    except ai_assistant.WorkflowUnavailable as exc:
        code = str(exc)
        if code in ('context_pack_budget_too_small', 'context_pack_stale_document',
                    'invalid_context_pack_arguments', 'context_pack_mixed_revisions'):
            raise ContextPackRefused(code) from None
        raise
    pack = result.get('pack') if isinstance(result, dict) else None
    if not isinstance(pack, dict) or pack.get('budget_bytes') != selection['budget_bytes']:
        raise ContextPackRefused('context_pack_unavailable')
    return pack


def context(app, document_session):
    # Encode is the SDK's authoritative persisted document image, not a viewport
    # mesh or metadata revision. The digest stays local, never enters tool context.
    import hashlib
    from .ai_box import context as append_context
    ai_assistant.WorkflowSession._main_thread()
    append = append_context(app, document_session)
    image = app.model.file.Encode()
    fingerprint = hashlib.sha256(image.encode('ascii')).hexdigest()
    return dict(document_session=document_session, fingerprint=fingerprint,
                units=append['units'], tolerance=append['tolerance'],
                command_idle=append['command_idle'], undo_ready=append['undo_ready'],
                layer_available=append['layer_available'], undo_top_serial=app.ctx.undo.top_serial)


def inspect_geometry(geom, tolerance, *, probe_profile=False, surface_net=True, curve_net=True):
    from . import bridge, kernel
    from .kernel import occt_backend as occt
    import rhino3dm as r3
    if geom is None or not geom.IsValid:
        raise ValueError('invalid_geometry')
    box = geom.GetBoundingBox()
    facts = dict(valid=True, type=type(geom).__name__,
                 bounds=[[box.Min.X, box.Min.Y, box.Min.Z], [box.Max.X, box.Max.Y, box.Max.Z]],
                 solid=False, airtight=False)
    if isinstance(geom, r3.Curve):
        facts.update(closed=bool(geom.IsClosed), planar=bool(geom.IsPlanar(tolerance)), degree=geom.Degree)
        if probe_profile and curve_net:
            nurbs = geom.ToNurbsCurve()
            if len(nurbs.Points) <= 64 and len(nurbs.Knots) <= 70:
                facts['nurbs'] = dict(available=True, degree=nurbs.Degree, closed=bool(nurbs.IsClosed),
                    points=[[p.X,p.Y,p.Z,p.W] for p in nurbs.Points], knots=list(nurbs.Knots),
                    coordinates='homogeneous_xw_yw_zw_w', knot_convention='openNURBS_omit_two_superfluous_end_knots')
            else:
                facts['nurbs'] = dict(available=False, code='curve_detail_limit', control_point_count=len(nurbs.Points))
        if probe_profile and facts['closed'] and facts['planar']:
            # SDK-only exact downstream check: closure alone admits crossing loops.
            # The temporary extrusion is never published or substituted for a curve.
            probe = None
            try:
                from . import analysis
                plane = analysis.curve_plane(geom)
                if plane is None:
                    raise ValueError('curve_plane_unavailable')
                probe = bridge.extrude_curve(geom, max(1.0,tolerance*100),
                    direction=list(plane[1]), solid=True)
                shape = bridge._occt_operand(probe)
                facts['profile_usable_for_solid'] = bool(shape is not None and occt.is_airtight(shape))
            except Exception:
                facts['profile_usable_for_solid'] = False
            finally:
                if probe is not None:
                    key, master = kernel.master_key_of(probe), kernel.master_of(probe)
                    if key and master is not None:
                        kernel.discard_master_binding(key, master)
    if isinstance(geom, r3.Brep):
        facts['surface_data'] = dict(available=False, code='requires_single_untrimmed_surface')
        # Never expose a trimmed face's underlying net as a reconstructable equivalent.
        if len(geom.Faces) == 1 and geom.IsSurface:
            surface = geom.Faces[0].ToNurbsSurface()
            if surface is None:
                raise ValueError('surface_conversion_unavailable')
            nu, nv = surface.Points.CountU, surface.Points.CountV
            data = dict(count_u=nu, count_v=nv, degree_u=surface.Degree(0), degree_v=surface.Degree(1))
            facts['surface_data'] = dict(available=False, code='surface_detail_limit', **data)
            if nu <= 32 and nv <= 32 and nu*nv <= 256 and 1 <= surface.Degree(0) <= 7 and 1 <= surface.Degree(1) <= 7:
                ku, kv = list(surface.KnotsU), list(surface.KnotsV)
                facts['surface_data'] = dict(available=True, **data)
                if probe_profile and surface_net:
                    facts['surface_data'].update(
                        points=[[[p.X,p.Y,p.Z,p.W] for p in [surface.Points[u,v] for v in range(nv)]] for u in range(nu)],
                        knots_u=[ku[0], *ku, ku[-1]], knots_v=[kv[0], *kv, kv[-1]],
                        coordinates='homogeneous_xw_yw_zw_w', knot_convention='full_including_two_superfluous_end_knots')
    recipe = kernel.recipe_of(geom)
    if isinstance(geom, (r3.Brep, r3.Extrusion)):
        if recipe is None or kernel.honesty_problem(geom):
            raise ValueError('exact_geometry_required')
        shape = kernel.master_of(geom)
        if shape is None:
            shape = occt.from_recipe(recipe)
        facts.update(bounds=[list(p) for p in occt.tight_bbox(shape)],
                     airtight=occt.is_airtight(shape), solid=occt.is_airtight(shape),
                     volume=occt.volume(shape), face_types=occt.face_types(shape),
                     recipe_kind=recipe['kind'])
        if recipe.get('kind') in ('fillet', 'chamfer') and isinstance(recipe.get('edges'), list):
            facts['bevel_edges'] = [int(i) for i in recipe['edges']]
    return facts


def inspect_object(app, object_id, *, surface_net=True, include_edges=False, curve_detail=True):
    ai_assistant.WorkflowSession._main_thread()
    obj = app.model.file.Objects.FindId(object_id)
    if obj is None:
        return dict(object_id=object_id, code='object_not_found', available=False)
    layer = app.model.file.Layers[obj.Attributes.LayerIndex]
    info = dict(object_id=object_id, name=obj.Attributes.Name,
                attributes=dict(layer_id=str(layer.Id), color=list(obj.Attributes.ObjectColor),
                                color_source=str(obj.Attributes.ColorSource), visible=bool(obj.Attributes.Visible)),
                **inspect_geometry(obj.Geometry, app.model.absolute_tolerance(), probe_profile=True, surface_net=surface_net, curve_net=curve_detail))
    if include_edges:
        import json
        import rhino3dm as r3
        from . import kernel
        from .automation_tools import document_revision_token
        from .kernel import occt_backend as occt
        try:
            rev = document_revision_token(app, object_id)
        except Exception:
            rev = None
        if rev is not None:
            info['revision_token'] = rev
        if isinstance(obj.Geometry, (r3.Brep, r3.Extrusion)) and info.get('valid'):
            recipe = kernel.recipe_of(obj.Geometry)
            shape = kernel.master_of(obj.Geometry)
            if shape is None and recipe is not None:
                shape = occt.from_recipe(recipe)
            if shape is not None:
                raw_edges = occt.edge_curves(shape)
                bounded = []
                used_bytes = 2
                for edge in raw_edges[:256]:
                    poles = edge.get('poles') or []
                    endpoints = ([list(poles[0]), list(poles[-1])]
                                 if len(poles) >= 2 else [list(poles[0]), list(poles[0])] if poles else [])
                    row = dict(edge_index=int(edge['index']), endpoints=endpoints,
                               degree=int(edge.get('degree', 1)),
                               closed=bool(len(poles) >= 2 and poles[0] == poles[-1]))
                    if rev is not None:
                        row['source_revision'] = rev
                    row_bytes = len(json.dumps(row, ensure_ascii=True, separators=(',', ':')).encode('ascii')) + (1 if bounded else 0)
                    if used_bytes + row_bytes > 8192:
                        break
                    bounded.append(row)
                    used_bytes += row_bytes
                info['edge_count'] = len(raw_edges)
                info['edges'] = bounded
                info['edges_truncated'] = len(bounded) < len(raw_edges)
    return info


def execute_pinned_read(app, workflow, document_session, arguments):
    """Thin SDK chunk getter around Rust-owned pinned read policy.

    Captures persisted-document equality before and after each bounded SDK chunk.
    Rust owns pin IDs, cursor progression, coverage, and terminal stale refusal.
    """
    from .automation_tools import read_object_summary_row
    ai_assistant.WorkflowSession._main_thread()
    binding = workflow._binding(document_session)
    action = arguments.get('action')
    try:
        if action == 'close':
            return workflow._exchange(dict(op='close_pinned_read', binding=binding, pin_id=arguments['pin_id']))
        ctx_before = context(app, document_session)
        if action == 'open':
            plan = workflow._exchange(dict(
                op='open_pinned_read', binding=binding, object_ids=arguments['object_ids'],
                read_kinds=arguments['read_kinds'], page_limit=arguments['page_limit'], context=ctx_before))
        elif action == 'read':
            plan = workflow._exchange(dict(
                op='begin_pinned_read_page', binding=binding, pin_id=arguments['pin_id'],
                cursor=arguments['cursor'], context=ctx_before))
        else:
            return dict(status='refused', code='invalid_pinned_read_arguments',
                        available=False, geometry_changed=False, undo_performed=False)
        rows = []
        read_kinds = plan['read_kinds']
        for oid in plan['requested_ids']:
            row = {'object_id': oid, 'available': True}
            if 'object_summary' in read_kinds:
                try:
                    summary = read_object_summary_row(app, oid)
                except Exception:
                    summary = None
                if summary is None:
                    row['available'] = False
                else:
                    row['object_summary'] = summary
            if 'inspect' in read_kinds and row['available']:
                try:
                    inspected = inspect_object(app, oid)
                except Exception:
                    inspected = None
                if not inspected or not inspected.get('valid', inspected.get('available', False)):
                    row['available'] = False
                else:
                    row['inspect'] = inspected
            rows.append(row)
        ctx_after = context(app, document_session)
        return workflow._exchange(dict(
            op='commit_pinned_read_chunk', binding=binding, pin_id=plan['pin_id'],
            rows=rows, context=ctx_after))
    except ai_assistant.WorkflowUnavailable as exc:
        return dict(status='refused', code=str(exc), available=False,
                    geometry_changed=False, undo_performed=False)
def read_recipe_lineage(app, workflow, object_id):
    """Read SDK object/recipe metadata and delegate bounded redaction to Rust."""
    from . import kernel
    ai_assistant.WorkflowSession._main_thread()
    obj = app.model.file.Objects.FindId(object_id)
    if obj is None:
        return workflow._exchange(dict(op='summarize_recipe_lineage', object_id=object_id, object_found=False))
    geom = obj.Geometry
    valid = bool(geom is not None and geom.IsValid)
    recipe = kernel.recipe_of(geom) if valid else None
    has_master = bool(valid and kernel.master_of(geom) is not None)
    honesty_issue = bool(valid and kernel.honesty_problem(geom))
    return workflow._exchange(dict(
        op='summarize_recipe_lineage', object_id=object_id, object_found=True,
        geometry_valid=valid, has_exact_master=has_master,
        honesty_problem_present=honesty_issue, recipe=recipe))
def reconcile_resume(app, workflow, document_session, capsule_json, *, read_budget=None, object_ids=None):
    """Host glue composing bounded UUID existence and detail reads for native Rust reconciliation."""
    import json
    ai_assistant.WorkflowSession._main_thread()
    ctx = context(app, document_session)
    try:
        parsed = json.loads(capsule_json)
    except Exception:
        parsed = {}
    if not isinstance(parsed, dict):
        parsed = {}
    committed = parsed.get('committed_objects') if isinstance(parsed.get('committed_objects'), list) else []
    if object_ids is None:
        if isinstance(read_budget, int) and not isinstance(read_budget, bool):
            cap = max(0, min(read_budget, 64))
        else:
            cap = 64
        object_ids = [item['object_id'] for item in committed[:cap]
                      if isinstance(item, dict) and isinstance(item.get('object_id'), str)]

    # Bounded requested-ID existence reads via FindId rather than truncating the full object table.
    requested_ids = []
    seen_requested = set()
    requested_truncated = False

    def add_requested(oid):
        nonlocal requested_truncated
        if not isinstance(oid, str) or not oid:
            return
        lower = oid.lower()
        if lower in seen_requested:
            return
        if len(requested_ids) >= 1024:
            requested_truncated = True
            return
        seen_requested.add(lower)
        requested_ids.append(oid)

    for oid in object_ids:
        add_requested(oid)
    for item in committed:
        if isinstance(item, dict):
            add_requested(item.get('object_id'))
    receipts = parsed.get('receipts') if isinstance(parsed.get('receipts'), list) else []
    for receipt in receipts:
        if isinstance(receipt, dict) and isinstance(receipt.get('object_ids'), list):
            for oid in receipt['object_ids']:
                add_requested(oid)

    objects_table = getattr(getattr(getattr(app, 'model', None), 'file', None), 'Objects', None)
    find_id = getattr(objects_table, 'FindId', None)
    existing_ids = []
    exists_by_id = {}
    existence_reads_ok = callable(find_id)
    if callable(find_id):
        for oid in requested_ids:
            try:
                found = find_id(oid)
            except Exception:
                exists_by_id[oid.lower()] = None
                existence_reads_ok = False
                continue
            if found is not None:
                exists_by_id[oid.lower()] = True
                attrs = getattr(found, 'Attributes', None)
                found_id = getattr(attrs, 'Id', None)
                existing_ids.append(str(found_id) if found_id is not None else oid)
            else:
                exists_by_id[oid.lower()] = False

    observations = []
    seen_obs = set()
    for oid in object_ids:
        if not isinstance(oid, str) or oid.lower() in seen_obs:
            continue
        seen_obs.add(oid.lower())
        exists = exists_by_id.get(oid.lower())
        if callable(find_id) and exists is None:
            observations.append(dict(
                object_id=oid,
                available=False,
                unavailable_reason='existence_read_failed',
            ))
            continue
        try:
            info = inspect_object(app, oid, surface_net=False)
        except Exception:
            observations.append(dict(
                object_id=oid,
                available=False,
                present_in_document=True if exists is True else None,
                unavailable_reason='inspection_failed',
            ))
            continue
        if not info.get('available', True) or info.get('code') == 'object_not_found':
            if info.get('code') == 'object_not_found' and exists is not True:
                observations.append(dict(
                    object_id=oid,
                    available=False,
                    present_in_document=False if exists is False else None,
                    unavailable_reason='object_not_found',
                ))
            else:
                code = info.get('code')
                reason = 'inspection_failed' if code in (None, 'object_not_found') else str(code)[:64]
                observations.append(dict(
                    object_id=oid,
                    available=False,
                    present_in_document=True if exists is True else None,
                    unavailable_reason=reason,
                ))
            continue
        attrs = info.get('attributes') or {}
        obs = dict(object_id=oid, available=True, present_in_document=True,
                   name=info.get('name') or None,
                   layer_id=attrs.get('layer_id'), visible=attrs.get('visible'))
        if info.get('valid'):
            geom = dict(geometry_type=info.get('type'), bounds=info.get('bounds'),
                        solid=bool(info.get('solid', False)), airtight=bool(info.get('airtight', False)))
            if info.get('volume') is not None:
                geom['volume'] = info['volume']
            if info.get('face_types') is not None:
                geom['face_types'] = info['face_types']
            if info.get('recipe_kind') is not None:
                geom['recipe_kind'] = info['recipe_kind']
            obs['geometry'] = geom
        observations.append(obs)

    scan_complete = bool(callable(find_id) and existence_reads_ok and not requested_truncated)
    req = dict(op='reconcile_resume_capsule', binding=workflow._binding(document_session),
               capsule_json=capsule_json,
               current=dict(document_context=document_session, document_fingerprint=ctx['fingerprint'],
                            units=ctx['units'], undo_top_serial=ctx['undo_top_serial'],
                            existing_object_ids=existing_ids,
                            existing_object_ids_complete=scan_complete,
                            current_read_verified=callable(find_id)),
               observations=observations)
    if read_budget is not None:
        req['read_budget'] = read_budget
    return workflow._exchange(req)


def _inspection_curve(app, object_id):
    import rhino3dm as r3
    ai_assistant.WorkflowSession._main_thread()
    obj = app.model.file.Objects.FindId(object_id)
    if obj is None:
        raise ValueError('object_not_found')
    if not isinstance(obj.Geometry,r3.Curve) or not obj.Geometry.IsValid:
        raise ValueError('curve_required')
    return obj.Geometry


def curve_detail_page(app, workflow, object_id, page_kind, start, limit, revision_token=None):
    """SDK curve getter glue; Rust owns pagination, byte budget and revision pinning."""
    import hashlib
    curve = _inspection_curve(app, object_id)
    nurbs = curve.ToNurbsCurve()
    if nurbs is None:
        raise ValueError('curve_nurbs_unavailable')
    image = app.model.file.Encode()
    fingerprint = hashlib.sha256(image.encode('ascii')).hexdigest()
    payload = dict(
        op='curve_detail_page',
        object_id=object_id,
        degree=int(nurbs.Degree),
        closed=bool(nurbs.IsClosed),
        control_points=[[p.X, p.Y, p.Z, p.W] for p in nurbs.Points],
        knots=list(nurbs.Knots),
        page_kind=page_kind,
        start=start,
        limit=limit,
        document_fingerprint=fingerprint,
    )
    if revision_token is not None:
        payload['revision_token'] = revision_token
    return workflow._exchange(payload)


def sample_curve(app, object_id, sample_count, from_fraction, to_fraction):
    """Read exact SDK evaluations, not a refit or replacement engine."""
    import math
    curve = _inspection_curve(app,object_id)
    domain = curve.Domain
    rows=[]
    for i in range(sample_count):
        fraction = from_fraction+(to_fraction-from_fraction)*i/(sample_count-1)
        t = domain.T0+(domain.T1-domain.T0)*fraction
        p, tangent, curvature = curve.PointAt(t),curve.TangentAt(t),curve.CurvatureAt(t)
        rows.append([fraction,[p.X,p.Y,p.Z],[tangent.X,tangent.Y,tangent.Z],
                     curvature.Length() if math.isfinite(curvature.Length()) else None])
    nurbs=curve.ToNurbsCurve()
    return dict(object_id=object_id,available=True,degree=curve.Degree,closed=bool(curve.IsClosed),
        planar=bool(curve.IsPlanar(app.model.absolute_tolerance())),control_point_count=len(nurbs.Points),
        sample_count=sample_count,parameterization='normalized_curve_domain_not_arc_length',
        sample_layout='[fraction, point_xyz, unit_tangent_xyz, curvature_magnitude]',samples=rows,
        units=app.model.unit_system(),geometry_changed=False)


def compare_curves_approx(app, workflow, left, right, sample_count):
    """SDK point-to-exact-wire queries; sampled maximum is not a global bound."""
    from . import bridge
    from .kernel import occt_backend as occt
    curves=[_inspection_curve(app,oid) for oid in (left,right)]
    recipes=[bridge.curve_recipe(c) for c in curves]
    if any(r is None for r in recipes):
        raise ValueError('exact_curve_conversion_unavailable')
    wires=[occt.wire_from_curve(r) for r in recipes]
    distances=[]
    for curve,target in zip(curves,reversed(wires)):
        row=[]
        for i in range(sample_count):
            t=curve.Domain.T0+(curve.Domain.T1-curve.Domain.T0)*i/(sample_count-1)
            p=curve.PointAt(t)
            distance=occt.distance_to_shape(target,(p.X,p.Y,p.Z))
            if not 0 <= distance < float('inf'):
                raise ValueError('exact_curve_distance_failed')
            row.append(distance)
        distances.append(row)
    summary=workflow._exchange(dict(op='curve_comparison_summary',forward=distances[0],reverse=distances[1]))
    return dict(summary,available=True,left=left,right=right,units=app.model.unit_system(),
        control_point_counts=[len(c.ToNurbsCurve().Points) for c in curves],geometry_changed=False)


def _single_untrimmed_surface_snapshot(app, object_id):
    """SDK-only lookup and single-untrimmed gate; returns (surface, domain_u, domain_v)."""
    import rhino3dm as r3
    ai_assistant.WorkflowSession._main_thread()
    obj = app.model.file.Objects.FindId(object_id)
    if obj is None:
        raise ValueError('object_not_found')
    geom = obj.Geometry
    if geom is None or not geom.IsValid:
        raise ValueError('invalid_geometry')
    if isinstance(geom, r3.Brep):
        if len(geom.Faces) != 1 or not geom.IsSurface:
            raise ValueError('requires_single_untrimmed_surface')
        surface = geom.Faces[0]
        source = surface.UnderlyingSurface()
    elif isinstance(geom, (r3.Surface, r3.Extrusion)):
        surface = geom
        source = geom
    else:
        raise ValueError('requires_single_untrimmed_surface')
    du, dv = source.Domain(0), source.Domain(1)
    return surface, [float(du.T0), float(du.T1)], [float(dv.T0), float(dv.T1)]


def sample_surface(app, workflow, document_session, object_id, uv_pairs):
    """Host glue for `narwhal_surface_samples`: SDK lookup + native pure_core evaluation.
    Rust owns argument validation, domain mapping, unit tangents, and result assembly."""
    from . import native_nearest
    ai_assistant.WorkflowSession._main_thread()
    before_ctx = context(app, document_session) if document_session is not None else None
    surface, domain_u, domain_v = _single_untrimmed_surface_snapshot(app, object_id)
    plan = workflow._exchange(dict(
        op='surface_sample_plan',
        arguments=dict(object_id=object_id, uv_pairs=uv_pairs),
        domain_u=domain_u,
        domain_v=domain_v,
    ))
    raw_samples = native_nearest.surface_samples_v1(surface, plan['raw_uvs'])
    if before_ctx is not None and context(app, document_session) != before_ctx:
        raise ValueError('surface_sample_context_stale')
    return workflow._exchange(dict(
        op='surface_samples_assemble',
        object_id=object_id,
        domain_u=domain_u,
        domain_v=domain_v,
        normalized_uvs=plan['normalized_uvs'],
        raw_samples=raw_samples,
        units=app.model.unit_system(),
    ))


def loft_input_report(app, workflow, document_session, sections, sample_count=16):
    """Compose existing SDK curve inspection/sample getters; Rust builds the report."""
    import rhino3dm as r3
    ai_assistant.WorkflowSession._main_thread()
    before = context(app, document_session)
    observations = []
    for oid in sections:
        obj = app.model.file.Objects.FindId(oid)
        if obj is None:
            observations.append(dict(object_id=oid, found=False))
            continue
        geom = obj.Geometry
        is_mesh = isinstance(geom, r3.Mesh)
        is_curve = isinstance(geom, r3.Curve) and bool(geom.IsValid)
        if not is_curve:
            observations.append(dict(
                object_id=oid, found=True, proxy_only=is_mesh,
                geometry_type=type(geom).__name__, is_curve=False,
                valid=bool(geom is not None and geom.IsValid),
            ))
            continue
        inspected = inspect_object(app, oid, surface_net=False)
        sampled = sample_curve(app, oid, sample_count, 0.0, 1.0)
        nurbs_info = inspected.get('nurbs') or {}
        detail_unavailable = not nurbs_info.get('available', True)
        observations.append(dict(
            object_id=oid,
            found=True,
            proxy_only=False,
            geometry_type=inspected.get('type'),
            is_curve=True,
            valid=bool(inspected.get('valid', False)),
            closed=bool(sampled['closed']),
            planar=bool(sampled['planar']),
            degree=int(sampled['degree']),
            control_point_count=int(sampled['control_point_count']),
            detail_unavailable=detail_unavailable,
            detail_unavailable_reason=(nurbs_info.get('code') if detail_unavailable else None),
            samples=[dict(fraction=row[0], point=row[1], tangent=row[2]) for row in sampled['samples']],
        ))
    after = context(app, document_session)
    return workflow._exchange(dict(
        op='loft_input_report',
        sections=list(sections),
        sample_count=sample_count,
        before=before,
        after=after,
        observations=observations,
    ))


def export_with_local_destination(app, workflow, token, call_id, document_session, scope_check, *, external=False):
    """SDK/file-picker glue; Rust grants one attempt and constructs its receipt.

    The provider never supplies or receives a path. Local destination choice is
    mandatory even in Build mode. Atomic no-clobber publication refuses existing
        files, including a destination created by another process during export.
    """
    import os
    import tempfile
    from pathlib import Path
    from . import filedialog, export_commands
    ai_assistant.WorkflowSession._main_thread()
    binding=workflow._binding(document_session)
    scope_check()
    authority=workflow._exchange(dict(op='begin_external_export',binding=binding,request_id=call_id,current=context(app,document_session))
        if external else dict(op='consume_export',token=token,binding=binding,call_id=call_id))
    if 'result' in authority:
        return authority['result']
    request=authority['request']
    captured_model, captured_file=app.model,app.model.file
    expected=context(app,document_session)
    outcome, size='failed',0

    def check():
        scope_check()
        if app.model is not captured_model or app.model.file is not captured_file or context(app,document_session)!=expected:
            raise ValueError('export_context_stale')
    try:
        check()
        objects=[captured_file.Objects.FindId(oid) for oid in request['object_ids']]
        if any(obj is None for obj in objects):
            raise ValueError('export_object_unavailable')
        extension='.step' if request['format']=='step' else '.3dm'
        status,path=filedialog.ask_save_path('AI export — choose a NEW destination',
            os.path.join(filedialog.start_dir(),'AI-export'+extension),
            (('STEP exact geometry' if extension=='.step' else '3dm selected objects','*'+extension),))
        check()
        if status==filedialog.CANCEL:
            outcome='declined'
        elif status!=filedialog.OK:
            outcome='unavailable'
        elif not path or Path(path).suffix.lower()!=extension:
            outcome='failed'
        else:
            destination=Path(path)
            if os.path.lexists(destination):
                outcome='existing_destination'
            else:
                # Existing exporters may atomically replace their output. Keep that
                # output private, then link it into place without ANY overwrite race.
                with tempfile.TemporaryDirectory(prefix='.narwhal-ai-export-',dir=destination.parent) as folder:
                    staged=Path(folder)/('export'+extension)
                    check()
                    ok,_=export_commands.export_objects(captured_model,objects,str(staged))
                    check()
                    if ok and 0<staged.stat().st_size<=1073741824:
                        os.chmod(staged,0o600)
                        try:
                            os.link(staged,destination)
                        except FileExistsError:
                            outcome='existing_destination'
                        else:
                            size=staged.stat().st_size
                            outcome='exported'
    except Exception as exc:
        outcome='stale_context' if exc.args and exc.args[0]=='export_context_stale' else 'failed'
        size=0
    completion=dict(op='finish_external_export',binding=binding,request_id=call_id,current=context(app,document_session)) if external else dict(
        op='finish_export',token=token,binding=binding,call_id=call_id)
    return workflow._exchange(dict(**completion,outcome=outcome,file_bytes=size))['result']


_FILE_ACTION_PENDING = object()


def _file_action_doc_state(app):
    return dict(
        has_path=bool(getattr(app, 'doc_path', None)),
        has_unsaved_changes=bool(app.doc_modified()),
    )


def _save_file_action_path(app, target):
    """Minimal host save glue preserving exact OCCT masters via file_commands/narwhal_document."""
    import os
    from . import file_commands, narwhal_document
    if file_commands._export_route(target):
        abs_target = os.path.abspath(os.path.expanduser(target.strip().strip('"')))
        if app is file_commands._app():
            ok, msg = file_commands.write_document(target, background=False)
            return (True, abs_target) if ok else (False, msg)
        import tempfile
        temporary = None
        try:
            fd, temporary = tempfile.mkstemp(prefix='.narwhal-interchange-', suffix='.3dm',
                                             dir=os.path.dirname(abs_target))
            os.close(fd)
            if not app.model.save(temporary, preview=False) or os.path.getsize(temporary) == 0:
                return False, 'document_save_failed'
            os.replace(temporary, abs_target)
            return True, abs_target
        except Exception:
            return False, 'document_save_failed'
        finally:
            if temporary and os.path.exists(temporary):
                os.unlink(temporary)
    norm, err = file_commands._normalise(target)
    if err:
        return False, err
    if app is file_commands._app():
        ok, msg = file_commands.write_document(norm, background=False)
        return (True, norm) if ok else (False, msg)
    try:
        ok = narwhal_document.save_model(app.model, norm)
        if not ok or not os.path.exists(norm) or os.path.getsize(norm) == 0:
            return False, 'document_save_failed'
    except Exception:
        return False, 'document_save_failed'
    app.model.path = norm
    app.mark_saved(norm)
    return True, norm


def _ask_save_as_path(app):
    import os
    from . import filedialog, file_commands, export_commands
    start = (getattr(app, 'doc_path', None) or getattr(app, 'suggested_name', None)
             or os.path.join(filedialog.start_dir(), 'Untitled' + file_commands.EXT))
    interchange = tuple(item for item in export_commands.EXPORT_FILTERS if item[1] == '*.3dm')
    filters = (file_commands.NATIVE_PROJECT_FILTER, *interchange)
    return filedialog.ask_save_path('Save As', start, filters)


def file_action_with_local_consent(app, workflow, token, call_id, kind, document_session,
                                   scope_check, *, external=False, replay=None, replay_state=None):
    """Host filedialog/document glue for narwhal_save/save_as/open/import.

    Python is required here because filedialog, narwhal_document, import_commands,
    and AppState live in Python. Rust owns schemas, path-key rejection, per-call
    local consent state transitions, unsaved-changes guard, and redacted receipts.
    """
    import os
    from . import filedialog, file_commands, import_commands, narwhal_document
    ai_assistant.WorkflowSession._main_thread()
    binding = workflow._binding(document_session)
    scope_check()
    state = replay_state if replay_state is not None else {}

    def xchg(op_ext, op_in, **fields):
        payload = dict(op=op_ext, binding=binding, request_id=call_id, **fields) if external else dict(
            op=op_in, token=token, binding=binding, call_id=call_id, **fields)
        return workflow._exchange(payload)

    if not state.get('initialized'):
        doc_state = _file_action_doc_state(app)
        expected_init = context(app, document_session)
        if not external:
            staged = xchg('external_file_action', 'stage_file_action',
                          context=expected_init, doc_state=doc_state)
            if staged.get('status') == 'refused':
                return staged['result']
        else:
            fresh = workflow._exchange(dict(
                op='check_external_file_action_context', binding=binding,
                request_id=call_id, current=expected_init))
            if fresh.get('status') != 'fresh':
                return fresh['result']
        state['captured_model'] = app.model
        state['captured_file'] = app.model.file
        state['expected'] = expected_init
        state['initialized'] = True

    captured_model, captured_file = state['captured_model'], state['captured_file']
    expected = state['expected']

    def check_unchanged():
        scope_check()
        if app.model is not captured_model or app.model.file is not captured_file or context(app, document_session) != expected:
            raise ValueError('file_action_context_stale')

    def finish(outcome, file_bytes=0, object_count=0):
        return xchg('finish_external_file_action', 'finish_file_action',
                    current=context(app, document_session), outcome=outcome,
                    file_bytes=int(file_bytes), object_count=int(object_count))['result']

    def ask_popup(title, text, **kwargs):
        if not state.get('awaiting_popup'):
            answers = getattr(filedialog, '_answers', None)
            if isinstance(answers, dict):
                answers.pop((title, text), None)
        st, ans = filedialog.ask_yes_no_cancel(title, text, **kwargs)
        state['awaiting_popup'] = (st == filedialog.PENDING)
        return st, ans

    try:
        check_unchanged()
        if kind == 'save':
            current_path = getattr(app, 'doc_path', None)
            if not current_path:
                return finish('untitled_document')
            status, answer = ask_popup(
                'Save document', f'Save changes to {app.doc_title()}?',
                replay=replay, buttons=('Save', 'Cancel'),
                detail='Save the active document to its current file path.')
            if status == filedialog.PENDING:
                return _FILE_ACTION_PENDING
            check_unchanged()
            if status == filedialog.CANCEL or (status == filedialog.OK and answer != 'yes'):
                return xchg('decide_external_file_action', 'decide_file_action',
                            current=context(app, document_session), allow=False)['result']
            if status != filedialog.OK:
                return finish('unavailable')
            decision = xchg('decide_external_file_action', 'decide_file_action',
                            current=context(app, document_session), allow=True)
            if decision.get('status') != 'consented':
                return decision['result']
            ok, saved_target = _save_file_action_path(app, current_path)
            if not ok:
                return finish('failed')
            size = os.path.getsize(saved_target) if saved_target and os.path.exists(saved_target) else 0
            return finish('completed' if size > 0 else 'failed', file_bytes=size if size > 0 else 0)

        if kind == 'save_as':
            status, path = _ask_save_as_path(app)
            check_unchanged()
            if status == filedialog.CANCEL:
                return xchg('decide_external_file_action', 'decide_file_action',
                            current=context(app, document_session), allow=False)['result']
            if status != filedialog.OK:
                return finish('unavailable')
            if not path or not str(path).strip():
                return finish('failed')
            decision = xchg('decide_external_file_action', 'decide_file_action',
                            current=context(app, document_session), allow=True)
            if decision.get('status') != 'consented':
                return decision['result']
            ok, saved_target = _save_file_action_path(app, path)
            if not ok:
                return finish('failed')
            size = os.path.getsize(saved_target) if saved_target and os.path.exists(saved_target) else 0
            return finish('completed' if size > 0 else 'failed', file_bytes=size if size > 0 else 0)

        if kind == 'open':
            if app.doc_modified():
                status, answer = ask_popup(
                    'Narwhal 3D', f'Save changes to {app.doc_title()}?',
                    replay=replay, **file_commands._SAVE_QUESTION)
                if status == filedialog.PENDING:
                    return _FILE_ACTION_PENDING
                check_unchanged()
                if status == filedialog.UNAVAILABLE:
                    return xchg('settle_external_file_action_unsaved', 'settle_file_action_unsaved',
                                before=expected, current=context(app, document_session), proceed=False,
                                outcome_if_stopped='unsaved_changes_refused')['result']
                if status == filedialog.CANCEL:
                    return xchg('settle_external_file_action_unsaved', 'settle_file_action_unsaved',
                                before=expected, current=context(app, document_session), proceed=False,
                                outcome_if_stopped='canceled')['result']
                if status != filedialog.OK or answer not in ('yes', 'no'):
                    return xchg('settle_external_file_action_unsaved', 'settle_file_action_unsaved',
                                before=expected, current=context(app, document_session), proceed=False,
                                outcome_if_stopped='failed')['result']
                if answer == 'yes':
                    save_path = getattr(app, 'doc_path', None)
                    if not save_path:
                        st, save_path = _ask_save_as_path(app)
                        check_unchanged()
                        if st == filedialog.CANCEL:
                            return xchg('settle_external_file_action_unsaved', 'settle_file_action_unsaved',
                                        before=expected, current=context(app, document_session), proceed=False,
                                        outcome_if_stopped='canceled')['result']
                        if st != filedialog.OK or not save_path:
                            return xchg('settle_external_file_action_unsaved', 'settle_file_action_unsaved',
                                        before=expected, current=context(app, document_session), proceed=False,
                                        outcome_if_stopped='unavailable')['result']
                    ok, _ = _save_file_action_path(app, save_path)
                    if not ok:
                        return xchg('settle_external_file_action_unsaved', 'settle_file_action_unsaved',
                                    before=expected, current=context(app, document_session), proceed=False,
                                    outcome_if_stopped='failed')['result']
                after_ctx = context(app, document_session)
                settlement = xchg('settle_external_file_action_unsaved', 'settle_file_action_unsaved',
                                  before=expected, current=after_ctx, proceed=True)
                if settlement.get('status') != 'unsaved_settled':
                    return settlement['result']
                expected = after_ctx
                state['expected'] = after_ctx

            filt = (('Supported files', ' '.join(['*' + file_commands.EXT] + [f'*{e}' for e in import_commands.FORMATS])),
                    ('Narwhal 3D Projects', '*' + file_commands.EXT),
                    ('3DM Interchange', '*.3dm'))
            status, path = filedialog.ask_open_path('Open', filedialog.start_dir(getattr(app, 'doc_path', None)), filt)
            check_unchanged()
            if status == filedialog.CANCEL:
                return xchg('decide_external_file_action', 'decide_file_action',
                            current=context(app, document_session), allow=False)['result']
            if status != filedialog.OK:
                return finish('unavailable')
            if not path or not str(path).strip():
                return finish('failed')
            resolved = os.path.abspath(os.path.expanduser(str(path).strip().strip('"')))
            root_path, ext = os.path.splitext(resolved)
            if not ext:
                resolved += file_commands.EXT
                ext = file_commands.EXT
            decision = xchg('decide_external_file_action', 'decide_file_action',
                            current=context(app, document_session), allow=True)
            if decision.get('status') != 'consented':
                return decision['result']
            if ext.lower() != file_commands.EXT:
                if ext.lower() not in import_commands.FORMATS or not os.path.exists(resolved):
                    return finish('failed')
                new_model, _ = import_commands.open_foreign(resolved)
                if new_model is None:
                    return finish('failed')
                app.set_model(new_model)
                app.doc_path = None
                app.mark_saved()
                app.suggested_name = root_path + file_commands.EXT
                if app is file_commands._app():
                    file_commands._rebuild_display()
                return finish('completed', object_count=new_model.object_count())
            new_model = narwhal_document.load_model(resolved)
            narwhal_document.commit_model(app, new_model, resolved)
            if app is file_commands._app():
                file_commands._rebuild_display()
            return finish('completed', object_count=new_model.object_count())

        if kind == 'import':
            status, path = filedialog.ask_open_path(
                'Import', filedialog.start_dir(getattr(app, 'doc_path', None)),
                import_commands.IMPORT_FILTERS)
            check_unchanged()
            if status == filedialog.CANCEL:
                return xchg('decide_external_file_action', 'decide_file_action',
                            current=context(app, document_session), allow=False)['result']
            if status != filedialog.OK:
                return finish('unavailable')
            if not path or not str(path).strip():
                return finish('failed')
            decision = xchg('decide_external_file_action', 'decide_file_action',
                            current=context(app, document_session), allow=True)
            if decision.get('status') != 'consented':
                return decision['result']
            before_count = app.model.object_count()
            ok, _ = import_commands.import_into(app.ctx, path)
            if not ok:
                return finish('failed')
            imported_count = max(0, app.model.object_count() - before_count)
            return finish('completed', object_count=imported_count)

        return finish('failed')
    except Exception as exc:
        outcome = 'stale_context' if exc.args and exc.args[0] == 'file_action_context_stale' else 'failed'
        return finish(outcome)


def frame_objects(app, workflow, object_ids, view_direction=None):
    """Host selection/view integration only; perspective fit is computed in Rust."""
    import bpy
    from . import bridge, ui
    from .commands import ZoomCmd
    ai_assistant.WorkflowSession._main_thread()
    area = ui.active_pane_area()
    if bpy.app.background or ui.app_state is not app or area is None:
        raise ValueError('view_unavailable')
    objects = [app.model.file.Objects.FindId(oid) for oid in object_ids]
    if any(obj is None for obj in objects):
        raise ValueError('object_not_found')
    names = [app.model.blender_name_for(oid) for oid in object_ids]
    displays = [bpy.data.objects.get(name) if name else None for name in names]
    if any(obj is None or not bridge.display_visible(obj) for obj in displays):
        raise ValueError('display_unavailable')
    bounds = [inspect_geometry(obj.Geometry,app.model.absolute_tolerance())['bounds'] for obj in objects]
    orientation = (workflow._exchange(dict(op='modeling_view',direction=view_direction))
                   if view_direction is not None else None)
    rv3d = area.spaces.active.region_3d
    if orientation is not None:
        # Blender requires its own rotation type; basis computation/validation is native.
        from mathutils import Matrix
        rv3d.view_rotation = Matrix(orientation['rotation_rows']).to_quaternion()
        rv3d.view_perspective = 'PERSP'
    app.ctx.select_by_names(names,already_expanded=True)
    bpy.context.view_layer.update()
    view_preferences = bpy.context.preferences.view
    smooth = view_preferences.smooth_view
    try:
        view_preferences.smooth_view = 0
        ZoomCmd()._zoom(selected=True)
    finally:
        view_preferences.smooth_view = smooth
    rv3d = area.spaces.active.region_3d
    if rv3d.view_perspective == 'PERSP':
        matrix = rv3d.window_matrix
        fit = workflow._exchange(dict(op='modeling_frame',bounds=bounds,
            projection=[abs(matrix[0][0]),abs(matrix[1][1])]))
        rv3d.view_location = fit['center']
        rv3d.view_distance = max(rv3d.view_distance,fit['distance'])
    area.tag_redraw()
    return dict(framed=True,object_ids=object_ids,scope='active_viewport',document_mutated=False,
                    view_direction=view_direction)


def set_view(app, workflow, standard_view=None, named_view=None, projection=None, display_mode=None):
    """Host viewport integration only; schema, camera math, and refusal policy live in Rust.

    Python is unavoidable here because Blender viewport regions (`region_3d`),
    `ui.set_display_mode`, and `rhino3dm` `File3dm.NamedViews` are host APIs not
    reachable directly from Rust. Never mutates document geometry or Undo.
    """
    import bpy
    from . import ui
    ai_assistant.WorkflowSession._main_thread()
    area = ui.active_pane_area()
    if bpy.app.background or ui.app_state is not app or area is None or getattr(area, 'type', None) != 'VIEW_3D':
        raise ValueError('view_unavailable')
    space = next((s for s in area.spaces if getattr(s, 'type', None) == 'VIEW_3D'), None)
    rv3d = getattr(space, 'region_3d', None) if space is not None else None
    if rv3d is None:
        raise ValueError('view_unavailable')
    request = {}
    if standard_view is not None:
        request['standard_view'] = standard_view
    if named_view is not None:
        request['named_view'] = named_view
    if projection is not None:
        request['projection'] = projection
    if display_mode is not None:
        request['display_mode'] = display_mode
    named_views = []
    if named_view is not None:
        table = getattr(app.model.file, 'NamedViews', None)
        if table is not None:
            for idx in range(min(len(table), 256)):
                info = table[idx]
                vp = getattr(info, 'Viewport', None)
                if vp is None:
                    continue
                loc, cdir, cup = vp.CameraLocation, vp.CameraDirection, vp.CameraUp
                row = dict(
                    name=str(getattr(info, 'Name', '')),
                    projection='perspective' if bool(getattr(vp, 'IsPerspectiveProjection', False)) else 'parallel',
                    camera_location=[float(loc.X), float(loc.Y), float(loc.Z)],
                    camera_direction=[float(cdir.X), float(cdir.Y), float(cdir.Z)],
                    camera_up=[float(cup.X), float(cup.Y), float(cup.Z)],
                )
                target = getattr(vp, 'TargetPoint', None)
                if target is not None:
                    row['target_point'] = [float(target.X), float(target.Y), float(target.Z)]
                named_views.append(row)
    plan = workflow._exchange(dict(op='plan_view', request=request, named_views=named_views))
    if not plan.get('applied'):
        return plan
    kind = plan.get('kind')
    if kind in ('standard_view', 'named_view'):
        quat = tuple(plan['rotation_quaternion'])
        rv3d.view_rotation = quat
        rv3d.view_perspective = plan['blender_projection']
        rv3d.view_location = tuple(plan['target'])
        rv3d.view_distance = float(plan['distance'])
        if plan.get('view_axis') is not None:
            ui._apply_view_axis(area, quat)
        area.tag_redraw()
    elif kind == 'projection':
        rv3d.view_perspective = plan['blender_projection']
        area.tag_redraw()
    elif kind == 'display_mode':
        ok, msg = ui.set_display_mode(area, plan['display_mode'])
        if not ok:
            return dict(applied=False, is_error=True, code='display_mode_unavailable',
                        display_mode=plan['display_mode'], message=str(msg),
                        scope='active_viewport', document_mutated=False, view_mutated=False)
    else:
        raise ValueError('view_unavailable')
    return plan


def select_objects(app, workflow, mode, object_ids, expected_selection_ids, expected_selection_token=None):
    """Minimal host selection-only adapter; Rust owns schema, guard and set policy.

    Python is unavoidable here for Blender/rhino3dm selection and display getters.
    Never expands groups, never moves camera/view framing, never mutates geometry or Undo.
    """
    import itertools
    import bpy
    from . import bridge, ui
    from .automation_tools import MAX_SCAN, MAX_SELECTION, NIL_UUID
    ai_assistant.WorkflowSession._main_thread()
    model = app.model
    objects_table = model.file.Objects
    if len(objects_table) > MAX_SCAN:
        raise ValueError('scan_limit')
    selected = list(itertools.islice(app.ctx.selected_objects(), MAX_SELECTION + 1))
    truncated = len(selected) > MAX_SELECTION
    sel_names = [ob.name for ob in selected[:MAX_SELECTION]]
    if any(type(name) is not str for name in sel_names):
        raise ValueError('selection_unavailable')
    wanted_names = set(sel_names)
    found_by_name = {}
    if wanted_names:
        for obj in itertools.islice(objects_table, MAX_SCAN):
            oid = str(obj.Attributes.Id).lower()
            bname = model.blender_name_for(oid) or obj.Attributes.Name or ''
            if bname not in wanted_names:
                continue
            if bname in found_by_name:
                raise ValueError('selection_unavailable')
            found_by_name[bname] = oid
        if wanted_names != set(found_by_name):
            raise ValueError('selection_unavailable')
    current_ids = [found_by_name[n] for n in dict.fromkeys(sel_names)]
    layers_table = model.file.Layers
    candidates = []
    for oid in object_ids:
        obj = objects_table.FindId(oid)
        layer_id = None
        if obj is not None:
            idx = int(obj.Attributes.LayerIndex)
            if 0 <= idx < len(layers_table):
                layer_id = str(layers_table[idx].Id)
        bname = model.blender_name_for(str(obj.Attributes.Id).lower()) if obj is not None else None
        display = bpy.data.objects.get(bname) if bname else None
        mode_text = '' if obj is None else str(obj.Attributes.Mode)
        candidates.append(dict(
            requested_id=oid,
            object_id=None if obj is None else str(obj.Attributes.Id),
            layer_id=layer_id,
            hidden=False if obj is None else (not bool(obj.Attributes.Visible) or mode_text.endswith('Hidden')),
            locked=False if obj is None else mode_text.endswith('Locked'),
            display_present=display is not None,
            display_visible=bool(bridge.display_visible(display)) if display is not None else False,
        ))
    layers = []
    for layer in layers_table:
        parent = str(layer.ParentLayerId)
        layers.append(dict(
            id=str(layer.Id),
            parent_id=None if parent == NIL_UUID else parent,
            visible=bool(layer.Visible),
            locked=bool(layer.Locked),
        ))
    try:
        plan = workflow._exchange(dict(
            op='plan_selection',
            mode=mode,
            object_ids=object_ids,
            expected_selection_ids=expected_selection_ids,
            expected_selection_token=expected_selection_token,
            current_selection_ids=current_ids,
            current_selection_truncated=truncated,
            current_selection_token=None,
            candidates=candidates,
            layers=layers,
        ))
    except ai_assistant.WorkflowUnavailable as exc:
        code = exc.args[0] if exc.args and type(exc.args[0]) is str else 'selection_unavailable'
        raise ValueError(code) from None
    target_names = [model.blender_name_for(oid.lower()) for oid in plan['selected_ids']]
    if any(not name for name in target_names):
        raise ValueError('display_unavailable')
    app.ctx.select_by_names(target_names, already_expanded=True)
    if not bpy.app.background and ui.app_state is app:
        area = ui.active_pane_area()
        if area is not None:
            area.tag_redraw()
    return plan


def capture_view(app):
    """SDK-only cropped active-pane capture. Native consent precedes this call."""
    import bpy
    import base64
    import tempfile
    from pathlib import Path
    from . import ui
    ai_assistant.WorkflowSession._main_thread()
    area = ui.active_pane_area()
    if bpy.app.background or ui.app_state is not app or area is None or area.type != 'VIEW_3D':
        raise ValueError('viewport_capture_unavailable')
    image = None
    settings = bpy.context.scene.render.image_settings
    original = settings.file_format, settings.color_mode, settings.quality
    try:
        with tempfile.TemporaryDirectory(prefix='narwhal-ai-viewport-') as folder:
            path = Path(folder)/'viewport.png'
            with bpy.context.temp_override(area=area):
                if bpy.ops.screen.screenshot_area(filepath=str(path)) != {'FINISHED'}:
                    raise ValueError('viewport_capture_unavailable')
            image = bpy.data.images.load(str(path), check_existing=False)
            settings.file_format, settings.color_mode, settings.quality = 'JPEG', 'RGB', 30
            width, height = image.size
            for limit in (320,240,160):
                factor = min(1.0,limit/max(width,height))
                image.scale(max(1,int(width*factor)),max(1,int(height*factor)))
                jpg = Path(folder)/'viewport.jpg'
                image.save_render(str(jpg), scene=bpy.context.scene)
                data = jpg.read_bytes()
                if len(data)<=9216:
                    return dict(kind='viewport_image',mime_type='image/jpeg',data=base64.b64encode(data).decode('ascii'),
                        width=image.size[0],height=image.size[1],scope='active_viewport_only',geometry_validity_verified=False)
            raise ValueError('viewport_image_budget')
    finally:
        settings.file_format, settings.color_mode, settings.quality = original
        if image is not None:
            bpy.data.images.remove(image)


def measure_objects(app, left, right):
    """Thin exact OCCT distance query; never measures a tessellated proxy."""
    from . import bridge
    import math
    ai_assistant.WorkflowSession._main_thread()
    objects = [app.model.file.Objects.FindId(oid) for oid in (left, right)]
    if any(obj is None for obj in objects):
        return dict(available=False, code='object_not_found')
    shapes = [bridge._occt_operand(obj.Geometry) for obj in objects]
    if any(shape is None for shape in shapes):
        return dict(available=False, code='exact_shape_required',
                    supported='analytic solids/surfaces with registered masters or rebuildable recipes')
    distance = bridge._occt().minimum_distance(*shapes)
    if not math.isfinite(distance) or distance < 0:
        return dict(available=False, code='exact_distance_failed')
    return dict(available=True, left=left, right=right, distance=distance,
                units=app.model.unit_system(), within_tolerance=distance <= app.model.absolute_tolerance(),
                method='occt_exact_shape_distance', unified_solid_verified=False)


def clearance_report(app, workflow, document_session, pairs, threshold, *, scope_check=None):
    """Narrow host glue composing existing measure_objects; Rust owns all policy."""
    from . import bridge
    import rhino3dm as r3
    ai_assistant.WorkflowSession._main_thread()
    if scope_check is not None:
        scope_check()
    before_ctx = context(app, document_session)
    seen = set()
    admissions = []
    for pair in pairs:
        for oid in (pair['left'], pair['right']):
            key = oid.lower()
            if key in seen:
                continue
            seen.add(key)
            obj = app.model.file.Objects.FindId(oid)
            is_mesh = bool(obj is not None and isinstance(obj.Geometry, r3.Mesh))
            has_exact = bool(obj is not None and not is_mesh and bridge._occt_operand(obj.Geometry) is not None)
            admissions.append(dict(
                object_id=oid, exists=obj is not None, is_mesh=is_mesh, has_exact_shape=has_exact,
            ))
    try:
        workflow._exchange(dict(
            op='clearance_report_admit', pairs=pairs, threshold=threshold, admissions=admissions,
        ))
    except ai_assistant.WorkflowUnavailable as exc:
        code = exc.args[0] if exc.args else 'exact_measurement_unavailable'
        return dict(available=False, complete=False, incomplete=False, code=code, geometry_changed=False)
    measurements = []
    for pair in pairs:
        if scope_check is not None:
            scope_check()
        try:
            row = measure_objects(app, pair['left'], pair['right'])
        except Exception:
            row = dict(available=False, code='exact_distance_failed')
        if row.get('available'):
            measurements.append(dict(
                left=pair['left'], right=pair['right'], available=True,
                distance=row['distance'], within_tolerance=row.get('within_tolerance'), code=None,
            ))
        else:
            measurements.append(dict(
                left=pair['left'], right=pair['right'], available=False,
                distance=None, within_tolerance=None, code=row.get('code') or 'exact_distance_failed',
            ))
    if scope_check is not None:
        scope_check()
    after_ctx = context(app, document_session)
    try:
        return workflow._exchange(dict(
            op='clearance_report',
            pairs=pairs,
            threshold=threshold,
            units=before_ctx['units'],
            admissions=admissions,
            measurements=measurements,
            before_context=dict(
                document_session=before_ctx['document_session'],
                fingerprint=before_ctx['fingerprint'],
            ),
            after_context=dict(
                document_session=after_ctx['document_session'],
                fingerprint=after_ctx['fingerprint'],
            ),
            cancelled=False,
        ))
    except ai_assistant.WorkflowUnavailable as exc:
        code = exc.args[0] if exc.args else 'exact_measurement_unavailable'
        return dict(available=False, complete=False, incomplete=False, code=code, geometry_changed=False)


def _native_transform_plan(payload, workflow=None):
    """Fetch Rust-validated mirror/array 4x4 matrices via FFI or active session."""
    if workflow is not None:
        return workflow._exchange(payload)['plan']
    import ctypes, json
    # Concrete API reason: _construct is tested directly without a session; handle 0 runs stateless Rust math.
    raw = json.dumps(payload, ensure_ascii=False, allow_nan=False, separators=(',', ':')).encode()
    lib = ai_assistant._load_workflow_library(None)
    output = ctypes.create_string_buffer(524288)
    size = lib.narwhal_workflow_json(0, raw, len(raw), output, len(output))
    if not 0 < size <= len(output):
        raise ValueError('exact_operation_or_publication_failed')
    result = json.loads(output.raw[:size])
    if result.get('status') not in ('mirror_transform_plan', 'array_transform_plan'):
        raise ValueError(result.get('code') or 'exact_operation_or_publication_failed')
    return result['plan']


def _transform_from_matrix16(r3, matrix):
    xform = r3.Transform.Identity()
    for i, value in enumerate(matrix):
        setattr(xform, f'M{i // 4}{i % 4}', float(value))
    return xform


def _geometry_centroid(geom):
    # Concrete API reason: OCP shape handles and rhino3dm objects live in Python; exact mass props call C ABI.
    from . import kernel
    from .kernel import occt_backend as occt
    import rhino3dm as r3
    if isinstance(geom, r3.Point):
        return [float(geom.Location.X), float(geom.Location.Y), float(geom.Location.Z)]
    if isinstance(geom, (r3.Brep, r3.Extrusion)):
        shape = kernel.master_of(geom)
        if shape is None:
            recipe = kernel.recipe_of(geom)
            if recipe is not None:
                shape = occt.from_recipe(recipe)
        if shape is not None:
            if occt.is_airtight(shape):
                _, cx, cy, cz, _ = occt._native_properties('volume', shape, 1e-13, 0)
                return [float(cx), float(cy), float(cz)]
            return [float(v) for v in occt._surface_properties(shape, 1e-6)[1]]
        box = geom.GetBoundingBox()
        return [(box.Min.X + box.Max.X) * 0.5, (box.Min.Y + box.Max.Y) * 0.5, (box.Min.Z + box.Max.Z) * 0.5]
    if isinstance(geom, r3.Curve):
        dom = geom.Domain
        count = 8 if geom.IsClosed else 9
        pts = [geom.PointAt(dom.ParameterAt(i / 8.0)) for i in range(count)]
        return [sum(p.X for p in pts) / count, sum(p.Y for p in pts) / count, sum(p.Z for p in pts) / count]
    return None


def _construct_offset_curve(action, resolve, tolerance):
    """Host glue for `offset_curve`: delegates exact planar curve offset to `bridge.offset_curve`."""
    from . import analysis, bridge
    import rhino3dm as r3
    import math

    source = resolve(action['source'])
    if not isinstance(source, r3.Curve) or not source.IsValid:
        raise ValueError('curve_source_required')
    nx, ny, nz = (float(v) for v in action['plane_normal'])
    n_len = math.sqrt(nx * nx + ny * ny + nz * nz)
    if not math.isfinite(n_len) or n_len <= 1e-12:
        raise ValueError('offset_plane_mismatch')
    normal = (nx / n_len, ny / n_len, nz / n_len)

    winding = analysis.curve_plane(source)
    if winding is not None:
        wn = winding[1]
        if abs(wn[0] * normal[0] + wn[1] * normal[1] + wn[2] * normal[2]) < 1.0 - 1e-4:
            raise ValueError('offset_plane_mismatch')
    elif source.IsLinear():
        t = source.TangentAt(source.Domain.T0)
        t_len = math.sqrt(t.X * t.X + t.Y * t.Y + t.Z * t.Z)
        if not math.isfinite(t_len) or t_len <= 1e-12:
            raise ValueError('offset_plane_mismatch')
        if abs((normal[0] * t.X + normal[1] * t.Y + normal[2] * t.Z) / t_len) > 1e-4:
            raise ValueError('offset_plane_mismatch')
    else:
        raise ValueError('offset_plane_mismatch')

    source_is_polyline = isinstance(source, r3.PolylineCurve) or bool(source.IsPolyline())
    try:
        res = bridge.offset_curve(source, action['distance'], plane_normal=normal, tolerance=tolerance)
    except (ValueError, RuntimeError) as exc:
        raise ValueError('offset_curve_refused') from exc
    out = res.curve
    if out is None or not out.IsValid:
        raise ValueError('offset_curve_refused')
    if not source_is_polyline and isinstance(out, r3.PolylineCurve):
        raise ValueError('exact_curve_required')
    if source.TryGetCircle() is not None:
        if not isinstance(out, r3.NurbsCurve) or out.Degree != 2 or not out.IsRational or out.TryGetCircle() is None:
            raise ValueError('exact_curve_required')
    elif source.TryGetArc() is not None:
        if not isinstance(out, r3.NurbsCurve) or out.Degree != 2 or not out.IsRational or out.TryGetArc() is None:
            raise ValueError('exact_curve_required')
    if not res.exact:
        raise ValueError('offset_exact_unsupported')
    return out


def _construct_split_curve(action, resolve, tolerance):
    """Host glue for `split_curve`: delegates exact domain cuts to `intersect.split_curve_at_params`."""
    from . import arclength, intersect
    import rhino3dm as r3

    source = resolve(action['source'])
    if not isinstance(source, r3.Curve) or not source.IsValid:
        raise ValueError('curve_source_required')
    dom = source.Domain
    span = dom.T1 - dom.T0
    if not (span > 0.0):
        raise ValueError('split_curve_failed')
    raw_norm = [float(u) for u in action['parameters']]
    source_closed = bool(source.IsClosed)
    ordered_norm, rejoin_seam = intersect._native_cut_policy().plan_splits(
        0.0, 1.0, source_closed, True, raw_norm
    )
    if not ordered_norm:
        raise ValueError('split_curve_no_interior_cuts')
    if len(ordered_norm) != len(raw_norm):
        raise ValueError('split_curve_failed')
    ordered = [dom.T0 + span * u for u in ordered_norm]
    source_is_polyline = isinstance(source, r3.PolylineCurve) or bool(source.IsPolyline())
    pieces = intersect._trim_pieces(source, dom.T0, dom.T1, ordered)
    if rejoin_seam and len(pieces) >= 2:
        pieces = [intersect._join([pieces[-1], pieces[0]])] + pieces[1:-1]
    expected_count = len(ordered) if (source_closed and rejoin_seam) else (len(ordered) + 1)
    if not pieces or len(pieces) != expected_count:
        raise ValueError('split_curve_failed')
    seam_opened = False
    if len(pieces) == 1:
        if not (source_closed and rejoin_seam and len(ordered) == 1):
            raise ValueError('split_curve_no_interior_cuts')
        cut_pt = source.PointAt(ordered[0])
        tol_pt = max(float(tolerance), 1e-6)
        seam_opened = (
            pieces[0].PointAtStart.DistanceTo(cut_pt) <= tol_pt
            and pieces[0].PointAtEnd.DistanceTo(cut_pt) <= tol_pt
            and pieces[0].Encode() != source.Encode()
        )
        if not seam_opened:
            raise ValueError('split_curve_no_interior_cuts')
    for piece in pieces:
        if piece is None or not piece.IsValid:
            raise ValueError('split_curve_failed')
        if not source_is_polyline and isinstance(piece, r3.PolylineCurve):
            raise ValueError('exact_curve_required')
    source_length = float(arclength.length_of(source, tolerance=tolerance))
    piece_lengths = [float(arclength.length_of(piece, tolerance=tolerance)) for piece in pieces]
    if abs(sum(piece_lengths) - source_length) > max(tolerance, 1e-6 * max(1.0, source_length)):
        raise ValueError('split_curve_failed')
    return pieces, source_length, piece_lengths, source_is_polyline, source_closed, seam_opened


def _construct_trim_curve(action, resolve, tolerance):
    """Host glue for `trim_curve`: intersects via `bridge.split_curve` and selects kept side via Rust."""
    from . import bridge, intersect, native_cut_policy
    import rhino3dm as r3

    source = resolve(action['source'])
    cutter = resolve(action['cutter'])
    if (not isinstance(source, r3.Curve) or not isinstance(cutter, r3.Curve)
            or not source.IsValid or not cutter.IsValid):
        raise ValueError('curve_source_required')
    if source is cutter:
        raise ValueError('trim_self_intersection_unsupported')
    source_is_polyline = isinstance(source, r3.PolylineCurve) or bool(source.IsPolyline())
    pieces = bridge.split_curve(source, [cutter], tol=tolerance)
    if len(pieces) < 2:
        raise ValueError('trim_no_intersection')
    keep_pt = tuple(float(v) for v in action['keep_point'])
    distances = [float(intersect._dist_point_to_curve(p, keep_pt)) for p in pieces]
    keep_idx, _discarded = native_cut_policy.trim_select(distances)
    sorted_dists = sorted(distances)
    if len(sorted_dists) >= 2 and sorted_dists[1] - sorted_dists[0] <= max(tolerance, 1e-6):
        raise ValueError('trim_ambiguous_keep_point')
    kept = pieces[keep_idx]
    if kept is None or not kept.IsValid:
        raise ValueError('trim_no_intersection')
    if not source_is_polyline and isinstance(kept, r3.PolylineCurve):
        raise ValueError('exact_curve_required')
    return kept


def _construct(action, resolve, tolerance=1e-6, *, app=None, workflow=None):
    from . import bridge, cplane, kernel
    import rhino3dm as r3
    import math
    op = action['op']
    if op == 'attributes':
        return resolve(action['source']).Duplicate()
    if op == 'point':
        return r3.Point(r3.Point3d(*action['point']))
    if op == 'circle':
        return bridge.make_circle(action['center'], action['radius'])
    if op == 'curve':
        return bridge.make_interpolated_curve(action['points'], degree=3, closed=action['closed'])
    if op == 'nurbs':
        curve = r3.NurbsCurve(3, True, action['degree']+1, len(action['points']))
        for i, point in enumerate(action['points']):
            curve.Points[i] = r3.Point4d(*point)
        for i, knot in enumerate(action['knots']):
            curve.Knots[i] = knot
        if bool(curve.IsClosed) != action['closed']:
            raise ValueError('modeling_curve_unverified')
        return curve
    if op == 'nurbs_surface':
        # Blender/SDK glue only: Rust validates the net; the SDK constructs exact geometry.
        rows = action['points']
        surface = r3.NurbsSurface.Create(3, True, action['degree_u']+1,
            action['degree_v']+1, len(rows), len(rows[0]))
        for u, row in enumerate(rows):
            for v, point in enumerate(row):
                surface.Points[u, v] = r3.Point4d(*point)
        for target, values in ((surface.KnotsU, action['knots_u']), (surface.KnotsV, action['knots_v'])):
            for i, knot in enumerate(values[1:-1]):
                target[i] = knot
        if not surface.IsValid:
            raise ValueError('invalid_nurbs_surface_sdk')
        brep = r3.Brep.CreateFromSurface(surface)
        if brep is None or not brep.IsValid or not bridge.record_exact_recipe(brep, tolerance):
            raise ValueError('exact_nurbs_surface_required')
        return brep
    if op == 'box':
        x, y, z = action['origin']
        dx, dy, dz = action['size']
        return bridge.make_box((x, y, z), (x + dx, y + dy, z), dz, plane=cplane.CPlane(origin=(x, y, z)))
    if op == 'sphere':
        return bridge.make_sphere(action['center'], action['radius'])
    if op in ('cylinder', 'cone'):
        producer = bridge.make_cylinder if op == 'cylinder' else bridge.make_cone
        return producer(action['center'], action['radius'], action['height'])
    if op == 'extrude':
        direction = r3.Vector3d(*action['direction'])
        direction.Unitize()
        return bridge.extrude_curve(resolve(action['source']), action['distance'],
                                    direction=[direction.X, direction.Y, direction.Z], solid=action['solid'])
    if op == 'bevel':
        edges_spec = action.get('edges')
        if edges_spec is None:
            result = bridge.bevel_edges_occt(resolve(action['source']), action['size'], chamfer=action['chamfer'])
            if result is None or kernel.recipe_of(result) is None:
                raise ValueError('analytic_bevel_unavailable')
            return result
        # Host SDK glue only: OCCT BRepFilletAPI and rhino3dm object lookup live
        # in Python/ctypes; Rust owns revision-pinning, bounds, and duplicate checks.
        if workflow is None:
            raise ValueError('analytic_bevel_unavailable')
        from .automation_tools import document_revision_token
        source_id = action['source']
        source_geom = resolve(source_id)
        operand = bridge._occt_operand(source_geom)
        if operand is None:
            raise ValueError('analytic_bevel_unavailable')
        raw_edges = bridge._occt().edge_curves(operand)
        available_indices = [int(edge['index']) for edge in raw_edges]
        current_revision = None
        if app is not None:
            try:
                current_revision = document_revision_token(app, source_id)
            except Exception:
                current_revision = None
        plan = workflow._exchange(dict(
            op='plan_bevel_edges',
            source_id=source_id,
            size=action['size'],
            chamfer=action['chamfer'],
            tolerance=tolerance,
            current_revision=current_revision,
            edge_count=len(available_indices),
            available_indices=available_indices,
            edges=edges_spec,
        ))
        result = bridge.bevel_edges_occt(
            source_geom, plan['size'], chamfer=plan['chamfer'], edge_indices=plan['edge_indices'])
        recipe = kernel.recipe_of(result) if result is not None else None
        if result is None or recipe is None or recipe.get('edges') != plan['edge_indices']:
            raise ValueError('analytic_bevel_unavailable')
        return result
    if op in ('thickness', 'outline'):
        source = resolve(action['source'])
        recipe = kernel.recipe_of(source)
        if op == 'outline':
            if isinstance(source, r3.Curve):
                curve = source
            elif recipe and recipe['kind'] == 'extrusion':
                curve = bridge.curve_from_recipe(recipe['profile'])
                if recipe.get('xform'):
                    matrix = r3.Transform.Identity()
                    for row in range(4):
                        for col in range(4):
                            setattr(matrix, 'M' + str(row) + str(col), recipe['xform'][4*row+col])
                    curve = bridge.transform_geometry(curve, matrix)
            else:
                raise ValueError('outline_requires_curve_or_extrusion_recipe')
            projected, _ = bridge.project_to_cplane_geometry(curve, cplane.CPlane())
            if projected is None:
                raise ValueError('exact_projection_unavailable')
            return projected
        if not recipe or recipe['kind'] != 'extrusion' or recipe.get('xform'):
            raise ValueError('thickness_requires_untransformed_extrusion_recipe')
        from .kernel import occt_backend as occt
        recipe = dict(recipe)
        direction = r3.Vector3d(*recipe['dir'])
        direction.Unitize()
        distance = action['distance']
        recipe['dir'] = [direction.X*distance, direction.Y*distance, direction.Z*distance]
        return bridge.occt_backed(occt.from_recipe(recipe), recipe)
    if op == 'revolve':
        profile=resolve(action['source'])
        if not isinstance(profile,r3.Curve):
            raise ValueError('curve_source_required')
        result = bridge.make_revolve(profile, action['axis_start'], action['axis_end'],
                                     action['start_degrees'], action['end_degrees'])
        if result is None or kernel.master_of(result) is None or kernel.recipe_of(result) is None:
            raise ValueError('analytic_revolve_unavailable')
        return result
    if op == 'pipe':
        rail = resolve(action['source'])
        if not isinstance(rail,r3.Curve):
            raise ValueError('curve_source_required')
        # A closed rail has no end boundaries to cap (OCCT correctly refuses that
        # operation). Requested solidity is still independently verified below.
        result = bridge.pipe_occt(rail, action['radius'], cap=action['cap'] and not rail.IsClosed)
        if result is None or kernel.master_of(result) is None or kernel.recipe_of(result) is None:
            raise ValueError('analytic_pipe_unavailable')
        return result
    if op == 'loft':
        return bridge.loft_brep([resolve(s) for s in action['sections']], style='Normal')
    if op == 'boolean':
        left,right=resolve(action['left']),resolve(action['right'])
        if not all(inspect_geometry(g,1e-7)['airtight'] for g in (left,right)):
            raise ValueError('boolean_requires_airtight_solids')
        result = bridge.boolean_occt(left,right,
                                     {'union': 'UNION', 'difference': 'DIFFERENCE', 'intersection': 'INTERSECT'}[action['kind']])
        if result is None or kernel.recipe_of(result) is None:
            raise ValueError('analytic_boolean_unavailable')
        return result
    if op == 'transform':
        geom = resolve(action['source']).Duplicate()
        # The SDK builds/composes transforms; bridge moves masters AND recipes.
        center = r3.Point3d(*action['center'])
        scale = r3.Transform.Scale(r3.Plane(center, r3.Vector3d(0, 0, 1)), *action['scale'])
        rotate = r3.Transform.Rotation(math.radians(action['rotation_degrees']), r3.Vector3d(*action['axis']), center)
        translate = r3.Transform.Translation(*action['translation'])
        moved = bridge.transform_geometry(geom, r3.Transform.Multiply(translate, r3.Transform.Multiply(rotate, scale)))
        return moved if moved is not None else geom
    if op == 'mirror':
        from .kernel import occt_backend as occt
        source = resolve(action['source'])
        plan = _native_transform_plan(
            {'op': 'mirror_transform_plan', 'origin': action['origin'], 'normal': action['normal']},
            workflow=workflow,
        )
        # Concrete API reason: rhino3dm proxy + OCP master live in Python; bridge keeps master & recipe in sync.
        moved = bridge.transform_geometry(source.Duplicate(), _transform_from_matrix16(r3, plan['matrix']))
        if moved is None:
            raise ValueError('exact_operation_or_publication_failed')
        master = kernel.master_of(moved)
        if master is not None and occt.is_airtight(master) and occt.volume(master) < 0.0:
            master = master.Reversed()
            kernel.register_master(moved, master)
        if isinstance(moved, r3.Brep) and moved.IsSolid and str(moved.SolidOrientation).endswith('Inward'):
            moved.Flip()
        if isinstance(moved, (r3.Brep, r3.Extrusion)) and kernel.recipe_of(moved) is None:
            raise ValueError('exact_geometry_required')
        return moved
    if op == 'array':
        source = resolve(action['source'])
        plan = _native_transform_plan({
            'op': 'array_transform_plan',
            'kind': action['kind'],
            'count': action['count'],
            'offset': action.get('offset'),
            'axis_origin': action.get('axis_origin'),
            'axis_direction': action.get('axis_direction'),
            'angle_degrees': action.get('angle_degrees'),
            'tolerance': tolerance,
        }, workflow=workflow)
        copies = []
        for entry in plan['copies']:
            moved = bridge.transform_geometry(source.Duplicate(), _transform_from_matrix16(r3, entry['matrix']))
            if moved is None:
                raise ValueError('exact_operation_or_publication_failed')
            if isinstance(moved, (r3.Brep, r3.Extrusion)) and kernel.recipe_of(moved) is None:
                raise ValueError('exact_geometry_required')
            copies.append(moved)
        return copies
    if op == 'join':
        # Exact Join is NOT a boolean: one connected group that consumes every
        # requested source. A group may remain an OPEN surface (cap it later);
        # disconnected or partially-consumed sources are refused, never dropped.
        # Stable canonical code (no raw kernel detail / path reaches the provider).
        sources = [resolve(sr) for sr in action['sources']]
        items = [(str(action['sources'][i]), sources[i]) for i in range(len(sources))]
        result = bridge.join_breps(items, 2 * tolerance)
        if len(result) != 1 or len(result[0][0]) != len(sources):
            raise ValueError('join_connected_group_required')
        return result[0][1]
    if op == 'cap':
        # Exact planar cap to one airtight solid. Declines are surfaced as a
        # stable canonical code -- the native reason stays local (actionable for
        # operators) but its raw text (which may embed paths) never crosses the SDK.
        geom = resolve(action['source'])
        out = bridge.cap_planar_holes_occt(geom, tolerance=tolerance)
        if out is None:
            reason = bridge.last_occt_decline()
            if reason:
                # Keep the actionable detail local-only; log where operators can read it.
                try:
                    import logging
                    logging.getLogger('narwhal3d.cap').warning('cap refused locally: %s', reason)
                except Exception:
                    pass
            raise ValueError('cap_planar_closure_refused')
        return out
    if op == 'offset_curve':
        return _construct_offset_curve(action, resolve, tolerance)
    if op == 'trim_curve':
        return _construct_trim_curve(action, resolve, tolerance)
    raise ValueError('unsupported_modeling_operation')


def _construct_allowlisted_command(plan):
    """Host SDK glue for Rust-planned `command` actions (rhino3dm/OCCT bindings only)."""
    from . import bridge, cplane
    kind = plan['kind']
    if kind == 'line':
        geom = bridge.make_line(plan['start'], plan['end'])
    elif kind == 'circle':
        center = plan['center']
        pl = plan['plane']
        frame = (cplane.CPlane(origin=center, xaxis=(1, 0, 0), yaxis=(0, 1, 0)) if pl == 'world_xy'
                 else cplane.CPlane(origin=center, xaxis=(1, 0, 0), yaxis=(0, 0, 1)) if pl == 'world_xz'
                 else cplane.CPlane(origin=center, xaxis=(0, 1, 0), yaxis=(0, 0, 1)))
        geom = bridge.make_circle(center, plan['radius'], plane=frame)
    elif kind == 'polyline':
        pts = list(plan['points'])
        if plan['closed']:
            pts.append(pts[0])
        geom = bridge.make_polyline(pts, degree=1)
    elif kind == 'arc':
        geom = bridge.make_arc(plan['start'], plan['on_arc'], plan['end'])
    elif kind == 'planar_surface':
        corners = plan['corners']
        boundary = bridge.make_polyline([*corners, corners[0]], degree=1)
        surfaces = bridge.make_planar_srf([boundary])
        if len(surfaces) != 1:
            raise ValueError('command_exact_representation_required')
        geom = surfaces[0]
    else:
        raise ValueError('command_not_allowlisted')
    if plan.get('tag'):
        geom.SetUserString('NarwhalAI.CommandTag', plan['tag'])
    return geom


def publish(app, workflow, descriptor, document_session, scope_check):
    """Synchronous adapter for owned headless tests; the UI uses publish_steps."""
    job = publish_steps(app, workflow, descriptor, document_session, scope_check)
    while True:
        try:
            progress = next(job)
            if progress.get('phase') == 'display_preparing':
                import time
                time.sleep(0.01)  # headless adapter only; UI callers poll on their timer
        except StopIteration as done:
            return done.value


_GROUP_REASONS = frozenset((
    'modeling_cancelled', 'object_not_found', 'duplicate_group_member',
    'conflicting_group_member', 'already_group_member', 'not_group_member',
    'empty_group_update', 'invalid_group_id', 'group_not_found', 'group_empty',
    'invalid_object_id', 'group_member_limit', 'group_member_unavailable',
    'group_name_collision', 'group_table_limit', 'modeling_group_unverified',
    'modeling_context_stale', 'modeling_context_changed', 'modeling_document_changed',
))


def _group_member_row(file, oid, obj=None):
    if obj is None:
        obj = file.Objects.FindId(oid)
    layer_id = None
    if obj is not None:
        index = int(obj.Attributes.LayerIndex)
        if 0 <= index < len(file.Layers):
            layer_id = str(file.Layers[index].Id)
    return dict(
        requested_id=oid,
        object_id=None if obj is None else str(obj.Attributes.Id),
        locked=False if obj is None else str(obj.Attributes.Mode).endswith('Locked'),
        layer_id=layer_id,
    )


def _group_layer_rows(file):
    layers = []
    for layer in file.Layers:
        parent = str(layer.ParentLayerId)
        layers.append(dict(
            id=str(layer.Id),
            parent_id=None if parent == '00000000-0000-0000-0000-000000000000' else parent,
            visible=bool(layer.Visible),
            locked=bool(layer.Locked),
        ))
    return layers


def _group_current_members(file, groups_before, group_id):
    target = next((rec for rec in groups_before if rec['Id'].lower() == group_id.lower()), None)
    if target is None:
        return []
    gi = target['Index']
    rows = []
    for obj in file.Objects:
        groups_on_obj = [int(g) for g in (obj.Attributes.GetGroupList2() or [])]
        if gi in groups_on_obj:
            if len(rows) >= 64:
                raise ValueError('group_member_limit')
            oid = str(obj.Attributes.Id)
            rows.append(_group_member_row(file, oid, obj=obj))
    return rows


def _publish_group_tx(app, workflow, consumed, document_session, scope_check):
    """Host SDK glue for Rust-approved `create_group`, `update_group`, and `ungroup`.

    All validation, refusal policy, and membership verification live in Rust
    (`group_state` + `modeling`). Python only reads `file.Groups`/`file.Objects`
    and applies `AddToGroup`/`RemoveFromGroup` inside one Undo transaction,
    rolling back owned edits on failure.
    """
    import uuid as _uuid
    import rhino3dm as r3

    ticket = consumed['ticket']
    batch = consumed['batch']
    expected = consumed['context']
    step = batch['steps'][0]
    action = step['action']
    op = action['op']
    model, file, ctx = app.model, app.model.file, app.ctx
    baseline = None
    def revision():
        import hashlib
        return dict(document_session=document_session,
                    fingerprint=hashlib.sha256(file.Encode().encode("ascii")).hexdigest(),
                    units=model.unit_system(), undo_top_serial=ctx.undo.top_serial)

    before_revision = dict(document_session=expected['document_session'],
                           fingerprint=expected['fingerprint'], units=expected['units'],
                           undo_top_serial=expected['undo_top_serial'])

    def observed_revision():
        try:
            return revision()
        except Exception:
            return dict(document_session=document_session, available=False,
                        code='revision_read_failed')
    serial = 0
    committed = False
    group_added = False
    owned_group_id = None
    target_gi = None
    added_members = []
    removed_members = []
    code = 'modeling_preparation_failed'
    active_step = step['id']

    def check():
        scope_check()
        if app.model is not model or model.file is not file or app.ctx is not ctx:
            raise ValueError('modeling_document_changed')
        from .ai_box import context as append_context
        live = append_context(app, document_session, record=serial)
        if (live['units'] != expected['units'] or live['tolerance'] != expected['tolerance']
                or not live['layer_available'] or not live['command_idle'] or not live['undo_ready']):
            raise ValueError('modeling_context_changed')

    try:
        check()
        baseline = model.snapshot()
        groups_before = model.group_records()
        layers = _group_layer_rows(file)
        if op == 'create_group':
            objects = [_group_member_row(file, oid) for oid in action['object_ids']]
            plan = workflow._exchange(dict(op='validate_create_group', groups=groups_before,
                objects=objects, layers=layers, name=action.get('name'), new_id=str(_uuid.uuid4())))['plan']
            probe = r3.Group()
            probe.Name = plan['name']
            if probe.Name != plan['name']:
                raise ValueError('modeling_group_unverified')
        elif op == 'update_group':
            current_members = _group_current_members(file, groups_before, action['group_id'])
            plan = workflow._exchange(dict(
                op='validate_update_group',
                groups=groups_before,
                group_id=action['group_id'],
                current_members=current_members,
                add_objects=[_group_member_row(file, oid) for oid in action['add']],
                remove_objects=[_group_member_row(file, oid) for oid in action['remove']],
                layers=layers,
            ))['plan']
        else:
            current_members = _group_current_members(file, groups_before, action['group_id'])
            plan = workflow._exchange(dict(
                op='validate_ungroup',
                groups=groups_before,
                group_id=action['group_id'],
                current_members=current_members,
                layers=layers,
            ))['plan']

        yield dict(phase='preparing', step=step['id'])
        check()
        if context(app, document_session) != expected:
            raise ValueError('modeling_context_stale')

        code = 'modeling_publication_failed'
        serial = ctx.undo.begin('AI ' + batch['label'])
        ctx.note_change()

        owned_group_id = plan['group_id']
        if op == 'create_group':
            gname = plan['name']
            group = r3.Group()
            group.Name = gname
            group.Id = owned_group_id
            try:
                file.Groups.Add(group)
            finally:
                # Ownership is stable UUID, never len(table)-1 on a sparse table.
                for rec in model.group_records():
                    if rec['Id'].lower() == owned_group_id:
                        group_added = True
                        target_gi = rec['Index']
            if not group_added or file.Groups.FindIndex(target_gi).Name != gname:
                raise ValueError('modeling_group_unverified')
            add_ids, remove_ids, expected_ids = plan['member_ids'], [], plan['member_ids']
        else:
            target_gi = plan['group_index']
            existing = file.Groups.FindIndex(target_gi)
            if existing is None or str(existing.Id).lower() != owned_group_id:
                raise ValueError('modeling_group_unverified')
            add_ids = plan.get('add_ids', [])
            remove_ids = plan['remove_ids']
            expected_ids = plan.get('expected_member_ids', [])

        gi = target_gi
        for lower in add_ids:
            obj = file.Objects.FindId(lower)
            if obj is None or str(obj.Attributes.Id).lower() != lower:
                raise ValueError('object_not_found')
            added_members.append(lower)
            obj.Attributes.AddToGroup(gi)
        for lower in remove_ids:
            obj = file.Objects.FindId(lower)
            if obj is None or str(obj.Attributes.Id).lower() != lower:
                raise ValueError('object_not_found')
            before_groups = [int(g) for g in (obj.Attributes.GetGroupList2() or [])]
            obj.Attributes.RemoveFromGroup(gi)
            after_groups = [int(g) for g in (obj.Attributes.GetGroupList2() or [])]
            removed_members.append((lower, before_groups, after_groups))

        check()
        persisted = file.Groups.FindIndex(gi)
        group_id = str(persisted.Id).lower()
        persisted_name = persisted.Name or ''
        actual_members = []
        for obj in file.Objects:
            groups_on_obj = [int(g) for g in (obj.Attributes.GetGroupList2() or [])]
            if gi in groups_on_obj:
                actual_members.append(str(obj.Attributes.Id).lower())
        member_plan = workflow._exchange(dict(op='verify_group_members', expected=expected_ids, actual=actual_members))['plan']

        group_fact = dict(
            step=step['id'],
            group_id=group_id,
            identity_scope='stable_uuid_not_name_or_index',
            name=persisted_name,
            member_ids=member_plan['member_ids'],
            member_count=len(member_plan['member_ids']),
        )
        if op == 'update_group':
            group_fact['added_ids'] = add_ids
            group_fact['removed_ids'] = remove_ids
            group_fact['group_retained'] = True
        elif op == 'ungroup':
            group_fact['removed_ids'] = remove_ids
            group_fact['group_retained'] = True

        output = dict(
            applied=True,
            label=batch['label'],
            objects=[],
            group=group_fact,
            units=expected['units'],
            undo='AI ' + batch['label'],
            undo_serial=serial,
            visual_quality_evaluated=False,
            before_revision=before_revision,
            after_revision=revision(),
        )
        workflow._exchange(dict(op='check_modeling_receipt', batch=batch, output=output,
                                tolerance=expected['tolerance'], require_planar=consumed['require_planar']))
        try:
            ctx.undo.end()
        except Exception:
            if ctx.undo.current_serial != 0 or ctx.undo.top_serial != serial:
                raise
        serial = 0
        output["after_revision"]["undo_top_serial"] = output["undo_serial"]
        committed = True
    except (Exception, GeneratorExit) as failure:
        reason = ("modeling_cancelled" if isinstance(failure, GeneratorExit) else
                  failure.args[0] if failure.args and isinstance(failure.args[0], str) else '')
        reason = reason if reason in _GROUP_REASONS else 'exact_operation_or_publication_failed'
        unchanged = False
        try:
            for lower in reversed(added_members):
                obj = file.Objects.FindId(lower)
                if obj is None:
                    continue
                current_groups = [int(g) for g in (obj.Attributes.GetGroupList2() or [])]
                if target_gi is not None and target_gi in current_groups:
                    obj.Attributes.RemoveFromGroup(target_gi)
            for lower, before_groups, after_groups in reversed(removed_members):
                obj = file.Objects.FindId(lower)
                if obj is None:
                    continue
                current_groups = [int(g) for g in (obj.Attributes.GetGroupList2() or [])]
                if current_groups == after_groups:
                    obj.Attributes.RemoveFromAllGroups()
                    for idx in before_groups:
                        obj.Attributes.AddToGroup(idx)
            if group_added and model.file is file:
                # Remove only our stable UUID, preserving callback-created rows
                # and memberships; never restore the full table over a callback.
                file.Groups.Delete(owned_group_id)
            unchanged = (ctx._same_publication_document(baseline, model.snapshot())
                         if baseline is not None and model.file is file else revision()['fingerprint'] == before_revision['fingerprint'])
            if serial:
                if unchanged or model.file is not file:
                    ctx.undo.abandon()
                else:
                    ctx.undo.end()
                serial = 0
        except Exception:
            unchanged = False
        if serial and ctx.undo.current_serial == serial:
            if model.file is not file:
                ctx.undo.abandon()
            else:
                ctx.undo.end()
        output = dict(code=code, reason=reason, failed_step=active_step,
                      applied=False if unchanged else None, rollback_confirmed=unchanged,
                      retry_safe=False, before_revision=before_revision,
                      after_revision=observed_revision(),
                      guidance='Inspect current objects and groups, then submit a corrected new batch with new call IDs. Never replay this ticket.')
        workflow.modeling_exchange('modeling_publication', document_session, ticket=ticket, output=output, is_error=True)

    if committed:
        result = None
        try:
            try:
                workflow.modeling_exchange('modeling_publication', document_session,
                    ticket=ticket, output=output, is_error=False)
            except Exception:
                try:
                    result = workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
                except ai_assistant.WorkflowUnavailable as failure:
                    if str(failure) != 'modeling_result_pending':
                        raise
                    try:
                        workflow.modeling_exchange('modeling_publication', document_session,
                            ticket=ticket, output=output, is_error=False)
                    except Exception:
                        pass
            if result is None:
                result = workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
        except Exception:
            raise ai_assistant.WorkflowUnavailable(
                'modeling_committed_acknowledgment_unknown_inspect_no_replay') from None
        return result
    return workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']


def publish_steps(app, workflow, descriptor, document_session, scope_check):
    """Consume once before work. Prepare all geometry before document publication.

    A producer error publishes nothing. Publication uses the existing document/Undo
    model and rolls back only our tagged additions and unchanged replacements; it
    never restores a whole document over an external callback's changes.
    """
    from . import bridge, kernel
    ai_assistant.WorkflowSession._main_thread()
    ticket = descriptor['ticket']
    scope_check()
    consume_fields = dict(ticket=ticket, current=context(app, document_session))
    if 'constraints' in descriptor:
        consume_fields['constraints'] = descriptor['constraints']
    consumed = workflow.modeling_exchange('consume_modeling', document_session, **consume_fields)
    if consumed['status'] != 'modeling_consumed':
        raise ai_assistant.WorkflowUnavailable('modeling_approval_required')
    batch = consumed['batch']
    model, file, ctx = app.model, app.model.file, app.ctx
    if batch['steps'][0]['action']['op'] == 'undo':
        try:
            name = ctx.undo_last()
            if name is None:
                raise ValueError('undo_unavailable')
            output = dict(applied=True, objects=[], undo_performed=True, label='Undo ' + name)
            workflow.modeling_exchange('modeling_publication', document_session, ticket=ticket, output=output, is_error=False)
            try:
                rebuild = getattr(app, '_rebuild_layers', None)
                if callable(rebuild):
                    rebuild()
            except Exception:
                pass
        except Exception:
            workflow.modeling_exchange('modeling_publication', document_session, ticket=ticket,
                output=dict(code='undo_outcome_unknown', phase='undo', applied=None,
                            rollback_confirmed=False, retry_safe=False), is_error=True)
        return workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
    if batch['steps'][0]['action']['op'] == 'create_layer':
        return (yield from _publish_create_layer(
            app, workflow, ticket, batch, consumed['context'], consumed, document_session, scope_check))
    if batch['steps'][0]['action']['op'] == 'update_layer':
        return (yield from _publish_update_layer(
            app, workflow, ticket, batch, consumed['context'], consumed, document_session, scope_check))
    if batch['steps'][0]['action']['op'] in ('create_group', 'update_group', 'ungroup'):
        return (yield from _publish_group_tx(app, workflow, consumed, document_session, scope_check))
    expected = consumed['context']
    prepared, facts, originals, added, replaced = {}, {}, {}, [], []
    display_meshes = {}
    attribute_changes, attribute_edits = {}, []
    serial = 0
    committed = False
    token = str(ticket['owner']['conversation']) + ':' + str(ticket['serial'])
    baseline = model.snapshot()
    baseline_encoded = file.Encode()
    counters_before = dict(ctx.counters)
    counter_additions, created_names = {}, set()
    allocations = {'objects': [], 'meshes': []}
    make_display = ctx._make_display_object
    code = 'modeling_preparation_failed'
    active_step = None

    def check():
        scope_check()
        if app.model is not model or model.file is not file or app.ctx is not ctx:
            raise ValueError('modeling_document_changed')
        from .ai_box import context as append_context
        live = append_context(app, document_session, record=serial)
        if (live['units'] != expected['units'] or live['tolerance'] != expected['tolerance']
                or not live['layer_available'] or not live['command_idle'] or not live['undo_ready']):
            raise ValueError('modeling_context_changed')

    def tracked_display(geom, *args, **kwargs):
        from .display_prepare import DisplayPreparationError
        key = kernel.master_key_of(geom)
        if kernel.master_of(geom) is not None:
            if key not in display_meshes:
                raise DisplayPreparationError('display_not_prepared')
            kwargs['prepared_display'] = display_meshes[key]
        if geom.GetUserString('NarwhalAI.Batch') != token:
            return make_display(geom, *args, **kwargs)
        check()
        owned = kwargs.setdefault('allocations', {'objects': [], 'meshes': []})
        try:
            result = make_display(geom, *args, **kwargs)
            check()
            return result
        finally:
            # Retain allocation-time RNA handles even when construction raises.
            for kind in allocations:
                allocations[kind].extend(owned[kind])

    def resolve(source):
        if source in prepared:
            return prepared[source]
        obj = file.Objects.FindId(source)
        if obj is None:
            raise ValueError('object_not_found')
        originals.setdefault(source, (obj.Geometry.Duplicate(), obj.Geometry.Encode()))
        return obj.Geometry

    try:
        for step in batch['steps']:
            active_step = step['id']
            check()
            if step['replace']:
                obj = file.Objects.FindId(step['replace'])
                from .ai_workspace import WorkspaceSnapshots
                layer = file.Layers[obj.Attributes.LayerIndex] if obj is not None else None
                flags = WorkspaceSnapshots(app).layer_flags([str(layer.Id)])[str(layer.Id)] if layer else {}
                if obj is None or str(obj.Attributes.Mode).endswith('Locked') or flags.get('locked') is not False:
                    raise ValueError('replacement_unavailable')
                resolve(step['replace'])
            action = step['action']
            if action['op'] == 'attributes':
                changes = []
                if action.get('name') is not None:
                    if any(str(o.Attributes.Id) != step['replace'] and o.Attributes.Name.casefold() == action['name'].casefold() for o in file.Objects):
                        raise ValueError('object_name_collision')
                    changes.append(('Name', action['name']))
                if action.get('layer_id') is not None:
                    target = next((l for l in file.Layers if str(l.Id) == action['layer_id']), None)
                    from .ai_workspace import WorkspaceSnapshots
                    flags = WorkspaceSnapshots(app).layer_flags([action['layer_id']]).get(action['layer_id'], {})
                    if target is None or flags.get('locked') is not False:
                        raise ValueError('target_layer_unavailable')
                    changes.append(('LayerIndex', target.Index))
                if action.get('color') is not None:
                    import rhino3dm as r3
                    changes.extend([('ObjectColor', tuple(action['color'])+(255,)),
                                    ('ColorSource', r3.ObjectColorSource.ColorFromObject)])
                if action.get('visible') is not None:
                    changes.append(('Visible', action['visible']))
                attribute_changes[step['id']] = changes
            if action['op'] == 'split_curve':
                (
                    pieces,
                    source_length,
                    piece_lengths,
                    source_is_polyline,
                    source_closed,
                    seam_opened,
                ) = _construct_split_curve(action, resolve, expected['tolerance'])
                facts[step['id']] = [
                    dict(
                        inspect_geometry(piece, expected['tolerance']),
                        length=plen,
                        source_length=source_length,
                        source_closed=source_closed,
                        seam_opened=seam_opened,
                        source_is_polyline=source_is_polyline,
                        piece_index=idx,
                        piece_count=len(pieces),
                    )
                    for idx, (piece, plen) in enumerate(zip(pieces, piece_lengths))
                ]
                prepared[step['id']] = pieces
                yield dict(phase='preparing', step=step['id'])
                continue
            if action['op'] == 'command':
                plan = workflow._exchange(dict(
                    op='plan_allowlisted_command', command=action,
                    tolerance=expected['tolerance']))['plan']
                geom = _construct_allowlisted_command(plan)
            else:
                geom = _construct(action, resolve, expected['tolerance'], app=app, workflow=workflow)
            if action['op'] == 'array':
                source_geom = resolve(action['source'])
                src_fact = facts.get(action['source']) or inspect_geometry(source_geom, expected['tolerance'])
                src_centroid = _geometry_centroid(source_geom)
                copy_facts = []
                for idx, copy_geom in enumerate(geom, start=1):
                    cf = inspect_geometry(copy_geom, expected['tolerance'])
                    cf['copy_index'] = idx
                    for key in ('solid', 'volume', 'face_types'):
                        if key in src_fact:
                            cf['source_' + key] = src_fact[key]
                    if src_centroid is not None:
                        cf['source_centroid'] = src_centroid
                    c_centroid = _geometry_centroid(copy_geom)
                    if c_centroid is not None:
                        cf['centroid'] = c_centroid
                    if src_fact.get('solid') and (not cf['airtight'] or cf['volume'] <= 0):
                        raise ValueError('solid_validation_failed')
                    copy_facts.append(cf)
                facts[step['id']] = copy_facts
            else:
                facts[step['id']] = inspect_geometry(geom, expected['tolerance'])
            if action['op'] == 'mirror':
                import rhino3dm as r3
                from .kernel import occt_backend as occt
                source_geom = resolve(action['source'])
                src_fact = facts.get(action['source']) or inspect_geometry(source_geom, expected['tolerance'])
                for key in ('solid', 'volume', 'face_types'):
                    if key in src_fact:
                        facts[step['id']]['source_' + key] = src_fact[key]
                src_centroid = _geometry_centroid(source_geom)
                dst_centroid = _geometry_centroid(geom)
                if src_centroid is not None:
                    facts[step['id']]['source_centroid'] = src_centroid
                if dst_centroid is not None:
                    facts[step['id']]['centroid'] = dst_centroid
                master = kernel.master_of(geom)
                proxy_inward = isinstance(geom, r3.Brep) and geom.IsSolid and str(geom.SolidOrientation).endswith('Inward')
                master_negative = master is not None and occt.is_airtight(master) and occt.volume(master) <= 0.0
                fixed = not proxy_inward and not master_negative
                facts[step['id']]['orientation_fixed'] = fixed
                facts[step['id']]['outward_normals_verified'] = fixed
                if src_fact.get('solid') and (not facts[step['id']]['airtight'] or facts[step['id']]['volume'] <= 0 or not fixed):
                    raise ValueError('solid_validation_failed')
            if action['op'] in ('offset_curve', 'trim_curve'):
                import rhino3dm as r3
                src_geom = resolve(action['source'])
                facts[step['id']]['source_is_polyline'] = bool(
                    isinstance(src_geom, r3.PolylineCurve) or src_geom.IsPolyline()
                )
            if action['op'] == 'boolean' and action['kind'] == 'difference':
                left_id = action['left']
                left_fact = facts.get(left_id) or inspect_geometry(resolve(left_id), expected['tolerance'])
                facts[step['id']]['source_volume'] = left_fact['volume']
                workflow._exchange(dict(op='check_modeling_step', batch=batch,
                    step_id=step['id'], fact=facts[step['id']], tolerance=expected['tolerance']))
            if step['action']['op'] in ('circle', 'curve', 'nurbs') and step['action'].get('closed', True):
                if not facts[step['id']].get('closed'):
                    raise ValueError('closed_curve_required')
            if step['action']['op'] in ('box', 'sphere', 'cylinder', 'cone', 'boolean', 'bevel', 'thickness', 'cap') or (
                    step['action']['op'] == 'extrude' and step['action']['solid']) or (
                    step['action']['op'] == 'pipe' and step['action']['cap']) or (
                    step['action']['op'] == 'revolve' and step['action']['solid']):
                if not facts[step['id']]['airtight'] or facts[step['id']]['volume'] <= 0:
                    raise ValueError('solid_validation_failed')
            prepared[step['id']] = geom
            # Yield only during preparation. Publication remains one short atomic
            # document transaction; a cancel between steps cannot leave half a design.
            yield dict(phase='preparing', step=step['id'])
        # OCCT may spend unbounded native time/memory meshing a perfectly valid
        # NURBS master. Do that on serialized copies, before any document/Undo edit.
        # Include surviving objects: rebuild_display otherwise remeshes those inline.
        from . import display_prepare
        import time
        code = 'modeling_display_preparation_failed'
        targets = [(s['id'], g) for s in batch['steps'] if s['publish']
                   for g in (prepared[s['id']] if isinstance(prepared[s['id']], list) else (prepared[s['id']],))]
        replacing = {s['replace'] for s in batch['steps'] if s['replace']}
        targets.extend((None, obj.Geometry) for obj in file.Objects if str(obj.Attributes.Id) not in replacing)
        display_bytes = 0
        deadline = time.monotonic() + 120.0
        for active_step, geom in targets:
            check()
            key, master = kernel.master_key_of(geom), kernel.master_of(geom)
            if master is None or key in display_meshes:
                continue
            job = display_prepare.DisplayJob(master)
            try:
                while True:
                    check()
                    if context(app, document_session) != expected:
                        raise ValueError('modeling_context_stale')
                    if time.monotonic() > deadline:
                        raise display_prepare.DisplayPreparationError('display_batch_timeout')
                    mesh = job.poll()
                    if mesh is not None:
                        display_bytes += len(mesh.data)
                        if display_bytes > display_prepare.MAX_BATCH_OUTPUT:
                            raise display_prepare.DisplayPreparationError('display_batch_size')
                        display_meshes[key] = mesh
                        break
                    yield dict(phase='display_preparing', step=active_step or 'existing display')
            finally:
                job.close()
        check()
        if context(app, document_session) != expected:
            raise ValueError('modeling_context_stale')
        code = 'modeling_publication_failed'
        serial = ctx.undo.begin('AI ' + batch['label'])
        ctx.note_change()
        ctx._make_display_object = tracked_display
        output_objects = []
        for step in batch['steps']:
            if not step['publish']:
                continue
            active_step = step['id']
            check()
            if step['action']['op'] == 'split_curve':
                pieces = prepared[step['id']]
                piece_facts = facts[step['id']]
                for piece, pfact in zip(pieces, piece_facts):
                    piece.SetUserString('NarwhalAI.Component', step['name'])
                    piece.SetUserString('NarwhalAI.Batch', token)
                    oid, name = ctx.add_geometry(piece, step['name'], publication_check=check)
                    added.append(oid)
                    created_names.add(name)
                    counter_additions[step['name']] = counter_additions.get(step['name'], 0) + 1
                    output_objects.append(dict(step=step['id'], object_id=oid, name=name, **pfact))
                continue
            geom = prepared[step['id']]
            if isinstance(geom, list):
                for copy_geom, copy_fact in zip(geom, facts[step['id']]):
                    copy_geom.SetUserString('NarwhalAI.Component', step['name'])
                    copy_geom.SetUserString('NarwhalAI.Batch', token)
                    oid, name = ctx.add_geometry(copy_geom, step['name'], publication_check=check)
                    added.append(oid)
                    created_names.add(name)
                    counter_additions[step['name']] = counter_additions.get(step['name'], 0) + 1
                    output_objects.append(dict(step=step['id'], object_id=oid, name=name, **copy_fact))
                continue
            geom.SetUserString('NarwhalAI.Component', step['name'])
            geom.SetUserString('NarwhalAI.Batch', token)
            if step['replace']:
                oid = step['replace']
                obj = file.Objects.FindId(oid)
                if obj is None or obj.Geometry.Encode() != originals[oid][1]:
                    raise ValueError('replacement_changed')
                # Register before Delete+Add: an SDK add failure can leave no
                # object at all. Missing targets are ours to restore ONLY when
                # this attempt failed, not after a later callback deleted one.
                attempt = dict(oid=oid, encoded=geom.Encode(), attributes=obj.Attributes, failed=False)
                replaced.append(attempt)
                try:
                    if not model.replace_geometry(oid, geom):
                        raise ValueError('replacement_failed')
                except Exception:
                    attempt['failed'] = True
                    raise
                attrs = file.Objects.FindId(oid).Attributes
                for field, value in attribute_changes.get(step['id'], []):
                    attribute_edits.append((oid, field, getattr(attrs, field), value))
                    setattr(attrs, field, value)
                name = attrs.Name
            else:
                oid, name = ctx.add_geometry(geom, step['name'], publication_check=check)
                added.append(oid)
                created_names.add(name)
                counter_additions[step['name']] = counter_additions.get(step['name'], 0) + 1
            output_objects.append(dict(step=step['id'], object_id=oid, name=name, **facts[step['id']]))
        check()
        ctx.rebuild_display()
        check()
        # Inspect persisted geometry, not merely successful producer return values.
        for row in output_objects:
            is_split = 'piece_index' in row
            row.update(inspect_object(app, row['object_id'], surface_net=False, curve_detail=not is_split))
            if is_split:
                import rhino3dm as r3
                from . import arclength
                persisted = file.Objects.FindId(row['object_id'])
                if persisted is None or not isinstance(persisted.Geometry, r3.Curve):
                    raise ValueError('modeling_curve_unverified')
                prep_piece = prepared[row['step']][row['piece_index']]
                p_geom = persisted.Geometry
                pt_tol = max(expected['tolerance'], 1e-6)
                if (p_geom.PointAtStart.DistanceTo(prep_piece.PointAtStart) > pt_tol
                        or p_geom.PointAtEnd.DistanceTo(prep_piece.PointAtEnd) > pt_tol
                        or p_geom.PointAt(0.5 * (p_geom.Domain.T0 + p_geom.Domain.T1)).DistanceTo(
                            prep_piece.PointAt(0.5 * (prep_piece.Domain.T0 + prep_piece.Domain.T1))
                        ) > pt_tol):
                    raise ValueError('modeling_curve_unverified')
                actual_len = float(arclength.length_of(p_geom, tolerance=expected['tolerance']))
                prep_len = float(row['length'])
                if abs(actual_len - prep_len) > max(expected['tolerance'], 1e-6, prep_len * 1e-6):
                    raise ValueError('modeling_curve_unverified')
                row['length'] = actual_len
        # SDK writes must be read back before history is finalized. The native
        # general receipt preflight checks geometry, while its attribute policy
        # is enforced again only when the canonical receipt is recorded.
        for oid, field, before, owned in attribute_edits:
            obj = file.Objects.FindId(oid)
            if obj is None or getattr(obj.Attributes, field) != owned:
                raise ValueError('modeling_attributes_unverified')
        output = dict(applied=True, label=batch['label'], objects=output_objects,
                      units=expected['units'], undo='AI ' + batch['label'], undo_serial=serial,
                      assembly=len(output_objects) > 1, visual_quality_evaluated=False)
        if 'derivation' in consumed:
            output['derivation'] = consumed['derivation']
        receipt_check = dict(op='check_modeling_receipt', batch=batch, output=output,
                             tolerance=expected['tolerance'], require_planar=consumed['require_planar'])
        if consumed.get('constraints') is not None:
            receipt_check['constraints'] = consumed['constraints']
        workflow._exchange(receipt_check)
        try:
            ctx.undo.end()
        except Exception:
            # An exception AFTER the history backend accepted end() must not
            # turn a finalized transaction back into a rollback candidate.
            if ctx.undo.current_serial != 0 or ctx.undo.top_serial != serial:
                raise
        serial = 0
        committed = True
    except Exception as failure:
        reason = failure.args[0] if failure.args and isinstance(failure.args[0], str) else ''
        reason = reason if reason in ('request_requires_planar_2d_geometry_not_relief_solids',
            'modeling_dimensions_unverified', 'modeling_curve_unverified', 'modeling_attributes_unverified', 'modeling_planar_profile_unverified', 'object_not_found',
            'analytic_boolean_unavailable', 'analytic_bevel_unavailable', 'analytic_pipe_unavailable', 'analytic_revolve_unavailable', 'curve_source_required', 'boolean_requires_airtight_solids',
                        'outline_requires_curve_or_extrusion_recipe', 'thickness_requires_untransformed_extrusion_recipe',
                        'replacement_unavailable', 'replacement_changed', 'target_layer_unavailable', 'object_name_collision',
                        'modeling_context_stale', 'modeling_context_changed', 'modeling_document_changed',
            'solid_validation_failed', 'exact_geometry_required',
            'join_connected_group_required', 'cap_planar_closure_refused',
            'offset_curve_refused', 'offset_plane_mismatch', 'offset_exact_unsupported',
            'split_curve_no_interior_cuts', 'split_curve_failed',
            'trim_no_intersection', 'trim_ambiguous_keep_point', 'trim_self_intersection_unsupported',
            'exact_curve_required', 'modeling_receipt_budget',
            'constraint_solid_unmet', 'constraint_airtight_unmet',
            'constraint_curve_closure_unmet', 'constraint_curve_degree_unmet',
            'constraint_dimensions_unmet', 'constraint_receipt_missing_step',
            'constraint_target_not_published', 'constraint_envelope_changed',
            'constraint_unavailable_minimum_wall_thickness',
            'constraint_unavailable_aesthetic', 'constraint_unavailable_global_continuity',
            'unknown_constraint_check',
            'absent_subtraction_not_reported_as_hole',
            'subtraction_evidence_unavailable',
            *_ALLOWLISTED_COMMAND_CODES,
            'invalid_bevel_size', 'bevel_edges_empty', 'bevel_edges_limit',
            'bevel_selected_edges_require_existing_source',
            'unknown_bevel_edge_index', 'invalid_bevel_source_revision',
            'stale_bevel_source_revision', 'duplicate_bevel_edge',
            'modeling_bevel_recipe_unverified', 'modeling_bevel_edges_unverified',
            'modeling_bevel_analytic_surface_unverified',
            'invalid_mirror_plane_origin', 'invalid_mirror_plane_normal',
            'invalid_array_count', 'conflicting_array_fields',
            'missing_linear_array_offset', 'invalid_linear_array_offset',
            'missing_polar_array_fields', 'invalid_polar_array_axis_origin',
            'invalid_polar_array_axis_direction', 'invalid_polar_array_angle',
            'array_must_be_published', 'array_cannot_replace_object',
            'array_step_cannot_be_single_source',
            'modeling_mirror_orientation_unverified', 'modeling_mirror_face_types_unverified',
            'modeling_mirror_centroid_unverified', 'modeling_array_copy_index_unverified',
            'modeling_array_face_types_unverified', 'modeling_array_centroid_unverified',
            'modeling_solid_unverified', 'modeling_receipt_invalid',
            'modeling_receipt_budget') else 'exact_operation_or_publication_failed'
        from .display_prepare import DisplayPreparationError
        if isinstance(failure, DisplayPreparationError):
            # Stable refusal codes, not worker stderr/paths, may reach the provider.
            candidate = str(failure).split(':', 1)[0]
            reason = (candidate if candidate and len(candidate) <= 96
                      and all(c.isascii() and (c.isalnum() or c in '_-') for c in candidate)
                      else 'display_preparation_failed')
        unchanged = False
        if code == 'modeling_display_preparation_failed' and not serial:
            # No publication has begun. In particular, never run tag-based rollback
            # against historical objects whose persisted ticket tags may coincide.
            unchanged = (ctx._same_publication_document(baseline, model.snapshot())
                         if model.file is file else file.Encode() == baseline_encoded)
            guidance = ('Display preparation stopped before publication; inspect current objects. Never replay this ticket.'
                        if unchanged else
                        'Rollback is unconfirmed and document state is unknown; inspect current objects before taking any action. Never replay this ticket.')
            output = dict(code=code, reason=reason, phase='display_preparing', failed_step=active_step,
                          applied=False if unchanged else None, rollback_confirmed=unchanged,
                          retry_safe=False, guidance=guidance)
            workflow.modeling_exchange('modeling_publication', document_session, ticket=ticket, output=output, is_error=True)
            return workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
        try:
            # Work against the captured file, never whichever document is active
            # now. Only this ticket's insertions and unchanged replacements belong
            # to us; unrelated callback edits and their allocations must survive.
            for obj in list(file.Objects):
                oid = str(obj.Attributes.Id)
                if obj.Geometry.GetUserString('NarwhalAI.Batch') == token and oid not in originals:
                    file.Objects.Delete(oid)
            for oid, field, before, owned in reversed(attribute_edits):
                obj = file.Objects.FindId(oid)
                if obj is not None and getattr(obj.Attributes, field) == owned:
                    setattr(obj.Attributes, field, before)
            for attempt in reversed(replaced):
                oid = attempt['oid']
                obj = file.Objects.FindId(oid)
                if (obj is None and attempt['failed']) or (
                        obj is not None and obj.Geometry.Encode() == attempt['encoded']):
                    attrs = attempt['attributes'] if obj is None else obj.Attributes
                    if obj is not None:
                        file.Objects.Delete(oid)
                    if str(file.Objects.Add(originals[oid][0], attrs)) != oid:
                        raise ValueError('rollback_identity_changed')
            ctx._remove_publication_allocations(allocations)
            for base, count in counter_additions.items():
                previous = counters_before.get(base, 0)
                if ctx.counters.get(base) == previous + count:
                    if base in counters_before:
                        ctx.counters[base] = previous
                    else:
                        ctx.counters.pop(base, None)
            from . import selection_state
            selection_state.remove_created(model, created_names)
            unchanged = (ctx._same_publication_document(baseline, model.snapshot())
                         if model.file is file else file.Encode() == baseline_encoded)
            if serial:
                if unchanged or model.file is not file:
                    # An old-file snapshot must never enter a replacement file's
                    # history, even if unrelated old-file edits make rollback unknown.
                    ctx.undo.abandon()
                else:
                    ctx.undo.end()
                serial = 0
                if app.model is model and model.file is file and app.ctx is ctx:
                    ctx.rebuild_display()
        except Exception:
            unchanged = False
        if serial and ctx.undo.current_serial == serial:
            if model.file is not file:
                ctx.undo.abandon()
            else:
                ctx.undo.end()
        phase = ('preparing' if code == 'modeling_preparation_failed'
                 else 'display_preparing' if code == 'modeling_display_preparation_failed'
                 else 'publishing')
        guidance = ('Inspect current objects, then submit a corrected new batch with new call IDs. Never replay this ticket.'
                    if unchanged else
                    'Rollback is unconfirmed and document state is unknown; inspect current objects before taking any action. Never replay this ticket.')
        output = dict(code=code, reason=reason, phase=phase, failed_step=active_step,
                      applied=False if unchanged else None, rollback_confirmed=unchanged,
                      retry_safe=False, guidance=guidance)
        workflow.modeling_exchange('modeling_publication', document_session, ticket=ticket, output=output, is_error=True)
    finally:
        if ctx._make_display_object is tracked_display:
            ctx._make_display_object = make_display
        published = {s['id'] for s in batch['steps'] if s['publish']} if committed else set()
        for sid, item in prepared.items():
            if sid not in published:
                for geom in (item if isinstance(item, list) else (item,)):
                    key, master = kernel.master_key_of(geom), kernel.master_of(geom)
                    if key and master is not None:
                        kernel.discard_master_binding(key, master)
    if committed:
        # Irreversible boundary: the document AND history are now committed.
        # Only reconcile the receipt; never rerun geometry or roll it back here.
        result = None
        try:
            try:
                workflow.modeling_exchange('modeling_publication', document_session,
                    ticket=ticket, output=output, is_error=False)
            except Exception:
                try:
                    result = workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
                except ai_assistant.WorkflowUnavailable as failure:
                    if str(failure) != 'modeling_result_pending':
                        raise
                    # The native gate says no receipt was accepted. Retry recording
                    # the same receipt once, NOT consuming or executing the batch.
                    try:
                        workflow.modeling_exchange('modeling_publication', document_session,
                            ticket=ticket, output=output, is_error=False)
                    except Exception:
                        pass  # query also covers acceptance followed by a lost reply
            if result is None:
                result = workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
        except Exception:
            raise ai_assistant.WorkflowUnavailable(
                'modeling_committed_acknowledgment_unknown_inspect_no_replay') from None
        try:
            ctx.select_by_names([o['name'] for o in output_objects], already_expanded=True)
        except Exception:
            pass  # selection is presentation, not part of the committed transaction
        return result
    return workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']


_CREATE_LAYER_REASONS = frozenset((
    'invalid_layer_name', 'invalid_parent_id', 'invalid_layer_id', 'duplicate_layer_id',
    'too_many_layers', 'layer_limit_reached', 'parent_layer_not_found', 'parent_chain_broken',
    'parent_cycle', 'layer_depth_limit', 'parent_layer_locked', 'parent_layer_hidden',
    'duplicate_layer_name', 'modeling_layer_unverified', 'layer_creation_failed',
    'modeling_context_stale', 'modeling_context_changed', 'modeling_document_changed',
    'create_layer_must_be_separate_batch',
))


def _publish_create_layer(app, workflow, ticket, batch, expected, consumed, document_session, scope_check):
    """Minimal SDK glue for one Rust-validated empty layer creation with one Undo."""
    import uuid
    import rhino3dm as r3
    from .ai_workspace import NIL_UUID

    model, file, ctx = app.model, app.model.file, app.ctx
    step = batch['steps'][0]
    action = step['action']
    serial = 0
    committed = False
    created_id = None
    baseline_layers = model.layer_records()
    baseline_material_layers = tuple((str(l.Id), l.RenderMaterialIndex) for l in file.Layers)
    baseline_encoded = file.Encode()
    code = 'modeling_preparation_failed'

    def check():
        scope_check()
        if app.model is not model or model.file is not file or app.ctx is not ctx:
            raise ValueError('modeling_document_changed')
        from .ai_box import context as append_context
        live = append_context(app, document_session, record=serial)
        if (live['units'] != expected['units'] or live['tolerance'] != expected['tolerance']
                or not live['layer_available'] or not live['command_idle'] or not live['undo_ready']):
            raise ValueError('modeling_context_changed')

    def layer_rows():
        rows = []
        for idx in range(len(file.Layers)):
            layer = file.Layers[idx]
            parent = str(layer.ParentLayerId)
            rows.append({
                'id': str(layer.Id),
                'name': str(layer.Name or ''),
                'parent_id': None if parent == NIL_UUID else parent,
                'visible': bool(layer.Visible),
                'locked': bool(layer.Locked),
            })
        return rows

    try:
        check()
        plan = workflow._exchange(dict(
            op='validate_create_layer',
            layers=layer_rows(),
            name=action['name'],
            parent_id=action.get('parent_id'),
        ))['plan']
        # Yield only during preparation before any document or Undo mutation.
        yield dict(phase='preparing', step=step['id'])
        check()
        if context(app, document_session) != expected:
            raise ValueError('modeling_context_stale')
        code = 'modeling_publication_failed'
        serial = ctx.undo.begin('AI ' + batch['label'])
        ctx.note_change()
        layer = r3.Layer()
        layer.Name = plan['name']
        rgb = action.get('color') or [255, 255, 255]
        layer.Color = (int(rgb[0]), int(rgb[1]), int(rgb[2]), 255)
        layer.Visible = True
        layer.Locked = False
        layer.ParentLayerId = (uuid.UUID(plan['parent_id'])
                               if plan['parent_id'] is not None else uuid.UUID(int=0))
        # Bind rollback ownership before the SDK can insert and then raise.
        layer.Id = str(uuid.uuid4())
        candidate_id = str(layer.Id)
        if any(str(row.Id) == candidate_id for row in file.Layers):
            raise ValueError('layer_creation_failed')
        created_id = candidate_id
        created_index = int(file.Layers.Add(layer))
        if created_index < 0 or created_index >= len(file.Layers):
            raise ValueError('layer_creation_failed')
        created = file.Layers[created_index]
        if str(created.Id) != created_id:
            raise ValueError('modeling_layer_unverified')
        check()
        post_rows = [
            {'id': r['id'], 'parent_id': r['parent_id'], 'visible': r['visible'], 'locked': r['locked']}
            for r in layer_rows()
        ]
        inherited = workflow._exchange(dict(
            op='workspace_layers',
            layers=post_rows,
            targets=[created_id],
        ))['flags'].get(created_id, {})
        if not inherited.get('available'):
            raise ValueError('modeling_layer_unverified')
        actual_parent = str(created.ParentLayerId)
        actual_parent_id = None if actual_parent == NIL_UUID else actual_parent.lower()
        object_count = sum(1 for o in file.Objects if int(o.Attributes.LayerIndex) == created_index)
        layer_fact = dict(
            step=step['id'],
            layer_id=created_id,
            name=str(created.Name or ''),
            parent_id=actual_parent_id,
            color=list(created.Color),
            visible=bool(created.Visible),
            locked=bool(created.Locked),
            inherited_visible=bool(inherited['visible']),
            inherited_locked=bool(inherited['locked']),
            object_count=object_count,
        )
        output = dict(
            applied=True,
            label=batch['label'],
            objects=[],
            layer=layer_fact,
            units=expected['units'],
            undo='AI ' + batch['label'],
            undo_serial=serial,
            assembly=False,
            visual_quality_evaluated=False,
        )
        workflow._exchange(dict(
            op='check_modeling_receipt',
            batch=batch,
            output=output,
            tolerance=expected['tolerance'],
            require_planar=consumed['require_planar'],
        ))
        try:
            ctx.undo.end()
        except Exception:
            if ctx.undo.current_serial != 0 or ctx.undo.top_serial != serial:
                raise
        serial = 0
        committed = True
    except Exception as failure:
        reason = failure.args[0] if failure.args and isinstance(failure.args[0], str) else ''
        reason = reason if reason in _CREATE_LAYER_REASONS else 'exact_operation_or_publication_failed'
        unchanged = False
        try:
            if (created_id is not None and model.file is file
                    and any(str(file.Layers[i].Id) == created_id for i in range(len(file.Layers)))):
                live_records = [rec for rec in model.layer_records() if rec['Id'] != created_id]
                live_materials = {
                    str(file.Layers[i].Id): file.Layers[i].RenderMaterialIndex
                    for i in range(len(file.Layers))
                    if str(file.Layers[i].Id) != created_id
                }
                model._replace_layer_table(live_records)
                file = model.file
                for layer in file.Layers:
                    lid = str(layer.Id)
                    if lid in live_materials:
                        layer.RenderMaterialIndex = live_materials[lid]
            unchanged = (
                model.layer_records() == baseline_layers
                and tuple((str(l.Id), l.RenderMaterialIndex) for l in model.file.Layers) == baseline_material_layers
                if model.file is file else file.Encode() == baseline_encoded
            )
            if serial:
                if unchanged or model.file is not file:
                    ctx.undo.abandon()
                else:
                    ctx.undo.end()
                serial = 0
        except Exception:
            unchanged = False
        if serial and ctx.undo.current_serial == serial:
            if model.file is not file:
                ctx.undo.abandon()
            else:
                ctx.undo.end()
        output = dict(
            code=code,
            reason=reason,
            failed_step=step['id'],
            applied=False if unchanged else None,
            rollback_confirmed=unchanged,
            retry_safe=False,
            guidance='Inspect current layers, then submit a corrected new batch with new call IDs. Never replay this ticket.',
        )
        workflow.modeling_exchange('modeling_publication', document_session, ticket=ticket, output=output, is_error=True)
    if committed:
        result = None
        try:
            try:
                workflow.modeling_exchange('modeling_publication', document_session,
                    ticket=ticket, output=output, is_error=False)
            except Exception:
                try:
                    result = workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
                except ai_assistant.WorkflowUnavailable as failure:
                    if str(failure) != 'modeling_result_pending':
                        raise
                    try:
                        workflow.modeling_exchange('modeling_publication', document_session,
                            ticket=ticket, output=output, is_error=False)
                    except Exception:
                        pass
            if result is None:
                result = workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
        except Exception:
            raise ai_assistant.WorkflowUnavailable(
                'modeling_committed_acknowledgment_unknown_inspect_no_replay') from None
        try:
            rebuild = getattr(app, '_rebuild_layers', None)
            if callable(rebuild):
                rebuild()
        except Exception:
            pass  # panel refresh is presentation, not part of the committed transaction
        return result
    return workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']


_UPDATE_LAYER_REASONS = frozenset((
    'invalid_layer_name', 'invalid_layer_id', 'invalid_current_layer_id',
    'invalid_parent_id', 'duplicate_layer_id', 'too_many_layers',
    'layer_not_found', 'current_layer_not_found', 'empty_layer_update',
    'parent_chain_broken', 'parent_cycle', 'layer_depth_limit',
    'duplicate_layer_name', 'current_layer_cannot_be_hidden',
    'current_layer_cannot_be_locked', 'modeling_layer_unverified',
    'layer_update_failed', 'modeling_context_stale',
    'modeling_context_changed', 'modeling_document_changed',
    'update_layer_must_be_separate_batch',
))


def _publish_update_layer(app, workflow, ticket, batch, expected, consumed, document_session, scope_check):
    """Minimal SDK glue for one Rust-validated layer edit with one Undo."""
    import sys
    from .ai_workspace import NIL_UUID

    model, file, ctx = app.model, app.model.file, app.ctx
    step = batch['steps'][0]
    action = step['action']
    serial = 0
    committed = False
    target_index = None
    orig_state = None
    changed_current = False
    pre_pub_current_index = None
    baseline_layers = model.layer_records()
    baseline_material_layers = tuple((str(l.Id), l.RenderMaterialIndex) for l in file.Layers)
    baseline_encoded = file.Encode()
    code = 'modeling_preparation_failed'

    def check():
        scope_check()
        if app.model is not model or model.file is not file or app.ctx is not ctx:
            raise ValueError('modeling_document_changed')
        from .ai_box import context as append_context
        live = append_context(app, document_session, record=serial)
        if (live['units'] != expected['units'] or live['tolerance'] != expected['tolerance']
                or not live['layer_available'] or not live['command_idle'] or not live['undo_ready']):
            raise ValueError('modeling_context_changed')

    def layer_rows():
        rows = []
        for idx in range(len(file.Layers)):
            layer = file.Layers[idx]
            parent = str(layer.ParentLayerId)
            rows.append({
                'id': str(layer.Id),
                'name': str(layer.Name or ''),
                'parent_id': None if parent == NIL_UUID else parent,
                'visible': bool(layer.Visible),
                'locked': bool(layer.Locked),
            })
        return rows

    def current_layer_id():
        idx = int(model.current_layer_index)
        return str(file.Layers[idx].Id) if 0 <= idx < len(file.Layers) else None

    try:
        check()
        pre_yield_current_id = current_layer_id()
        plan = workflow._exchange(dict(
            op='validate_update_layer',
            layers=layer_rows(),
            current_layer_id=pre_yield_current_id,
            layer_id=action['layer_id'],
            name=action.get('name'),
            color=action.get('color'),
            visible=action.get('visible'),
            locked=action.get('locked'),
            make_current=action.get('make_current'),
        ))['plan']
        yield dict(phase='preparing', step=step['id'])
        check()
        if current_layer_id() != pre_yield_current_id:
            raise ValueError('modeling_context_changed')
        if context(app, document_session) != expected:
            raise ValueError('modeling_context_stale')
        code = 'modeling_publication_failed'
        target_index = next(
            (i for i in range(len(file.Layers)) if str(file.Layers[i].Id).lower() == plan['layer_id']),
            None,
        )
        if target_index is None:
            raise ValueError('layer_not_found')
        serial = ctx.undo.begin('AI ' + batch['label'])
        ctx.note_change()
        layer = file.Layers[target_index]
        orig_parent_raw = str(layer.ParentLayerId)
        orig_parent_id = None if orig_parent_raw == NIL_UUID else orig_parent_raw.lower()
        orig_state = (str(layer.Name or ''), tuple(layer.Color), bool(layer.Visible), bool(layer.Locked))
        pre_pub_current_index = int(model.current_layer_index)
        if action.get('name') is not None:
            layer.Name = plan['name']
        if plan['color'] is not None:
            rgb = plan['color']
            layer.Color = (int(rgb[0]), int(rgb[1]), int(rgb[2]), 255)
        if action.get('visible') is not None:
            layer.Visible = bool(plan['visible'])
        if action.get('locked') is not None:
            layer.Locked = bool(plan['locked'])
        if plan['make_current']:
            changed_current = True
            model.set_current_layer(target_index)
        updated = file.Layers[target_index]
        if str(updated.Id).lower() != plan['layer_id']:
            raise ValueError('modeling_layer_unverified')
        actual_parent = str(updated.ParentLayerId)
        actual_parent_id = None if actual_parent == NIL_UUID else actual_parent.lower()
        if actual_parent_id != orig_parent_id:
            raise ValueError('modeling_layer_unverified')
        check()
        post_rows = [
            {'id': r['id'], 'parent_id': r['parent_id'], 'visible': r['visible'], 'locked': r['locked']}
            for r in layer_rows()
        ]
        inherited = workflow._exchange(dict(
            op='workspace_layers',
            layers=post_rows,
            targets=[str(updated.Id)],
        ))['flags'].get(str(updated.Id), {})
        if not inherited.get('available'):
            raise ValueError('modeling_layer_unverified')
        object_count = sum(1 for o in file.Objects if int(o.Attributes.LayerIndex) == target_index)
        layer_fact = dict(
            step=step['id'],
            layer_id=str(updated.Id).lower(),
            name=str(updated.Name or ''),
            parent_id=actual_parent_id,
            color=list(updated.Color),
            visible=bool(updated.Visible),
            locked=bool(updated.Locked),
            inherited_visible=bool(inherited['visible']),
            inherited_locked=bool(inherited['locked']),
            is_current=(int(model.current_layer_index) == target_index),
            object_count=object_count,
        )
        output = dict(
            applied=True,
            label=batch['label'],
            objects=[],
            layer=layer_fact,
            units=expected['units'],
            undo='AI ' + batch['label'],
            undo_serial=serial,
            assembly=False,
            visual_quality_evaluated=False,
        )
        workflow._exchange(dict(
            op='check_modeling_receipt',
            batch=batch,
            output=output,
            tolerance=expected['tolerance'],
            require_planar=consumed['require_planar'],
        ))
        try:
            ctx.undo.end()
        except Exception:
            if ctx.undo.current_serial != 0 or ctx.undo.top_serial != serial:
                raise
        serial = 0
        committed = True
    except Exception as failure:
        reason = failure.args[0] if failure.args and isinstance(failure.args[0], str) else ''
        reason = reason if reason in _UPDATE_LAYER_REASONS else 'exact_operation_or_publication_failed'
        unchanged = False
        try:
            if (orig_state is not None and target_index is not None and model.file is file
                    and 0 <= target_index < len(file.Layers)
                    and str(file.Layers[target_index].Id).lower() == plan['layer_id']):
                layer = file.Layers[target_index]
                layer.Name, layer.Color, layer.Visible, layer.Locked = orig_state
                if changed_current and pre_pub_current_index is not None and int(model.current_layer_index) == target_index:
                    model.current_layer_index = pre_pub_current_index
            unchanged = (
                model.layer_records() == baseline_layers
                and (not changed_current or pre_pub_current_index is None
                     or int(model.current_layer_index) == pre_pub_current_index)
                and tuple((str(l.Id), l.RenderMaterialIndex) for l in model.file.Layers) == baseline_material_layers
                if model.file is file else file.Encode() == baseline_encoded
            )
            if serial:
                if unchanged or model.file is not file:
                    ctx.undo.abandon()
                else:
                    ctx.undo.end()
                serial = 0
        except Exception:
            unchanged = False
        if serial and ctx.undo.current_serial == serial:
            if model.file is not file:
                ctx.undo.abandon()
            else:
                ctx.undo.end()
        output = dict(
            code=code,
            reason=reason,
            failed_step=step['id'],
            applied=False if unchanged else None,
            rollback_confirmed=unchanged,
            retry_safe=False,
            guidance='Inspect current layers, then submit a corrected new batch with new call IDs. Never replay this ticket.',
        )
        workflow.modeling_exchange('modeling_publication', document_session, ticket=ticket, output=output, is_error=True)
    if committed:
        try:
            rebuild = getattr(app, '_rebuild_layers', None)
            if callable(rebuild):
                rebuild()
            ui_mod = sys.modules.get(__package__ + '.ui')
            if ui_mod is not None and getattr(ui_mod, 'app_state', None) is app:
                ui_mod.apply_layer_state()
                ui_mod._tag_redraw_viewports()
        except Exception:
            pass  # panel refresh is presentation, not part of the committed transaction
        result = None
        try:
            try:
                workflow.modeling_exchange('modeling_publication', document_session,
                    ticket=ticket, output=output, is_error=False)
            except Exception:
                try:
                    result = workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
                except ai_assistant.WorkflowUnavailable as failure:
                    if str(failure) != 'modeling_result_pending':
                        raise
                    try:
                        workflow.modeling_exchange('modeling_publication', document_session,
                            ticket=ticket, output=output, is_error=False)
                    except Exception:
                        pass
            if result is None:
                result = workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
        except Exception:
            raise ai_assistant.WorkflowUnavailable(
                'modeling_committed_acknowledgment_unknown_inspect_no_replay') from None
        return result
    return workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']
