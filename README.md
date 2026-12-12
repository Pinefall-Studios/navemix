# HolySound

**Sunday-ready church sound, without needing a full-time sound engineer.**

Inspired by the Biola University AI Lab's [Holy Sound](https://biola.io/articles/2026/holy-sound-gloo-ai-hackathon) project from the 2026 Gloo AI Hackathon, this greenfield implementation uses an **adapter-first intent architecture**:

- **Intent, never raw DSP guesses:** The AI proposes typed, validated actions (levels, routing, monitoring, EQ curves, tempo-preserving transpose, canonical part-track stem imports). Code enforces invariants and translates intent into exact host operations.
- **Human-in-the-loop Change Slips:** Every proposed batch appears on a warm-paper slip flagging audible (*"You will hear this in the room"*) and destructive steps. Nothing touches the speakers until a volunteer clicks **Apply**.
- **Automated Sunday Diagnostics & Expert Mode:** Catches classic disasters automatically (Click routed to Main speakers, unarmed/unmonitored live microphones, harsh/extreme EQ spikes, clipping headroom). One-click **Expert Mode** runs a Lead Engineer + 4 parallel specialist agents (**Vocals**, **Rhythm**, **Band**, **Playback**) with code-enforced lane ownership and automatic Before/After mix checkpoints.
- **Unified Audio DSP Pipeline (pure Python stdlib):** Single consistent WAV/AIFF analyzer for loudness & true peak, section activity mapping, click-onset BPM estimation, Krumhansl-Kessler chroma key detection, L/R stereo pairing, 24-bit part-track mixdowns, and read-only MultiTracks/Washed `.als` inspection.
- **Pluggable Audio Backends:**
  - `simulated` — High-fidelity virtual worship rig with live 10 Hz meters (works immediately with zero DAW installed).
  - `ableton` — Ableton Live 12 Control Surface Remote Script (`HolySoundLink`, TCP `127.0.0.1:9877`) + binary-search `str_for_value()` scaling + live-mic monitoring & record-arm + safe Reverb/Delay macros + offline `.als` XML exporter.
  - `x32` — Zero-dependency UDP OSC hardware mixer driver for Behringer X32 / M32 consoles.
- **Multi-Provider AI + Built-in Demo Sound Tech:** Supports **Anthropic**, **OpenAI**, **Google Gemini**, **OpenRouter**, **Gloo AI Studio**, and a built-in zero-key **Demo Sound Tech AI** out of the box.
- **Headless MCP Server:** Expose the full validated pipeline over stdio JSON-RPC 2.0 to Claude Code, Claude Desktop, or Cursor.

---

## Quick Start

```bash
# 1. Create virtualenv & install Python dependencies
python3 -m venv .venv
.venv/bin/pip install -e ".[dev]"

# 2. Build the React + TypeScript dark console UI (once)
cd web && npm install && npm run build && cd ..

# 3. Run the console (uses Simulated Rig + built-in Demo AI with zero API keys needed!)
.venv/bin/python -m holysound
# Open http://127.0.0.1:8765
```

### Run on Church Wi-Fi (Phone / Tablet Control)

```bash
.venv/bin/python -m holysound --lan
```
Prints a LAN URL and a 4-digit PIN protecting remote API calls.

### Connect an AI Provider

Copy `.env.example` to `.env` and add any key (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`, or `GLOO_API_KEY`).

### Connect Ableton Live 12 (macOS)

```bash
.venv/bin/python scripts/install_ableton_link.py
# Restart Ableton Live 12 -> Settings -> Link, Tempo & MIDI -> Control Surface -> HolySoundLink
.venv/bin/python -m holysound --backend ableton
```

### Connect Behringer X32 / M32 (OSC)

```bash
X32_HOST=192.168.1.50 .venv/bin/python -m holysound --backend x32
```

### Use via MCP (Claude Code / Claude Desktop / Cursor)

```bash
claude mcp add holy-sound -- /Users/zach/Projects/holysound/.venv/bin/python -m holysound mcp
```

### Generate Synthetic Stems & Run Tests / Evals

```bash
# Run full automated test suite
.venv/bin/pytest -v

# Run 9 church sound-tech scenario evaluations
.venv/bin/python -m holysound eval

# Generate synthetic WAV stems (Click, Drums, Bass, Keys, Acoustic L/R, Lead Vocal)
.venv/bin/python -m holysound demo-stems
```
