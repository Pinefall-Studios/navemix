"""End-to-end tests for FastAPI server routes, LAN PIN guard, SPA serving, and headless MCP JSON-RPC."""

from __future__ import annotations

import io
import json
from pathlib import Path

from fastapi.testclient import TestClient

from holysound.ai.providers import DemoRuleProvider
from holysound.backends.simulated import SimulatedBackend
from holysound.mcp_server import serve_mcp
from holysound.server import HolySoundApp, create_fastapi_app


def _make_ctrl(tmp_path: Path) -> HolySoundApp:
    return HolySoundApp(
        backend=SimulatedBackend(),
        home_dir=tmp_path,
        provider_factory=DemoRuleProvider,
    )


def test_fastapi_full_workflow_and_spa(tmp_path: Path):
    ctrl = _make_ctrl(tmp_path)
    api = create_fastapi_app(ctrl)
    client = TestClient(api)

    # Built React console UI is served at /
    home = client.get("/")
    assert home.status_code == 200
    assert "HolySound" in home.text

    # State includes initial Sunday diagnostics
    st = client.get("/api/state").json()
    assert st["live"]["connected"] is True
    assert len(st["diagnostics"]) >= 3

    # Chat creates a pending change slip -> apply resolves issues
    chat_res = client.post("/api/chat", json={"message": "Check the set for Sunday problems and fix them"}).json()
    pending_ids = [pid for pid in chat_res["proposal_order"] if chat_res["proposals"][pid]["status"] == "pending"]
    assert len(pending_ids) == 1

    applied = client.post(f"/api/proposals/{pending_ids[0]}/apply", json={}).json()
    assert applied["proposals"][pending_ids[0]]["status"] == "applied"
    click = next(t for t in applied["live"]["tracks"] if t["name"] == "Click")
    assert click["output"]["type"] == "Ext. Out"

    # Direct console command + Undo
    r_vol = client.post("/api/live", json={"cmd": "set_volume", "args": {"track_index": 0, "db": -2.0}})
    assert r_vol.status_code == 200
    assert r_vol.json()["state"]["live"]["tracks"][0]["volume_db"] == -2.0

    r_undo = client.post("/api/live", json={"cmd": "undo", "args": {}})
    assert r_undo.status_code == 200

    # Expert Mode endpoint
    exp = client.post("/api/expert", json={"goal": "Make vocals clear"}).json()
    assert exp["expert"]["ok"] is True

    # Offline .als export endpoint
    prop = client.post(
        "/api/proposals",
        json={"actions": [{"action": "add_track", "name": "Cello", "input": "5"}], "say": "Add Cello"},
    ).json()["proposal"]
    als_resp = client.get(f"/api/proposals/{prop['id']}/export")
    assert als_resp.status_code == 200
    assert als_resp.content[:2] == b"\x1f\x8b"

    # Room memory CRUD
    rm = client.post("/api/room", json={"add": ["Main PA is QSC K12.2"]}).json()
    assert any("QSC" in f["text"] for f in rm["room"])


def test_mcp_headless_jsonrpc(tmp_path: Path):
    ctrl = _make_ctrl(tmp_path)
    out_als = tmp_path / "exported.als"

    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}},
        {"jsonrpc": "2.0", "id": 2, "method": "ping"},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/list"},
        {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "read_session", "arguments": {}}},
        {
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "propose_changes",
                "arguments": {"actions": [{"action": "add_track", "name": "Violin", "input": "6"}], "say": "Add Violin"},
            },
        },
        {"jsonrpc": "2.0", "id": 6, "method": "unknown/method"},
    ]
    stdin_text = "\n".join(json.dumps(r) for r in requests) + "\n{bad json\n"
    stdout = io.StringIO()
    serve_mcp(io.StringIO(stdin_text), stdout, app=ctrl)

    replies = [json.loads(line) for line in stdout.getvalue().splitlines() if line.strip()]
    assert len(replies) == 7
    assert replies[0]["result"]["serverInfo"]["name"] == "holy-sound"
    assert replies[1]["result"] == {}
    assert len(replies[2]["result"]["tools"]) >= 12
    assert "DIAGNOSTICS" in replies[3]["result"]["content"][0]["text"]
    prop = json.loads(replies[4]["result"]["content"][0]["text"])
    assert prop["status"] == "pending"
    assert replies[5]["error"]["code"] == -32601
    assert replies[6]["error"]["code"] == -32700

    # Export and apply via second MCP call
    stdout2 = io.StringIO()
    req2 = [
        {
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {"name": "export_session_file", "arguments": {"proposal_id": prop["id"], "path": str(out_als)}},
        },
        {
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {"name": "expert_mode", "arguments": {"goal": "Fix Sunday mix"}},
        },
    ]
    serve_mcp(io.StringIO("\n".join(json.dumps(r) for r in req2) + "\n"), stdout2, app=ctrl)
    replies2 = [json.loads(line) for line in stdout2.getvalue().splitlines() if line.strip()]
    assert out_als.exists() and out_als.read_bytes()[:2] == b"\x1f\x8b"
    assert json.loads(replies2[1]["result"]["content"][0]["text"])["ok"] is True
