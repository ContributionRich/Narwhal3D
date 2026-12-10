"""Focused DLL adapter tests for native SVG import document walk (`#319`).

Exercises `narwhal3d.native_svg_import` directly against the compiled
`narwhal_pure_core` shared library: unit/viewBox scaling, nested transforms,
style/colour inheritance, `<use>` cycle protection, exact rational conics,
malformed XML / oversized input refusal, and missing-library named error.
"""
from __future__ import annotations

import ast
import math
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import native_svg_import as nsi

PASS = 0
FAIL = 0


def check(cond: bool, msg: str) -> None:
    global PASS, FAIL
    if cond:
        PASS += 1
        print(f"  PASS  {msg}")
    else:
        FAIL += 1
        print(f"  FAIL  {msg}")


def eval_rational_quad(p0, p1, p2, t: float) -> tuple[float, float]:
    u = 1.0 - t
    b0 = u * u * p0[2]
    b1 = 2.0 * u * t * p1[2]
    b2 = t * t * p2[2]
    denom = b0 + b1 + b2
    return (
        (b0 * p0[0] + b1 * p1[0] + b2 * p2[0]) / denom,
        (b0 * p0[1] + b1 * p1[1] + b2 * p2[1]) / denom,
    )


def main() -> int:
    print("-- native SVG import DLL adapter tests (#319) --")

    # 1. viewBox + physical width="100mm" scaling (mm and inches + offset)
    svg_mm = (
        b'<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="50mm" '
        b'viewBox="0 0 200 100"><line x1="20" y1="10" x2="120" y2="60"/></svg>'
    )
    plan = nsi.plan_svg_bytes(svg_mm, 1.0, (0.0, 0.0))
    check(
        plan.has_explicit_unit_scale
        and abs(plan.user_unit_mm - 0.5) < 1e-12
        and plan.page_size == (100.0, 50.0)
        and len(plan.items) == 1
        and plan.items[0][0] == "line"
        and math.dist(plan.items[0][1][0], (10.0, 45.0)) < 1e-12
        and math.dist(plan.items[0][1][1], (60.0, 20.0)) < 1e-12,
        "viewBox + width=100mm scales user units into mm model",
    )
    plan_in = nsi.plan_svg_bytes(svg_mm, 25.4, (5.0, 10.0))
    check(
        plan_in.page_size is not None
        and abs(plan_in.page_size[0] - 100.0 / 25.4) < 1e-12
        and math.dist(plan_in.items[0][1][0], (10.0 / 25.4 + 5.0, 45.0 / 25.4 + 10.0)) < 1e-12,
        "viewBox + width=100mm scales into Inch model with page offset",
    )

    # 2. Percent and missing units fall back to CSS px (25.4 / 96 mm)
    px_mm = 25.4 / 96.0
    svg_pct = (
        b'<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%" '
        b'viewBox="0 0 96 96"><line x1="0" y1="96" x2="96" y2="0"/></svg>'
    )
    p_pct = nsi.plan_svg_bytes(svg_pct, 1.0)
    check(
        not p_pct.has_explicit_unit_scale
        and abs(p_pct.user_unit_mm - px_mm) < 1e-15
        and p_pct.page_size is not None
        and abs(p_pct.page_size[0] - 25.4) < 1e-12,
        "percent width falls back to CSS px (1/96 in)",
    )
    svg_no_units = b'<svg xmlns="http://www.w3.org/2000/svg"><line x1="96" y1="0" x2="96" y2="-96"/></svg>'
    p_missing = nsi.plan_svg_bytes(svg_no_units, 1.0)
    check(
        not p_missing.has_explicit_unit_scale
        and p_missing.page_size is None
        and math.dist(p_missing.items[0][1][1], (25.4, 25.4)) < 1e-12,
        "missing width/height/viewBox falls back to CSS px",
    )

    # 3. Nested translate / scale / rotate / matrix in exact parent-then-child order
    svg_nested = (
        b'<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">'
        b'<g transform="translate(10, 20) scale(2, 3)">'
        b'<g transform="rotate(90)">'
        b'<line x1="1" y1="0" x2="2" y2="0" transform="matrix(1, 0, 0, 1, 5, 0)"/>'
        b'</g></g></svg>'
    )
    p_nested = nsi.plan_svg_bytes(svg_nested, 1.0)
    check(
        len(p_nested.items) == 1
        and math.dist(p_nested.items[0][1][0], (10.0, 62.0)) < 1e-12
        and math.dist(p_nested.items[0][1][1], (10.0, 59.0)) < 1e-12,
        "nested translate/scale/rotate/matrix compose in SVG parent-then-child order",
    )

    # 4. <use> self-reference and indirect cycle refused without recursion
    svg_use = (
        b'<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
        b'width="100mm" height="100mm" viewBox="0 0 100 100">'
        b'<defs><g id="a"><use href="#b"/></g><g id="b"><use xlink:href="#a"/></g>'
        b'<line id="ok" x1="0" y1="0" x2="10" y2="0"/></defs>'
        b'<use id="self" href="#self"/>'
        b'<use href="#a"/>'
        b'<use href="#missing"/>'
        b'<use xlink:href="#ok" x="20" y="30"/>'
        b'</svg>'
    )
    p_use = nsi.plan_svg_bytes(svg_use, 1.0)
    check(
        p_use.skipped == 3
        and len(p_use.items) == 1
        and math.dist(p_use.items[0][1][0], (20.0, 70.0)) < 1e-12
        and math.dist(p_use.items[0][1][1], (30.0, 70.0)) < 1e-12,
        "<use> self-reference, indirect cycle, and missing target skipped cleanly",
    )

    # 5. Stroke vs fill layer colour + Inkscape layers + unpainted helper skip
    svg_layers = (
        b'<svg xmlns="http://www.w3.org/2000/svg" '
        b'xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" '
        b'width="100mm" height="100mm" viewBox="0 0 100 100">'
        b'<g inkscape:groupmode="layer" inkscape:label="Cut" style="stroke:#ff0000;fill:#0000ff">'
        b'<line x1="0" y1="0" x2="10" y2="0"/>'
        b'<line x1="0" y1="10" x2="10" y2="10" stroke="none" fill="#00ff00"/>'
        b'</g>'
        b'<line x1="0" y1="20" x2="10" y2="20" stroke="none" fill="rgb(0%,100%,0%)"/>'
        b'<rect x="0" y="0" width="100" height="100" stroke="none" fill="none"/>'
        b'</svg>'
    )
    p_lay = nsi.plan_svg_bytes(svg_layers, 1.0)
    check(
        len(p_lay.items) == 3
        and [it[3] for it in p_lay.items] == ["Cut", "Cut [#00FF00]", "Vector #00FF00"]
        and p_lay.layers == {
            "Cut": (255, 0, 0),
            "Cut [#00FF00]": (0, 255, 0),
            "Vector #00FF00": (0, 255, 0),
        },
        "stroke-vs-fill layer colours and Inkscape layer disambiguation match contract",
    )

    # 6. <circle> imports as exact rational circle (9 control points, weights 1 and sqrt(2)/2)
    svg_circle = (
        b'<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96">'
        b'<circle cx="48" cy="48" r="24" transform="scale(2)"/></svg>'
    )
    p_circ = nsi.plan_svg_bytes(svg_circle, 1.0)
    kind, net, base_name, _layer = p_circ.items[0]
    max_err = 0.0
    if kind == "conic" and len(net) == 9:
        for span in range(4):
            for step in range(21):
                pt = eval_rational_quad(net[2 * span], net[2 * span + 1], net[2 * span + 2], step / 20.0)
                max_err = max(max_err, abs(math.dist(pt, (25.4, 0.0)) - 12.7))
    check(
        kind == "conic" and base_name == "Circle" and p_circ.arcs == 0 and max_err < 1e-12,
        f"<circle> imports as exact rational conic (max radial error {max_err:.2e})",
    )

    # 7. Malformed XML and oversized input refused with SvgImportFormatError
    for label, bad in [
        ("mismatched tag", b"<svg><g></svg>"),
        ("unclosed tag", b"<svg><line x1='0'"),
        ("DTD entity DoS", b'<!DOCTYPE svg [<!ENTITY x "y">]><svg/>'),
        ("invalid UTF-8", b"\xff\xfe"),
    ]:
        raised = False
        try:
            nsi.plan_svg_bytes(bad, 1.0)
        except nsi.SvgImportFormatError:
            raised = True
        check(raised, f"malformed input ({label}) refused with SvgImportFormatError")

    oversized_raised = False
    try:
        nsi.plan_svg_bytes(b" " * (32 * 1024 * 1024 + 1), 1.0)
    except nsi.SvgImportFormatError:
        oversized_raised = True
    check(oversized_raised, "oversized (>32 MiB) input refused with SvgImportFormatError")

    # 8. Missing native library raises NativeSvgImportError with NO Python fallback
    prior = os.environ.get("NARWHAL_PURE_CORE")
    try:
        os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_pure_core_library.bin")
        nsi._reset_for_tests()
        missing_raised = False
        try:
            nsi.plan_svg_bytes(svg_mm, 1.0)
        except nsi.NativeSvgImportError:
            missing_raised = True
        check(missing_raised, "missing native library raises NativeSvgImportError (no fallback)")
    finally:
        if prior is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = prior
        nsi._reset_for_tests()

    # 9. Verify retired Python SVG-walk symbols are deleted from import_commands.py
    ic_src = (ROOT / "narwhal3d" / "import_commands.py").read_text(encoding="utf-8")
    tree = ast.parse(ic_src)
    top_defs = {
        node.name
        for node in tree.body
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
    }
    top_assigns = {
        target.id
        for node in tree.body
        if isinstance(node, ast.Assign)
        for target in node.targets
        if isinstance(target, ast.Name)
    }
    retired_present = {"_num_unit", "_parse_transform", "_svg_style", "_svg_rgb"} & top_defs
    retired_consts = {"SVG_UNIT_MM"} & top_assigns
    check(
        not retired_present and not retired_consts,
        f"retired Python SVG-walk symbols removed from import_commands.py ({retired_present | retired_consts})",
    )

    print(f"Result: {PASS} passed, {FAIL} failed")
    return 1 if FAIL else 0


if __name__ == "__main__":
    raise SystemExit(main())
