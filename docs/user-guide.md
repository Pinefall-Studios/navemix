[NaveMix](../README.md) / [Installation](installation.md) · Operator guide · [How it works](how-it-works.md)

# Using NaveMix at the sound booth

Start with the [Practice Rig](installation.md#3-start-a-practice-session). The first exercise takes you from a saved mix through a suggested change and back to the original settings. The screenshots use the simulated Sunday set.

[Practice sound check](#run-a-practice-sound-check) · [Board controls](#work-the-board) · [Large boards](#navigate-hundreds-of-channels) · [Songs](#prepare-the-setlist) · [Real equipment](#connect-the-booth) · [Service checklist](#service-checklist)

## Run a practice sound check

### 1. Save the starting point

If setup opens, select **Use Practice Rig**. Check for **Practice Rig** in the header and **Built-in AI** in the assistant. On smaller screens, use **Ask** for the assistant and **Board** for the mixer.

1. Open **Sound Board** and check that **Mix** shows **Way Maker**.
2. Find **01 Lead Vocal**. Its starting level is **−8.5 dB**.
3. Open **Snapshots**. Replace the suggested name with `Before rehearsal`, select **Save Snapshot**, and check that it appears in the list. Select **Done**.

<a href="images/snapshots.png"><img src="images/snapshots.png" alt="Way Maker snapshots with Before rehearsal saved and the Restore button beside it" width="430"></a>

### 2. Ask for a change

Choose **The lead vocal is getting buried** in the assistant, or type that sentence and send it. The built-in assistant prepares a *Change Slip*, a list of proposed actions. Check the channel name and the direction of the change.

The demo proposes raising Lead Vocal by **3.5 dB** and adjusting two EQ bands. The fader stays at **−8.5 dB** while you review. Select **Not now** to dismiss the suggestion, or **Apply 2 changes** to continue the exercise.

| Review in Ask | Check the result on Board |
| --- | --- |
| <a href="images/change-slip.png"><img src="images/change-slip.png" alt="Phone showing a pending two-step Change Slip with Apply and Not now buttons" width="275"></a> | <a href="images/mobile-board.png"><img src="images/mobile-board.png" alt="Phone showing the first four channels, with Lead Vocal marked Updated at −5.0 dB" width="275"></a> |

### 3. Check what changed

Open **Details** on the applied slip and check both steps. Then select the **Lead Vocal** name. The channel now reads **−5.0 dB**. Under **Tone & Clarity**, the demo cuts low frequencies below 100 Hz and adds 2 dB near 3 kHz. Those settings belong to this example. A connected AI provider may suggest different changes.

[![Lead Vocal channel with its input, EQ curve, effects sends and applied Change Slip](images/vocal-eq.png)](images/vocal-eq.png)

### 4. Restore the starting point

Select **Done → Snapshots → Restore** beside **Before rehearsal**. Confirm the fader returns to **−8.5 dB**. Open **Snapshots** again to see **Auto-save before restore**, which holds the mix you just replaced.

A snapshot saves track levels, pan, mute, sends and EQ. Recall matches tracks by name. Give inputs distinct names and keep a separate mixer scene or Live set for routing, monitoring and other settings.

## Work the board

A **fader** sets the channel level. The meter beside it shows signal activity. A moving meter and a low fader can both be correct. A **return** brings the output of an effect such as reverb back into the mix.

| To do this | Use this control |
| --- | --- |
| Make a small level change | Focus the fader and press ↑ or ↓ for 0.1 dB. Hold **Shift** for 1 dB. |
| Enter an exact level | Select the dB readout, enter a value from −70 to +6 and press **Enter**. **Escape** cancels the edit. |
| Reset a fader | Double-click it for 0 dB, also called unity. The low end, −70 dB, displays **Off**. |
| Silence a channel | Select **Mute**. Select it again to unmute. |
| Isolate a channel in practice | Select **Solo**. Clear it afterward. Check how your own desk handles solo before using it live. |
| Change tone or routing | Select the channel name. Check **Source**, **Live Mic**, **Send to**, balance, EQ and effect sends. Available controls depend on the channel and console. |
| Review problems | Select **All issues** for details or **Show channels** to filter the board. When the last warning clears, the full board returns. |

**Manual controls act immediately.** The **Done** button closes the channel settings. It does not cancel edits.

## Navigate hundreds of channels

To reproduce this view, open **Settings → Sound Console → Practice Rig (Simulated)**, choose **512 channels** under **Practice channels**, and select **Connect & Save**. Connecting starts a fresh simulated set. Channels after the first ten start empty. [See the settings screen](images/practice-setup.png).

[![Wide board showing the first 14 strips, 514 total strips, three issues and two muted channels](images/large-board.png)](images/large-board.png)

A **bank** is the group of strips that fits on screen. The example has 512 inputs and two effects returns, so **All** shows 514. The number inside the range menu describes positions in the filtered list. The number above a channel name stays with that channel.

- Press **/** and type `#512` to find exactly channel 512. Type part of a name such as `vocal` to search by name.
- Pick a group, then **Issues**, **Muted** or **Soloed**. If a channel disappears when you unmute it, check whether **Muted** is selected. **Clear** removes the filters.
- Use the range menu to jump to a bank. The arrows or **Page Up** and **Page Down** move one bank at a time when focus is outside an input.
- On desktop, the panel icon beside **Sound Board** hides or restores the assistant. On a tablet, switch between **Ask** and **Board**.

## Prepare the setlist

[![Songs view with Way Maker, Goodness of God and Gratitude, each with its own Mix and Start buttons](images/songs.png)](images/songs.png)

1. Under **Songs**, enter a title and tempo and select **+ Add Song** on a backend that supports song creation.
2. Select **Mix** beside a song to open its board. Selecting a song can recall its saved settings immediately. Check the mix name before adjusting levels.
3. Save a named snapshot after rehearsal. Use **Start** to launch a song on a playback backend, **Stop** to end playback and **Play Next** to advance. The simulator only models playback and meters.
4. If you need a key change, use the **−** and **+** controls next to the key. Check **Follow song key changes** on individual tracks and leave non-pitched parts such as click and drums unchanged.

For separate recorded parts, use **Import Stems** and select a folder on the booth computer. Review the proposed channels and routing before applying. [Generate a practice folder](../README.md#songs-stems-and-room-notes) if you have no stems handy.

Under **Room**, select a template or enter a fact such as “Lead vocal is on Input 1 and Pastor mic is on Input 2.” Select **Save**. This gives future suggestions context. You still need to set up the routing.

## Connect the booth

On first launch, **Connect your gear** searches from the booth computer. To return, select **Practice Rig** or the disconnected **MIDI** indicator in the header. A tablet shows the booth computer’s devices.

- **Soundboard** — Join the mixer’s network and allow local network access if prompted. NaveMix looks for X32/M32, X-Air/MR18, WING and local Ableton Live with NaveMixLink. Select **Connect** beside the correct address. For other adapters or networks that block broadcast traffic, choose **Enter IP manually**.
- **MIDI controller** — Connect the controller to the booth computer. Choose **Connect** next to its input. MIDI messages can operate the mix immediately, so check the profile and mappings in **MIDI settings** before moving a fader. Choose a feedback output separately if needed.
- **Waiting for gear** — Before powering up a device, you can enable automatic connection for a single mixer or MIDI input. Leave setup open. If several appear in a search, pick one yourself. Closing setup cancels the search for new devices. Saved equipment still reconnects.
- **Practice** — Choose **Use Practice Rig** to continue without a soundboard. A connected MIDI controller can operate the practice mix.

### If equipment drops out

NaveMix retries the current desk at its configured address and checks saved MIDI ports by name every two seconds. The warning clears when connections return. Select **Check connections** or **View found gear** to see what is missing. If the desk changed IP, check the new address before reconnecting. For missing MIDI ports, check USB power and cables, close other apps using the port and check the driver. If two ports share a name, rename one or unplug the extra device. To stop retrying a port, choose **None (Disconnected)** under **Settings → MIDI Controller**.

### Verify control and signal

Treat the console connection and the audio feed as two separate checks.

1. **Control.** Save a scene on the desk or a copy of your Live set. For manual setup in **Settings → Sound Console**, select your [adapter](../README.md#console-connections), enter its address and port if required, then choose **Test Connection** and **Connect & Save**. During rehearsal, move an unused channel slightly and verify the same channel changes on the desk. Return it to its starting level.
2. **Signal.** Open **Audio In**. For the booth mic, choose **+ Enable Local Mic**. For an interface, choose the device and mono channel or stereo pair, then **+ Add Input**. Repeat for each source. Speak into one mic at a time and check its meter.
3. **Matching.** Leave a room mic on **Room / Reference Only**. For a dedicated input, use **Route to Sound Board** to associate it with the matching strip. Verify the actual patch and monitoring on the desk or in Live. To see separate vocal and instrument meters, send separate USB channels from the desk.
4. **Assistant.** Keep the built-in assistant or [connect a provider](how-it-works.md#choose-an-assistant). Verify the active provider and read the proposed changes before applying.

If the source meter moves but the strip stays flat, check the selected source, mute, solo, fader and **Live Mic** mode. If the physical desk and NaveMix disagree, check the desk directly. See [audio inputs](../README.md#audio-inputs) and [troubleshooting](../README.md#troubleshooting).

## Service checklist

- [ ] Confirm the selected console, current song and active assistant.
- [ ] Check each microphone, the main outputs and the band’s in-ear feed. Verify where Click and Guide are heard.
- [ ] Clear unintended mutes and solos. Review **Issues** with the operator.
- [ ] Save the desk scene or Live set and a named NaveMix snapshot.
- [ ] Agree who controls the mix if a tablet or MIDI controller is connected.

After confirmation, **Auto-Fix Whole Mix** can apply several changes immediately. The built-in assistant automates only the Practice Rig. A snapshot can restore channel levels, pan, mute, sends and EQ. Check routing and monitoring separately. Practice with it during rehearsal. For a single problem during a service, use the affected strip or review a targeted Change Slip.

[Back to NaveMix](../README.md) · [How the assistant and audio engine work](how-it-works.md)
