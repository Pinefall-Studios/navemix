[NaveMix](../README.md) / Installation · [Operator guide](user-guide.md) · [How it works](how-it-works.md)

# Install NaveMix

For a standalone macOS or Windows app, follow the [desktop installation guide](desktop.md). The steps below are for browser and command-line use.

Install NaveMix on the computer that will connect to the sound equipment. It runs a local server and serves the controls in a browser. A tablet can use the same server without a second installation.

This guide builds NaveMix from source. The first build needs an internet connection. The Practice Rig and built-in assistant work offline afterward, without a mixer, microphone, or AI account.

## 1. Prepare the booth computer

Install [Git](https://git-scm.com/downloads), [stable Rust with Cargo](https://rustup.rs/) and [Node.js with npm](https://nodejs.org/en/download). Use Node 22.6 or newer. If you already have Rust through rustup, run `rustup update stable`.

| System | Native build tools |
| --- | --- |
| macOS | Run `xcode-select --install` in Terminal if the Command Line Tools are missing. Finish the installer before continuing. |
| Debian or Ubuntu | Run `sudo apt update` and then `sudo apt install git build-essential pkg-config libasound2-dev`. The audio libraries are required even for practice. |
| Windows | Use the MSVC Rust toolchain with Visual Studio Build Tools, the **Desktop development with C++** workload and a Windows SDK. Run the common commands below in PowerShell. |

The clean install and browser walkthrough in these guides were checked on macOS. The Linux and Windows instructions are setup guidance for those platforms.

Open a **new terminal** and check the tools. Each command should print a version.

```sh
git --version
rustc --version
cargo --version
node --version
npm --version
```

## 2. Download and build

Choose a folder where you keep projects. Run each command in order. If you already cloned the repository, start in its root directory and skip the first two commands.

```sh
git clone https://github.com/Pinefall-Studios/navemix.git
cd navemix
npm ci --prefix web
npm run build --prefix web
```

The last command creates `web/dist`. Keep it with the project. The Rust server looks for this directory at startup.

## 3. Start a practice session

On Windows, NaveMix uses `USERPROFILE` when `HOME` is unset. Set `NAVEMIX_HOME` to choose a separate settings directory.

For a **first installation**, run this from the directory containing `Cargo.toml`.

```sh
cargo run --locked -- serve --backend simulated --provider demo
```

Cargo compiles the server on the first run. Wait for `NaveMix listening on http://127.0.0.1:8765`, then open [the console](http://127.0.0.1:8765) on that computer. If **Connect your gear** opens, select **Use Practice Rig**. Leave the terminal open. Press **Ctrl+C** in the terminal when you want to stop the server.

> [!IMPORTANT]
> **Already using NaveMix in the booth?** A saved AI provider can override `--provider demo`. Audio inputs, monitoring and MIDI ports can also reconnect. To practice separately, use a new settings folder with one of the commands below **instead of** the command above. Port 8766 keeps this session separate from a server on 8765.

<details>
<summary>Isolated practice on macOS or Linux</summary>

```sh
NAVEMIX_HOME="$(mktemp -d)" cargo run --locked -- serve --backend simulated --provider demo --port 8766
```

Open [the practice console on port 8766](http://127.0.0.1:8766). This command uses a fresh temporary folder on every launch.

</details>

<details>
<summary>Isolated practice in Windows PowerShell</summary>

```powershell
$env:NAVEMIX_HOME = Join-Path $env:TEMP ("navemix-" + [guid]::NewGuid())
cargo run --locked -- serve --backend simulated --provider demo --port 8766
```

Open [the practice console on port 8766](http://127.0.0.1:8766). Close this PowerShell window after stopping the server so the practice folder setting stays in this session.

</details>

## 4. Verify the installation

- The header reads **Practice Rig**. The assistant shows **Built-in AI**. On a narrow screen open **Ask** to see it.
- On **Sound Board** or **Board**, a fresh rig shows ten input channels and two effects returns. **All 12** counts both. Use the range arrows if only some strips fit.
- Open **Songs**, select **Start** beside **Way Maker** and return to the board. The meters move. The simulator generates meter readings without playing the song through your speakers. Press **Stop**.

[![A fresh Practice Rig with a pending vocal change](images/practice-rig.png)](images/practice-rig.png)

The proposal on the left appears after you ask about the lead vocal. [Try the first sound check](user-guide.md#run-a-practice-sound-check) to reproduce it.

## Start again or update

### At the next rehearsal

Open the project directory and run the same practice command. Once you have deliberately configured a console and provider, `cargo run --locked -- serve` uses your saved settings and startup defaults. Check the console and provider names before making changes.

### Update an existing checkout

Stop the server and back up your [settings and parts](../README.md#local-data-and-upgrades). From the checkout on `main`, run the following with a clean working tree.

```sh
git pull --ff-only
npm ci --prefix web
npm run build --prefix web
```

[Start a practice session](#3-start-a-practice-session) and refresh the browser. Use the isolated launch if you already have a booth configuration.

## Common installation problems

| Symptom | What to do |
| --- | --- |
| A version command fails | Reopen the terminal after installing the missing tool. On Windows, try `npm.cmd` if PowerShell blocks `npm.ps1`. |
| Cargo cannot find `Cargo.toml` or npm cannot find `web/package.json` | Change into the cloned `navemix` directory. Run the commands from there. |
| Rust reports an unsupported edition | Update the stable toolchain. This crate uses the Rust 2024 edition. |
| Linux build mentions `alsa-sys` or `alsa.pc` | Install the ALSA development package and `pkg-config` from step 1, then retry. |
| The browser shows “NaveMix is running” without controls | Stop the server, repeat both npm commands, confirm `web/dist/index.html` exists, and restart. |
| Address already in use | Append `--port 8766` to the launch command and open [port 8766](http://127.0.0.1:8766). |
| Another computer cannot open the local address | `127.0.0.1` always refers to the device using it. Follow [tablet access](../README.md#tablet-access) for the booth network. |

Next steps · [Operator guide](user-guide.md) · [Connect a console](../README.md#console-connections) · [Connect an AI provider](how-it-works.md#choose-an-assistant)
