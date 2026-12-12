"""Abstract backend adapter interface shared by Simulated, Ableton Live, and OSC mixers."""

from __future__ import annotations

from abc import ABC, abstractmethod
from typing import Any

from holysound.models import EqFilterType, MonitorMode, SessionSnapshot, TrackKind


class BackendError(Exception):
    """Error returned by the underlying DAW or hardware mixer."""


class BackendUnavailable(BackendError):
    """Raised when the DAW or mixer cannot be reached."""


class SessionBackend(ABC):
    """Unified runtime control interface so the core engine is DAW/mixer-agnostic."""

    name: str = "base"

    @abstractmethod
    def ping(self) -> bool: ...

    @abstractmethod
    def snapshot(self) -> SessionSnapshot: ...

    @abstractmethod
    def live_meters(self) -> dict[str, Any]: ...

    @abstractmethod
    def reset_meters(self) -> None: ...

    @abstractmethod
    def get_meters(self) -> dict[str, Any]: ...

    # --- Tracks ---
    @abstractmethod
    def create_track(self, name: str, kind: TrackKind = "audio") -> dict[str, Any]: ...

    @abstractmethod
    def create_return(self, name: str) -> dict[str, Any]: ...

    @abstractmethod
    def rename_track(self, track_index: int, new_name: str, is_return: bool = False) -> dict[str, Any]: ...

    @abstractmethod
    def delete_track(self, track_index: int, is_return: bool = False) -> dict[str, Any]: ...

    @abstractmethod
    def set_track_color(self, track_index: int, color_name: str, is_return: bool = False) -> dict[str, Any]: ...

    # --- Mixer & Live Input ---
    @abstractmethod
    def set_volume(self, track_index: int, db: float, is_return: bool = False) -> dict[str, Any]: ...

    @abstractmethod
    def set_pan(self, track_index: int, pan: float, is_return: bool = False) -> dict[str, Any]: ...

    @abstractmethod
    def set_mute(self, track_index: int, on: bool, is_return: bool = False) -> dict[str, Any]: ...

    @abstractmethod
    def set_solo(self, track_index: int, on: bool, is_return: bool = False) -> dict[str, Any]: ...

    @abstractmethod
    def set_send(self, track_index: int, return_index: int, db: float, is_return: bool = False) -> dict[str, Any]: ...

    @abstractmethod
    def set_record_arm(self, track_index: int, on: bool) -> dict[str, Any]: ...

    @abstractmethod
    def set_monitoring(self, track_index: int, mode: MonitorMode) -> dict[str, Any]: ...

    # --- Routing ---
    @abstractmethod
    def set_input(self, track_index: int, input_type: str, channel: str = "") -> dict[str, Any]: ...

    @abstractmethod
    def set_output(
        self, track_index: int, output_type: str, channel: str = "", is_return: bool = False
    ) -> dict[str, Any]: ...

    # --- Devices, EQ & Safe Macros ---
    @abstractmethod
    def list_presets(self, device_name: str) -> list[str]: ...

    @abstractmethod
    def load_device(
        self, track_index: int, device_name: str, preset: str | None = None, is_return: bool = False
    ) -> dict[str, Any]: ...

    @abstractmethod
    def remove_device(self, track_index: int, device_name: str, is_return: bool = False) -> dict[str, Any]: ...

    @abstractmethod
    def set_effect_macro(
        self,
        track_index: int,
        device_name: str,
        macro_name: str,
        value: Any,
        is_return: bool = False,
    ) -> dict[str, Any]: ...

    @abstractmethod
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
    ) -> dict[str, Any]: ...

    @abstractmethod
    def reset_eq(self, track_index: int, is_return: bool = False) -> dict[str, Any]: ...

    # --- Transport, Songs (Scenes), Clips, Locators ---
    @abstractmethod
    def set_tempo(self, bpm: float) -> dict[str, Any]: ...

    @abstractmethod
    def play(self) -> dict[str, Any]: ...

    @abstractmethod
    def stop(self) -> dict[str, Any]: ...

    @abstractmethod
    def create_scene(self, name: str, bpm: float | None = None, index: int | None = None) -> dict[str, Any]: ...

    @abstractmethod
    def move_scene(self, scene_index: int, to_index: int) -> dict[str, Any]: ...

    @abstractmethod
    def update_scene(
        self, scene_index: int, name: str | None = None, bpm: float | None = None, key: str | None = None
    ) -> dict[str, Any]: ...

    @abstractmethod
    def delete_scene(self, scene_index: int) -> dict[str, Any]: ...

    @abstractmethod
    def fire_scene(self, scene_index: int) -> dict[str, Any]: ...

    @abstractmethod
    def next_scene(self) -> dict[str, Any]: ...

    @abstractmethod
    def transpose_scene(
        self, scene_index: int, semitones: int, skip_tracks: list[int] | None = None
    ) -> dict[str, Any]: ...

    @abstractmethod
    def import_audio(
        self,
        track_index: int,
        scene_index: int,
        file_path: str,
        name: str | None = None,
        gain_db: float = 0.0,
    ) -> dict[str, Any]: ...

    @abstractmethod
    def set_clip_gain(self, track_index: int, scene_index: int, db: float) -> dict[str, Any]: ...

    @abstractmethod
    def set_clip_active(self, track_index: int, scene_index: int, on: bool) -> dict[str, Any]: ...

    @abstractmethod
    def delete_clip(self, track_index: int, scene_index: int) -> dict[str, Any]: ...

    @abstractmethod
    def add_locator(self, time_beats: float, name: str) -> dict[str, Any]: ...

    @abstractmethod
    def jump_to_locator(self, locator_index: int) -> dict[str, Any]: ...

    @abstractmethod
    def undo(self) -> dict[str, Any]: ...
