"""Multi-agent Expert Mode: Lead Engineer + 4 parallel specialist techs with code-enforced lane ownership."""

from __future__ import annotations

import concurrent.futures
from typing import Any, Callable

from pydantic import BaseModel, Field, ValidationError

from holysound.actions import Executor, Proposal, run_actions
from holysound.ai.assistant import Conversation, _inline_schema, build_session_notes
from holysound.ai.providers import LLMProvider, ProviderError
from holysound.models import SessionSnapshot
from holysound.parts import part_for
from holysound.storage import FolderMemory, ImportMemory, RoomMemory, SessionAuditLog, SongMixMemory

MAX_ROUNDS = 3
FIX_ATTEMPTS = 2

CREW_ORDER = ("vocals", "rhythm", "band", "playback")
CREW_LABELS: dict[str, str] = {
    "vocals": "Vocals Tech",
    "rhythm": "Rhythm Tech",
    "band": "Band Tech",
    "playback": "Playback Tech",
}

ALLOWED_EXPERT_ACTIONS: set[str] = {
    "set_volume",
    "set_pan",
    "set_mute",
    "set_send",
    "set_eq",
    "set_output",
    "set_monitoring",
    "set_effect_macro",
}

_RHYTHM_PARTS = {"Drums", "Perc", "Bass", "Synth Bass"}
_VOCAL_PARTS = {"Lead Vocal", "BGVs", "Choir"}
_PLAYBACK_PARTS = {"Click", "Guide", "SMPTE", "Loops", "FX", "Crowd"}


class BriefCrewInput(BaseModel):
    done: bool = False
    summary: str = Field(..., min_length=1)
    briefs: dict[str, str] = Field(
        default_factory=dict,
        description="Optional brief per specialist key: 'vocals', 'rhythm', 'band', 'playback'",
    )


class HandBackInput(BaseModel):
    note: str = Field(..., min_length=1)
    actions: list[dict[str, Any]] = Field(default_factory=list, max_length=40)


def crew_for_track(name: str, folder: str) -> str:
    """Deterministic lane ownership enforced in code, not just prompt."""
    if folder == "vocals":
        return "vocals"
    if folder == "playback":
        return "playback"
    p = part_for(name)
    if p in _VOCAL_PARTS:
        return "vocals"
    if p in _RHYTHM_PARTS:
        return "rhythm"
    if p in _PLAYBACK_PARTS:
        return "playback"
    if folder == "instruments":
        return "band"
    return "playback"


def build_roster(snapshot: SessionSnapshot) -> dict[str, list[str]]:
    roster: dict[str, list[str]] = {k: [] for k in CREW_ORDER}
    for tr in snapshot.tracks:
        roster[crew_for_track(tr.name, tr.folder)].append(tr.name)
    for ret in snapshot.returns:
        roster["playback"].append(ret.name)
    return roster


def _lead_tools() -> list[dict[str, Any]]:
    return [
        {
            "name": "brief_crew",
            "description": "Report whether the mix is ready (done=true) or dispatch briefs to the specialist techs that have work.",
            "input_schema": _inline_schema(BriefCrewInput.model_json_schema()),
        }
    ]


def _specialist_tools() -> list[dict[str, Any]]:
    return [
        {
            "name": "hand_back",
            "description": "Return your short summary note and safe mix/EQ/routing actions on YOUR OWN assigned tracks only.",
            "input_schema": _inline_schema(HandBackInput.model_json_schema()),
        }
    ]


def _validate_specialist_actions(
    actions_raw: list[dict[str, Any]],
    owned_names: set[str],
    crew_label: str,
) -> tuple[list[dict[str, Any]], str | None]:
    if not actions_raw:
        return [], None
    owned_cf = {n.casefold() for n in owned_names}
    for act in actions_raw:
        if not isinstance(act, dict):
            return [], "Every action must be a JSON object."
        kind = act.get("action")
        if kind not in ALLOWED_EXPERT_ACTIONS:
            return [], f"Expert mode only allows {sorted(ALLOWED_EXPERT_ACTIONS)}, not '{kind}'."
        target = str(act.get("track", "")).strip()
        if target.casefold() not in owned_cf:
            return [], (
                f'{crew_label} may only edit its own tracks ({", ".join(sorted(owned_names)) or "none"}), '
                f'not "{target}".'
            )
    try:
        Proposal.model_validate({"actions": actions_raw})
    except ValidationError as exc:
        return [], f"Action schema error: {exc}"
    return actions_raw, None


def _run_specialist(
    provider: LLMProvider,
    crew_key: str,
    brief: str,
    owned_tracks: list[str],
    notes: str,
) -> tuple[str, list[dict[str, Any]]]:
    label = CREW_LABELS[crew_key]
    system = (
        f"You are the {label} in HolySound's Expert Mode mixing crew.\n"
        f"You OWN ONLY these tracks: {', '.join(owned_tracks) or '(none)'}.\n"
        f"Allowed actions ONLY: {', '.join(sorted(ALLOWED_EXPERT_ACTIONS))}.\n"
        "Never touch another specialist's track. Keep EQ gentle and fix every critical/EQ diagnostic on your tracks.\n"
        "Always call hand_back with your actions and a 1-sentence note."
    )
    messages: list[dict[str, Any]] = [
        {"role": "user", "content": f"<session>\n{notes}\n</session>\n\nLead Engineer brief for {label}:\n{brief}"}
    ]

    for _attempt in range(FIX_ATTEMPTS + 1):
        reply = provider.create(system=system, tools=_specialist_tools(), messages=messages)
        messages.append({"role": "assistant", "content": reply.content})
        tu = next((b for b in reply.content if b.get("type") == "tool_use" and b.get("name") == "hand_back"), None)
        if tu is None:
            messages.append({"role": "user", "content": "Please call the hand_back tool with your note and actions."})
            continue
        try:
            parsed = HandBackInput.model_validate(tu.get("input", {}))
        except ValidationError as exc:
            messages.append(
                {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": tu["id"], "is_error": True, "content": str(exc)}],
                }
            )
            continue
        valid_acts, err = _validate_specialist_actions(parsed.actions, set(owned_tracks), label)
        if err:
            messages.append(
                {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": tu["id"], "is_error": True, "content": err}],
                }
            )
            continue
        return parsed.note, valid_acts

    return f"{label} made no changes after retries.", []


def run_expert_mode(
    *,
    conversation: Conversation,
    executor: Executor,
    room: RoomMemory,
    mixes: SongMixMemory,
    folders: FolderMemory,
    imports: ImportMemory,
    audit: SessionAuditLog | None = None,
    goal: str = "",
    on_apply_hook: Callable[[], None] | None = None,
) -> dict[str, Any]:
    """Run the Lead + 4-specialist autonomous mixing crew with before/after checkpoints."""
    provider = conversation.provider()
    conversation.feed.start_turn()
    total_applied = 0
    rounds_run = 0
    final_summary = "Mix checked."
    logs: list[dict[str, Any]] = []

    snap = executor.snap()
    song_name = mixes.current_song or (snap.scenes[0].name if snap.scenes else "Sunday Set")
    mixes.save_checkpoint(song_name, "Before expert mode", SongMixMemory.extract_from_snapshot(snap))

    if audit:
        audit.log("expert_start", {"song": song_name, "goal": goal})

    try:
        for rnd in range(1, MAX_ROUNDS + 1):
            snap = executor.snap()
            notes = build_session_notes(snap, room=room, mixes=mixes, imports=imports)
            roster = build_roster(snap)
            roster_txt = "\n".join(
                f"  - {CREW_LABELS[k]} ({k}): {', '.join(roster[k]) or '(none)'}" for k in CREW_ORDER
            )
            lead_sys = (
                "You are the Lead Sound Engineer running HolySound Expert Mode for a church worship rig.\n"
                "Read the <session> notes and DIAGNOSTICS carefully.\n"
                "Dispatch work to specialists via brief_crew (keys: vocals, rhythm, band, playback), or set done=true when clean.\n"
                "Prioritize: (1) Click/Guide off Main speakers, (2) silent live mics monitored, (3) fixing harsh/extreme EQ, (4) clear Lead Vocal balance & headroom."
            )
            goal_line = f"\nVolunteer goal: {goal}" if goal.strip() else ""
            lead_user = (
                f"<session>\n{notes}\n</session>\n\nCrew roster:\n{roster_txt}{goal_line}\n\n"
                f"Round {rnd} of {MAX_ROUNDS}. Inspect and call brief_crew."
            )
            reply = provider.create(
                system=lead_sys,
                tools=_lead_tools(),
                messages=[{"role": "user", "content": lead_user}],
            )
            tu = next((b for b in reply.content if b.get("type") == "tool_use" and b.get("name") == "brief_crew"), None)
            if tu is None:
                final_summary = "Lead engineer finished reviewing the set."
                break
            brief_obj = BriefCrewInput.model_validate(tu.get("input", {}))
            final_summary = brief_obj.summary
            conversation.add_expert_entry("Lead Engineer", brief_obj.summary)
            logs.append({"round": rnd, "agent": "Lead Engineer", "text": brief_obj.summary})

            active_briefs = {
                k: v for k, v in brief_obj.briefs.items() if k in CREW_ORDER and v.strip() and roster[k]
            }
            if brief_obj.done or not active_briefs:
                break

            rounds_run = rnd
            merged_actions: list[dict[str, Any]] = []

            # Run briefed specialists concurrently
            with concurrent.futures.ThreadPoolExecutor(max_workers=len(active_briefs)) as pool:
                futs = {
                    k: pool.submit(_run_specialist, provider, k, active_briefs[k], roster[k], notes)
                    for k in CREW_ORDER
                    if k in active_briefs
                }
                for k in CREW_ORDER:
                    if k not in futs:
                        continue
                    sp_note, sp_acts = futs[k].result()
                    conversation.add_expert_entry(CREW_LABELS[k], sp_note)
                    logs.append({"round": rnd, "agent": CREW_LABELS[k], "text": sp_note, "actions": len(sp_acts)})
                    merged_actions.extend(sp_acts)

            if not merged_actions:
                break

            proposal = conversation.create_proposal(
                merged_actions,
                summary=f"Expert Mode Round {rnd} ({len(merged_actions)} fixes)",
                agent="Expert Crew",
                supersede_previous=False,
            )
            validated = Proposal.model_validate({"actions": merged_actions})
            results = run_actions(validated.actions, executor)
            applied_ok = sum(1 for r in results if r["ok"])
            total_applied += applied_ok
            conversation.record_outcome(proposal.id, "applied", results)
            conversation.add_expert_entry(
                "Expert Crew",
                f"Applied {applied_ok}/{len(results)} mix fixes in round {rnd}.",
                proposal_id=proposal.id,
            )
            if on_apply_hook:
                on_apply_hook()

        # Save after checkpoint for one-click before/after comparison
        after_snap = executor.snap()
        mixes.save_checkpoint(song_name, "After expert mode", SongMixMemory.extract_from_snapshot(after_snap))
        if audit:
            audit.log(
                "expert_finish",
                {"ok": True, "rounds": rounds_run, "applied": total_applied, "summary": final_summary},
            )
        return {
            "ok": True,
            "song": song_name,
            "rounds": rounds_run,
            "applied": total_applied,
            "summary": final_summary,
            "logs": logs,
        }
    except ProviderError as exc:
        msg = f"Expert Mode stopped early: {exc}"
        conversation.add_expert_entry("Lead Engineer", msg)
        if audit:
            audit.log("expert_error", {"error": str(exc), "applied": total_applied})
        return {"ok": False, "song": song_name, "rounds": rounds_run, "applied": total_applied, "summary": msg, "logs": logs}
    finally:
        conversation.feed.end_turn()
