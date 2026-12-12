"""Unit tests for canonical models, EQ/session diagnostics, and intent-only Actions."""

from __future__ import annotations

from pathlib import Path

from holysound.actions import (
    AddTrack,
    Executor,
    ImportPart,
    Proposal,
    SetEffectMacro,
    SetEq,
    SetMonitoring,
    SetOutput,
    SetVolume,
    TransposeSong,
    run_actions,
)
from holysound.backends.simulated import SimulatedBackend
from holysound.eq import default_flat_eq, describe_eq, diagnose_eq, diagnose_session, evaluate_curve, merge_eq
from holysound.models import db_to_percent, format_level, format_pan, percent_to_db
from holysound.storage import FolderMemory, ImportMemory, SongMixMemory
from holysound.demo_stems import generate_demo_song_folder


def test_fader_law_and_formatting():
    assert db_to_percent(-70.0) == 0
    assert db_to_percent(0.0) == 80
    assert db_to_percent(6.0) == 100
    assert abs(percent_to_db(80) - 0.0) < 0.05
    assert abs(percent_to_db(0) - (-70.0)) < 0.05
    assert format_level(-70.0) == "Off"
    assert format_level(0.0) == "80%"
    assert format_pan(0.0) == "Centre"
    assert format_pan(-0.5) == "50% left"


def test_eq_and_session_diagnostics():
    backend = SimulatedBackend()
    snap = backend.snapshot()
    findings = diagnose_session(snap)
    codes = {f["code"] for f in findings}
    assert "click_on_main" in codes
    assert "live_mic_silent" in codes
    assert "eq_problem" in codes

    # Evaluate curve response at 100 Hz and 2400 Hz on the broken Acoustic EQ
    ac = next(t for t in snap.tracks if t.name == "Acoustic")
    assert ac.eq is not None
    curve = evaluate_curve(ac.eq.bands, [100.0, 380.0, 2400.0])
    assert curve[1] < -10.0  # -14 dB scoop
    assert curve[2] > 6.0  # +8 dB harsh peak

    # Clean gentle EQ has zero problems
    clean = merge_eq(
        default_flat_eq(),
        [
            {"band": 1, "on": True, "type": "low cut", "freq_hz": 100.0},
            {"band": 4, "on": True, "type": "bell", "freq_hz": 300.0, "gain_db": -2.0, "q": 1.2},
        ],
        flat_first=True,
    )
    assert diagnose_eq(clean, "Acoustic") == []
    assert "low cut" in describe_eq(clean)


def test_actions_execution_monitoring_macros_and_transpose(tmp_path: Path):
    backend = SimulatedBackend()
    folders = FolderMemory(tmp_path / "folders.json")
    mixes = SongMixMemory(tmp_path / "mixes.json")
    ex = Executor(backend, folders=folders, mixes=mixes)

    batch = Proposal.model_validate(
        {
            "actions": [
                {"action": "set_monitoring", "track": "Pastor Mic", "mode": "in"},
                {"action": "set_volume", "track": "Lead Vocal", "by_db": 4.0},
                {"action": "set_output", "track": "Click", "output": {"destination": "Ext. Out", "channel": "3/4 (Band IEM)"}},
                {"action": "set_effect_macro", "track": "B-Delay", "device": "Delay", "delay_sync": "1/8", "feedback_pct": 30.0},
                {"action": "transpose_song", "song": "Way Maker", "semitones": -2},
            ]
        }
    )
    results = run_actions(batch.actions, ex)
    assert all(r["ok"] for r in results)

    snap = backend.snapshot()
    assert next(t for t in snap.tracks if t.name == "Pastor Mic").monitoring == "in"
    assert next(t for t in snap.tracks if t.name == "Lead Vocal").volume_db == -4.5
    assert next(t for t in snap.tracks if t.name == "Click").output.type == "Ext. Out"
    delay = next(r for r in snap.returns if r.name == "B-Delay").devices[0]
    assert delay.macros["delay_sync"] == "1/8"
    assert delay.macros["feedback_pct"] == 30.0

    # Transpose kept Click and Drums at 0, shifted Keys to -2 warped
    keys_clip = next(c for t in snap.tracks if t.name == "Keys" for c in t.clips if c.scene_index == 0)
    click_clip = next(c for t in snap.tracks if t.name == "Click" for c in t.clips if c.scene_index == 0)
    assert keys_clip.pitch_semitones == -2 and keys_clip.warped
    assert click_clip.pitch_semitones == 0 and not click_clip.warped


def test_import_part_consolidates_stems_and_sets_no_input(tmp_path: Path):
    stems_root = tmp_path / "stems"
    generated = generate_demo_song_folder(stems_root, song_name="Build My Life", bpm=120.0, seconds=2.5)
    file_map = {f"stems/Build My Life/{p.name}": str(p) for p in generated}

    backend = SimulatedBackend(empty=True)
    imports = ImportMemory(tmp_path / "imports.json")
    imports.register("stems", file_map)
    ex = Executor(backend, imports=imports, parts_dir=tmp_path / "Parts")

    batch = Proposal.model_validate(
        {
            "actions": [
                {"action": "add_song", "name": "Build My Life", "bpm": 120.0},
                {
                    "action": "import_part",
                    "part": "Drums",
                    "song": "Build My Life",
                    "files": [
                        "stems/Build My Life/02 Kick In.wav",
                        "stems/Build My Life/03 Kick Out.wav",
                        "stems/Build My Life/04 Snare Top.wav",
                    ],
                },
                {
                    "action": "import_part",
                    "part": "Acoustic",
                    "song": "Build My Life",
                    "files": [
                        "stems/Build My Life/07 Acoustic L.wav",
                        "stems/Build My Life/08 Acoustic R.wav",
                    ],
                },
            ]
        }
    )
    results = run_actions(batch.actions, ex)
    assert all(r["ok"] for r in results), results

    snap = backend.snapshot()
    # 5 input stems consolidated onto just 2 canonical part tracks (never stem sprawl!)
    assert [t.name for t in snap.tracks] == ["Drums", "Acoustic"]
    for tr in snap.tracks:
        assert tr.input.type == "No Input"
        assert tr.volume_db <= -4.0
        assert len(tr.clips) == 1
        assert Path(tr.clips[0].file_path or "").exists()
