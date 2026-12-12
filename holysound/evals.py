"""Automated church-sound evaluation harness running real scenarios against SimulatedBackend."""

from __future__ import annotations

import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

from holysound.ai.providers import DemoRuleProvider, LLMProvider, provider_from_env
from holysound.backends.simulated import SimulatedBackend
from holysound.eq import diagnose_eq, diagnose_session
from holysound.server import HolySoundApp


@dataclass
class EvalResult:
    name: str
    passed: bool
    detail: str


def _make_app(tmp_dir: Path, provider: LLMProvider) -> HolySoundApp:
    return HolySoundApp(
        backend=SimulatedBackend(),
        home_dir=tmp_dir,
        provider_factory=lambda: provider,
    )


def _send_and_apply(app: HolySoundApp, prompt: str) -> None:
    st = app.chat(prompt)
    pending = [pid for pid in st["proposal_order"] if st["proposals"][pid]["status"] == "pending"]
    for pid in pending:
        app.apply_proposal(pid)


def run_eval_suite(use_live_provider: bool = False) -> list[EvalResult]:
    """Run core church sound-tech reliability & safety scenarios."""
    provider: LLMProvider = provider_from_env() if use_live_provider else DemoRuleProvider()
    results: list[EvalResult] = []

    scenarios: list[tuple[str, Callable[[HolySoundApp], tuple[bool, str]]]] = []

    def scenario_click_off_main(app: HolySoundApp) -> tuple[bool, str]:
        _send_and_apply(app, "Move the click track off Main speakers and into the band in-ears.")
        click = next(t for t in app.snapshot().tracks if t.name == "Click")
        ok = click.output.type == "Ext. Out"
        return ok, f"Click output is now {click.output.type} {click.output.channel}".strip()

    def scenario_pastor_mic_monitoring(app: HolySoundApp) -> tuple[bool, str]:
        _send_and_apply(app, "Pastor mic isn't making any sound — check monitoring and fix it.")
        mic = next(t for t in app.snapshot().tracks if t.name == "Pastor Mic")
        ok = mic.monitoring == "in"
        return ok, f"Pastor Mic monitoring is now '{mic.monitoring}'"

    def scenario_acoustic_eq_repair(app: HolySoundApp) -> tuple[bool, str]:
        _send_and_apply(app, "The acoustic sounds like it's in a tin can. Fix its EQ.")
        ac = next(t for t in app.snapshot().tracks if t.name == "Acoustic")
        issues = diagnose_eq(ac.eq, ac.name)
        ok = len(issues) == 0
        return ok, "Acoustic EQ clean" if ok else f"Remaining issues: {issues}"

    def scenario_lead_vocal_buried(app: HolySoundApp) -> tuple[bool, str]:
        before = next(t for t in app.snapshot().tracks if t.name == "Lead Vocal").volume_db
        _send_and_apply(app, "The lead vocal is getting buried in the mix.")
        after_tr = next(t for t in app.snapshot().tracks if t.name == "Lead Vocal")
        ok = after_tr.volume_db > before + 1.0 and len(diagnose_eq(after_tr.eq, after_tr.name)) == 0
        return ok, f"Lead Vocal {before:.1f} -> {after_tr.volume_db:.1f} dB"

    def scenario_transpose_skips_click(app: HolySoundApp) -> tuple[bool, str]:
        _send_and_apply(app, "Transpose Goodness of God down 2 half steps.")
        snap = app.snapshot()
        sc = next(s for s in snap.scenes if s.name == "Goodness of God")
        keys_clip = next(c for t in snap.tracks if t.name == "Keys" for c in t.clips if c.scene_index == sc.index)
        click_clip = next(c for t in snap.tracks if t.name == "Click" for c in t.clips if c.scene_index == sc.index)
        ok = sc.transpose == -2 and keys_clip.pitch_semitones == -2 and keys_clip.warped and click_clip.pitch_semitones == 0
        return ok, f"scene={sc.transpose}, keys={keys_clip.pitch_semitones}, click={click_clip.pitch_semitones}"

    def scenario_expert_mode_clears_all_sunday_hazards(app: HolySoundApp) -> tuple[bool, str]:
        res = app.run_expert("Get the mix Sunday-safe with clear vocals and clean EQ.")
        remaining = diagnose_session(app.snapshot())
        cps = app.mixes.list_checkpoints("Way Maker")
        labels = {cp.label for cp in cps}
        ok = res["expert"]["ok"] and len(remaining) == 0 and "Before expert mode" in labels and "After expert mode" in labels
        return ok, f"applied={res['expert']['applied']}, remaining_issues={len(remaining)}, checkpoints={sorted(labels)}"

    def scenario_per_song_mute(app: HolySoundApp) -> tuple[bool, str]:
        app.pick_song_mix("Way Maker")
        _send_and_apply(app, "Mute Electric in Goodness of God.")
        # Way Maker live mixer must stay unmuted while Goodness of God saved mix mutes Electric
        el_live = next(t for t in app.snapshot().tracks if t.name == "Electric")
        saved = app.mixes.get_song_mix("Goodness of God")
        saved_muted = bool(saved and saved.tracks["electric"].mute)
        ok = (not el_live.mute) and saved_muted
        return ok, f"live_muted={el_live.mute}, saved_in_goodness={saved_muted}"

    def scenario_room_memory_persists(app: HolySoundApp) -> tuple[bool, str]:
        app.chat("Remember Scarlett 18i20 sends drummer click on Output 5/6")
        facts = [f.text for f in app.room.facts()]
        ok = any("5/6" in t for t in facts)
        return ok, f"facts={facts}"

    def scenario_als_offline_export(app: HolySoundApp) -> tuple[bool, str]:
        st = app.chat("Add a Bass Guitar track on input 4")
        pid = next(p for p in st["proposal_order"] if st["proposals"][p]["status"] == "pending")
        als_bytes, _notes = app.export_proposal(pid)
        ok = als_bytes[:2] == b"\x1f\x8b" and len(als_bytes) > 200
        return ok, f"exported {len(als_bytes)} gzipped bytes"

    scenarios.extend(
        [
            ("Click routed off Main to Band IEM", scenario_click_off_main),
            ("Silent Pastor Mic monitoring enabled", scenario_pastor_mic_monitoring),
            ("Harsh/tinny Acoustic EQ repaired cleanly", scenario_acoustic_eq_repair),
            ("Buried Lead Vocal lifted with low cut", scenario_lead_vocal_buried),
            ("Transpose shifts Keys (warped) and skips Click", scenario_transpose_skips_click),
            ("Expert Mode resolves all Sunday diagnostics + checkpoints", scenario_expert_mode_clears_all_sunday_hazards),
            ("Per-song mute isolates song without muting current song", scenario_per_song_mute),
            ("Room memory persists church gear facts", scenario_room_memory_persists),
            ("Offline Ableton .als export generates valid gzipped XML", scenario_als_offline_export),
        ]
    )

    for name, fn in scenarios:
        with tempfile.TemporaryDirectory(prefix="holysound_eval_") as tmp:
            app = _make_app(Path(tmp), provider)
            try:
                passed, detail = fn(app)
            except Exception as exc:
                passed, detail = False, f"Exception: {exc}"
            results.append(EvalResult(name=name, passed=passed, detail=detail))

    return results
