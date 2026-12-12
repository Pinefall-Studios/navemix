import { useCallback, useEffect, useState } from "react";
import { api } from "./api";
import { ChatPane } from "./components/ChatPane";
import { CheckpointsDialog } from "./components/CheckpointsDialog";
import { HeaderBar } from "./components/HeaderBar";
import { HelpDialog } from "./components/HelpDialog";
import { ImportDialog } from "./components/ImportDialog";
import { MixerView } from "./components/MixerView";
import { RoomView } from "./components/RoomView";
import { SongsView } from "./components/SongsView";
import type { AppStatePayload, LiveMetersFrame, MeterReading } from "./types";

type TabId = "mixer" | "songs" | "room";
type MobileView = "chat" | TabId;

const ZERO_METER: MeterReading = { peak: 0, average: 0, clipping: false };

export function App() {
  const [state, setState] = useState<AppStatePayload | null>(null);
  const [meters, setMeters] = useState<LiveMetersFrame | null>(null);
  const [tab, setTab] = useState<TabId>("mixer");
  const [mobileView, setMobileView] = useState<MobileView>("chat");
  const [sending, setSending] = useState(false);
  const [streamText, setStreamText] = useState("");
  const [streamThink, setStreamThink] = useState("");
  const [streamTool, setStreamTool] = useState("");
  const [showImport, setShowImport] = useState(false);
  const [showCheckpoints, setShowCheckpoints] = useState(false);
  const [showHelp, setShowHelp] = useState(false);
  const [toast, setToast] = useState<{ text: string; kind: "info" | "error" } | null>(null);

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
      setState(next);
    } catch (e) {
      notify((e as Error).message, "error");
    }
  }, [notify]);

  useEffect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), 2500);
    return () => clearInterval(timer);
  }, [refresh]);

  useEffect(() => {
    const es = new EventSource("/api/events");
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
        } else if (msg.type === "crew") {
          void refresh();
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
  }, [refresh]);

  useEffect(() => {
    const es = new EventSource("/api/meters");
    es.onmessage = (ev) => {
      try {
        const frame = JSON.parse(ev.data) as LiveMetersFrame;
        if (frame.fresh) setMeters(frame);
      } catch {
        // ignore
      }
    };
    return () => es.close();
  }, []);

  const runLiveCmd = async (cmd: string, args: Record<string, unknown> = {}) => {
    try {
      const res = await api.liveCmd(cmd, args);
      setState(res.state);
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

  if (!state) {
    return (
      <div style={{ height: "100vh", display: "grid", placeItems: "center", color: "var(--ink-secondary)" }}>
        Opening HolySound Console…
      </div>
    );
  }

  const pendingCount = state.proposal_order.filter((id) => state.proposals[id]?.status === "pending").length;
  const masterMeter = meters?.master ?? state.live.master.meter ?? ZERO_METER;

  return (
    <div className="app-shell">
      <HeaderBar
        state={state}
        masterMeter={masterMeter}
        onPlayToggle={() => runLiveCmd(state.live.is_playing ? "stop" : "play")}
        onTempoChange={(bpm) => runLiveCmd("set_tempo", { bpm })}
        onUndo={() => runLiveCmd("undo")}
        onOpenHelp={() => setShowHelp(true)}
      />

      <main className="workspace-grid" data-mobile-view={mobileView}>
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
          onReset={async () => {
            const next = await api.resetChat();
            setState(next);
          }}
        />

        <section className="session-pane">
          <div className="tab-bar">
            <div className="tab-list">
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

          {tab === "mixer" && (
            <MixerView
              state={state}
              meters={meters}
              onCmd={runLiveCmd}
              onPickSongMix={async (song) => setState(await api.songMix({ op: "pick", song }))}
              onMoveFolder={async (track, folder) => setState(await api.moveFolder(track, folder))}
              onSetTrackKey={async (track, follows) => setState(await api.setTrackKey(track, follows))}
              onOpenCheckpoints={() => setShowCheckpoints(true)}
            />
          )}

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
