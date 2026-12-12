"""Run the automated 9-scenario church-sound evaluation suite as part of pytest."""

from holysound.evals import run_eval_suite


def test_all_church_sound_eval_scenarios_pass():
    results = run_eval_suite(use_live_provider=False)
    failures = [f"{r.name}: {r.detail}" for r in results if not r.passed]
    assert not failures, "Eval failures:\n" + "\n".join(failures)
