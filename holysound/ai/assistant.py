"""Conversational sound-tech assistant: <session> notes, streaming ReplyFeed, tool loop, and proposal guardrails."""

from __future__ import annotations

import copy
import re
import threading
import uuid
from pathlib import Path
from typing import Any, Callable

from pydantic import BaseModel, Field, ValidationError

from holysound.actions import Proposal
from holysound.ai.providers import LLMProvider, ProviderError, TokenUsage
from holysound.audio import analyze_song_stems
from holysound.eq import describe_eq, diagnose_eq, diagnose_session
from holysound.models import (
    ChatEntry,
    ProposalRecord,
    ProposalStepView,
    SessionSnapshot,
    format_pan,
)
from holysound.storage import ImportMemory, RoomMemory, SessionAuditLog, SongMixMemory

MAX_STEPS = 6
FIX_ATTEMPTS = 2

_PROMISE_RE = re.compile(
    r"\b(i['’]ll|i have |i['’]ve |turning |raising |lowering |routing |muting |setting |applying |moving |transposing )\b",
    re.I,
)

SYSTEM_PROMPT = """You are HolySound, a calm, practical church sound assistant built for untrained volunteers running Sunday audio.

## What to use for what
- Questions about the current rig -> answer directly from <session> notes in 1-3 short plain sentences.
- Make something louder/quieter -> propose_changes with set_volume (prefer by_db for "up/down a bit").
- Tone words ("muddy", "tinny", "harsh", "boxy", "thin", "boomy") -> propose_changes with set_eq.
  - Muddy/boomy: gentle cut 200-350 Hz (-2 to -3.5 dB) + appropriate low cut (vocals 90-120 Hz, acoustic 85-110 Hz, bass/drums 30-45 Hz).
  - Boxy/tin can: clear extreme EQ spikes with flat_first=true and apply a clean 2-4 band curve.
  - Harsh/piercing: gentle cut 2.5-4.5 kHz (-1.5 to -3 dB).
  - Buried vocal: +2 to +4 dB volume + low cut ~100 Hz + gentle presence lift ~3 kHz (+1.5 to +2.5 dB).
- Live mic has no sound -> check input routing, monitoring ("in"), and mute; propose set_monitoring="in" or set_input.
- Click or Guide in the room -> ALWAYS route Click and Guide to an external In-Ear output (Ext. Out), never Master.
- SMPTE / Timecode -> keep muted on Main speakers.
- Leave an instrument out of one song -> propose set_mute with song="<song name>".
- Importing stems -> NEVER create one track per stem. Use import_part onto canonical church part tracks (Click, Guide, Drums, Bass, Acoustic, Electric, Piano, Keys, Lead Vocal, BGVs, etc.).
- Reverb / Delay tweaks -> use set_send for how much reverb/delay a track gets, or set_effect_macro for decay, dry/wet, or dotted-eighth sync.
- Remember facts about the church (interface, inputs, in-ear channels) -> call remember.
- Inspect song arrangement/stems offline -> call listen_to_stems (silent, plays nothing).

## Rules
1. Speak in short, friendly, plain English. Never show JSON, internal IDs, or jargon ("shared effect", not "return track"; "Main speakers", not "Master bus").
2. NEVER claim you already changed the mix — every mix change must be proposed via propose_changes and approved when the volunteer presses Apply.
3. Ask at most ONE clarifying question if a critical detail (like which output feeds in-ears) is missing.
4. Keep EQ curves musical and gentle (boosts <= +4 dB, cuts >= -6 dB, at most 4 active bands).
5. Flag anything audible or destructive clearly in your short explanation.
"""


class RememberInput(BaseModel):
    facts: list[str] = Field(default_factory=list, max_length=20)
    forget: list[int] = Field(default_factory=list)


class ListenToStemsInput(BaseModel):
    song: str | None = Field(None, description="Song name in the open set")
    files: list[str] = Field(default_factory=list, max_length=64, description="Imported file IDs to inspect")


def _inline_schema(schema: dict[str, Any]) -> dict[str, Any]:
    """Inline JSON Schema $defs/$ref and normalize const->enum for broad model compatibility."""
    defs = copy.deepcopy(schema.get("$defs", {}))

    def walk(node: Any) -> Any:
        if isinstance(node, list):
            return [walk(x) for x in node]
        if not isinstance(node, dict):
            return node
        if "$ref" in node:
            ref = node["$ref"].split("/")[-1]
            target = copy.deepcopy(defs.get(ref, {}))
            merged = {**target, **{k: v for k, v in node.items() if k != "$ref"}}
            return walk(merged)
        out: dict[str, Any] = {}
        for k, v in node.items():
            if k in ("$defs", "discriminator", "title"):
                continue
            if k == "oneOf":
                out["anyOf"] = walk(v)
            else:
                out[k] = walk(v)
        if "const" in out and "enum" not in out:
            out["enum"] = [out["const"]]
        return out

    return walk(schema)


def assistant_tools() -> list[dict[str, Any]]:
    return [
        {
            "name": "propose_changes",
            "description": "Propose a batch of typed audio rig changes for the volunteer to review and Apply. Nothing runs until Apply is clicked.",
            "input_schema": _inline_schema(Proposal.model_json_schema()),
        },
        {
            "name": "remember",
            "description": "Save or forget permanent facts about this church's audio interface, mic inputs, and in-ear outputs.",
            "input_schema": _inline_schema(RememberInput.model_json_schema()),
        },
        {
            "name": "listen_to_stems",
            "description": "Silently inspect audio stem files (tempo, sections, when each part plays, likely lead vocal). Plays nothing in the room.",
            "input_schema": _inline_schema(ListenToStemsInput.model_json_schema()),
        },
    ]


def build_session_notes(
    snapshot: SessionSnapshot,
    *,
    room: RoomMemory | None = None,
    mixes: SongMixMemory | None = None,
    imports: ImportMemory | None = None,
) -> str:
    """Serialize live rig state + diagnostics into compact plain text for the LLM."""
    lines: list[str] = []
    if not snapshot.connected:
        lines.append(f"Rig status: DISCONNECTED ({snapshot.backend_error or 'Audio rig not running'}).")
    else:
        play_txt = "PLAYING" if snapshot.is_playing else "stopped"
        lines.append(
            f"Rig status: connected ({snapshot.backend}), {snapshot.tempo:.1f} BPM, "
            f"{snapshot.time_sig_num}/{snapshot.time_sig_den}, {play_txt}."
        )

    # Diagnostics banner (helps all models & Expert Mode spot real Sunday hazards immediately!)
    findings = diagnose_session(snapshot)
    if findings:
        lines.append("\nDIAGNOSTICS (issues detected automatically):")
        for f in findings:
            lines.append(f"  - [{f['severity'].upper()} {f['code']}] {f['track']}: {f['message']}")

    lines.append("\nTracks:")
    if not snapshot.tracks:
        lines.append("  (none yet)")
    for tr in snapshot.tracks:
        flags: list[str] = []
        if tr.mute:
            flags.append("MUTED")
        if tr.solo:
            flags.append("SOLO")
        if tr.record_arm:
            flags.append("ARMED")
        if tr.input.type == "Ext. In":
            flags.append(f"Monitor:{tr.monitoring}")
        if tr.keeps_key:
            flags.append("keeps-key")
        inp = f"{tr.input.type} {tr.input.channel}".strip()
        out = f"{tr.output.type} {tr.output.channel}".strip()
        devs = ", ".join(d.name + (f"({d.preset})" if d.preset else "") for d in tr.devices) or "none"
        sends_txt = ", ".join(
            f"{s.return_name}:{s.level_db:.1f}dB" for s in tr.sends if s.level_db > -69.0
        )
        eq_txt = describe_eq(tr.eq)
        eq_probs = diagnose_eq(tr.eq, tr.name)
        line = (
            f"  {tr.index + 1}. {tr.name} [{tr.folder}, {tr.color}] | In: {inp} -> Out: {out} | "
            f"Vol: {tr.volume_db:.1f} dB, Pan: {format_pan(tr.pan)}"
        )
        if flags:
            line += f" | {' '.join(flags)}"
        line += f" | Effects: {devs} | EQ: {eq_txt}"
        if sends_txt:
            line += f" | Sends: {sends_txt}"
        lines.append(line)
        if eq_probs:
            lines.append(f"     EQ PROBLEMS: {'; '.join(eq_probs)}")

    if snapshot.returns:
        lines.append("\nShared Effects (Returns):")
        for ret in snapshot.returns:
            devs = ", ".join(
                d.name + (f" {d.macros}" if d.macros else "") for d in ret.devices
            ) or "none"
            lines.append(
                f"  {ret.letter}. {ret.name} | Vol: {ret.volume_db:.1f} dB | Effects: {devs} | EQ: {describe_eq(ret.eq)}"
            )

    cur_mix_song = mixes.current_song if mixes else None
    lines.append(f"\nMixer currently focused on song: {cur_mix_song or 'All songs (shared)'}")
    lines.append("Songs (setlist):")
    if not snapshot.scenes:
        lines.append("  (no songs yet)")
    for sc in snapshot.scenes:
        tags: list[str] = []
        if sc.bpm:
            tags.append(f"{sc.bpm:.0f} BPM")
        if sc.key:
            tags.append(sc.key)
        if sc.transpose:
            tags.append(f"transposed {sc.transpose:+d}")
        if sc.is_playing:
            tags.append("PLAYING")
        if cur_mix_song and cur_mix_song.casefold() == sc.name.casefold():
            tags.append("MIXER ON THIS SONG")
        meta = f" ({', '.join(tags)})" if tags else ""
        lines.append(f"  {sc.index + 1}. {sc.name}{meta}")
        if mixes:
            cps = mixes.list_checkpoints(sc.name)
            if cps:
                lines.append("     Checkpoints: " + ", ".join(cp.label for cp in cps[:5]))

    lines.append("\nAvailable Outputs: Master; " + ", ".join(snapshot.available_outputs))
    if imports and imports.folders():
        f_txt = ", ".join(f"{k} ({v} files)" for k, v in imports.folders().items())
        lines.append(f"Imported folders: {f_txt}")
    if room:
        lines.append("\n" + room.notes())
    return "\n".join(lines)


class ReplyFeed:
    """Thread-safe pub/sub event log for SSE streaming of assistant turns & Expert Mode."""

    def __init__(self) -> None:
        self._cond = threading.Condition()
        self._events: list[dict[str, Any]] = []
        self._turn_id = 0
        self.busy = False

    def start_turn(self) -> int:
        with self._cond:
            self._turn_id += 1
            self._events = [{"type": "start", "turn": self._turn_id}]
            self.busy = True
            self._cond.notify_all()
            return self._turn_id

    def publish(self, event_type: str, data: Any = None) -> None:
        with self._cond:
            self._events.append({"type": event_type, "data": data, "turn": self._turn_id})
            self._cond.notify_all()

    def end_turn(self) -> None:
        with self._cond:
            self.busy = False
            self._events.append({"type": "end", "turn": self._turn_id})
            self._cond.notify_all()

    def snapshot_cursor(self) -> tuple[int, int]:
        with self._cond:
            return self._turn_id, len(self._events)

    def wait_next(self, turn: int, idx: int, timeout: float = 15.0) -> tuple[int, int, list[dict[str, Any]]]:
        with self._cond:
            if turn != self._turn_id:
                return self._turn_id, len(self._events), list(self._events)
            if idx < len(self._events):
                return self._turn_id, len(self._events), list(self._events[idx:])
            self._cond.wait(timeout=timeout)
            if turn != self._turn_id:
                return self._turn_id, len(self._events), list(self._events)
            return self._turn_id, len(self._events), list(self._events[idx:])


class Conversation:
    """Orchestrates chat turns, tool execution, proposal lifecycle, and audit logging."""

    def __init__(
        self,
        provider_factory: Callable[[], LLMProvider],
        *,
        room: RoomMemory | None = None,
        imports: ImportMemory | None = None,
        audit: SessionAuditLog | None = None,
        resolve_song_stems: Callable[[str], list[tuple[str, Path]]] | None = None,
    ) -> None:
        self._provider_factory = provider_factory
        self._provider: LLMProvider | None = None
        self.setup_error: str | None = None
        self.room = room
        self.imports = imports
        self.audit = audit
        self.resolve_song_stems = resolve_song_stems

        self._lock = threading.Lock()
        self.feed = ReplyFeed()
        self._messages: list[dict[str, Any]] = []
        self.transcript: list[ChatEntry] = []
        self.proposals: dict[str, ProposalRecord] = {}
        self.proposal_order: list[str] = []
        self._open_tool_use: tuple[str, str] | None = None  # (tool_use_id, proposal_id)
        self.usage = TokenUsage()

    def provider(self) -> LLMProvider:
        if self._provider is None:
            self._provider = self._provider_factory()
        return self._provider

    def ai_info(self) -> dict[str, Any]:
        try:
            p = self.provider()
            return p.info()
        except ProviderError as exc:
            self.setup_error = str(exc)
            return {"provider": "error", "model": "", "ready": False, "error": str(exc)}

    def reset(self) -> None:
        with self._lock:
            self._messages.clear()
            self.transcript.clear()
            self.proposals.clear()
            self.proposal_order.clear()
            self._open_tool_use = None
            self.usage = TokenUsage()

    def _supersede_pending(self) -> None:
        for pid in self.proposal_order:
            p = self.proposals[pid]
            if p.status == "pending":
                p.status = "superseded"

    def create_proposal(
        self,
        actions_raw: list[dict[str, Any]],
        *,
        summary: str = "",
        agent: str | None = None,
        supersede_previous: bool = True,
    ) -> ProposalRecord:
        validated = Proposal.model_validate({"actions": actions_raw})
        if supersede_previous:
            self._supersede_pending()
        pid = uuid.uuid4().hex[:10]
        steps: list[ProposalStepView] = []
        exportable = False
        for i, act in enumerate(validated.actions):
            if act.action == "add_track":
                exportable = True
            steps.append(
                ProposalStepView(
                    index=i,
                    action=act.action,
                    text=act.describe(),
                    risk=act.risk(),
                    destructive=act.destructive,
                    audible=act.is_audible(),
                )
            )
        if not summary:
            n = len(steps)
            summary = steps[0].text if n == 1 else f"Ready to apply {n} changes to your session."
        rec = ProposalRecord(
            id=pid,
            status="pending",
            agent=agent,
            summary=summary,
            actions=[a.model_dump() for a in validated.actions],
            steps=steps,
            exportable=exportable,
        )
        self.proposals[pid] = rec
        self.proposal_order.append(pid)
        return rec

    def add_expert_entry(self, agent: str, text: str, proposal_id: str | None = None) -> ChatEntry:
        entry = ChatEntry(
            id=uuid.uuid4().hex[:10],
            role="expert",
            agent=agent,
            text=text,
            proposal_id=proposal_id,
        )
        self.transcript.append(entry)
        self.feed.publish("crew", {"agent": agent, "text": text, "proposal_id": proposal_id})
        return entry

    def record_outcome(self, proposal_id: str, status: str, results: list[dict[str, Any]] | None = None) -> None:
        rec = self.proposals.get(proposal_id)
        if rec is None:
            return
        rec.status = status  # type: ignore[assignment]
        if results:
            for i, res in enumerate(results):
                if i < len(rec.steps):
                    rec.steps[i].status = "check" if res.get("partial") else ("done" if res.get("ok") else "failed")
                    rec.steps[i].result_text = res.get("text")
                    rec.steps[i].detail = res.get("detail")
        if self.audit:
            self.audit.log("proposal_outcome", {"proposal_id": proposal_id, "status": status, "results": results})

    def _flush_open_tool_result(self) -> None:
        if self._open_tool_use is None:
            return
        tool_use_id, pid = self._open_tool_use
        self._open_tool_use = None
        rec = self.proposals.get(pid)
        if rec is None:
            body = "Proposal was dismissed."
        elif rec.status == "applied":
            lines = []
            for st in rec.steps:
                mark = "✓" if st.status in ("done", "check") else "✗"
                lines.append(f"{mark} {st.result_text or st.text}")
                if st.detail:
                    lines.append(st.detail)
            body = "Applied results:\n" + "\n".join(lines)
        elif rec.status == "exported":
            body = "Volunteer downloaded this proposal as an Ableton .als file."
        elif rec.status == "dismissed":
            body = "Volunteer chose Not Now (dismissed the proposal)."
        else:
            body = f"Proposal status: {rec.status}."
        self._messages.append(
            {
                "role": "user",
                "content": [{"type": "tool_result", "tool_use_id": tool_use_id, "content": body}],
            }
        )

    def send(self, user_text: str, session_notes: str, *, attachment: str | None = None, display_text: str | None = None) -> ChatEntry:
        if not self._lock.acquire(blocking=False):
            raise ProviderError("HolySound is still working on your last message. Please wait a second.")

        self.feed.start_turn()
        saved_msg_len = len(self._messages)
        saved_tr_len = len(self.transcript)
        try:
            self._supersede_pending()
            self._flush_open_tool_result()

            shown = display_text or user_text
            self.transcript.append(ChatEntry(id=uuid.uuid4().hex[:10], role="user", text=shown))

            prompt_body = f"<session>\n{session_notes}\n</session>\n\nThe volunteer says:\n{user_text}"
            if attachment:
                prompt_body += f"\n\n<attachment>\n{attachment}\n</attachment>"
            self._messages.append({"role": "user", "content": prompt_body})
            if self.audit:
                self.audit.log("user_message", {"text": shown, "has_attachment": bool(attachment)})

            entry = self._run_loop()
            return entry
        except Exception:
            del self._messages[saved_msg_len:]
            del self.transcript[saved_tr_len:]
            raise
        finally:
            self.feed.end_turn()
            self._lock.release()

    def follow_up(self, session_notes: str, body: str) -> ChatEntry:
        if not self._lock.acquire(blocking=False):
            raise ProviderError("Assistant is busy.")
        self.feed.start_turn()
        try:
            self._flush_open_tool_result()
            self._messages.append(
                {
                    "role": "user",
                    "content": f"<session>\n{session_notes}\n</session>\n\n(Automatic follow-up: {body})",
                }
            )
            return self._run_loop(allow_promise_nudge=False)
        finally:
            self.feed.end_turn()
            self._lock.release()

    def _run_loop(self, *, allow_promise_nudge: bool = True) -> ChatEntry:
        prov = self.provider()
        tools = assistant_tools()
        fix_tries = 0
        nudged = False

        for _step in range(MAX_STEPS):
            reply = prov.create(
                system=SYSTEM_PROMPT,
                tools=tools,
                messages=self._messages,
                on_event=self.feed.publish,
            )
            self.usage.input_tokens += reply.usage.input_tokens
            self.usage.output_tokens += reply.usage.output_tokens
            self.usage.cache_read_tokens += reply.usage.cache_read_tokens
            self.feed.publish(
                "usage",
                {"input": self.usage.input_tokens, "output": self.usage.output_tokens},
            )

            if reply.stop_reason == "refusal":
                entry = ChatEntry(
                    id=uuid.uuid4().hex[:10],
                    role="assistant",
                    text="Sorry, I couldn't process that request. Try phrasing it as a sound setup change.",
                )
                self.transcript.append(entry)
                return entry

            self._messages.append({"role": "assistant", "content": reply.content})

            texts = [b["text"] for b in reply.content if b.get("type") == "text" and b.get("text")]
            thinks = [b["thinking"] for b in reply.content if b.get("type") == "thinking" and b.get("thinking")]
            tool_uses = [b for b in reply.content if b.get("type") == "tool_use"]
            joined_text = "\n\n".join(texts).strip()
            joined_think = "\n".join(thinks).strip() or None

            if not tool_uses:
                # Nudge smaller models if they promised a mix change in prose without calling propose_changes
                if (
                    allow_promise_nudge
                    and not nudged
                    and (not joined_text or (_PROMISE_RE.search(joined_text) and not joined_text.endswith("?")))
                ):
                    nudged = True
                    self._messages.append(
                        {
                            "role": "user",
                            "content": "You described making a change without calling propose_changes. Please call propose_changes with the exact actions now so the volunteer gets an Apply button.",
                        }
                    )
                    self.feed.publish("step", "Re-checking proposal...")
                    continue

                entry = ChatEntry(
                    id=uuid.uuid4().hex[:10],
                    role="assistant",
                    text=joined_text or "How can I help with Sunday's mix?",
                    thinking=joined_think,
                )
                self.transcript.append(entry)
                if self.audit:
                    self.audit.log("assistant_reply", {"text": entry.text})
                return entry

            # Handle tool calls
            immediate_results: list[dict[str, Any]] = []
            proposed_record: ProposalRecord | None = None
            proposed_tool_id: str | None = None

            for tu in tool_uses:
                tname = tu.get("name", "")
                tid = tu.get("id", f"t_{uuid.uuid4().hex[:8]}")
                tinp = tu.get("input")

                if not isinstance(tinp, dict) or "__raw__" in tinp:
                    immediate_results.append(
                        {
                            "type": "tool_result",
                            "tool_use_id": tid,
                            "is_error": True,
                            "content": "Your tool call JSON was malformed. Please resend a valid JSON object.",
                        }
                    )
                    continue

                if tname == "propose_changes":
                    if proposed_record is not None:
                        immediate_results.append(
                            {
                                "type": "tool_result",
                                "tool_use_id": tid,
                                "is_error": True,
                                "content": "Only one propose_changes call per reply is allowed.",
                            }
                        )
                        continue
                    try:
                        raw_acts = tinp.get("actions")
                        if not isinstance(raw_acts, list):
                            raise ValueError("'actions' must be a non-empty list.")
                        proposed_record = self.create_proposal(raw_acts, summary=joined_text)
                        proposed_tool_id = tid
                    except (ValidationError, ValueError) as exc:
                        fix_tries += 1
                        if fix_tries > FIX_ATTEMPTS:
                            entry = ChatEntry(
                                id=uuid.uuid4().hex[:10],
                                role="assistant",
                                text="I had trouble formatting those changes cleanly. Could you rephrase what you'd like adjusted?",
                            )
                            self.transcript.append(entry)
                            return entry
                        immediate_results.append(
                            {
                                "type": "tool_result",
                                "tool_use_id": tid,
                                "is_error": True,
                                "content": f"Proposal validation failed: {exc}. Fix the schema and call propose_changes again.",
                            }
                        )

                elif tname == "remember":
                    res_text = self._handle_remember(tinp)
                    immediate_results.append({"type": "tool_result", "tool_use_id": tid, "content": res_text})

                elif tname == "listen_to_stems":
                    res_text = self._handle_listen_stems(tinp)
                    immediate_results.append({"type": "tool_result", "tool_use_id": tid, "content": res_text})

                else:
                    immediate_results.append(
                        {
                            "type": "tool_result",
                            "tool_use_id": tid,
                            "is_error": True,
                            "content": f"Unknown tool '{tname}'.",
                        }
                    )

            if proposed_record is not None and proposed_tool_id is not None:
                if immediate_results:
                    self._messages.append({"role": "user", "content": immediate_results})
                self._open_tool_use = (proposed_tool_id, proposed_record.id)
                entry = ChatEntry(
                    id=uuid.uuid4().hex[:10],
                    role="assistant",
                    text=joined_text or proposed_record.summary,
                    thinking=joined_think,
                    proposal_id=proposed_record.id,
                )
                self.transcript.append(entry)
                if self.audit:
                    self.audit.log(
                        "proposal_created",
                        {"proposal_id": proposed_record.id, "steps": [s.text for s in proposed_record.steps]},
                    )
                return entry

            self._messages.append({"role": "user", "content": immediate_results})
            self.feed.publish("step", "Continuing...")

        entry = ChatEntry(
            id=uuid.uuid4().hex[:10],
            role="assistant",
            text="I hit my step limit before finishing. Let me know which specific change you want to make first.",
        )
        self.transcript.append(entry)
        return entry

    def _handle_remember(self, inp: dict[str, Any]) -> str:
        if self.room is None:
            return "Room memory isn't available."
        try:
            parsed = RememberInput.model_validate(inp)
        except ValidationError as exc:
            return f"Invalid remember input: {exc}"
        removed = self.room.remove(parsed.forget) if parsed.forget else []
        added = self.room.add(parsed.facts) if parsed.facts else []
        notes: list[str] = []
        if added:
            notes.append("Saved: " + "; ".join(f.text for f in added))
        if removed:
            notes.append("Forgot: " + "; ".join(f.text for f in removed))
        msg = " ".join(notes) or "Nothing new to save."
        self.transcript.append(ChatEntry(id=uuid.uuid4().hex[:10], role="note", text=msg))
        return msg

    def _handle_listen_stems(self, inp: dict[str, Any]) -> str:
        try:
            parsed = ListenToStemsInput.model_validate(inp)
        except ValidationError as exc:
            return f"Invalid listen_to_stems input: {exc}"
        stems: list[tuple[str, Path]] = []
        if parsed.song and self.resolve_song_stems:
            stems.extend(self.resolve_song_stems(parsed.song))
        if parsed.files and self.imports:
            all_files = self.imports.files()
            for q in parsed.files:
                direct = self.imports.resolve(q)
                if direct and direct.exists():
                    stems.append((Path(q).stem, direct))
                else:
                    ql = q.casefold()
                    for fid, fpath in all_files.items():
                        if fid.casefold().startswith(ql):
                            p = Path(fpath)
                            if p.exists():
                                stems.append((p.stem, p))
        report = analyze_song_stems(stems)
        label = parsed.song or (parsed.files[0] if parsed.files else "stems")
        self.transcript.append(
            ChatEntry(id=uuid.uuid4().hex[:10], role="heard", text=f"Listened offline to {label} ({len(stems)} stems).")
        )
        return report
