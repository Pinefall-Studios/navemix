[NaveMix](../README.md) / [Installation](installation.md) · [Operator guide](user-guide.md) · How it works

# How NaveMix works

NaveMix runs on the booth computer. The desktop app or a browser displays the board, a Rust server talks to the selected console, and an optional AI provider helps interpret the session. You can operate the faders without sending a chat message.

The [desktop app](desktop.md) uses Tauri to run the Rust engine and display the bundled React interface in the operating system’s webview. It chooses an available loopback port at launch. Optional tablet sharing opens a second, PIN-protected listener connected to that same session. The standalone CLI serves the interface from disk.

## Where the sound goes

A mixer can have two connections to the booth computer. The **control connection** carries commands such as “set channel 1 to −5 dB.” An **audio connection** supplies signal for analysis. The desk or playback system still handles the sound going to the room.

```mermaid
flowchart LR
    Inputs["Mics and instruments"] --> Desk["Mixer or Live"]
    Desk --> PA["Main outputs and monitors"]
    Desk -->|USB audio feed| Audio["Local audio analysis"]
    Mic["Booth mic"] --> Audio
    Audio -->|Measurements| Server["NaveMix server"]
    Browser["Desktop, browser or tablet"] -->|Controls and messages| Server
    Server -->|Meters and results| Browser
    Server -->|Control commands| Desk
    Server -->|Session notes and requests| AI["Selected assistant"]
    AI -->|Replies and proposals| Server
```

For example, an X32 on the network can receive a fader command while its USB interface separately provides individual inputs for measurement. If you only connect a room microphone, NaveMix can measure the combined sound at that position. It cannot tell you the isolated level of every singer from that one mic.

| Selected console | What the board represents |
| --- | --- |
| Practice Rig | A simulated session with generated meters. It can demonstrate channel changes and playback state without producing a multitrack performance. |
| Ableton Live | A Live set accessed through [NaveMixLink](../README.md#ableton-live-12). Live handles playback and audio processing. |
| Hardware desk | A local view maintained by the selected [adapter](../README.md#console-connections). Device support varies. Changes at the desk may be missing from NaveMix, and these adapters do not stream the desk’s own meters. Verify changes on the console. |

### What the meters mean

The [local audio engine](../src/audio_input.rs) measures peak level, average signal energy (RMS), clipping, five frequency bands and possible ringing. A [browser mic](../web/src/audioBrowser.ts) analyzes audio in the tab and sends readings to the server. The browser sends measurements only, so the microphone does not play through the room speakers.

An input reading in **Audio In** describes the source. A linked strip’s displayed meter can also reflect its fader, mute, solo and monitoring state. For example, a mic can show activity under **Audio In** while a muted strip reads zero. Check both places when troubleshooting.

The optional monitoring output combines enabled, unmuted native sources independently of the board faders. Leave monitoring off unless you intend to listen through a separate output. Confirm the physical patch on your mixer or in Live before relying on a strip assignment.

## Choose an assistant

Open **Settings → AI Accounts** on the booth computer. Choose one of the following paths. You can keep the Practice Rig selected while testing a provider.

| Mode | Setup |
| --- | --- |
| Built-in | Under **Other providers**, find **Built-in Practice AI** and select **Use**. It matches common rehearsal requests with local rules. No account is needed. |
| Signed-in command-line client | On a **Claude**, **ChatGPT** or **Google** card, select **Subscription**. Install the indicated client on the booth computer if needed. Use **Sign in in Browser**, finish sign-in, then **Refresh**. Choose a model and select **Use This**. Access depends on the client and account. |
| Direct API | On the provider card select **API Key**, enter your key, choose a model and select **Save & Use**. Other integrations appear under **Other providers**. API calls may incur charges. |
| Automatic | Select **Other providers → Use Auto** to allow the startup provider choice. With automatic selection, the server checks configured API keys, then eligible signed-in clients, then the built-in assistant. |

Check **Active** at the top of **AI Accounts**, then select **Test Connection**. The test checks the active assistant. It does not test the audio device or console. If you expected an external model but see **Built-in AI**, check the error shown with the active provider. A provider setup error can cause NaveMix to fall back to the demo.

A specific provider saved in Settings takes precedence over `--provider` and `NAVEMIX_PROVIDER`. See [configuration and provider IDs](../README.md#ai-accounts-and-configuration) if you manage the booth with environment variables.

## From a question to a fader move

Consider **“The lead vocal is getting buried.”** The [operator walkthrough](user-guide.md#run-a-practice-sound-check) shows the same exchange on screen.

1. **Read the rig.** The server takes a snapshot of the current session. It builds notes about the current song, channels, levels, effects, EQ, routing, diagnostics and saved room facts. The request includes recent conversation history and available input measurements.
2. **Ask the assistant.** The [assistant](../src/ai/assistant.rs) sends the request to the [selected provider](../src/ai/mod.rs). The assistant can answer, request live input measurements, analyze available stem files, remember room facts or propose changes.
3. **Build the Change Slip.** NaveMix checks the proposed action names, parameters and ranges. It turns valid actions into steps for review. A newer proposal replaces the previous pending one.
4. **Wait for the operator.** **Not now** dismisses the slip. **Apply** validates the actions again and sends them to the current console adapter in order.
5. **Check each result.** Open **Details**. Some steps can succeed while another fails. Losing the connection can leave later steps unexecuted. Check the affected channels before retrying.

For example, the first action from the built-in assistant is equivalent to the following JSON.

```json
{
  "action": "set_volume",
  "track": "Lead Vocal",
  "by_db": 3.5
}
```

`by_db` means **raise the current level by 3.5 dB**. In the fresh set, −8.5 dB becomes −5.0 dB. The [executor](../src/actions.rs) calculates that relative adjustment when applying the step. If someone moved the fader or switched consoles after the suggestion appeared, review the current setup and ask again.

### Which actions take effect immediately?

| Operation | When it takes effect |
| --- | --- |
| Normal chat proposal for a mix change | After an operator selects **Apply**. |
| Reading measurements or remembering a room fact | Can happen during chat without a mix approval. Check saved facts in **Room**. |
| Fader, mute, solo, routing or MIDI command | Immediately, as supported by the selected adapter. |
| Selecting a saved song mix or restoring a snapshot | Can recall settings immediately. Restore first saves the current track mix as **Auto-save before restore**. |
| **Auto-Fix Whole Mix** | Asks for confirmation in the app, then runs an automatic pass without individual Change Slip approvals. |

[Auto-Fix](../src/ai/expert.rs) saves a starting snapshot, groups channels by role, and asks the selected provider to coordinate corrections. It checks the actions against the assigned channels, applies accepted steps and reassesses the session for up to three rounds. If it applies changes, it saves an **After expert mode** snapshot. Rehearse this workflow before using it on a connected rig.

## What leaves the computer?

With the built-in assistant, the practice conversation runs locally. With a connected provider, prompts, recent conversation, room facts, device and channel names, song information and analysis reports can go to that provider. The microphone audio stays on the capture device during this analysis.

NaveMix stores settings, room notes, mix snapshots and session logs on the booth computer. Saved API keys are in local JSON. Treat those files and `.env` as private. Review [storage locations](../README.md#local-data-and-upgrades) before sharing logs or moving computers.

## How the board scales

The [browser mixer](../web/src/components/MixerView.tsx) renders the current bank of strips. [Search and filtering](../web/src/mixer.ts) preserve the original channel index and distinguish effects returns from inputs. The server sends live meter frames about ten times a second. During a drag, it acknowledges intermediate fader changes and sends the full board state on release.

A narrow view or filter only changes what the operator sees. The assistant still receives session notes for the full rig. The 512-channel practice option tests navigation and control. Actual device capacity, simultaneous audio capture and provider context limits are separate constraints.

For developers · [HTTP and MCP](../README.md#mcp-and-http) · [Application coordinator](../src/app.rs) · [Server routes](../src/server.rs) · [Integration tests](../tests/integration_tests.rs)
