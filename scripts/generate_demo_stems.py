#!/usr/bin/env python3
"""CLI wrapper to generate synthetic WAV worship stems."""

from __future__ import annotations

import sys
from pathlib import Path

from holysound.demo_stems import generate_demo_song_folder

if __name__ == "__main__":
    target = Path(sys.argv[1]).expanduser().resolve() if len(sys.argv) > 1 else Path.home() / "Music" / "HolySound_Demo_Stems"
    files = generate_demo_song_folder(target)
    print(f"Wrote {len(files)} stems to {target}")
