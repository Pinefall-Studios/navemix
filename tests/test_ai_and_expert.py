"""Tests for AI conversation guardrails (promise nudge, validation retry) and Expert Mode ownership enforcement."""

from __future__ import annotations

from pathlib import Path
from typing import Any

from holysound.actions import Executor
from holysound.ai.assistant import Conversation, build_session_notes
from holysound.ai.expert import crew_for_track, run_expert_mode
from holysound.ai.providers import LLMProvider, LLMReply, TokenUsage
from holysound.backends.simulated import SimulatedBackend
from holysound.storage import FolderMemory, ImportMemory, RoomMemory, SessionAuditLog, SongMixMemory


class ScriptedProvider(LLMProvider):
    name = "scripted"
    model = "test-model"

    def __init__(self, replies: list[LLMReply]) -> None:
        self._replies = list(replies)
        self.calls: list[dict[str, Any]] = []

    def create(self, *, system, tools, messages, on_event=None) -> LLMReply:
        self.calls.append({"system": system, "tools": [t["name"] for t in tools], "messages": list(messages)})
        if not self._replies:
            return LLMReply(stop_reason="end_turn", content=[{"type": "text", "text": "Done."}])
        return self._replies.pop(0)


def test_promise_without_proposal_triggers_automatic_nudge(tmp_path: Path):
    prov = ScriptedProvider(
        [
            # First reply promises a change in prose without calling propose_changes
            LLMReply(stop_reason="end_turn", content=[{"type": "text", "text": "I'll turn Lead Vocal up 3 dB right now."}]),
            # After nudge, model emits a proper propose_changes tool call
            LLMReply(
                stop_reason="tool_use",
                content=[
                    {"type": "text", "text": "Here's a +3 dB boost on Lead Vocal."},
                    {
                        "type": "tool_use",
                        "id": "call_1",
                        "name": "propose_changes",
                        "input": {"actions": [{"action": "set_volume", "track": "Lead Vocal", "by_db": 3.0}]},
                    },
                ],
                usage=TokenUsage(100, 40),
            ),
        ]
    )
    audit = SessionAuditLog(tmp_path / "sessions")
    conv = Conversation(lambda: prov, audit=audit)
    entry = conv.send("Turn up the lead vocal", build_session_notes(SimulatedBackend().snapshot()))

    assert entry.proposal_id is not None
    assert len(prov.calls) == 2
    assert len(conv.proposals[entry.proposal_id].steps) == 1
    assert any(ev["event"] == "proposal_created" for ev in audit.recent())


def test_invalid_proposal_retries_and_recovers():
    prov = ScriptedProvider(
        [
            # Invalid: neither db nor by_db provided
            LLMReply(
                stop_reason="tool_use",
                content=[
                    {
                        "type": "tool_use",
                        "id": "bad_1",
                        "name": "propose_changes",
                        "input": {"actions": [{"action": "set_volume", "track": "Lead Vocal"}]},
                    }
                ],
            ),
            # Fixed on retry
            LLMReply(
                stop_reason="tool_use",
                content=[
                    {
                        "type": "tool_use",
                        "id": "good_1",
                        "name": "propose_changes",
                        "input": {"actions": [{"action": "set_volume", "track": "Lead Vocal", "db": -3.0}]},
                    }
                ],
            ),
        ]
    )
    conv = Conversation(lambda: prov)
    entry = conv.send("Set lead vocal to -3 dB", build_session_notes(SimulatedBackend().snapshot()))
    assert entry.proposal_id is not None
    assert len(prov.calls) == 2


def test_expert_mode_enforces_lane_ownership_and_retries(tmp_path: Path):
    assert crew_for_track("Lead Vocal", "vocals") == "vocals"
    assert crew_for_track("Drums", "instruments") == "rhythm"
    assert crew_for_track("Acoustic", "instruments") == "band"
    assert crew_for_track("Click", "playback") == "playback"

    prov = ScriptedProvider(
        [
            # Round 1 Lead dispatches vocals only
            LLMReply(
                stop_reason="tool_use",
                content=[
                    {
                        "type": "tool_use",
                        "id": "lead_1",
                        "name": "brief_crew",
                        "input": {"done": False, "summary": "Lift vocals", "briefs": {"vocals": "Turn up Lead Vocal"}},
                    }
                ],
            ),
            # Vocals Tech tries to touch Drums (OUT OF LANE -> rejected in code!)
            LLMReply(
                stop_reason="tool_use",
                content=[
                    {
                        "type": "tool_use",
                        "id": "sp_bad",
                        "name": "hand_back",
                        "input": {
                            "note": "Touching drums",
                            "actions": [{"action": "set_volume", "track": "Drums", "db": -10.0}],
                        },
                    }
                ],
            ),
            # Vocals Tech retries cleanly on Lead Vocal only
            LLMReply(
                stop_reason="tool_use",
                content=[
                    {
                        "type": "tool_use",
                        "id": "sp_good",
                        "name": "hand_back",
                        "input": {
                            "note": "Lifted Lead Vocal",
                            "actions": [{"action": "set_volume", "track": "Lead Vocal", "db": -2.0}],
                        },
                    }
                ],
            ),
            # Round 2 Lead declares done
            LLMReply(
                stop_reason="tool_use",
                content=[
                    {
                        "type": "tool_use",
                        "id": "lead_2",
                        "name": "brief_crew",
                        "input": {"done": True, "summary": "All balanced", "briefs": {}},
                    }
                ],
            ),
        ]
    )

    backend = SimulatedBackend()
    room = RoomMemory(tmp_path / "room.json")
    folders = FolderMemory(tmp_path / "folders.json")
    mixes = SongMixMemory(tmp_path / "mixes.json")
    imports = ImportMemory(tmp_path / "imports.json")
    conv = Conversation(lambda: prov, room=room, imports=imports)
    ex = Executor(backend, folders=folders, mixes=mixes, imports=imports)

    res = run_expert_mode(
        conversation=conv,
        executor=ex,
        room=room,
        mixes=mixes,
        folders=folders,
        imports=imports,
        goal="Vocals on top",
    )
    assert res["ok"] is True
    assert res["applied"] == 1
    snap = backend.snapshot()
    # Drums untouched, Lead Vocal updated!
    assert next(t for t in snap.tracks if t.name == "Drums").volume_db == -4.0
    assert next(t for t in snap.tracks if t.name == "Lead Vocal").volume_db == -2.0
    labels = {cp.label for cp in mixes.list_checkpoints("Way Maker")}
    assert "Before expert mode" in labels and "After expert mode" in labels
