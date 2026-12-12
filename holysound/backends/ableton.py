"""Ableton Live 12 runtime backend client speaking JSON-over-TCP to HolySoundLink Remote Script."""

from __future__ import annotations

import json
import socket
import threading
from typing import Any

from holysound.backends.base import BackendError, BackendUnavailable, SessionBackend
from holysound.eq import kind_from_live_type, live_type_index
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
    nearest_color_name,
)
from holysound.parts import classify_folder, default_keeps_key


class AbletonLiveBackend(SessionBackend):
    """Thread-safe self-reconnecting client for the HolySoundLink Control Surface inside Ableton Live 12."""

    name = "ableton"

    def __init__(self, host: str = "127.0.0.1", port: int = 9877, timeout: float = 8.0) -> None:
        self.host = host
        self.port = port
        self.timeout = timeout
        self._lock = threading.Lock()
        self._sock: socket.socket | None = None
        self._rfile: Any = None

    def _close(self) -> None:
        try:
            if self._rfile is not None:
                self._rfile.close()
        except OSError:
            pass
        try:
            if self._sock is not None:
                self._sock.close()
        except OSError:
            pass
        self._sock = None
        self._rfile = None

    def _connect(self) -> None:
        self._close()
        try:
            sock = socket.create_connection((self.host, self.port), timeout=self.timeout)
            sock.settimeout(self.timeout)
            self._sock = sock
            self._rfile = sock.makefile("rb")
        except OSError as exc:
            raise BackendUnavailable(
                f"Can't reach Ableton Live on {self.host}:{self.port}. Open Ableton and enable HolySoundLink under Link, Tempo & MIDI."
            ) from exc

    def _send(self, cmd: str, **args: Any) -> Any:
        payload = (json.dumps({"cmd": cmd, "args": args}) + "\n").encode("utf-8")
        with self._lock:
            for attempt in range(2):
                if self._sock is None:
                    self._connect()
                assert self._sock is not None and self._rfile is not None
                try:
                    self._sock.sendall(payload)
                    line = self._rfile.readline()
                    if not line:
                        raise ConnectionResetError("Ableton closed the connection.")
                    msg = json.loads(line.decode("utf-8"))
                    if not msg.get("ok"):
                        raise BackendError(str(msg.get("error", "Ableton command failed.")))
                    return msg.get("result")
                except BackendError:
                    raise
                except (OSError, json.JSONDecodeError) as exc:
                    self._close()
                    if attempt == 1:
                        raise BackendUnavailable(f"Lost touch with Ableton Live: {exc}") from exc

    def ping(self) -> bool:
        try:
            return self._send("ping") == "pong"
        except BackendError:
            return False

    def snapshot(self) -> SessionSnapshot:
        try:
            raw = self._send("get_snapshot")
        except BackendUnavailable as exc:
            return SessionSnapshot(backend="ableton", connected=False, backend_error=str(exc))

        def _parse_eq(raw_eq: dict[str, Any] | None) -> EqState | None:
            if not isinstance(raw_eq, dict):
                return None
            bands: list[EqBand] = []
            for b in raw_eq.get("bands", []):
                bands.append(
                    EqBand(
                        band=int(b["band"]),
                        on=bool(b.get("on", False)),
                        type=kind_from_live_type(str(b.get("type", "Bell"))),
                        freq_hz=float(b.get("freq_hz", 1000.0)),
                        gain_db=float(b.get("gain_db", 0.0)),
                        q=float(b.get("q", 0.71)),
                    )
                )
            return EqState(on=bool(raw_eq.get("on", True)), bands=bands)

        tracks: list[TrackState] = []
        for t in raw.get("tracks", []):
            rgb = int(t.get("color", 0x737B87))
            cname = nearest_color_name(rgb)
            inp = t.get("input") or {}
            out = t.get("output") or {}
            meter = t.get("meter") or {}
            sends = [
                SendLevel(
                    return_index=idx,
                    return_name=str(s.get("return", f"Return {idx + 1}")),
                    level_db=float(s["level_db"]) if s.get("level_db") is not None else -70.0,
                )
                for idx, s in enumerate(t.get("sends", []))
            ]
            clips = [
                ClipInfo(
                    scene_index=int(c["scene_index"]),
                    name=str(c.get("name", "")),
                    length_sec=float(c.get("length", 0.0)),
                    gain_db=float(c["gain_db"]) if c.get("gain_db") is not None else 0.0,
                    active=bool(c.get("active", True)),
                    is_playing=bool(c.get("is_playing", False)),
                )
                for c in t.get("clips", [])
            ]
            tracks.append(
                TrackState(
                    index=int(t["index"]),
                    name=str(t["name"]),
                    kind="midi" if t.get("is_midi") else "audio",
                    folder=classify_folder(str(t["name"])),
                    color=cname,
                    color_rgb=rgb,
                    volume_db=float(t["volume_db"]) if t.get("volume_db") is not None else -70.0,
                    pan=float(t.get("pan_value", 0.0)),
                    mute=bool(t.get("mute", False)),
                    solo=bool(t.get("solo", False)),
                    record_arm=bool(t.get("arm", False)),
                    monitoring=t.get("monitoring", "off"),
                    input=RoutingSide(type=str(inp.get("type", "No Input")), channel=str(inp.get("channel", ""))),
                    output=RoutingSide(type=str(out.get("type", "Master")), channel=str(out.get("channel", ""))),
                    sends=sends,
                    devices=[DeviceState(name=str(d)) for d in t.get("devices", [])],
                    eq=_parse_eq(t.get("eq")),
                    clips=clips,
                    meter=MeterReading(
                        peak=float(meter.get("peak", 0.0)),
                        average=float(meter.get("average", 0.0)),
                        clipping=float(meter.get("peak", 0.0)) >= 0.99,
                    ),
                    keeps_key=default_keeps_key(str(t["name"])),
                    is_live_input=str(inp.get("type", "")) == "Ext. In",
                )
            )

        returns: list[ReturnState] = []
        for idx, r in enumerate(raw.get("returns", [])):
            out = r.get("output") or {}
            meter = r.get("meter") or {}
            returns.append(
                ReturnState(
                    index=int(r.get("index", idx)),
                    letter=chr(ord("A") + idx),
                    name=str(r.get("name", f"Return {idx + 1}")),
                    volume_db=float(r["volume_db"]) if r.get("volume_db") is not None else -70.0,
                    pan=float(r.get("pan_value", 0.0)),
                    mute=bool(r.get("mute", False)),
                    solo=bool(r.get("solo", False)),
                    output=RoutingSide(type=str(out.get("type", "Master")), channel=str(out.get("channel", ""))),
                    devices=[DeviceState(name=str(d)) for d in r.get("devices", [])],
                    eq=_parse_eq(r.get("eq")),
                    meter=MeterReading(peak=float(meter.get("peak", 0.0)), average=float(meter.get("average", 0.0))),
                )
            )

        song_meta = raw.get("song") or {}
        master_meta = raw.get("master") or {}
        m_meter = master_meta.get("meter") or {}
        scenes = [
            SongScene(
                index=int(s["index"]),
                name=str(s.get("name", f"Song {s['index'] + 1}")),
                bpm=float(s["tempo"]) if s.get("tempo") is not None else None,
                transpose=s.get("transpose", 0),
            )
            for s in raw.get("scenes", [])
        ]
        locators = [
            Locator(index=int(l["index"]), name=str(l.get("name", "")), time_beats=float(l.get("time", 0.0)))
            for l in raw.get("locators", [])
        ]

        return SessionSnapshot(
            backend="ableton",
            connected=True,
            tempo=float(song_meta.get("tempo", 72.0)),
            time_sig_num=int(song_meta.get("numerator", 4)),
            time_sig_den=int(song_meta.get("denominator", 4)),
            is_playing=bool(song_meta.get("is_playing", False)),
            tracks=tracks,
            returns=returns,
            master=MasterState(
                volume_db=float(master_meta.get("volume_db") or 0.0),
                meter=MeterReading(peak=float(m_meter.get("peak", 0.0)), average=float(m_meter.get("average", 0.0))),
            ),
            scenes=scenes,
            locators=locators,
            available_outputs=list(raw.get("ext_outputs") or ["1/2", "3/4"]),
        )

    def live_meters(self) -> dict[str, Any]:
        return self._send("get_live_meters")

    def reset_meters(self) -> None:
        self._send("reset_meters")

    def get_meters(self) -> dict[str, Any]:
        return self._send("get_meters")

    def create_track(self, name: str, kind: TrackKind = "audio") -> dict[str, Any]:
        cmd = "create_midi_track" if kind == "midi" else "create_audio_track"
        return self._send(cmd, name=name)

    def create_return(self, name: str) -> dict[str, Any]:
        return self._send("create_return_track", name=name)

    def rename_track(self, track_index: int, new_name: str, is_return: bool = False) -> dict[str, Any]:
        return self._send("set_track_name", track_index=track_index, name=new_name, is_return=is_return)

    def delete_track(self, track_index: int, is_return: bool = False) -> dict[str, Any]:
        return self._send("delete_track", track_index=track_index, is_return=is_return)

    def set_track_color(self, track_index: int, color_name: str, is_return: bool = False) -> dict[str, Any]:
        rgb = TRACK_COLORS.get(color_name, 0x737B87)
        return self._send("set_track_color", track_index=track_index, rgb=rgb, is_return=is_return)

    def set_volume(self, track_index: int, db: float, is_return: bool = False) -> dict[str, Any]:
        res = self._send("set_volume", track_index=track_index, db=db, is_return=is_return)
        return {"volume_db": db, **res}

    def set_pan(self, track_index: int, pan: float, is_return: bool = False) -> dict[str, Any]:
        return self._send("set_pan", track_index=track_index, pan=pan, is_return=is_return)

    def set_mute(self, track_index: int, on: bool, is_return: bool = False) -> dict[str, Any]:
        return self._send("set_mute", track_index=track_index, on=on, is_return=is_return)

    def set_solo(self, track_index: int, on: bool, is_return: bool = False) -> dict[str, Any]:
        return self._send("set_solo", track_index=track_index, on=on, is_return=is_return)

    def set_send(self, track_index: int, return_index: int, db: float, is_return: bool = False) -> dict[str, Any]:
        return self._send("set_send", track_index=track_index, return_index=return_index, db=db, is_return=is_return)

    def set_record_arm(self, track_index: int, on: bool) -> dict[str, Any]:
        return self._send("set_arm", track_index=track_index, on=on)

    def set_monitoring(self, track_index: int, mode: MonitorMode) -> dict[str, Any]:
        return self._send("set_monitoring", track_index=track_index, mode=mode)

    def set_input(self, track_index: int, input_type: str, channel: str = "") -> dict[str, Any]:
        return self._send("set_routing", track_index=track_index, direction="input", type_name=input_type, channel_name=channel or None)

    def set_output(self, track_index: int, output_type: str, channel: str = "", is_return: bool = False) -> dict[str, Any]:
        return self._send(
            "set_routing",
            track_index=track_index,
            direction="output",
            type_name=output_type,
            channel_name=channel or None,
            is_return=is_return,
        )

    def list_presets(self, device_name: str) -> list[str]:
        return list(self._send("list_presets", device_name=device_name))

    def load_device(self, track_index: int, device_name: str, preset: str | None = None, is_return: bool = False) -> dict[str, Any]:
        return self._send("load_device", track_index=track_index, device_name=device_name, preset=preset, is_return=is_return)

    def remove_device(self, track_index: int, device_name: str, is_return: bool = False) -> dict[str, Any]:
        devs = self._send("list_devices", track_index=track_index, is_return=is_return)
        for d in reversed(devs):
            if str(d.get("name", "")).casefold() == device_name.casefold():
                return self._send("delete_device", track_index=track_index, device_index=d["index"], is_return=is_return)
        raise BackendError(f'No device named "{device_name}" found on track.')

    def set_effect_macro(
        self, track_index: int, device_name: str, macro_name: str, value: Any, is_return: bool = False
    ) -> dict[str, Any]:
        return self._send(
            "set_effect_macro",
            track_index=track_index,
            device_name=device_name,
            macro_name=macro_name,
            value=value,
            is_return=is_return,
        )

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
        tidx = live_type_index(filter_type) if filter_type is not None else None
        return self._send(
            "set_eq_band",
            track_index=track_index,
            band=band,
            on=on,
            type_index=tidx,
            freq_hz=freq_hz,
            gain_db=gain_db,
            q=q,
            is_return=is_return,
        )

    def reset_eq(self, track_index: int, is_return: bool = False) -> dict[str, Any]:
        return self._send("reset_eq", track_index=track_index, is_return=is_return)

    def set_tempo(self, bpm: float) -> dict[str, Any]:
        return self._send("set_tempo", bpm=bpm)

    def play(self) -> dict[str, Any]:
        return self._send("play")

    def stop(self) -> dict[str, Any]:
        return self._send("stop")

    def create_scene(self, name: str, bpm: float | None = None, index: int | None = None) -> dict[str, Any]:
        return self._send("create_scene", name=name, bpm=bpm, index=index)

    def move_scene(self, scene_index: int, to_index: int) -> dict[str, Any]:
        return self._send("move_scene", scene_index=scene_index, to_index=to_index)

    def update_scene(
        self, scene_index: int, name: str | None = None, bpm: float | None = None, key: str | None = None
    ) -> dict[str, Any]:
        return self._send("set_scene", scene_index=scene_index, name=name, bpm=bpm)

    def delete_scene(self, scene_index: int) -> dict[str, Any]:
        return self._send("delete_scene", scene_index=scene_index)

    def fire_scene(self, scene_index: int) -> dict[str, Any]:
        return self._send("fire_scene", scene_index=scene_index)

    def next_scene(self) -> dict[str, Any]:
        return self._send("next_scene")

    def transpose_scene(
        self, scene_index: int, semitones: int, skip_tracks: list[int] | None = None
    ) -> dict[str, Any]:
        return self._send("transpose_song", scene_index=scene_index, semitones=semitones, skip_tracks=skip_tracks)

    def import_audio(
        self, track_index: int, scene_index: int, file_path: str, name: str | None = None, gain_db: float = 0.0
    ) -> dict[str, Any]:
        return self._send(
            "import_audio",
            track_index=track_index,
            scene_index=scene_index,
            file_path=file_path,
            name=name,
            gain_db=gain_db,
        )

    def set_clip_gain(self, track_index: int, scene_index: int, db: float) -> dict[str, Any]:
        return self._send("set_clip_gain", track_index=track_index, scene_index=scene_index, db=db)

    def set_clip_active(self, track_index: int, scene_index: int, on: bool) -> dict[str, Any]:
        return self._send("set_clip_active", track_index=track_index, scene_index=scene_index, on=on)

    def delete_clip(self, track_index: int, scene_index: int) -> dict[str, Any]:
        return self._send("delete_clip", track_index=track_index, scene_index=scene_index)

    def add_locator(self, time_beats: float, name: str) -> dict[str, Any]:
        return self._send("add_locator", time=time_beats, name=name)

    def jump_to_locator(self, locator_index: int) -> dict[str, Any]:
        return self._send("jump_to_locator", locator_index=locator_index)

    def undo(self) -> dict[str, Any]:
        return self._send("undo")
