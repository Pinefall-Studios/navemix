"""Canonical domain models for HolySound sessions, tracks, songs, EQ, and proposals."""

from __future__ import annotations

from datetime import datetime, timezone
from typing import Any, Literal

from pydantic import BaseModel, Field

FolderKey = Literal["vocals", "instruments", "playback", "other"]
MonitorMode = Literal["in", "auto", "off"]
TrackKind = Literal["audio", "midi"]
EqFilterType = Literal[
    "low cut 48",
    "low cut",
    "low shelf",
    "bell",
    "notch",
    "high shelf",
    "high cut",
    "high cut 48",
]
RiskLevel = Literal["safe", "audible", "destructive"]
ProposalStatus = Literal["pending", "applying", "applied", "dismissed", "exported", "superseded"]
StepStatus = Literal["waiting", "working", "done", "check", "failed"]

FOLDER_META: list[dict[str, str]] = [
    {"key": "vocals", "label": "Vocals", "color": "coral"},
    {"key": "instruments", "label": "Instruments", "color": "cobalt"},
    {"key": "playback", "label": "Click & Playback", "color": "teal"},
    {"key": "other", "label": "Other", "color": "slate"},
]

TRACK_COLORS: dict[str, int] = {
    "coral": 0xD95B5B,
    "crimson": 0xB83B3B,
    "amber": 0xD99038,
    "gold": 0xC9A834,
    "sage": 0x5A9E6F,
    "teal": 0x359696,
    "sky": 0x4E8DC4,
    "cobalt": 0x4669B8,
    "indigo": 0x7359B8,
    "plum": 0xA8558A,
    "slate": 0x737B87,
    "sand": 0xA89B86,
}

COLOR_HEX: dict[str, str] = {k: f"#{v:06x}" for k, v in TRACK_COLORS.items()}


def nearest_color_name(rgb: int) -> str:
    """Return the closest named palette color for a 24-bit integer RGB color."""
    r = (rgb >> 16) & 0xFF
    g = (rgb >> 8) & 0xFF
    b = rgb & 0xFF
    best_name = "slate"
    best_dist = 10**9
    for name, val in TRACK_COLORS.items():
        cr = (val >> 16) & 0xFF
        cg = (val >> 8) & 0xFF
        cb = val & 0xFF
        dist = (r - cr) ** 2 + (g - cg) ** 2 + (b - cb) ** 2
        if dist < best_dist:
            best_dist = dist
            best_name = name
    return best_name


# Fader law anchor table matching Ableton Live's nonlinear console feel:
# -70 dB -> 0%, 0 dB -> 80%, +6 dB -> 100%
FADER_LAW: list[tuple[float, float]] = [
    (-70.0, 0.0),
    (-50.0, 8.0),
    (-40.0, 16.0),
    (-30.0, 28.0),
    (-20.0, 42.0),
    (-10.0, 60.0),
    (-5.0, 70.0),
    (0.0, 80.0),
    (6.0, 100.0),
]


def db_to_percent(db: float | None) -> int:
    """Convert fader dB (-70..+6) to volunteer-friendly percentage (0..100)."""
    if db is None or db <= -70.0:
        return 0
    if db >= 6.0:
        return 100
    for (d0, p0), (d1, p1) in zip(FADER_LAW, FADER_LAW[1:]):
        if d0 <= db <= d1:
            frac = (db - d0) / (d1 - d0)
            return round(p0 + frac * (p1 - p0))
    return 80


def percent_to_db(pct: float) -> float:
    """Inverse of db_to_percent: map 0..100 slider position to dB (-70..+6)."""
    if pct <= 0.0:
        return -70.0
    if pct >= 100.0:
        return 6.0
    for (d0, p0), (d1, p1) in zip(FADER_LAW, FADER_LAW[1:]):
        if p0 <= pct <= p1:
            frac = (pct - p0) / (p1 - p0)
            return round(d0 + frac * (d1 - d0), 2)
    return 0.0


def format_level(db: float | None) -> str:
    """Human-readable level string for volunteers ('68%' or 'Off')."""
    pct = db_to_percent(db)
    return "Off" if pct <= 0 else f"{pct}%"


def format_pan(pan: float) -> str:
    """Human-readable pan string ('Centre', '35% left', '50% right')."""
    if abs(pan) < 0.03:
        return "Centre"
    pct = round(abs(pan) * 100)
    return f"{pct}% left" if pan < 0 else f"{pct}% right"


def utc_now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


class EqBand(BaseModel):
    band: int = Field(..., ge=1, le=8)
    on: bool = False
    type: EqFilterType = "bell"
    freq_hz: float = Field(1000.0, ge=20.0, le=20000.0)
    gain_db: float = Field(0.0, ge=-15.0, le=15.0)
    q: float = Field(0.71, ge=0.2, le=12.0)


class EqState(BaseModel):
    on: bool = True
    bands: list[EqBand] = Field(default_factory=list)


class DeviceState(BaseModel):
    name: str
    preset: str | None = None
    enabled: bool = True
    # Safe named macros (never raw plugin internals): e.g. dry_wet_pct, decay_s, delay_sync, feedback_pct, amount
    macros: dict[str, Any] = Field(default_factory=dict)


class RoutingSide(BaseModel):
    type: str = "Master"  # e.g. "No Input", "Ext. In", "Master", "Ext. Out", "Sends Only"
    channel: str = ""  # e.g. "1", "1/2", "3/4"


class SendLevel(BaseModel):
    return_index: int
    return_name: str
    level_db: float = -70.0


class ClipInfo(BaseModel):
    scene_index: int
    name: str
    file_path: str | None = None
    length_sec: float = 0.0
    gain_db: float = 0.0
    active: bool = True
    pitch_semitones: int = 0
    warped: bool = False
    is_playing: bool = False
    loud_dbfs: float | None = None


class MeterReading(BaseModel):
    peak: float = 0.0  # 0.0..1.0 normalized post-fader console meter
    average: float = 0.0
    clipping: bool = False


class TrackState(BaseModel):
    index: int
    name: str
    kind: TrackKind = "audio"
    folder: FolderKey = "other"
    color: str = "slate"
    color_rgb: int = TRACK_COLORS["slate"]
    volume_db: float = 0.0
    pan: float = 0.0  # -1.0..1.0
    mute: bool = False
    solo: bool = False
    record_arm: bool = False
    monitoring: MonitorMode = "off"
    input: RoutingSide = Field(default_factory=lambda: RoutingSide(type="No Input", channel=""))
    output: RoutingSide = Field(default_factory=lambda: RoutingSide(type="Master", channel=""))
    sends: list[SendLevel] = Field(default_factory=list)
    devices: list[DeviceState] = Field(default_factory=list)
    eq: EqState | None = None
    clips: list[ClipInfo] = Field(default_factory=list)
    meter: MeterReading = Field(default_factory=MeterReading)
    keeps_key: bool = False
    is_live_input: bool = False


class ReturnState(BaseModel):
    index: int
    letter: str
    name: str
    color: str = "indigo"
    volume_db: float = 0.0
    pan: float = 0.0
    mute: bool = False
    solo: bool = False
    output: RoutingSide = Field(default_factory=lambda: RoutingSide(type="Master", channel=""))
    devices: list[DeviceState] = Field(default_factory=list)
    eq: EqState | None = None
    meter: MeterReading = Field(default_factory=MeterReading)


class MasterState(BaseModel):
    volume_db: float = 0.0
    meter: MeterReading = Field(default_factory=MeterReading)


class SongScene(BaseModel):
    index: int
    name: str
    bpm: float | None = None
    key: str | None = None
    transpose: int | None = 0  # None if shifted clips disagree
    is_playing: bool = False
    sections: list[tuple[str, float]] = Field(default_factory=list)  # (name, beat)


class Locator(BaseModel):
    index: int
    name: str
    time_beats: float


class SessionSnapshot(BaseModel):
    backend: str = "simulated"
    connected: bool = True
    backend_error: str | None = None
    tempo: float = 72.0
    time_sig_num: int = 4
    time_sig_den: int = 4
    is_playing: bool = False
    active_scene_index: int | None = None
    tracks: list[TrackState] = Field(default_factory=list)
    returns: list[ReturnState] = Field(default_factory=list)
    master: MasterState = Field(default_factory=MasterState)
    scenes: list[SongScene] = Field(default_factory=list)
    locators: list[Locator] = Field(default_factory=list)
    available_inputs: list[str] = Field(
        default_factory=lambda: ["1", "2", "3", "4", "5", "6", "7", "8", "1/2", "3/4", "5/6", "7/8"]
    )
    available_outputs: list[str] = Field(
        default_factory=lambda: ["1/2 (Main)", "3/4 (Band IEM)", "5/6 (Drummer Click)", "7/8 (Stream)"]
    )
    stock_devices: dict[str, list[str]] = Field(default_factory=dict)


class ProposalStepView(BaseModel):
    index: int
    action: str
    text: str
    risk: RiskLevel = "safe"
    destructive: bool = False
    audible: bool = False
    status: StepStatus = "waiting"
    result_text: str | None = None
    detail: str | None = None


class ProposalRecord(BaseModel):
    id: str
    created_at: str = Field(default_factory=utc_now_iso)
    status: ProposalStatus = "pending"
    agent: str | None = None
    summary: str = ""
    actions: list[dict[str, Any]] = Field(default_factory=list)
    steps: list[ProposalStepView] = Field(default_factory=list)
    exportable: bool = False
    export_notes: list[str] = Field(default_factory=list)


class ChatEntry(BaseModel):
    id: str
    role: Literal["user", "assistant", "expert", "note", "heard"]
    text: str
    agent: str | None = None
    thinking: str | None = None
    proposal_id: str | None = None
    created_at: str = Field(default_factory=utc_now_iso)


class RoomFact(BaseModel):
    id: int
    text: str
    added: str


class TrackMixValues(BaseModel):
    volume_db: float = 0.0
    pan: float = 0.0
    mute: bool = False
    sends: dict[str, float] = Field(default_factory=dict)  # return_name -> db
    eq: EqState | None = None


class SongMixData(BaseModel):
    tracks: dict[str, TrackMixValues] = Field(default_factory=dict)  # casefolded track name -> values


class CheckpointRecord(BaseModel):
    id: str
    label: str
    created_at: str = Field(default_factory=utc_now_iso)
    mix: SongMixData
