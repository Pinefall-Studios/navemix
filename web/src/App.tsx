import { useCallback, useEffect, useState } from "react";
import { Brand } from "./components/Brand";
import { ApiError, api, boothPin, saveBoothPin } from "./api";
import { syncActiveBrowserCaptures } from "./audioBrowser";
import { ChatPane } from "./components/ChatPane";
import { CheckpointsDialog } from "./components/CheckpointsDialog";
import { HeaderBar } from "./components/HeaderBar";
import { HelpDialog } from "./components/HelpDialog";
import { ImportDialog } from "./components/ImportDialog";
import { MixerView } from "./components/MixerView";
import { RoomView } from "./components/RoomView";
import { SettingsDialog } from "./components/SettingsDialog";
import { SongsView } from "./components/SongsView";
import type {
  AppStatePayload,
  LiveMetersFrame,
  MeterReading,
  MidiActivityEvent,
  SettingsTabId,
} from "./types";

type TabId = "mixer" | "songs" | "room";
type MobileView = "chat" | TabId;

const ZERO_METER: MeterReading = { peak: 0, average: 0, clipping: false };

export function App() {
  const [state, setState] = useState<AppStatePayload | null>(null);
  const [meters, setMeters] = useState<LiveMetersFrame | null>(null);
  const [tab, setTab] = useState<TabId>("mixer");
  const [wideBoard, setWideBoard] = useState(false);
  const [mobileView, setMobileView] = useState<MobileView>("chat");
  const [sending, setSending] = useState(false);
  const [streamText, setStreamText] = useState("");
  const [streamThink, setStreamThink] = useState("");
  const [streamTool, setStreamTool] = useState("");
  const [showImport, setShowImport] = useState(false);
  const [showCheckpoints, setShowCheckpoints] = useState(false);
  const [showHelp, setShowHelp] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTabId | null>(null);
  const [midiPulse, setMidiPulse] = useState(false);
  const [liveMidiEvent, setLiveMidiEvent] = useState<MidiActivityEvent | null>(null);
  const [pinRequired, setPinRequired] = useState(false);
  const [pinInput, setPinInput] = useState("");
  const [toast, setToast] = useState<{ text: string; kind: "info" | "error" } | null>(null);

  useEffect(() => {
    const onMenu = (event: Event) => {
      const action = (event as CustomEvent<string>).detail;
      if (document.querySelector(".modal-backdrop") || document.querySelector(".booth-login")) return;
      switch (action) {
        case "board":
        case "songs":
        case "room": {
          const target = action === "board" ? "mixer" : action;
          setTab(target);
          setMobileView(target);
          break;
        }
        case "settings": setSettingsTab("console"); break;
        case "audio": setSettingsTab("audio"); break;
        case "snapshots": setShowCheckpoints(true); break;
        case "guide": setShowHelp(true); break;
      }
    };
    window.addEventListener("navemix-menu", onMenu);
    return () => window.removeEventListener("navemix-menu", onMenu);
  }, []);

  const notify = useCallback((text: string, kind: "info" | "error" = "info") => {
    setToast({ text, kind });
  }, []);

  useEffect(() => {
    if (!toast) return;
    const t = setTimeout(() => setToast(null), 4000);
    return () => clearTimeout(t);
  }, [toast]);

  const refresh = useCallback(async () => {
    try {
      const next = await api.getState();
      setPinRequired(false);
      setState(next);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) {
        setPinRequired(true);
        return;
      }
      notify((e as Error).message, "error");
    }
  }, [notify]);

  useEffect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), 2500);
    return () => clearInterval(timer);
  }, [refresh]);

  useEffect(() => {
    const valid = new Set(
      (state?.audio_inputs?.sources ?? [])
        .filter((s) => s.kind === "browser_input" && s.enabled)
        .map((s) => s.id),
    );
    syncActiveBrowserCaptures(valid);
  }, [state?.audio_inputs?.sources]);

  useEffect(() => {
    const pin = boothPin();
    const qs = pin ? `?pin=${encodeURIComponent(pin)}` : "";
    const es = new EventSource(`/api/events${qs}`);
    es.onmessage = (ev) => {
      try {
        const msg = JSON.parse(ev.data);
        if (msg.type === "start") {
          setStreamText("");
          setStreamThink("");
          setStreamTool("");
        } else if (msg.type === "text") {
          setStreamText((prev) => prev + String(msg.data ?? ""));
        } else if (msg.type === "thinking") {
          setStreamThink((prev) => prev + String(msg.data ?? ""));
        } else if (msg.type === "tool") {
          setStreamTool(String(msg.data ?? ""));
        } else if (msg.type === "crew" || msg.type === "sync") {
          void refresh();
        } else if (msg.type === "midi") {
          setLiveMidiEvent(msg.data as MidiActivityEvent);
          setMidiPulse(true);
          window.setTimeout(() => setMidiPulse(false), 320);
        } else if (msg.type === "midi_learned") {
          setLiveMidiEvent({
            direction: "in",
            channel: msg.data?.channel ?? 1,
            kind: msg.data?.kind ?? "cc",
            number: msg.data?.number ?? 0,
            value: 127,
            summary: `Learned ${msg.data?.label ?? "MIDI control"}`,
            ts: new Date().toISOString(),
          });
          notify(`MIDI Learned: ${msg.data?.label ?? "Control bound"}!`);
        } else if (msg.type === "end") {
          setStreamText("");
          setStreamThink("");
          setStreamTool("");
          void refresh();
        }
      } catch {
        // ignore malformed chunk
      }
    };
    return () => es.close();
  }, [refresh, notify, pinRequired]);

  useEffect(() => {
    const pin = boothPin();
    const qs = pin ? `?pin=${encodeURIComponent(pin)}` : "";
    const es = new EventSource(`/api/meters${qs}`);
    es.onmessage = (ev) => {
      try {
        const frame = JSON.parse(ev.data) as LiveMetersFrame;
        if (frame.fresh) setMeters(frame);
      } catch {
        // ignore
      }
    };
    return () => es.close();
  }, [pinRequired]);

  const runLiveCmd = async (cmd: string, args: Record<string, unknown> = {}) => {
    try {
      const res = await api.liveCmd(cmd, args);
      if (res.state) setState(res.state);
    } catch (e) {
      notify((e as Error).message, "error");
    }
  };

  const handleChat = async (message: string) => {
    setSending(true);
    try {
      const next = await api.chat(message);
      setState(next);
    } catch (e) {
      notify((e as Error).message, "error");
    } finally {
      setSending(false);
    }
  };

  const handleApply = async (id: string) => {
    try {
      const next = await api.applyProposal(id);
      setState(next);
      notify("Applied changes to your sound board.");
    } catch (e) {
      notify((e as Error).message, "error");
    }
  };

  const handleDismiss = async (id: string) => {
    try {
      const next = await api.dismissProposal(id);
      setState(next);
    } catch (e) {
      notify((e as Error).message, "error");
    }
  };

  const handleAutoFix = async (goal: string) => {
    setSending(true);
    try {
      const res = await api.runExpert(goal);
      setState(res);
      notify(`Auto-Fix applied ${res.expert.applied} improvements. Before & After snapshots saved.`);
    } catch (e) {
      notify((e as Error).message, "error");
    } finally {
      setSending(false);
    }
  };

  const handleImport = async (folderPath: string, note: string) => {
    setShowImport(false);
    setSending(true);
    try {
      const res = await api.importFolder(folderPath, note);
      setState(res.state);
      notify("Scanned your stems — review the Change Slip and press Apply.");
    } catch (e) {
      notify((e as Error).message, "error");
    } finally {
      setSending(false);
    }
  };

  if (pinRequired) {
    return (
      <main className="connection-screen">
        <form
          className="modal-card booth-login"
          onSubmit={(e) => {
            e.preventDefault();
            saveBoothPin(pinInput.trim());
            void refresh();
          }}
        >
          <Brand />
          <label htmlFor="booth-pin">Enter the sound booth PIN</label>
          <p className="muted-copy">Ask the booth operator for the current code.</p>
          <input
            id="booth-pin"
            type="password"
            inputMode="numeric"
            className="text-input mono"
            placeholder="Booth PIN"
            value={pinInput}
            onChange={(e) => setPinInput(e.target.value)}
            autoFocus
          />
          <button type="submit" className="btn btn-primary">
            Unlock Console
          </button>
        </form>
      </main>
    );
  }

  if (!state) {
    return (
      <main className="connection-screen" role="status">
        <Brand />
        <p className="muted-copy">{toast?.text || "Opening the console…"}</p>
      </main>
    );
  }

  const pendingCount = state.proposal_order.filter((id) => state.proposals[id]?.status === "pending").length;
  const masterMeter = meters?.master ?? state.live.master.meter ?? ZERO_METER;

  return (
    <div className="app-shell">
      <HeaderBar
        state={state}
        masterMeter={masterMeter}
        audioInputMeters={meters?.audio_inputs}
        midiPulse={midiPulse}
        onPlayToggle={() => runLiveCmd(state.live.is_playing ? "stop" : "play")}
        onTempoChange={(bpm) => runLiveCmd("set_tempo", { bpm })}
        onUndo={() => runLiveCmd("undo")}
        onOpenSettings={(initial) => setSettingsTab(initial)}
        onOpenHelp={() => setShowHelp(true)}
      />

      <main className={wideBoard && tab === "mixer" ? "workspace-grid wide-board" : "workspace-grid"} data-mobile-view={mobileView}>
        <ChatPane
          state={state}
          streamingText={streamText}
          streamingThinking={streamThink}
          streamingTool={streamTool}
          sending={sending}
          onSend={handleChat}
          onApply={handleApply}
          onDismiss={handleDismiss}
          onAutoFix={handleAutoFix}
          onOpenImport={() => setShowImport(true)}
          onOpenAISettings={() => setSettingsTab("ai")}
          onReset={async () => {
            const next = await api.resetChat();
            setState(next);
          }}
        />

        <section className="session-pane">
          <div className="tab-bar">
            <div className="tab-list">
              {tab === "mixer" && (
                <button type="button" className="board-width" aria-expanded={!wideBoard}
                  aria-label={wideBoard ? "Show assistant" : "Hide assistant"}
                  title={wideBoard ? "Show assistant" : "Hide assistant for a wider board"}
                  onClick={() => setWideBoard(!wideBoard)}>
                  <svg width="18" height="18" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
                    <rect x="1.5" y="3" width="17" height="14" rx="2"/>
                    <path d="M7 3v14"/>
                    {!wideBoard && <path d="M4.3 5v10" strokeWidth="3"/>}
                  </svg>
                </button>
              )}
              {(
                [
                  ["mixer", "Sound Board"],
                  ["songs", `Songs (${state.live.scenes.length})`],
                  ["room", "Room"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  className={`tab-btn ${tab === id ? "active" : ""}`}
                  onClick={() => setTab(id)}
                >
                  {label}
                </button>
              ))}
            </div>
            <span className="mono" style={{ fontSize: 12, color: "var(--ink-muted)" }}>
              {state.live.scenes.find((s) => s.is_playing)?.name ?? "Stopped"}
            </span>
          </div>

          <MixerView
            hidden={tab !== "mixer"}
            key={state.live.backend}
            state={state}
            meters={meters}
            onCmd={runLiveCmd}
            onPickSongMix={async (song) => setState(await api.songMix({ op: "pick", song }))}
            onMoveFolder={async (track, folder) => setState(await api.moveFolder(track, folder))}
            onSetTrackKey={async (track, follows) => setState(await api.setTrackKey(track, follows))}
            onOpenCheckpoints={() => setShowCheckpoints(true)}
            onOpenAudioSettings={() => setSettingsTab("audio")}
          />

          {tab === "songs" && (
            <SongsView
              state={state}
              onCmd={runLiveCmd}
              onOpenSongMix={async (songName) => {
                setState(await api.songMix({ op: "pick", song: songName }));
                setTab("mixer");
                setMobileView("mixer");
              }}
            />
          )}

          {tab === "room" && (
            <RoomView
              state={state}
              onAddFact={async (text) => setState(await api.updateRoom({ add: [text] }))}
              onRemoveFact={async (id) => setState(await api.updateRoom({ remove: [id] }))}
            />
          )}
        </section>
      </main>

      <nav className="mobile-nav">
        <button
          type="button"
          className={mobileView === "chat" ? "active" : ""}
          onClick={() => setMobileView("chat")}
        >
          Ask {pendingCount > 0 ? `(${pendingCount})` : ""}
        </button>
        {(
          [
            ["mixer", "Board"],
            ["songs", "Songs"],
            ["room", "Room"],
          ] as [TabId, string][]
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            className={mobileView === id ? "active" : ""}
            onClick={() => {
              setTab(id);
              setMobileView(id);
            }}
          >
            {label}
          </button>
        ))}
      </nav>

      {showImport && <ImportDialog onClose={() => setShowImport(false)} onImport={handleImport} />}

      {showHelp && <HelpDialog onClose={() => setShowHelp(false)} />}

      {settingsTab && (
        <SettingsDialog
          initialTab={settingsTab}
          appState={state}
          audioInputMeters={meters?.audio_inputs}
          liveMidiEvent={liveMidiEvent}
          onClose={() => setSettingsTab(null)}
          onStateUpdated={(next) => setState(next)}
          onNotify={notify}
        />
      )}

      {showCheckpoints && (
        <CheckpointsDialog
          state={state}
          onSave={async (song, label) => {
            setState(await api.songMix({ op: "checkpoint", song, label }));
            notify(`Saved snapshot "${label}".`);
          }}
          onRestore={async (song, cpId) => {
            setState(await api.songMix({ op: "restore", song, checkpoint_id: cpId }));
            setShowCheckpoints(false);
            notify("Snapshot restored.");
          }}
          onDelete={async (song, cpId) => {
            setState(await api.songMix({ op: "delete", song, checkpoint_id: cpId }));
          }}
          onClose={() => setShowCheckpoints(false)}
        />
      )}

      {toast && <div className={`toast-bar ${toast.kind}`}>{toast.text}</div>}
    </div>
  );
}
