#!/usr/bin/env python3
"""Install HolySoundLink into Ableton Live 12's Remote Scripts directory on macOS."""

from __future__ import annotations

import shutil
import sys
from pathlib import Path

SCRIPT_NAME = "HolySoundLink"
REPO_ROOT = Path(__file__).resolve().parent.parent
SOURCE_DIR = REPO_ROOT / "holysound" / "ableton_remote" / SCRIPT_NAME
REMOTE_SCRIPTS_DIR = Path.home() / "Music" / "Ableton" / "User Library" / "Remote Scripts"
PREFS_ROOT = Path.home() / "Library" / "Preferences" / "Ableton"


def install_symlink() -> Path:
    REMOTE_SCRIPTS_DIR.mkdir(parents=True, exist_ok=True)
    target = REMOTE_SCRIPTS_DIR / SCRIPT_NAME
    if target.is_symlink() or target.exists():
        if target.is_symlink():
            target.unlink()
        elif target.is_dir():
            shutil.rmtree(target)
        else:
            target.unlink()
    target.symlink_to(SOURCE_DIR)
    return target


def main() -> int:
    if not SOURCE_DIR.is_dir():
        print(f"Error: Remote Script source not found at {SOURCE_DIR}", file=sys.stderr)
        return 1

    target = install_symlink()
    print(f"Linked {SCRIPT_NAME} -> {target}")

    if not PREFS_ROOT.is_dir():
        print("Ableton Live preferences folder not found on this Mac.")
        print("Once Ableton Live 12 is installed, open Settings -> Link, Tempo & MIDI -> Control Surface -> HolySoundLink.")
        return 0

    live_dirs = sorted([d for d in PREFS_ROOT.iterdir() if d.is_dir() and d.name.startswith("Live ")])
    if not live_dirs:
        print("No Live version preference directories found. Pick HolySoundLink in Ableton Settings -> Link, Tempo & MIDI.")
        return 0

    print(f"Detected Ableton preference folder: {live_dirs[-1].name}")
    print("Next step:")
    print("  1. Restart Ableton Live 12.")
    print("  2. Open Settings -> Link, Tempo & MIDI -> pick 'HolySoundLink' in an empty Control Surface slot.")
    print("  3. Start HolySound with: HOLYSOUND_BACKEND=ableton python -m holysound")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
