"""Core HolySoundApp controller and FastAPI HTTP/SSE console server."""

from __future__ import annotations

import asyncio
import json
import os
import secrets
import threading
import time
from pathlib import Path
from typing import Any, Callable

from fastapi import FastAPI, HTTPException, Request, Response
from fastapi.responses import FileResponse, JSONResponse, StreamingResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel

from holysound.actions import Executor, Proposal, run_actions
from holysound.ai.assistant import Conversation, build_session_notes
from holysound.ai.expert import run_expert_mode
from holysound.ai.providers import LLMProvider, ProviderError, provider_from_env
from holysound.audio import AudioFileError, analyze_import_folder, browse_folder
from holysound.backends.ableton import AbletonLiveBackend
from holysound.backends.als_writer import actions_to_rigspec, render_als
from holysound.backends.base import BackendError, SessionBackend
from holysound.backends.osc_mixer import X32OscBackend
from holysound.backends.simulated import SimulatedBackend
from holysound.eq import diagnose_session
from holysound.models import FOLDER_META, TRACK_COLORS, COLOR_HEX, SessionSnapshot
from holysound.parts import folder_color
from holysound.storage import (
    FolderMemory,
    ImportMemory,
    RoomMemory,
    SessionAuditLog,
    SongMixMemory,
    parts_directory,
    storage_home,
)


class HolySoundApp:
    """Stateful orchestrator shared identically by the FastAPI server and headless MCP server."""

    def __init__(
        self,
        backend: SessionBackend | None = None,
        *,
        home_dir: Path | str | None = None,
        provider_factory: Callable[[], LLMProvider] | None = None,
    ) -> None:
        self.home = storage_home(home_dir)
        self.parts_dir = parts_directory(self.home)
        self.backend: SessionBackend = backend or self._backend_from_env()

        self.room = RoomMemory(self.home / "room.json")
        self.folders = FolderMemory(self.home / "folders.json")
        self.mixes = SongMixMemory(self.home / "song_mixes.json")
        self.imports = ImportMemory(self.home / "imports.json")
        self.audit = SessionAuditLog(self.home / "sessions")

        self.conversation = Conversation(
            provider_factory or provider_from_env,
            room=self.room,
            imports=self.imports,
            audit=self.audit,
            resolve_song_stems=self._resolve_song_stems,
        )

        self._touched: dict[str, float] = {}
        self._apply_lock = threading.Lock()
        self._applying: dict[str, Any] | None = None

    @staticmethod
    def _backend_from_env() -> SessionBackend:
        choice = os.environ.get("HOLYSOUND_BACKEND", "simulated").strip().casefold()
        if choice == "ableton":
            host = os.environ.get("ABLETON_HOST", "127.0.0.1")
            port = int(os.environ.get("ABLETON_PORT", "9877"))
            return AbletonLiveBackend(host=host, port=port)
        if choice in ("x32", "m32", "osc"):
            host = os.environ.get("X32_HOST", "192.168.1.50")
            port = int(os.environ.get("X32_PORT", "10023"))
            return X32OscBackend(host=host, port=port)
        return SimulatedBackend()

    def _on_touch(self, track_name: str) -> None:
        self._touched[track_name.casefold()] = time.time() + 4.5

    def _executor(self) -> Executor:
        return Executor(
            self.backend,
            folders=self.folders,
            mixes=self.mixes,
            imports=self.imports,
            parts_dir=self.parts_dir,
            on_touch=self._on_touch,
            on_pick_song=self.pick_song_mix,
            on_restore_checkpoint=self.restore_checkpoint,
        )

    def _resolve_song_stems(self, song_ref: str) -> list[tuple[str, Path]]:
        snap = self.snapshot()
        ql = song_ref.strip().casefold()
        sc = next((s for s in snap.scenes if s.name.casefold() == ql or ql in s.name.casefold()), None)
        if sc is None:
            return []
        stems: list[tuple[str, Path]] = []
        for tr in snap.tracks:
            clip = next((c for c in tr.clips if c.scene_index == sc.index and c.file_path), None)
            if clip and clip.file_path:
                p = Path(clip.file_path)
                if p.exists():
                    stems.append((tr.name, p))
        return stems

    def snapshot(self) -> SessionSnapshot:
        snap = self.backend.snapshot()
        for tr in snap.tracks:
            tr.folder = self.folders.folder_for(tr.name)
            tr.keeps_key = self.folders.keeps_key(tr.name)
        return snap

    def session_notes(self) -> str:
        return build_session_notes(
            self.snapshot(),
            room=self.room,
            mixes=self.mixes,
            imports=self.imports,
        )

    def state_payload(self) -> dict[str, Any]:
        snap = self.snapshot()
        now = time.time()
        lit = [name for name, exp in list(self._touched.items()) if exp > now]
        for k in list(self._touched):
            if self._touched[k] <= now:
                self._touched.pop(k, None)

        cur_song = self.mixes.current_song
        cur_scene = next((s for s in snap.scenes if cur_song and s.name.casefold() == cur_song.casefold()), None)
        song_summaries = {sc.name: self.mixes.summary_for_song(sc.name) for sc in snap.scenes}

        return {
            "live": snap.model_dump(),
            "diagnostics": diagnose_session(snap),
            "ai": self.conversation.ai_info(),
            "busy": self.conversation.feed.busy,
            "usage": {
                "input": self.conversation.usage.input_tokens,
                "output": self.conversation.usage.output_tokens,
                "cache_read": self.conversation.usage.cache_read_tokens,
            },
            "chat": [e.model_dump() for e in self.conversation.transcript],
            "proposals": {pid: self.conversation.proposals[pid].model_dump() for pid in self.conversation.proposal_order},
            "proposal_order": list(self.conversation.proposal_order),
            "applying": self._applying,
            "touched": lit,
            "folders": FOLDER_META,
            "colors": COLOR_HEX,
            "room": [f.model_dump() for f in self.room.facts()],
            "song_mix": {
                "song": cur_scene.name if cur_scene else None,
                "scene_index": cur_scene.index if cur_scene else None,
                "songs": song_summaries,
            },
            "imports": self.imports.folders(),
        }

    # --- Chat & Proposals ---
    def chat(self, message: str) -> dict[str, Any]:
        text = message.strip()
        if not text:
            raise ValueError("Please type a message first.")
        self.conversation.send(text, self.session_notes())
        return self.state_payload()

    def propose_direct(self, actions_raw: list[dict[str, Any]], say: str = "") -> dict[str, Any]:
        rec = self.conversation.create_proposal(actions_raw, summary=say)
        return {"proposal": rec.model_dump(), "state": self.state_payload()}

    def apply_proposal(self, proposal_id: str) -> dict[str, Any]:
        rec = self.conversation.proposals.get(proposal_id)
        if rec is None:
            raise ValueError("That change list doesn't exist.")
        if rec.status != "pending":
            raise ValueError("That suggestion has already been dealt with.")

        with self._apply_lock:
            rec.status = "applying"
            states = ["waiting"] * len(rec.steps)
            self._applying = {"proposal_id": proposal_id, "states": states}

            def on_step(idx: int, st: str, text: str | None) -> None:
                states[idx] = st
                rec.steps[idx].status = st  # type: ignore[assignment]
                if text:
                    rec.steps[idx].result_text = text

            try:
                validated = Proposal.model_validate({"actions": rec.actions})
                results = run_actions(validated.actions, self._executor(), on_step=on_step)
                self.conversation.record_outcome(proposal_id, "applied", results)
                has_listen = any(a.action == "listen" for a in validated.actions)
                if has_listen:
                    self.conversation.follow_up(
                        self.session_notes(),
                        "The meter listen finished; review the readings and tell the volunteer what you heard.",
                    )
            finally:
                self._applying = None

        return self.state_payload()

    def dismiss_proposal(self, proposal_id: str) -> dict[str, Any]:
        rec = self.conversation.proposals.get(proposal_id)
        if rec is None:
            raise ValueError("That change list doesn't exist.")
        if rec.status != "pending":
            raise ValueError("That suggestion has already been dealt with.")
        self.conversation.record_outcome(proposal_id, "dismissed")
        return self.state_payload()

    def export_proposal(self, proposal_id: str) -> tuple[bytes, list[str]]:
        rec = self.conversation.proposals.get(proposal_id)
        if rec is None:
            raise ValueError("That change list doesn't exist.")
        validated = Proposal.model_validate({"actions": rec.actions})
        snap = self.snapshot()
        spec, notes = actions_to_rigspec(validated.actions, tempo=snap.tempo)
        if spec is None:
            raise ValueError("This proposal has no new tracks to save into an Ableton .als file.")
        als_bytes, render_notes = render_als(spec)
        all_notes = notes + render_notes
        rec.export_notes = all_notes
        if rec.status == "pending":
            self.conversation.record_outcome(proposal_id, "exported")
        return als_bytes, all_notes

    def run_expert(self, goal: str = "") -> dict[str, Any]:
        if self.conversation.feed.busy:
            raise ValueError("HolySound is busy right now. Wait for the current reply to finish.")
        snap = self.snapshot()
        if not snap.connected:
            raise ValueError("Connect to an audio rig (or Simulated Rig) before running Expert Mode.")
        report = run_expert_mode(
            conversation=self.conversation,
            executor=self._executor(),
            room=self.room,
            mixes=self.mixes,
            folders=self.folders,
            imports=self.imports,
            audit=self.audit,
            goal=goal,
        )
        return {**self.state_payload(), "expert": report}

    # --- Direct Console Controls ---
    def direct_command(self, cmd: str, args: dict[str, Any]) -> dict[str, Any]:
        b = self.backend
        if cmd == "play":
            res = b.play()
        elif cmd == "stop":
            res = b.stop()
        elif cmd == "set_tempo":
            res = b.set_tempo(float(args["bpm"]))
        elif cmd == "set_volume":
            idx = int(args["track_index"])
            is_ret = bool(args.get("is_return", False))
            res = b.set_volume(idx, float(args["db"]), is_return=is_ret)
            self._sync_current_song_mix()
        elif cmd == "set_pan":
            idx = int(args["track_index"])
            is_ret = bool(args.get("is_return", False))
            res = b.set_pan(idx, float(args["pan"]), is_return=is_ret)
            self._sync_current_song_mix()
        elif cmd == "set_mute":
            idx = int(args["track_index"])
            is_ret = bool(args.get("is_return", False))
            res = b.set_mute(idx, bool(args["on"]), is_return=is_ret)
            self._sync_current_song_mix()
        elif cmd == "set_solo":
            res = b.set_solo(int(args["track_index"]), bool(args["on"]), is_return=bool(args.get("is_return", False)))
        elif cmd == "set_send":
            res = b.set_send(int(args["track_index"]), int(args["return_index"]), float(args["db"]))
            self._sync_current_song_mix()
        elif cmd == "set_monitoring":
            res = b.set_monitoring(int(args["track_index"]), args["mode"])
        elif cmd == "set_record_arm":
            res = b.set_record_arm(int(args["track_index"]), bool(args["on"]))
        elif cmd == "set_input":
            res = b.set_input(int(args["track_index"]), str(args["type"]), str(args.get("channel", "")))
        elif cmd == "set_output":
            res = b.set_output(
                int(args["track_index"]),
                str(args["type"]),
                str(args.get("channel", "")),
                is_return=bool(args.get("is_return", False)),
            )
        elif cmd == "set_track_name":
            idx = int(args["track_index"])
            is_ret = bool(args.get("is_return", False))
            res = b.rename_track(idx, str(args["name"]), is_return=is_ret)
            if not is_ret and res.get("old_name"):
                self.folders.rename(res["old_name"], res["name"])
        elif cmd == "set_track_color":
            res = b.set_track_color(
                int(args["track_index"]), str(args["color"]), is_return=bool(args.get("is_return", False))
            )
        elif cmd == "load_device":
            res = b.load_device(
                int(args["track_index"]),
                str(args["device_name"]),
                args.get("preset"),
                is_return=bool(args.get("is_return", False)),
            )
        elif cmd == "remove_device":
            res = b.remove_device(
                int(args["track_index"]),
                str(args["device_name"]),
                is_return=bool(args.get("is_return", False)),
            )
        elif cmd == "set_effect_macro":
            res = b.set_effect_macro(
                int(args["track_index"]),
                str(args["device_name"]),
                str(args["macro_name"]),
                args["value"],
                is_return=bool(args.get("is_return", False)),
            )
        elif cmd == "set_eq_band":
            res = b.set_eq_band(
                int(args["track_index"]),
                int(args["band"]),
                on=args.get("on"),
                filter_type=args.get("type"),
                freq_hz=args.get("freq_hz"),
                gain_db=args.get("gain_db"),
                q=args.get("q"),
                is_return=bool(args.get("is_return", False)),
            )
            self._sync_current_song_mix()
        elif cmd == "reset_eq":
            res = b.reset_eq(int(args["track_index"]), is_return=bool(args.get("is_return", False)))
            self._sync_current_song_mix()
        elif cmd == "create_scene":
            res = b.create_scene(str(args["name"]), bpm=args.get("bpm"), index=args.get("index"))
        elif cmd == "update_scene":
            res = b.update_scene(
                int(args["scene_index"]), name=args.get("name"), bpm=args.get("bpm"), key=args.get("key")
            )
        elif cmd == "fire_scene":
            idx = int(args["scene_index"])
            snap = self.snapshot()
            if 0 <= idx < len(snap.scenes):
                self.pick_song_mix(snap.scenes[idx].name)
            res = b.fire_scene(idx)
        elif cmd == "next_scene":
            res = b.next_scene()
            if res.get("name"):
                self.pick_song_mix(res["name"])
        elif cmd == "transpose_song":
            idx = int(args["scene_index"])
            skip = self.folders.skip_track_indices(self.snapshot())
            res = b.transpose_scene(idx, int(args["semitones"]), skip_tracks=skip)
        elif cmd == "set_clip_gain":
            res = b.set_clip_gain(int(args["track_index"]), int(args["scene_index"]), float(args["db"]))
        elif cmd == "set_clip_active":
            res = b.set_clip_active(int(args["track_index"]), int(args["scene_index"]), bool(args["on"]))
        elif cmd == "undo":
            res = b.undo()
        else:
            raise ValueError(f"Unsupported console command: {cmd}")
        return {"result": res, "state": self.state_payload()}

    # --- Song Mixes & Checkpoints ---
    def _sync_current_song_mix(self) -> None:
        cur = self.mixes.current_song
        if not cur:
            return
        self.mixes.save_song_mix(cur, SongMixMemory.extract_from_snapshot(self.snapshot()))

    def _apply_mix_to_backend(self, mix: Any) -> None:
        snap = self.snapshot()
        ret_by_name = {r.name.casefold(): r.index for r in snap.returns}
        for tr in snap.tracks:
            tv = mix.tracks.get(tr.name.casefold())
            if tv is None:
                continue
            self.backend.set_volume(tr.index, tv.volume_db)
            self.backend.set_pan(tr.index, tv.pan)
            self.backend.set_mute(tr.index, tv.mute)
            for rname, sdb in tv.sends.items():
                ridx = ret_by_name.get(rname.casefold())
                if ridx is not None:
                    self.backend.set_send(tr.index, ridx, sdb)
            if tv.eq is not None:
                for b in tv.eq.bands:
                    self.backend.set_eq_band(
                        tr.index,
                        b.band,
                        on=b.on,
                        filter_type=b.type,
                        freq_hz=b.freq_hz,
                        gain_db=b.gain_db,
                        q=b.q,
                    )

    def pick_song_mix(self, song_name: str | None) -> dict[str, Any]:
        # Save outgoing song first
        if self.mixes.current_song:
            self._sync_current_song_mix()
        self.mixes.set_current_song(song_name)
        if song_name:
            saved = self.mixes.get_song_mix(song_name)
            if saved is not None:
                self._apply_mix_to_backend(saved)
            else:
                self.mixes.save_song_mix(song_name, SongMixMemory.extract_from_snapshot(self.snapshot()))
        return self.state_payload()

    def save_checkpoint(self, song_name: str, label: str) -> dict[str, Any]:
        self.mixes.save_checkpoint(song_name, label, SongMixMemory.extract_from_snapshot(self.snapshot()))
        return self.state_payload()

    def restore_checkpoint(self, song_name: str, cp_id: str) -> dict[str, Any]:
        cp = self.mixes.find_checkpoint(song_name, cp_id)
        if cp is None:
            raise ValueError("Checkpoint not found.")
        # Auto-checkpoint current state before restoring so the volunteer can flip back!
        self.mixes.save_checkpoint(song_name, f"Before restoring {cp.label}", SongMixMemory.extract_from_snapshot(self.snapshot()))
        self.mixes.save_song_mix(song_name, cp.mix)
        if self.mixes.current_song is None or self.mixes.current_song.casefold() == song_name.casefold():
            self._apply_mix_to_backend(cp.mix)
        return self.state_payload()

    # --- Stem Import ---
    def import_folder(self, folder_path: str, note: str = "", *, report_only: bool = False) -> dict[str, Any]:
        analysis = analyze_import_folder(folder_path)
        self.imports.register(analysis["folder_name"], analysis["file_map"])
        if report_only:
            return {"analysis": analysis, "state": self.state_payload()}
        extra = f"\nVolunteer note: {note}" if note.strip() else ""
        display = f'Import song stems from "{analysis["folder_name"]}".' + (f" ({note.strip()})" if note.strip() else "")
        self.conversation.send(
            f'Please import the scanned stems from "{analysis["folder_name"]}" onto canonical church part tracks.{extra}',
            self.session_notes(),
            attachment=analysis["report"],
            display_text=display,
        )
        return {"analysis": analysis, "state": self.state_payload()}


# --- FastAPI Request Schemas ---
class ChatRequest(BaseModel):
    message: str


class ProposalCreateRequest(BaseModel):
    actions: list[dict[str, Any]]
    say: str = ""


class ExpertRequest(BaseModel):
    goal: str = ""


class DirectLiveRequest(BaseModel):
    cmd: str
    args: dict[str, Any] = {}


class SongMixRequest(BaseModel):
    op: str  # pick | checkpoint | restore | delete
    song: str | None = None
    label: str | None = None
    checkpoint_id: str | None = None


class RoomRequest(BaseModel):
    add: list[str] = []
    remove: list[int] = []


class TrackFolderRequest(BaseModel):
    track: str
    folder: str


class TrackKeyRequest(BaseModel):
    track: str
    follows: bool


class ImportFolderRequest(BaseModel):
    folder: str
    note: str = ""
    report_only: bool = False


def create_fastapi_app(
    app_controller: HolySoundApp | None = None,
    *,
    lan_pin: str | None = None,
    web_dist_dir: Path | None = None,
) -> FastAPI:
    ctrl = app_controller or HolySoundApp()
    api = FastAPI(title="HolySound", version="0.1.0")
    api.state.controller = ctrl
    api.state.lan_pin = lan_pin

    # Optional LAN PIN protection for non-localhost devices on church Wi-Fi
    @api.middleware("http")
    async def lan_guard(request: Request, call_next: Callable):
        if lan_pin and request.url.path.startswith("/api/"):
            client_host = request.client.host if request.client else ""
            if client_host not in ("127.0.0.1", "::1", "localhost", "testclient"):
                supplied = request.headers.get("x-holysound-pin") or request.query_params.get("pin")
                if not supplied or not secrets.compare_digest(supplied, lan_pin):
                    return JSONResponse({"error": "PIN required for Wi-Fi access."}, status_code=401)
        return await call_next(request)

    def _err(exc: Exception, status: int = 400) -> JSONResponse:
        return JSONResponse({"error": str(exc)}, status_code=status)

    @api.get("/api/state")
    def get_state() -> dict[str, Any]:
        return ctrl.state_payload()

    @api.get("/api/notes")
    def get_notes() -> dict[str, str]:
        return {"notes": ctrl.session_notes()}

    @api.get("/api/devices")
    def get_devices() -> dict[str, Any]:
        snap = ctrl.snapshot()
        return {"devices": snap.stock_devices}

    @api.get("/api/presets")
    def get_presets(device: str) -> dict[str, Any]:
        try:
            return {"device": device, "presets": ctrl.backend.list_presets(device)}
        except BackendError as exc:
            raise HTTPException(status_code=400, detail=str(exc))

    @api.get("/api/audit")
    def get_audit(limit: int = 50) -> dict[str, Any]:
        return {"events": ctrl.audit.recent(limit)}

    @api.post("/api/chat")
    def post_chat(req: ChatRequest):
        try:
            return ctrl.chat(req.message)
        except (ValueError, ProviderError) as exc:
            return _err(exc)

    @api.post("/api/proposals")
    def post_proposal(req: ProposalCreateRequest):
        try:
            return ctrl.propose_direct(req.actions, req.say)
        except Exception as exc:
            return _err(exc)

    @api.post("/api/proposals/{proposal_id}/apply")
    def post_apply(proposal_id: str):
        try:
            return ctrl.apply_proposal(proposal_id)
        except (ValueError, BackendError) as exc:
            return _err(exc)

    @api.post("/api/proposals/{proposal_id}/dismiss")
    def post_dismiss(proposal_id: str):
        try:
            return ctrl.dismiss_proposal(proposal_id)
        except ValueError as exc:
            return _err(exc)

    @api.get("/api/proposals/{proposal_id}/export")
    def get_export(proposal_id: str):
        try:
            als_bytes, _notes = ctrl.export_proposal(proposal_id)
            return Response(
                content=als_bytes,
                media_type="application/octet-stream",
                headers={"Content-Disposition": 'attachment; filename="HolySound_Sunday.als"'},
            )
        except ValueError as exc:
            return _err(exc)

    @api.post("/api/expert")
    def post_expert(req: ExpertRequest):
        try:
            return ctrl.run_expert(req.goal)
        except (ValueError, ProviderError, BackendError) as exc:
            return _err(exc)

    @api.post("/api/live")
    def post_live(req: DirectLiveRequest):
        try:
            return ctrl.direct_command(req.cmd, req.args)
        except (ValueError, KeyError, BackendError) as exc:
            return _err(exc)

    @api.post("/api/song-mix")
    def post_song_mix(req: SongMixRequest):
        try:
            if req.op == "pick":
                return ctrl.pick_song_mix(req.song)
            if req.op == "checkpoint":
                if not req.song or not req.label:
                    raise ValueError("Song and checkpoint label are required.")
                return ctrl.save_checkpoint(req.song, req.label)
            if req.op == "restore":
                if not req.song or not req.checkpoint_id:
                    raise ValueError("Song and checkpoint ID are required.")
                return ctrl.restore_checkpoint(req.song, req.checkpoint_id)
            if req.op == "delete":
                if not req.song or not req.checkpoint_id:
                    raise ValueError("Song and checkpoint ID are required.")
                ctrl.mixes.delete_checkpoint(req.song, req.checkpoint_id)
                return ctrl.state_payload()
            raise ValueError(f"Unknown song-mix op: {req.op}")
        except (ValueError, BackendError) as exc:
            return _err(exc)

    @api.post("/api/room")
    def post_room(req: RoomRequest):
        if req.remove:
            ctrl.room.remove(req.remove)
        if req.add:
            ctrl.room.add(req.add)
        return ctrl.state_payload()

    @api.post("/api/track-folder")
    def post_track_folder(req: TrackFolderRequest):
        try:
            ctrl.folders.move(req.track, req.folder)  # type: ignore[arg-type]
            snap = ctrl.snapshot()
            tr = next((t for t in snap.tracks if t.name.casefold() == req.track.casefold()), None)
            if tr is not None:
                ctrl.backend.set_track_color(tr.index, folder_color(req.folder))  # type: ignore[arg-type]
            return ctrl.state_payload()
        except (ValueError, BackendError) as exc:
            return _err(exc)

    @api.post("/api/track-key")
    def post_track_key(req: TrackKeyRequest):
        ctrl.folders.set_follows_key(req.track, req.follows)
        return ctrl.state_payload()

    @api.get("/api/folders")
    def get_folders(path: str | None = None):
        try:
            return browse_folder(path)
        except AudioFileError as exc:
            return _err(exc)

    @api.post("/api/import")
    def post_import(req: ImportFolderRequest):
        try:
            return ctrl.import_folder(req.folder, req.note, report_only=req.report_only)
        except (AudioFileError, ValueError, ProviderError) as exc:
            return _err(exc)

    @api.post("/api/reset")
    def post_reset():
        ctrl.conversation.reset()
        return ctrl.state_payload()

    @api.get("/api/events")
    async def sse_events(request: Request):
        async def gen():
            turn, idx = ctrl.conversation.feed.snapshot_cursor()
            yield f"data: {json.dumps({'type': 'ready'})}\n\n"
            while True:
                if await request.is_disconnected():
                    break
                turn, idx, batch = await asyncio.to_thread(ctrl.conversation.feed.wait_next, turn, idx, 10.0)
                if not batch:
                    yield ": keepalive\n\n"
                    continue
                for ev in batch:
                    yield f"data: {json.dumps(ev)}\n\n"

        return StreamingResponse(gen(), media_type="text/event-stream")

    @api.get("/api/meters")
    async def sse_meters(request: Request):
        async def gen():
            while True:
                if await request.is_disconnected():
                    break
                try:
                    data = await asyncio.to_thread(ctrl.backend.live_meters)
                    yield f"data: {json.dumps(data)}\n\n"
                except BackendError:
                    yield f"data: {json.dumps({'fresh': False})}\n\n"
                await asyncio.sleep(0.1)

        return StreamingResponse(gen(), media_type="text/event-stream")

    # Serve built React console UI if present
    dist = web_dist_dir or (Path(__file__).resolve().parent.parent / "web" / "dist")
    if dist.is_dir():
        assets_dir = dist / "assets"
        if assets_dir.is_dir():
            api.mount("/assets", StaticFiles(directory=str(assets_dir)), name="assets")

        @api.get("/{full_path:path}")
        def serve_spa(full_path: str):
            target = (dist / full_path).resolve()
            if full_path and target.is_file() and str(target).startswith(str(dist.resolve())):
                return FileResponse(target)
            index = dist / "index.html"
            if index.is_file():
                return FileResponse(index)
            return JSONResponse({"message": "HolySound API running. Build web/ to serve the UI."})

    return api
