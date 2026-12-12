<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="web/public/navemix-logo.svg">
    <img alt="NaveMix" src="brand/navemix-on-light.svg" width="320">
  </picture>
</h1>

<p align="center"><strong>Live sound for church teams</strong></p>

<p align="center">
  <a href="docs/desktop.md"><strong>Mac &amp; Windows apps</strong></a> ·
  <a href="docs/installation.md"><strong>Browser setup</strong></a> ·
  <a href="docs/user-guide.md"><strong>Operator guide</strong></a> ·
  <a href="docs/how-it-works.md"><strong>How it works</strong></a> ·
  <a href="#screenshots"><strong>Screenshots</strong></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#audio-inputs">Audio inputs</a> ·
  <a href="#console-connections">Consoles</a> ·
  <a href="#ai-accounts-and-configuration">Configuration</a> ·
  <a href="#command-line-and-integrations">CLI &amp; MCP</a> ·
  <a href="#troubleshooting">Troubleshooting</a> ·
  <a href="#contributing">Contributing</a> ·
  <a href="LICENSE">MIT license</a>
</p>

NaveMix runs on the sound booth computer as a desktop app or in a browser. Volunteers can practice on a simulated board, check microphones, prepare a setlist, and control a connected mixer or Ableton Live.

Tell the assistant **“The lead vocal is getting buried.”** It shows a *Change Slip* with the channel, level, and EQ changes it recommends. You can review the steps before applying them. The built-in practice assistant works offline after installation.

[![NaveMix Practice Rig showing ten channels, two effects returns, and a pending two-step change for Lead Vocal](docs/images/practice-rig.png)](docs/images/practice-rig.png)

## Quick start

Start with the **Practice Rig**. You don't need a mixer, microphone, Ableton Live, or an AI account.

**Desktop app** · Follow the [macOS and Windows guide](docs/desktop.md) to install a test build or create an installer. Open NaveMix to start the console.

**Browser and CLI** · Follow the [installation guide](docs/installation.md) for macOS, Linux and Windows prerequisites, startup checks and updates. To build from source you need Git, stable Rust with Cargo, Node.js 22.6 or newer with npm, and your platform's native build tools.

Run these commands in a terminal. The first build downloads dependencies.

```sh
git clone https://github.com/Pinefall-Studios/navemix.git
cd navemix
npm ci --prefix web
npm run build --prefix web
cargo run --locked -- serve --backend simulated --provider demo
```

Open **[http://127.0.0.1:8765](http://127.0.0.1:8765)**. Look for **Practice Rig** and **Built-in AI**. Leave the terminal running while you mix. Press **Ctrl+C** there to stop the server.

> **Already use NaveMix?** A saved provider can override `--provider demo`, and enabled audio inputs, monitoring, and MIDI ports can reconnect at startup. For an isolated practice session on macOS or Linux, use `NAVEMIX_HOME="$(mktemp -d)" cargo run --locked -- serve --backend simulated --provider demo`. The temporary folder keeps practice settings separate from your usual room.

### Your first sound check

1. Open **Snapshots**, enter `Before rehearsal`, and select **Save Snapshot**, then **Done**.
2. Choose **The lead vocal is getting buried** in the assistant. In the default demo, the Change Slip proposes raising Lead Vocal by 3.5 dB and adjusting two EQ bands.
3. Select **Apply 2 changes** to see the fader move, or **Not now** to dismiss the suggestion.
4. Open **Snapshots** and restore `Before rehearsal`. Try another request, such as “Move Click to the band in-ears.”

For an audible demo, choose **Live EQ demo** on the Practice Rig (**Live EQ** on a phone), then **Play test track**. The 32-second instrumental loops on this device. Compare **Original** with **Auto EQ** at the same position. The blue spectrum shows the output and the gold curve shows the EQ. **Stop** resets the track. **Back to board** stops playback.

The Practice Rig simulates the board and meters. **Play** changes the simulated transport state. To hear actual multitrack playback, use a playback system such as Ableton Live.

Follow the [illustrated sound check](docs/user-guide.md#run-a-practice-sound-check) to compare the starting level, the pending suggestion and the applied EQ curve.

> **Before connecting a live rig**
>
> Chat proposals wait for approval. Manual controls, MIDI commands, snapshot restores, and **Auto-Fix Whole Mix** can change the mix immediately. Auto-Fix saves a snapshot before running and another if it applies changes. A snapshot covers level, pan, mute, sends, and EQ by track name. Keep a separate scene or set backup on the desk or in Live for routing and other settings.

## Screenshots

These screenshots show the Practice Rig at desktop, tablet and phone sizes. Select an image to open it at full resolution.

| [Inspect a vocal channel](docs/user-guide.md#3-check-what-changed) | [Navigate a 512-channel session](docs/user-guide.md#navigate-hundreds-of-channels) |
| --- | --- |
| [![Lead Vocal settings with a low cut, an EQ boost and effects sends](docs/images/vocal-eq.png)](docs/images/vocal-eq.png) | [![First bank of 14 strips on a board with 512 channels and two returns](docs/images/large-board.png)](docs/images/large-board.png) |

[Console setup](docs/images/practice-setup.png) · [Phone Change Slip](docs/images/change-slip.png) · [Phone mixer](docs/images/mobile-board.png) · [Setlist](docs/images/songs.png) · [Snapshots](docs/images/snapshots.png)

## How it works

The booth computer runs the server. Each browser controls the same session. A connected mixer or Ableton Live handles the sound going to the room.

| What you want to do | What to connect |
| --- | --- |
| Set a channel level on a connected desk | Choose a [console adapter](#console-connections) and verify the result at the desk. |
| Measure a mic or check for clipping | Add an [audio input](#audio-inputs). A network control connection alone supplies no audio. |
| Ask for a mix change | Use the built-in practice rules or [connect an AI provider](docs/how-it-works.md#choose-an-assistant). The assistant uses session notes and available measurements to prepare suggestions. |

See [how audio, control and AI fit together](docs/how-it-works.md) for the signal diagram, an example request, what gets sent to a provider and which controls act immediately.

## Working with a large board

Open **Settings → Sound Console → Practice Rig**, choose **Practice channels**, then **Connect & Save**. This starts a fresh set with 10 to 512 input channels and two effects returns. Channels after 10 start empty. Connected desks retain their own channel limits.

| Task | Control |
| --- | --- |
| Find a channel | Press `/` and type a name or exact channel number such as `#512`. Combine a group with **Issues**, **Muted**, or **Soloed**. **Clear** restores the full board. |
| Move between banks | Use the arrows, range menu, or **Page Up** and **Page Down** outside an input. The board fits a bank to the available width. The panel button beside **Sound Board** hides the assistant for more space. |
| Set a level | Select the dB readout, type a value from −70 (off) to +6, and press **Enter**. **Escape** cancels. Double-click a fader to return to 0 dB. |
| Fine-tune a fader | Focus the slider and use the arrow keys for 0.1 dB steps, or hold **Shift** for 1 dB steps. |
| Adjust a channel | Select its name to open tone, routing, and send controls. **Done** returns to the board. |

## Audio inputs

Open **Audio In** in the header or **Settings → Audio Inputs**. You can use several sources at once, subject to your computer and drivers.

| Source | How to connect |
| --- | --- |
| Booth microphone | Select **+ Enable Local Mic** and grant microphone access on the booth computer. |
| USB mic, line input, or multichannel interface | Select the device, then all channels, one mono channel, or a stereo pair. Add another source to split out more channels from the same device. |
| Mixer USB card, virtual loopback, or network audio | Install the appropriate driver. The source must appear as an input device in the operating system. |
| Browser microphone | Select **+ Add Browser Mic** on the device with the mic. The tab sends meter and spectrum readings to the server. It does not stream the microphone audio to the speakers. |

Watch the peak and RMS levels, clipping indicator, and five frequency bands. A ringing alert identifies a frequency worth investigating. Confirm it by listening before changing EQ.

Use **Route to Sound Board** to show a source on an existing strip, or **+ Strip** to create one on a backend that supports new channels. This associates readings with a track. Set the physical audio routing on your mixer or in Live.

Output monitoring is off by default. It mixes enabled, unmuted native sources independently of the console faders. Select an isolated headphone output and start at low volume. A mic near a speaker can still feed back.

## Console connections

On the booth computer, **Connect your gear** searches for supported mixers and MIDI inputs. Choose **Connect** beside a device or **Use Practice Rig** to explore. Select **Practice Rig** in the header to reopen setup. For a desk with a known address, use **Settings → Sound Console**, select the adapter and enter the host, port and channel count. **Connect & Save** checks the connection before switching.

Saved connections retry automatically. See the [booth guide](docs/user-guide.md#connect-the-booth) for discovery limits, MIDI setup and recovery.

| Backend for `--backend` | Target | NaveMix default |
| --- | --- | --- |
| `simulated` | Practice Rig | Local |
| `ableton` | Ableton Live 12 with NaveMixLink | TCP 9877 |
| `x32` | Behringer X32 / Midas M32 | OSC over UDP 10023 |
| `xair` | Behringer XR18 / XR16, Midas MR18 | OSC over UDP 10024 |
| `wing` | Behringer WING | OSC over UDP 2223 |
| `osc_generic` | Generic OSC endpoint | UDP 8000 |
| `yamaha_rcp` | Yamaha TF, QL, CL, DM3, DM7 | TCP 49280 |
| `ah_sq`, `ah_qu` | Allen & Heath SQ, Qu | MIDI over TCP 51325 |
| `ah_avantis` | Allen & Heath Avantis / dLive | MIDI over TCP 51326 |
| `soundcraft_ui` | Soundcraft Ui12, Ui16, Ui24R | WebSocket on TCP 80 |

These are the [adapters in the codebase](src/backends/). Hardware support varies by model and firmware. The hardware mixer adapters keep a local view of channel settings and do not stream the desk's own meters. Use a separate audio input for live metering. Test a spare channel during rehearsal and confirm the result on the desk before relying on control, recall, or undo.

For Yamaha QL, Allen & Heath SQ and Soundcraft Ui, use **Enter IP manually**. See [desk setup and control limits](docs/how-it-works.md#yamaha-ql-allen--heath-sq-and-soundcraft-ui) before moving a fader. SQ requires MIDI channel 1 and Linear Taper.

### Ableton Live 12

1. Run `cargo run --locked -- install-ableton` from the checkout. It links [NaveMixLink](ableton_remote/NaveMixLink/__init__.py) into `~/Music/Ableton/User Library/Remote Scripts`. For a custom User Library, put the entire `NaveMixLink` folder in its `Remote Scripts` directory.
2. Restart Live. In **Settings → Link, Tempo & MIDI**, select **NaveMixLink** in one Control Surface slot.
3. Run `cargo run --locked -- serve --backend ableton` or connect from **Sound Console**. The bundled bridge listens on `127.0.0.1:9877`.

Keep the checkout available while Live uses the link. For offline work, eligible Change Slips that create tracks offer **Download .als file**.

### MIDI controllers

In **Settings → MIDI Controller**, choose an input, select an action and channel under **Interactive MIDI Learn**, then press **Learn Next Control** and move the hardware control. Choose an output separately if your controller accepts feedback.

## Songs, stems, and room notes

- **Songs** lets you select a song and work on its mix. Use distinct, consistent track names so saved mixes can match the right channels.
- **Room** stores details that carry between sessions, such as “The pastor uses input 2” and “Band in-ears are on outputs 3/4.”
- **Import Stems** browses folders on the booth computer. Choose a song folder and select **Import This Folder**. Review the proposed parts and routing. Use WAV or AIFF for native level, tempo, and key analysis.

To try importing without a song library, run this in a second terminal from the checkout.

```sh
cargo run --locked -- demo-stems
```

This generates nine WAV files in `~/Music/NaveMixDemoStems/Way Maker Demo`. Use `--out` to choose a different parent folder.

## AI accounts and configuration

Select **Settings → AI Accounts** to switch providers. The built-in assistant uses local rules for common sound-check requests. For a connected provider, sign into its CLI on the booth computer or supply your own API key.

| Mode | `NAVEMIX_PROVIDER` | Setup |
| --- | --- | --- |
| Offline practice | `demo` | No account |
| Automatic | `auto` | Checks API keys, then signed-in CLIs in server mode, then falls back to demo |
| CLI accounts | `claude-subscription`, `chatgpt-subscription`, `google-subscription`, `antigravity-cli` | Install and sign in to `claude`, `codex`, `gemini`, or `agy`, respectively |
| Direct API | `anthropic`, `openai`, `gemini`, `openrouter`, `gloo` | Set the matching key in [the configuration example](.env.example) or in Settings |

Connected providers can receive your prompts, room notes, channel names, and audio analysis summaries. Check the selected provider before sending sensitive details. Provider usage may incur charges.

For a local configuration, copy [`.env.example`](.env.example) to `.env` if you don't already have one. Restart the server after changing environment variables.

| Setting | Purpose |
| --- | --- |
| `NAVEMIX_BACKEND` | Backend on startup. With no explicit choice or saved console, `auto` tries Live and falls back to the simulator. |
| `NAVEMIX_MIXER_HOST`, `NAVEMIX_MIXER_PORT`, `NAVEMIX_MIXER_CHANNELS` | Connection details for an explicitly selected backend |
| `NAVEMIX_ABLETON_HOST`, `NAVEMIX_ABLETON_PORT` | Bridge address for automatic Live detection |
| `NAVEMIX_PROVIDER`, `NAVEMIX_MODEL`, `NAVEMIX_BASE_URL` | Provider, model override, and optional API endpoint |
| `NAVEMIX_HOME` | Absolute path for state and a `Parts` subdirectory |
| `NAVEMIX_ALLOWED_ROOTS` | Extra folders the server may browse, separated by the platform path separator |
| `NAVEMIX_LAN_PIN`, `NAVEMIX_URL` | Remote booth PIN and optional MCP target URL |

An explicit `--backend` takes priority over a saved console, which takes priority over `NAVEMIX_BACKEND`. A specific provider saved in **AI Accounts** takes priority over `--provider` and `NAVEMIX_PROVIDER`. Select **Other providers → Use Auto** to let the startup provider setting take effect.

### Local data and upgrades

By default NaveMix stores room notes, song mixes, snapshots, device settings, AI settings, and session logs under `~/.navemix`. Generated parts go in `~/Music/NaveMix/Parts`. Back up both directories before moving computers. Treat `.env`, `ai_settings.json`, network settings, and session logs as private. Saved API keys are stored in local JSON.

Upgrading from HolySound? Use `navemix` in launcher and MCP commands. NaveMix reuses `~/.holysound` and `~/Music/Holy Sound/Parts` in place if their respective new directories are absent. Matching `NAVEMIX_*` variables take priority over `HOLYSOUND_*`. Existing booth PINs and HolySoundLink paths remain supported. Enable only one Live bridge at a time.

## Tablet access

In the desktop app, choose **Settings → Church Wi-Fi & iPad → Start sharing**. Open the displayed URL and enter the session PIN. **Stop sharing** disconnects tablets and expires the PIN.

For the CLI on a trusted booth network, start the server with `cargo run --locked -- serve --lan`. Open the printed address on the tablet and enter the PIN shown in the terminal. Manage access under **Settings → Church Wi-Fi & iPad**. Add `--backend simulated --provider demo` for practice.

The default server listens on the local computer. `--lan` listens on all IPv4 interfaces and serves plain HTTP. The PIN controls remote API access but does not encrypt traffic. Keep the console off public networks. Browser microphones require a [secure context](https://developer.mozilla.org/en-US/docs/Web/API/MediaDevices/getUserMedia), typically localhost or HTTPS. Booth inputs still work when a tablet connects over HTTP.

## Command line and integrations

Run `cargo run --locked -- --help` to list commands. For a release build, run `cargo build --locked --release` and use `./target/release/navemix` in place of `cargo run --locked --`. Keep the built `web/dist` in the checkout or place it under `web/dist` beside the executable.

| Command | Purpose |
| --- | --- |
| `navemix serve --help` | Show host, port, PIN, backend, and provider options |
| `navemix demo-stems --help` | Choose a folder, song name, BPM, and duration |
| `navemix install-ableton` | Link the Live control surface |
| `navemix eval` | Run nine simulated scenarios. Add `--live-ai` to use the configured provider. |
| `navemix mcp` | Start a Model Context Protocol server over standard input and output |

### MCP and HTTP

With `NAVEMIX_URL` unset, `navemix mcp` starts a separate simulator and reads the usual saved settings. To share the running console session with an MCP client, use a configuration like this and replace the executable path.

```json
{
  "mcpServers": {
    "navemix": {
      "command": "/absolute/path/to/navemix/target/release/navemix",
      "args": ["mcp", "--url", "http://127.0.0.1:8765"]
    }
  }
}
```

Start with `session_state` or `session_notes`. Some [MCP tools](src/mcp.rs), including `direct_command` and `expert_mode`, can change a connected rig immediately. Give access only to trusted clients.

The [HTTP API](src/server.rs) exposes JSON state at `/api/state` and `/api/audio/status`, plus server-sent events at `/api/events` and `/api/meters`. Remote API clients with PIN protection enabled must supply the booth PIN, for example in the `X-NaveMix-Pin` header.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| The browser says “NaveMix is running” without a board | Run `npm ci --prefix web` and `npm run build --prefix web` from the repository root, then restart the Rust server. |
| Port 8765 is busy | Use `--port 8766` with `serve` and open the corresponding URL. |
| A mic is missing or silent | Grant OS microphone permission, check the selected channel and mute, then use **Rescan Devices**. Browser sources may need **Start Browser Mic** after a refresh. |
| The console connects but meters stay flat | Check the audio interface or mixer USB feed in **Audio Inputs**. The network control connection alone does not provide an audio stream. |
| A folder is missing | Browse from **Home** or an attached volume on the booth computer. For an additional API import path, set `NAVEMIX_ALLOWED_ROOTS` and restart. |
| Live does not connect | Check the User Library path, the enabled control surface, and the TCP port. Restart Live after installing the script. |

## Contributing

[Open an issue](https://github.com/Pinefall-Studios/navemix/issues) with the steps to reproduce, expected result, OS, and backend. For hardware reports, include the model and firmware. Remove keys, PINs, room details, and personal file paths from logs.

For frontend development, start the Rust server in practice mode on port 8765 and run `npm run dev --prefix web` in another terminal. Vite serves the console on port 5173 and proxies `/api` to Rust. The [React web client](web/src/), [audio engine](src/audio_input.rs), [console adapters](src/backends/), and [assistant](src/ai/) are good starting points.

Before submitting a pull request, add a regression test for behavior changes and run the checks below. Describe which scenarios you exercised in simulation and which you tested on hardware.

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked -- eval
npm test --prefix web
npm run build --prefix web
```

To run the [three network desk simulations](tests/console_simulation.py), build with `cargo build --locked` and run `python3 tests/console_simulation.py` from the repository root. The tests use Python’s standard library, temporary settings and local TCP ports. Set `NAVEMIX_BIN` if your binary lives outside `target/debug`.

## License

NaveMix is open source under the [MIT License](LICENSE). Copyright © 2026 NaveMix contributors.

The web build includes the NaveMix license, notices for React, React DOM, and Scheduler, and the [SIL Open Font License for Bricolage Grotesque](web/public/bricolage-grotesque-license.txt). Third-party dependencies retain their respective licenses.

NaveMix was inspired by Biola University's [Holy Sound](https://biola.io/articles/2026/holy-sound-gloo-ai-hackathon) project.
