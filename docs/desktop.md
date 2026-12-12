[NaveMix](../README.md) / Desktop apps · [Operator guide](user-guide.md) · [Browser and CLI](installation.md)

# NaveMix for macOS and Windows

Install the desktop app on the booth computer. It contains the Rust engine, mixer interface, fonts and offline practice assistant. Once installed, launch **NaveMix** directly. You can leave the terminal and browser closed.

## Install a test build

Use an installer from a trusted build of this repository. The local and CI builds use an ad hoc signature on macOS and are unsigned on Windows. They are intended for testing. Gatekeeper or SmartScreen may block them. If your organization requires verified publishers, use its approved build process. These steps assume you have an installer or have [built one from source](#build-from-source).

| Platform | Installation |
| --- | --- |
| macOS 12 or newer, Apple silicon or Intel | Open the universal DMG, drag **NaveMix** onto **Applications**, eject the disk image, then open NaveMix from Applications. |
| Windows 10 or 11, x64 | Run the file ending in `_x64-setup.exe` under the booth user account, then open **NaveMix** from Start. Setup can download Microsoft Edge WebView2 if it is missing. Install it before taking the booth offline. |

To update, quit NaveMix, back up the [local data](../README.md#local-data-and-upgrades), then replace the app on macOS or run the newer Windows installer. Updates are manual.

## First sound check

1. On a new profile, **Connect your gear** searches for network mixers and MIDI inputs. Choose **Use Practice Rig** or [connect the booth](user-guide.md#connect-the-booth). For practice, check for **Practice Rig** and **Built-in AI**. Existing profiles can reconnect saved equipment and AI accounts. Check both labels before moving a fader.
2. Open **Snapshots**, save a baseline and [try a practice mix](user-guide.md#run-a-practice-sound-check). The practice assistant uses built-in rules. For a connected model, open **Settings → AI Accounts** and [test the selected provider](how-it-works.md#choose-an-assistant).
3. Choose **Audio In** to select the booth microphone or interface. Allow microphone access if prompted. Keep monitoring off until you have checked the output path. Choose the connected desk separately in Settings.
4. When you finish, quit the app to stop local monitoring and disconnect remotes. Check playback on the desk or in Live separately.

The desktop app and command line share the same settings folder, normally `~/.navemix` or `%USERPROFILE%\.navemix` on Windows. Avoid running both against the same profile simultaneously. Set `NAVEMIX_HOME` to a separate directory before launching to isolate rehearsals. The desktop app reads saved settings and inherited environment variables. It does not load a project's `.env` file. External AI command-line tools need to be installed separately and visible to the desktop app.

## Connect a tablet

1. Connect both devices to the same trusted booth network. On the desktop, open **Settings → Church Wi-Fi & iPad → Start sharing**.
2. Open the displayed address for that network in the tablet browser. Enter the six-digit session PIN, including any leading zeroes.
3. Select **Stop sharing** on the desktop to disconnect tablets and expire the PIN. The next session has a new PIN and may use a different port.

Sharing starts off every time. Enabling it opens a second listener on all IPv4 interfaces. Anyone with the PIN and network access can operate the console and change settings. Traffic is unencrypted HTTP. Keep this off public and guest networks. If the tablet cannot connect, check that the devices can reach each other and that the booth network allows incoming connections to NaveMix.

## Mixer menu

Use Command on Mac or Ctrl on Windows.

| Shortcut | Action |
| --- | --- |
| Command/Ctrl + 1, 2 or 3 | Sound Board, Songs or Room |
| Command/Ctrl + Shift + S | Mix snapshots |
| Command/Ctrl + Shift + I | Audio inputs |
| Command/Ctrl + comma | Settings |
| F1 | Quick guide |
| F11 | Toggle full screen |
| Command/Ctrl + Q | Request to quit |

## Build from source

Follow the [native prerequisites](installation.md#1-prepare-the-booth-computer) and clone the project. Use the MSVC Rust toolchain and WebView2 on Windows. Run these commands from the repository root.

```sh
npm ci --prefix web
npm ci --prefix desktop
```

For development, run `npm run dev --prefix desktop`. Restart after changing the interface to rebuild the embedded assets.

**macOS** builds both architectures and verifies the disk image.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
npm run package:mac --prefix desktop
```

Find the DMG in `desktop/artifacts/`.

**Windows** builds an NSIS installer for the current user. Run in x64 PowerShell.

```powershell
npm run package:windows --prefix desktop
```

Find the installer in `desktop/src-tauri/target/release/bundle/nsis/`.

Both packaging commands build the web assets first. After building, run `cargo test --release --locked --manifest-path desktop/src-tauri/Cargo.toml` to test the shared mix, PIN enforcement and remote disconnection. The [Desktop builds workflow](../.github/workflows/desktop.yml) builds on both operating systems, checks Windows startup on a clean runner and saves the installers as workflow artifacts. It does not publish a release.
