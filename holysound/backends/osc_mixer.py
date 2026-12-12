"""Zero-dependency UDP OSC hardware mixer backend for Behringer X32 / M32 consoles."""

from __future__ import annotations

import socket
import struct
from typing import Any

from holysound.backends.base import BackendError, BackendUnavailable, SessionBackend
from holysound.models import (
    TRACK_COLORS,
    EqFilterType,
    MasterState,
    MonitorMode,
    RoutingSide,
    SessionSnapshot,
    TrackKind,
    TrackState,
)
from holysound.parts import classify_folder, folder_color


def encode_osc_string(s: str) -> bytes:
    raw = s.encode("utf-8") + b"\x00"
    pad = (4 - (len(raw) % 4)) % 4
    return raw + (b"\x00" * pad)


def encode_osc_message(address: str, *args: Any) -> bytes:
    """Build a standard OSC 1.0 UDP packet (supports int32, float32, string)."""
    tags = [","]
    body = bytearray()
    for arg in args:
        if isinstance(arg, bool):
            tags.append("i")
            body.extend(struct.pack(">i", 1 if arg else 0))
        elif isinstance(arg, int):
            tags.append("i")
            body.extend(struct.pack(">i", arg))
        elif isinstance(arg, float):
            tags.append("f")
            body.extend(struct.pack(">f", arg))
        elif isinstance(arg, str):
            tags.append("s")
            body.extend(encode_osc_string(arg))
        else:
            raise TypeError(f"Unsupported OSC argument type: {type(arg)}")
    return encode_osc_string(address) + encode_osc_string("".join(tags)) + bytes(body)


def db_to_x32_fader(db: float) -> float:
    """Behringer X32 piecewise-linear fader law (-90..+10 dB -> 0.0..1.0)."""
    if db <= -70.0:
        return 0.0
    if db >= 10.0:
        return 1.0
    if db >= -10.0:
        return 0.5 + ((db + 10.0) / 20.0) * 0.5
    if db >= -30.0:
        return 0.25 + ((db + 30.0) / 20.0) * 0.25
    return max(0.0, ((db + 70.0) / 40.0) * 0.25)


class X32OscBackend(SessionBackend):
    """Hardware digital mixer adapter for Behringer X32/M32 over UDP OSC (port 10023)."""

    name = "x32"

    def __init__(self, host: str = "192.168.1.50", port: int = 10023, channels: int = 16, timeout: float = 1.5) -> None:
        self.host = host
        self.port = port
        self.channels = max(1, min(32, channels))
        self.timeout = timeout
        self._mirror_tracks: list[TrackState] = [
            TrackState(
                index=i,
                name=f"Ch {i + 1:02d}",
                folder="other",
                color="slate",
                color_rgb=TRACK_COLORS["slate"],
                volume_db=-10.0,
                input=RoutingSide(type="Ext. In", channel=str(i + 1)),
                output=RoutingSide(type="Master", channel="LR"),
                is_live_input=True,
                monitoring="in",
            )
            for i in range(self.channels)
        ]

    def _send_osc(self, address: str, *args: Any, expect_reply: bool = False) -> bytes | None:
        pkt = encode_osc_message(address, *args)
        try:
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
                sock.settimeout(self.timeout)
                sock.sendto(pkt, (self.host, self.port))
                if expect_reply:
                    data, _ = sock.recvfrom(4096)
                    return data
                return None
        except OSError as exc:
            raise BackendUnavailable(f"Couldn't reach X32 console at {self.host}:{self.port}: {exc}") from exc

    def _ch_prefix(self, track_index: int) -> str:
        if track_index < 0 or track_index >= len(self._mirror_tracks):
            raise BackendError(f"X32 channel {track_index + 1} is out of range.")
        return f"/ch/{track_index + 1:02d}"

    def ping(self) -> bool:
        try:
            self._send_osc("/xinfo", expect_reply=True)
            return True
        except BackendError:
            return False

    def snapshot(self) -> SessionSnapshot:
        connected = self.ping()
        return SessionSnapshot(
            backend="x32",
            connected=connected,
            backend_error=None if connected else f"X32 mixer not responding at {self.host}:{self.port}",
            tracks=[t.model_copy(deep=True) for t in self._mirror_tracks],
            master=MasterState(volume_db=0.0),
            available_outputs=["Main LR", "MixBus 1/2 (IEM)", "MixBus 3/4 (IEM)", "Matrix 1/2 (Stream)"],
        )

    def live_meters(self) -> dict[str, Any]:
        return {"fresh": False}

    def reset_meters(self) -> None:
        pass

    def get_meters(self) -> dict[str, Any]:
        return {"tracks": []}

    def create_track(self, name: str, kind: TrackKind = "audio") -> dict[str, Any]:
        raise BackendError("Hardware X32 channels are fixed (1-32); rename an existing channel instead.")

    def create_return(self, name: str) -> dict[str, Any]:
        raise BackendError("X32 FX returns are fixed; use FX slots 1-4.")

    def rename_track(self, track_index: int, new_name: str, is_return: bool = False) -> dict[str, Any]:
        pref = self._ch_prefix(track_index)
        self._send_osc(f"{pref}/config/name", new_name[:12])
        tr = self._mirror_tracks[track_index]
        tr.name = new_name[:12]
        tr.folder = classify_folder(tr.name)
        tr.color = folder_color(tr.folder)
        return {"index": track_index, "name": tr.name}

    def delete_track(self, track_index: int, is_return: bool = False) -> dict[str, Any]:
        raise BackendError("Cannot delete a hardware mixer channel; mute it instead.")

    def set_track_color(self, track_index: int, color_name: str, is_return: bool = False) -> dict[str, Any]:
        pref = self._ch_prefix(track_index)
        # X32 scribble strip colors: 1=RD, 2=GN, 3=YE, 4=BL, 5=MG, 6=CY, 7=WH
        x32_map = {"coral": 1, "crimson": 1, "sage": 2, "gold": 3, "amber": 3, "cobalt": 4, "sky": 4, "plum": 5, "indigo": 5, "teal": 6}
        self._send_osc(f"{pref}/config/color", x32_map.get(color_name, 7))
        self._mirror_tracks[track_index].color = color_name
        return {"index": track_index, "color": color_name}

    def set_volume(self, track_index: int, db: float, is_return: bool = False) -> dict[str, Any]:
        pref = self._ch_prefix(track_index)
        self._send_osc(f"{pref}/mix/fader", db_to_x32_fader(db))
        self._mirror_tracks[track_index].volume_db = round(db, 2)
        return {"volume_db": round(db, 2)}

    def set_pan(self, track_index: int, pan: float, is_return: bool = False) -> dict[str, Any]:
        pref = self._ch_prefix(track_index)
        norm = max(0.0, min(1.0, (pan + 1.0) * 0.5))
        self._send_osc(f"{pref}/mix/pan", norm)
        self._mirror_tracks[track_index].pan = round(pan, 3)
        return {"pan": round(pan, 3)}

    def set_mute(self, track_index: int, on: bool, is_return: bool = False) -> dict[str, Any]:
        pref = self._ch_prefix(track_index)
        # X32 /mix/on is inverted: 1 = unmuted, 0 = muted
        self._send_osc(f"{pref}/mix/on", 0 if on else 1)
        self._mirror_tracks[track_index].mute = on
        return {"mute": on}

    def set_solo(self, track_index: int, on: bool, is_return: bool = False) -> dict[str, Any]:
        self._send_osc(f"/-stat/solosw/{track_index + 1:02d}", 1 if on else 0)
        self._mirror_tracks[track_index].solo = on
        return {"solo": on}

    def set_send(self, track_index: int, return_index: int, db: float, is_return: bool = False) -> dict[str, Any]:
        pref = self._ch_prefix(track_index)
        bus = return_index + 1
        self._send_osc(f"{pref}/mix/{bus:02d}/level", db_to_x32_fader(db))
        return {"level_db": round(db, 2)}

    def set_record_arm(self, track_index: int, on: bool) -> dict[str, Any]:
        return {"record_arm": False}

    def set_monitoring(self, track_index: int, mode: MonitorMode) -> dict[str, Any]:
        return {"monitoring": "in"}

    def set_input(self, track_index: int, input_type: str, channel: str = "") -> dict[str, Any]:
        pref = self._ch_prefix(track_index)
        src = int(channel) if channel.isdigit() else 0
        self._send_osc(f"{pref}/config/source", src)
        return {"input": {"type": input_type, "channel": channel}}

    def set_output(self, track_index: int, output_type: str, channel: str = "", is_return: bool = False) -> dict[str, Any]:
        pref = self._ch_prefix(track_index)
        to_lr = 1 if output_type == "Master" else 0
        self._send_osc(f"{pref}/mix/st", to_lr)
        return {"output": {"type": output_type, "channel": channel}}

    def list_presets(self, device_name: str) -> list[str]:
        return []

    def load_device(self, track_index: int, device_name: str, preset: str | None = None, is_return: bool = False) -> dict[str, Any]:
        raise BackendError("X32 channels have built-in Gate, Dynamics, and 4-band PEQ.")

    def remove_device(self, track_index: int, device_name: str, is_return: bool = False) -> dict[str, Any]:
        raise BackendError("X32 built-in channel processing cannot be removed.")

    def set_effect_macro(self, track_index: int, device_name: str, macro_name: str, value: Any, is_return: bool = False) -> dict[str, Any]:
        raise BackendError("Effect macros are not yet mapped for X32 FX racks.")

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
        pref = self._ch_prefix(track_index)
        if band == 1 and filter_type in ("low cut", "low cut 48") and freq_hz is not None:
            self._send_osc(f"{pref}/preamp/hpon", 1 if on is not False else 0)
            norm_hp = max(0.0, min(1.0, (freq_hz - 20.0) / 380.0))
            self._send_osc(f"{pref}/preamp/hpf", norm_hp)
            return {"band": 1, "hpf_hz": freq_hz}
        b = max(1, min(4, band))
        self._send_osc(f"{pref}/eq/on", 1)
        if gain_db is not None:
            self._send_osc(f"{pref}/eq/{b}/g", max(0.0, min(1.0, (gain_db + 15.0) / 30.0)))
        return {"band": b, "gain_db": gain_db}

    def reset_eq(self, track_index: int, is_return: bool = False) -> dict[str, Any]:
        pref = self._ch_prefix(track_index)
        for b in range(1, 5):
            self._send_osc(f"{pref}/eq/{b}/g", 0.5)
        return {"reset": True}

    def set_tempo(self, bpm: float) -> dict[str, Any]:
        raise BackendError("X32 hardware console does not host playback tempo.")

    def play(self) -> dict[str, Any]:
        raise BackendError("X32 hardware console does not host backing-track playback.")

    def stop(self) -> dict[str, Any]:
        raise BackendError("X32 hardware console does not host backing-track playback.")

    def create_scene(self, name: str, bpm: float | None = None, index: int | None = None) -> dict[str, Any]:
        raise BackendError("Scene creation on X32 uses console Cue/Scene storage.")

    def move_scene(self, scene_index: int, to_index: int) -> dict[str, Any]:
        raise BackendError("Moving X32 scenes is not supported over OSC.")

    def update_scene(self, scene_index: int, name: str | None = None, bpm: float | None = None, key: str | None = None) -> dict[str, Any]:
        raise BackendError("Updating X32 scenes is not supported over OSC.")

    def delete_scene(self, scene_index: int) -> dict[str, Any]:
        raise BackendError("Deleting X32 scenes is not supported over OSC.")

    def fire_scene(self, scene_index: int) -> dict[str, Any]:
        self._send_osc("/-action/goscene", int(scene_index))
        return {"scene_index": scene_index}

    def next_scene(self) -> dict[str, Any]:
        raise BackendError("Next scene requires cue list tracking on X32.")

    def transpose_scene(self, scene_index: int, semitones: int, skip_tracks: list[int] | None = None) -> dict[str, Any]:
        raise BackendError("X32 does not transpose audio clips.")

    def import_audio(self, track_index: int, scene_index: int, file_path: str, name: str | None = None, gain_db: float = 0.0) -> dict[str, Any]:
        raise BackendError("X32 does not host backing-track stems.")

    def set_clip_gain(self, track_index: int, scene_index: int, db: float) -> dict[str, Any]:
        raise BackendError("X32 has no clips.")

    def set_clip_active(self, track_index: int, scene_index: int, on: bool) -> dict[str, Any]:
        raise BackendError("X32 has no clips.")

    def delete_clip(self, track_index: int, scene_index: int) -> dict[str, Any]:
        raise BackendError("X32 has no clips.")

    def add_locator(self, time_beats: float, name: str) -> dict[str, Any]:
        raise BackendError("X32 has no timeline locators.")

    def jump_to_locator(self, locator_index: int) -> dict[str, Any]:
        raise BackendError("X32 has no timeline locators.")

    def undo(self) -> dict[str, Any]:
        self._send_osc("/-action/undoproc", 1)
        return {"undone": True}
