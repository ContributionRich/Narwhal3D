"""Frozen Sweep1 inputs measured on the original nonplanar cubic rail."""
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))


def fixture(parallel=False):
    data = json.loads(Path(__file__).with_suffix('.json').read_text())
    return data['true' if parallel else 'false']
