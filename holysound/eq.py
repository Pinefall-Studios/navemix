"""EQ Eight vocabulary, acoustic curve math, and rule-based EQ + session diagnostics."""

from __future__ import annotations

import math
import re
from typing import Iterable

from holysound.models import EqBand, EqFilterType, EqState, SessionSnapshot

EQ_TYPES: tuple[EqFilterType, ...] = (
    "low cut 48",
    "low cut",
    "low shelf",
    "bell",
    "notch",
    "high shelf",
    "high cut",
    "high cut 48",
)

LIVE_TYPE_NAMES: tuple[str, ...] = (
    "High Pass 48dB",
    "High Pass 12dB",
    "Low Shelf",
    "Bell",
    "Notch",
    "High Shelf",
    "Low Pass 12dB",
    "Low Pass 48dB",
)

_LIVE_TO_KIND: dict[str, EqFilterType] = {
    live.casefold(): kind for live, kind in zip(LIVE_TYPE_NAMES, EQ_TYPES)
}
_KIND_TO_INDEX: dict[EqFilterType, int] = {kind: idx for idx, kind in enumerate(EQ_TYPES)}

# Default flat 8-band EQ Eight layout matching Ableton's stock device
FLAT_BANDS: list[EqBand] = [
    EqBand(band=1, on=False, type="low cut", freq_hz=80.0, gain_db=0.0, q=0.71),
    EqBand(band=2, on=False, type="low shelf", freq_hz=120.0, gain_db=0.0, q=0.71),
    EqBand(band=3, on=False, type="bell", freq_hz=350.0, gain_db=0.0, q=1.0),
    EqBand(band=4, on=False, type="bell", freq_hz=1000.0, gain_db=0.0, q=1.0),
    EqBand(band=5, on=False, type="bell", freq_hz=3000.0, gain_db=0.0, q=1.0),
    EqBand(band=6, on=False, type="bell", freq_hz=5000.0, gain_db=0.0, q=1.0),
    EqBand(band=7, on=False, type="high shelf", freq_hz=8000.0, gain_db=0.0, q=0.71),
    EqBand(band=8, on=False, type="high cut", freq_hz=16000.0, gain_db=0.0, q=0.71),
]

_LOW_END_TRACK = re.compile(r"\b(bass|kick|drum|sub|808|low|perc)\b", re.I)
_VOCAL_TRACK = re.compile(r"\b(vox|vocal|lead|bgv|choir|singer|mic|pastor|speech)\b", re.I)
_PLAYBACK_UTILITY = re.compile(r"\b(click|guide|cue|count|smpte|timecode|ltc|metronome)\b", re.I)
_SMPTE_TRACK = re.compile(r"\b(smpte|timecode|ltc)\b", re.I)


def default_flat_eq() -> EqState:
    return EqState(on=True, bands=[b.model_copy() for b in FLAT_BANDS])


def kind_from_live_type(name: str) -> EqFilterType:
    low = name.strip().casefold()
    if low in _LIVE_TO_KIND:
        return _LIVE_TO_KIND[low]
    if "48" in low and ("high pass" in low or "low cut" in low):
        return "low cut 48"
    if "high pass" in low or "low cut" in low:
        return "low cut"
    if "low shelf" in low:
        return "low shelf"
    if "notch" in low:
        return "notch"
    if "high shelf" in low:
        return "high shelf"
    if "48" in low and ("low pass" in low or "high cut" in low):
        return "high cut 48"
    if "low pass" in low or "high cut" in low:
        return "high cut"
    return "bell"


def live_type_index(kind: EqFilterType) -> int:
    return _KIND_TO_INDEX[kind]


def merge_eq(base: EqState | None, updates: list[dict], flat_first: bool = False) -> EqState:
    """Overlay band updates onto an existing EQ state (or flat EQ)."""
    current = default_flat_eq() if (flat_first or base is None) else base.model_copy(deep=True)
    by_num: dict[int, EqBand] = {b.band: b for b in current.bands}
    for flat_b in FLAT_BANDS:
        by_num.setdefault(flat_b.band, flat_b.model_copy())

    for upd in updates:
        num = int(upd["band"])
        existing = by_num[num]
        merged_data = existing.model_dump()
        for key in ("on", "type", "freq_hz", "gain_db", "q"):
            if key in upd and upd[key] is not None:
                merged_data[key] = upd[key]
        by_num[num] = EqBand.model_validate(merged_data)

    current.on = True
    current.bands = [by_num[i] for i in range(1, 9)]
    return current


def format_hz(hz: float) -> str:
    if hz >= 1000.0:
        khz = hz / 1000.0
        return f"{khz:.1f} kHz" if khz < 10 else f"{khz:.0f} kHz"
    return f"{round(hz)} Hz"


def _band_is_active(band: EqBand) -> bool:
    if not band.on:
        return False
    if band.type in ("low cut", "low cut 48", "high cut", "high cut 48", "notch"):
        return True
    return abs(band.gain_db) >= 0.3


def describe_eq(eq: EqState | None) -> str:
    """One-line human-readable summary of an EQ curve."""
    if eq is None:
        return "none"
    if not eq.on:
        return "switched off"
    active = [b for b in eq.bands if _band_is_active(b)]
    if not active:
        return "flat"
    parts: list[str] = []
    for b in active:
        freq = format_hz(b.freq_hz)
        if b.type in ("low cut", "low cut 48", "high cut", "high cut 48"):
            parts.append(f"B{b.band} {b.type} @ {freq}")
        elif b.type == "notch":
            parts.append(f"B{b.band} notch @ {freq} (Q {b.q:.1f})")
        else:
            sign = "+" if b.gain_db >= 0 else ""
            parts.append(f"B{b.band} {b.type} {sign}{b.gain_db:.1f} dB @ {freq} (Q {b.q:.1f})")
    return "; ".join(parts)


def diagnose_eq(eq: EqState | None, track_name: str) -> list[str]:
    """Rule-based acoustic diagnosis for a single track's EQ curve."""
    if eq is None or not eq.on:
        return []
    issues: list[str] = []
    is_low_end = bool(_LOW_END_TRACK.search(track_name))
    is_vocal = bool(_VOCAL_TRACK.search(track_name))
    has_low_cut = False

    for b in eq.bands:
        if not b.on:
            continue
        freq = format_hz(b.freq_hz)
        if b.type in ("low cut", "low cut 48"):
            has_low_cut = True
            limit = 75.0 if is_low_end else 180.0
            if b.freq_hz > limit:
                issues.append(f"Band {b.band} low cut at {freq} is cutting too high for {track_name}")
        elif b.type in ("high cut", "high cut 48"):
            if b.freq_hz < 4500.0 and not is_low_end:
                issues.append(f"Band {b.band} high cut at {freq} makes {track_name} overly dull")
        elif b.type == "notch":
            issues.append(f"Band {b.band} uses an aggressive notch at {freq}")
        else:
            if b.gain_db > 6.0:
                issues.append(f"Band {b.band} boosts +{b.gain_db:.1f} dB at {freq} (harsh/extreme)")
            if b.gain_db < -12.0:
                issues.append(f"Band {b.band} cuts {b.gain_db:.1f} dB at {freq} (hollow/extreme)")
            if b.type == "bell" and b.gain_db > 3.5 and b.q >= 4.0:
                issues.append(f"Band {b.band} has a narrow ringing boost (+{b.gain_db:.1f} dB, Q {b.q:.1f}) at {freq}")
            if b.type == "low shelf" and b.gain_db > 4.0 and b.freq_hz >= 180.0:
                issues.append(f"Band {b.band} boomy low shelf (+{b.gain_db:.1f} dB @ {freq})")

    if is_vocal and not has_low_cut:
        issues.append("Vocal track has no low cut (rumble/mic handling noise can muddy the mix)")

    return issues


def band_response_db(band: EqBand, freq_hz: float) -> float:
    """Approximate magnitude response in dB of a single EQ band at freq_hz."""
    if not band.on or freq_hz <= 0 or band.freq_hz <= 0:
        return 0.0
    ratio = freq_hz / band.freq_hz
    if band.type == "bell":
        if abs(band.gain_db) < 1e-4:
            return 0.0
        octaves = math.log2(ratio)
        bw = max(0.15, 1.4 / max(band.q, 0.2))
        return band.gain_db / (1.0 + (octaves / (bw * 0.5)) ** 2)
    if band.type == "notch":
        octaves = math.log2(ratio)
        bw = max(0.08, 0.8 / max(band.q, 0.5))
        return -24.0 / (1.0 + (octaves / (bw * 0.35)) ** 2)
    if band.type == "low shelf":
        # Smooth logistic transition around band.freq_hz
        x = math.log2(ratio) * max(1.2, band.q * 2.0)
        weight = 1.0 / (1.0 + math.exp(max(-30.0, min(30.0, x))))
        return band.gain_db * weight
    if band.type == "high shelf":
        x = math.log2(ratio) * max(1.2, band.q * 2.0)
        weight = 1.0 / (1.0 + math.exp(max(-30.0, min(30.0, -x))))
        return band.gain_db * weight
    if band.type in ("low cut", "low cut 48"):
        slope = 48.0 if band.type == "low cut 48" else 12.0
        if ratio >= 1.0:
            return 0.0
        # Smooth knee near cutoff
        oct_below = -math.log2(ratio)
        return max(-36.0, -slope * oct_below + 3.0 / (1.0 + oct_below * 4.0) - 3.0)
    if band.type in ("high cut", "high cut 48"):
        slope = 48.0 if band.type == "high cut 48" else 12.0
        if ratio <= 1.0:
            return 0.0
        oct_above = math.log2(ratio)
        return max(-36.0, -slope * oct_above + 3.0 / (1.0 + oct_above * 4.0) - 3.0)
    return 0.0


def evaluate_curve(bands: Iterable[EqBand], freqs_hz: list[float]) -> list[float]:
    """Total EQ magnitude response in dB at each frequency point."""
    active = [b for b in bands if b.on]
    return [round(sum(band_response_db(b, f) for b in active), 2) for f in freqs_hz]


def diagnose_session(snapshot: SessionSnapshot) -> list[dict[str, str]]:
    """Run holistic church-sound engineering checks across the entire session."""
    findings: list[dict[str, str]] = []

    for tr in snapshot.tracks:
        # 1. Click / Guide routed to Main speakers!
        if _PLAYBACK_UTILITY.search(tr.name) and not _SMPTE_TRACK.search(tr.name):
            if tr.output.type == "Master" and not tr.mute:
                findings.append(
                    {
                        "severity": "critical",
                        "track": tr.name,
                        "code": "click_on_main",
                        "message": f'"{tr.name}" is routed to Main speakers — the congregation will hear it.',
                    }
                )
        # 2. SMPTE / timecode unmuted
        if _SMPTE_TRACK.search(tr.name) and not tr.mute and tr.output.type == "Master":
            findings.append(
                {
                    "severity": "critical",
                    "track": tr.name,
                    "code": "smpte_unmuted",
                    "message": f'"{tr.name}" is unmuted on Main — SMPTE sounds like harsh digital screech.',
                }
            )
        # 3. Playback track accidentally listening to a live hardware input
        if tr.folder == "playback" and tr.input.type != "No Input":
            findings.append(
                {
                    "severity": "warning",
                    "track": tr.name,
                    "code": "playback_has_input",
                    "message": f'Playback track "{tr.name}" has input "{tr.input.type} {tr.input.channel}" instead of No Input.',
                }
            )
        # 4. Live microphone input with monitoring OFF and unarmed
        if tr.input.type == "Ext. In" and tr.monitoring == "off" and not tr.record_arm and not tr.mute:
            findings.append(
                {
                    "severity": "warning",
                    "track": tr.name,
                    "code": "live_mic_silent",
                    "message": f'Live input "{tr.name}" (In {tr.input.channel}) has monitoring Off and is unarmed, so it will be silent.',
                }
            )
        # 5. Hot faders / clipping risk
        if tr.volume_db > 3.5 and not tr.mute:
            findings.append(
                {
                    "severity": "warning",
                    "track": tr.name,
                    "code": "fader_too_hot",
                    "message": f'"{tr.name}" fader is pushed very hot (+{tr.volume_db:.1f} dB).',
                }
            )
        if tr.meter.clipping:
            findings.append(
                {
                    "severity": "critical",
                    "track": tr.name,
                    "code": "track_clipping",
                    "message": f'"{tr.name}" is clipping on its output meter.',
                }
            )
        # 6. Hard-panned utility/core tracks
        if abs(tr.pan) > 0.6 and (_LOW_END_TRACK.search(tr.name) or _VOCAL_TRACK.search(tr.name)):
            findings.append(
                {
                    "severity": "warning",
                    "track": tr.name,
                    "code": "core_track_hard_panned",
                    "message": f'"{tr.name}" is panned far to one side ({tr.pan:+.2f}); keep core bass/kick/lead vocals near centre.',
                }
            )
        # 7. EQ issues
        for issue in diagnose_eq(tr.eq, tr.name):
            findings.append(
                {
                    "severity": "warning",
                    "track": tr.name,
                    "code": "eq_problem",
                    "message": issue,
                }
            )

    # 8. Hot return tracks
    for ret in snapshot.returns:
        if ret.volume_db > 2.0 and not ret.mute:
            findings.append(
                {
                    "severity": "warning",
                    "track": ret.name,
                    "code": "return_too_hot",
                    "message": f'Shared effect "{ret.name}" is pushed hot (+{ret.volume_db:.1f} dB) and may wash out the mix.',
                }
            )

    # 9. Master clipping
    if snapshot.master.meter.clipping:
        findings.append(
            {
                "severity": "critical",
                "track": "Master",
                "code": "master_clipping",
                "message": "Main output is clipping — pull track faders down together to restore headroom.",
            }
        )

    return findings
