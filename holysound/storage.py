"""Atomic JSON persistence for RoomMemory, FolderMemory, SongMixMemory, ImportMemory, and JSONL Audit Logs."""

from __future__ import annotations

import json
import os
import threading
import uuid
from datetime import date
from pathlib import Path
from typing import Any

from holysound.models import (
    CheckpointRecord,
    FolderKey,
    RoomFact,
    SessionSnapshot,
    SongMixData,
    TrackMixValues,
    utc_now_iso,
)
from holysound.parts import classify_folder, default_keeps_key

VALID_FOLDERS: set[str] = {"vocals", "instruments", "playback", "other"}


def storage_home(override: Path | str | None = None) -> Path:
    if override is not None:
        return Path(override).expanduser().resolve()
    env = os.environ.get("HOLYSOUND_HOME")
    if env:
        return Path(env).expanduser().resolve()
    return (Path.home() / ".holysound").resolve()


def parts_directory(home: Path | None = None) -> Path:
    if os.environ.get("HOLYSOUND_HOME") or home is not None:
        base = storage_home(home) / "Parts"
    else:
        base = Path.home() / "Music" / "Holy Sound" / "Parts"
    base.mkdir(parents=True, exist_ok=True)
    return base


def _atomic_write_json(path: Path, payload: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    data = json.dumps(payload, indent=2, ensure_ascii=False)
    tmp.write_text(data + "\n", encoding="utf-8")
    os.replace(tmp, path)


def _safe_read_json(path: Path) -> Any:
    if not path.exists():
        return None
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None


class RoomMemory:
    """Remembers facts about the church sanctuary, interface, inputs, and in-ear buses."""

    MAX_FACTS = 60
    MAX_LENGTH = 220

    def __init__(self, path: Path) -> None:
        self.path = path
        self._lock = threading.Lock()
        self._facts: list[RoomFact] = []
        self._next_id = 1
        self._load()

    def _load(self) -> None:
        raw = _safe_read_json(self.path)
        if not isinstance(raw, dict) or not isinstance(raw.get("facts"), list):
            return
        loaded: list[RoomFact] = []
        for item in raw["facts"]:
            if not isinstance(item, dict) or not isinstance(item.get("text"), str):
                continue
            fid = int(item.get("id", len(loaded) + 1))
            added = str(item.get("added", date.today().isoformat()))
            loaded.append(RoomFact(id=fid, text=item["text"].strip(), added=added))
        self._facts = loaded
        self._next_id = max((f.id for f in loaded), default=0) + 1

    def _save(self) -> None:
        _atomic_write_json(self.path, {"facts": [f.model_dump() for f in self._facts]})

    def facts(self) -> list[RoomFact]:
        with self._lock:
            return [f.model_copy() for f in self._facts]

    def add(self, texts: list[str]) -> list[RoomFact]:
        added: list[RoomFact] = []
        with self._lock:
            existing = {f.text.casefold() for f in self._facts}
            for raw in texts:
                if len(self._facts) >= self.MAX_FACTS:
                    break
                clean = " ".join(raw.split())[: self.MAX_LENGTH]
                if not clean or clean.casefold() in existing:
                    continue
                fact = RoomFact(id=self._next_id, text=clean, added=date.today().isoformat())
                self._next_id += 1
                self._facts.append(fact)
                existing.add(clean.casefold())
                added.append(fact)
            if added:
                self._save()
        return added

    def remove(self, ids: list[int]) -> list[RoomFact]:
        removed: list[RoomFact] = []
        target = set(ids)
        with self._lock:
            kept: list[RoomFact] = []
            for f in self._facts:
                if f.id in target:
                    removed.append(f)
                else:
                    kept.append(f)
            if removed:
                self._facts = kept
                self._save()
        return removed

    def notes(self) -> str:
        facts = self.facts()
        if not facts:
            return "What you remember about this church: nothing saved yet."
        lines = ["What you remember about this church (Room Memory):"]
        for f in facts:
            lines.append(f"  #{f.id}. {f.text}")
        return "\n".join(lines)


class FolderMemory:
    """Persists manual folder moves and per-track transpose eligibility."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self._lock = threading.Lock()
        self._moved: dict[str, FolderKey] = {}
        self._follows_key: dict[str, bool] = {}
        self._load()

    def _load(self) -> None:
        raw = _safe_read_json(self.path)
        if not isinstance(raw, dict):
            return
        moved = raw.get("moved")
        if isinstance(moved, dict):
            for k, v in moved.items():
                if isinstance(k, str) and v in VALID_FOLDERS:
                    self._moved[k.casefold()] = v  # type: ignore[assignment]
        follows = raw.get("follows_key")
        if isinstance(follows, dict):
            for k, v in follows.items():
                if isinstance(k, str) and isinstance(v, bool):
                    self._follows_key[k.casefold()] = v

    def _save(self) -> None:
        _atomic_write_json(
            self.path,
            {"moved": self._moved, "follows_key": self._follows_key},
        )

    def folder_for(self, track_name: str) -> FolderKey:
        with self._lock:
            override = self._moved.get(track_name.casefold())
            if override is not None:
                return override
        return classify_folder(track_name)

    def move(self, track_name: str, folder: FolderKey | None) -> None:
        key = track_name.casefold()
        with self._lock:
            if folder is None:
                self._moved.pop(key, None)
            else:
                if folder not in VALID_FOLDERS:
                    raise ValueError(f"There is no folder called '{folder}'.")
                self._moved[key] = folder
            self._save()

    def keeps_key(self, track_name: str) -> bool:
        key = track_name.casefold()
        with self._lock:
            if key in self._follows_key:
                return not self._follows_key[key]
        return default_keeps_key(track_name)

    def set_follows_key(self, track_name: str, follows: bool) -> None:
        with self._lock:
            self._follows_key[track_name.casefold()] = bool(follows)
            self._save()

    def rename(self, old_name: str, new_name: str) -> None:
        old_k, new_k = old_name.casefold(), new_name.casefold()
        if old_k == new_k:
            return
        changed = False
        with self._lock:
            if old_k in self._moved:
                self._moved[new_k] = self._moved.pop(old_k)
                changed = True
            if old_k in self._follows_key:
                self._follows_key[new_k] = self._follows_key.pop(old_k)
                changed = True
            if changed:
                self._save()

    def skip_track_indices(self, snapshot: SessionSnapshot) -> list[int]:
        return [tr.index for tr in snapshot.tracks if self.keeps_key(tr.name)]


class SongMixMemory:
    """Stores per-song mixer settings (volume, pan, mute, sends, EQ) and named checkpoints."""

    MAX_CHECKPOINTS = 20

    def __init__(self, path: Path) -> None:
        self.path = path
        self._lock = threading.Lock()
        self._current_song: str | None = None
        self._mixes: dict[str, SongMixData] = {}
        self._checkpoints: dict[str, list[CheckpointRecord]] = {}
        self._load()

    def _load(self) -> None:
        raw = _safe_read_json(self.path)
        if not isinstance(raw, dict):
            return
        if isinstance(raw.get("current_song"), str):
            self._current_song = raw["current_song"]
        mixes = raw.get("mixes")
        if isinstance(mixes, dict):
            for k, v in mixes.items():
                try:
                    self._mixes[k.casefold()] = SongMixData.model_validate(v)
                except Exception:
                    continue
        cps = raw.get("checkpoints")
        if isinstance(cps, dict):
            for k, items in cps.items():
                if not isinstance(items, list):
                    continue
                valid: list[CheckpointRecord] = []
                for item in items:
                    try:
                        valid.append(CheckpointRecord.model_validate(item))
                    except Exception:
                        continue
                self._checkpoints[k.casefold()] = valid

    def _save(self) -> None:
        _atomic_write_json(
            self.path,
            {
                "current_song": self._current_song,
                "mixes": {k: v.model_dump() for k, v in self._mixes.items()},
                "checkpoints": {
                    k: [cp.model_dump() for cp in lst] for k, lst in self._checkpoints.items()
                },
            },
        )

    @property
    def current_song(self) -> str | None:
        with self._lock:
            return self._current_song

    def set_current_song(self, song_name: str | None) -> None:
        with self._lock:
            self._current_song = song_name
            self._save()

    @staticmethod
    def extract_from_snapshot(snapshot: SessionSnapshot) -> SongMixData:
        tracks: dict[str, TrackMixValues] = {}
        for tr in snapshot.tracks:
            sends = {s.return_name: s.level_db for s in tr.sends}
            tracks[tr.name.casefold()] = TrackMixValues(
                volume_db=tr.volume_db,
                pan=tr.pan,
                mute=tr.mute,
                sends=sends,
                eq=tr.eq.model_copy(deep=True) if tr.eq else None,
            )
        return SongMixData(tracks=tracks)

    def save_song_mix(self, song_name: str, mix: SongMixData) -> None:
        with self._lock:
            self._mixes[song_name.casefold()] = mix.model_copy(deep=True)
            self._save()

    def get_song_mix(self, song_name: str) -> SongMixData | None:
        with self._lock:
            data = self._mixes.get(song_name.casefold())
            return data.model_copy(deep=True) if data else None

    def update_track_in_song(
        self,
        song_name: str,
        track_name: str,
        *,
        volume_db: float | None = None,
        pan: float | None = None,
        mute: bool | None = None,
        send_update: tuple[str, float] | None = None,
        eq: Any = None,
        fallback_snapshot: SessionSnapshot | None = None,
    ) -> TrackMixValues:
        skey = song_name.casefold()
        tkey = track_name.casefold()
        with self._lock:
            mix = self._mixes.get(skey)
            if mix is None:
                mix = (
                    self.extract_from_snapshot(fallback_snapshot)
                    if fallback_snapshot is not None
                    else SongMixData()
                )
                self._mixes[skey] = mix
            tv = mix.tracks.get(tkey)
            if tv is None:
                tv = TrackMixValues()
                mix.tracks[tkey] = tv
            if volume_db is not None:
                tv.volume_db = volume_db
            if pan is not None:
                tv.pan = pan
            if mute is not None:
                tv.mute = mute
            if send_update is not None:
                tv.sends[send_update[0]] = send_update[1]
            if eq is not None:
                tv.eq = eq.model_copy(deep=True)
            self._save()
            return tv.model_copy(deep=True)

    def save_checkpoint(self, song_name: str, label: str, mix: SongMixData) -> CheckpointRecord:
        skey = song_name.casefold()
        clean_label = " ".join(label.split())[:80] or "Saved mix"
        cp = CheckpointRecord(
            id=uuid.uuid4().hex[:10],
            label=clean_label,
            mix=mix.model_copy(deep=True),
        )
        with self._lock:
            lst = self._checkpoints.setdefault(skey, [])
            lst.insert(0, cp)
            del lst[self.MAX_CHECKPOINTS :]
            self._save()
        return cp

    def list_checkpoints(self, song_name: str) -> list[CheckpointRecord]:
        with self._lock:
            return [cp.model_copy(deep=True) for cp in self._checkpoints.get(song_name.casefold(), [])]

    def find_checkpoint(self, song_name: str, label_or_id: str) -> CheckpointRecord | None:
        query = label_or_id.strip().casefold()
        cps = self.list_checkpoints(song_name)
        for cp in cps:
            if cp.id.casefold() == query or cp.label.casefold() == query:
                return cp
        for cp in cps:
            if query in cp.label.casefold():
                return cp
        return None

    def delete_checkpoint(self, song_name: str, cp_id: str) -> bool:
        skey = song_name.casefold()
        with self._lock:
            lst = self._checkpoints.get(skey, [])
            before = len(lst)
            self._checkpoints[skey] = [cp for cp in lst if cp.id != cp_id]
            if len(self._checkpoints[skey]) != before:
                self._save()
                return True
        return False

    def summary_for_song(self, song_name: str) -> dict[str, Any]:
        return {
            "has_saved_mix": self.get_song_mix(song_name) is not None,
            "checkpoints": [
                {"id": cp.id, "label": cp.label, "created_at": cp.created_at}
                for cp in self.list_checkpoints(song_name)
            ],
        }


class ImportMemory:
    """Remembers imported stem folders and authorized file_id -> path mappings."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self._lock = threading.Lock()
        self._folders: dict[str, int] = {}
        self._files: dict[str, str] = {}
        self._load()

    def _load(self) -> None:
        raw = _safe_read_json(self.path)
        if not isinstance(raw, dict):
            return
        if isinstance(raw.get("folders"), dict):
            self._folders = {str(k): int(v) for k, v in raw["folders"].items()}
        if isinstance(raw.get("files"), dict):
            self._files = {str(k): str(v) for k, v in raw["files"].items()}

    def _save(self) -> None:
        _atomic_write_json(self.path, {"folders": self._folders, "files": self._files})

    def register(self, folder_name: str, file_map: dict[str, str]) -> None:
        with self._lock:
            self._folders[folder_name] = len(file_map)
            self._files.update(file_map)
            self._save()

    def folders(self) -> dict[str, int]:
        with self._lock:
            return dict(self._folders)

    def files(self) -> dict[str, str]:
        with self._lock:
            return dict(self._files)

    def resolve(self, file_id: str) -> Path | None:
        key = file_id.strip().casefold()
        with self._lock:
            if file_id in self._files:
                return Path(self._files[file_id])
            for fid, abs_path in self._files.items():
                if fid.casefold() == key:
                    return Path(abs_path)
        return None


class SessionAuditLog:
    """Appends structured JSONL audit records for every AI turn, proposal, and applied action."""

    def __init__(self, sessions_dir: Path) -> None:
        self.sessions_dir = sessions_dir
        self._lock = threading.Lock()

    def log(self, event_type: str, payload: dict[str, Any]) -> None:
        record = {"ts": utc_now_iso(), "event": event_type, **payload}
        line = json.dumps(record, ensure_ascii=False)
        path = self.sessions_dir / f"{date.today().isoformat()}.jsonl"
        with self._lock:
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("a", encoding="utf-8") as fh:
                fh.write(line + "\n")

    def recent(self, limit: int = 50) -> list[dict[str, Any]]:
        path = self.sessions_dir / f"{date.today().isoformat()}.jsonl"
        if not path.exists():
            return []
        try:
            lines = path.read_text(encoding="utf-8").splitlines()[-limit:]
            return [json.loads(line) for line in lines if line.strip()]
        except (OSError, json.JSONDecodeError):
            return []
