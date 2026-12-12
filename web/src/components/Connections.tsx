import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { connectionWarning, consoleTarget } from "../connections";
import type { AppStatePayload, DiscoveredConsole, SettingsTabId } from "../types";
import { Brand } from "./Brand";

interface Props {
  state: AppStatePayload;
  open: boolean;
  onOpen: () => void;
  onClose: (tab?: SettingsTabId) => void;
  onState: (state: AppStatePayload) => void;
  onNotify: (text: string, kind?: "error") => void;
}

export const localBooth = ["127.0.0.1", "localhost", "[::1]"].includes(location.hostname);

export function Connections({ state, open, onOpen, onClose, onState, onNotify }: Props) {
  const { live, midi } = state;
  const practice = live.backend === "simulated";
  const offline = !live.connected;
  const warning = connectionWarning(offline, midi);
  const [boards, setBoards] = useState<DiscoveredConsole[] | null>(null);
  const [ports, setPorts] = useState<string[] | null>(null);
  const [scanError, setScanError] = useState("");
  const [portError, setPortError] = useState("");
  const [connectError, setConnectError] = useState("");
  const [busy, setBusy] = useState("");
  const [scanning, setScanning] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [waitForBoard, setWaitForBoard] = useState(false);
  const [waitForInput, setWaitForInput] = useState(false);
  const firstSetup = useRef(state.setup_needed);
  const dialog = useRef<HTMLDialogElement>(null);
  const canScan = practice || offline;

  useEffect(() => {
    const el = dialog.current;
    if (!open || !el) {
      setWaitForBoard(false);
      setWaitForInput(false);
      setPorts(null);
      return;
    }
    el.showModal();
    setConnectError("");
    return () => el.close();
  }, [open]);

  // Only the booth computer runs background discovery. Tablets share its live status.
  useEffect(() => {
    if (!canScan || (!open && !(localBooth && offline))) {
      setBoards(null);
      setScanError("");
      return;
    }
    let stopped = false;
    let timer: number;
    const scan = async () => {
      setScanning(true);
      try {
        const result = await api.scanNetworkConsoles();
        if (!stopped) {
          setBoards(result.discovered);
          setScanError("");
        }
      } catch {
        if (!stopped) {
          setBoards(null);
          setScanError("Network search failed. Check local network access or enter the desk IP.");
        }
      } finally {
        if (!stopped) {
          setScanning(false);
          timer = window.setTimeout(scan, open ? 6000 : 15000);
        }
      }
    };
    void scan();
    return () => { stopped = true; window.clearTimeout(timer); };
  }, [open, canScan, offline, attempt]);

  useEffect(() => {
    if (!open) return;
    let stopped = false;
    let timer: number;
    const scan = async () => {
      try {
        const status = await api.getMidiStatus();
        if (!stopped) {
          setPorts(status.available_inputs);
          setPortError(status.scan_error || "");
        }
      } catch {
        if (!stopped) {
          setPorts(null);
          setPortError("Cannot read MIDI ports. Check the booth computer and try again.");
        }
      } finally {
        if (!stopped) timer = window.setTimeout(scan, 2500);
      }
    };
    void scan();
    return () => { stopped = true; window.clearTimeout(timer); };
  }, [open, attempt]);

  const connect = async (name: string, run: () => Promise<{ state: AppStatePayload }>) => {
    setBusy(name);
    setConnectError("");
    try {
      const result = await run();
      onState(result.state);
    } catch (error) {
      setConnectError((error as Error).message);
    } finally {
      setBusy("");
    }
  };

  const connectBoard = (board: DiscoveredConsole, automatic = false) =>
    connect(board.host + ":" + board.port, () => api.updateConsoleConfig(consoleTarget(board, state.console), automatic));
  const connectInput = (name: string, automatic = false) =>
    connect(name, () => api.updateMidiConfig({ input_port: name, only_if_unset: automatic }));

  // One-shot consent expires on close or ambiguity. Never guess between multiple devices.
  useEffect(() => {
    if (!open || busy) return;
    if (waitForBoard && (!practice || live.is_playing || boards?.length || scanError)) {
      setWaitForBoard(false);
      if (practice && !live.is_playing && boards?.length === 1) {
        void connectBoard(boards[0], true);
        return;
      }
    }
    if (waitForInput && (midi.saved_input || ports?.length || portError)) {
      setWaitForInput(false);
      if (!midi.saved_input && ports?.length === 1 && !portError) void connectInput(ports[0], true);
    }
  }, [open, busy, practice, live.is_playing, waitForBoard, waitForInput, boards, ports, midi.saved_input, portError, scanError]);

  const leave = (tab?: SettingsTabId) => {
    if (busy) return;
    onClose(tab);
    if (firstSetup.current && localBooth) {
      firstSetup.current = false;
      void api.finishSetup().catch(() => onNotify("Couldn’t save setup. It may open again next time.", "error"));
    }
  };

  const inputs = [...new Set(ports)].filter(name => name !== midi.saved_input);
  return <>
    {warning && (
      <div className="connection-warning">
        <span role="status">{warning}</span>
        <button className="btn btn-sm" onClick={onOpen}>
          {offline && boards?.length ? "View found gear" : "Check connections"}
        </button>
      </div>
    )}
    {open && (
      <dialog ref={dialog} className="gear-dialog" aria-labelledby="gear-title"
        onCancel={event => { event.preventDefault(); leave(); }}>
        <div className="gear-body">
          <div className="gear-row">
            <Brand />
            <button className="btn btn-sm" disabled={!!busy || (canScan && scanning)}
              onClick={() => { setAttempt(n => n + 1); setConnectError(""); }}>
              {canScan && scanning ? "Searching…" : "Search again"}
            </button>
          </div>
          <h2 id="gear-title">{warning ? "Check connections" : "Connect your gear"}</h2>
          <p>{warning || "Choose the equipment you want to control, or practice without a desk."}</p>

          <section aria-label="Soundboard">
            <div className="gear-row">
              <h3>Soundboard</h3>
              <button className="gear-link" disabled={!!busy} onClick={() => leave("console")}>
                {canScan ? "Enter IP manually" : "Console settings"}
              </button>
            </div>
            {offline && <p className="gear-error">{live.backend_error || "Check desk power and the network cable."}</p>}
            {!canScan && <p className="gear-ready" role="status">Connected · {live.backend.toUpperCase()} · {state.console?.host}</p>}
            {canScan && (scanError ? <p className="gear-error">{scanError}</p> :
              boards === null ? <p>Looking for network mixers and local Ableton Live…</p> :
              boards.length === 0 ? <p>No board found yet. Check power and join the mixer’s network. Allow local network access if prompted.</p> :
              boards.map(board => {
                const id = board.host + ":" + board.port;
                return <div className="gear-row device-row" key={id}>
                  <div><strong>{board.label}</strong><p>{board.detail} · {id}</p></div>
                  <button className="btn btn-primary" disabled={!!busy} aria-label={`Connect ${board.label} at ${id}`}
                    onClick={() => void connectBoard(board)}>
                    {busy === id ? "Checking…" : "Connect"}
                  </button>
                </div>;
              }))}
            {canScan && <p className="gear-note">Search covers X32/M32, X-Air, WING and local NaveMixLink.</p>}
            {localBooth && practice && !live.is_playing && !boards?.length && !scanError &&
              <label className="gear-auto">
                <input type="checkbox" checked={waitForBoard} onChange={e => setWaitForBoard(e.target.checked)} />
                Connect automatically if one mixer is found
              </label>}
          </section>

          <section aria-label="MIDI controller">
            <div className="gear-row">
              <h3>MIDI controller</h3>
              <button className="gear-link" disabled={!!busy} onClick={() => leave("midi")}>MIDI settings</button>
            </div>
            {midi.connected_input && <p className="gear-ready" role="status">Input connected · {midi.connected_input}</p>}
            {midi.connected_output && <p className="gear-ready">Output connected · {midi.connected_output}</p>}
            {midi.input_error && <p className="gear-error">Input · {midi.input_error}</p>}
            {midi.output_error && <p className="gear-error">Output · {midi.output_error}</p>}
            {!midi.connected_input && (portError ? <p className="gear-error">{portError}</p> :
              ports === null ? <p>Checking MIDI inputs…</p> :
              !inputs.length && !midi.saved_input ? <p>Plug a controller into the booth computer to see it here.</p> :
              inputs.map(name => {
                const duplicate = ports.indexOf(name) !== ports.lastIndexOf(name);
                return <div className="gear-row device-row" key={name}>
                  <div><strong>{name}</strong>{duplicate && <p>Duplicate port name. Unplug the extra device.</p>}</div>
                  <button className="btn" disabled={!!busy || duplicate} aria-label={`Connect MIDI input ${name}`}
                    onClick={() => void connectInput(name)}>
                    {busy === name ? "Opening…" : midi.saved_input ? "Use instead" : "Connect"}
                  </button>
                </div>;
              }))}
            {localBooth && !midi.saved_input && !ports?.length && !portError &&
              <label className="gear-auto">
                <input type="checkbox" checked={waitForInput} onChange={e => setWaitForInput(e.target.checked)} />
                Connect automatically if one input is found
              </label>}
            {(midi.connected_input || inputs.length > 0) && <p className="gear-note">Input uses your current mappings. Set up a profile, MIDI Learn or motor feedback in MIDI settings.</p>}
          </section>
          {(waitForBoard || waitForInput) && <p className="gear-note gear-wait" role="status">Keep this window open. If several devices appear, you’ll choose which to connect.</p>}
          {connectError && <p role="alert" className="gear-error">{connectError}</p>}
        </div>
        <footer className="gear-row">
          <button className="gear-link" disabled={!!busy} onClick={() => leave("audio")}>Set up audio inputs</button>
          <button className="btn btn-primary" disabled={!!busy} onClick={() => leave()}>
            {practice ? "Use Practice Rig" : "Open mixer"}
          </button>
        </footer>
      </dialog>
    )}
  </>;
}
