"""OCP/ctypes boundary only. Rust owns Cap worker time/memory/process containment.

Untrusted BinTools and recipe rebuilds NEVER run in the application process.
The parent decodes only freshly serialized output from a successful private worker
whose native admission checked all source/snapshot/result geometry and occurrences.
There is no hash-only provenance, env-variable bypass or in-process fallback.
"""
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading

TIMEOUT = 30.0
MEMORY_MIB = 4096
MAX_INPUT = 32 * 1024 * 1024
MAX_OUTPUT = 64 * 1024 * 1024
# A persistent worker serves at most this many requests before Rust recycles it.
MAX_REQUESTS = 64
SERVE = '--serve'
# Set only by the canonical module's worker entry, never by request/environment.
_ACTIVE = False
_LOCK = threading.Lock()
_POOL = None
# Why pooling is off for this process (an older supervisor), or None while it is on.
POOL_DECLINE = None


def _command(root):
    from .narwhal_document import _worker_command
    args = list(_worker_command(root))
    old = str(Path(__file__).with_name('document_worker.py').resolve())
    args[args.index(old)] = str(Path(__file__).resolve())
    return args


def submit(mode, *, recipe=None, tolerance=1e-6, source=None, snapshot=None, target=None):
    """Transport exact inputs into a mandatory Rust-supervised private process."""
    from . import converter_process
    from .kernel import occt_backend as ob
    supervisor = converter_process._supervisor()
    if supervisor is None:
        raise ob.KernelError('cap_supervisor_unavailable')
    # Pin the ABI/capability-qualified parent's actual library, not a child search
    # result or any path supplied by a document. No BinTools is decoded here.
    library = ob._cap_native_binding()
    env = converter_process._environment({'PYTHONDONTWRITEBYTECODE': '1',
                                         'NARWHAL_GEOMETRY_CORE': str(library._name)})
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
        command = [supervisor, '--timeout-ms', str(round(TIMEOUT*1000)),
                   '--memory-mib', str(MEMORY_MIB), '--max-output', '4096']
        for key, value in sorted(env.items()):
            command.extend(('--env', key+'='+value))
        # Invoke the pinned Rust executable directly: converter_process.run's
        # compatibility Python fallback must never be reachable for Cap.
        packet = _contained(command, root)
        if packet.get('timed_out'):
            raise ob.KernelError('cap_timeout')
        if packet.get('returncode') != 0 or packet.get('error'):
            raise ob.KernelError('cap_worker_refused: '+str(packet.get('error') or packet.get('stderr') or packet.get('stdout'))[-2048:])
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
        return ob.shape_from_bytes(output_path.read_bytes()), report.get('recipe')


class _Pool:
    """One persistent worker under `narwhal-converter-supervisor --serve` (BH-0016).

    Rust gives it the one-shot containment for its whole life and the same deadline per
    request; any failure, refusal or deadline ends it, and Rust recycles it after
    `MAX_REQUESTS` replies. Requests are serialized: the worker never sees two at once.
    """
    def __init__(self, command):
        self.key = tuple(command)
        self.process = subprocess.Popen(
            [*command[:1], '--serve', '--max-requests', str(MAX_REQUESTS), *command[1:],
             '--', *_command(Path(SERVE))],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.replies = queue.Queue()
        self.stderr = b''
        threading.Thread(target=self._pump, daemon=True).start()
        threading.Thread(target=self._drain, daemon=True).start()

    def _pump(self):
        for line in self.process.stdout:
            self.replies.put(line)
        self.replies.put(None)

    def _drain(self):
        for line in self.process.stderr:
            self.stderr = (self.stderr+line)[-4096:]

    def close(self):
        # Closing stdin revokes the lease: Rust kills the worker's whole group.
        try:
            self.process.stdin.close()
        except OSError:
            pass
        try:
            self.process.wait(5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()

    def call(self, root):
        try:
            self.process.stdin.write(str(root).encode()+b'\n')
            self.process.stdin.flush()
        except OSError:
            pass  # the supervisor's terminal report (or EOF) below says why
        try:
            line = self.replies.get(timeout=TIMEOUT+10)
        except queue.Empty:
            self.process.kill()
            raise ob_error('cap_supervisor_timeout') from None
        if line is None:
            self.process.wait()
            detail = self.stderr.decode('utf-8', 'replace')
            if 'unknown supervisor argument: --serve' in detail:
                raise _ServeUnsupported(detail)
            raise ob_error('cap_supervisor_failed: '+detail[-1024:])
        try:
            packet = json.loads(line)
            if not isinstance(packet, dict):
                raise ValueError('not a report object')
            if 'reply' not in packet:
                return packet, True  # terminal failure report; Rust already ended the worker
            reply = json.loads(packet['reply'])
            if not isinstance(reply, dict) or not isinstance(packet.get('last'), bool):
                raise ValueError('not a reply object')
        except (ValueError, TypeError) as exc:
            raise ob_error('cap_supervisor_report_invalid') from exc
        done = packet['last'] or not reply.get('ok')
        if reply.get('ok') is True:
            return {'returncode': 0}, done
        return {'returncode': 1, 'stderr': 'cap_worker_refused: '+str(reply.get('error'))}, True


class _ServeUnsupported(Exception):
    pass


def ob_error(message):
    from .kernel import occt_backend as ob
    return ob.KernelError(message)


def _contained(command, root):
    """Run one request in the pooled worker for `command`; fresh worker after any failure."""
    global _POOL, POOL_DECLINE
    with _LOCK:
        if POOL_DECLINE is None:
            if _POOL is not None and (_POOL.key != tuple(command) or _POOL.process.poll() is not None):
                _POOL.close()
                _POOL = None
            pool = _POOL or _Pool(command)
            _POOL = None
            try:
                packet, finished = pool.call(root)
            except _ServeUnsupported as exc:
                POOL_DECLINE = 'supervisor has no --serve: '+str(exc).strip()[-200:]
                print('narwhal: cap worker pooling unavailable, one process per Cap: '+POOL_DECLINE,
                      file=sys.stderr, flush=True)
            except BaseException:
                pool.close()
                raise
            else:
                if finished:
                    pool.close()
                else:
                    _POOL = pool
                return packet
    # Older supervisor without --serve: the identical one-shot containment, per call.
    try:
        done = subprocess.run([*command, '--', *_command(root)], capture_output=True, text=True,
                              timeout=TIMEOUT+10, check=False)
    except subprocess.TimeoutExpired as exc:
        raise ob_error('cap_supervisor_timeout') from exc
    if done.returncode != 0:
        raise ob_error('cap_supervisor_failed: '+done.stderr[-1024:])
    try:
        packet = json.loads(done.stdout)
        if not isinstance(packet, dict):
            raise ValueError('not a report object')
    except (ValueError, TypeError) as exc:
        raise ob_error('cap_supervisor_report_invalid') from exc
    return packet


def shutdown():
    """End the pooled worker (tests; interpreter exit also revokes it via stdin EOF)."""
    global _POOL
    with _LOCK:
        if _POOL is not None:
            _POOL.close()
            _POOL = None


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
    target = sys.argv[sys.argv.index('--')+1]
    if target == SERVE:
        cap_worker._serve()
        raise SystemExit(0)
    try:
        cap_worker._worker(Path(target))
    except BaseException as exc:
        print(f'cap_worker_refused: {type(exc).__name__}: {exc}', file=sys.stderr, flush=True)
        raise SystemExit(1)
