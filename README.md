# <img src="web/public/navemix-mark.svg" alt="" width="36" align="absmiddle"> NaveMix

**Live sound for church teams.**

Run sound check, patch microphones, and save a mix for each song. Tell NaveMix what you hear, like “I’m losing the lead vocal when the band comes in.” Review the suggested changes on a Change Slip and choose **Apply** when you’re ready. **Auto-Fix Whole Mix** applies changes immediately and saves before and after snapshots.

Try the practice rig offline, connect a mixing console, or run a set in Ableton Live. NaveMix is written in Rust with a React console. It was inspired by Biola University’s [Holy Sound](https://biola.io/articles/2026/holy-sound-gloo-ai-hackathon) project.

## Quick Start

### 1. Build the Web UI (if not already built)
```bash
cd web && npm ci && npm run build && cd ..
```

### 2. Run NaveMix
```bash
cargo run -- serve
```
Open **http://127.0.0.1:8765**. On a fresh installation, NaveMix looks for NaveMixLink on `127.0.0.1:9877`. If it can’t connect, it opens the **Practice Rig**. To start in practice mode explicitly, run `cargo run -- serve --backend simulated --provider demo`.

### 3. Build a Release Binary
```bash
cargo build --release
./target/release/navemix serve
```

---

## Upgrading from HolySound

- Use `navemix` in launch scripts and MCP client commands. Run `navemix mcp` for the local server.
- Fresh installs use `~/.navemix` and `~/Music/NaveMix/Parts`. NaveMix reuses `~/.holysound` and `~/Music/Holy Sound/Parts` in place when the corresponding new directory is absent. It leaves your files where they are.
- `NAVEMIX_*` settings take precedence over matching `HOLYSOUND_*` settings. The console still reads saved booth PINs and accepts the old `X-HolySound-Pin` header.
- Existing HolySoundLink symlinks can keep using this checkout. To switch names in Live, run `navemix install-ableton` and select **NaveMixLink** in place of **HolySoundLink**. Enable only one bridge at a time.

## AI accounts and offline practice

Choose a provider in **Settings → AI Accounts** or configure it in `.env`.

| Provider | How to Connect |
|---|---|
| **Google Antigravity CLI (`agy`)** | Install [Antigravity CLI](https://antigravity.google) (`agy login`) — select **Google Antigravity CLI** (Gemini 4 & Claude models) |
| **Claude Pro / Max / Team (`claude`)** | Install [Claude Code](https://claude.ai) (`claude auth login`) — select **Claude Subscription** |
| **ChatGPT Plus / Pro / Team (`codex`)** | Install [OpenAI Codex](https://github.com/openai/codex) (`codex login`) — select **ChatGPT Subscription** |
| **Direct API Keys** | Anthropic (`ANTHROPIC_API_KEY`), OpenAI (`OPENAI_API_KEY`), Google AI Studio (`GEMINI_API_KEY`), OpenRouter, or Gloo AI |
| **Built-in Practice AI** | Always available offline with zero account or network required |

---

## Supported Church Sound Consoles & MIDI Controllers

Configure live under **Settings → Sound Console / MIDI Controller / Church Wi-Fi** (no server restart needed):

- **Behringer & Midas:** X32 / M32 (UDP OSC `:10023`), WING (UDP OSC `:2223`), X-Air XR18 / XR16 / MR18 (UDP OSC `:10024`), with one-click LAN broadcast scan
- **Yamaha:** TF1/3/5, QL1/5, CL1/3/5, DM3, DM7, Rivage via official **TCP RCP (`:49280`)**
- **Allen & Heath:** SQ-5/6/7 (`:51325`), Qu-16/24/32 (`:51325`), Avantis / dLive (`:51326`) via official **TCP MIDI**
- **Soundcraft:** Ui12 / Ui16 / Ui24R (`:80`) via official **SETD network protocol**
- **Ableton Live 12:** Multitrack & live mic rig via `NaveMixLink` (`:9877`)
- **Native Multi-Source Audio Input Engine (CoreAudio / WASAPI / ALSA + Web Audio):** Capture your local built-in microphone alongside any number of USB mics, multi-channel USB/Thunderbolt audio interfaces (Focusrite, MOTU, Apollo, UMC), digital console USB cards (X32/SQ/Yamaha), Line-In/Aux, Dante, Continuity iPhone mics, virtual loopbacks (BlackHole/Loopback/Teams), and browser/remote mics simultaneously — with real-time 10 Hz LED metering, 5-band FFT spectrum, feedback/ringing detection, per-channel patching, and optional feedback-safe headphone monitoring
- **Native MIDI Bridge (CoreMIDI / WinMM / ALSA):** Connect hardware fader surfaces (Mackie Control / Behringer X-Touch, Akai, Stream Deck) or USB-MIDI consoles with interactive **MIDI Learn** and motorized fader feedback
- **Church Wi-Fi & iPad Access:** Run with `--lan` and toggle live 4-digit booth PIN protection right from Settings

---

## CLI Commands

| Command | Description |
|---|---|
| `navemix serve [--port 8765] [--lan] [--pin 1234] [--backend auto\|simulated\|ableton\|x32]` | Start the web console server (with optional church Wi-Fi LAN PIN protection) |
| `navemix eval [--live-ai]` | Run the 9-scenario Sunday sound-tech evaluation suite |
| `navemix mcp [--url http://127.0.0.1:8765]` | Run the 15-tool MCP JSON-RPC 2.0 stdio server for Claude Desktop / Cursor / Codex |
| `navemix demo-stems [--out ~/Music/Demo]` | Generate a realistic 9-stem worship song folder for testing stem import & DSP |
| `navemix install-ableton` | Symlink `ableton_remote/NaveMixLink` into Ableton Live's User Library Remote Scripts |

---

## Testing & Verification

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo run -- eval
```

---

## Project Layout

- `src/models.rs` — Strongly-typed session, track, EQ, proposal, and fader-law models
- `src/eq.rs` — 8-band EQ transfer curves & holistic Sunday diagnostics
- `src/parts.rs` — 21 canonical church part tracks & stereo L/R pairing
- `src/storage.rs` — Crash-safe atomic JSON/JSONL persistence (`RoomMemory`, `FolderMemory`, `SongMixMemory`, `ImportMemory`, `AISettingsStore`, `SessionAuditLog`)
- `src/audio.rs` — Native WAV/AIFF parser, loudness, click BPM, Goertzel key detection, 24-bit mixdown, vendor `.als` reader
- `src/audio_input.rs` — Multi-source live audio capture engine (`cpal`), shared-device channel demuxing, 1024-pt FFT spectrum & feedback detector, browser mic ingest, and optional safe monitor output
- `src/actions.rs` — 33 typed `Action` variants, validation, safety risk levels, and fuzzy `Executor`
- `src/backends/` — `SessionBackend` trait + `SimulatedBackend`, `AbletonBackend` (TCP), `als_writer` (Live 12 `.als`), `OscMixerBackend` (X32/M32 UDP)
- `src/ai/` — Streaming API providers, Claude/ChatGPT/Google subscription CLI bridges, `Conversation`, and multi-specialist `Expert Mode`
- `src/app.rs` & `src/server.rs` — Application coordinator + Axum HTTP/SSE server + LAN PIN middleware
- `src/mcp.rs` — 15-tool stdio MCP server
- `ableton_remote/NaveMixLink/__init__.py` — Ableton Live 12 embedded Python Control Surface script
- `web/` — Dark-console React + TypeScript + Vite frontend

## License

NaveMix is open source under the [MIT License](LICENSE). The console uses Bricolage Grotesque under the [SIL Open Font License](web/public/bricolage-grotesque-license.txt).
