#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Cross-platform DLL/SO parity tests for bounded organic control-net variation (#646).

Proves that both the in-app accepted-call route (WorkflowSession) and the
opted-in MCP consumer (ModelingReader) author the exact same rational
interior-delta draft without mutating any document, while metadata-only readers
(automation_tools.validate_arguments, ApplicationReader, allow_reads=False)
refuse. Runs without Blender or rhino3dm.
"""
from __future__ import annotations

import argparse
import copy
import importlib
import json
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
ai = importlib.import_module("narwhal3d.ai_assistant")
ai_modeling = importlib.import_module("narwhal3d.ai_modeling")
automation_tools = importlib.import_module("narwhal3d.automation_tools")
http = importlib.import_module("narwhal3d.ai_transport")

LIBRARY: Path | None = None
DOC = "0123456789abcdef" * 2


def _default_library() -> Path | None:
    env = os.environ.get("NARWHAL_AUTOMATION_LIBRARY")
    if env and Path(env).is_file():
        return Path(env)
    names = {
        "win32": "narwhal_automation.dll",
        "linux": "libnarwhal_automation.so",
    }
    name = names.get(sys.platform)
    if not name:
        return None
    for candidate in (
        ROOT / "native/automation_core/target/debug" / name,
        ROOT / "native/automation_core/target/release" / name,
    ):
        if candidate.is_file():
            return candidate
    return None


class _Response:
    def __init__(self, raw: bytes):
        self.raw = raw
        self.closed = False

    def read(self, limit: int) -> bytes:
        return self.raw[:limit]

    def close(self) -> None:
        self.closed = True


def _openai_tool_payload(call_id: str, name: str, arguments: dict) -> dict:
    return {
        "choices": [
            {
                "message": {
                    "role": "assistant",
                    "content": None,
                    "tool_calls": [
                        {
                            "id": call_id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": json.dumps(arguments),
                            },
                        }
                    ],
                },
                "finish_reason": "tool_calls",
            }
        ],
        "usage": {"completion_tokens": 5},
    }


def _send(prepared, data: dict):
    response = _Response(json.dumps(data).encode("utf-8"))
    receipt = http.send_turn(
        prepared,
        {"TEST_KEY": "private-canary"},
        opener=lambda _request, timeout: response,
    )
    assert response.closed
    return receipt


def _asymmetric_4x4_points() -> list[list[list[float]]]:
    # Weight-2 interior point at (1, 1) = [2, 4, 6, 2] -> Cartesian (1, 2, 3)
    # Weight-1.5 interior point at (2, 2) = [9, 12, 3, 1.5] -> Cartesian (6, 8, 2)
    return [
        [[0.0, 0.0, 0.0, 1.0], [0.0, 3.0, 0.2, 1.0], [0.0, 7.0, 0.1, 1.0], [0.0, 11.0, 0.0, 1.0]],
        [[2.0, 0.0, 0.5, 1.0], [2.0, 4.0, 6.0, 2.0], [3.0, 7.5, 1.0, 1.0], [2.5, 11.5, 0.3, 1.0]],
        [[6.0, 0.5, 0.4, 1.0], [5.5, 3.5, 1.2, 1.0], [9.0, 12.0, 3.0, 1.5], [6.5, 12.0, 0.2, 1.0]],
        [[10.0, 0.0, 0.0, 1.0], [10.5, 4.0, 0.1, 1.0], [11.0, 8.5, 0.2, 1.0], [12.0, 12.5, 0.0, 1.0]],
    ]


def _clamped_bicubic_4_knots() -> list[float]:
    return [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]


def _interior_delta_request(*, preserve_boundary: bool = True) -> dict:
    return {
        "degree_u": 3,
        "degree_v": 3,
        "points": _asymmetric_4x4_points(),
        "knots_u": _clamped_bicubic_4_knots(),
        "knots_v": _clamped_bicubic_4_knots(),
        "deltas": [
            {"u": 1, "v": 1, "delta": [0.0, 0.0, 3.0]},
            {"u": 2, "v": 2, "delta": [1.0, -2.0, 4.0]},
        ],
        "preserve_boundary": preserve_boundary,
        "label": "Organic hull panel variation",
        "name": "Hull panel draft",
    }


def _fake_app():
    return types.SimpleNamespace(model=types.SimpleNamespace(file=None))


class OrganicControlNetTests(unittest.TestCase):
    def _library(self) -> Path:
        lib = LIBRARY or _default_library()
        if lib is None or not lib.is_file():
            self.skipTest("narwhal_automation library not built")
        return lib

    def _make_modeling_reader(self, lib: Path, scope_check=None):
        orig_init = ai.WorkflowSession.__init__

        def init_with_lib(session_self, state, doc_context, *, allow_reads=False, library_path=None):
            return orig_init(
                session_self,
                state,
                doc_context,
                allow_reads=allow_reads,
                library_path=lib if library_path is None else library_path,
            )

        with patch.object(ai.WorkflowSession, "__init__", init_with_lib):
            reader = ai_modeling.ModelingReader(
                _fake_app(), "test", DOC, scope_check or (lambda: None)
            )
        self.addCleanup(reader.close)
        return reader

    def test_rational_interior_delta_draft_matches_across_in_app_and_opted_in_mcp_consumers(self):
        lib = self._library()
        args = _interior_delta_request(preserve_boundary=True)
        original_points = copy.deepcopy(args["points"])
        original_knots = _clamped_bicubic_4_knots()

        # 1. In-app accepted-call consumer (WorkflowSession + ApplicationReader).
        state = ai.AssistantState(
            provider=ai.set_provider("openai_compatible", "fixture-model", credential_env="TEST_KEY")
        )
        with ai.WorkflowSession(state, DOC, allow_reads=True, library_path=lib) as session:
            prepared = session.prepare(DOC, user_text="Author an organic interior variation draft.")
            outcome = session.finish(
                _send(prepared, _openai_tool_payload("net_1", "narwhal_surface_net_variation", args)),
                DOC,
            )
            self.assertEqual(outcome["status"], "tool_calls")
            in_app_reader = automation_tools.ApplicationReader(_fake_app(), "test")
            in_app_result = session.read_tool_result(outcome["token"], "net_1", in_app_reader, DOC)
            self.assertFalse(in_app_result["is_error"], in_app_result)
            in_app_draft = in_app_result["output"]
            ack = session.record_results(outcome["token"], [in_app_result], DOC)
            self.assertEqual(ack["status"], "tool_results_recorded")

            # Submitting batch_draft via narwhal_model still requires normal modeling review.
            prep_model = session.prepare(DOC, continuation=True)
            model_outcome = session.finish(
                _send(
                    prep_model,
                    _openai_tool_payload("model_1", "narwhal_model", in_app_draft["batch_draft"]),
                ),
                DOC,
            )
            self.assertEqual(model_outcome["status"], "tool_calls")
            with self.assertRaisesRegex(ai.WorkflowUnavailable, "modeling_requires_review"):
                session.read_tool_result(model_outcome["token"], "model_1", in_app_reader, DOC)

        # 2. Opted-in MCP consumer (ModelingReader.read).
        scope_calls = 0

        def scope_check():
            nonlocal scope_calls
            scope_calls += 1

        reader = self._make_modeling_reader(lib, scope_check=scope_check)
        self.assertIn("narwhal.surface_net_variation", reader.modeling_tools)
        reader.validate("narwhal.surface_net_variation", args)
        mcp_draft = reader.read("narwhal.surface_net_variation", args)
        self.assertGreaterEqual(scope_calls, 2)

        # 3. Both consumers produce the identical draft and exact rational math.
        self.assertEqual(mcp_draft, in_app_draft)
        self.assertEqual(mcp_draft["status"], "surface_net_variation_draft")
        self.assertFalse(mcp_draft["applied"])
        self.assertTrue(mcp_draft["draft_only"])
        self.assertTrue(mcp_draft["requires_modeling_review"])
        self.assertFalse(mcp_draft["authority_carried"])
        self.assertEqual(mcp_draft["surface_topology"], "single_untrimmed_nurbs_surface")
        self.assertFalse(mcp_draft["mesh_vertices_altered"])
        self.assertTrue(mcp_draft["preserve_boundary"])
        self.assertTrue(mcp_draft["boundary_preserved"])
        self.assertTrue(mcp_draft["knots_preserved"])
        self.assertTrue(mcp_draft["weights_preserved"])
        self.assertEqual(
            mcp_draft["unmeasured_claims"],
            {
                "g2_continuity_verified": False,
                "airtight_verified": False,
                "aesthetic_improvement_claimed": False,
            },
        )

        action = mcp_draft["action"]
        self.assertEqual(action["op"], "nurbs_surface")
        self.assertEqual(action["knots_u"], original_knots)
        self.assertEqual(action["knots_v"], original_knots)
        pts = action["points"]
        # Weight 2: [2,4,6,2] + 2*[0,0,3] = [2,4,12,2] (Cartesian [1,2,6]).
        self.assertEqual(pts[1][1], [2.0, 4.0, 12.0, 2.0])
        # Weight 1.5: [9,12,3,1.5] + 1.5*[1,-2,4] = [10.5,9,9,1.5] (Cartesian [7,6,6]).
        self.assertEqual(pts[2][2], [10.5, 9.0, 9.0, 1.5])
        for u in range(4):
            for v in range(4):
                self.assertEqual(pts[u][v][3], original_points[u][v][3])
                if (u, v) not in ((1, 1), (2, 2)):
                    self.assertEqual(pts[u][v], original_points[u][v])

        # The produced batch_draft passes normal narwhal.model MCP validation.
        reader.validate("narwhal.model", {"request_id": "draft_model_1", "batch": mcp_draft["batch_draft"]})

    def test_metadata_only_readers_refuse_surface_net_variation(self):
        lib = self._library()
        args = _interior_delta_request(preserve_boundary=True)

        with self.assertRaises(automation_tools.ReadError) as exc:
            automation_tools.validate_arguments("narwhal.surface_net_variation", args)
        self.assertEqual(str(exc.exception), "tool_not_allowed")

        meta_reader = automation_tools.ApplicationReader(_fake_app(), "test")
        with self.assertRaises(automation_tools.ReadError) as exc:
            meta_reader.read("narwhal.surface_net_variation", args)
        self.assertEqual(str(exc.exception), "tool_not_allowed")

        state = ai.AssistantState(
            provider=ai.set_provider("openai_compatible", "fixture-model", credential_env="TEST_KEY")
        )
        with ai.WorkflowSession(state, DOC, allow_reads=False, library_path=lib) as session:
            prepared = session.prepare(DOC, user_text="Try variation without read authorization.")
            refused = session.finish(
                _send(prepared, _openai_tool_payload("no_reads", "narwhal_surface_net_variation", args)),
                DOC,
            )
            self.assertEqual(refused["status"], "failed")
            self.assertEqual(refused["code"], "tools_not_authorized")

    def test_opted_in_mcp_and_in_app_refuse_boundary_forbidden_and_stale_scope(self):
        lib = self._library()
        boundary_args = _interior_delta_request(preserve_boundary=True)
        boundary_args["deltas"] = [{"u": 0, "v": 1, "delta": [0.0, 0.0, 1.0]}]

        # In-app route returns recoverable error with applied=False.
        state = ai.AssistantState(
            provider=ai.set_provider("openai_compatible", "fixture-model", credential_env="TEST_KEY")
        )
        with ai.WorkflowSession(state, DOC, allow_reads=True, library_path=lib) as session:
            prepared = session.prepare(DOC, user_text="Try boundary edit.")
            outcome = session.finish(
                _send(prepared, _openai_tool_payload("bad_bnd", "narwhal_surface_net_variation", boundary_args)),
                DOC,
            )
            self.assertEqual(outcome["status"], "tool_calls")
            res = session.read_tool_result(
                outcome["token"],
                "bad_bnd",
                automation_tools.ApplicationReader(_fake_app(), "test"),
                DOC,
            )
            self.assertTrue(res["is_error"])
            self.assertEqual(res["output"]["code"], "boundary_edit_forbidden")
            self.assertFalse(res["output"]["applied"])

        # Opted-in MCP reader refuses boundary edits and forbidden fields.
        live = {"ok": True}

        def scope():
            if not live["ok"]:
                raise ValueError("modeling_session_closed")

        reader = self._make_modeling_reader(lib, scope_check=scope)
        for bad_extra in (
            {},
            {"trimmed": True},
            {"faces": 2},
            {"mesh_vertices": []},
            {"g2": True},
            {"airtight": True},
            {"auto_approve": True},
        ):
            candidate = copy.deepcopy(boundary_args if not bad_extra else _interior_delta_request())
            candidate.update(bad_extra)
            with self.assertRaises(automation_tools.ReadError) as exc:
                reader.validate("narwhal.surface_net_variation", candidate)
            self.assertEqual(str(exc.exception), "invalid_arguments")
            with self.assertRaises(automation_tools.ReadError) as exc:
                reader.read("narwhal.surface_net_variation", candidate)
            self.assertEqual(str(exc.exception), "invalid_arguments")

        # Stale scope refuses; closed reader refuses.
        live["ok"] = False
        with self.assertRaisesRegex(ValueError, "modeling_session_closed"):
            reader.read("narwhal.surface_net_variation", _interior_delta_request())
        live["ok"] = True
        reader.close()
        with self.assertRaises(automation_tools.ReadError) as exc:
            reader.read("narwhal.surface_net_variation", _interior_delta_request())
        self.assertEqual(str(exc.exception), "read_failed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path)
    args, remaining = parser.parse_known_args()
    LIBRARY = args.library.resolve() if args.library else None
    unittest.main(argv=[sys.argv[0], *remaining], verbosity=2)
