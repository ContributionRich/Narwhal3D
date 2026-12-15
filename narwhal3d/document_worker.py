"""Resource-limited validator/canonicalizer for extracted `.narwhal` exact masters."""
from __future__ import annotations

import hashlib
import json
import math
import os
from pathlib import Path
import sys
import uuid

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from narwhal3d import bridge, kernel, document_admission  # noqa: E402
from narwhal3d.kernel import occt_backend  # noqa: E402
from narwhal3d.document_compat import schema1_volume  # noqa: E402
import rhino3dm as r3  # noqa: E402

FORMAT = "Narwhal 3D Document"
SCHEMA = 1
ENCODING = "OCCT BinTools"
MAX_MANIFEST = 16 * 1024 * 1024
MAX_MASTER = 256 * 1024 * 1024
MAX_TOTAL = 2 * 1024 * 1024 * 1024
MAX_MASTERS = 10_000
MEMORY_LIMIT = 4 * 1024 * 1024 * 1024


#: Object ids whose canonical master is byte-identical to its recipe replay.
RECIPE_IDENTITY_FILE = "recipe-identity.json"
#: The object being checked, rewritten before each record and removed after the last. If
#: the process dies inside native code (no report can be printed), the parent reads it to
#: name the object diagnostically. A crash is NOT evidence of invalid geometry.
PROGRESS_FILE = "validation-progress"
#: Env flag set only by Save: report every per-object refusal instead of the first.
COLLECT_ERRORS_ENV = "NARWHAL_DOCUMENT_COLLECT_ERRORS"
MAX_COLLECTED_ERRORS = 1000
_collecting = False


class _RecordFailure(SystemExit):
    """One object's refusal while collecting; still a SystemExit to every other handler."""


def fail(message):
    if _collecting:
        raise _RecordFailure(str(message))
    print("NARWHAL-DOCUMENT-WORKER " + json.dumps({"error": str(message)}))
    raise SystemExit(1)


def _exclusive_volume_pair(shape_a, shape_b):
    return occt_backend.document_exclusive_volume_pair(shape_a, shape_b)


def _corresponds(shape, other, airtight, volume, proofs):
    """Record-local proofs keyed only by fresh exact native serialization.

    Neither archive digests nor summary/recipe claims authorize reuse. The cache
    lives for this record only, with the same runtime and comparison policy, and
    non-destructive native cuts cannot invalidate the byte witnesses.
    """
    witnesses = tuple(sorted(bytes(occt_backend.shape_to_bytes(item, triangles=False))
                             for item in (shape, other)))
    if not all(witnesses):
        raise RuntimeError("exact correspondence could not serialize its witnesses")
    if witnesses[0] == witnesses[1]:
        return True
    if _same_native_value(*witnesses):
        return True
    # Keep the existing relative Boolean-volume allowance, but do not let a
    # file-supplied model tolerance authorize moving/removing material. Its cubic
    # allowance could hide a displaced cavity even when bounds and volume agree.
    exclusive_tolerance = abs(volume) * 1.0e-9 if airtight else None
    key = (airtight, exclusive_tolerance, witnesses)
    if key not in proofs:
        if airtight:
            pair = _exclusive_volume_pair(shape, other)
            proofs[key] = all(math.isfinite(value) and 0.0 <= value <= exclusive_tolerance
                              for value in pair) and len(pair) == 2
        else:
            proofs[key] = occt_backend.document_same_open_support(shape, other)
    return proofs[key]


def _same_native_value(data_a, data_b):
    """True when two exact encodings differ ONLY in OCCT's cache-state flags.

    MEASURED: an adopted master and the proxy shape rebuilt here from the same stored
    faces encoded to the same length with different bytes, and to identical bytes once
    both had their flags cleared (the live master had been analysed and drawn in the
    parent; see `occt_backend.document_clear_cache_flags`). Without this the proof fell
    to a bidirectional Boolean of two identical 1,500-face solids: 12 GB resident (a
    segfault under the 4 GiB worker limit), and on one such solid 595 s returning the
    whole volume both ways. Each stream is decoded, its flags cleared on that private
    copy, and re-encoded: every geometric double, type, location and all topology must
    still match byte for byte. Nothing is approximated; a mismatch proves nothing and the
    caller's native Boolean proof runs as before.
    """
    if len(data_a) != len(data_b):
        return False  # the flags occupy fixed bytes; any other change is not ours to skip
    try:
        canonical = [bytes(occt_backend.shape_to_bytes(
            _clear_cache_state(occt_backend.shape_from_bytes(data)), triangles=False))
            for data in (data_a, data_b)]
    except Exception:  # noqa: BLE001 -- an unreadable stream proves nothing
        return False
    return all(canonical) and canonical[0] == canonical[1]


def _clear_cache_state(shape):
    """Worker-local copy with only OCCT cache-state flags cleared (see the backend)."""
    return occt_backend.document_clear_cache_flags(shape)


_IDENTITY_XFORM = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0,
                   0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]


def _native_master_recipe_matches(recipe, data):
    """A `native_master` recipe holding exactly these master bytes, with no transform or
    the exact identity matrix (which moves nothing, so no replay is needed to prove it)."""
    xform = recipe.get("xform") if isinstance(recipe, dict) else None
    if (not isinstance(recipe, dict) or recipe.get("kind") != "native_master"
            or (xform and [float(v) for v in xform] != _IDENTITY_XFORM) or not data):
        return False
    try:
        return occt_backend.native_master_bytes(recipe) == data
    except Exception:  # noqa: BLE001 -- malformed recipe data proves nothing
        return False


def _recipe_encoding_matches(data, recipe_shape, wire_format, wrapper_type="TopoDS_Shape"):
    """Exact native value witness, including the declared serialization format.

    First the full raw bytes. Otherwise both streams are decoded once, in this
    worker only, their cache-state flags cleared and re-encoded at the same format:
    every geometric double, every type and all topology must still match exactly.
    """
    if not data:
        return False
    expected = bytes(occt_backend.shape_to_bytes(
        recipe_shape, triangles=False, format_version=wire_format))
    if data == expected:
        return True
    # The canonical comparison must not reinterpret a different wire version.
    # Cache-state flags occupy fixed bytes, so an equal-length stream is required
    # as well as the same header line.
    header = expected.split(b"\n", 1)[0]
    if (len(data) != len(expected) or len(header) > 128
            or not data.startswith(header + b"\n")):
        return False
    try:
        def canonical(stream):
            local = _clear_cache_state(occt_backend.shape_from_bytes(stream, wrapper_type))
            return bytes(occt_backend.shape_to_bytes(
                local, triangles=False, format_version=wire_format))
        return canonical(data) == canonical(expected)
    except Exception:  # noqa: BLE001 -- an unreadable stream proves nothing
        return False


def _planar_normalized_types(shape, tolerance):
    return occt_backend.document_planar_normalized_types(shape, tolerance)


def _compatible_recipe_types(shape, recipe_shape, recipe, proxy, document_form):
    """A bounded legacy recognition migration, not a substitute for exact-master checks."""
    if document_form != "triangulated" or recipe.get("kind") != "brep_data":
        return False
    reconstruction_tolerance = recipe.get("tolerance", 1e-6)
    if (not isinstance(reconstruction_tolerance, (int, float))
            or not math.isfinite(reconstruction_tolerance)
            or not 0 < reconstruction_tolerance <= 1e-6):
        return False
    if (_planar_normalized_types(shape, reconstruction_tolerance)
            != _planar_normalized_types(recipe_shape, reconstruction_tolerance)):
        return False
    # Both exact representations must independently reproduce the full saved display
    # surface. Bounds, volume, validity and closure remain checked separately below.
    from narwhal3d import document_proxy
    return document_proxy.matches_master(proxy, recipe_shape)


_runtime_images = []
_images_witness = None
#: Set only by THIS worker on the shard processes it launches (never by its parent):
#: "<index>/<count>". Shards claim pending records (largest master first) and report
#: per-record outcomes to the worker; only the worker ever publishes output.
SHARD_ENV = "NARWHAL_DOCUMENT_SHARD"
MAX_SHARDS = 4


def _claim(root, index, shard):
    """Exactly one shard wins each record (exclusive create; no lock-free races)."""
    try:
        handle = os.open(root / f"claim-{index}", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    except FileExistsError:
        return False
    with os.fdopen(handle, "w") as out:
        out.write(str(shard))
    return True


def progress_path(root):
    """This process's progress file: the worker's, or its shard's own."""
    shard = _shard()
    return Path(root) / (PROGRESS_FILE if shard is None else f"{PROGRESS_FILE}-{shard[0]}")


def _shard():
    value = os.environ.get(SHARD_ENV)
    if value is None:
        return None
    index, count = (int(part) for part in value.split("/"))
    if not 0 <= index < count <= MAX_SHARDS:
        fail("invalid validation shard")
    return index, count


class _Shards:
    """BH-0017: the identical per-record validation, `count` records at a time.

    Shards are fresh processes of this worker, inside its process group/job and with
    its address-space limit; each re-reads and re-checks the whole candidate. The
    worker still digests, accounts, canonicalizes and publishes every record itself.
    """
    def __init__(self, root, count):
        import subprocess
        self.root, self.count, self.outcomes, self.processes = root, count, {}, []
        env = dict(os.environ)
        if _images_witness is not None:
            env[document_admission.WORKER_IMAGES_ENV] = _images_witness
        for index in range(count):
            env[SHARD_ENV] = f"{index}/{count}"
            with open(root / f"shard-{index}.out", "wb") as out:
                self.processes.append(subprocess.Popen(
                    [sys.executable, "-P", self._entry(), "--", str(root)],
                    env=env, stdin=subprocess.DEVNULL, stdout=out))
        import atexit
        atexit.register(self.close)

    @staticmethod
    def _entry():
        # The very entry this worker was started with (the trusted parent chose it).
        entry = Path(sys.argv[0])
        return str((entry if entry.suffix == ".py" and entry.is_file() else Path(__file__)).resolve())

    def outcome(self, index, object_id):
        if not self.outcomes:
            for shard in range(self.count):
                self._collect(shard)
        try:
            shard = int((self.root / f"claim-{index}").read_text())
            report = self.outcomes[shard]
        except (OSError, ValueError, KeyError):
            report = next((item for item in self.outcomes.values() if item.get("error")), {})
            fail(report.get("error") or f"no validation shard checked master {object_id}")
        result = report.get("records", {}).get(object_id)
        if result is None:
            fail(report.get("error") or f"validation shard did not check master {object_id}")
        return result, self.root / f"validated-shard-{shard}" / f"{object_id}.brep"

    def _collect(self, shard):
        if shard not in self.outcomes:
            code = self.processes[shard].wait()
            try:
                report = json.loads((self.root / f"shard-{shard}.json").read_text())
            except (OSError, ValueError):
                report = None
            if code != 0 or not isinstance(report, dict):
                marker = next((line for line in reversed(
                    (self.root / f"shard-{shard}.out").read_text(errors="replace").splitlines())
                    if line.startswith("NARWHAL-DOCUMENT-WORKER ")), None)
                try:
                    error = json.loads(marker.split(" ", 1)[1])["error"]
                except (AttributeError, ValueError, KeyError, TypeError):
                    # A shard that died without a report is a validator crash, never a
                    # geometry refusal: hand its object to the parent's crash diagnosis.
                    try:
                        current = (self.root / f"{PROGRESS_FILE}-{shard}").read_text(encoding="ascii")
                        (self.root / PROGRESS_FILE).write_text(current, encoding="ascii")
                    except OSError:
                        pass
                    print(f"validation shard exited with status {code} without a report",
                          file=sys.stderr, flush=True)
                    for process in self.processes:
                        if process.poll() is None:
                            process.kill()
                    if code < 0:
                        # Die the way the shard died, so the parent sees the same
                        # signal (e.g. a SIGSEGV/SIGKILL resource failure) and retries.
                        import signal
                        signal.signal(-code, signal.SIG_DFL)
                        os.kill(os.getpid(), -code)
                    os._exit(70)
                report = {"error": str(error)}
            self.outcomes[shard] = report

    def close(self):
        """Stop every shard and remove its scratch: Save packs this root afterwards."""
        import shutil
        for process in self.processes:
            if process.poll() is None:
                process.kill()
            process.wait()
        for index in range(self.count):
            shutil.rmtree(self.root / f"validated-shard-{index}", ignore_errors=True)
            for name in (f"shard-{index}.json", f"shard-{index}.out", f"{PROGRESS_FILE}-{index}"):
                (self.root / name).unlink(missing_ok=True)
        for claim in self.root.glob("claim-*"):
            claim.unlink(missing_ok=True)


def _match_parent_runtime_images():
    """Load witnessed host runtime images before the unchanged identity check."""
    import ctypes
    global _images_witness
    encoded = _images_witness = os.environ.pop(document_admission.WORKER_IMAGES_ENV, None)
    if encoded is None:
        return
    try:
        if len(encoded.encode('utf-8'))>65536:
            raise ValueError('runtime image inventory exceeds limit')
        images = json.loads(encoded)
        if not isinstance(images,list) or len(images)>16:
            raise ValueError('invalid runtime image inventory')
        seen = set()
        for item in images:
            if not isinstance(item,list) or len(item)!=2 or not all(isinstance(value,str) for value in item):
                raise ValueError('invalid runtime image witness')
            path, expected = item
            if (not Path(path).is_absolute() or path in seen
                    or not Path(path).name.lower().startswith(('libtbb','tbb'))
                    or len(expected)!=64):
                raise ValueError('invalid runtime image path/digest')
            if document_admission._binary_identity(path)[1]!=expected:
                raise ValueError('runtime image changed before worker launch')
            seen.add(path)
            _runtime_images.append(ctypes.CDLL(path))
    except Exception as exc:
        fail(f'worker threading-runtime qualification failed: {exc}')


def main():
    _match_parent_runtime_images()
    args = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
    if len(args) != 1:
        fail("usage: document_worker.py -- <extracted-root>")
    root = Path(args[0]).resolve()
    try:
        import resource
        resource.setrlimit(resource.RLIMIT_AS, (MEMORY_LIMIT, MEMORY_LIMIT))
    except (ImportError, ValueError, OSError):
        pass
    manifest_path = root / "manifest.json"
    try:
        if manifest_path.stat().st_size > MAX_MANIFEST:
            fail("manifest exceeds 16 MiB")
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001
        fail(f"invalid manifest: {exc}")
    current_format = occt_backend.document_current_binary_format()
    from narwhal3d.document_compat import supported_manifest
    if (not supported_manifest(manifest, current_format)
            or len(manifest["masters"]) > MAX_MASTERS):
        fail("unsupported manifest schema or binary encoding")
    shard = _shard()
    output = root / ("validated" if shard is None else f"validated-shard-{shard[0]}")
    if output.exists():
        fail("validated output already exists")
    output.mkdir()
    document_path = root / "document.3dm"
    try:
        if document_path.stat().st_size > MAX_MASTER * 2:
            fail("metadata document exceeds 512 MiB")
        document = r3.File3dm.Read(str(document_path))
    except Exception as exc:  # noqa: BLE001
        fail(f"metadata document cannot be decoded: {exc}")
    if document is None:
        fail("metadata document cannot be decoded")
    document_objects = {}
    for item in document.Objects:
        try:
            object_id = str(uuid.UUID(str(item.Attributes.Id)))
        except Exception:  # noqa: BLE001
            fail("metadata document contains an invalid object UUID")
        if object_id in document_objects:
            fail("metadata document contains duplicate object UUIDs")
        document_objects[object_id] = item
    tolerance = float(document.Settings.ModelAbsoluteTolerance)
    if not math.isfinite(tolerance) or tolerance <= 0.0:
        fail("metadata document has invalid model tolerance")
    expected_exact = set()
    for object_id, item in document_objects.items():
        declared = kernel.representation_of(item.Geometry)
        if declared == kernel.ANALYTIC_MASTER:
            expected_exact.add(object_id)
            continue
        problem = kernel.honesty_problem(item.Geometry)
        if problem is not None:
            fail(f"metadata object {object_id} is dishonest: {problem}")
    manifest_ids = {str(record.get("object_id")) for record in manifest["masters"]
                    if isinstance(record, dict)}
    if expected_exact != manifest_ids:
        fail("metadata and manifest exact-master coverage differs")
    occt_backend.document_validation_threads()
    decoder = document_admission.contract()
    bounds_facts = occt_backend.DocumentBoundsFacts(decoder)
    hints = document_admission.read_hints()
    receipts = []
    reused = 0
    total = 0
    canonical_total = 0
    seen = set()
    record_errors = []
    identity_ids = []
    global _collecting
    _collecting = os.environ.get(COLLECT_ERRORS_ENV) == "1"
    progress = progress_path(root)
    shards = None
    outcomes = {}
    token_facts = {}

    def adopt_facts(rows):
        for key, value in rows or ():
            if len(bounds_facts.rows) >= occt_backend.MAX_DOCUMENT_BOUNDS_FACTS:
                break
            try:
                bounds_facts.rows[tuple(key)] = occt_backend._document_bounds_value(value)
            except (TypeError, ValueError):
                pass  # optional accounting, exactly as in document_measure_bounds
    order = list(enumerate(manifest["masters"]))
    if shard is not None:
        # Largest masters first, so the slowest proofs start before the cheap ones.
        def size(item):
            try:
                return -(root / str(item[1]["member"])).stat().st_size
            except (OSError, KeyError, TypeError):
                return 0
        order.sort(key=size)
    for index, record in order:
        proxy_failure = None
        shape = None
        owned = False
        facts_before = set(bounds_facts.rows)
        try:
            try:
                object_id = str(uuid.UUID(str(record["object_id"])))
            except Exception:  # noqa: BLE001
                fail("invalid master UUID")
            progress.write_text(object_id, encoding="ascii")
            if object_id in seen or record.get("member") != f"masters/{object_id}.brep":
                fail("duplicate or noncanonical master mapping")
            seen.add(object_id)
            path = root / record["member"]
            try:
                size = path.stat().st_size
            except OSError as exc:
                fail(f"missing master {object_id}: {exc}")
            if size <= 0 or size > MAX_MASTER:
                fail(f"master {object_id} has unsupported size {size}")
            total += size
            if total > MAX_TOTAL:
                fail("master payloads exceed 2 GiB")
            try:
                data = path.read_bytes()
                if hashlib.sha256(data).hexdigest() != record.get("sha256"):
                    fail(f"master {object_id} digest binding changed")
                # The proxy's `native_master_ref` recipe (schema 2) resolves to these
                # verified bytes; a ref to anything else stays unresolved and is refused.
                kernel.register_ref_bytes(data, record.get("sha256"))
                metadata_object = document_objects.get(object_id)
                if metadata_object is None:
                    fail(f"master {object_id} has no metadata object")
                proxy = metadata_object.Geometry
                receipt = document_admission.key(
                    proxy, record, tolerance, manifest["bintools_format"], decoder)
                if receipt is not None and receipt in hints:
                    # Same serialized master, proxy, recipe, summaries and decoder as a
                    # completed earlier admission. The staged metadata was still read,
                    # master coverage checked and every payload digest checked above.
                    canonical_total += len(data)
                    if canonical_total > MAX_TOTAL:
                        fail("canonical master payloads exceed 2 GiB")
                    (output / f"{object_id}.brep").write_bytes(data)
                    receipts.append(receipt)
                    # The issuing admission proved a marker-less (legacy) proxy exact and
                    # canonicalized it; this token covers that same missing marker.
                    getter = getattr(proxy, "GetUserString", None)
                    if (callable(getter) and getter(kernel.DOCUMENT_FORM_KEY) in (None, "")
                            and proxy.SetUserString(kernel.DOCUMENT_FORM_KEY, "exact") is False):
                        fail(f"master {object_id} proxy form cannot be canonicalized")
                    # Bounds the issuing admission measured for exactly these bytes.
                    rows, identity = hints[receipt]
                    adopt_facts(rows)
                    if identity:
                        identity_ids.append(object_id)
                    token_facts[receipt] = (rows, identity)
                    reused += 1
                    continue
                if shard is not None and not _claim(root, index, shard[0]):
                    continue  # a sibling shard validates this record
                owned = shard is not None
                if shard is None and shards is None:
                    count = min(MAX_SHARDS, (os.cpu_count() or 1) // 4,
                                len(manifest["masters"]) - index)
                    if count >= 2 and sys.platform != "win32" and Path(sys.executable).name.startswith("python"):
                        shards = _Shards(root, count)
                if shards is None:
                    shape = occt_backend.shape_from_bytes(data, record.get("wrapper_type"))
            except Exception as exc:  # noqa: BLE001
                fail(f"master {object_id} cannot be decoded: {exc}")
            if shape is None:
                result, path = shards.outcome(index, object_id)
                if result.get("errors"):
                    record_errors.extend(result["errors"][:-1])
                    fail(result["errors"][-1])
                try:
                    canonical = path.read_bytes()
                except OSError as exc:
                    fail(f"canonical master {object_id} is missing from its shard: {exc}")
                if not canonical or len(canonical) > MAX_MASTER:
                    fail(f"canonical master {object_id} has unsupported size")
                canonical_total += len(canonical)
                if canonical_total > MAX_TOTAL:
                    fail("canonical master payloads exceed 2 GiB")
                (output / f"{object_id}.brep").write_bytes(canonical)
                if result.get("identity"):
                    identity_ids.append(object_id)
                if result.get("missing_form"):
                    if proxy.SetUserString(kernel.DOCUMENT_FORM_KEY, "exact") is False:
                        fail(f"master {object_id} proxy form cannot be canonicalized")
                adopt_facts(result.get("facts"))
                receipts.append(receipt)
                receipts.append(document_admission.canonical_key(
                    proxy, record, canonical, tolerance, current_format, decoder))
                token_facts[receipts[-2]] = token_facts[receipts[-1]] = (
                    result.get("facts"), bool(result.get("identity")))
                continue
            if not occt_backend.is_valid(shape):
                fail(f"master {object_id} is invalid")
            shape_enum = int(shape.ShapeType().value)
            face_types = {str(key): int(value)
                          for key, value in sorted(occt_backend.face_types(shape).items())}
            lower, upper = occt_backend.document_measure_bounds(shape, bounds_facts, parallel=True)
            bounds = [float(value) for point in (lower, upper) for value in point]
            if not all(math.isfinite(value) for value in bounds):
                fail(f"master {object_id} has non-finite bounds")
            airtight = bool(occt_backend.is_airtight(shape))
            volume = float(schema1_volume(shape)) if airtight else None
            if volume is not None and not math.isfinite(volume):
                fail(f"master {object_id} has non-finite volume")
            expected_bounds = record.get("bounds")
            if (record.get("shape_enum") != shape_enum
                    or record.get("face_types") != face_types
                    or record.get("airtight") != airtight
                    or not isinstance(expected_bounds, list) or len(expected_bounds) != 6
                    or any(not isinstance(value, (int, float))
                           or not math.isfinite(float(value)) for value in expected_bounds)
                    or any(abs(actual - float(expected))
                           > 1.0e-9 * max(1.0, abs(float(expected)))
                           for actual, expected in zip(bounds, expected_bounds))):
                fail(f"master {object_id} topology summary changed")
            expected_volume = record.get("volume")
            if airtight and (not isinstance(expected_volume, (int, float))
                              or not math.isfinite(float(expected_volume))
                              or abs(volume - float(expected_volume))
                              > 1.0e-10 * max(1.0, abs(float(expected_volume)))):
                fail(f"master {object_id} volume changed")
            getter = getattr(proxy, "GetUserString", None)
            document_form = getter(kernel.DOCUMENT_FORM_KEY) if callable(getter) else None
            legacy_missing_form = document_form in (None, "")
            if legacy_missing_form:
                # Older additive boxes omitted the marker. Prove exact correspondence
                # below before canonicalizing it; a missing marker never skips a check.
                document_form = "exact"
            proofs = {}  # never carried across records, archives, or Open operations
            try:
                try:
                    if document_form == "triangulated":
                        from narwhal3d import document_proxy
                        if not document_proxy.matches_master(proxy, shape):
                            fail(f"master {object_id} does not match its triangulated proxy")
                    elif document_form == "exact":
                        # Imported SDK extrusions retain their native document type.
                        # Expand only the validation view, exactly, without replacing
                        # the stored proxy or its master/recipe binding.
                        proxy_brep = proxy.ToBrep(False) if isinstance(proxy, r3.Extrusion) else proxy
                        proxy_shape = occt_backend.shape_from_brep_data(
                            bridge.brep_data(proxy_brep), sew_tolerance=tolerance)
                        if (not occt_backend.is_valid(proxy_shape)
                                or bool(occt_backend.is_airtight(proxy_shape)) != airtight):
                            fail(f"master {object_id} does not match its exact proxy")
                        proxy_lower, proxy_upper = occt_backend.document_measure_bounds(proxy_shape, bounds_facts, parallel=True)
                        proxy_shape_bounds = [
                            float(value) for point in (proxy_lower, proxy_upper) for value in point]
                        if any(abs(a - b) > max(1.0e-7, tolerance * 10.0)
                               for a, b in zip(proxy_shape_bounds, bounds)):
                            fail(f"master {object_id} does not match its exact proxy bounds")
                        if airtight:
                            # Compare like representations. OCCT's volume integrator gives a
                            # different answer on SurfaceOfExtrusion and its EXACT NURBS form;
                            # openNURBS stores the latter. Keep the saved master unchanged.
                            # The proxy shape is NOT that NURBS form: `shape_from_brep_data`
                            # recognises its planes/cylinders as analytic surfaces. MEASURED
                            # on a STEP solid (6 planes, 2 B-splines) whose master and proxy
                            # cut each other to exactly 0.0 volume both ways: proxy as built
                            # 746449.15, master as NURBS 746444.68 (refused at a 0.75
                            # allowance), proxy as NURBS 746444.68 (1.3e-9 relative). So both
                            # sides integrate their exact NURBS form; the allowance is unchanged.
                            correlation_shape = occt_backend._nurbs_convert(shape)
                            correlation_volume = float(schema1_volume(correlation_shape))
                            proxy_volume = float(schema1_volume(
                                occt_backend._nurbs_convert(proxy_shape)))
                            if (not math.isfinite(proxy_volume) or not math.isfinite(correlation_volume)
                                    or abs(proxy_volume - correlation_volume)
                                    > max(1.0e-9, tolerance ** 3) * max(1.0, abs(correlation_volume))):
                                fail(f"master {object_id} does not match its exact proxy volume")
                            # Normalize only for volume integration, not intersections.
                            # Invalid native cuts still receive the exact backend retry.
                            if not _corresponds(shape, proxy_shape, True,
                                                volume, proofs):
                                fail(f"master {object_id} differs geometrically from its exact proxy")
                        elif not _corresponds(shape, proxy_shape, False, None, proofs):
                            fail(f"master {object_id} differs geometrically from its exact proxy")
                    else:
                        fail(f"master {object_id} has no recognized document proxy form")
                except SystemExit:
                    raise
                except Exception as exc:  # noqa: BLE001
                    fail(f"master {object_id} proxy cannot be validated: {exc}")
            except _RecordFailure as exc:
                # Collecting (Save): a proxy refusal must not hide a recipe refusal
                # of the same object, or the repair takes one more full worker run.
                proxy_failure = exc
            try:
                recipe = kernel.recipe_of(proxy)
            except kernel.MasterRefUnresolved as exc:
                fail(f"master {object_id} recipe cannot be rebuilt: {exc}")
            if recipe is None:
                fail(f"master {object_id} has no reconstruction recipe")
            try:
                recipe_shape = occt_backend.from_recipe(recipe)
            except Exception as exc:  # noqa: BLE001
                fail(f"master {object_id} recipe cannot be rebuilt: {exc}")
            recipe_types = {str(key): int(value)
                            for key, value in sorted(occt_backend.face_types(recipe_shape).items())}
            recipe_airtight = bool(occt_backend.is_airtight(recipe_shape))
            recipe_lower, recipe_upper = occt_backend.document_measure_bounds(recipe_shape, bounds_facts, parallel=True)
            recipe_bounds = [float(value) for point in (recipe_lower, recipe_upper) for value in point]
            compatible_types = (recipe_types == face_types or _compatible_recipe_types(
                shape, recipe_shape, recipe, proxy, document_form))
            if (not occt_backend.is_valid(recipe_shape) or not compatible_types
                    or recipe_airtight != airtight
                    or any(abs(a - b) > 1.0e-9 * max(1.0, abs(b))
                           for a, b in zip(recipe_bounds, bounds))):
                fail(f"master {object_id} differs from its reconstruction recipe")
            if airtight:
                recipe_volume = float(schema1_volume(recipe_shape))
                if (not math.isfinite(recipe_volume)
                        or abs(recipe_volume - volume) > 1.0e-10 * max(1.0, abs(volume))):
                    fail(f"master {object_id} volume differs from its recipe")
            # Compare the original native encoding, not a decode/re-encode: reading
            # gp_Dir normalizes it again and need not have a byte fixed point. Full
            # constructor encoding equality proves correspondence without an unstable
            # self-Boolean. Digests and geometric summaries never authorize this path.
            # A snapshot of exactly these bytes proves identity without a replay; the
            # member itself (not an identity-transformed copy) stays the canonical value.
            snapshot_identity = _native_master_recipe_matches(recipe, data)
            recipe_identity = snapshot_identity or _recipe_encoding_matches(
                data, recipe_shape, manifest["bintools_format"], record.get("wrapper_type"))
            try:
                if not recipe_identity and not _corresponds(shape, recipe_shape, airtight, volume, proofs):
                    fail(f"master {object_id} differs geometrically from its reconstruction recipe")
            except SystemExit:
                raise
            except Exception as exc:  # noqa: BLE001
                fail(f"master {object_id} recipe correspondence cannot be established: {exc}")
            if proxy_failure is not None:
                raise proxy_failure
            if document_form == "exact":
                # Compare equivalent bounds. These came from the proxy's OWN stored
                # faces/edges/loops above, not its registered master or replay recipe.
                # rhino3dm's raw NURBS box may enclose the control hull, not the surface.
                proxy_bounds = proxy_shape_bounds
            else:
                proxy_box = proxy.GetBoundingBox()
                proxy_bounds = [proxy_box.Min.X, proxy_box.Min.Y, proxy_box.Min.Z,
                                proxy_box.Max.X, proxy_box.Max.Y, proxy_box.Max.Z]
            if (not all(math.isfinite(float(value)) for value in proxy_bounds)
                    or any(abs(float(a) - float(b)) > max(1.0e-7, tolerance * 10.0)
                           for a, b in zip(proxy_bounds, bounds))):
                fail(f"master {object_id} does not match proxy bounds")
            try:
                canonical = bytes(occt_backend.shape_to_bytes(
                    recipe_shape if recipe_identity and not snapshot_identity else shape,
                    triangles=False, format_version=current_format))
            except Exception as exc:  # noqa: BLE001
                fail(f"master {object_id} cannot be canonicalized: {exc}")
            if not canonical or len(canonical) > MAX_MASTER:
                fail(f"canonical master {object_id} has unsupported size")
            canonical_total += len(canonical)
            if canonical_total > MAX_TOTAL:
                fail("canonical master payloads exceed 2 GiB")
            try:
                reread = occt_backend.shape_from_bytes(canonical, record.get("wrapper_type"))
            except Exception as exc:  # noqa: BLE001
                fail(f"canonical master {object_id} cannot be reread: {exc}")
            if (not occt_backend.is_valid(reread)
                    or int(reread.ShapeType().value) != shape_enum
                    or {str(key): int(value)
                        for key, value in sorted(occt_backend.face_types(reread).items())}
                        != face_types
                    or bool(occt_backend.is_airtight(reread)) != airtight):
                fail(f"canonical master {object_id} changed during reread")
            if airtight:
                reread_volume = float(schema1_volume(reread))
                if (not math.isfinite(reread_volume)
                        or abs(reread_volume - volume)
                        > 1.0e-10 * max(1.0, abs(volume))):
                    fail(f"canonical master {object_id} volume changed during reread")
            (output / f"{object_id}.brep").write_bytes(canonical)
            if recipe_identity and not snapshot_identity:
                identity_ids.append(object_id)
            if legacy_missing_form:
                if proxy.SetUserString(kernel.DOCUMENT_FORM_KEY, "exact") is False:
                    fail(f"master {object_id} proxy form cannot be canonicalized")
            receipts.append(receipt)
            receipts.append(document_admission.canonical_key(
                proxy, record, canonical, tolerance, current_format, decoder))
            record_facts = [[list(key), [list(point) for point in value]]
                            for key, value in bounds_facts.rows.items() if key not in facts_before]
            token_facts[receipts[-2]] = token_facts[receipts[-1]] = (
                record_facts, bool(recipe_identity and not snapshot_identity))
            if shard is not None:
                outcomes[object_id] = {"identity": bool(recipe_identity and not snapshot_identity),
                                       "missing_form": legacy_missing_form, "facts": record_facts}
        except _RecordFailure as exc:
            # Save-time collection only: keep checking the remaining objects so the
            # parent can repair every refused object before ONE re-validation.
            # Nothing is published for a run with any failure.
            errors = [str(exc)]
            if proxy_failure is not None and proxy_failure is not exc:
                errors.insert(0, str(proxy_failure))
            record_errors.extend(errors)
            if owned:
                outcomes[object_id] = {"errors": errors}
    progress.unlink(missing_ok=True)
    if shard is not None:
        # Outcomes only: the worker that launched this shard publishes everything.
        (root / f"shard-{shard[0]}.json").write_text(json.dumps({"records": outcomes}))
        raise SystemExit(0)
    if shards is not None:
        shards.close()
    _collecting = False
    if record_errors:
        print("NARWHAL-DOCUMENT-WORKER " + json.dumps(
            {"error": record_errors[0], "errors": record_errors[:MAX_COLLECTED_ERRORS]}))
        raise SystemExit(1)
    if not document.Write(str(output / "document.3dm"), 8):
        fail("metadata document cannot be canonicalized")
    document_admission.publish(output, receipts, token_facts)
    # Which canonical masters ARE their recipe's own encoding. The parent replays only
    # these to keep the constructor shape (MEASURED: replaying the others cost 13.7 s of
    # a 48 s Open, and every result was discarded). Absent file: the parent replays all.
    (output / RECIPE_IDENTITY_FILE).write_text(json.dumps(sorted(identity_ids)))
    # Facts are eligible only after the entire candidate and every canonical reread
    # have passed. Their digest travels over this supervised completion channel.
    bounds_completion = occt_backend.document_publish_bounds(
        output, bounds_facts, ["document.3dm"] + [f"{key}.brep" for key in sorted(seen)])
    print("NARWHAL-DOCUMENT-WORKER " + json.dumps(
        {"count": len(seen), "reused": reused, "bounds_facts": bounds_completion,
         "shards": shards.count if shards is not None else 0}, sort_keys=True))


if __name__ == "__main__":
    main()
