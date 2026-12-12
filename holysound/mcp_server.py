"""Zero-dependency stdio JSON-RPC 2.0 MCP server for HolySound (headless or proxying to HTTP server)."""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path
from typing import Any, TextIO

import httpx

from holysound.actions import Proposal
from holysound.ai.assistant import _inline_schema
from holysound.server import HolySoundApp

SUPPORTED_VERSIONS = ("2025-06-18", "2025-03-26", "2024-11-05")

MCP_INSTRUCTIONS = (
    "HolySound controls a church Sunday audio rig (Simulated Rig, Ableton Live 12, or X32 OSC). "
    "Always call read_session first to inspect tracks, routing, EQ, and automated Sunday diagnostics. "
    "Speak in plain intent only: propose changes with propose_changes, then apply with apply_changes once confirmed."
)


def mcp_tool_definitions() -> list[dict[str, Any]]:
    proposal_schema = _inline_schema(Proposal.model_json_schema())
    return [
        {
            "name": "read_session",
            "description": "Read the full plain-text session notes including tracks, routing, EQ curves, songs, Room Memory, and automated Sunday diagnostics.",
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "read_state",
            "description": "Read the full structured JSON state of the audio rig, diagnostics, and proposals.",
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "propose_changes",
            "description": "Validate and queue a batch of intent-only rig actions as a pending Change Slip. Nothing runs until apply_changes is called.",
            "inputSchema": {
                "type": "object",
                "required": ["actions"],
                "properties": {
                    "actions": proposal_schema["properties"]["actions"],
                    "say": {"type": "string", "description": "Short plain-English summary for the volunteer."},
                },
            },
        },
        {
            "name": "apply_changes",
            "description": "Execute a pending proposal by ID against the active audio rig.",
            "inputSchema": {"type": "object", "required": ["proposal_id"], "properties": {"proposal_id": {"type": "string"}}},
        },
        {
            "name": "dismiss_changes",
            "description": "Dismiss a pending proposal without applying it.",
            "inputSchema": {"type": "object", "required": ["proposal_id"], "properties": {"proposal_id": {"type": "string"}}},
        },
        {
            "name": "ask_assistant",
            "description": "Send a plain-English request to HolySound's built-in assistant and receive its reply and any proposed Change Slip.",
            "inputSchema": {"type": "object", "required": ["message"], "properties": {"message": {"type": "string"}}},
        },
        {
            "name": "expert_mode",
            "description": "Run HolySound's autonomous Lead Engineer + 4-specialist mixing crew with Before/After checkpoints.",
            "inputSchema": {"type": "object", "properties": {"goal": {"type": "string"}}},
        },
        {
            "name": "browse_folders",
            "description": "Browse folders inside the user's home directory or /Volumes to locate stem folders.",
            "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}},
        },
        {
            "name": "import_folder",
            "description": "Scan and analyze a folder of audio stems (loudness, BPM, key, part-track plan, vendor .als).",
            "inputSchema": {
                "type": "object",
                "required": ["folder"],
                "properties": {
                    "folder": {"type": "string"},
                    "note": {"type": "string"},
                    "report_only": {"type": "boolean"},
                },
            },
        },
        {
            "name": "mixer_command",
            "description": "Run one direct console command (play, stop, next_scene, set_volume, set_mute, set_monitoring, transpose_song, undo).",
            "inputSchema": {
                "type": "object",
                "required": ["cmd"],
                "properties": {
                    "cmd": {"type": "string"},
                    "args": {"type": "object"},
                },
            },
        },
        {
            "name": "song_mix",
            "description": "Switch per-song mix focus or manage mix checkpoints (op: pick | checkpoint | restore | delete).",
            "inputSchema": {
                "type": "object",
                "required": ["op"],
                "properties": {
                    "op": {"type": "string"},
                    "song": {"type": "string"},
                    "label": {"type": "string"},
                    "checkpoint_id": {"type": "string"},
                },
            },
        },
        {
            "name": "remember",
            "description": "Add or forget permanent Room Memory facts about the church's audio gear and routing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "add": {"type": "array", "items": {"type": "string"}},
                    "remove": {"type": "array", "items": {"type": "integer"}},
                },
            },
        },
        {
            "name": "export_session_file",
            "description": "Export a proposal's AddTrack actions into an offline Ableton Live 12 .als file at path.",
            "inputSchema": {
                "type": "object",
                "required": ["proposal_id", "path"],
                "properties": {
                    "proposal_id": {"type": "string"},
                    "path": {"type": "string"},
                },
            },
        },
        {
            "name": "reset_conversation",
            "description": "Clear chat history while keeping the rig state and Room Memory intact.",
            "inputSchema": {"type": "object", "properties": {}},
        },
    ]


class _LocalAdapter:
    def __init__(self, app: HolySoundApp) -> None:
        self.app = app

    def call_tool(self, name: str, args: dict[str, Any]) -> str:
        if name == "read_session":
            return self.app.session_notes()
        if name == "read_state":
            return json.dumps(self.app.state_payload(), indent=2)
        if name == "propose_changes":
            res = self.app.propose_direct(args["actions"], args.get("say", ""))
            return json.dumps(res["proposal"], indent=2)
        if name == "apply_changes":
            pid = args["proposal_id"]
            st = self.app.apply_proposal(pid)
            return json.dumps(st["proposals"].get(pid, {}), indent=2)
        if name == "dismiss_changes":
            pid = args["proposal_id"]
            self.app.dismiss_proposal(pid)
            return f"Dismissed proposal {pid}."
        if name == "ask_assistant":
            st = self.app.chat(args["message"])
            last = st["chat"][-1] if st["chat"] else {}
            prop = st["proposals"].get(last.get("proposal_id")) if last.get("proposal_id") else None
            return json.dumps({"reply": last, "proposal": prop}, indent=2)
        if name == "expert_mode":
            res = self.app.run_expert(args.get("goal", ""))
            return json.dumps(res["expert"], indent=2)
        if name == "browse_folders":
            from holysound.audio import browse_folder
            return json.dumps(browse_folder(args.get("path")), indent=2)
        if name == "import_folder":
            res = self.app.import_folder(args["folder"], args.get("note", ""), report_only=bool(args.get("report_only", True)))
            return res["analysis"]["report"]
        if name == "mixer_command":
            res = self.app.direct_command(args["cmd"], args.get("args") or {})
            return json.dumps(res["result"], indent=2)
        if name == "song_mix":
            op = args["op"]
            if op == "pick":
                self.app.pick_song_mix(args.get("song"))
            elif op == "checkpoint":
                self.app.save_checkpoint(args["song"], args["label"])
            elif op == "restore":
                self.app.restore_checkpoint(args["song"], args["checkpoint_id"])
            elif op == "delete":
                self.app.mixes.delete_checkpoint(args["song"], args["checkpoint_id"])
            else:
                raise ValueError(f"Unknown song_mix op: {op}")
            return json.dumps(self.app.state_payload()["song_mix"], indent=2)
        if name == "remember":
            if args.get("remove"):
                self.app.room.remove([int(i) for i in args["remove"]])
            if args.get("add"):
                self.app.room.add([str(t) for t in args["add"]])
            return self.app.room.notes()
        if name == "export_session_file":
            als_bytes, notes = self.app.export_proposal(args["proposal_id"])
            out_path = Path(args["path"]).expanduser().resolve()
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_bytes(als_bytes)
            return json.dumps({"written": str(out_path), "bytes": len(als_bytes), "notes": notes}, indent=2)
        if name == "reset_conversation":
            self.app.conversation.reset()
            return "Conversation cleared."
        raise ValueError(f"Unknown tool: {name}")


class _HttpAdapter:
    def __init__(self, base_url: str) -> None:
        self.base_url = base_url.rstrip("/")

    def call_tool(self, name: str, args: dict[str, Any]) -> str:
        with httpx.Client(base_url=self.base_url, timeout=300.0) as client:
            if name == "read_session":
                r = client.get("/api/notes")
                r.raise_for_status()
                return r.json()["notes"]
            if name == "read_state":
                r = client.get("/api/state")
                r.raise_for_status()
                return json.dumps(r.json(), indent=2)
            if name == "propose_changes":
                r = client.post("/api/proposals", json=args)
                r.raise_for_status()
                return json.dumps(r.json()["proposal"], indent=2)
            if name == "apply_changes":
                r = client.post(f"/api/proposals/{args['proposal_id']}/apply", json={})
                r.raise_for_status()
                return json.dumps(r.json()["proposals"].get(args["proposal_id"], {}), indent=2)
            if name == "dismiss_changes":
                r = client.post(f"/api/proposals/{args['proposal_id']}/dismiss", json={})
                r.raise_for_status()
                return f"Dismissed {args['proposal_id']}."
            if name == "ask_assistant":
                r = client.post("/api/chat", json={"message": args["message"]})
                r.raise_for_status()
                st = r.json()
                return json.dumps(st["chat"][-1] if st["chat"] else {}, indent=2)
            if name == "expert_mode":
                r = client.post("/api/expert", json={"goal": args.get("goal", "")})
                r.raise_for_status()
                return json.dumps(r.json()["expert"], indent=2)
            if name == "mixer_command":
                r = client.post("/api/live", json={"cmd": args["cmd"], "args": args.get("args") or {}})
                r.raise_for_status()
                return json.dumps(r.json()["result"], indent=2)
            if name == "remember":
                r = client.post("/api/room", json={"add": args.get("add") or [], "remove": args.get("remove") or []})
                r.raise_for_status()
                return json.dumps(r.json()["room"], indent=2)
            raise ValueError(f"Tool '{name}' is not supported over HTTP proxy yet.")


def serve_mcp(
    stdin: TextIO = sys.stdin,
    stdout: TextIO = sys.stdout,
    *,
    app: HolySoundApp | None = None,
    url: str | None = None,
) -> None:
    """Run newline-delimited JSON-RPC 2.0 MCP server loop on stdin/stdout."""
    proxy_url = url or os.environ.get("HOLYSOUND_URL")
    adapter: _LocalAdapter | _HttpAdapter = _HttpAdapter(proxy_url) if proxy_url else _LocalAdapter(app or HolySoundApp())
    tools = mcp_tool_definitions()

    def write(obj: dict[str, Any]) -> None:
        stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
        stdout.flush()

    for raw in stdin:
        line = raw.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError as exc:
            write({"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": f"Parse error: {exc}"}})
            continue

        req_id = msg.get("id")
        method = msg.get("method", "")
        params = msg.get("params") or {}

        # Notifications have no id and expect no reply
        if req_id is None and method.startswith("notifications/"):
            continue

        if method == "initialize":
            req_ver = params.get("protocolVersion")
            ver = req_ver if req_ver in SUPPORTED_VERSIONS else SUPPORTED_VERSIONS[0]
            write(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": ver,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "holy-sound", "version": "0.1.0"},
                        "instructions": MCP_INSTRUCTIONS,
                    },
                }
            )
        elif method == "ping":
            write({"jsonrpc": "2.0", "id": req_id, "result": {}})
        elif method == "tools/list":
            write({"jsonrpc": "2.0", "id": req_id, "result": {"tools": tools}})
        elif method == "tools/call":
            tname = params.get("name", "")
            targs = params.get("arguments") or {}
            try:
                text = adapter.call_tool(tname, targs)
                write(
                    {
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {"content": [{"type": "text", "text": text}], "isError": False},
                    }
                )
            except Exception as exc:
                write(
                    {
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {"content": [{"type": "text", "text": str(exc)}], "isError": True},
                    }
                )
        else:
            write(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {"code": -32601, "message": f"Method not found: {method}"},
                }
            )
