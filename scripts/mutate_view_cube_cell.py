#!/usr/bin/env python3
"""Red/green mutation probe for the view cube's 3x3 cell classification (#1097).

Breaks only the u-divisor in `view_cube::hit` (3.0 -> 2.0), runs the focused
Rust test and requires it to fail, restores the source and requires it to pass.
This is the mutation the review asked for: it proves the cell-classification
test is actually pinned to the classifier rather than passing vacuously.

Run: python3 scripts/mutate_view_cube_cell.py
"""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "native/ui_core/src/view_cube.rs"
TEST = "view_cube_tests::cell_classification_splits_each_face_into_a_three_by_three_grid"

ORIGINAL = "let cell_u = ((u.clamp(0.0, 1.0) * 3.0).floor() as u32).min(2);"
MUTANT = "let cell_u = ((u.clamp(0.0, 1.0) * 2.0).floor() as u32).min(2);"


def focused_test() -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [
            "cargo", "+1.95.0", "test", "--manifest-path",
            "native/ui_core/Cargo.toml", "--lib", TEST, "--", "--exact",
        ],
        cwd=ROOT, capture_output=True, text=True,
    )


def main() -> int:
    source = SOURCE.read_text()
    if source.count(ORIGINAL) != 1:
        print(f"mutation anchor must occur exactly once in {SOURCE}", file=sys.stderr)
        return 2

    green = focused_test()
    print("=== BASELINE (unmutated) ===")
    print(green.stdout[-900:] or green.stderr[-900:])
    if green.returncode != 0:
        print("baseline focused test is not green", file=sys.stderr)
        return 1

    try:
        SOURCE.write_text(source.replace(ORIGINAL, MUTANT))
        print("=== MUTANT: cell_u divisor 3.0 -> 2.0 ===")
        red = focused_test()
        print(red.stdout[-900:] or red.stderr[-900:])
        if red.returncode == 0:
            print("MUTATION SURVIVED: the classifier test still passed", file=sys.stderr)
            return 1
        print("MUTATION KILLED: the focused test failed as required")
    finally:
        SOURCE.write_text(source)

    restored = focused_test()
    print("=== RESTORED ===")
    print(restored.stdout[-900:] or restored.stderr[-900:])
    if restored.returncode != 0:
        print("source did not go green again after restore", file=sys.stderr)
        return 1
    print("RED then GREEN observed; cell classification is covered")
    return 0


if __name__ == "__main__":
    sys.exit(main())
