#!/usr/bin/env python3
"""Re-record the nearest-point fixtures from the real rhino3dm SDK and the built pure core.

Host glue, not an engine: only the host can drive rhino3dm's PointAt / DerivativeAt and
Decode, so this capture cannot live in Rust. Every number it writes is either an SDK
evaluation or the Rust search's own answer through its C ABI; it computes nothing itself.

Run with the bundled runtime and the library under test:
  NARWHAL_PURE_CORE=$PWD/native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so \\
      tools/blender-patched/5.2/python/bin/python3.13 scripts/capture_nearest_fixtures.py [--check] [--report FILE]

It rewrites, in native/pure_core/tests/fixtures/:
  nearest25_callbacks_linux.tsv   callback transcripts (every SDK evaluation the search asks
                                  for, in order) and result bits, 234 cases;
  nearest25_host_linux.jsonl      the same cases' search and public answers (``events`` of a
                                  rhino3dm curve stay the archived original-engine record);
  nurbs_nearest.txt               the NURBS scalar answers for nurbs_curves.txt's curves;
  nurbs_host.txt                  test_native_nearest's public answers;
  nearest_record_host_linux.tsv   the record search's SDK reference corpus;
and, in native/source_tools/, the nearest_on_polyline ABI witness (pure_abi_v1 blobs,
cases.json, the probe identity and the inventories that name its blobs); and
  nearest_answer_changes.tsv      every answer that differs from the previous fixture, with
                                  the SDK's own PointAt at the new and old parameters, for
                                  nearest_answer_changes.rs to prove each one closer.
``--check`` writes nothing and exits 1 if any file would change.
"""
import argparse
import base64
import ctypes
import json
import re
import math
import os
from pathlib import Path
import random
import struct
import sys
import types

ROOT = Path(__file__).resolve().parents[1]
FIX = ROOT / "native/pure_core/tests/fixtures"
sys.path.insert(0, str(ROOT))
import rhino3dm as r3  # noqa: E402
from narwhal3d import nearest, native_nearest as nn  # noqa: E402

P = r3.Point3d


def hx(v):
    return struct.pack(">d", v).hex()


def fl(w):
    return struct.unpack(">d", bytes.fromhex(w))[0]


def le(v):
    return struct.pack("<d", v).hex()


def triple(p):
    return nn._point(p)


# ---------------------------------------------------------------- SDK callback transcripts
class Synthetic:
    """The nearest25 host stand-ins with no rhino3dm curve: C(t) = (t, t*t - 1, t*t*t / 8)
    on [-2, 3] (the archived witnesses, bit for bit), with the failure each name injects."""

    def __init__(self, name):
        kind = name.rsplit("-", 1)[0] if name[-1:].isdigit() else name
        self.kind = kind
        self.Domain = r3.Interval(-2.0, 3.0)
        self.Knots = [-2.0, -1.0, -1.0, 0.0, 2.0, 3.0] if kind == "sdk-repeated-knots" else None
        self.SpanCount = 3
        self.IsClosed = kind == "sdk-closed"
        self.events = []

    def IsLinear(self):
        return False

    def Duplicate(self):
        return self

    def PointAt(self, t):
        if self.kind == "sdk-point-failure":
            self.events.append([0, hx(t), -4, []])
            raise LookupError("owned SDK point failure")
        v = (t, t * t - 1, t * t * t / 8)
        self.events.append([0, hx(t), 0, [hx(x) for x in v]])
        return P(*v)

    def DerivativeAt(self, t, order):
        k = self.kind
        if k in ("sdk-derivative-raise", "sdk-derivative-none", "sdk-derivative-short"):
            self.events.append([2, hx(t), 1, []])
            if k.endswith("raise"):
                raise LookupError("owned SDK derivative failure")
            return None if k.endswith("none") else []
        if k == "sdk-derivative-malformed":
            self.events.append([2, hx(t), -4, []])
            return [P(0, 0, 0), object(), r3.Vector3d(0, 0, 0)]
        v = (t, t * t - 1, t * t * t / 8, 1., 2 * t, 3 * t * t / 8, 0., 2., 6 * t / 8)
        self.events.append([2, hx(t), 0, [hx(x) for x in v]])
        return [P(*v[:3]), r3.Vector3d(*v[3:6]), r3.Vector3d(*v[6:])]


def record_search(curve, target):
    """The callback export on ``curve`` as native_nearest calls it, with every SDK
    evaluation recorded: (packed, events, code, out, end, error)."""
    packed = nn.CallbackCurve(curve)
    events, failures = [], []

    def evaluate(_ctx, t, order, output):
        try:
            if order == 0:
                try:
                    v = triple(curve.PointAt(t))
                except Exception:
                    events.append([0, hx(t), -4, []])
                    raise
            else:
                try:
                    d = curve.DerivativeAt(t, 2)
                except Exception:
                    events.append([2, hx(t), 1, []])
                    return 1
                if d is None or len(d) < 3:
                    events.append([2, hx(t), 1, []])
                    return 1
                try:
                    v = tuple(x for p in d[:3] for x in triple(p))
                except Exception:
                    events.append([2, hx(t), -4, []])
                    raise
            events.append([order, hx(t), 0, [hx(x) for x in v]])
            for i, x in enumerate(v):
                output[i] = x
            return 0
        except BaseException as exc:  # noqa: BLE001 -- the transcript records it
            failures.append(exc)
            return -4

    callback = nn._CALLBACK(evaluate)
    point = (ctypes.c_double * 3)(*target)
    out, end = (ctypes.c_double * 5)(), ctypes.c_ubyte()
    code = nn._required_bindings()[1](packed.t0, packed.t1, packed.knots, len(packed.knots),
                                      packed.span_count, int(packed.closed), callback, None,
                                      point, out, ctypes.byref(end))
    error = [type(failures[0]).__name__, str(failures[0])] if failures else None
    return packed, events, code, list(out), end.value, error


def public_fields(r):
    return [hx(r.t), *map(hx, r.point), hx(r.distance), r.method, r.at_end, r.ambiguous]


def nearest25(changes):
    rows = [json.loads(line) for line in (FIX / "nearest25_host_linux.jsonl").read_text().splitlines()]
    old_cases = (FIX / "nearest25_callbacks_linux.tsv").read_text().split("\ncase\t")
    out_rows, tsv = [], []
    for i, row in enumerate(rows):
        target = tuple(map(fl, row["target"]))

        def host():
            return r3.CommonObject.Decode(row["sdk_json"]) if row["sdk_json"] else Synthetic(row["name"])

        curve = host()
        packed, events, code, out, end, error = record_search(curve, target)
        new = dict(row)
        new["domain"] = [hx(packed.t0), hx(packed.t1)]
        new["knots"] = [hx(k) for k in packed.knots] if len(packed.knots) else None
        if not row["sdk_json"]:
            new["knots"] = None if curve.Knots is None else [hx(k) for k in curve.Knots]
        span = packed.span_count if not len(packed.knots) else int(curve.SpanCount)
        new["span_count"], new["closed"] = span, packed.closed
        new["search_events"] = events
        new.pop("search_result", None)
        new.pop("search_error", None)
        if error is None and code == 0:
            new["search_result"] = [*map(hx, out), bool(end)]
        else:
            new["search_error"] = error
        public = host()
        new.pop("result", None)
        new.pop("error", None)
        try:
            r = nearest.closest_point_on_curve(public, target, .01)
            new["result"] = public_fields(r)
        except Exception as exc:  # noqa: BLE001 -- the fixture records the refusal
            new["error"] = [type(exc).__name__, str(exc)]
        if not row["sdk_json"]:
            new["events"] = public.events
        order = list(row) + [k for k in new if k not in row]
        new = {k: new[k] for k in order if k in new}
        out_rows.append(new)
        for key, old_r, new_r in (("search", row.get("search_result"), new.get("search_result")),
                                  ("public", row.get("result"), new.get("result"))):
            if old_r != new_r:
                changes.append(("nearest25_" + key, f"{i}:{row['name']}", target, old_r, new_r,
                                host() if row["sdk_json"] else Synthetic(row["name"])))
        knots = [hx(k) for k in packed.knots]
        if not row["sdk_json"] and curve.Knots is not None:
            knots = [hx(k) for k in curve.Knots]
        line = "\t".join(["case", str(i), ",".join(new["domain"]), ",".join(row["target"]),
                          ",".join(knots), str(span), str(int(packed.closed)),
                          ",".join(map(hx, out)) if code == 0 else "", str(end) if code == 0 else "0",
                          str(code)])
        tsv.append(line)
        tsv.extend("\t".join(["eval", str(e[0]), e[1], str(e[2]), ",".join(e[3])]) for e in events)
    del old_cases
    return ({"nearest25_host_linux.jsonl": "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in out_rows),
             "nearest25_callbacks_linux.tsv": "\n".join(tsv) + "\n"})


# ---------------------------------------------------------------- record corpus
def arc3(a, b, c):
    return r3.ArcCurve.CreateFromArc(r3.Arc(P(*a), P(*b), P(*c)))


def circle(c, r, normal=(0, 0, 1)):
    ci = r3.Circle(P(*c), r)
    ci.Plane = r3.Plane(P(*c), r3.Vector3d(*normal))
    return r3.ArcCurve.CreateFromCircle(ci)


def nurbs_circle(c, r):
    ci = r3.Circle(P(*c), r)
    ci.Plane = r3.Plane(P(*c), r3.Vector3d(0.3, -0.2, 1))
    return ci.ToNurbsCurve()


def cubic(pts):
    return r3.NurbsCurve.Create(False, 3, [P(*p) for p in pts])


def shifted(c, t0, t1):
    c = c.Duplicate()
    c.Domain = r3.Interval(t0, t1)
    return c


def poly(segments, dom=None):
    pc = r3.PolyCurve()
    for s in segments:
        pc.Append(s)
    return shifted(pc, *dom) if dom else pc


def record_corpus():
    curves = [("line", r3.LineCurve(P(0, 0, 0), P(10, 3, 1))),
              ("line shifted domain", shifted(r3.LineCurve(P(-1.3, 2.7, 0.4), P(5.9, -3.1, 2.2)), -17.25, 3.5)),
              ("line tiny far", r3.LineCurve(P(1e5, 1e5, 3), P(1e5 + 1e-3, 1e5, 3))),
              ("arc 3pt", arc3((0, 0, 0), (1, 1, 0), (2, 0, 0))),
              ("arc tilted", arc3((1.3, -0.2, 0.7), (2.9, 1.4, -1.1), (4.0, 0.1, 2.5))),
              ("arc shifted domain", shifted(arc3((0, 0, 0), (3, 2, 1), (6, -1, 0.5)), 4.25, 11.0)),
              ("arc reflex", arc3((2, 0, 0), (-2, 0.1, 0), (1.9, -0.6, 0)))]
    trimmed = arc3((1.3, -0.2, 0.7), (2.9, 1.4, -1.1), (4.0, 0.1, 2.5))
    trimmed = trimmed.Trim(trimmed.Domain.T0 + 0.4, trimmed.Domain.T1 - 0.3)
    assert type(trimmed) is r3.ArcCurve and trimmed.Arc.AngleDomain.T0 != 0.0
    curves += [("arc trimmed", trimmed),
               ("circle", circle((1, 2, 3), 5)),
               ("circle tilted", circle((-4, 0.5, 2), 0.75, (0.3, 0.9, -0.4))),
               ("circle shifted domain", shifted(circle((0, 0, 0), 2.5), -1.0, 1.0)),
               ("rational nurbs circle", nurbs_circle((0.5, -1, 2), 3.25))]
    rq = r3.NurbsCurve(3, True, 3, 3)
    for i, (x, y, w) in enumerate(((0, 0, 1), (2, 3, 0.37), (4, 0, 1))):
        rq.Points[i] = r3.Point4d(x * w, y * w, 0.4 * w, w)
    rq.Knots[0] = rq.Knots[1] = 0.0
    rq.Knots[2] = rq.Knots[3] = 2.5
    corners = [P(0, 0, 0), P(4, 0, 0), P(4, 2.5, 0), P(0, 2.5, 0)]
    a = arc3((4, 0, 0), (5, 1, 0), (6, 0, 0))
    rarc = nurbs_circle((0, 0, 0), 1).Trim(0.0, 2.0)
    inner = poly([r3.LineCurve(P(0, 0, 0), P(1, 0, 0)), arc3((1, 0, 0), (1.5, 0.5, 0), (2, 0, 0))])
    outer = r3.PolyCurve()
    outer.Append(inner)
    outer.Append(r3.LineCurve(P(2, 0, 0), P(2, -2, 0.5)))
    curves += [
        ("rational nurbs quadratic", rq),
        ("nurbs cubic", cubic([(0, 0, 0), (1, 2, 0), (3, -1, 1), (5, 2, -1), (7, 0, 0), (8, 3, 1)])),
        ("polyline", r3.PolylineCurve([P(0, 0, 0), P(3, 4, 0), P(6, 0, 0), P(9, 4, 1)])),
        ("polyline closed rectangle", r3.PolylineCurve(corners + corners[:1])),
        ("polyline shifted 3d", shifted(r3.PolylineCurve(
            [P(math.cos(k) * (1 + .1 * k), math.sin(k), .37 * k) for k in range(7)]), -60.5, 12.25)),
        ("polycurve line+line", poly([r3.LineCurve(P(0, 0, 0), P(4, 0, 0)), r3.LineCurve(P(4, 0, 0), P(4, 3, 0))])),
        ("polycurve line+arc+cubic", poly([r3.LineCurve(P(0, 0, 0), P(4, 0, 0)), a,
                                           cubic([(6, 0, 0), (7, -1, 0), (8, 1, 0.5), (9, 0, 0)])])),
        ("polycurve arc+polyline shifted", poly([arc3((0, 0, 0), (1, 1, 0.2), (2, 0, 0)),
                                                 r3.PolylineCurve([P(2, 0, 0), P(3, -1, 0), P(4, 0, 1)])], (-3.0, 9.5))),
        ("polycurve rational+line", poly([rarc, r3.LineCurve(rarc.PointAtEnd, P(-3, 2, 0.5))])),
        ("polycurve nested", outer),
        ("polycurve closed", poly([arc3((0, 0, 0), (1, 1, 0), (2, 0, 0)), r3.LineCurve(P(2, 0, 0), P(0, 0, 0))])),
    ]
    return curves


def nearest_record(changes):
    old = {}
    cur = None
    for line in (FIX / "nearest_record_host_linux.tsv").read_text().splitlines():
        f = line.split("\t")
        if f[0] == "curve":
            cur = f[1]
            old[cur] = []
        elif f[0] == "target":
            old[cur].append(f[2])
    rng = random.Random(20261209)
    out = []
    for name, c in record_corpus():
        assert c.IsValid, name
        record = base64.b64decode(c.Encode()["data"])
        cb = nn.CallbackCurve(c)
        d = c.Domain
        bb = c.GetBoundingBox()
        size = max(bb.Max.X - bb.Min.X, bb.Max.Y - bb.Min.Y, bb.Max.Z - bb.Min.Z, 1e-3)
        targets = []
        for i in range(9):
            q = c.PointAt(d.T0 + (d.T1 - d.T0) * rng.uniform(0.0, 1.0))
            e = size * (0.02 if i < 5 else 0.4)
            targets.append((q.X + rng.uniform(-e, e), q.Y + rng.uniform(-e, e), q.Z + rng.uniform(-e, e)))
        targets.append((bb.Max.X + size, bb.Min.Y - size, bb.Max.Z + 0.5 * size))
        q = c.PointAt(d.T0 + 0.37 * (d.T1 - d.T0))
        targets.append((q.X, q.Y, q.Z))
        out.append("curve\t%s\t%s\t%d\t%d" % (name, record.hex(), int(c.SpanCount), int(bool(c.IsClosed))))
        for i in range(25):
            t = d.T0 + (d.T1 - d.T0) * i / 24.0
            der = c.DerivativeAt(t, 2)
            vals = [t] + [v for pt in der[:3] for v in (pt.X, pt.Y, pt.Z)]
            out.append("eval\t" + ",".join(le(v) for v in vals))
        for k, q in enumerate(targets):
            t, p, dist, end = nn._callback_search(cb, q)
            answer = ",".join(le(v) for v in (t, *p, dist))
            if old.get(name) and k < len(old[name]) and old[name][k] != answer:
                was = [struct.unpack("<d", bytes.fromhex(w))[0] for w in old[name][k].split(",")]
                changes.append(("nearest_record", f"{name}:{k}", q, [hx(v) for v in was],
                                [hx(v) for v in (t, *p, dist)], c))
            out.append("target\t" + ",".join(le(v) for v in q) + "\t" + answer + "\t%d" % end)
    return {"nearest_record_host_linux.tsv": "\n".join(out) + "\n"}


# ---------------------------------------------------------------- test_native_nearest answers
def native_nearest_fixtures():
    """test_native_nearest's FIXTURES, read from the test's own source."""
    src = (ROOT / "spike/test_native_nearest.py").read_text()
    start = src.index("def cpc(")
    end = src.index("\n}\n", src.index("FIXTURES = {")) + 3
    scope = {"r3": r3, "math": math}
    exec(compile(src[start:end], "test_native_nearest FIXTURES", "exec"), scope)  # noqa: S102
    return scope["FIXTURES"]


def nurbs_host(changes):
    fixtures = native_nearest_fixtures()
    lines = []
    for line in (FIX / "nurbs_host.txt").read_text().splitlines():
        name, count, queries, answers = json.loads(line)
        curve = fixtures[name]
        new = []
        for k, q in enumerate(queries):
            r = nearest.closest_point_on_curve(curve, tuple(q), nearest.default_tolerance())
            a = [r.t, list(r.point), r.distance, r.method, r.at_end, r.ambiguous]
            if a != answers[k]:
                changes.append(("nurbs_host", f"{name}/{count}:{k}", tuple(q),
                                [hx(answers[k][0]), *map(hx, answers[k][1]), hx(answers[k][2])],
                                [hx(a[0]), *map(hx, a[1]), hx(a[2])], curve))
            new.append(a)
        lines.append(json.dumps([name, count, queries, new], separators=(",", ":")))
    return {"nurbs_host.txt": "\n".join(lines) + "\n"}


# ---------------------------------------------------------------- polyline ABI witness
ABI = ROOT / "native/source_tools/fixtures/pure_abi_v1"
CHECK = False
POLYLINE_PROBE = "PURE_CORE_POLYLINE_NEAREST_PROBE"


def polyline_probe(changes):
    """The frozen ABI witness of narwhal_pure_core_nearest_on_polyline: its three answering
    calls' output regions re-run, the new blobs written and every reference to a blob that
    no longer occurs moved to its replacement (cases.json, the probe identity, audit and
    publication inventories). Returns {path: text} for the files outside FIX."""
    import hashlib
    cases = json.loads((ABI / "cases.json").read_text())
    case = next(c for c in cases if c["name"] == POLYLINE_PROBE)
    lib = ctypes.CDLL(os.environ["NARWHAL_PURE_CORE"])
    fn = lib.narwhal_pure_core_nearest_on_polyline
    fn.restype = ctypes.c_int32
    opennurbs = r3.LineCurve(P(0, 0, 0), P(1, 0, 0)).Encode()["opennurbs"]
    blob = lambda h: (ABI / "blobs" / h).read_bytes()  # noqa: E731
    renames, rows = {}, b""
    for call in case["calls"][:3]:
        regions = [bytearray(blob(b["blob"])) for b in call["before"]]
        bufs = [(ctypes.c_char * max(1, len(r))).from_buffer(r) if r else None for r in regions]
        args = [ctypes.cast(bufs[a["region"]], ctypes.c_void_p) if isinstance(a, dict) else a
                for a in call["args"]]
        fn.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_ubyte, ctypes.c_void_p,
                       ctypes.c_size_t, ctypes.c_void_p, ctypes.c_void_p]
        assert fn(*args) == call["expected_result"] == 0
        a = call["args"]
        record = bytes(regions[a[0]["region"]][:a[1]])
        targets = struct.unpack(f"<{3 * a[4]}d", bytes(regions[a[3]["region"]]))
        out_i, end_i = a[5]["region"], a[6]["region"]
        curve = r3.CommonObject.Decode({"version": 10000, "archive3dm": 60, "opennurbs": opennurbs,
                                        "data": base64.b64encode(record).decode()})
        old_out = blob(call["after"][out_i]["blob"])
        for k in range(a[4]):
            o = struct.unpack("<5d", old_out[40 * k:40 * k + 40])
            n = struct.unpack("<5d", bytes(regions[out_i][40 * k:40 * k + 40]))
            if o != n:
                changes.append(("polyline_abi_witness", f"call{case['calls'].index(call)}:{k}",
                                targets[3 * k:3 * k + 3], [hx(v) for v in o], [hx(v) for v in n], curve))
            rows += bytes(regions[out_i][40 * k:40 * k + 40]) + bytes(regions[end_i][k:k + 1])
        for i, r in enumerate(regions):
            h = hashlib.sha256(bytes(r)).hexdigest()
            old = call["after"][i]["blob"]
            if h != old:
                if not CHECK:
                    (ABI / "blobs" / h).write_bytes(bytes(r))
                renames[old] = h
                call["after"][i]["blob"] = h
    digest = hashlib.sha256(rows).hexdigest()
    out = {}
    old_identity = case["identity"]["rows_sha256"]
    case["identity"]["rows_sha256"] = digest
    out[ABI / "cases.json"] = json.dumps(cases, separators=(",", ":")) + "\n"
    used = out[ABI / "cases.json"]
    config = ROOT / "native/source_tools/src/pure_gate_config.json"
    out[config] = config.read_text().replace(old_identity, digest)
    for inventory in ("audit.json", "publication.json"):
        path = ROOT / "native/source_tools/src/" / inventory
        text = path.read_text()
        for old, new in renames.items():
            if old not in used:     # every reference moves to the replacement blob
                text = text.replace(old, new)
            elif new not in text:
                raise SystemExit(f"{old} is still used elsewhere; add {new} by hand")
        out[path] = text
    # The catalog is itself pinned: by provenance.json, by pure_abi.rs and by the
    # audit's byte/sha entries for cases.json and provenance.json.
    was = hashlib.sha256((ABI / "cases.json").read_bytes()).hexdigest()
    now = hashlib.sha256(used.encode()).hexdigest()
    prov = (ABI / "provenance.json").read_text().replace(was, now)
    out[ABI / "provenance.json"] = prov
    pure_abi = ROOT / "native/source_tools/src/pure_abi.rs"
    out[pure_abi] = pure_abi.read_text().replace(was, now)
    audit = ROOT / "native/source_tools/src/audit.json"
    text = out[audit]
    for name, body in (("cases.json", used), ("provenance.json", prov)):
        key = f'"native/source_tools/fixtures/pure_abi_v1/{name}": {{'
        i = text.index(key)
        j = text.index("}", i)
        block = re.sub(r'"bytes": \d+', f'"bytes": {len(body.encode())}', text[i:j])
        block = re.sub(r'"sha256": "[0-9a-f]+"',
                       f'"sha256": "{hashlib.sha256(body.encode()).hexdigest()}"', block)
        text = text[:i] + block + text[j:]
    out[audit] = text
    if not CHECK:
        for old in renames:
            if old not in used:
                (ABI / "blobs" / old).unlink()
    return out


# ---------------------------------------------------------------- change report
def change_rows(changes):
    """Each changed answer with the SDK's own PointAt at its old and new parameters."""
    rows = []
    for fixture, case, target, old, new, curve in changes:
        if old is None or new is None:
            rows.append("\t".join([fixture, case, "refusal-changed", repr(old), repr(new)]))
            continue
        t_old, t_new = fl(old[0]), fl(new[0])
        sdk_old, sdk_new = triple(curve.PointAt(t_old)), triple(curve.PointAt(t_new))
        rows.append("\t".join([fixture, case, ",".join(map(hx, target)),
                               ",".join(old[:5]), ",".join(new[:5]),
                               ",".join(map(hx, sdk_old)), ",".join(map(hx, sdk_new))]))
    return rows


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()
    global CHECK
    CHECK = args.check
    nn._required_bindings()
    changes = []
    files = {}
    files.update(nearest25(changes))
    files.update(nearest_record(changes))
    files.update(nurbs_host(changes))
    files.update(nurbs_nearest_rows(changes))
    outside = polyline_probe(changes)
    # The report accumulates: an earlier row keeps its original old answer, so a re-run
    # with no search change rewrites it unchanged.
    merged = {}
    report = FIX / "nearest_answer_changes.tsv"
    if report.exists():
        for line in report.read_text().splitlines():
            f = line.split("\t")
            merged[(f[0], f[1])] = f
    for r in change_rows(changes):
        f = r.split("\t")
        if (f[0], f[1]) in merged and len(f) == 7:
            f[3], f[5] = merged[(f[0], f[1])][3], merged[(f[0], f[1])][5]
        merged[(f[0], f[1])] = f
    files["nearest_answer_changes.tsv"] = "".join("\t".join(f) + "\n" for f in merged.values())
    differ = []
    for name, text in files.items():
        path = FIX / name
        if not path.exists() or path.read_text() != text:
            differ.append(name)
            if not args.check:
                path.write_text(text)
    for path, text in outside.items():
        if path.read_text() != text:
            differ.append(str(path.relative_to(ROOT)))
            if not args.check:
                path.write_text(text)
    by = {}
    for c in changes:
        by[c[0]] = by.get(c[0], 0) + 1
    print(f"changed answers: {len(changes)} {by}; files differing: {differ}")
    return 1 if args.check and differ else 0


# ---------------------------------------------------------------- NURBS scalar answers
def nurbs_nearest_rows(changes):
    """nurbs_nearest.txt: each row's answer from the scalar export, on the curve
    nurbs_curves.txt holds, with the change against the previous row recorded."""
    curves = {}
    for line in (FIX / "nurbs_curves.txt").read_text().splitlines():
        f = line.split()
        curves[f[0]] = f
    fn = nn._required_bindings()[0]
    out = []
    cache = {}
    for line in (FIX / "nurbs_nearest.txt").read_text().splitlines():
        f = line.split()
        cid = f[0]
        if cid not in cache:
            cache[cid] = nurbs_curve(curves[cid])
        order, rat, closed, knots, cvs, sdk = cache[cid]
        target = [fl(w) for w in f[1:4]]
        kn = (ctypes.c_double * len(knots))(*knots)
        cv = (ctypes.c_double * len(cvs))(*cvs)
        res, end = (ctypes.c_double * 5)(), ctypes.c_ubyte()
        code = fn(order, kn, len(knots), cv, len(cvs) // 4, rat, closed,
                  (ctypes.c_double * 3)(*target), res, ctypes.byref(end))
        assert code == 0, (cid, code)
        new = [hx(v) for v in res]
        if new != f[4:9]:
            changes.append(("nurbs_nearest", f"{cid}:{len(out)}", tuple(target), f[4:9], new, sdk))
        out.append(" ".join(f[:4] + new + [str(end.value)]))
    return {"nurbs_nearest.txt": "\n".join(out) + "\n"}


def nurbs_curve(f):
    """nurbs_curves.txt row -> (order, rational, closed, knots, homogeneous cvs, SDK curve)."""
    order, count, rat, closed, k = int(f[1]), int(f[2]), int(f[3]), int(f[4]), int(f[7])
    knots = [fl(w) for w in f[8:8 + k]]
    cvs = [fl(w) for w in f[8 + k:]]
    sdk = r3.NurbsCurve(3, bool(rat), order, count)
    for i in range(count):
        sdk.Points[i] = r3.Point4d(*cvs[4 * i:4 * i + 4])
    for i, v in enumerate(knots):
        sdk.Knots[i] = v
    return order, rat, closed, knots, cvs, sdk


if __name__ == "__main__":
    raise SystemExit(main())
