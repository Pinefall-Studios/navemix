"""Tests for unified WAV/AIFF DSP engine, key/BPM detection, stereo pairing, mixdown, and vendor .als."""

from __future__ import annotations

import gzip
import os
from pathlib import Path

from holysound.audio import (
    analyze_import_folder,
    analyze_song_stems,
    detect_bpm_from_click,
    detect_song_key,
    measure_file,
    mixdown_stems,
    read_vendor_als,
)
from holysound.parts import detect_stereo_pairs, plan_parts
from holysound.demo_stems import generate_demo_song_folder


def test_audio_analysis_bpm_key_and_mixdown(tmp_path: Path, monkeypatch):
    monkeypatch.setenv("HOLYSOUND_ALLOWED_ROOTS", str(tmp_path))
    stems_dir = tmp_path / "SundaySet"
    files = generate_demo_song_folder(stems_dir, song_name="Build My Life", bpm=120.0, seconds=6.0)
    by_name = {p.name: p for p in files}

    # 1. Measure loudness & peak
    m = measure_file(by_name["05 Bass.wav"])
    assert m.measured and not m.silent and not m.clipping
    assert m.seconds >= 5.9
    assert m.peak_dbfs is not None and -15.0 < m.peak_dbfs < -5.0
    assert m.active_rms_dbfs is not None

    # 2. Click BPM estimation
    bpm_res = detect_bpm_from_click(by_name["01 Click.wav"])
    assert bpm_res is not None
    bpm, _half = bpm_res
    assert 117.0 <= bpm <= 123.0

    # 3. Key estimation (generated harmonic stems are in E major)
    key_res = detect_song_key([(p.stem, p) for p in files])
    assert key_res is not None
    assert key_res["tonic"] in ("E", "B", "C#", "Db")  # E major or closely related harmonic neighbor

    # 4. Stereo pairing & canonical part grouping
    fids = [f"SundaySet/Build My Life/{p.name}" for p in files]
    sides = detect_stereo_pairs(fids)
    assert sides["SundaySet/Build My Life/07 Acoustic L.wav"] == -1
    assert sides["SundaySet/Build My Life/08 Acoustic R.wav"] == 1
    assert sides["SundaySet/Build My Life/05 Bass.wav"] == 0

    grouped = plan_parts(fids)
    assert len(grouped["Drums"]) == 3  # Kick In + Kick Out + Snare Top
    assert len(grouped["Acoustic"]) == 2  # Acoustic L + Acoustic R
    assert "Click" in grouped and "Bass" in grouped and "Lead Vocal" in grouped

    # 5. 24-bit stereo mixdown peaks cleanly at ~-1 dBFS
    out_wav = tmp_path / "mixed_drums.wav"
    res = mixdown_stems(
        [
            (by_name["02 Kick In.wav"], 0.0, 0),
            (by_name["03 Kick Out.wav"], 0.0, 0),
            (by_name["04 Snare Top.wav"], 0.0, 0),
        ],
        out_wav,
    )
    assert out_wav.exists()
    mixed_m = measure_file(out_wav)
    assert mixed_m.measured and mixed_m.channels == 2 and mixed_m.bits == 24
    assert mixed_m.peak_dbfs is not None and -1.5 <= mixed_m.peak_dbfs <= -0.5
    assert "clip_gain_compensation_db" in res

    # 6. Offline listen song map + folder analyzer
    song_map = analyze_song_stems([(p.stem, p) for p in files])
    assert "Tempo from click" in song_map
    assert "Lead Vocal" in song_map

    folder_report = analyze_import_folder(stems_dir)
    assert len(folder_report["songs"]) == 1
    assert folder_report["songs"][0]["song"] == "Build My Life"
    assert '<song name="Build My Life">' in folder_report["report"]


def test_read_vendor_als(tmp_path: Path):
    vendor_xml = b"""<?xml version="1.0" encoding="UTF-8"?>
    <Ableton Creator="Ableton Live 8.4.2">
      <LiveSet>
        <Tracks>
          <AudioTrack Id="1">
            <Name><EffectiveName Value="Click" /><UserName Value="Click" /></Name>
            <AudioClip><SampleRef><FileRef><Name Value="Click.wav" /></FileRef></SampleRef></AudioClip>
          </AudioTrack>
        </Tracks>
        <MasterTrack><Tempo><Manual Value="74.5" /></Tempo></MasterTrack>
        <Locators><Locators>
          <Locator><Name Value="Intro" /><Time Value="0" /></Locator>
          <Locator><Name Value="Chorus" /><Time Value="32" /></Locator>
        </Locators></Locators>
      </LiveSet>
    </Ableton>"""
    als_path = tmp_path / "MultiTrack.als"
    als_path.write_bytes(gzip.compress(vendor_xml))

    parsed = read_vendor_als(als_path)
    assert parsed is not None
    assert parsed["tempo"] == 74.5
    assert parsed["sections"] == [("Intro", 0.0), ("Chorus", 32.0)]
    assert parsed["tracks"][0]["sample"] == "Click.wav"
