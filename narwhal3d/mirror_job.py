"""One native save-shadow (plan stage S2) or native-writer (stage S4) job, in its own process.

Why Python: the native writer is the document mirror CPython extension
(native/document_mirror) and its source document is a rhino3dm (CPython) read; this script
only sequences them. Build, write, read and the record extraction are native C++/openNURBS;
the record diff and the ledger are Rust (`narwhal-document-core shadow-record`).

`native_document_mirror` runs this in a separate, time- and memory-bounded process
(converter_process), so a crash or hang of the native writer can never reach the
application or the user's save. Input: `<scratch>/rhino3dm.3dm`, a copy of the file the
save wrote, and `<scratch>/archive-path`, the path it wrote. Output: `<scratch>/native.3dm` and ONE report line on stdout. The stage in
progress is kept in `<scratch>/stage` so a process that dies still names where.

  shadow  build from rhino3dm's document, write natively, compare record for record
  write   (blocking) write the document read natively from rhino3dm's file, read it back,
          check the counts; the report carries the SHA-256 of the native file
  verify  (after the save) the full record compare, then rhino3dm reads the native file
          back and must see what it saw in its own save
"""
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

MARKER = "NARWHAL-MIRROR-JOB "
MODE_ENV = "NARWHAL_MIRROR_JOB_MODE"
#: TEST ONLY: "<action>:<stage>" injects a fault (crash, hang, corrupt) at that stage.
FAULT_ENV = "NARWHAL_MIRROR_JOB_FAULT"


def _clean(text, scratch):
    """A reason without paths: the scratch folder and any other absolute path are removed."""
    text = str(text).replace(str(scratch), "<scratch>")
    text = re.sub(r"(?:[A-Za-z]:)?[/\\][^\s'\"]*[/\\][^\s'\"]*", "<path>", text)
    return " ".join(text.split())[:300]


def _fault(stage, native):
    """TEST ONLY, at the start of `stage`: the faults the parent must survive and refuse."""
    action, _, at = (os.environ.get(FAULT_ENV) or "").partition(":")
    if at != stage:
        return
    if action == "crash":                 # a native fault: SIGSEGV in this process
        import ctypes
        ctypes.string_at(0)
    elif action == "hang":
        time.sleep(3600)
    elif action == "truncate":            # the native file loses its last object
        import rhino3dm as r3
        doc = r3.File3dm.Read(str(native))
        doc.Objects.Delete(list(doc.Objects)[-1].Attributes.Id)
        if not doc.Write(str(native), 8):
            raise RuntimeError("fault injection could not rewrite the native file")
    elif action == "corrupt":             # one record of the native file changes
        import rhino3dm as r3
        doc = r3.File3dm.Read(str(native))
        first = next(iter(doc.Objects))
        first.Attributes.Name = (first.Attributes.Name or "") + " (corrupted)"
        if not doc.Write(str(native), 8):
            raise RuntimeError("fault injection could not rewrite the native file")


class _OnceEach:
    """The mirror module with each file read once and each read model's records and
    digests extracted once per job. MEASURED (52 MB corpus document, write mode, re-save
    path): 12 reads, 8 digest and 8 record extractions of 7 documents took 54 of 74 s. A file
    is re-read only after this job writes it again."""

    def __init__(self, module):
        self._module, self._models, self._memo = module, {}, {}

    def __getattr__(self, name):
        return getattr(self._module, name)

    def read(self, path):
        path = str(path)
        if path not in self._models:
            self._models[path] = self._module.read(path)
        return self._models[path]

    def write(self, mirror, path, *args):
        self._models.pop(str(path), None)
        return self._module.write(mirror, str(path), *args)

    def _once(self, kind, model):
        # Models are documents nothing changes after they are read; each is held with its
        # result, so its id cannot be reused while the entry exists.
        key = (kind, id(model))
        if key not in self._memo:
            self._memo[key] = (model, getattr(self._module, kind)(model))
        return self._memo[key][1]

    def records(self, model):
        return self._once("records", model)

    def digests(self, model):
        return self._once("digests", model)


def _changed(a, b) -> set:
    """Record keys (kind, id) whose digest differs between two digest lists, or that only
    one of them holds."""
    da = {(kind, rid): digest for kind, rid, digest in a}
    db = {(kind, rid): digest for kind, rid, digest in b}
    return {key for key in da.keys() | db.keys() if da.get(key) != db.get(key)}


def _resave_explains(module, source, mirror, saved_digests, native_digests, scratch):
    """Excuse re-save noise only after exact native comparisons in BOTH archive contexts.
    MEASURED (corpus, 2026-12-15): rhino3dm's own read+save reverses RDK XML
    attribute order and rewrites cached mesh bytes. The scratch re-save must match
    its native counterpart exactly, and every changed record must be explained.
    Independently require the actual native file to equal a write for the intended
    save path: scratch-relative file references are NOT re-save noise. Python only
    sequences SDK archive calls; native extraction/Rust records keep every field.
    """
    reference, compare = scratch / "reference.3dm", scratch / "native-compare.3dm"
    if not reference.exists():
        if not source.Write(str(reference), 8):
            raise RuntimeError("rhino3dm could not save the document it read")
        module.write(mirror, str(compare), str(reference))
        own = module.records(module.read(str(reference)))
        if module.records(module.read(str(compare))) != own:
            return False
    # The scratch re-save proves record preservation, not the actual archive context.
    # Compare every record against an independent write FOR the intended save path;
    # otherwise scratch-relative references can hide inside the same changed records.
    expected = scratch / "native-for-save.3dm"
    module.write(mirror, str(expected), (scratch / "archive-path").read_text(encoding="utf-8"))
    if module.records(module.read(str(scratch / "native.3dm"))) != module.records(module.read(str(expected))):
        return False
    own_digests = module.digests(module.read(str(reference)))
    return _changed(native_digests, saved_digests) <= _changed(own_digests, saved_digests)


def run(scratch: Path, mode: str) -> dict:
    """`shadow`: build from the saved file's rhino3dm document, write, compare.
    `write` (S4, blocking): the native writer writes the document it READ from rhino3dm's
    staged file -- no rebuild -- for the save's path, reads it back and checks the object
    and layer counts. MEASURED (corpus, 100 documents): native read+write equals
    rhino3dm's own read+write record for record in 99, the other differs only in the id
    of one history record. `verify` (S4, after the save): the full record compare and the
    rhino3dm read-back of the native file the save used."""
    report = {"mode": mode, "outcome": None, "stage": "load"}

    written, native = scratch / "rhino3dm.3dm", scratch / "native.3dm"

    def stage(name):
        report["stage"] = name
        (scratch / "stage").write_text(name)
        _fault(name, native)

    try:
        stage("load")
        if mode not in ("shadow", "write", "verify"):
            raise ValueError(f"unknown job mode {mode!r}")
        if mode != "write" and hasattr(os, "nice"):
            os.nice(10)                   # after the save: never compete with the user
        from narwhal3d import native_document_mirror as ndm
        module = _OnceEach(ndm.load())    # admission: only a library qualified for this host
        report["library"] = ndm._loaded["digest"]
        # Written for the save's own path, not the scratch folder: file references are
        # archived relative to the archive's folder (the save wrote them relative to its own).
        archive_path = (scratch / "archive-path").read_text(encoding="utf-8")
        if mode == "write":
            stage("read")
            mirror = module.read(str(written))
            stage("write")
            module.write(mirror, os.fspath(native), archive_path)
            stage("readback")
            want, got = module.stats(mirror), module.stats(module.read(str(native)))
            if (want["objects"], want["layers"]) != (got["objects"], got["layers"]):
                report.update(outcome="refused", reason=f"the native file holds {got['objects']} objects and "
                              f"{got['layers']} layers, the saved document {want['objects']} and {want['layers']}")
                return report
            with open(native, "rb") as stream:
                report["sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
            report["outcome"] = "written"
            stage("report")
            return report
        import rhino3dm as r3
        stage("read")
        source = r3.File3dm.Read(str(written))
        if source is None:
            raise RuntimeError("rhino3dm could not read the saved file")
        if mode == "shadow":
            stage("build")
            mirror = module.build(source)
            stage("write")
            module.write(mirror, str(native), archive_path)
        else:
            mirror = module.read(str(written))   # what the blocking write wrote from
        stage("compare")
        native_records = module.records(module.read(str(native)))
        saved_records = module.records(module.read(str(written)))
        (scratch / "native.nwmrc").write_bytes(native_records)     # the app's Rust ledger
        (scratch / "rhino3dm.nwmrc").write_bytes(saved_records)    # names what differs
        if native_records != saved_records and not _resave_explains(
                module, source, mirror, module.digests(module.read(str(written))),
                module.digests(module.read(str(native))), scratch):
            report.update(outcome="mismatch", reason="native and rhino3dm record streams differ")
            return report
        if mode == "shadow":
            report["outcome"] = "matched"
            return report
        stage("verify")
        back = r3.File3dm.Read(str(native))
        if back is None:
            raise RuntimeError("rhino3dm could not read the native file")
        if module.digests(back) != module.digests(source) and not _resave_explains(
                module, source, mirror, module.digests(source), module.digests(back), scratch):
            report.update(outcome="refused",
                          reason="rhino3dm reads the native file differently from its own save")
            return report
        report["outcome"] = "written"
        stage("report")
    except Exception as exc:  # noqa: BLE001 -- every refusal is reported, by stage
        report.update(outcome="unavailable" if report["stage"] == "load" else "refused",
                      reason=_clean(f"{type(exc).__name__}: {exc}", scratch))
    return report


def main():
    scratch = Path(sys.argv[sys.argv.index("--") + 1])
    report = run(scratch, os.environ.get(MODE_ENV, ""))
    print(MARKER + json.dumps(report, sort_keys=True), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
