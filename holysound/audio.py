"""Unified pure-stdlib audio DSP engine: WAV/AIFF reading, loudness, envelopes, BPM, chroma key, mixdown, vendor .als."""

from __future__ import annotations

import array
import gzip
import math
import os
import re
import struct
import sys
import wave
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from holysound.parts import clean_stem_name, detect_stereo_pairs, plan_parts

AUDIO_EXTENSIONS: set[str] = {
    ".wav",
    ".wave",
    ".aif",
    ".aiff",
    ".aifc",
    ".mp3",
    ".m4a",
    ".flac",
    ".ogg",
}
MEASURABLE_EXTENSIONS: set[str] = {".wav", ".wave", ".aif", ".aiff", ".aifc"}

MAX_SCAN_DEPTH = 3
MAX_SCAN_FILES = 200
WINDOW_SECONDS = 0.4
SILENT_DBFS = -60.0
PEAK_TARGET_DBFS = -1.0

# Krumhansl-Kessler pitch-class profiles (C, C#, D, D#, E, F, F#, G, G#, A, A#, B)
_KK_MAJOR = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88]
_KK_MINOR = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17]
_NOTE_NAMES = ["C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"]

_CLICK_RE = re.compile(r"\b(click|metronome)\b", re.I)
_NON_MUSICAL_RE = re.compile(r"\b(click|metronome|guide|cues?|count|smpte|timecode|ltc|crowd|room\s*mic)\b", re.I)
_INSTRUMENT_RE = re.compile(
    r"\b(drums?|kick|snare|tom|hat|overhead|perc|shaker|tamb|bass|gtr|guitar|acoustic|electric|piano|organ|keys?|synth|pad|strings?|horns?|brass|loops?|fx|click|guide|smpte)\b",
    re.I,
)
_BACKING_VOCAL_RE = re.compile(r"\b(bgv|bv|backing|harm|choir|soprano|alto|tenor)\b", re.I)
_PITCHED_STEM_RE = re.compile(r"\b(piano|keys?|organ|pad|synth|strings?|acoustic|electric|gtr|guitar|bass)\b", re.I)


class AudioFileError(Exception):
    """Volunteer-friendly error raised when browsing or decoding audio files."""


@dataclass
class AudioHeader:
    container: str
    kind: str  # "int" | "float"
    channels: int
    rate: int
    bits: int
    big_endian: bool
    offset: int
    length: int


@dataclass
class AudioMetrics:
    file_id: str
    path: str
    format: str
    measured: bool
    seconds: float = 0.0
    channels: int = 0
    sample_rate: int = 0
    bits: int = 0
    silent: bool = False
    clipping: bool = False
    peak_dbfs: float | None = None
    active_rms_dbfs: float | None = None
    loud_p90_dbfs: float | None = None
    sounding_pct: int = 0
    problem: str | None = None


def _allowed_roots() -> list[Path]:
    roots = [Path.home().resolve()]
    volumes = Path("/Volumes")
    if volumes.exists():
        roots.append(volumes.resolve())
    extra = os.environ.get("HOLYSOUND_ALLOWED_ROOTS", "")
    for item in extra.split(os.pathsep):
        if item.strip():
            roots.append(Path(item.strip()).expanduser().resolve())
    return roots


def is_path_allowed(path: Path) -> bool:
    resolved = path.expanduser().resolve()
    for root in _allowed_roots():
        try:
            resolved.relative_to(root)
            return True
        except ValueError:
            continue
    return False


def shortcut_roots() -> list[dict[str, str]]:
    home = Path.home().resolve()
    candidates = [
        ("Home", home),
        ("Music", home / "Music"),
        ("Desktop", home / "Desktop"),
        ("Downloads", home / "Downloads"),
        ("Documents", home / "Documents"),
    ]
    out: list[dict[str, str]] = []
    for label, p in candidates:
        if p.is_dir():
            out.append({"label": label, "path": str(p)})
    volumes = Path("/Volumes")
    if volumes.is_dir():
        for child in sorted(volumes.iterdir()):
            if child.is_dir() and not child.name.startswith("."):
                out.append({"label": child.name, "path": str(child)})
    return out


def _checked_folder(path: str | Path | None) -> Path:
    if path is None or str(path).strip() == "":
        music = Path.home() / "Music"
        target = music if music.is_dir() else Path.home()
    else:
        target = Path(path).expanduser()
    resolved = target.resolve()
    if not is_path_allowed(resolved):
        raise AudioFileError("HolySound can only look inside your home folder and attached drives.")
    if not resolved.exists() or not resolved.is_dir():
        raise AudioFileError(f"That folder doesn't exist: {target}")
    return resolved


def browse_folder(path: str | Path | None = None) -> dict[str, Any]:
    folder = _checked_folder(path)
    home = Path.home().resolve()
    try:
        rel = folder.relative_to(home)
        display = "~" if str(rel) == "." else f"~/{rel}"
    except ValueError:
        display = str(folder)

    folders: list[dict[str, Any]] = []
    audio_files: list[str] = []
    try:
        entries = sorted(folder.iterdir(), key=lambda p: p.name.casefold())
    except PermissionError as exc:
        raise AudioFileError(f"Permission denied opening {folder.name}.") from exc

    for entry in entries:
        if entry.name.startswith("."):
            continue
        if entry.is_dir():
            try:
                audio_count = sum(
                    1
                    for c in entry.iterdir()
                    if c.is_file() and c.suffix.lower() in AUDIO_EXTENSIONS and not c.name.startswith(".")
                )
            except OSError:
                audio_count = 0
            folders.append({"name": entry.name, "path": str(entry), "audio": audio_count})
        elif entry.is_file() and entry.suffix.lower() in AUDIO_EXTENSIONS:
            audio_files.append(entry.name)

    parent = folder.parent if folder.parent != folder and is_path_allowed(folder.parent) else None
    return {
        "path": str(folder),
        "display": display,
        "name": folder.name,
        "parent": str(parent) if parent else None,
        "roots": shortcut_roots(),
        "folders": folders,
        "audio": audio_files,
    }


def scan_folder(path: str | Path) -> tuple[Path, list[tuple[str, Path]]]:
    folder = _checked_folder(path)
    found: list[tuple[str, Path]] = []
    base_depth = len(folder.parts)

    for root_str, dirnames, filenames in os.walk(folder):
        root = Path(root_str)
        depth = len(root.parts) - base_depth
        dirnames[:] = sorted([d for d in dirnames if not d.startswith(".")], key=str.casefold)
        if depth >= MAX_SCAN_DEPTH:
            dirnames[:] = []

        for fname in sorted(filenames, key=str.casefold):
            if fname.startswith("."):
                continue
            fpath = root / fname
            if fpath.suffix.lower() in AUDIO_EXTENSIONS:
                rel = fpath.relative_to(folder)
                file_id = f"{folder.name}/{rel.as_posix()}"
                found.append((file_id, fpath))
                if len(found) >= MAX_SCAN_FILES:
                    return folder, found

    return folder, found


def _db(linear: float) -> float:
    if linear <= 1e-12:
        return float("-inf")
    return 20.0 * math.log10(linear)


def _decode_ieee_extended80(buf: bytes) -> int:
    """Decode big-endian 80-bit IEEE 754 extended float (used for AIFF sample rates)."""
    expon, hi_mant, lo_mant = struct.unpack(">HII", buf)
    sign = -1.0 if (expon & 0x8000) else 1.0
    expon &= 0x7FFF
    if expon == 0 and hi_mant == 0 and lo_mant == 0:
        return 0
    val = math.ldexp(float(hi_mant), expon - 16383 - 31) + math.ldexp(float(lo_mant), expon - 16383 - 63)
    return int(round(sign * val))


def _parse_wav_header(path: Path) -> AudioHeader:
    file_size = path.stat().st_size
    with path.open("rb") as fh:
        riff = fh.read(12)
        if len(riff) < 12 or riff[:4] != b"RIFF" or riff[8:12] != b"WAVE":
            raise AudioFileError("not a WAV file")
        fmt: dict[str, Any] | None = None
        while True:
            hdr = fh.read(8)
            if len(hdr) < 8:
                break
            chunk_id, chunk_size = struct.unpack("<4sI", hdr)
            pos = fh.tell()
            if chunk_id == b"fmt ":
                body = fh.read(chunk_size)
                if len(body) < 16:
                    raise AudioFileError("truncated WAV format chunk")
                audio_fmt, channels, rate, _byte_rate, _align, bits = struct.unpack("<HHIIHH", body[:16])
                if audio_fmt == 0xFFFE and len(body) >= 40:
                    audio_fmt = struct.unpack("<H", body[24:26])[0]
                if audio_fmt == 1:
                    kind = "int"
                elif audio_fmt == 3:
                    kind = "float"
                else:
                    raise AudioFileError("compressed WAV")
                fmt = {"channels": channels, "rate": rate, "bits": bits, "kind": kind}
            elif chunk_id == b"data":
                if fmt is None:
                    raise AudioFileError("WAV data before fmt chunk")
                actual_len = min(chunk_size, max(0, file_size - pos))
                return AudioHeader(
                    container="WAV",
                    kind=fmt["kind"],
                    channels=fmt["channels"],
                    rate=fmt["rate"],
                    bits=fmt["bits"],
                    big_endian=False,
                    offset=pos,
                    length=actual_len,
                )
            next_pos = pos + chunk_size + (chunk_size & 1)
            fh.seek(next_pos)
    raise AudioFileError("WAV file has no audio data")


def _parse_aiff_header(path: Path) -> AudioHeader:
    file_size = path.stat().st_size
    with path.open("rb") as fh:
        form = fh.read(12)
        if len(form) < 12 or form[:4] != b"FORM" or form[8:12] not in (b"AIFF", b"AIFC"):
            raise AudioFileError("not an AIFF file")
        is_aifc = form[8:12] == b"AIFC"
        comm: dict[str, Any] | None = None
        while True:
            hdr = fh.read(8)
            if len(hdr) < 8:
                break
            chunk_id, chunk_size = struct.unpack(">4sI", hdr)
            pos = fh.tell()
            if chunk_id == b"COMM":
                body = fh.read(chunk_size)
                channels, _frames, bits = struct.unpack(">HIH", body[:8])
                rate = _decode_ieee_extended80(body[8:18])
                kind = "int"
                big_endian = True
                if is_aifc and len(body) >= 22:
                    comp = body[18:22]
                    if comp == b"NONE":
                        pass
                    elif comp == b"sowt":
                        big_endian = False
                    elif comp in (b"fl32", b"FL32"):
                        kind = "float"
                    else:
                        raise AudioFileError("compressed AIFF")
                comm = {"channels": channels, "rate": rate, "bits": bits, "kind": kind, "big_endian": big_endian}
            elif chunk_id == b"SSND":
                if comm is None:
                    raise AudioFileError("AIFF sound data before COMM chunk")
                ssnd_offset, _block_size = struct.unpack(">II", fh.read(8))
                data_pos = pos + 8 + ssnd_offset
                data_len = min(max(0, chunk_size - 8 - ssnd_offset), max(0, file_size - data_pos))
                return AudioHeader(
                    container="AIFF",
                    kind=comm["kind"],
                    channels=comm["channels"],
                    rate=comm["rate"],
                    bits=comm["bits"],
                    big_endian=comm["big_endian"],
                    offset=data_pos,
                    length=data_len,
                )
            next_pos = pos + chunk_size + (chunk_size & 1)
            fh.seek(next_pos)
    raise AudioFileError("AIFF file has no audio data")


def parse_header(path: Path) -> AudioHeader:
    suffix = path.suffix.lower()
    if suffix in (".wav", ".wave"):
        return _parse_wav_header(path)
    if suffix in (".aif", ".aiff", ".aifc"):
        return _parse_aiff_header(path)
    raise AudioFileError(f"unsupported format ({suffix})")


def _decode_samples(raw: bytes, hdr: AudioHeader) -> tuple[array.array, float]:
    """Decode interleaved PCM/float bytes into an array + full_scale divisor."""
    host_big = sys.byteorder == "big"
    need_swap = hdr.big_endian != host_big

    if hdr.kind == "int":
        if hdr.bits == 16:
            arr = array.array("h")
            arr.frombytes(raw[: len(raw) - (len(raw) % 2)])
            if need_swap:
                arr.byteswap()
            return arr, 32768.0
        if hdr.bits == 24:
            # Widen 3-byte signed ints into 4-byte native ints (value placed in upper 24 bits)
            n_samples = len(raw) // 3
            raw = raw[: n_samples * 3]
            buf = bytearray(n_samples * 4)
            if hdr.big_endian:
                buf[0::4] = raw[0::3]
                buf[1::4] = raw[1::3]
                buf[2::4] = raw[2::3]
            else:
                buf[1::4] = raw[0::3]
                buf[2::4] = raw[1::3]
                buf[3::4] = raw[2::3]
            arr = array.array("i")
            arr.frombytes(buf)
            if need_swap:
                arr.byteswap()
            return arr, float(1 << 31)
        if hdr.bits == 32:
            arr = array.array("i")
            arr.frombytes(raw[: len(raw) - (len(raw) % 4)])
            if need_swap:
                arr.byteswap()
            return arr, float(1 << 31)
        raise AudioFileError(f"{hdr.bits}-bit int audio not supported")

    if hdr.kind == "float":
        if hdr.bits == 32:
            arr = array.array("f")
            arr.frombytes(raw[: len(raw) - (len(raw) % 4)])
            if need_swap:
                arr.byteswap()
            return arr, 1.0
        if hdr.bits == 64:
            arr = array.array("d")
            arr.frombytes(raw[: len(raw) - (len(raw) % 8)])
            if need_swap:
                arr.byteswap()
            return arr, 1.0
    raise AudioFileError(f"{hdr.bits}-bit {hdr.kind} audio not supported")


def _iter_windows(path: Path, hdr: AudioHeader, window_sec: float):
    frame_bytes = hdr.channels * (hdr.bits // 8)
    if frame_bytes <= 0 or hdr.rate <= 0:
        return
    frames_per_win = max(1, int(round(hdr.rate * window_sec)))
    win_bytes = frames_per_win * frame_bytes
    remaining = hdr.length
    with path.open("rb") as fh:
        fh.seek(hdr.offset)
        while remaining >= frame_bytes:
            chunk = fh.read(min(win_bytes, remaining))
            if not chunk:
                break
            aligned = len(chunk) - (len(chunk) % frame_bytes)
            if aligned <= 0:
                break
            remaining -= aligned
            yield _decode_samples(chunk[:aligned], hdr)


def measure_file(path: Path, file_id: str | None = None) -> AudioMetrics:
    """Measure one audio file using HolySound's single unified loudness algorithm."""
    fid = file_id or path.name
    if path.suffix.lower() not in MEASURABLE_EXTENSIONS:
        return AudioMetrics(
            file_id=fid,
            path=str(path),
            format=path.suffix.lstrip(".").upper() or "AUDIO",
            measured=False,
            problem="only WAV and AIFF are measured directly",
        )
    try:
        hdr = parse_header(path)
        frame_bytes = hdr.channels * (hdr.bits // 8)
        total_frames = hdr.length // max(1, frame_bytes)
        seconds = total_frames / max(1, hdr.rate)
        fmt = f"{hdr.container} {hdr.bits}-bit{' float' if hdr.kind == 'float' else ''}"

        max_abs = 0.0
        sounding_dbs: list[float] = []
        sounding_powers: list[float] = []
        total_windows = 0

        for samples, full_scale in _iter_windows(path, hdr, WINDOW_SECONDS):
            if not samples:
                continue
            total_windows += 1
            # True peak over every sample
            local_max = max(abs(min(samples)), abs(max(samples))) / full_scale
            if local_max > max_abs:
                max_abs = local_max
            # Strided RMS over up to 2048 samples per window
            step = max(1, len(samples) // 2048)
            sq_sum = 0.0
            count = 0
            for idx in range(0, len(samples), step):
                v = samples[idx] / full_scale
                sq_sum += v * v
                count += 1
            mean_sq = sq_sum / max(1, count)
            rms = math.sqrt(mean_sq)
            win_db = _db(rms)
            if win_db > SILENT_DBFS:
                sounding_dbs.append(win_db)
                sounding_powers.append(mean_sq)

        peak_db = round(_db(max_abs), 1) if max_abs > 0 else None
        if not sounding_dbs:
            return AudioMetrics(
                file_id=fid,
                path=str(path),
                format=fmt,
                measured=True,
                seconds=round(seconds, 2),
                channels=hdr.channels,
                sample_rate=hdr.rate,
                bits=hdr.bits,
                silent=True,
                clipping=False,
                peak_dbfs=peak_db,
                sounding_pct=0,
            )

        sounding_dbs.sort()
        p90_idx = min(len(sounding_dbs) - 1, int(len(sounding_dbs) * 0.9))
        loud_p90 = round(sounding_dbs[p90_idx], 1)
        active_rms = round(_db(math.sqrt(sum(sounding_powers) / len(sounding_powers))), 1)
        sounding_pct = round(100 * len(sounding_dbs) / max(1, total_windows))
        return AudioMetrics(
            file_id=fid,
            path=str(path),
            format=fmt,
            measured=True,
            seconds=round(seconds, 2),
            channels=hdr.channels,
            sample_rate=hdr.rate,
            bits=hdr.bits,
            silent=False,
            clipping=(peak_db is not None and peak_db >= -0.1),
            peak_dbfs=peak_db,
            active_rms_dbfs=active_rms,
            loud_p90_dbfs=loud_p90,
            sounding_pct=sounding_pct,
        )
    except (AudioFileError, OSError, struct.error, ValueError) as exc:
        return AudioMetrics(
            file_id=fid,
            path=str(path),
            format=path.suffix.lstrip(".").upper(),
            measured=False,
            problem=str(exc),
        )


def describe_metrics(m: AudioMetrics) -> str:
    if not m.measured:
        return f'- "{m.file_id}" — not measured ({m.problem or "unreadable"})'
    mins = int(m.seconds // 60)
    secs = int(m.seconds % 60)
    ch = "mono" if m.channels == 1 else ("stereo" if m.channels == 2 else f"{m.channels}ch")
    base = f'- "{m.file_id}" — {mins}:{secs:02d}, {ch}, {m.sample_rate // 1000} kHz {m.format}'
    if m.silent:
        return f"{base}, SILENT (below {SILENT_DBFS:.0f} dBFS)"
    clip = " CLIPS" if m.clipping else ""
    return (
        f"{base}, peak {m.peak_dbfs:.1f} dBFS, active RMS {m.active_rms_dbfs:.1f} dBFS, "
        f"loud parts {m.loud_p90_dbfs:.1f} dBFS, sounding {m.sounding_pct}%{clip}"
    )


def envelope(path: Path, window_sec: float = 1.0) -> list[float] | None:
    try:
        hdr = parse_header(path)
        out: list[float] = []
        for samples, full_scale in _iter_windows(path, hdr, window_sec):
            if not samples:
                out.append(float("-inf"))
                continue
            step = max(1, len(samples) // 1024)
            sq = 0.0
            n = 0
            for i in range(0, len(samples), step):
                v = samples[i] / full_scale
                sq += v * v
                n += 1
            out.append(_db(math.sqrt(sq / max(1, n))))
        return out
    except Exception:
        return None


def detect_onsets(path: Path) -> list[float] | None:
    """Detect transient hit times (seconds) on a click track (10 ms windows)."""
    try:
        hdr = parse_header(path)
        peaks: list[float] = []
        for samples, full_scale in _iter_windows(path, hdr, 0.01):
            if not samples:
                peaks.append(0.0)
                continue
            peaks.append(max(abs(min(samples)), abs(max(samples))) / full_scale)
        if not peaks:
            return []
        global_max = max(peaks)
        if global_max < 1e-4:
            return []
        thresh = global_max * 0.30
        hits: list[float] = []
        above = False
        last_t = -1.0
        for idx, p in enumerate(peaks):
            t = idx * 0.01
            if p >= thresh and not above and (t - last_t) >= 0.10:
                hits.append(t)
                last_t = t
                above = True
            elif p < thresh * 0.6:
                above = False
        return hits
    except Exception:
        return None


def detect_bpm_from_click(path: Path) -> tuple[float, bool] | None:
    """Estimate BPM from a click track's onsets using median-anchored gap averaging."""
    hits = detect_onsets(path)
    if not hits or len(hits) < 6:
        return None
    gaps = [b - a for a, b in zip(hits, hits[1:]) if 0.2 <= (b - a) <= 2.0]
    if len(gaps) < 4:
        return None
    gaps.sort()
    median = gaps[len(gaps) // 2]
    near = [g for g in gaps if abs(g - median) <= median * 0.15]
    if not near:
        return None
    avg_gap = sum(near) / len(near)
    bpm = round(60.0 / avg_gap, 1)
    return bpm, (bpm > 140.0)


def _goertzel_power(samples: list[float], sample_rate: int, freq_hz: float) -> float:
    n = len(samples)
    if n == 0:
        return 0.0
    k = int(0.5 + (n * freq_hz) / sample_rate)
    omega = (2.0 * math.pi * k) / n
    coeff = 2.0 * math.cos(omega)
    s0 = s1 = s2 = 0.0
    for x in samples:
        s0 = x + coeff * s1 - s2
        s2 = s1
        s1 = s0
    return max(0.0, s1 * s1 + s2 * s2 - coeff * s1 * s2)


def _pearson(xs: list[float], ys: list[float]) -> float:
    mx = sum(xs) / len(xs)
    my = sum(ys) / len(ys)
    num = sum((x - mx) * (y - my) for x, y in zip(xs, ys))
    dx = math.sqrt(sum((x - mx) ** 2 for x in xs))
    dy = math.sqrt(sum((y - my) ** 2 for y in ys))
    if dx <= 1e-12 or dy <= 1e-12:
        return 0.0
    return num / (dx * dy)


def detect_song_key(stems: list[tuple[str, Path]]) -> dict[str, Any] | None:
    """Estimate musical key using Krumhansl-Kessler chroma correlation over pitched stems."""
    pitched = [(n, p) for n, p in stems if p.suffix.lower() in MEASURABLE_EXTENSIONS and _PITCHED_STEM_RE.search(n)]
    if not pitched:
        pitched = [
            (n, p)
            for n, p in stems
            if p.suffix.lower() in MEASURABLE_EXTENSIONS and not _NON_MUSICAL_RE.search(n)
        ]
    if not pitched:
        return None

    chroma = [0.0] * 12
    used_stems: list[str] = []
    # 36 notes: E2 (MIDI 40) .. D#5 (MIDI 75)
    midi_notes = list(range(40, 76))
    freqs = [(m % 12, 440.0 * (2.0 ** ((m - 69) / 12.0))) for m in midi_notes]

    for name, path in pitched[:8]:
        try:
            hdr = parse_header(path)
        except AudioFileError:
            continue
        frame_bytes = hdr.channels * (hdr.bits // 8)
        total_frames = hdr.length // max(1, frame_bytes)
        if total_frames < hdr.rate // 4:
            continue
        # Sample up to 20 evenly spaced short 0.15s windows, decimated to ~8 kHz for speed
        decim = max(1, hdr.rate // 8000)
        eff_rate = hdr.rate / decim
        win_frames = min(total_frames, int(hdr.rate * 0.12))
        n_segs = min(20, max(1, total_frames // max(1, win_frames)))
        seg_step = max(1, (total_frames - win_frames) // max(1, n_segs))
        stem_added = False

        with path.open("rb") as fh:
            for s in range(n_segs):
                start_frame = s * seg_step
                fh.seek(hdr.offset + start_frame * frame_bytes)
                raw = fh.read(win_frames * frame_bytes)
                if len(raw) < frame_bytes * 64:
                    continue
                arr, full_scale = _decode_samples(raw, hdr)
                mono: list[float] = []
                stride = hdr.channels * decim
                for idx in range(0, len(arr), stride):
                    mono.append(arr[idx] / full_scale)
                rms = math.sqrt(sum(v * v for v in mono) / max(1, len(mono)))
                if _db(rms) < -45.0:
                    continue
                seg_chroma = [0.0] * 12
                for pc, freq in freqs:
                    seg_chroma[pc] += math.sqrt(_goertzel_power(mono, int(eff_rate), freq))
                total_e = sum(seg_chroma)
                if total_e > 1e-9:
                    for i in range(12):
                        chroma[i] += seg_chroma[i] / total_e
                    stem_added = True
        if stem_added:
            used_stems.append(name)

    if not used_stems or sum(chroma) <= 1e-9:
        return None

    scores: list[tuple[float, str, str, str]] = []
    for tonic_idx, tonic_name in enumerate(_NOTE_NAMES):
        rotated = chroma[tonic_idx:] + chroma[:tonic_idx]
        scores.append((_pearson(rotated, _KK_MAJOR), f"{tonic_name} major", tonic_name, "major"))
        scores.append((_pearson(rotated, _KK_MINOR), f"{tonic_name} minor", tonic_name, "minor"))
    scores.sort(key=lambda x: x[0], reverse=True)
    best = scores[0]
    runner = scores[1]
    return {
        "key": best[1],
        "tonic": best[2],
        "mode": best[3],
        "confidence_gap": round(best[0] - runner[0], 3),
        "clear": (best[0] - runner[0]) >= 0.08,
        "runner_up": runner[1],
        "stems": used_stems,
    }


def _fmt_mmss(sec: int) -> str:
    return f"{sec // 60}:{sec % 60:02d}"


def analyze_song_stems(stems: list[tuple[str, Path]]) -> str:
    """Turn a song's audio stems into a concise textual arrangement/structure report for the AI."""
    if not stems:
        return "No stems available to listen to."
    envelopes: dict[str, list[bool]] = {}
    unreadable: list[str] = []
    max_len = 0
    bpm_info: tuple[float, bool] | None = None

    for name, path in stems:
        if path.suffix.lower() not in MEASURABLE_EXTENSIONS:
            unreadable.append(name)
            continue
        env = envelope(path, 1.0)
        if not env:
            unreadable.append(name)
            continue
        max_len = max(max_len, len(env))
        non_silent = sorted(v for v in env if v > SILENT_DBFS)
        if not non_silent:
            envelopes[name] = [False] * len(env)
        else:
            p90 = non_silent[min(len(non_silent) - 1, int(len(non_silent) * 0.9))]
            thresh = max(SILENT_DBFS, p90 - 15.0)
            envelopes[name] = [v >= thresh for v in env]
        if bpm_info is None and _CLICK_RE.search(name):
            bpm_info = detect_bpm_from_click(path)

    if not envelopes:
        return "Couldn't read any WAV or AIFF stems for this song."

    lines = [f"Listened to {len(envelopes)} stems ({_fmt_mmss(max_len)} long)."]
    if bpm_info:
        bpm, half_hint = bpm_info
        extra = f" (or {bpm / 2:.1f} BPM half-time)" if half_hint else ""
        lines.append(f"Tempo from click: about {bpm} BPM{extra}.")

    lines.append("\nWhen each part sounds:")
    musical_parts: dict[str, list[bool]] = {}
    voices: list[tuple[str, int]] = []

    for name in sorted(envelopes, key=str.casefold):
        flags = envelopes[name]
        # Bridge gaps <= 4s
        bridged = list(flags)
        idx = 0
        while idx < len(bridged):
            if not bridged[idx]:
                start = idx
                while idx < len(bridged) and not bridged[idx]:
                    idx += 1
                if start > 0 and idx < len(bridged) and (idx - start) <= 4:
                    for j in range(start, idx):
                        bridged[j] = True
            else:
                idx += 1
        # Extract runs >= 2s
        runs: list[tuple[int, int]] = []
        idx = 0
        while idx < len(bridged):
            if bridged[idx]:
                s = idx
                while idx < len(bridged) and bridged[idx]:
                    idx += 1
                if (idx - s) >= 2:
                    runs.append((s, idx))
            else:
                idx += 1
        if not runs:
            lines.append(f"  {name}: silent")
        elif len(runs) == 1 and runs[0][0] <= 5 and (max_len - runs[0][1]) <= 5:
            lines.append(f"  {name}: the whole song")
        else:
            spans = ", ".join(f"{_fmt_mmss(a)}-{_fmt_mmss(b)}" for a, b in runs[:8])
            lines.append(f"  {name}: {spans}")

        if not _NON_MUSICAL_RE.search(name):
            musical_parts[name] = bridged + [False] * (max_len - len(bridged))
            if not _INSTRUMENT_RE.search(name):
                sounding_s = sum(1 for x in bridged if x)
                voices.append((name, sounding_s))

    # Build section transitions from musical parts
    if musical_parts and max_len > 0:
        raw_secs: list[tuple[int, int, frozenset[str]]] = []
        cur_set: frozenset[str] | None = None
        cur_start = 0
        for sec in range(max_len):
            active = frozenset(n for n, arr in musical_parts.items() if sec < len(arr) and arr[sec])
            if active != cur_set:
                if cur_set is not None:
                    raw_secs.append((cur_start, sec, cur_set))
                cur_set = active
                cur_start = sec
        if cur_set is not None:
            raw_secs.append((cur_start, max_len, cur_set))

        # Fold short sections (< 6s) into predecessor
        merged: list[tuple[int, int, frozenset[str]]] = []
        for a, b, sset in raw_secs:
            if merged and (b - a) < 6:
                pa, _pb, pset = merged[-1]
                merged[-1] = (pa, b, pset)
            elif merged and merged[-1][2] == sset:
                pa, _pb, pset = merged[-1]
                merged[-1] = (pa, b, pset)
            else:
                merged.append((a, b, sset))

        non_empty = [m for m in merged if m[2]]
        if non_empty:
            lines.append("\nSections (parts entering/exiting):")
            prev: frozenset[str] = frozenset()
            for a, b, sset in non_empty[:20]:
                entered = sorted(sset - prev)
                exited = sorted(prev - sset)
                notes: list[str] = []
                if entered:
                    notes.append("in: " + ", ".join(entered))
                if exited:
                    notes.append("out: " + ", ".join(exited))
                if notes:
                    lines.append(f"  {_fmt_mmss(a)}-{_fmt_mmss(b)}  {'; '.join(notes)}")
                prev = sset

    if voices and max_len > 0:
        voices.sort(key=lambda x: x[1], reverse=True)
        pcts = ", ".join(f"{n} {round(100 * s / max_len)}%" for n, s in voices)
        lines.append(f"\nVoices (sounding share): {pcts}.")
        non_backing = [v for v in voices if not _BACKING_VOCAL_RE.search(v[0])]
        lead = (non_backing or voices)[0][0]
        lines.append(f"Likely lead vocal: {lead}.")

    if unreadable:
        lines.append(f"\nCouldn't listen to: {', '.join(unreadable)} (WAV/AIFF only).")
    return "\n".join(lines)


def mixdown_stems(sources: list[tuple[Path, float, int]], out_path: Path) -> dict[str, Any]:
    """Sum multiple stems [(path, gain_db, pan_side -1/0/1)] into one peak-safe 24-bit stereo WAV."""
    if not sources:
        raise AudioFileError("No source stems provided for mixdown.")

    headers: list[AudioHeader] = []
    for src_path, _gain, _side in sources:
        headers.append(parse_header(src_path))
    rate = headers[0].rate
    for hdr in headers[1:]:
        if hdr.rate != rate:
            raise AudioFileError(f"Cannot mix stems with mismatched sample rates ({rate} Hz vs {hdr.rate} Hz).")

    max_frames = max(h.length // max(1, h.channels * (h.bits // 8)) for h in headers)
    left = array.array("d", [0.0] * max_frames)
    right = array.array("d", [0.0] * max_frames)

    for (src_path, gain_db, side), hdr in zip(sources, headers):
        lin_gain = 10.0 ** (gain_db / 20.0)
        with src_path.open("rb") as fh:
            fh.seek(hdr.offset)
            raw = fh.read(hdr.length)
        samples, full_scale = _decode_samples(raw, hdr)
        ch = hdr.channels
        n_frames = len(samples) // max(1, ch)
        inv_scale = lin_gain / full_scale

        if ch == 1:
            l_w = 1.0 if side <= 0 else 0.0
            r_w = 1.0 if side >= 0 else 0.0
            for i in range(n_frames):
                v = samples[i] * inv_scale
                left[i] += v * l_w
                right[i] += v * r_w
        else:
            for i in range(n_frames):
                base = i * ch
                vl = samples[base] * inv_scale
                vr = samples[base + 1] * inv_scale
                if side < 0:
                    left[i] += 0.5 * (vl + vr)
                elif side > 0:
                    right[i] += 0.5 * (vl + vr)
                else:
                    left[i] += vl
                    right[i] += vr

    peak = 0.0
    for i in range(max_frames):
        al = abs(left[i])
        ar = abs(right[i])
        if al > peak:
            peak = al
        if ar > peak:
            peak = ar

    target_lin = 10.0 ** (PEAK_TARGET_DBFS / 20.0)
    if peak > 1e-9:
        scale = target_lin / peak
        applied_scale_db = round(_db(scale), 2)
    else:
        scale = 1.0
        applied_scale_db = 0.0

    # Write 24-bit little-endian stereo PCM WAV
    out_path.parent.mkdir(parents=True, exist_ok=True)
    full24 = float((1 << 23) - 1)
    pcm = bytearray(max_frames * 6)
    pos = 0
    for i in range(max_frames):
        lv = max(-1.0, min(1.0, left[i] * scale))
        rv = max(-1.0, min(1.0, right[i] * scale))
        li = int(round(lv * full24))
        ri = int(round(rv * full24))
        pcm[pos : pos + 3] = li.to_bytes(3, "little", signed=True)
        pcm[pos + 3 : pos + 6] = ri.to_bytes(3, "little", signed=True)
        pos += 6

    with wave.open(str(out_path), "wb") as wf:
        wf.setnchannels(2)
        wf.setsampwidth(3)
        wf.setframerate(rate)
        wf.writeframes(pcm)

    return {
        "path": str(out_path),
        "channels": 2,
        "sample_rate": rate,
        "seconds": round(max_frames / max(1, rate), 2),
        "scale_db": applied_scale_db,
        "clip_gain_compensation_db": round(-applied_scale_db, 2),
    }


def find_vendor_als(folder: Path) -> Path | None:
    """Locate a single vendor .als file inside folder or its immediate parent."""
    direct = [p for p in folder.iterdir() if p.is_file() and p.suffix.lower() == ".als"]
    if len(direct) == 1:
        return direct[0]
    if len(direct) > 1:
        return None
    if folder.parent != folder and is_path_allowed(folder.parent):
        parent_als = [p for p in folder.parent.iterdir() if p.is_file() and p.suffix.lower() == ".als"]
        if len(parent_als) == 1:
            return parent_als[0]
    return None


def read_vendor_als(path: Path) -> dict[str, Any] | None:
    """Read-only parser for MultiTracks/Washed vendor .als sets (tempo, section locators, tracks)."""
    try:
        raw = path.read_bytes()
        if raw[:2] == b"\x1f\x8b":
            xml_bytes = gzip.decompress(raw)
        else:
            xml_bytes = raw
        if len(xml_bytes) > 50 * 1024 * 1024:
            return None
        root = ET.fromstring(xml_bytes)
    except Exception:
        return None

    live_set = root.find("LiveSet")
    if live_set is None:
        return None

    # Tempo (Live 9+ Manual, or Live 8 FloatEvent fallback)
    tempo: float | None = None
    tempo_manual = live_set.find(".//MasterTrack//Tempo/Manual")
    if tempo_manual is not None and tempo_manual.attrib.get("Value"):
        try:
            tempo = float(tempo_manual.attrib["Value"])
        except ValueError:
            pass
    if tempo is None:
        tempo_ev = live_set.find(".//MasterTrack//Tempo//FloatEvent")
        if tempo_ev is not None and tempo_ev.attrib.get("Value"):
            try:
                tempo = float(tempo_ev.attrib["Value"])
            except ValueError:
                pass

    # Section locators
    sections: list[tuple[str, float]] = []
    for loc in live_set.findall(".//Locators/Locators/Locator"):
        name_el = loc.find("Name")
        time_el = loc.find("Time")
        if name_el is not None and time_el is not None:
            try:
                sections.append((name_el.attrib.get("Value", ""), float(time_el.attrib.get("Value", "0"))))
            except ValueError:
                pass
    sections.sort(key=lambda x: x[1])

    # Track clips
    tracks: list[dict[str, Any]] = []
    for tr in live_set.findall("./Tracks/AudioTrack"):
        eff = tr.find("./Name/EffectiveName")
        usr = tr.find("./Name/UserName")
        name = (usr.attrib.get("Value") if usr is not None else "") or (
            eff.attrib.get("Value") if eff is not None else "Audio"
        )
        clip = tr.find(".//AudioClip")
        sample_name = None
        if clip is not None:
            rel = clip.find(".//SampleRef/FileRef/RelativePath")
            nm = clip.find(".//SampleRef/FileRef/Name")
            if nm is not None and nm.attrib.get("Value"):
                sample_name = nm.attrib["Value"]
            elif rel is not None and rel.attrib.get("Value"):
                sample_name = Path(rel.attrib["Value"]).name
        tracks.append({"name": name, "sample": sample_name})

    return {
        "file": path.name,
        "creator": root.attrib.get("Creator", "Ableton Live"),
        "tempo": round(tempo, 1) if tempo else None,
        "sections": sections,
        "tracks": tracks,
    }


def analyze_import_folder(folder_path: str | Path) -> dict[str, Any]:
    """Scan a folder of stems, measure files, group by song & part, guess keys, and read vendor .als."""
    folder, scanned = scan_folder(folder_path)
    if not scanned:
        raise AudioFileError(f'No audio files found inside "{folder.name}".')

    metrics_list: list[AudioMetrics] = []
    file_map: dict[str, str] = {}
    songs_grouped: dict[str, list[tuple[str, Path]]] = {}

    for fid, fpath in scanned:
        file_map[fid] = str(fpath)
        metrics_list.append(measure_file(fpath, fid))
        rel_parts = fpath.relative_to(folder).parts
        song_name = rel_parts[0] if len(rel_parts) > 1 else folder.name
        songs_grouped.setdefault(song_name, []).append((fid, fpath))

    song_plans: list[dict[str, Any]] = []
    for song_name, items in songs_grouped.items():
        fids = [fid for fid, _ in items]
        parts = plan_parts(fids)
        pans = detect_stereo_pairs(fids)
        key_guess = detect_song_key([(clean_stem_name(fid), p) for fid, p in items])
        bpm_guess = None
        for fid, p in items:
            if _CLICK_RE.search(clean_stem_name(fid)) and p.suffix.lower() in MEASURABLE_EXTENSIONS:
                res = detect_bpm_from_click(p)
                if res:
                    bpm_guess = res[0]
                    break
        song_dir = items[0][1].parent
        vendor_path = find_vendor_als(song_dir)
        vendor = read_vendor_als(vendor_path) if vendor_path else None
        if vendor and vendor.get("tempo") and bpm_guess is None:
            bpm_guess = vendor["tempo"]

        song_plans.append(
            {
                "song": song_name,
                "parts": parts,
                "pans": pans,
                "bpm": bpm_guess,
                "key_guess": key_guess,
                "vendor_set": vendor,
            }
        )

    # Build plain-text report for the AI assistant
    report_lines = [f'Scanned folder "{folder.name}" ({len(scanned)} audio files):']
    for m in metrics_list:
        report_lines.append(describe_metrics(m))
    for sp in song_plans:
        report_lines.append("")
        report_lines.append(f"<song name=\"{sp['song']}\">")
        if sp["bpm"]:
            report_lines.append(f"  Estimated BPM: {sp['bpm']}")
        if sp["key_guess"]:
            kg = sp["key_guess"]
            clarity = "clear" if kg["clear"] else f"unclear — runner-up {kg['runner_up']}"
            report_lines.append(f"  Key guess: {kg['key']} ({clarity})")
        if sp["vendor_set"]:
            vs = sp["vendor_set"]
            sec_txt = ", ".join(name for name, _ in vs["sections"][:12]) or "none"
            report_lines.append(f"  Vendor set ({vs['file']}): tempo={vs['tempo']}, sections=[{sec_txt}]")
        report_lines.append("  Part tracks:")
        for part, fids in sp["parts"].items():
            report_lines.append(f"    - {part}: {', '.join(fids)}")
        report_lines.append("</song>")

    return {
        "folder_name": folder.name,
        "folder_path": str(folder),
        "file_map": file_map,
        "metrics": [m.__dict__ for m in metrics_list],
        "songs": song_plans,
        "report": "\n".join(report_lines),
    }
