"""Canonical church part tracks, stem classification, stereo L/R pairing, and folders."""

from __future__ import annotations

import math
import re
from pathlib import Path

from holysound.models import FOLDER_META, FolderKey

# Ordered canonical church part tracks (order = creation/display order).
# Specific patterns (Synth Bass, Drum Loop) precede broader ones (Bass, Drums).
PARTS: list[tuple[str, re.Pattern[str]]] = [
    ("Click", re.compile(r"\b(click|metronome)\b", re.I)),
    ("Guide", re.compile(r"\b(guide|cues?|count[\s_-]*in|md)\b", re.I)),
    ("SMPTE", re.compile(r"\b(smpte|time[\s_-]*code|ltc)\b", re.I)),
    ("Loops", re.compile(r"\b(drum\s*loop|loops?|perc\s*loop|seq(uence)?)\b", re.I)),
    ("Drums", re.compile(r"\b(drums?|kick|snare|tom|hat|hihat|cymbal|overhead|oh|kit|clap|ride|crash)\b", re.I)),
    ("Perc", re.compile(r"\b(perc(ussion)?|shaker|tamb(ourine)?|cajon|conga|bongo|timpani)\b", re.I)),
    ("Synth Bass", re.compile(r"\b(synth\s*bass|sub\s*bass|moog\s*bass|808|bass\s*synth)\b", re.I)),
    ("Bass", re.compile(r"\b(bass|ebass|upright)\b", re.I)),
    ("Acoustic", re.compile(r"\b(acoustic|ag\d*|ac\s*gtr|nylon|mandolin|ukulele|banjo)\b", re.I)),
    ("Electric", re.compile(r"\b(electric|eg\d*|el\s*gtr|gtr|guitar|lead\s*gtr|rhythm\s*gtr|baritone)\b", re.I)),
    ("Piano", re.compile(r"\b(piano|grand|upright\s*piano|felt|rhodes|wurli|epiano|e-?piano)\b", re.I)),
    ("Organ", re.compile(r"\b(organ|b3|hammond)\b", re.I)),
    ("Keys", re.compile(r"\b(keys?|keyboard|nord|pad|pads|atmos|shimmer|drone)\b", re.I)),
    ("Strings", re.compile(r"\b(strings?|violin|viola|cello|orchestra|orch)\b", re.I)),
    ("Horns", re.compile(r"\b(horns?|brass|trumpet|sax|trombone|flute)\b", re.I)),
    ("Synths", re.compile(r"\b(synth|arp|lead\s*synth|poly|pluck|bell)\b", re.I)),
    ("FX", re.compile(r"\b(fx|sfx|riser|swell|impact|reverse|sweep)\b", re.I)),
    ("Lead Vocal", re.compile(r"\b(lead\s*vox|lead\s*vocal|main\s*vox|main\s*vocal|lv\b)\b", re.I)),
    ("Choir", re.compile(r"\b(choir|gang\s*vox|congregation)\b", re.I)),
    ("BGVs", re.compile(r"\b(bgv|bv|backing\s*vox|backing\s*vocal|harm(ony|onies)?|soprano|alto|tenor|vox|vocal)\b", re.I)),
    ("Crowd", re.compile(r"\b(crowd|room\s*mic|audience|applause)\b", re.I)),
]

PART_ORDER: dict[str, int] = {name: i for i, (name, _) in enumerate(PARTS)}

_FOLDER_RULES: list[tuple[FolderKey, re.Pattern[str]]] = [
    (
        "playback",
        re.compile(
            r"\b(click|guide|cue|count|loops?|playback|stems?|smpte|timecode|ltc|backing\s*track|tracks?|sequence|metronome|crowd|fx)\b",
            re.I,
        ),
    ),
    (
        "vocals",
        re.compile(
            r"\b(vox|vocal|voc|bgv|bv|choir|singer|harmon|lead\s*v|mic|speech|pastor|preacher|soprano|alto|tenor|announce)\b",
            re.I,
        ),
    ),
    (
        "instruments",
        re.compile(
            r"\b(drums?|kick|snare|toms?|hats?|overhead|perc|cajon|bass|gtr|guitar|acoustic|electric|eg\d*|ag\d*|keys?|piano|organ|synth|pad|rhodes|strings?|horns?|brass|nord|banjo|uke)\b",
            re.I,
        ),
    ),
]

_KEEPS_KEY_RE = re.compile(
    r"\b(click|guide|cue|count|smpte|timecode|ltc|metronome|drums?|kick|snare|perc|crowd|speech|pastor)\b",
    re.I,
)
_SMPTE_RE = re.compile(r"\b(smpte|time[\s_-]*code|ltc)\b", re.I)
_LR_SUFFIX = re.compile(r"^(.*?)[\s._-]+(L|R|Left|Right)$", re.I)
_TAKE_SUFFIX = re.compile(r"[\s._-]+\d+$")


def folder_color(folder: FolderKey) -> str:
    for item in FOLDER_META:
        if item["key"] == folder:
            return item["color"]
    return "slate"


def classify_folder(name: str) -> FolderKey:
    for key, pattern in _FOLDER_RULES:
        if pattern.search(name):
            return key
    return "other"


def is_timecode_name(name: str) -> bool:
    return bool(_SMPTE_RE.search(name))


def default_keeps_key(name: str) -> bool:
    """Return True if transposing a song should leave this track unshifted by default."""
    return bool(_KEEPS_KEY_RE.search(name))


def clean_stem_name(filename: str) -> str:
    stem = Path(filename).stem
    # Strip common numeric track prefixes like "01 - " or "03_"
    stem = re.sub(r"^\d+[\s._-]+", "", stem).strip()
    return stem or Path(filename).stem


def part_for(stem_name: str) -> str | None:
    cleaned = clean_stem_name(stem_name)
    for part_name, pattern in PARTS:
        if pattern.search(cleaned):
            return part_name
    return None


def detect_stereo_pairs(file_ids: list[str]) -> dict[str, int]:
    """Return pan side (-1 left, +1 right, 0 centre) for matched L/R stem pairs."""
    by_base: dict[str, dict[str, str]] = {}
    sides: dict[str, int] = {fid: 0 for fid in file_ids}

    for fid in file_ids:
        stem = clean_stem_name(fid)
        m = _LR_SUFFIX.match(stem)
        if not m:
            continue
        base = m.group(1).strip().casefold()
        side_token = m.group(2).casefold()
        side = "l" if side_token.startswith("l") else "r"
        parent = str(Path(fid).parent).casefold()
        by_base.setdefault(f"{parent}::{base}", {})[side] = fid

    for pair in by_base.values():
        if "l" in pair and "r" in pair:
            sides[pair["l"]] = -1
            sides[pair["r"]] = 1
    return sides


def plan_parts(file_ids: list[str]) -> dict[str, list[str]]:
    """Group a song's stem file IDs into ordered canonical part tracks."""
    grouped: dict[str, list[str]] = {}
    for fid in file_ids:
        part = part_for(fid)
        if part is None:
            stem = clean_stem_name(fid)
            m = _LR_SUFFIX.match(stem)
            if m:
                stem = m.group(1).strip()
            stem = _TAKE_SUFFIX.sub("", stem).strip() or clean_stem_name(fid)
            part = stem
        grouped.setdefault(part, []).append(fid)

    def sort_key(item: tuple[str, list[str]]) -> tuple[int, str]:
        name = item[0]
        return (PART_ORDER.get(name, 999), name.casefold())

    return dict(sorted(grouped.items(), key=sort_key))


def starting_fader_db(part_count: int) -> float:
    """Choose a safe starting fader level so N simultaneous part tracks never clip Main."""
    n = max(1, part_count)
    # Approximate incoherent summation headroom (-10*log10(n) minus 3 dB margin), clamped -18..-4 dB
    db = -10.0 * math.log10(n) - 2.0
    return round(max(-18.0, min(-4.0, db)), 1)


def describe_part_plan(song_name: str, grouped: dict[str, list[str]]) -> str:
    lines = [f"Part plan for {song_name} ({len(grouped)} part tracks):"]
    for part, fids in grouped.items():
        if len(fids) == 1:
            lines.append(f"  - {part}: {fids[0]}")
        else:
            lines.append(f"  - {part} (mix {len(fids)} stems): {', '.join(fids)}")
    return "\n".join(lines)
