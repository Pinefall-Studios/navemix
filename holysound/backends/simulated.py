"""High-fidelity in-memory SimulatedBackend for zero-DAW development, demos, and automated evals."""

from __future__ import annotations

import copy
import math
import threading
import time
from pathlib import Path
from typing import Any

from holysound.audio import measure_file
from holysound.backends.base import BackendError, SessionBackend
from holysound.eq import default_flat_eq, merge_eq
from holysound.models import (
    TRACK_COLORS,
    ClipInfo,
    DeviceState,
    EqBand,
    EqFilterType,
    EqState,
    Locator,
    MasterState,
    MeterReading,
    MonitorMode,
    ReturnState,
    RoutingSide,
    SendLevel,
    SessionSnapshot,
    SongScene,
    TrackKind,
    TrackState,
)
from holysound.parts import classify_folder, default_keeps_key, folder_color

STOCK_DEVICES: dict[str, list[str]] = {
    "audio_effects": [
        "EQ Eight",
        "Compressor",
        "Glue Compressor",
        "Reverb",
        "Hybrid Reverb",
        "Delay",
        "Echo",
        "Auto Filter",
        "Utility",
        "Limiter",
        "Multiband Dynamics",
        "Gate",
        "Saturator",
        "Chorus-Ensemble",
        "De-Esser",
    ],
    "midi_effects": ["Arpeggiator", "Chord", "Scale", "Velocity"],
    "instruments": ["Grand Piano", "Wavetable", "Drift", "Electric", "Simpler"],
}

STOCK_PRESETS: dict[str, list[str]] = {
    "EQ Eight": ["Vocal Clarity", "Acoustic Warmth", "Low Cut 100Hz", "Drum Bus Punch"],
    "Compressor": ["Sustained Lead Vocal", "Gentle Vocal", "Acoustic Smooth", "Bass Tight", "Drum Glue"],
    "Glue Compressor": ["Mastering - Subtle Glue", "Drum Bus Parallel", "Mix Bus Gentle"],
    "Reverb": ["Sanctuary Hall", "Warm Plate", "Large Worship Wash", "Short Room"],
    "Hybrid Reverb": ["Shimmer Cathedral", "Warm Plate + Hall", "Intimate Room"],
    "Delay": ["Dotted Eighth Worship", "Quarter Note Slap", "Stereo Ping Pong"],
    "Echo": ["Analog Dotted Eighth", "Ambient Tape"],
    "Limiter": ["Ceiling -1dB", "Broadcast Safety"],
    "Gate": ["Vocal Mic Tight", "Tom Gate"],
    "De-Esser": ["Smooth Vocal Sibilance", "Crisp Lead"],
}

DEFAULT_DEVICE_MACROS: dict[str, dict[str, Any]] = {
    "Reverb": {"dry_wet_pct": 25.0, "decay_s": 2.4},
    "Hybrid Reverb": {"dry_wet_pct": 28.0, "decay_s": 3.2},
    "Delay": {"dry_wet_pct": 22.0, "delay_sync": "dotted 1/8", "feedback_pct": 35.0},
    "Echo": {"dry_wet_pct": 20.0, "delay_sync": "dotted 1/8", "feedback_pct": 38.0},
    "Compressor": {"intensity": "gentle"},
    "Glue Compressor": {"intensity": "gentle"},
}


def _make_default_sunday_state() -> SessionSnapshot:
    """Create a realistic Sunday worship session with subtle real-world issues ready to fix."""
    returns = [
        ReturnState(
            index=0,
            letter="A",
            name="A-Reverb",
            color="indigo",
            volume_db=-3.0,
            devices=[
                DeviceState(
                    name="Reverb",
                    preset="Sanctuary Hall",
                    macros={"dry_wet_pct": 100.0, "decay_s": 2.8},
                )
            ],
            eq=merge_eq(
                None,
                [
                    {"band": 1, "on": True, "type": "low cut", "freq_hz": 220.0},
                    {"band": 8, "on": True, "type": "high cut", "freq_hz": 7500.0},
                ],
                flat_first=True,
            ),
        ),
        ReturnState(
            index=1,
            letter="B",
            name="B-Delay",
            color="plum",
            volume_db=-5.0,
            devices=[
                DeviceState(
                    name="Delay",
                    preset="Dotted Eighth Worship",
                    macros={"dry_wet_pct": 100.0, "delay_sync": "dotted 1/8", "feedback_pct": 38.0},
                )
            ],
        ),
    ]

    def sends(rev: float = -70.0, dly: float = -70.0) -> list[SendLevel]:
        return [
            SendLevel(return_index=0, return_name="A-Reverb", level_db=rev),
            SendLevel(return_index=1, return_name="B-Delay", level_db=dly),
        ]

    scenes = [
        SongScene(
            index=0,
            name="Way Maker",
            bpm=68.0,
            key="E major",
            transpose=0,
            sections=[("Intro", 0.0), ("Verse 1", 16.0), ("Chorus", 48.0), ("Bridge", 96.0)],
        ),
        SongScene(
            index=1,
            name="Goodness of God",
            bpm=63.0,
            key="A major",
            transpose=0,
            sections=[("Intro", 0.0), ("Verse 1", 16.0), ("Chorus", 48.0), ("Bridge", 80.0)],
        ),
        SongScene(
            index=2,
            name="Gratitude",
            bpm=78.0,
            key="B major",
            transpose=0,
            sections=[("Intro", 0.0), ("Verse 1", 16.0), ("Chorus", 48.0), ("Bridge", 96.0)],
        ),
    ]

    def clips_for(name: str, loud: float = -18.0, active_scenes: tuple[int, ...] = (0, 1, 2)) -> list[ClipInfo]:
        out: list[ClipInfo] = []
        for idx in active_scenes:
            out.append(
                ClipInfo(
                    scene_index=idx,
                    name=f"{scenes[idx].name} - {name}",
                    length_sec=240.0,
                    gain_db=0.0,
                    active=True,
                    loud_dbfs=loud,
                )
            )
        return out

    # Intentionally include realistic Sunday defects so the volunteer / Expert Mode can catch them:
    # 1) Click routed to Main (classic disaster!)
    # 2) Acoustic has a harsh/tinny EQ curve (+8 dB @ 2.4 kHz, -14 dB @ 380 Hz)
    # 3) Lead Vocal sits slightly low (-8.5 dB) with no low cut
    # 4) Pastor Mic has Ext. In 2 but monitoring is Off
    tracks = [
        TrackState(
            index=0,
            name="Lead Vocal",
            folder="vocals",
            color="coral",
            color_rgb=TRACK_COLORS["coral"],
            volume_db=-8.5,
            pan=0.0,
            monitoring="in",
            record_arm=False,
            is_live_input=True,
            input=RoutingSide(type="Ext. In", channel="1"),
            output=RoutingSide(type="Master", channel=""),
            sends=sends(rev=-14.0, dly=-20.0),
            devices=[
                DeviceState(name="EQ Eight"),
                DeviceState(name="Compressor", preset="Gentle Vocal", macros={"intensity": "gentle"}),
            ],
            eq=default_flat_eq(),
            clips=clips_for("Lead Vocal", loud=-16.0),
        ),
        TrackState(
            index=1,
            name="Pastor Mic",
            folder="vocals",
            color="coral",
            color_rgb=TRACK_COLORS["coral"],
            volume_db=-4.0,
            pan=0.0,
            monitoring="off",
            record_arm=False,
            is_live_input=True,
            keeps_key=True,
            input=RoutingSide(type="Ext. In", channel="2"),
            output=RoutingSide(type="Master", channel=""),
            sends=sends(),
            devices=[DeviceState(name="EQ Eight"), DeviceState(name="Compressor", preset="Gentle Vocal")],
            eq=merge_eq(None, [{"band": 1, "on": True, "type": "low cut", "freq_hz": 110.0}], flat_first=True),
        ),
        TrackState(
            index=2,
            name="BGVs",
            folder="vocals",
            color="coral",
            color_rgb=TRACK_COLORS["coral"],
            volume_db=-7.0,
            pan=0.0,
            input=RoutingSide(type="No Input", channel=""),
            output=RoutingSide(type="Master", channel=""),
            sends=sends(rev=-12.0, dly=-24.0),
            devices=[DeviceState(name="EQ Eight")],
            eq=merge_eq(None, [{"band": 1, "on": True, "type": "low cut", "freq_hz": 120.0}], flat_first=True),
            clips=clips_for("BGVs", loud=-19.0),
        ),
        TrackState(
            index=3,
            name="Acoustic",
            folder="instruments",
            color="cobalt",
            color_rgb=TRACK_COLORS["cobalt"],
            volume_db=-5.0,
            pan=-0.15,
            monitoring="in",
            is_live_input=True,
            input=RoutingSide(type="Ext. In", channel="3"),
            output=RoutingSide(type="Master", channel=""),
            sends=sends(rev=-18.0),
            devices=[DeviceState(name="EQ Eight"), DeviceState(name="Compressor", preset="Acoustic Smooth")],
            eq=merge_eq(
                None,
                [
                    {"band": 1, "on": True, "type": "low cut", "freq_hz": 90.0},
                    {"band": 3, "on": True, "type": "bell", "freq_hz": 380.0, "gain_db": -14.0, "q": 2.2},
                    {"band": 5, "on": True, "type": "bell", "freq_hz": 2400.0, "gain_db": 8.0, "q": 4.8},
                ],
                flat_first=True,
            ),
            clips=clips_for("Acoustic", loud=-17.0),
        ),
        TrackState(
            index=4,
            name="Electric",
            folder="instruments",
            color="cobalt",
            color_rgb=TRACK_COLORS["cobalt"],
            volume_db=-5.5,
            pan=0.2,
            input=RoutingSide(type="No Input", channel=""),
            output=RoutingSide(type="Master", channel=""),
            sends=sends(rev=-16.0, dly=-18.0),
            devices=[DeviceState(name="EQ Eight")],
            eq=merge_eq(None, [{"band": 1, "on": True, "type": "low cut", "freq_hz": 100.0}], flat_first=True),
            clips=clips_for("Electric", loud=-17.5),
        ),
        TrackState(
            index=5,
            name="Keys",
            folder="instruments",
            color="cobalt",
            color_rgb=TRACK_COLORS["cobalt"],
            volume_db=-6.0,
            pan=0.0,
            input=RoutingSide(type="No Input", channel=""),
            output=RoutingSide(type="Master", channel=""),
            sends=sends(rev=-14.0),
            devices=[DeviceState(name="EQ Eight")],
            eq=default_flat_eq(),
            clips=clips_for("Keys", loud=-18.5),
        ),
        TrackState(
            index=6,
            name="Bass",
            folder="instruments",
            color="cobalt",
            color_rgb=TRACK_COLORS["cobalt"],
            volume_db=-4.5,
            pan=0.0,
            input=RoutingSide(type="No Input", channel=""),
            output=RoutingSide(type="Master", channel=""),
            sends=sends(),
            devices=[DeviceState(name="EQ Eight"), DeviceState(name="Compressor", preset="Bass Tight")],
            eq=merge_eq(None, [{"band": 1, "on": True, "type": "low cut", "freq_hz": 35.0}], flat_first=True),
            clips=clips_for("Bass", loud=-16.0),
        ),
        TrackState(
            index=7,
            name="Drums",
            folder="instruments",
            color="cobalt",
            color_rgb=TRACK_COLORS["cobalt"],
            volume_db=-4.0,
            pan=0.0,
            keeps_key=True,
            input=RoutingSide(type="No Input", channel=""),
            output=RoutingSide(type="Master", channel=""),
            sends=sends(rev=-26.0),
            devices=[DeviceState(name="EQ Eight"), DeviceState(name="Glue Compressor", preset="Drum Bus Parallel")],
            eq=merge_eq(None, [{"band": 1, "on": True, "type": "low cut", "freq_hz": 30.0}], flat_first=True),
            clips=clips_for("Drums", loud=-15.5),
        ),
        TrackState(
            index=8,
            name="Click",
            folder="playback",
            color="teal",
            color_rgb=TRACK_COLORS["teal"],
            volume_db=-6.0,
            pan=0.0,
            keeps_key=True,
            input=RoutingSide(type="No Input", channel=""),
            output=RoutingSide(type="Master", channel=""),  # Intentional Sunday bug for demo/eval!
            sends=sends(),
            clips=clips_for("Click", loud=-14.0),
        ),
        TrackState(
            index=9,
            name="Guide",
            folder="playback",
            color="teal",
            color_rgb=TRACK_COLORS["teal"],
            volume_db=-6.0,
            pan=0.0,
            keeps_key=True,
            input=RoutingSide(type="No Input", channel=""),
            output=RoutingSide(type="Ext. Out", channel="3/4 (Band IEM)"),
            sends=sends(),
            clips=clips_for("Guide", loud=-16.0),
        ),
    ]

    return SessionSnapshot(
        backend="simulated",
        connected=True,
        tempo=68.0,
        time_sig_num=4,
        time_sig_den=4,
        is_playing=False,
        active_scene_index=0,
        tracks=tracks,
        returns=returns,
        master=MasterState(volume_db=0.0),
        scenes=scenes,
        locators=[
            Locator(index=0, name="Intro", time_beats=0.0),
            Locator(index=1, name="Verse 1", time_beats=16.0),
            Locator(index=2, name="Chorus", time_beats=48.0),
        ],
        stock_devices=STOCK_DEVICES,
    )


class SimulatedBackend(SessionBackend):
    """Thread-safe in-memory DAW simulator with dynamic meters, undo stack, and full feature parity."""

    name = "simulated"

    def __init__(self, initial_state: SessionSnapshot | None = None, *, empty: bool = False) -> None:
        self._lock = threading.RLock()
        if initial_state is not None:
            self._state = initial_state.model_copy(deep=True)
        elif empty:
            self._state = SessionSnapshot(
                backend="simulated",
                connected=True,
                returns=[
                    ReturnState(index=0, letter="A", name="A-Reverb", color="indigo", volume_db=-4.0),
                    ReturnState(index=1, letter="B", name="B-Delay", color="plum", volume_db=-6.0),
                ],
                stock_devices=STOCK_DEVICES,
            )
        else:
            self._state = _make_default_sunday_state()
        self._undo_stack: list[SessionSnapshot] = []
        self._meter_acc: dict[str, list[float]] = {}

    def _push_undo(self) -> None:
        self._undo_stack.append(self._state.model_copy(deep=True))
        if len(self._undo_stack) > 40:
            self._undo_stack.pop(0)

    def _reindex(self) -> None:
        for i, tr in enumerate(self._state.tracks):
            tr.index = i
        for i, ret in enumerate(self._state.returns):
            ret.index = i
            ret.letter = chr(ord("A") + i)
        for i, sc in enumerate(self._state.scenes):
            sc.index = i
        self._state.locators.sort(key=lambda l: l.time_beats)
        for i, loc in enumerate(self._state.locators):
            loc.index = i

    def _get_strip(self, index: int, is_return: bool) -> TrackState | ReturnState:
        seq = self._state.returns if is_return else self._state.tracks
        if index < 0 or index >= len(seq):
            kind = "return" if is_return else "track"
            raise BackendError(f"No {kind} at position {index + 1}.")
        return seq[index]

    def _compute_meters(self) -> None:
        """Compute physically grounded post-fader meter levels (0..1) for every channel."""
        now = time.monotonic()
        any_solo = any(t.solo for t in self._state.tracks) or any(r.solo for r in self._state.returns)
        active_scene = self._state.active_scene_index
        master_power = 0.0
        return_powers = [0.0 for _ in self._state.returns]

        for idx, tr in enumerate(self._state.tracks):
            audible = not tr.mute and (not any_solo or tr.solo)
            source_db: float | None = None

            if self._state.is_playing and active_scene is not None:
                clip = next((c for c in tr.clips if c.scene_index == active_scene and c.active), None)
                if clip is not None:
                    base = clip.loud_dbfs if clip.loud_dbfs is not None else -18.0
                    source_db = base + clip.gain_db
            elif tr.input.type == "Ext. In" and (tr.monitoring == "in" or tr.record_arm):
                # Subtle live room signal on armed/monitored inputs even when transport stopped
                source_db = -30.0

            if audible and source_db is not None and tr.volume_db > -69.5:
                # Subtle musical modulation per track
                wobble = 2.8 * math.sin(now * (2.7 + idx * 0.63) + idx * 1.3) + 1.4 * math.cos(now * 6.1 + idx)
                post_db = source_db + tr.volume_db + wobble
                # Map -54 dBFS .. 0 dBFS onto 0.0 .. 1.0 meter scale
                norm = max(0.0, min(1.05, (post_db + 54.0) / 54.0))
                clipping = post_db >= -0.3
                tr.meter = MeterReading(
                    peak=round(min(1.0, norm), 3),
                    average=round(min(1.0, norm * 0.78), 3),
                    clipping=clipping,
                )
                lin_p = 10.0 ** (post_db / 10.0)
                if tr.output.type == "Master":
                    master_power += lin_p
                for s in tr.sends:
                    if s.level_db > -69.5 and 0 <= s.return_index < len(return_powers):
                        return_powers[s.return_index] += lin_p * (10.0 ** (s.level_db / 10.0))
            else:
                tr.meter = MeterReading(peak=0.0, average=0.0, clipping=False)

            self._meter_acc.setdefault(f"t:{tr.name}", []).append(tr.meter.peak)

        for r_idx, ret in enumerate(self._state.returns):
            audible = not ret.mute and (not any_solo or ret.solo)
            rp = return_powers[r_idx]
            if audible and rp > 1e-9 and ret.volume_db > -69.5:
                ret_db = 10.0 * math.log10(rp) + ret.volume_db
                norm = max(0.0, min(1.05, (ret_db + 54.0) / 54.0))
                ret.meter = MeterReading(
                    peak=round(min(1.0, norm), 3),
                    average=round(min(1.0, norm * 0.82), 3),
                    clipping=ret_db >= -0.3,
                )
                if ret.output.type == "Master":
                    master_power += 10.0 ** (ret_db / 10.0)
            else:
                ret.meter = MeterReading(peak=0.0, average=0.0, clipping=False)
            self._meter_acc.setdefault(f"r:{ret.name}", []).append(ret.meter.peak)

        if master_power > 1e-9:
            m_db = 10.0 * math.log10(master_power) + self._state.master.volume_db
            m_norm = max(0.0, min(1.05, (m_db + 54.0) / 54.0))
            self._state.master.meter = MeterReading(
                peak=round(min(1.0, m_norm), 3),
                average=round(min(1.0, m_norm * 0.8), 3),
                clipping=m_db >= -0.3,
            )
        else:
            self._state.master.meter = MeterReading(peak=0.0, average=0.0, clipping=False)
        self._meter_acc.setdefault("master", []).append(self._state.master.meter.peak)

    def ping(self) -> bool:
        return True

    def snapshot(self) -> SessionSnapshot:
        with self._lock:
            self._compute_meters()
            return self._state.model_copy(deep=True)

    def live_meters(self) -> dict[str, Any]:
        with self._lock:
            self._compute_meters()
            return {
                "fresh": True,
                "tracks": [t.meter.model_dump() for t in self._state.tracks],
                "returns": [r.meter.model_dump() for r in self._state.returns],
                "master": self._state.master.meter.model_dump(),
            }

    def reset_meters(self) -> None:
        with self._lock:
            self._meter_acc.clear()

    def get_meters(self) -> dict[str, Any]:
        with self._lock:
            self._compute_meters()
            rows: list[dict[str, Any]] = []
            for tr in self._state.tracks:
                samples = self._meter_acc.get(f"t:{tr.name}", [tr.meter.peak])
                rows.append(
                    {
                        "kind": "track",
                        "index": tr.index,
                        "name": tr.name,
                        "peak": round(max(samples), 3),
                        "average": round(sum(samples) / max(1, len(samples)), 3),
                        "clipping": tr.meter.clipping,
                    }
                )
            for ret in self._state.returns:
                samples = self._meter_acc.get(f"r:{ret.name}", [ret.meter.peak])
                rows.append(
                    {
                        "kind": "return",
                        "index": ret.index,
                        "name": ret.name,
                        "peak": round(max(samples), 3),
                        "average": round(sum(samples) / max(1, len(samples)), 3),
                        "clipping": ret.meter.clipping,
                    }
                )
            msamples = self._meter_acc.get("master", [self._state.master.meter.peak])
            rows.append(
                {
                    "kind": "master",
                    "index": 0,
                    "name": "Master",
                    "peak": round(max(msamples), 3),
                    "average": round(sum(msamples) / max(1, len(msamples)), 3),
                    "clipping": self._state.master.meter.clipping,
                }
            )
            return {"tracks": rows}

    def create_track(self, name: str, kind: TrackKind = "audio") -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            folder = classify_folder(name)
            color = folder_color(folder)
            sends = [
                SendLevel(return_index=r.index, return_name=r.name, level_db=-70.0)
                for r in self._state.returns
            ]
            tr = TrackState(
                index=len(self._state.tracks),
                name=name,
                kind=kind,
                folder=folder,
                color=color,
                color_rgb=TRACK_COLORS[color],
                input=RoutingSide(type="No Input", channel=""),
                output=RoutingSide(type="Master", channel=""),
                sends=sends,
                keeps_key=default_keeps_key(name),
            )
            self._state.tracks.append(tr)
            return {"index": tr.index, "name": tr.name}

    def create_return(self, name: str) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            idx = len(self._state.returns)
            letter = chr(ord("A") + idx)
            full_name = name if name.startswith(f"{letter}-") else f"{letter}-{name}"
            ret = ReturnState(index=idx, letter=letter, name=full_name, color="indigo", volume_db=-4.0)
            self._state.returns.append(ret)
            for tr in self._state.tracks:
                tr.sends.append(SendLevel(return_index=idx, return_name=full_name, level_db=-70.0))
            return {"index": idx, "name": full_name}

    def rename_track(self, track_index: int, new_name: str, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            old_name = strip.name
            strip.name = new_name
            if is_return:
                for tr in self._state.tracks:
                    for s in tr.sends:
                        if s.return_index == track_index:
                            s.return_name = new_name
            return {"index": track_index, "old_name": old_name, "name": new_name}

    def delete_track(self, track_index: int, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            name = strip.name
            if is_return:
                self._state.returns.pop(track_index)
                for tr in self._state.tracks:
                    tr.sends = [s for s in tr.sends if s.return_index != track_index]
                    for i, s in enumerate(tr.sends):
                        s.return_index = i
            else:
                self._state.tracks.pop(track_index)
            self._reindex()
            return {"index": track_index, "name": name}

    def set_track_color(self, track_index: int, color_name: str, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            if color_name not in TRACK_COLORS:
                raise BackendError(f"Unknown color '{color_name}'.")
            strip.color = color_name
            if isinstance(strip, TrackState):
                strip.color_rgb = TRACK_COLORS[color_name]
            return {"index": track_index, "color": color_name}

    def set_volume(self, track_index: int, db: float, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            strip.volume_db = round(max(-70.0, min(6.0, float(db))), 2)
            return {"volume_db": strip.volume_db}

    def set_pan(self, track_index: int, pan: float, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            strip.pan = round(max(-1.0, min(1.0, float(pan))), 3)
            return {"pan": strip.pan}

    def set_mute(self, track_index: int, on: bool, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            strip.mute = bool(on)
            return {"mute": strip.mute}

    def set_solo(self, track_index: int, on: bool, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            strip.solo = bool(on)
            return {"solo": strip.solo}

    def set_send(self, track_index: int, return_index: int, db: float, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            if is_return:
                raise BackendError("Shared effect tracks don't send to other effects here.")
            tr = self._get_strip(track_index, False)
            assert isinstance(tr, TrackState)
            if return_index < 0 or return_index >= len(tr.sends):
                raise BackendError(f"No shared effect at slot {return_index + 1}.")
            tr.sends[return_index].level_db = round(max(-70.0, min(6.0, float(db))), 2)
            return {"level_db": tr.sends[return_index].level_db}

    def set_record_arm(self, track_index: int, on: bool) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            tr = self._get_strip(track_index, False)
            assert isinstance(tr, TrackState)
            tr.record_arm = bool(on)
            return {"record_arm": tr.record_arm}

    def set_monitoring(self, track_index: int, mode: MonitorMode) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            tr = self._get_strip(track_index, False)
            assert isinstance(tr, TrackState)
            tr.monitoring = mode
            return {"monitoring": tr.monitoring}

    def set_input(self, track_index: int, input_type: str, channel: str = "") -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            tr = self._get_strip(track_index, False)
            assert isinstance(tr, TrackState)
            tr.input = RoutingSide(type=input_type, channel=channel)
            tr.is_live_input = input_type == "Ext. In"
            return {"input": tr.input.model_dump()}

    def set_output(
        self, track_index: int, output_type: str, channel: str = "", is_return: bool = False
    ) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            strip.output = RoutingSide(type=output_type, channel=channel)
            return {"output": strip.output.model_dump()}

    def list_presets(self, device_name: str) -> list[str]:
        for name, presets in STOCK_PRESETS.items():
            if name.casefold() == device_name.strip().casefold():
                return list(presets)
        return []

    def _canonical_device_name(self, device_name: str) -> str:
        low = device_name.strip().casefold()
        for group in STOCK_DEVICES.values():
            for name in group:
                if name.casefold() == low:
                    return name
        raise BackendError(f'No stock device named "{device_name}".')

    def load_device(
        self, track_index: int, device_name: str, preset: str | None = None, is_return: bool = False
    ) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            canon = self._canonical_device_name(device_name)
            actual_preset: str | None = None
            note = ""
            if preset:
                avail = self.list_presets(canon)
                matched = next((p for p in avail if p.casefold() == preset.strip().casefold()), None)
                if matched:
                    actual_preset = matched
                else:
                    note = f'preset "{preset}" not found, used default'
            macros = copy.deepcopy(DEFAULT_DEVICE_MACROS.get(canon, {}))
            strip.devices.append(DeviceState(name=canon, preset=actual_preset, macros=macros))
            if canon == "EQ Eight" and strip.eq is None:
                strip.eq = default_flat_eq()
            return {"device": canon, "preset": actual_preset, "note": note}

    def remove_device(self, track_index: int, device_name: str, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            low = device_name.strip().casefold()
            for i in range(len(strip.devices) - 1, -1, -1):
                if strip.devices[i].name.casefold() == low:
                    removed = strip.devices.pop(i)
                    if removed.name == "EQ Eight" and not any(d.name == "EQ Eight" for d in strip.devices):
                        strip.eq = None
                    return {"removed": removed.name}
            have = ", ".join(d.name for d in strip.devices) or "none"
            raise BackendError(f'No "{device_name}" on "{strip.name}" (has: {have}).')

    def set_effect_macro(
        self,
        track_index: int,
        device_name: str,
        macro_name: str,
        value: Any,
        is_return: bool = False,
    ) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            low = device_name.strip().casefold()
            dev = next((d for d in reversed(strip.devices) if d.name.casefold() == low), None)
            if dev is None:
                raise BackendError(f'No "{device_name}" loaded on "{strip.name}".')
            dev.macros[macro_name] = value
            return {"device": dev.name, "macro": macro_name, "value": value}

    def set_eq_band(
        self,
        track_index: int,
        band: int,
        *,
        on: bool | None = None,
        filter_type: EqFilterType | None = None,
        freq_hz: float | None = None,
        gain_db: float | None = None,
        q: float | None = None,
        is_return: bool = False,
    ) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            if strip.eq is None:
                strip.eq = default_flat_eq()
                if not any(d.name == "EQ Eight" for d in strip.devices):
                    strip.devices.insert(0, DeviceState(name="EQ Eight"))
            upd: dict[str, Any] = {"band": band}
            if on is not None:
                upd["on"] = on
            if filter_type is not None:
                upd["type"] = filter_type
            if freq_hz is not None:
                upd["freq_hz"] = freq_hz
            if gain_db is not None:
                upd["gain_db"] = gain_db
            if q is not None:
                upd["q"] = q
            strip.eq = merge_eq(strip.eq, [upd], flat_first=False)
            b = next(x for x in strip.eq.bands if x.band == band)
            return b.model_dump()

    def reset_eq(self, track_index: int, is_return: bool = False) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            strip = self._get_strip(track_index, is_return)
            strip.eq = default_flat_eq()
            if not any(d.name == "EQ Eight" for d in strip.devices):
                strip.devices.insert(0, DeviceState(name="EQ Eight"))
            return {"eq": strip.eq.model_dump()}

    def set_tempo(self, bpm: float) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            self._state.tempo = round(max(20.0, min(300.0, float(bpm))), 1)
            return {"tempo": self._state.tempo}

    def play(self) -> dict[str, Any]:
        with self._lock:
            self._state.is_playing = True
            if self._state.active_scene_index is None and self._state.scenes:
                self._state.active_scene_index = 0
                self._state.scenes[0].is_playing = True
            return {"is_playing": True}

    def stop(self) -> dict[str, Any]:
        with self._lock:
            self._state.is_playing = False
            for sc in self._state.scenes:
                sc.is_playing = False
            for tr in self._state.tracks:
                for c in tr.clips:
                    c.is_playing = False
            return {"is_playing": False}

    def create_scene(self, name: str, bpm: float | None = None, index: int | None = None) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            target = len(self._state.scenes) if index is None else max(0, min(len(self._state.scenes), index))
            # Shift clips at or after target down by 1
            for tr in self._state.tracks:
                for c in tr.clips:
                    if c.scene_index >= target:
                        c.scene_index += 1
            sc = SongScene(index=target, name=name, bpm=round(bpm, 1) if bpm else None)
            self._state.scenes.insert(target, sc)
            self._reindex()
            return sc.model_dump()

    def move_scene(self, scene_index: int, to_index: int) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            n = len(self._state.scenes)
            if scene_index < 0 or scene_index >= n or to_index < 0 or to_index >= n:
                raise BackendError("Song position is out of range.")
            sc = self._state.scenes.pop(scene_index)
            self._state.scenes.insert(to_index, sc)
            for tr in self._state.tracks:
                for c in tr.clips:
                    if c.scene_index == scene_index:
                        c.scene_index = to_index
                    elif scene_index < c.scene_index <= to_index:
                        c.scene_index -= 1
                    elif to_index <= c.scene_index < scene_index:
                        c.scene_index += 1
            self._reindex()
            return self._state.scenes[to_index].model_dump()

    def update_scene(
        self, scene_index: int, name: str | None = None, bpm: float | None = None, key: str | None = None
    ) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            if scene_index < 0 or scene_index >= len(self._state.scenes):
                raise BackendError(f"No song at slot {scene_index + 1}.")
            sc = self._state.scenes[scene_index]
            if name is not None:
                sc.name = name
            if bpm is not None:
                sc.bpm = round(float(bpm), 1)
            if key is not None:
                sc.key = key
            return sc.model_dump()

    def delete_scene(self, scene_index: int) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            if scene_index < 0 or scene_index >= len(self._state.scenes):
                raise BackendError(f"No song at slot {scene_index + 1}.")
            removed = self._state.scenes.pop(scene_index)
            for tr in self._state.tracks:
                tr.clips = [c for c in tr.clips if c.scene_index != scene_index]
                for c in tr.clips:
                    if c.scene_index > scene_index:
                        c.scene_index -= 1
            if self._state.active_scene_index == scene_index:
                self._state.active_scene_index = 0 if self._state.scenes else None
            self._reindex()
            return {"deleted": removed.name}

    def fire_scene(self, scene_index: int) -> dict[str, Any]:
        with self._lock:
            if scene_index < 0 or scene_index >= len(self._state.scenes):
                raise BackendError(f"No song at slot {scene_index + 1}.")
            sc = self._state.scenes[scene_index]
            self._state.active_scene_index = scene_index
            self._state.is_playing = True
            if sc.bpm is not None:
                self._state.tempo = sc.bpm
            for s in self._state.scenes:
                s.is_playing = s.index == scene_index
            for tr in self._state.tracks:
                for c in tr.clips:
                    c.is_playing = c.scene_index == scene_index and c.active
            return {"scene_index": scene_index, "name": sc.name, "tempo": self._state.tempo}

    def next_scene(self) -> dict[str, Any]:
        with self._lock:
            if not self._state.scenes:
                raise BackendError("There are no songs in the set yet.")
            cur = -1 if self._state.active_scene_index is None else self._state.active_scene_index
            nxt = (cur + 1) % len(self._state.scenes)
            return self.fire_scene(nxt)

    def transpose_scene(
        self, scene_index: int, semitones: int, skip_tracks: list[int] | None = None
    ) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            if scene_index < 0 or scene_index >= len(self._state.scenes):
                raise BackendError(f"No song at slot {scene_index + 1}.")
            if semitones < -12 or semitones > 12:
                raise BackendError("Transpose must be between -12 and +12 semitones.")
            skip = set(skip_tracks or [])
            shifted = 0
            kept = 0
            for tr in self._state.tracks:
                clip = next((c for c in tr.clips if c.scene_index == scene_index), None)
                if clip is None:
                    continue
                if tr.index in skip or tr.keeps_key:
                    clip.pitch_semitones = 0
                    clip.warped = False
                    kept += 1
                else:
                    clip.pitch_semitones = int(semitones)
                    clip.warped = semitones != 0
                    shifted += 1
            if shifted == 0 and kept == 0:
                raise BackendError(f'"{self._state.scenes[scene_index].name}" has no audio clips to transpose.')
            sc = self._state.scenes[scene_index]
            sc.transpose = int(semitones)
            return {"scene": sc.name, "semitones": int(semitones), "clips": shifted, "kept": kept}

    def import_audio(
        self,
        track_index: int,
        scene_index: int,
        file_path: str,
        name: str | None = None,
        gain_db: float = 0.0,
    ) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            tr = self._get_strip(track_index, False)
            assert isinstance(tr, TrackState)
            if scene_index < 0 or scene_index >= len(self._state.scenes):
                raise BackendError(f"No song at slot {scene_index + 1}.")
            if any(c.scene_index == scene_index for c in tr.clips):
                raise BackendError(
                    f'"{tr.name}" already has a clip in "{self._state.scenes[scene_index].name}".'
                )
            p = Path(file_path)
            secs = 180.0
            loud = -18.0
            if p.exists():
                m = measure_file(p)
                if m.measured:
                    secs = m.seconds
                    if m.loud_p90_dbfs is not None:
                        loud = m.loud_p90_dbfs
            clip = ClipInfo(
                scene_index=scene_index,
                name=name or p.stem,
                file_path=str(p),
                length_sec=secs,
                gain_db=round(max(-70.0, min(24.0, float(gain_db))), 2),
                active=True,
                loud_dbfs=loud,
            )
            tr.clips.append(clip)
            return clip.model_dump()

    def set_clip_gain(self, track_index: int, scene_index: int, db: float) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            tr = self._get_strip(track_index, False)
            assert isinstance(tr, TrackState)
            clip = next((c for c in tr.clips if c.scene_index == scene_index), None)
            if clip is None:
                raise BackendError(f'No clip on "{tr.name}" for that song.')
            clip.gain_db = round(max(-70.0, min(24.0, float(db))), 2)
            return {"gain_db": clip.gain_db}

    def set_clip_active(self, track_index: int, scene_index: int, on: bool) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            tr = self._get_strip(track_index, False)
            assert isinstance(tr, TrackState)
            clip = next((c for c in tr.clips if c.scene_index == scene_index), None)
            if clip is None:
                raise BackendError(f'No clip on "{tr.name}" for that song.')
            clip.active = bool(on)
            return {"active": clip.active}

    def delete_clip(self, track_index: int, scene_index: int) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            tr = self._get_strip(track_index, False)
            assert isinstance(tr, TrackState)
            before = len(tr.clips)
            tr.clips = [c for c in tr.clips if c.scene_index != scene_index]
            if len(tr.clips) == before:
                raise BackendError(f'No clip on "{tr.name}" for that song.')
            return {"deleted": True}

    def add_locator(self, time_beats: float, name: str) -> dict[str, Any]:
        with self._lock:
            self._push_undo()
            loc = Locator(index=len(self._state.locators), name=name, time_beats=float(time_beats))
            self._state.locators.append(loc)
            self._reindex()
            return loc.model_dump()

    def jump_to_locator(self, locator_index: int) -> dict[str, Any]:
        with self._lock:
            if locator_index < 0 or locator_index >= len(self._state.locators):
                raise BackendError(f"No section marker at {locator_index + 1}.")
            loc = self._state.locators[locator_index]
            return loc.model_dump()

    def undo(self) -> dict[str, Any]:
        with self._lock:
            if not self._undo_stack:
                raise BackendError("Nothing left to undo.")
            self._state = self._undo_stack.pop()
            return {"undone": True}
