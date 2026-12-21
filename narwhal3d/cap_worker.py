"""OCP/ctypes boundary only. Rust owns Cap worker time/memory/process containment.

Untrusted BinTools and recipe rebuilds NEVER run in the application process.
The parent decodes only freshly serialized output from a successful private worker
whose native admission checked all source/snapshot/result geometry and occurrences.
There is no hash-only provenance, env-variable bypass or in-process fallback.
The persistent worker's pool and protocol are native/application_core/src/worker_lease.rs.
"""
import json
import os
from pathlib import Path
import sys
import tempfile

TIMEOUT = 30.0
MEMORY_MIB = 4096
MAX_INPUT = 32 * 1024 * 1024
MAX_OUTPUT = 64 * 1024 * 1024
SERVE = '--serve'
# Set only by the canonical module's worker entry, never by request/environment.
_ACTIVE = False


def _command():
    from .narwhal_document import _runtime_command
    return _runtime_command('cap_worker.py', Path(SERVE))


def submit(mode, *, recipe=None, tolerance=1e-6, source=None, snapshot=None, target=None, raw=False):
    """Transport exact inputs into a mandatory Rust-supervised private process."""
    from . import converter_process, document_admission
    from .kernel import occt_backend as ob
    supervisor = converter_process._supervisor()
    if supervisor is None:
        raise ob.KernelError('cap_supervisor_unavailable')
    # Pin the ABI/capability-qualified parent's actual library, not a child search
    # result or any path supplied by a document. No BinTools is decoded here.
    library = ob._cap_native_binding()
    env = converter_process._environment({'PYTHONDONTWRITEBYTECODE': '1',
                                         'NARWHAL_GEOMETRY_CORE': str(library._name)})
    if ob.native_shape_mode():
        env[ob.NATIVE_SHAPES_ENV] = "1"
    with tempfile.TemporaryDirectory(prefix='narwhal-cap-') as tmp:
        root = Path(tmp)
        request = json.dumps({'mode': mode, 'recipe': recipe, 'tolerance': tolerance},
                             allow_nan=False).encode()
        total = len(request)
        for name, data in (('source', source), ('snapshot', snapshot), ('target', target)):
            if data is not None:
                total += len(data)
                if not 0 < len(data) <= MAX_INPUT or total > MAX_INPUT:
                    raise ob.KernelError('cap_input_size')
                (root/(name+'.brep')).write_bytes(data)
        if total > MAX_INPUT:
            raise ob.KernelError('cap_input_size')
        (root/'request.json').write_bytes(request)
        # One contained worker serves consecutive requests; any failure, refusal or deadline
        # ends it, so nothing later runs in a worker that saw a refused input (BH-0016).
        refusal = document_admission.call('run_leased', request=tmp, contained={
            'supervisor': supervisor, 'timeout_ms': round(TIMEOUT*1000), 'memory_mib': MEMORY_MIB,
            'environment': env, 'command': list(_command())})
        if refusal is not None:
            raise ob.KernelError(refusal)
        report_path = root/'result.json'
        output_path = root/'result.brep'
        if not report_path.is_file() or report_path.stat().st_size > MAX_OUTPUT:
            raise ob.KernelError('cap_result_report_size')
        try:
            report = json.loads(report_path.read_bytes())
            if not isinstance(report, dict):
                raise ValueError('not a result object')
        except (ValueError, TypeError) as exc:
            raise ob.KernelError('cap_result_protocol') from exc
        if report.get('protocol') != 1 or report.get('mode') != mode:
            raise ob.KernelError('cap_result_protocol')
        if mode == 'verify':
            return None, None
        if not output_path.is_file() or not 0 < output_path.stat().st_size <= MAX_INPUT:
            raise ob.KernelError('cap_result_size')
        # This is not an arbitrary snapshot: the file was freshly emitted only
        # after successful native admission/verification in our private worker.
        output = output_path.read_bytes()
        return (output if raw else ob.shape_from_bytes(output)), report.get('recipe')


def _serve():
    """Persistent worker loop: one request directory per stdin line, one reply line each."""
    # Native/OCCT chatter on fd 1 must never be mistaken for a protocol reply.
    protocol = os.fdopen(os.dup(1), 'w', encoding='utf-8')
    os.dup2(2, 1)
    sys.stdout = sys.stderr
    for line in sys.stdin:
        try:
            _worker(Path(line.rstrip('\n')))
            reply = {'ok': True}
        except BaseException as exc:  # noqa: BLE001 - reported, then this worker ends
            reply = {'ok': False, 'error': f'{type(exc).__name__}: {exc}'[-2048:]}
        protocol.write(json.dumps(reply)+'\n')
        protocol.flush()
        if not reply['ok']:
            # A refused input may have left native state behind: never serve again.
            raise SystemExit(1)


def _worker(root):
    global _ACTIVE
    _ACTIVE = True
    from .kernel import occt_backend as ob
    ob._need()
    ob.document_validation_threads()
    request_path = root/'request.json'
    if request_path.stat().st_size > MAX_INPUT:
        raise ob.KernelError('cap_input_size')
    request = json.loads(request_path.read_bytes())
    mode, recipe, tolerance = request['mode'], request['recipe'], request['tolerance']
    def read(name):
        path = root/(name+'.brep')
        if not path.exists():
            return None
        if not 0 < path.stat().st_size <= MAX_INPUT:
            raise ob.KernelError('cap_input_size')
        return path.read_bytes()
    report = {'protocol': 1, 'mode': mode}
    if mode == 'verify':
        ob._verify_cap_native_bytes(read('source'), read('snapshot'), read('target'), tolerance)
    elif mode in ('cap', 'create'):
        data = read('source')
        if data is None:
            if mode != 'create' or recipe is None:
                raise ob.KernelError('cap_missing_source')
            data = ob.shape_to_bytes(ob.from_recipe(recipe), triangles=False)
        output = ob._cap_native_bytes(data, tolerance)
        if mode == 'create':
            # Source decode here is safe only AFTER the identical bytes passed
            # native cap's occurrence/geometry budgets and exact validity checks.
            source = ob.shape_from_bytes(data)
            shape = ob.shape_from_bytes(output)
            base = recipe or ob.native_master_recipe(source)
            tree = {'kind': 'cap', 'version': 1, 'a': base, 'tolerance': tolerance,
                    'source': ob.native_master_recipe(source), 'result': ob.native_master_recipe(shape)}
            ob.verify_cap_recipe(ob.from_recipe(base), ob.native_master_bytes(tree['source']),
                                 ob.native_master_bytes(tree['result']), tolerance)
            report['recipe'] = tree
    elif mode == 'native_replay':
        # Whole persisted tree replayed natively under this supervisor. Native replay
        # reproduces the parent's per-cap worker transport itself (SUPERVISED, not IN_WORKER).
        from . import native_geometry
        if not isinstance(recipe, dict):
            raise ob.KernelError('cap_invalid_replay')
        result = native_geometry.replay_recipe(json.dumps(recipe, allow_nan=False), supervised=True)
        if not result.ok:
            raise ob.KernelError(result.detail or 'native recipe replay failed')
        output = result.data
    elif mode == 'replay':
        if not isinstance(recipe, dict) or recipe.get('kind') != 'cap':
            raise ob.KernelError('cap_invalid_replay')
        output = ob.shape_to_bytes(ob.from_recipe(recipe), triangles=False)
    else:
        raise ob.KernelError('cap_invalid_operation')
    if mode != 'verify':
        if not 0 < len(output) <= MAX_INPUT:
            raise ob.KernelError('cap_result_size')
        (root/'result.brep').write_bytes(output)
    encoded = json.dumps(report, allow_nan=False).encode()
    if len(encoded) > MAX_OUTPUT:
        raise ob.KernelError('cap_result_report_size')
    (root/'result.json').write_bytes(encoded)


if __name__ == '__main__':
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    # Import canonical module explicitly so nested cap recipes stay within this
    # one already-contained worker, without an environment-controlled bypass.
    from narwhal3d import cap_worker
    cap_worker._serve()
