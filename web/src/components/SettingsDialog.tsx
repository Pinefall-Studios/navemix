import { useCallback, useEffect, useRef, useState } from "react";
import { consoleTarget } from "../connections";
import { api, saveBoothPin } from "../api";
import type {
  AIAccountsPayload,
  AIProviderEntry,
  AppStatePayload,
  AudioInputMeterReading,
  ConsoleConfigPayload,
  ConsoleProbeResult,
  DiscoveredConsole,
  MidiActivityEvent,
  MidiStatusPayload,
  MidiTargetAction,
  NetworkInfoPayload,
  SettingsTabId,
} from "../types";
import { AudioInputsTab } from "./AudioInputsTab";

interface Props {
  initialTab: SettingsTabId;
  appState: AppStatePayload;
  audioInputMeters?: AudioInputMeterReading[];
  liveMidiEvent: MidiActivityEvent | null;
  onClose: () => void;
  onStateUpdated: (next: AppStatePayload) => void;
  onNotify: (msg: string, kind?: "info" | "error") => void;
}

type Ecosystem = "claude" | "chatgpt" | "google";

const ECO_META: Record<
  Ecosystem,
  { title: string; cliBadge: string; planHint: string; subId: string; apiId: string }
> = {
  claude: {
    title: "Claude",
    cliBadge: "claude CLI",
    planHint: "Claude Pro, Max, or Team via official Claude Code CLI — or API key",
    subId: "claude-subscription",
    apiId: "anthropic",
  },
  chatgpt: {
    title: "ChatGPT",
    cliBadge: "codex CLI",
    planHint: "ChatGPT Plus, Pro, or Team via official OpenAI Codex CLI — or API key",
    subId: "chatgpt-subscription",
    apiId: "openai",
  },
  google: {
    title: "Google",
    cliBadge: "agy CLI",
    planHint: "Google account via official Antigravity CLI (`agy`) — or AI Studio API key",
    subId: "antigravity-cli",
    apiId: "gemini",
  },
};

const MIDI_ACTION_LABELS: Record<MidiTargetAction, string> = {
  set_volume: "Track Fader",
  set_mute: "Track Mute",
  set_solo: "Track Solo",
  set_pan: "Track Pan",
  fire_scene: "Recall Song / Scene",
  next_song: "Next Song",
  play_stop: "Play / Stop",
};

export function SettingsDialog({
  initialTab,
  appState,
  audioInputMeters,
  liveMidiEvent,
  onClose,
  onStateUpdated,
  onNotify,
}: Props) {
  const [tab, setTab] = useState<SettingsTabId>(initialTab);

  // --- Tab 1: AI Accounts state ---
  const [aiData, setAiData] = useState<AIAccountsPayload | null>(null);
  const [aiLoading, setAiLoading] = useState(true);
  const [aiBusyId, setAiBusyId] = useState<string | null>(null);
  const [aiTesting, setAiTesting] = useState(false);
  const [aiTestResult, setAiTestResult] = useState<string | null>(null);
  const [loginBanner, setLoginBanner] = useState<{ providerId: string; message: string; command: string } | null>(null);
  const [ecoMode, setEcoMode] = useState<Record<Ecosystem, "subscription" | "api">>({
    claude: "subscription",
    chatgpt: "subscription",
    google: "subscription",
  });
  const [selectedModel, setSelectedModel] = useState<Record<string, string>>({});
  const [keyDrafts, setKeyDrafts] = useState<Record<string, string>>({});
  const loginPollRef = useRef<number | null>(null);

  // --- Tab 2: Console & Network Discovery state ---
  const [consoleData, setConsoleData] = useState<ConsoleConfigPayload | null>(null);
  const [draftBackend, setDraftBackend] = useState<string>("simulated");
  const [draftHost, setDraftHost] = useState<string>("127.0.0.1");
  const [draftPort, setDraftPort] = useState<number>(0);
  const [draftChannels, setDraftChannels] = useState<number>(16);
  const [consoleError, setConsoleError] = useState("");
  const [consoleSaving, setConsoleSaving] = useState(false);
  const [consoleProbing, setConsoleProbing] = useState(false);
  const [probeResult, setProbeResult] = useState<ConsoleProbeResult | null>(null);
  const [scanning, setScanning] = useState(false);
  const [discovered, setDiscovered] = useState<DiscoveredConsole[] | null>(null);

  // --- Tab 3: MIDI Controller state ---
  const [midiData, setMidiData] = useState<MidiStatusPayload | null>(null);
  const [midiBusy, setMidiBusy] = useState(false);
  const [learnAction, setLearnAction] = useState<MidiTargetAction>("set_volume");
  const [learnTrackIdx, setLearnTrackIdx] = useState<number>(0);
  const [learnSceneIdx, setLearnSceneIdx] = useState<number>(0);

  // --- Tab 4: Church Wi-Fi / LAN state ---
  const [netData, setNetData] = useState<NetworkInfoPayload | null>(null);
  const [pinDraft, setPinDraft] = useState<string>("");
  const [netBusy, setNetBusy] = useState(false);

  const copyText = (txt: string, label: string) => {
    void navigator.clipboard?.writeText(txt);
    onNotify(`Copied ${label} to clipboard.`);
  };

  // --- Loaders ---
  const loadAI = useCallback(async (refresh = false) => {
    setAiLoading(true);
    try {
      const res = await api.getAIAccounts(refresh);
      setAiData(res);
      const nextModels: Record<string, string> = {};
      for (const p of res.providers) {
        nextModels[p.id] =
          res.active.provider === p.id && res.configured_model ? res.configured_model : p.default_model;
      }
      setSelectedModel((prev) => ({ ...nextModels, ...prev }));
      if (res.active.provider === "anthropic") setEcoMode((m) => ({ ...m, claude: "api" }));
      if (res.active.provider === "openai") setEcoMode((m) => ({ ...m, chatgpt: "api" }));
      if (res.active.provider === "gemini") setEcoMode((m) => ({ ...m, google: "api" }));
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setAiLoading(false);
    }
  }, [onNotify]);

  const practiceSize = appState.live.backend === "simulated" ? Math.max(10, Math.min(512, appState.live.tracks.length)) : 10;
  const practiceSizes = Array.from(new Set([10, 16, 32, 64, 128, 256, 512, practiceSize])).sort((a, b) => a - b);
  const loadConsole = useCallback(async () => {
    try {
      const res = await api.getConsoleConfig();
      setConsoleData(res);
      const activeId = res.config.backend && res.config.backend !== "auto" ? res.config.backend : res.active_backend;
      const meta = res.catalog.find((c) => c.id === activeId);
      setDraftBackend(activeId);
      setDraftHost(res.config.host || meta?.default_host || "127.0.0.1");
      setDraftPort(res.config.port || meta?.default_port || 0);
      setDraftChannels(activeId === "simulated" ? practiceSize : res.config.channels || meta?.default_channels || 16);
    } catch (e) {
      onNotify((e as Error).message, "error");
    }
  }, [onNotify, practiceSize]);

  const loadMidi = useCallback(async () => {
    try {
      const res = await api.getMidiStatus();
      setMidiData(res);
    } catch (e) {
      onNotify((e as Error).message, "error");
    }
  }, [onNotify]);

  const loadNetwork = useCallback(async () => {
    try {
      const res = await api.getNetworkInfo();
      setNetData(res);
      setPinDraft(res.pin || "");
    } catch (e) {
      onNotify((e as Error).message, "error");
    }
  }, [onNotify]);

  useEffect(() => {
    void loadAI(false);
    void loadConsole();
    void loadMidi();
    void loadNetwork();
    return () => {
      if (loginPollRef.current) window.clearInterval(loginPollRef.current);
    };
  }, [loadAI, loadConsole, loadMidi, loadNetwork]);

  // Keep hot-plug and saved-port recovery visible even when no controller sends data.
  useEffect(() => {
    if (tab !== "midi" || midiBusy) return;
    const timer = window.setInterval(() => void loadMidi(), 2500);
    return () => window.clearInterval(timer);
  }, [tab, loadMidi, midiBusy]);

  useEffect(() => {
    setProbeResult(null);
    setConsoleError("");
  }, [draftHost, draftPort, draftBackend]);

  // Refresh MIDI status immediately when SSE delivers a live MIDI event
  useEffect(() => {
    if (liveMidiEvent && tab === "midi") {
      void loadMidi();
    }
  }, [liveMidiEvent, tab, loadMidi]);

  // Escape key closes modal
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  // --- AI Handlers ---
  const byId = (id: string): AIProviderEntry | undefined => aiData?.providers.find((p) => p.id === id);

  const activateProvider = async (entry: AIProviderEntry) => {
    setAiBusyId(entry.id);
    setAiTestResult(null);
    try {
      const model = selectedModel[entry.id] ?? entry.default_model;
      const apiKeys: Record<string, string | null> = {};
      if (entry.env_var && keyDrafts[entry.env_var]?.trim()) {
        apiKeys[entry.env_var] = keyDrafts[entry.env_var].trim();
      }
      const res = await api.updateAIConfig({
        provider: entry.id,
        model,
        api_keys: Object.keys(apiKeys).length ? apiKeys : undefined,
      });
      setAiData(res.accounts);
      onStateUpdated(res.state);
      if (entry.env_var) {
        setKeyDrafts((d) => ({ ...d, [entry.env_var!]: "" }));
      }
      onNotify(`Switched AI to ${entry.label}.`);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setAiBusyId(null);
    }
  };

  const clearApiKey = async (envVar: string) => {
    setAiBusyId(envVar);
    try {
      const res = await api.updateAIConfig({ api_keys: { [envVar]: null } });
      setAiData(res.accounts);
      onStateUpdated(res.state);
      onNotify("Removed saved API key.");
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setAiBusyId(null);
    }
  };

  const startSignIn = async (providerId: string) => {
    setAiBusyId(providerId);
    setLoginBanner(null);
    if (loginPollRef.current) {
      window.clearInterval(loginPollRef.current);
      loginPollRef.current = null;
    }
    try {
      const res = await api.launchAILogin(providerId);
      setLoginBanner({ providerId, message: res.message, command: res.command });

      // Fluid auto-polling: detect OAuth completion automatically without manual refresh!
      let attempts = 0;
      loginPollRef.current = window.setInterval(async () => {
        attempts += 1;
        if (attempts > 36) {
          if (loginPollRef.current) window.clearInterval(loginPollRef.current);
          return;
        }
        try {
          const fresh = await api.getAIAccounts(true);
          setAiData(fresh);
          const target = fresh.providers.find((p) => p.id === providerId);
          if (target?.status.logged_in) {
            if (loginPollRef.current) window.clearInterval(loginPollRef.current);
            loginPollRef.current = null;
            setLoginBanner(null);
            const activated = await api.updateAIConfig({
              provider: target.id,
              model: selectedModel[target.id] ?? target.default_model,
            });
            setAiData(activated.accounts);
            onStateUpdated(activated.state);
            onNotify(`Signed in and activated ${target.label}!`);
          }
        } catch {
          // keep polling quietly
        }
      }, 2500);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setAiBusyId(null);
    }
  };

  const handleSignOut = async (providerId: string, label: string) => {
    setAiBusyId(providerId);
    try {
      const res = await api.logoutAI(providerId);
      setAiData(res.accounts);
      onStateUpdated(res.state);
      onNotify(`Signed out of ${label}.`);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setAiBusyId(null);
    }
  };

  const runAITest = async () => {
    setAiTesting(true);
    setAiTestResult(null);
    try {
      const res = await api.testAIConnection();
      setAiTestResult(`Connected (${res.elapsed_ms} ms · ${res.model}): "${res.reply}"`);
    } catch (e) {
      setAiTestResult(`Error: ${(e as Error).message}`);
    } finally {
      setAiTesting(false);
    }
  };

  // --- Console Handlers ---
  const pickConsoleType = (id: string) => {
    setDraftBackend(id);
    setProbeResult(null);
    const meta = consoleData?.catalog.find((c) => c.id === id);
    if (meta) {
      setDraftHost(meta.default_host);
      setDraftPort(meta.default_port);
      setDraftChannels(meta.default_channels);
    }
  };

  const handleProbeConsole = async () => {
    setConsoleProbing(true);
    setProbeResult(null);
    try {
      const res = await api.testConsoleConnection({
        backend: draftBackend,
        host: draftHost.trim() || "127.0.0.1",
        port: draftPort,
      });
      setProbeResult(res);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setConsoleProbing(false);
    }
  };

  const handleSaveConsole = async (device?: DiscoveredConsole) => {
    const target = device ? consoleTarget(device, appState.console) : {
      backend: draftBackend,
      host: draftHost.trim() || "127.0.0.1",
      port: draftPort,
      channels: draftChannels,
    };
    setConsoleSaving(true);
    setConsoleError("");
    setProbeResult(null);
    try {
      const res = await api.updateConsoleConfig(target);
      setConsoleData(res.console);
      setDraftBackend(target.backend);
      setDraftHost(target.host);
      setDraftPort(target.port);
      setDraftChannels(target.channels);
      setDiscovered(null);
      onStateUpdated(res.state);
      onNotify(`Sound console switched to ${res.console.catalog.find(c => c.id === target.backend)?.label ?? target.backend}.`);
    } catch (e) {
      setConsoleError((e as Error).message);
    } finally {
      setConsoleSaving(false);
    }
  };

  const handleScanConsoles = async () => {
    setScanning(true);
    try {
      const res = await api.scanNetworkConsoles();
      setDiscovered(res.discovered);
      if (res.discovered.length === 0) {
        onNotify("No consoles replied to broadcast scan — enter your console's IP directly below.");
      } else {
        onNotify(`Found ${res.discovered.length} console(s) on your church network!`);
      }
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setScanning(false);
    }
  };

  // --- MIDI Handlers ---
  const saveMidiUpdate = async (patch: Parameters<typeof api.updateMidiConfig>[0], toastMsg?: string) => {
    setMidiBusy(true);
    try {
      const res = await api.updateMidiConfig(patch);
      setMidiData(res.midi);
      onStateUpdated(res.state);
      if (patch.input_port && res.midi.input_error) onNotify(res.midi.input_error, "error");
      else if (patch.output_port && res.midi.output_error) onNotify(res.midi.output_error, "error");
      else if (toastMsg) onNotify(toastMsg);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setMidiBusy(false);
    }
  };

  const startMidiLearn = async () => {
    const trName = appState.live.tracks[learnTrackIdx]?.name ?? `Track ${learnTrackIdx + 1}`;
    const scName = appState.live.scenes[learnSceneIdx]?.name ?? `Scene ${learnSceneIdx + 1}`;
    const needsTrack = ["set_volume", "set_mute", "set_solo", "set_pan"].includes(learnAction);
    const needsScene = learnAction === "fire_scene";
    const label = needsTrack
      ? `${trName} · ${MIDI_ACTION_LABELS[learnAction]}`
      : needsScene
        ? `Recall "${scName}"`
        : MIDI_ACTION_LABELS[learnAction];
    try {
      const res = await api.midiLearn({
        label,
        action: learnAction,
        track_index: needsTrack ? learnTrackIdx : null,
        scene_index: needsScene ? learnSceneIdx : null,
      });
      setMidiData(res);
    } catch (e) {
      onNotify((e as Error).message, "error");
    }
  };

  const cancelMidiLearn = async () => {
    try {
      setMidiData(await api.midiLearn({ cancel: true }));
    } catch (e) {
      onNotify((e as Error).message, "error");
    }
  };

  const deleteMidiMapping = (id: string) => {
    if (!midiData) return;
    const next = midiData.mappings.filter((m) => m.id !== id);
    void saveMidiUpdate({ mappings: next }, "Removed MIDI mapping.");
  };

  // --- Network Handlers ---
  const updateNetwork = async (patch: Parameters<typeof api.updateNetworkConfig>[0], toastMsg?: string) => {
    setNetBusy(true);
    try {
      const res = await api.updateNetworkConfig(patch);
      setNetData(res);
      setPinDraft(res.pin || "");
      if (!res.desktop && res.pin_enabled && res.pin) {
        saveBoothPin(res.pin);
      }
      if (toastMsg) onNotify(toastMsg);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setNetBusy(false);
    }
  };

  const selectedConsoleMeta = consoleData?.catalog.find((c) => c.id === draftBackend);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card modal-settings" onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <div>
            <h3>NaveMix Settings</h3>
            <p className="muted-copy" style={{ fontSize: 12.5 }}>
              Configure AI subscriptions, your sanctuary sound console, live audio inputs, MIDI controllers, and church Wi-Fi access.
            </p>
          </div>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
            Done
          </button>
        </div>

        <div className="settings-tabs" role="tablist">
          {(
            [
              ["ai", "AI Accounts"],
              ["console", "Sound Console"],
              ["audio", "Audio Inputs"],
              ["midi", "MIDI Controller"],
              ["network", "Church Wi-Fi & iPad"],
            ] as [SettingsTabId, string][]
          ).map(([id, label]) => {
            const audioLive =
              (audioInputMeters?.some((m) => m.active) ?? false) ||
              (appState.audio_inputs?.active_count ?? 0) > 0;
            const audioClip =
              (audioInputMeters?.some((m) => m.clipping) ?? false) ||
              Boolean(appState.audio_inputs?.clipping);
            return (
              <button
                key={id}
                type="button"
                role="tab"
                aria-selected={tab === id}
                className={`settings-tab-btn ${tab === id ? "active" : ""}`}
                onClick={() => setTab(id)}
              >
                {label}
                {id === "audio" && audioLive && (
                  <span className={`lamp ${audioClip ? "red" : "green"}`} style={{ marginLeft: 6 }} />
                )}
                {id === "midi" && (midiData?.connected_input || midiData?.connected_output) && (
                  <span className="lamp green" style={{ marginLeft: 6 }} />
                )}
              </button>
            );
          })}
        </div>

        {/* ================= TAB 1: AI ACCOUNTS ================= */}
        {tab === "ai" && aiData && (
          <div className="settings-panel">
            <div className="ai-active-strip">
              <div style={{ display: "flex", alignItems: "center", gap: 9 }}>
                <span className={`lamp ${aiData.active.ready ? (aiData.active.is_demo ? "amber" : "green") : "red"}`} />
                <div>
                  <div style={{ fontSize: 13.5, fontWeight: 700 }}>
                    Active: {aiData.active.label || aiData.active.provider}
                    {aiData.active.model ? ` · ${aiData.active.model}` : ""}
                  </div>
                  {aiData.active.error && (
                    <div style={{ fontSize: 12, color: "#fca5a5" }}>{aiData.active.error}</div>
                  )}
                </div>
              </div>
              <div style={{ display: "flex", gap: 6 }}>
                <button type="button" className="btn btn-sm" disabled={aiLoading} onClick={() => void loadAI(true)}>
                  ↻ Refresh
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={aiTesting}
                  onClick={() => void runAITest()}
                >
                  {aiTesting ? "Testing…" : "Test Connection"}
                </button>
              </div>
            </div>

            {aiTestResult && (
              <div
                className="ai-notice"
                style={{
                  borderColor: aiTestResult.startsWith("Error:") ? "rgba(239,68,68,0.45)" : "rgba(34,197,94,0.45)",
                  color: aiTestResult.startsWith("Error:") ? "#fca5a5" : "#86efac",
                }}
              >
                {aiTestResult}
              </div>
            )}

            {loginBanner && (
              <div className="ai-notice" style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 10 }}>
                <div>
                  <strong>Waiting for browser sign-in…</strong> {loginBanner.message}
                </div>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => copyText(loginBanner.command, "sign-in command")}
                >
                  Copy `{loginBanner.command}`
                </button>
              </div>
            )}

            <div className="eco-grid">
              {(["claude", "chatgpt", "google"] as Ecosystem[]).map((eco) => {
                const meta = ECO_META[eco];
                const mode = ecoMode[eco];
                const subEntry = byId(meta.subId);
                const apiEntry = byId(meta.apiId);
                const entry = mode === "subscription" ? subEntry : apiEntry;
                if (!entry) return null;

                const isActive = aiData.active.provider === entry.id;
                const isReady = entry.status.logged_in;
                const isInstalled = entry.status.installed;

                return (
                  <div key={eco} className={`eco-card ${isActive ? "active" : ""}`}>
                    <div className="eco-head">
                      <div>
                        <div className="eco-title">
                          {meta.title}
                          {mode === "subscription" && <span className="cli-pill mono">{meta.cliBadge}</span>}
                        </div>
                        <div className="eco-sub">{meta.planHint}</div>
                      </div>
                      <div className="segmented">
                        <button
                          type="button"
                          className={mode === "subscription" ? "active" : ""}
                          onClick={() => setEcoMode((m) => ({ ...m, [eco]: "subscription" }))}
                        >
                          Subscription
                        </button>
                        <button
                          type="button"
                          className={mode === "api" ? "active" : ""}
                          onClick={() => setEcoMode((m) => ({ ...m, [eco]: "api" }))}
                        >
                          API Key
                        </button>
                      </div>
                    </div>

                    <div className="eco-status-line">
                      <span className={`lamp ${isReady ? "green" : isInstalled ? "amber" : ""}`} />
                      <span style={{ flex: 1 }}>{entry.status.detail}</span>
                      {mode === "subscription" && isReady && entry.logout_cmd && (
                        <button
                          type="button"
                          className="btn btn-ghost btn-sm"
                          disabled={aiBusyId === entry.id}
                          onClick={() => void handleSignOut(entry.id, entry.label)}
                        >
                          Sign out
                        </button>
                      )}
                    </div>

                    {mode === "subscription" && !isInstalled && entry.install_cmd && (
                      <div className="cmd-box mono">
                        <span>Install:</span>
                        <code style={{ flex: 1 }}>{entry.install_cmd}</code>
                        <button
                          type="button"
                          className="btn btn-ghost btn-sm"
                          onClick={() => copyText(entry.install_cmd!, "install command")}
                        >
                          Copy
                        </button>
                      </div>
                    )}

                    {mode === "api" && entry.env_var && (
                      <div style={{ display: "flex", gap: 6 }}>
                        <input
                          type="password"
                          className="text-input"
                          style={{ flex: 1, fontSize: 12.5 }}
                          placeholder={
                            entry.status.logged_in
                              ? `Replace saved key (${entry.status.hint})`
                              : `Paste ${entry.env_var}…`
                          }
                          value={keyDrafts[entry.env_var] || ""}
                          onChange={(e) => setKeyDrafts((d) => ({ ...d, [entry.env_var!]: e.target.value }))}
                        />
                        {entry.status.source === "saved" && (
                          <button
                            type="button"
                            className="btn btn-ghost btn-sm"
                            disabled={aiBusyId === entry.env_var}
                            onClick={() => void clearApiKey(entry.env_var!)}
                          >
                            Remove
                          </button>
                        )}
                      </div>
                    )}

                    <div className="eco-footer">
                      <select
                        className="select-dark"
                        style={{ flex: 1, minWidth: 155, fontSize: 12.5 }}
                        value={selectedModel[entry.id] ?? entry.default_model}
                        onChange={(e) => setSelectedModel((m) => ({ ...m, [entry.id]: e.target.value }))}
                        aria-label={`${meta.title} model`}
                      >
                        {entry.models.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.label}
                          </option>
                        ))}
                      </select>

                      {mode === "subscription" && isInstalled && !isReady && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          disabled={aiBusyId === entry.id}
                          onClick={() => void startSignIn(entry.id)}
                        >
                          Sign in in Browser
                        </button>
                      )}

                      <button
                        type="button"
                        className={`btn btn-sm ${isActive ? "btn-playing" : "btn-primary"}`}
                        disabled={
                          aiBusyId === entry.id ||
                          (mode === "subscription" && !isInstalled) ||
                          (mode === "api" && !isReady && !(entry.env_var && keyDrafts[entry.env_var]?.trim()))
                        }
                        onClick={() => void activateProvider(entry)}
                      >
                        {isActive
                          ? "✓ Active"
                          : mode === "api" && keyDrafts[entry.env_var || ""]?.trim()
                            ? "Save & Use"
                            : "Use This"}
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>

            {aiData.terms_notice && (
              <div className="terms-note">
                <strong>Official CLI &amp; Terms Compliant:</strong> {aiData.terms_notice}
              </div>
            )}

            <details className="other-providers-box">
              <summary>Other providers (Legacy Gemini CLI, Gloo AI Studio, OpenRouter, Auto-Detect, Practice AI)</summary>
              <div style={{ display: "flex", flexDirection: "column", gap: 8, marginTop: 10 }}>
                <div className="other-row">
                  <div>
                    <strong>Auto-Detect Best Available</strong>
                    <div className="muted-copy" style={{ fontSize: 12 }}>
                      Automatically selects your saved API key or signed-in Antigravity / Claude / ChatGPT CLI.
                    </div>
                  </div>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={async () => {
                      const res = await api.updateAIConfig({ provider: "auto", model: "" });
                      setAiData(res.accounts);
                      onStateUpdated(res.state);
                      onNotify("Switched to Auto-Detect.");
                    }}
                  >
                    Use Auto
                  </button>
                </div>

                {aiData.providers
                  .filter((p) => p.ecosystem === "other")
                  .map((entry) => {
                    const isActive = aiData.active.provider === entry.id;
                    return (
                      <div key={entry.id} className="other-row">
                        <div style={{ flex: 1 }}>
                          <strong>{entry.label}</strong>
                          <div className="muted-copy" style={{ fontSize: 12 }}>
                            {entry.subtitle} · {entry.status.detail}
                          </div>
                          {entry.env_var && (
                            <input
                              type="password"
                              className="text-input"
                              style={{ width: "100%", marginTop: 6, fontSize: 12 }}
                              placeholder={`Paste ${entry.env_var}…`}
                              value={keyDrafts[entry.env_var] || ""}
                              onChange={(e) => setKeyDrafts((d) => ({ ...d, [entry.env_var!]: e.target.value }))}
                            />
                          )}
                        </div>
                        <button
                          type="button"
                          className={`btn btn-sm ${isActive ? "btn-playing" : ""}`}
                          onClick={() => void activateProvider(entry)}
                        >
                          {isActive ? "✓ Active" : "Use"}
                        </button>
                      </div>
                    );
                  })}
              </div>
            </details>
          </div>
        )}

        {/* ================= TAB 2: SOUND CONSOLE ================= */}
        {tab === "console" && consoleData && (
          <div className="settings-panel">
            <div className="ai-active-strip">
              <div style={{ display: "flex", alignItems: "center", gap: 9 }}>
                <span className={`lamp ${appState.live.connected ? "green" : "red"}`} />
                <div>
                  <div style={{ fontSize: 13.5, fontWeight: 700 }}>
                    Current Console: {consoleData.catalog.find((c) => c.id === appState.live.backend)?.label ?? appState.live.backend}
                  </div>
                  <div className="muted-copy" style={{ fontSize: 12 }}>
                    {appState.live.connected
                      ? appState.live.backend === "simulated" ? "Practice only. No live desk is in use." : "Connected."
                      : appState.live.backend_error || "No response. Retrying automatically."}
                  </div>
                </div>
              </div>
              <button
                type="button"
                className="btn btn-sm"
                disabled={scanning}
                onClick={() => void handleScanConsoles()}
              >
                {scanning ? "Scanning LAN…" : "⌕ Scan Church Network"}
              </button>
            </div>

            {discovered && discovered.length > 0 && (
              <div className="discovered-box">
                <div style={{ fontSize: 12, fontWeight: 700, marginBottom: 6, color: "#86efac" }}>
                  Discovered on Church Network:
                </div>
                {discovered.map((d, i) => (
                  <div key={`${d.host}-${d.port}-${i}`} className="other-row">
                    <div>
                      <strong>{d.label}</strong> <span className="mono muted-copy">{d.host}:{d.port}</span>
                      <div className="muted-copy" style={{ fontSize: 12 }}>{d.detail}</div>
                    </div>
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      disabled={consoleSaving}
                      onClick={() => void handleSaveConsole(d)}
                    >
                      Connect
                    </button>
                  </div>
                ))}
              </div>
            )}

            {consoleError && discovered?.length ? <p role="alert" className="gear-error">{consoleError}</p> : null}
            <div className="console-grid">
              {consoleData.catalog.map((c) => {
                const selected = draftBackend === c.id;
                const liveNow = appState.live.backend === c.id;
                return (
                  <button
                    key={c.id}
                    type="button"
                    className={`console-card ${selected ? "selected" : ""}`}
                    onClick={() => pickConsoleType(c.id)}
                  >
                    <div className="console-card-top">
                      <span className="console-brand">{c.brand}</span>
                      <span className="cli-pill mono">{c.protocol}</span>
                    </div>
                    <div className="console-card-title">
                      {c.label}
                      {liveNow && <span className="lamp green" style={{ marginLeft: 6 }} title="Currently active" />}
                    </div>
                    <div className="console-card-sub">{c.subtitle}</div>
                  </button>
                );
              })}
            </div>

            {selectedConsoleMeta && (
              <div className="console-form-card">
                <div style={{ fontWeight: 700, fontSize: 13.5, marginBottom: 8 }}>
                  Connection Settings · {selectedConsoleMeta.label}
                </div>

                {selectedConsoleMeta.needs_network ? (
                  <div className="form-grid-3">
                    <label className="field-col">
                      <span>Console IP / Hostname</span>
                      <input
                        type="text"
                        className="text-input mono"
                        value={draftHost}
                        onChange={(e) => setDraftHost(e.target.value)}
                        placeholder={selectedConsoleMeta.default_host}
                      />
                    </label>
                    <label className="field-col">
                      <span>Port ({selectedConsoleMeta.protocol})</span>
                      <input
                        type="number"
                        className="text-input mono"
                        value={draftPort}
                        onChange={(e) => setDraftPort(Number(e.target.value) || selectedConsoleMeta.default_port)}
                      />
                    </label>
                    <label className="field-col">
                      <span>Input Channels</span>
                      <input
                        type="number"
                        min={4}
                        max={64}
                        className="text-input mono"
                        value={draftChannels}
                        onChange={(e) => setDraftChannels(Number(e.target.value) || 16)}
                      />
                    </label>
                  </div>
                ) : (
                  <label className="field-col">
                    <span>Practice channels</span>
                    <select className="select-dark" value={draftChannels} onChange={(e) => setDraftChannels(Number(e.target.value))}>
                      {practiceSizes.map((count) => (
                        <option key={count} value={count}>{count} channels{count === 10 ? " (Sunday set)" : ""}</option>
                      ))}
                    </select>
                    <span className="muted-copy">Connecting starts a fresh Sunday set. Channels after 10 start empty.</span>
                  </label>
                )}

                {consoleError && !discovered?.length && <p role="alert" className="gear-error">{consoleError}</p>}
                {probeResult && (
                  <div
                    className="ai-notice"
                    style={{
                      marginTop: 10,
                      borderColor: probeResult.reachable ? "rgba(34,197,94,0.45)" : "rgba(239,68,68,0.45)",
                      color: probeResult.reachable ? "#86efac" : "#fca5a5",
                    }}
                  >
                    {probeResult.detail}
                  </div>
                )}

                <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 12 }}>
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={consoleProbing}
                    onClick={() => void handleProbeConsole()}
                  >
                    {consoleProbing ? "Testing…" : "Test Connection"}
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm btn-primary"
                    disabled={consoleSaving}
                    onClick={() => void handleSaveConsole()}
                  >
                    {consoleSaving ? "Connecting…" : "Connect & Save"}
                  </button>
                </div>
              </div>
            )}
          </div>
        )}

        {/* ================= TAB 2.5: AUDIO INPUTS ================= */}
        {tab === "audio" && (
          <AudioInputsTab
            appState={appState}
            audioInputMeters={audioInputMeters}
            onStateUpdated={onStateUpdated}
            onNotify={onNotify}
          />
        )}

        {/* ================= TAB 3: MIDI CONTROLLER ================= */}
        {tab === "midi" && midiData && (
          <div className="settings-panel">
            <div className="console-form-card">
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
                <div>
                  <div style={{ fontWeight: 700, fontSize: 13.5 }}>Hardware MIDI Ports</div>
                  {midiData.scan_error && <p className="gear-error">{midiData.scan_error}</p>}
                  <div className="muted-copy" style={{ fontSize: 12 }}>
                    Connect a physical fader surface (X-Touch, APC, Stream Deck) or send MIDI directly to your Yamaha / Allen &amp; Heath console.
                  </div>
                </div>
                <div style={{ display: "flex", gap: 6 }}>
                  <button type="button" className="btn btn-sm" onClick={() => void loadMidi()}>
                    ↻ Rescan Ports
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={!midiData.connected_output}
                    onClick={async () => {
                      try {
                        const r = await api.testMidiOutput();
                        onNotify(r.message);
                        void loadMidi();
                      } catch (e) {
                        onNotify((e as Error).message, "error");
                      }
                    }}
                  >
                    Send Test Pulse
                  </button>
                </div>
              </div>

              <div className="form-grid-2">
                <label className="field-col">
                  <span>MIDI Input (Controller → NaveMix)</span>
                  <select
                    className="select-dark"
                    disabled={midiBusy}
                    value={midiData.saved_input ?? ""}
                    onChange={(e) =>
                      void saveMidiUpdate(
                        { input_port: e.target.value || null },
                        e.target.value ? `Connected MIDI Input: ${e.target.value}` : "Disconnected MIDI Input.",
                      )
                    }
                  >
                    <option value="">None (Disconnected)</option>
                    {midiData.saved_input && !midiData.available_inputs.includes(midiData.saved_input) && (
                      <option value={midiData.saved_input}>{midiData.saved_input} (offline)</option>
                    )}
                    {[...new Set(midiData.available_inputs)].map((p) => (
                      <option key={p} value={p}>
                        {p}
                      </option>
                    ))}
                  </select>
                  {midiData.input_error && <span className="gear-error">{midiData.input_error} Retrying automatically.</span>}
                </label>

                <label className="field-col">
                  <span>MIDI Output (NaveMix → Motorized Faders / Console)</span>
                  <select
                    className="select-dark"
                    disabled={midiBusy}
                    value={midiData.saved_output ?? ""}
                    onChange={(e) =>
                      void saveMidiUpdate(
                        { output_port: e.target.value || null },
                        e.target.value ? `Connected MIDI Output: ${e.target.value}` : "Disconnected MIDI Output.",
                      )
                    }
                  >
                    <option value="">None (Disconnected)</option>
                    {midiData.saved_output && !midiData.available_outputs.includes(midiData.saved_output) && (
                      <option value={midiData.saved_output}>{midiData.saved_output} (offline)</option>
                    )}
                    {[...new Set(midiData.available_outputs)].map((p) => (
                      <option key={p} value={p}>
                        {p}
                      </option>
                    ))}
                  </select>
                  {midiData.output_error && <span className="gear-error">{midiData.output_error} Retrying automatically.</span>}
                </label>
              </div>

              <div className="form-grid-2" style={{ marginTop: 10, alignItems: "end" }}>
                <label className="field-col">
                  <span>MIDI Controller / Console Profile</span>
                  <select
                    className="select-dark"
                    disabled={midiBusy}
                    value={midiData.profile}
                    onChange={(e) =>
                      void saveMidiUpdate(
                        { profile: e.target.value, reset_profile_mappings: true },
                        "Loaded MIDI controller profile.",
                      )
                    }
                  >
                    {midiData.profiles.map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.label} — {p.subtitle}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="checkbox-row">
                  <input
                    type="checkbox"
                    checked={midiData.mirror_output}
                    onChange={(e) => void saveMidiUpdate({ mirror_output: e.target.checked })}
                  />
                  <span>Mirror GUI &amp; AI fader moves to MIDI Out (motorized faders / USB-MIDI mixer)</span>
                </label>
              </div>
            </div>

            {/* Interactive MIDI Learn */}
            <div className="console-form-card">
              <div style={{ fontWeight: 700, fontSize: 13.5, marginBottom: 8 }}>
                Interactive MIDI Learn
              </div>
              {midiData.learning ? (
                <div className="ai-notice" style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <div>
                    <strong>● Listening for MIDI control…</strong> Move any physical fader, knob, or button to bind{" "}
                    <em>{midiData.learning.label}</em>.
                  </div>
                  <button type="button" className="btn btn-sm" onClick={() => void cancelMidiLearn()}>
                    Cancel
                  </button>
                </div>
              ) : (
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
                  <select
                    className="select-dark"
                    value={learnAction}
                    onChange={(e) => setLearnAction(e.target.value as MidiTargetAction)}
                  >
                    {(Object.keys(MIDI_ACTION_LABELS) as MidiTargetAction[]).map((k) => (
                      <option key={k} value={k}>
                        {MIDI_ACTION_LABELS[k]}
                      </option>
                    ))}
                  </select>

                  {["set_volume", "set_mute", "set_solo", "set_pan"].includes(learnAction) && (
                    <select
                      className="select-dark"
                      value={learnTrackIdx}
                      onChange={(e) => setLearnTrackIdx(Number(e.target.value))}
                    >
                      {appState.live.tracks.map((tr) => (
                        <option key={tr.index} value={tr.index}>
                          {tr.index + 1}. {tr.name}
                        </option>
                      ))}
                    </select>
                  )}

                  {learnAction === "fire_scene" && (
                    <select
                      className="select-dark"
                      value={learnSceneIdx}
                      onChange={(e) => setLearnSceneIdx(Number(e.target.value))}
                    >
                      {appState.live.scenes.map((sc) => (
                        <option key={sc.index} value={sc.index}>
                          #{sc.index + 1} {sc.name}
                        </option>
                      ))}
                    </select>
                  )}

                  <button
                    type="button"
                    className="btn btn-sm btn-primary"
                    disabled={!midiData.connected_input}
                    title={!midiData.connected_input ? "Select a MIDI Input port first" : "Arm MIDI Learn"}
                    onClick={() => void startMidiLearn()}
                  >
                    ● Learn Next Control
                  </button>
                </div>
              )}

              <div className="midi-split">
                <div>
                  <div className="muted-copy" style={{ fontSize: 12, fontWeight: 600, marginBottom: 6 }}>
                    Active Bindings ({midiData.mappings.length})
                  </div>
                  <div className="midi-scroll-list">
                    {midiData.mappings.map((m) => (
                      <div key={m.id} className="midi-row">
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>{m.label}</div>
                          <div className="mono muted-copy" style={{ fontSize: 11.5 }}>
                            Ch {m.channel} · {m.kind.toUpperCase()} {m.kind === "pitch_bend" ? "" : `#${m.number}`}
                          </div>
                        </div>
                        <button
                          type="button"
                          className="btn btn-ghost btn-sm"
                          onClick={() => deleteMidiMapping(m.id)}
                          title="Remove binding"
                        >
                          ✕
                        </button>
                      </div>
                    ))}
                  </div>
                </div>

                <div>
                  <div className="muted-copy" style={{ fontSize: 12, fontWeight: 600, marginBottom: 6 }}>
                    Live MIDI Activity Monitor
                  </div>
                  <div className="midi-scroll-list mono">
                    {midiData.activity.length === 0 ? (
                      <div className="muted-copy" style={{ padding: 10, fontSize: 12 }}>
                        No MIDI messages yet. Connect a controller or click Send Test Pulse.
                      </div>
                    ) : (
                      midiData.activity.map((ev, i) => (
                        <div key={`${ev.ts}-${i}`} className="midi-row">
                          <span className={ev.direction === "in" ? "midi-dir-in" : "midi-dir-out"}>
                            {ev.direction === "in" ? "RX" : "TX"}
                          </span>
                          <span style={{ flex: 1, fontSize: 11.5 }}>{ev.summary}</span>
                        </div>
                      ))
                    )}
                  </div>
                </div>
              </div>
            </div>
          </div>
        )}

        {/* ================= TAB 4: CHURCH WI-FI & IPAD ================= */}
        {tab === "network" && netData?.desktop === "remote" && (
          <p className="muted-copy">This tablet shares the desktop mix. Manage remote access on the booth computer.</p>
        )}
        {tab === "network" && netData && netData.desktop !== "remote" && (
          <div className="settings-panel">
            <div className="ai-active-strip">
              <div style={{ display: "flex", alignItems: "center", gap: 9 }}>
                <span className={`lamp ${netData.lan_exposed ? "green" : "amber"}`} />
                <div>
                  <div style={{ fontSize: 13.5, fontWeight: 700 }}>
                    {netData.lan_exposed
                      ? "Church Wi-Fi / iPad Remote Access Enabled"
                      : "Local Computer Only (127.0.0.1)"}
                  </div>
                  <div className="muted-copy" style={{ fontSize: 12 }}>
                    {netData.lan_exposed
                      ? "Any tablet or phone on your church Wi-Fi can open the console URLs below."
                      : netData.desktop
                        ? "Start sharing to connect a tablet on the booth network."
                        : "Run navemix serve --lan to connect an iPad on the church Wi-Fi."}
                  </div>
                </div>
              </div>
            </div>

            {netData.desktop === "host" && (
              <div className="console-form-card">
                <div className="other-row">
                  <strong>{netData.lan_exposed ? "Session PIN" : "Tablet access"}</strong>
                  {netData.lan_exposed && <code className="mono" style={{ fontSize: 20, letterSpacing: 3 }}>{netData.pin}</code>}
                  <button type="button" disabled={netBusy} className="btn btn-sm btn-primary"
                    onClick={() => void updateNetwork({ sharing: !netData.lan_exposed })}>
                    {netData.lan_exposed ? "Stop sharing" : "Start sharing"}
                  </button>
                </div>
                <p className="muted-copy">
                  Share only on a trusted network. Anyone with the PIN can control this mix over unencrypted HTTP.
                  Stopping sharing disconnects tablets and expires the PIN.
                </p>
              </div>
            )}

            {!netData.desktop && !netData.lan_exposed && (
              <div className="cmd-box mono">
                <span>Launch for Church Wi-Fi:</span>
                <code style={{ flex: 1 }}>{netData.lan_command}</code>
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  onClick={() => copyText(netData.lan_command, "LAN launch command")}
                >
                  Copy
                </button>
              </div>
            )}

            {netData.lan_exposed && <div className="console-form-card">
              <div style={{ fontWeight: 700, fontSize: 13.5, marginBottom: 8 }}>
                Sanctuary iPad &amp; Phone URLs
              </div>
              {netData.lan_urls.length === 0 ? (
                <div className="muted-copy" style={{ fontSize: 12.5 }}>
                  No network address found. Connect the booth computer to the local network and reopen Settings.
                </div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  {netData.lan_urls.map((url) => (
                    <div key={url} className="other-row">
                      <code className="mono" style={{ fontSize: 13.5, fontWeight: 600 }}>
                        {url}
                      </code>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => copyText(url, "Church Wi-Fi URL")}
                      >
                        Copy URL
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>}

            {!netData.desktop && <div className="console-form-card">
              <div style={{ fontWeight: 700, fontSize: 13.5, marginBottom: 8 }}>
                Wi-Fi Booth PIN Protection
              </div>
              <label className="checkbox-row" style={{ marginBottom: 10 }}>
                <input
                  type="checkbox"
                  disabled={netBusy}
                  checked={netData.pin_enabled}
                  onChange={(e) =>
                    void updateNetwork(
                      { pin_enabled: e.target.checked, pin: pinDraft || undefined },
                      e.target.checked ? "Enabled Church Wi-Fi PIN protection." : "Disabled PIN protection.",
                    )
                  }
                />
                <span>Require a PIN from remote tablets &amp; phones (the booth computer stays unlocked automatically)</span>
              </label>

              <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
                <input
                  type="text"
                  className="text-input mono"
                  style={{ width: 140, letterSpacing: "0.18em", fontWeight: 700 }}
                  placeholder="e.g. 4821"
                  value={pinDraft}
                  onChange={(e) => setPinDraft(e.target.value)}
                />
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={netBusy || !pinDraft.trim()}
                  onClick={() =>
                    void updateNetwork(
                      { pin_enabled: true, pin: pinDraft.trim() },
                      `Saved booth PIN (${pinDraft.trim()}).`,
                    )
                  }
                >
                  Save PIN
                </button>
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={netBusy}
                  onClick={() =>
                    void updateNetwork(
                      { pin_enabled: true, regenerate_pin: true },
                      "Generated a fresh 4-digit booth PIN.",
                    )
                  }
                >
                  ↻ Generate New PIN
                </button>
              </div>
            </div>}
          </div>
        )}
      </div>
    </div>
  );
}
