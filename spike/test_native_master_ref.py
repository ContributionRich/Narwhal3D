"""`native_master_ref` recipes and reading every older save (schema 1 -> 2).

Fixtures `spike/fixtures/compat/saved-<build>.*` were saved by the gate-30 (0f51295b) and
gate-31 (f9163b68) builds themselves: a boolean, a bare exact snapshot, a moved snapshot,
a snapshot with a translation `xform` and one with the identity `xform`. `.facts.json` holds
what THAT build measured (face types, volume). `open-expected-8af76cb7.json` is the
sha256 of every master's BinTools bytes as the last schema-1-only reader (8af76cb7) opened
them -- re-encoding is not a byte fixed point, so "identical" means identical to that
reader. Never regenerate them: they are the old writers' bytes.
"""
from __future__ import annotations

import hashlib
import json
import math
import os
from pathlib import Path
import sys
import tempfile
import zlib

import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from narwhal3d import bridge, kernel, narwhal_document as doc  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

FIXTURES = ROOT / "spike/fixtures/compat"
BUILDS = ("0f51295b", "f9163b68")
failures, checks = [], 0


def check(ok, label, detail=""):
    global checks
    checks += 1
    print(f"  {'PASS' if ok else 'FAIL'}  {label}" + (f" ({detail})" if detail and not ok else ""))
    if not ok:
        failures.append(label)


def facts_of(model, *, sha=True):
    out = {}
    for obj in model.file.Objects:
        master = kernel.master_of(obj.Geometry)
        if master is None:
            continue
        out[obj.Attributes.Name] = dict(
            faces=sorted((str(k), int(v)) for k, v in ob.face_types(master).items()),
            volume=float(ob.volume(master)) if ob.is_airtight(master) else None,
            sha=hashlib.sha256(bytes(ob.shape_to_bytes(master, triangles=False))).hexdigest()
            if sha else None)
    return out


def same(expected, actual, *, sha=True):
    if set(expected) != set(actual):
        return f"objects {sorted(expected)} != {sorted(actual)}"
    for name, want in expected.items():
        got = actual[name]
        if [list(p) for p in want["faces"]] != [list(p) for p in got["faces"]]:
            return f"{name} faces {got['faces']}"
        if (want["volume"] is None) != (got["volume"] is None) or (
                want["volume"] is not None
                and abs(want["volume"] - got["volume"]) > 1e-9 * max(1.0, abs(want["volume"]))):
            return f"{name} volume {got['volume']} != {want['volume']}"
        if sha and want["sha"] != got["sha"]:
            return f"{name} master bytes changed"
    return None


def open_narwhal(path):
    model = doc.load_model(path)
    doc.commit_masters(model)
    return model


def saved_refs(path):
    """(object id, ref sha, own member sha) for every ref in a saved file's document."""
    prepared = doc.prepare_load(path)
    try:
        raw = r3.File3dm.Read(str(prepared.payload / "document.3dm"))
        rows = []
        for obj in raw.Objects:
            sha = kernel.recipe_ref_sha(obj.Geometry)
            if sha is not None:
                oid = str(obj.Attributes.Id)
                rows.append((oid, sha, (prepared.record_by_id.get(oid) or {}).get("sha256")))
        return prepared.manifest["schema"], rows
    finally:
        prepared.cleanup()


with tempfile.TemporaryDirectory(prefix="narwhal-ref-") as directory:
    tmp = Path(directory)

    # ---- 1. every older save opens with identical geometry, and migrates in memory ----
    for build in BUILDS:
        facts = json.loads((FIXTURES / f"saved-{build}.facts.json").read_text())
        opened = json.loads((FIXTURES / "open-expected-8af76cb7.json").read_text())[build]
        expected = {k: dict(faces=v["faces"], volume=v["volume"], sha=opened[k])
                    for k, v in facts.items()}
        for ext in ("narwhal", "3dm"):
            path = tmp / f"{build}.{ext}"
            path.write_bytes(zlib.decompress((FIXTURES / f"saved-{build}.{ext}.zlib").read_bytes()))
        try:
            model = open_narwhal(tmp / f"{build}.narwhal")
            problem = same(expected, facts_of(model))
        except Exception as exc:  # noqa: BLE001
            model, problem = None, f"{type(exc).__name__}: {exc}"
        check(problem is None, f"{build} .narwhal (schema 1) opens with identical geometry", problem)
        if model is None:
            continue
        snaps = [o for o in model.file.Objects if (o.Attributes.Name or "").endswith("Snapshot")]
        compact = all(len(o.Geometry.GetUserString(kernel.RECIPE_KEY)) < 4096 for o in snaps)
        resolved = all(kernel.recipe_of(o.Geometry).get("kind") == "native_master"
                       and kernel.recipe_of(o.Geometry).get("data") for o in snaps)
        check(len(snaps) == 4 and compact and resolved,
              f"{build}: embedded snapshots held as verified refs, resolving to exact bytes")
        resaved = tmp / f"{build}-resaved.narwhal"
        check(doc.save_model(model, resaved), f"{build}: re-saves")
        schema, refs = saved_refs(resaved)
        check(schema == 2 and refs and all(sha == own for _oid, sha, own in refs),
              f"{build}: re-save writes schema 2 refs, each to its own master member",
              f"schema {schema} refs {refs}")
        first = facts_of(model)
        problem = same(first, facts_of(open_narwhal(resaved)))
        check(problem is None, f"{build}: re-saved file reopens with identical geometry", problem)
        try:
            legacy = NarwhalModel.load(str(tmp / f"{build}.3dm"))
            problem = same(expected, facts_of(legacy, sha=False), sha=False)
            for obj in legacy.file.Objects:
                kernel.recipe_of(obj.Geometry)
        except Exception as exc:  # noqa: BLE001
            problem = f"{type(exc).__name__}: {exc}"
        check(problem is None, f"{build} .3dm with embedded recipes opens with identical geometry",
              problem)

    # ---- 2. the verified registry: never a mismatched or absent value --------------
    solid = bridge.boolean_brep(bridge.make_box((0, 0, 0), (10, 10, 0), 10),
                                bridge.make_cylinder((5, 5, 0), 2, 10), "DIFFERENCE")
    master = kernel.master_of(solid)
    full = ob.native_master_recipe(master)
    data = ob.native_master_bytes(full)
    try:
        kernel.register_ref_bytes(data, "0" * 64)
        refused = False
    except kernel.MasterRefUnresolved:
        refused = True
    check(refused, "bytes whose sha256 differs from the ref's are refused by name")
    lone = bridge.make_cylinder((0, 0, 0), 1, 1)
    lone.SetUserString(kernel.RECIPE_KEY, json.dumps(
        {"kind": kernel.REF_KIND, "encoding": "OCCT BinTools", "sha256": "f" * 64}))
    try:
        kernel.recipe_of(lone)
        refused = False
    except kernel.MasterRefUnresolved:
        refused = True
    check(refused, "an unresolvable ref is refused by name, never read as 'no recipe'")
    check(kernel.record_recipe(solid, full)
          and kernel.recipe_ref_sha(solid) == hashlib.sha256(data).hexdigest()
          and kernel.recipe_of(solid) == full,
          "record_recipe stores a ref; recipe_of returns the exact embedded recipe")
    check(ob.shape_to_bytes(ob.from_recipe(kernel.recipe_of(solid)), triangles=False)
          == ob.shape_to_bytes(ob.from_recipe(full), triangles=False),
          "replay of a ref is byte-identical to replay of the embedded recipe")

    # ---- 3. Save keeps a ref only with its own member; files that leave embed -------
    model = NarwhalModel()
    model.add_object(solid, "Exact", 0)
    other = bridge.boolean_brep(bridge.make_box((20, 0, 0), (30, 10, 0), 10),
                                bridge.make_cylinder((25, 5, 0), 2, 10), "DIFFERENCE")
    bare = bridge.make_cylinder((0, 40, 0), 2, 5)          # no master: no member written
    kernel.record_recipe(bare, ob.native_master_recipe(kernel.master_of(other)))
    model.add_object(bare, "NoMember", 0)
    target = tmp / "fresh.narwhal"
    check(doc.save_model(model, target), "a document with refs saves")
    schema, refs = saved_refs(target)
    check(schema == 2 and len(refs) == 1 and refs[0][1] == refs[0][2],
          "only the object whose member is written keeps a ref; others embed", f"{refs}")
    reopened = open_narwhal(target)
    check(same(facts_of(model), facts_of(reopened)) is None, "fresh schema-2 file reopens identically")
    exported = tmp / "fresh.3dm"
    check(model.save(str(exported)), ".3dm save succeeds")
    out = r3.File3dm.Read(str(exported))
    kinds = sorted(json.loads(o.Geometry.GetUserString(kernel.RECIPE_KEY))["kind"]
                   for o in out.Objects if o.Geometry.GetUserString(kernel.RECIPE_KEY))
    check(kinds == ["native_master", "native_master"],
          ".3dm leaves the process with exact bytes embedded", f"{kinds}")
    # Load moves those embedded bytes back into the verified registry as refs. MEASURED:
    # rehydration re-records only some masters (an `xform`-bearing one stays embedded), so
    # 0160.3dm kept 1.1 MB of inline master bytes in the live document before this.
    bare.SetUserString(kernel.RECIPE_KEY, json.dumps(
        dict(ob.native_master_recipe(kernel.master_of(other)), xform=[1.0, 0, 0, 5, 0, 1, 0, 0,
                                                                     0, 0, 1, 0, 0, 0, 0, 1]),
        sort_keys=True))
    moved = tmp / "moved.3dm"
    check(model.save(str(moved)), ".3dm save with an xform-bearing master succeeds")
    loaded = [o.Geometry for o in NarwhalModel.load(str(moved)).file.Objects
              if o.Geometry.GetUserString(kernel.RECIPE_KEY)]
    check(len(loaded) == 2 and all(kernel.recipe_ref_sha(g) is not None
                                   and len(g.GetUserString(kernel.RECIPE_KEY)) < 4096
                                   and kernel.recipe_of(g).get("data") for g in loaded),
          ".3dm load holds every embedded master as a verified ref resolving to exact bytes",
          f"{[len(g.GetUserString(kernel.RECIPE_KEY)) for g in loaded]}")
    check(kernel.recipe_ref_sha(next(iter(model.file.Objects)).Geometry) is not None,
          "after the .3dm write the live document holds refs again")

    # ---- 4. a complex exact part (wavy 300-point profile, 40 waves) can be added ---
    # MEASURED: its triangulated display proxy serializes to ~17.5 MB, past the 16 MiB
    # NWOBS01 per-archive cap, so adding it refused. Compact NWWIT01 (the Linux default)
    # hashes the same bytes without that cap.
    import math
    n, waves = 300, 40
    pts = [((10 + 1.5 * math.sin(waves * 2 * math.pi * i / n)) * math.cos(2 * math.pi * i / n),
            (10 + 1.5 * math.sin(waves * 2 * math.pi * i / n)) * math.sin(2 * math.pi * i / n), 0)
           for i in range(n)]
    wavy = bridge.extrude_curve(bridge.make_interpolated_curve(pts, closed=True), 5.0,
                                direction=(0, 0, 1))
    part_model = NarwhalModel()
    try:
        wavy_id, _ = part_model.add_object(wavy, "Wavy", 0)
        part_model.snapshot()
        added = part_model.file.Objects.FindId(str(wavy_id)) is not None
        problem = None
    except Exception as exc:  # noqa: BLE001
        added, problem = False, f"{type(exc).__name__}: {exc}"
    check(added, "a 40-wave extruded 300-point profile adds and snapshots", problem)

print(f"{checks - len(failures)}/{checks} native_master_ref checks passed")
if failures:
    sys.exit(1)
