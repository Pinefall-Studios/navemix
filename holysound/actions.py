"""Typed intent-only Action schema, volunteer-friendly wording, safety flags, and deterministic Executor."""

from __future__ import annotations

import re
import time
from pathlib import Path
from typing import Annotated, Any, Callable, ClassVar, Literal, Union

from pydantic import BaseModel, Field, model_validator

from holysound.audio import AudioFileError, mixdown_stems
from holysound.backends.base import BackendError, BackendUnavailable, SessionBackend
from holysound.eq import describe_eq, merge_eq
from holysound.models import (
    TRACK_COLORS,
    EqFilterType,
    FolderKey,
    MonitorMode,
    RiskLevel,
    SessionSnapshot,
    SongScene,
    TrackKind,
    TrackState,
    ReturnState,
    format_level,
    format_pan,
)
from holysound.parts import (
    classify_folder,
    detect_stereo_pairs,
    folder_color,
    is_timecode_name,
    part_for,
    starting_fader_db,
)
from holysound.storage import FolderMemory, ImportMemory, SongMixMemory

ColorName = Literal[
    "coral", "crimson", "amber", "gold", "sage", "teal", "sky", "cobalt", "indigo", "plum", "slate", "sand"
]
OutputDest = Literal["Master", "Ext. Out", "Sends Only"]
DelaySync = Literal["1/4", "dotted 1/8", "1/8", "1/8 triplet", "1/16"]
CompIntensity = Literal["gentle", "moderate", "firm"]


class ActionFailed(Exception):
    """Plain-English explanation of why an action could not complete."""


class DeviceRequest(BaseModel):
    device: str = Field(..., description="Stock audio effect name, e.g. 'EQ Eight', 'Compressor', 'Reverb', 'Delay'")
    preset: str | None = Field(None, description="Optional stock preset name")


class OutputRequest(BaseModel):
    destination: OutputDest = Field(..., description="'Master' (main speakers), 'Ext. Out' (in-ears/aux), or 'Sends Only'")
    channel: str = Field("", description="External output channel when destination is 'Ext. Out', e.g. '3/4 (Band IEM)'")


class EqBandPatch(BaseModel):
    band: int = Field(..., ge=1, le=8)
    on: bool = True
    type: EqFilterType | None = None
    freq_hz: float | None = Field(None, ge=20.0, le=20000.0)
    gain_db: float | None = Field(None, ge=-12.0, le=9.0, description="Safe musical EQ range (-12..+9 dB)")
    q: float | None = Field(None, ge=0.3, le=8.0)


class BaseAction(BaseModel):
    destructive: ClassVar[bool] = False
    audible: ClassVar[bool] = False

    def is_audible(self) -> bool:
        return self.audible

    def risk(self) -> RiskLevel:
        if self.destructive:
            return "destructive"
        if self.is_audible():
            return "audible"
        return "safe"

    def describe(self) -> str:
        raise NotImplementedError

    def run(self, ex: Executor) -> str:
        raise NotImplementedError


class AddTrack(BaseAction):
    action: Literal["add_track"] = "add_track"
    name: str = Field(..., min_length=1, max_length=64)
    kind: TrackKind = "audio"
    input: str | None = Field(None, description="Hardware input like '1' or '1/2'; omit for playback tracks")
    output: OutputRequest | None = None
    monitoring: MonitorMode | None = Field(None, description="'in' for live mics, 'off' for playback")
    volume_db: float | None = Field(None, ge=-70.0, le=6.0)
    pan: float | None = Field(None, ge=-1.0, le=1.0)
    color: ColorName | None = None
    devices: list[DeviceRequest] = Field(default_factory=list)

    def describe(self) -> str:
        bits = [f'Add {self.kind} track "{self.name}"']
        if self.input:
            bits.append(f"from Input {self.input}")
        if self.output:
            dest = "Main speakers" if self.output.destination == "Master" else f"{self.output.destination} {self.output.channel}".strip()
            bits.append(f"to {dest}")
        if self.devices:
            bits.append("with " + ", ".join(d.device for d in self.devices))
        return " ".join(bits) + "."

    def run(self, ex: Executor) -> str:
        created = ex.backend.create_track(self.name, self.kind)
        idx = created["index"]
        ex.invalidate()
        ex.touch(self.name)
        notes: list[str] = []

        if self.input:
            ex.try_step(notes, lambda: ex.backend.set_input(idx, "Ext. In", self.input or ""))
            mon = self.monitoring or "in"
            ex.try_step(notes, lambda: ex.backend.set_monitoring(idx, mon))
        elif self.monitoring is not None:
            ex.try_step(notes, lambda: ex.backend.set_monitoring(idx, self.monitoring))

        if self.output:
            ex.try_step(notes, lambda: ex.backend.set_output(idx, self.output.destination, self.output.channel))

        vol = self.volume_db if self.volume_db is not None else ex.new_track_fader_db
        if vol is not None:
            ex.try_step(notes, lambda: ex.backend.set_volume(idx, vol))
        if self.pan is not None:
            ex.try_step(notes, lambda: ex.backend.set_pan(idx, self.pan))
        if self.color is not None:
            ex.try_step(notes, lambda: ex.backend.set_track_color(idx, self.color))
        if is_timecode_name(self.name):
            ex.try_step(notes, lambda: ex.backend.set_mute(idx, True))
        for dev in self.devices:
            ex.try_step(notes, lambda d=dev: ex.backend.load_device(idx, d.device, d.preset))

        ex.invalidate()
        base = f'Added "{self.name}".'
        return f"{base} But {'; '.join(notes)}." if notes else base


class AddReturn(BaseAction):
    action: Literal["add_return"] = "add_return"
    name: str = Field(..., min_length=1, max_length=48)
    devices: list[DeviceRequest] = Field(default_factory=list)

    def describe(self) -> str:
        dev = f" with {', '.join(d.device for d in self.devices)}" if self.devices else ""
        return f'Add shared effect "{self.name}"{dev}.'

    def run(self, ex: Executor) -> str:
        res = ex.backend.create_return(self.name)
        idx = res["index"]
        ex.invalidate()
        notes: list[str] = []
        for dev in self.devices:
            ex.try_step(notes, lambda d=dev: ex.backend.load_device(idx, d.device, d.preset, is_return=True))
        ex.invalidate()
        base = f'Added shared effect "{res["name"]}".'
        return f"{base} But {'; '.join(notes)}." if notes else base


class RenameTrack(BaseAction):
    action: Literal["rename_track"] = "rename_track"
    track: str
    new_name: str = Field(..., min_length=1, max_length=64)

    def describe(self) -> str:
        return f'Rename "{self.track}" to "{self.new_name}".'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        old = strip.name
        ex.backend.rename_track(strip.index, self.new_name, is_return=is_ret)
        if ex.folders and not is_ret:
            ex.folders.rename(old, self.new_name)
        ex.invalidate()
        ex.touch(self.new_name)
        return f'Renamed "{old}" to "{self.new_name}".'


class DeleteTrack(BaseAction):
    destructive: ClassVar[bool] = True
    action: Literal["delete_track"] = "delete_track"
    track: str

    def describe(self) -> str:
        return f'Remove track "{self.track}" from the set.'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        name = strip.name
        ex.backend.delete_track(strip.index, is_return=is_ret)
        ex.invalidate()
        return f'Removed "{name}" (Undo brings it back).'


class SetVolume(BaseAction):
    action: Literal["set_volume"] = "set_volume"
    track: str
    db: float | None = Field(None, ge=-70.0, le=6.0)
    by_db: float | None = Field(None, ge=-36.0, le=24.0)
    song: str | None = Field(None, description="Optional song name to change volume only in that song's mix")

    @model_validator(mode="after")
    def _one_of(self) -> SetVolume:
        if (self.db is None) == (self.by_db is None):
            raise ValueError("Provide either 'db' or 'by_db', not both.")
        return self

    def describe(self) -> str:
        in_song = f' in "{self.song}"' if self.song else ""
        if self.by_db is not None:
            direction = "up" if self.by_db >= 0 else "down"
            return f'Turn "{self.track}" {direction} {abs(self.by_db):.1f} dB{in_song}.'
        return f'Set "{self.track}" to {format_level(self.db)}{in_song}.'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        target_db = self.db
        if self.by_db is not None:
            cur = ex.current_track_volume(strip, self.song)
            target_db = max(-70.0, min(6.0, cur + self.by_db))
        assert target_db is not None

        if ex.is_other_song(self.song) and not is_ret:
            assert self.song is not None and ex.mixes is not None
            ex.mixes.update_track_in_song(
                self.song, strip.name, volume_db=round(target_db, 2), fallback_snapshot=ex.snap()
            )
            return f'Saved "{strip.name}" at {format_level(target_db)} for "{self.song}".'

        res = ex.backend.set_volume(strip.index, target_db, is_return=is_ret)
        ex.invalidate()
        ex.touch(strip.name)
        if ex.mixes and ex.mixes.current_song and not is_ret:
            ex.mixes.update_track_in_song(
                ex.mixes.current_song, strip.name, volume_db=res["volume_db"], fallback_snapshot=ex.snap()
            )
        return f'Set "{strip.name}" to {format_level(res["volume_db"])}.'


class SetPan(BaseAction):
    action: Literal["set_pan"] = "set_pan"
    track: str
    pan: float = Field(..., ge=-1.0, le=1.0)
    song: str | None = None

    def describe(self) -> str:
        in_song = f' in "{self.song}"' if self.song else ""
        return f'Set "{self.track}" balance to {format_pan(self.pan)}{in_song}.'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        if ex.is_other_song(self.song) and not is_ret:
            assert self.song is not None and ex.mixes is not None
            ex.mixes.update_track_in_song(self.song, strip.name, pan=self.pan, fallback_snapshot=ex.snap())
            return f'Saved "{strip.name}" balance at {format_pan(self.pan)} for "{self.song}".'
        ex.backend.set_pan(strip.index, self.pan, is_return=is_ret)
        ex.invalidate()
        ex.touch(strip.name)
        if ex.mixes and ex.mixes.current_song and not is_ret:
            ex.mixes.update_track_in_song(
                ex.mixes.current_song, strip.name, pan=self.pan, fallback_snapshot=ex.snap()
            )
        return f'Set "{strip.name}" balance to {format_pan(self.pan)}.'


class SetMute(BaseAction):
    action: Literal["set_mute"] = "set_mute"
    track: str
    on: bool
    song: str | None = None

    def describe(self) -> str:
        verb = "Mute" if self.on else "Unmute"
        in_song = f' in "{self.song}"' if self.song else ""
        return f'{verb} "{self.track}"{in_song}.'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        if ex.is_other_song(self.song) and not is_ret:
            assert self.song is not None and ex.mixes is not None
            ex.mixes.update_track_in_song(self.song, strip.name, mute=self.on, fallback_snapshot=ex.snap())
            state = "left out" if self.on else "playing"
            return f'Marked "{strip.name}" as {state} in "{self.song}".'
        ex.backend.set_mute(strip.index, self.on, is_return=is_ret)
        ex.invalidate()
        ex.touch(strip.name)
        if ex.mixes and ex.mixes.current_song and not is_ret:
            ex.mixes.update_track_in_song(
                ex.mixes.current_song, strip.name, mute=self.on, fallback_snapshot=ex.snap()
            )
        return f'{"Muted" if self.on else "Unmuted"} "{strip.name}".'


class SetSolo(BaseAction):
    action: Literal["set_solo"] = "set_solo"
    track: str
    on: bool

    def describe(self) -> str:
        return f'{"Solo" if self.on else "Unsolo"} "{self.track}".'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        ex.backend.set_solo(strip.index, self.on, is_return=is_ret)
        ex.invalidate()
        ex.touch(strip.name)
        return f'{"Soloed" if self.on else "Unsoloed"} "{strip.name}".'


class SetMonitoring(BaseAction):
    action: Literal["set_monitoring"] = "set_monitoring"
    track: str
    mode: MonitorMode

    def describe(self) -> str:
        labels = {"in": "Live In", "auto": "Auto", "off": "Off"}
        return f'Set input monitoring on "{self.track}" to {labels[self.mode]}.'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track, allow_return=False)
        ex.backend.set_monitoring(strip.index, self.mode)
        ex.invalidate()
        ex.touch(strip.name)
        return f'Set monitoring on "{strip.name}" to {self.mode}.'


class SetRecordArm(BaseAction):
    action: Literal["set_record_arm"] = "set_record_arm"
    track: str
    on: bool

    def describe(self) -> str:
        return f'{"Arm" if self.on else "Disarm"} "{self.track}" for live input.'

    def run(self, ex: Executor) -> str:
        strip, _ = ex.resolve_track(self.track, allow_return=False)
        ex.backend.set_record_arm(strip.index, self.on)
        ex.invalidate()
        ex.touch(strip.name)
        return f'{"Armed" if self.on else "Disarmed"} "{strip.name}".'


class SetInput(BaseAction):
    action: Literal["set_input"] = "set_input"
    track: str
    input: str | None = Field(None, description="Hardware input number like '1' or '1/2', or null for No Input")

    def describe(self) -> str:
        if not self.input:
            return f'Turn off live input on "{self.track}" (No Input).'
        return f'Set "{self.track}" input to Input {self.input}.'

    def run(self, ex: Executor) -> str:
        strip, _ = ex.resolve_track(self.track, allow_return=False)
        if not self.input:
            ex.backend.set_input(strip.index, "No Input", "")
            ex.invalidate()
            ex.touch(strip.name)
            return f'Set "{strip.name}" to No Input.'
        ex.backend.set_input(strip.index, "Ext. In", self.input)
        ex.invalidate()
        ex.touch(strip.name)
        return f'Routed Input {self.input} into "{strip.name}".'


class SetOutput(BaseAction):
    action: Literal["set_output"] = "set_output"
    track: str
    output: OutputRequest

    def describe(self) -> str:
        if self.output.destination == "Master":
            dest = "Main speakers"
        elif self.output.destination == "Sends Only":
            dest = "Shared effects only"
        else:
            dest = f"Output {self.output.channel}".strip()
        return f'Send "{self.track}" to {dest}.'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        ex.backend.set_output(strip.index, self.output.destination, self.output.channel, is_return=is_ret)
        ex.invalidate()
        ex.touch(strip.name)
        dest = "Main speakers" if self.output.destination == "Master" else f"{self.output.destination} {self.output.channel}".strip()
        return f'Routed "{strip.name}" to {dest}.'


class SetSend(BaseAction):
    action: Literal["set_send"] = "set_send"
    track: str
    to_return: str = Field(..., description="Return track name or letter, e.g. 'Reverb' or 'A'")
    db: float | None = Field(None, ge=-70.0, le=6.0)
    by_db: float | None = Field(None, ge=-36.0, le=24.0)
    song: str | None = None

    @model_validator(mode="after")
    def _one_of(self) -> SetSend:
        if (self.db is None) == (self.by_db is None):
            raise ValueError("Provide either 'db' or 'by_db', not both.")
        return self

    def describe(self) -> str:
        in_song = f' in "{self.song}"' if self.song else ""
        if self.by_db is not None:
            word = "more" if self.by_db >= 0 else "less"
            return f'Send {abs(self.by_db):.1f} dB {word} of "{self.track}" to "{self.to_return}"{in_song}.'
        return f'Set "{self.track}" send to "{self.to_return}" at {format_level(self.db)}{in_song}.'

    def run(self, ex: Executor) -> str:
        strip, _ = ex.resolve_track(self.track, allow_return=False)
        ret = ex.resolve_return(self.to_return)
        assert isinstance(strip, TrackState)
        cur_send = next((s.level_db for s in strip.sends if s.return_index == ret.index), -70.0)
        target_db = self.db if self.db is not None else max(-70.0, min(6.0, cur_send + (self.by_db or 0.0)))
        if ex.is_other_song(self.song):
            assert self.song is not None and ex.mixes is not None
            ex.mixes.update_track_in_song(
                self.song, strip.name, send_update=(ret.name, round(target_db, 2)), fallback_snapshot=ex.snap()
            )
            return f'Saved "{strip.name}" send to "{ret.name}" at {format_level(target_db)} for "{self.song}".'
        ex.backend.set_send(strip.index, ret.index, target_db)
        ex.invalidate()
        ex.touch(strip.name)
        if ex.mixes and ex.mixes.current_song:
            ex.mixes.update_track_in_song(
                ex.mixes.current_song, strip.name, send_update=(ret.name, round(target_db, 2)), fallback_snapshot=ex.snap()
            )
        return f'Set "{strip.name}" send to "{ret.name}" at {format_level(target_db)}.'


class AddDevice(BaseAction):
    action: Literal["add_device"] = "add_device"
    track: str
    device: DeviceRequest

    def describe(self) -> str:
        preset = f' ({self.device.preset})' if self.device.preset else ""
        return f'Add {self.device.device}{preset} to "{self.track}".'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        res = ex.backend.load_device(strip.index, self.device.device, self.device.preset, is_return=is_ret)
        ex.invalidate()
        ex.touch(strip.name)
        extra = f" But {res['note']}." if res.get("note") else ""
        return f'Added {res["device"]} to "{strip.name}".{extra}'


class RemoveDevice(BaseAction):
    destructive: ClassVar[bool] = True
    action: Literal["remove_device"] = "remove_device"
    track: str
    device: str

    def describe(self) -> str:
        return f'Remove {self.device} from "{self.track}".'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        res = ex.backend.remove_device(strip.index, self.device, is_return=is_ret)
        ex.invalidate()
        ex.touch(strip.name)
        return f'Removed {res["removed"]} from "{strip.name}".'


class SetEffectMacro(BaseAction):
    """Safe intent-based effect tweak (Reverb dry/wet & decay, tempo-synced Delay, Compressor intensity)."""

    action: Literal["set_effect_macro"] = "set_effect_macro"
    track: str
    device: str = Field(..., description="Effect name on the track, e.g. 'Reverb', 'Delay', 'Compressor'")
    dry_wet_pct: float | None = Field(None, ge=0.0, le=100.0)
    decay_s: float | None = Field(None, ge=0.3, le=12.0)
    delay_sync: DelaySync | None = None
    feedback_pct: float | None = Field(None, ge=0.0, le=85.0)
    intensity: CompIntensity | None = None

    def describe(self) -> str:
        bits: list[str] = []
        if self.dry_wet_pct is not None:
            bits.append(f"mix {round(self.dry_wet_pct)}%")
        if self.decay_s is not None:
            bits.append(f"decay {self.decay_s:.1f}s")
        if self.delay_sync is not None:
            bits.append(f"sync {self.delay_sync}")
        if self.feedback_pct is not None:
            bits.append(f"repeats {round(self.feedback_pct)}%")
        if self.intensity is not None:
            bits.append(f"{self.intensity} compression")
        detail = ", ".join(bits) or "settings"
        return f'Adjust {self.device} on "{self.track}" ({detail}).'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        changes: list[tuple[str, Any]] = []
        for field in ("dry_wet_pct", "decay_s", "delay_sync", "feedback_pct", "intensity"):
            val = getattr(self, field)
            if val is not None:
                changes.append((field, val))
        if not changes:
            raise ActionFailed("No effect adjustments were specified.")
        for macro_name, val in changes:
            ex.backend.set_effect_macro(strip.index, self.device, macro_name, val, is_return=is_ret)
        ex.invalidate()
        ex.touch(strip.name)
        return f'Updated {self.device} on "{strip.name}".'


class SetEq(BaseAction):
    action: Literal["set_eq"] = "set_eq"
    track: str
    bands: list[EqBandPatch] = Field(default_factory=list, max_length=8)
    flat_first: bool = False
    song: str | None = None

    def describe(self) -> str:
        in_song = f' in "{self.song}"' if self.song else ""
        if self.flat_first and not self.bands:
            return f'Flatten the EQ on "{self.track}"{in_song}.'
        prefix = "Reset and shape" if self.flat_first else "Adjust"
        return f'{prefix} the EQ on "{self.track}" ({len(self.bands)} band{"s" if len(self.bands) != 1 else ""}){in_song}.'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        updates = [b.model_dump() for b in self.bands]
        if ex.is_other_song(self.song) and not is_ret:
            assert self.song is not None and ex.mixes is not None
            saved = ex.mixes.get_song_mix(self.song)
            base_eq = saved.tracks.get(strip.name.casefold()).eq if saved and strip.name.casefold() in saved.tracks else strip.eq
            merged = merge_eq(base_eq, updates, flat_first=self.flat_first)
            ex.mixes.update_track_in_song(self.song, strip.name, eq=merged, fallback_snapshot=ex.snap())
            return f'Saved EQ on "{strip.name}" for "{self.song}": {describe_eq(merged)}.'

        if self.flat_first:
            ex.backend.reset_eq(strip.index, is_return=is_ret)
        for b in self.bands:
            ex.backend.set_eq_band(
                strip.index,
                b.band,
                on=b.on,
                filter_type=b.type,
                freq_hz=b.freq_hz,
                gain_db=b.gain_db,
                q=b.q,
                is_return=is_ret,
            )
        ex.invalidate()
        ex.touch(strip.name)
        refreshed, _ = ex.resolve_track(strip.name, allow_return=is_ret)
        if ex.mixes and ex.mixes.current_song and not is_ret and refreshed.eq is not None:
            ex.mixes.update_track_in_song(
                ex.mixes.current_song, strip.name, eq=refreshed.eq, fallback_snapshot=ex.snap()
            )
        return f'EQ on "{strip.name}" is now: {describe_eq(refreshed.eq)}.'


class SetTempo(BaseAction):
    action: Literal["set_tempo"] = "set_tempo"
    bpm: float = Field(..., ge=20.0, le=300.0)

    def describe(self) -> str:
        return f"Set tempo to {self.bpm:.1f} BPM."

    def run(self, ex: Executor) -> str:
        res = ex.backend.set_tempo(self.bpm)
        ex.invalidate()
        return f'Set tempo to {res["tempo"]} BPM.'


class AddSong(BaseAction):
    action: Literal["add_song"] = "add_song"
    name: str = Field(..., min_length=1, max_length=80)
    bpm: float | None = Field(None, ge=20.0, le=300.0)
    position: int | None = Field(None, ge=1, description="1-based position in the setlist; omit to append")

    def describe(self) -> str:
        bpm = f" at {self.bpm:.0f} BPM" if self.bpm else ""
        pos = f" at #{self.position}" if self.position else ""
        return f'Add song "{self.name}"{bpm}{pos}.'

    def run(self, ex: Executor) -> str:
        idx = (self.position - 1) if self.position is not None else None
        res = ex.backend.create_scene(self.name, bpm=self.bpm, index=idx)
        ex.invalidate()
        return f'Added song "{res["name"]}".'


class MoveSong(BaseAction):
    action: Literal["move_song"] = "move_song"
    song: str
    position: int = Field(..., ge=1)

    def describe(self) -> str:
        return f'Move "{self.song}" to position #{self.position}.'

    def run(self, ex: Executor) -> str:
        sc = ex.resolve_song(self.song)
        ex.backend.move_scene(sc.index, self.position - 1)
        ex.invalidate()
        return f'Moved "{sc.name}" to #{self.position}.'


class UpdateSong(BaseAction):
    action: Literal["update_song"] = "update_song"
    song: str
    new_name: str | None = None
    bpm: float | None = Field(None, ge=20.0, le=300.0)
    key: str | None = None

    def describe(self) -> str:
        bits: list[str] = []
        if self.new_name:
            bits.append(f'rename to "{self.new_name}"')
        if self.bpm is not None:
            bits.append(f"{self.bpm:.1f} BPM")
        if self.key:
            bits.append(f"key of {self.key}")
        return f'Update "{self.song}" ({", ".join(bits) or "details"}).'

    def run(self, ex: Executor) -> str:
        sc = ex.resolve_song(self.song)
        res = ex.backend.update_scene(sc.index, name=self.new_name, bpm=self.bpm, key=self.key)
        ex.invalidate()
        return f'Updated song "{res["name"]}".'


class TransposeSong(BaseAction):
    action: Literal["transpose_song"] = "transpose_song"
    song: str
    semitones: int = Field(..., ge=-12, le=12)

    def describe(self) -> str:
        if self.semitones == 0:
            return f'Return "{self.song}" to its original key.'
        word = "up" if self.semitones > 0 else "down"
        n = abs(self.semitones)
        return f'Transpose "{self.song}" {word} {n} half step{"s" if n != 1 else ""} (keeping tempo).'

    def run(self, ex: Executor) -> str:
        sc = ex.resolve_song(self.song)
        skip = ex.folders.skip_track_indices(ex.snap()) if ex.folders else None
        res = ex.backend.transpose_scene(sc.index, self.semitones, skip_tracks=skip)
        ex.invalidate()
        return (
            f'Transposed "{sc.name}" by {self.semitones:+d} semitones '
            f'({res["clips"]} pitched clips warped, {res["kept"]} utility tracks kept unchanged).'
        )


class DeleteSong(BaseAction):
    destructive: ClassVar[bool] = True
    action: Literal["delete_song"] = "delete_song"
    song: str

    def describe(self) -> str:
        return f'Remove song "{self.song}" from the setlist.'

    def run(self, ex: Executor) -> str:
        sc = ex.resolve_song(self.song)
        ex.backend.delete_scene(sc.index)
        ex.invalidate()
        return f'Removed song "{sc.name}".'


class StartSong(BaseAction):
    audible: ClassVar[bool] = True
    action: Literal["start_song"] = "start_song"
    song: str

    def describe(self) -> str:
        return f'Start playing "{self.song}".'

    def run(self, ex: Executor) -> str:
        sc = ex.resolve_song(self.song)
        if ex.on_pick_song:
            ex.on_pick_song(sc.name)
        ex.backend.fire_scene(sc.index)
        ex.invalidate()
        return f'Started "{sc.name}".'


class NextSong(BaseAction):
    audible: ClassVar[bool] = True
    action: Literal["next_song"] = "next_song"

    def describe(self) -> str:
        return "Advance and start the next song in the setlist."

    def run(self, ex: Executor) -> str:
        res = ex.backend.next_scene()
        if ex.on_pick_song and res.get("name"):
            ex.on_pick_song(res["name"])
        ex.invalidate()
        return f'Started next song: "{res["name"]}".'


class Transport(BaseAction):
    action: Literal["transport"] = "transport"
    playing: bool

    def is_audible(self) -> bool:
        return self.playing

    def describe(self) -> str:
        return "Start playback." if self.playing else "Stop playback."

    def run(self, ex: Executor) -> str:
        if self.playing:
            ex.backend.play()
        else:
            ex.backend.stop()
        ex.invalidate()
        return "Playback started." if self.playing else "Playback stopped."


class SetColor(BaseAction):
    action: Literal["set_color"] = "set_color"
    track: str
    color: ColorName

    def describe(self) -> str:
        return f'Colour "{self.track}" {self.color}.'

    def run(self, ex: Executor) -> str:
        strip, is_ret = ex.resolve_track(self.track)
        ex.backend.set_track_color(strip.index, self.color, is_return=is_ret)
        ex.invalidate()
        ex.touch(strip.name)
        return f'Coloured "{strip.name}" {self.color}.'


class MoveToFolder(BaseAction):
    action: Literal["move_to_folder"] = "move_to_folder"
    track: str
    folder: FolderKey

    def describe(self) -> str:
        return f'Move "{self.track}" to the {self.folder} group.'

    def run(self, ex: Executor) -> str:
        strip, _ = ex.resolve_track(self.track, allow_return=False)
        if ex.folders is None:
            raise ActionFailed("Folder memory isn't available.")
        ex.folders.move(strip.name, self.folder)
        ex.backend.set_track_color(strip.index, folder_color(self.folder))
        ex.invalidate()
        ex.touch(strip.name)
        return f'Moved "{strip.name}" into {self.folder}.'


class ImportPart(BaseAction):
    action: Literal["import_part"] = "import_part"
    part: str = Field(..., description="Canonical church part track name (e.g. 'Drums', 'Keys', 'Click', 'Lead Vocal')")
    files: list[str] = Field(..., min_length=1, max_length=40, description="Authorized file IDs from the scanned folder")
    song: str = Field(..., description="Song name in the set")
    gain_db: float | None = Field(None, ge=-70.0, le=24.0)

    def describe(self) -> str:
        if len(self.files) == 1:
            return f'Import "{self.part}" for "{self.song}".'
        return f'Mix {len(self.files)} stems into "{self.part}" for "{self.song}".'

    def run(self, ex: Executor) -> str:
        if ex.imports is None:
            raise ActionFailed("Import memory isn't available.")
        resolved: list[tuple[str, Path]] = []
        for fid in self.files:
            p = ex.imports.resolve(fid)
            if p is None or not p.exists():
                raise ActionFailed(f'Couldn\'t find imported file "{fid}".')
            resolved.append((fid, p))

        # Ensure song exists
        try:
            sc = ex.resolve_song(self.song)
        except ActionFailed:
            ex.backend.create_scene(self.song)
            ex.invalidate()
            sc = ex.resolve_song(self.song)

        # Find or create canonical part track (never a track per stem!)
        tr = ex.find_or_create_part_track(self.part)

        # Mix multiple stems into a single 24-bit WAV under parts_dir
        clip_gain = self.gain_db or 0.0
        if len(resolved) == 1:
            audio_path = resolved[0][1]
        else:
            sides = detect_stereo_pairs([fid for fid, _ in resolved])
            sources = [(p, 0.0, sides.get(fid, 0)) for fid, p in resolved]
            safe_song = re.sub(r"[^A-Za-z0-9._-]+", "_", sc.name).strip("_") or "Song"
            safe_part = re.sub(r"[^A-Za-z0-9._-]+", "_", self.part).strip("_") or "Part"
            out_wav = ex.parts_dir / safe_song / f"{safe_part}.wav"
            try:
                mix_info = mixdown_stems(sources, out_wav)
            except AudioFileError as exc:
                raise ActionFailed(f'Could not mix stems for "{self.part}": {exc}') from exc
            audio_path = Path(mix_info["path"])
            clip_gain = round(max(-70.0, min(24.0, clip_gain + mix_info["clip_gain_compensation_db"])), 2)

        ex.backend.import_audio(tr.index, sc.index, str(audio_path), name=self.part, gain_db=clip_gain)
        ex.invalidate()
        ex.touch(tr.name)
        return f'Imported "{self.part}" into "{sc.name}" ({len(resolved)} stem{"s" if len(resolved) != 1 else ""}).'


class SetClipGain(BaseAction):
    action: Literal["set_clip_gain"] = "set_clip_gain"
    track: str
    song: str
    db: float = Field(..., ge=-70.0, le=24.0)

    def describe(self) -> str:
        return f'Set "{self.track}" clip level in "{self.song}" to {self.db:+.1f} dB.'

    def run(self, ex: Executor) -> str:
        strip, _ = ex.resolve_track(self.track, allow_return=False)
        sc = ex.resolve_song(self.song)
        ex.backend.set_clip_gain(strip.index, sc.index, self.db)
        ex.invalidate()
        ex.touch(strip.name)
        return f'Set "{strip.name}" clip gain in "{sc.name}" to {self.db:+.1f} dB.'


class SaveCheckpoint(BaseAction):
    action: Literal["save_checkpoint"] = "save_checkpoint"
    label: str = Field(..., min_length=1, max_length=80)
    song: str | None = None

    def describe(self) -> str:
        target = f' for "{self.song}"' if self.song else ""
        return f'Save mix checkpoint "{self.label}"{target}.'

    def run(self, ex: Executor) -> str:
        if ex.mixes is None:
            raise ActionFailed("Song mix memory isn't available.")
        song_name = self.song or ex.mixes.current_song or (ex.snap().scenes[0].name if ex.snap().scenes else "Default")
        mix = SongMixMemory.extract_from_snapshot(ex.snap())
        cp = ex.mixes.save_checkpoint(song_name, self.label, mix)
        return f'Saved checkpoint "{cp.label}" for "{song_name}".'


class RestoreCheckpoint(BaseAction):
    action: Literal["restore_checkpoint"] = "restore_checkpoint"
    label: str
    song: str | None = None

    def describe(self) -> str:
        target = f' for "{self.song}"' if self.song else ""
        return f'Restore mix checkpoint "{self.label}"{target}.'

    def run(self, ex: Executor) -> str:
        if ex.mixes is None or ex.on_restore_checkpoint is None:
            raise ActionFailed("Song checkpoints aren't available.")
        song_name = self.song or ex.mixes.current_song or (ex.snap().scenes[0].name if ex.snap().scenes else "Default")
        cp = ex.mixes.find_checkpoint(song_name, self.label)
        if cp is None:
            raise ActionFailed(f'No checkpoint matching "{self.label}" for "{song_name}".')
        ex.on_restore_checkpoint(song_name, cp.id)
        ex.invalidate()
        return f'Restored checkpoint "{cp.label}" for "{song_name}" (previous mix auto-saved).'


class ListenMeters(BaseAction):
    audible: ClassVar[bool] = True
    action: Literal["listen"] = "listen"
    song: str | None = None
    seconds: float = Field(4.0, ge=1.0, le=20.0)

    def describe(self) -> str:
        target = f' to "{self.song}"' if self.song else ""
        return f"Play and check output meters{target} for {self.seconds:.0f}s."

    def run(self, ex: Executor) -> str:
        snap = ex.snap()
        started = False
        if self.song:
            sc = ex.resolve_song(self.song)
            ex.backend.fire_scene(sc.index)
            started = True
        elif not snap.is_playing:
            raise ActionFailed("Nothing is playing — name a song to listen to.")
        ex.backend.reset_meters()
        # Cap actual sleep on simulated backend so tests/UX stay snappy
        wait_s = min(self.seconds, 0.25) if ex.backend.name == "simulated" else self.seconds
        time.sleep(wait_s)
        meters = ex.backend.get_meters()
        if started:
            ex.backend.stop()
        ex.invalidate()
        lines = ["Meter readings (0..1 scale):"]
        for row in meters.get("tracks", []):
            clip_txt = " CLIPPING" if row.get("clipping") else ""
            lines.append(f"  - {row['name']}: peak {row['peak']:.2f}, avg {row['average']:.2f}{clip_txt}")
        ex.last_detail = "\n".join(lines)
        return f"Checked output meters across {len(meters.get('tracks', []))} channels."


Action = Annotated[
    Union[
        AddTrack,
        AddReturn,
        RenameTrack,
        DeleteTrack,
        SetVolume,
        SetPan,
        SetMute,
        SetSolo,
        SetMonitoring,
        SetRecordArm,
        SetInput,
        SetOutput,
        SetSend,
        AddDevice,
        RemoveDevice,
        SetEffectMacro,
        SetEq,
        SetTempo,
        AddSong,
        MoveSong,
        UpdateSong,
        TransposeSong,
        DeleteSong,
        StartSong,
        NextSong,
        Transport,
        SetColor,
        MoveToFolder,
        ImportPart,
        SetClipGain,
        SaveCheckpoint,
        RestoreCheckpoint,
        ListenMeters,
    ],
    Field(discriminator="action"),
]


class Proposal(BaseModel):
    actions: list[Action] = Field(..., min_length=1, max_length=150)


class Executor:
    """Runs validated actions sequentially against a SessionBackend with fuzzy lookup & progress events."""

    def __init__(
        self,
        backend: SessionBackend,
        *,
        folders: FolderMemory | None = None,
        mixes: SongMixMemory | None = None,
        imports: ImportMemory | None = None,
        parts_dir: Path | None = None,
        on_touch: Callable[[str], None] | None = None,
        on_pick_song: Callable[[str], None] | None = None,
        on_restore_checkpoint: Callable[[str, str], None] | None = None,
    ) -> None:
        self.backend = backend
        self.folders = folders
        self.mixes = mixes
        self.imports = imports
        self.parts_dir = parts_dir or (Path.home() / "Music" / "Holy Sound" / "Parts")
        self.on_touch = on_touch
        self.on_pick_song = on_pick_song
        self.on_restore_checkpoint = on_restore_checkpoint
        self._cached_snap: SessionSnapshot | None = None
        self.new_track_fader_db: float | None = None
        self.last_detail: str | None = None

    def invalidate(self) -> None:
        self._cached_snap = None

    def snap(self) -> SessionSnapshot:
        if self._cached_snap is None:
            self._cached_snap = self.backend.snapshot()
        return self._cached_snap

    def touch(self, name: str) -> None:
        if self.on_touch:
            self.on_touch(name)

    def try_step(self, notes: list[str], fn: Callable[[], Any]) -> None:
        try:
            fn()
        except (BackendError, ActionFailed) as exc:
            notes.append(str(exc))

    def is_other_song(self, song: str | None) -> bool:
        if not song or self.mixes is None:
            return False
        cur = self.mixes.current_song
        return cur is not None and cur.casefold() != song.strip().casefold()

    def current_track_volume(self, strip: TrackState | ReturnState, song: str | None) -> float:
        if self.is_other_song(song) and self.mixes is not None and song is not None:
            saved = self.mixes.get_song_mix(song)
            if saved and strip.name.casefold() in saved.tracks:
                return saved.tracks[strip.name.casefold()].volume_db
        return strip.volume_db

    def resolve_track(self, ref: str, *, allow_return: bool = True) -> tuple[TrackState | ReturnState, bool]:
        snap = self.snap()
        q = ref.strip()
        ql = q.casefold()

        # 1-based numeric index
        if q.isdigit():
            idx = int(q) - 1
            if 0 <= idx < len(snap.tracks):
                return snap.tracks[idx], False

        # Exact match on tracks
        for tr in snap.tracks:
            if tr.name.casefold() == ql:
                return tr, False

        # Exact or letter match on returns
        if allow_return:
            for ret in snap.returns:
                stripped = re.sub(r"^[A-Z]-", "", ret.name, flags=re.I)
                if ql in (ret.name.casefold(), ret.letter.casefold(), stripped.casefold()):
                    return ret, True

        # Word-subset / fuzzy / canonical part match
        candidates: list[tuple[TrackState | ReturnState, bool]] = []
        words = [w for w in re.split(r"\W+", ql) if w and w not in ("the", "track", "channel")]
        for tr in snap.tracks:
            tl = tr.name.casefold()
            if words and all(w in tl for w in words):
                candidates.append((tr, False))
        if allow_return and not candidates:
            for ret in snap.returns:
                rl = ret.name.casefold()
                if words and all(w in rl for w in words):
                    candidates.append((ret, True))
        if not candidates:
            p = part_for(q)
            if p:
                for tr in snap.tracks:
                    if tr.name.casefold() == p.casefold():
                        candidates.append((tr, False))

        if len(candidates) == 1:
            return candidates[0]
        avail = ", ".join(t.name for t in snap.tracks)
        if allow_return and snap.returns:
            avail += "; returns: " + ", ".join(r.name for r in snap.returns)
        if len(candidates) > 1:
            names = ", ".join(c[0].name for c in candidates)
            raise ActionFailed(f'"{ref}" matched multiple tracks ({names}). Please be more specific.')
        raise ActionFailed(f'Couldn\'t find a track called "{ref}". Available: {avail or "none"}.')

    def resolve_return(self, ref: str) -> ReturnState:
        strip, is_ret = self.resolve_track(ref, allow_return=True)
        if not is_ret or not isinstance(strip, ReturnState):
            avail = ", ".join(r.name for r in self.snap().returns) or "none"
            raise ActionFailed(f'"{ref}" is not a shared effect track (available: {avail}).')
        return strip

    def resolve_song(self, ref: str) -> SongScene:
        snap = self.snap()
        q = ref.strip()
        ql = q.casefold()
        if q.isdigit():
            idx = int(q) - 1
            if 0 <= idx < len(snap.scenes):
                return snap.scenes[idx]
        for sc in snap.scenes:
            if sc.name.casefold() == ql:
                return sc
        words = [w for w in re.split(r"\W+", ql) if w and w not in ("the", "song")]
        matches = [sc for sc in snap.scenes if words and all(w in sc.name.casefold() for w in words)]
        if len(matches) == 1:
            return matches[0]
        avail = ", ".join(s.name for s in snap.scenes) or "none"
        raise ActionFailed(f'Couldn\'t find a song called "{ref}". Songs in set: {avail}.')

    def find_or_create_part_track(self, part_name: str) -> TrackState:
        snap = self.snap()
        for tr in snap.tracks:
            if tr.name.casefold() == part_name.casefold():
                return tr
        created = self.backend.create_track(part_name, "audio")
        idx = created["index"]
        self.backend.set_input(idx, "No Input", "")
        folder = classify_folder(part_name)
        self.backend.set_track_color(idx, folder_color(folder))
        if self.new_track_fader_db is not None:
            self.backend.set_volume(idx, self.new_track_fader_db)
        if is_timecode_name(part_name):
            self.backend.set_mute(idx, True)
        self.invalidate()
        return next(t for t in self.snap().tracks if t.index == idx)


def run_actions(
    actions: list[Action],
    ex: Executor,
    *,
    on_step: Callable[[int, str, str | None], None] | None = None,
) -> list[dict[str, Any]]:
    """Execute a validated list of actions in order, collecting per-step results."""
    # Precompute safe starting fader headroom if importing stems
    song_import_counts: dict[str, int] = {}
    for act in actions:
        if isinstance(act, ImportPart):
            song_import_counts[act.song.casefold()] = song_import_counts.get(act.song.casefold(), 0) + 1
    if song_import_counts:
        ex.new_track_fader_db = starting_fader_db(max(song_import_counts.values()))

    results: list[dict[str, Any]] = []
    aborted = False

    for idx, act in enumerate(actions):
        if aborted:
            msg = f"{act.describe()} Not run — lost connection to audio rig."
            if on_step:
                on_step(idx, "failed", msg)
            results.append({"ok": False, "partial": False, "text": msg, "detail": None})
            continue

        if on_step:
            on_step(idx, "working", None)
        ex.last_detail = None
        try:
            text = act.run(ex)
            partial = " But " in text
            status = "check" if partial else "done"
            if on_step:
                on_step(idx, status, text)
            results.append({"ok": True, "partial": partial, "text": text, "detail": ex.last_detail})
        except BackendUnavailable as exc:
            aborted = True
            msg = f"{act.describe()} Lost connection: {exc}"
            if on_step:
                on_step(idx, "failed", msg)
            results.append({"ok": False, "partial": False, "text": msg, "detail": None})
        except (ActionFailed, BackendError, ValueError) as exc:
            msg = f"{act.describe()} {exc}"
            if on_step:
                on_step(idx, "failed", msg)
            results.append({"ok": False, "partial": False, "text": msg, "detail": None})

    return results
