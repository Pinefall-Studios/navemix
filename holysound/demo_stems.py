"""Synthetic WAV stem generator for instant end-to-end testing of import, key/BPM detection, and mixdown."""

from __future__ import annotations

import math
import struct
import wave
from pathlib import Path


def _write_mono_wav(path: Path, samples: list[float], rate: int = 24000) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    pcm = bytearray(len(samples) * 2)
    pos = 0
    for s in samples:
        v = max(-1.0, min(1.0, s))
        struct.pack_into("<h", pcm, pos, int(round(v * 32767.0)))
        pos += 2
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(rate)
        wf.writeframes(pcm)


def generate_demo_song_folder(
    base_dir: Path, song_name: str = "Build My Life", bpm: float = 120.0, seconds: float = 8.0
) -> list[Path]:
    """Create a realistic stem folder (Click, Kick In, Kick Out, Snare, Bass, Acoustic L/R, Pad, Lead Vocal)."""
    rate = 24000
    n = int(rate * seconds)
    song_dir = base_dir / song_name
    song_dir.mkdir(parents=True, exist_ok=True)

    beat_sec = 60.0 / bpm
    click = [0.0] * n
    t = 0.05
    beat_idx = 0
    while t < seconds - 0.05:
        start = int(t * rate)
        freq = 1600.0 if (beat_idx % 4 == 0) else 1000.0
        for k in range(int(0.015 * rate)):
            if start + k < n:
                env = math.exp(-k / (0.004 * rate))
                click[start + k] = 0.65 * env * math.sin(2.0 * math.pi * freq * k / rate)
        t += beat_sec
        beat_idx += 1

    kick_in = [
        0.25 * math.sin(2.0 * math.pi * 65.0 * i / rate) * (0.5 + 0.5 * math.sin(2.0 * math.pi * (bpm / 60.0) * i / rate))
        for i in range(n)
    ]
    kick_out = [0.20 * math.sin(2.0 * math.pi * 55.0 * i / rate) for i in range(n)]
    snare = [0.18 * math.sin(2.0 * math.pi * 210.0 * i / rate) if (i // (rate // 2)) % 2 == 1 else 0.0 for i in range(n)]

    # Harmonic stems strongly in E major
    e_major_freqs = (164.81, 207.65, 246.94, 329.63)
    bass = [0.35 * math.sin(2.0 * math.pi * 82.41 * i / rate) for i in range(n)]
    pad = [
        0.18 * sum(math.sin(2.0 * math.pi * f * i / rate) for f in e_major_freqs) / len(e_major_freqs)
        for i in range(n)
    ]
    ag_l = [0.22 * math.sin(2.0 * math.pi * 329.63 * i / rate) if i >= rate else 0.0 for i in range(n)]
    ag_r = [0.22 * math.sin(2.0 * math.pi * 246.94 * i / rate) if i >= rate else 0.0 for i in range(n)]
    lead_vox = [
        0.30 * math.sin(2.0 * math.pi * 415.30 * i / rate) if (2 * rate <= i <= 7 * rate) else 0.0
        for i in range(n)
    ]

    files_spec = [
        ("01 Click.wav", click),
        ("02 Kick In.wav", kick_in),
        ("03 Kick Out.wav", kick_out),
        ("04 Snare Top.wav", snare),
        ("05 Bass.wav", bass),
        ("06 Keys Pad.wav", pad),
        ("07 Acoustic L.wav", ag_l),
        ("08 Acoustic R.wav", ag_r),
        ("09 Lead Vocal.wav", lead_vox),
    ]

    created: list[Path] = []
    for fname, data in files_spec:
        p = song_dir / fname
        _write_mono_wav(p, data, rate=rate)
        created.append(p)
    return created
