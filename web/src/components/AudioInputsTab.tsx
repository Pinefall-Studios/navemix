import { useCallback, useEffect, useState } from "react";
import { api } from "../api";
import {
  type BrowserAudioDevice,
  isBrowserAudioSupported,
  isBrowserSourceCapturing,
  listBrowserAudioInputs,
  startBrowserCapture,
  stopBrowserCapture,
} from "../audioBrowser";
import type {
  AppStatePayload,
  AudioDeviceInfo,
  AudioInputMeterReading,
  AudioInputRole,
  AudioInputSourceView,
  AudioInputStatusPayload,
  ChannelSelection,
} from "../types";

interface Props {
  appState: AppStatePayload;
  audioInputMeters?: AudioInputMeterReading[];
  onStateUpdated: (next: AppStatePayload) => void;
  onNotify: (msg: string, kind?: "info" | "error") => void;
}

const ROLE_OPTIONS: { value: AudioInputRole; label: string }[] = [
  { value: "channel_input", label: "Channel Input" },
  { value: "room_mic", label: "Sanctuary Room Mic" },
  { value: "broadcast_feed", label: "Board / Broadcast Feed" },
  { value: "aux_line", label: "Aux / Line-In" },
];

const METER_SEGS = 22;

function buildChannelOptions(deviceChannels: number): { value: string; label: string; mode: ChannelSelection; channel: number }[] {
  const ch = Math.max(1, Math.min(64, deviceChannels || 1));
  const opts: { value: string; label: string; mode: ChannelSelection; channel: number }[] = [
    { value: "all:1", label: ch === 1 ? "Mono (Ch 1)" : `All Channels (${ch}ch mix)`, mode: "all", channel: 1 },
  ];
  if (ch > 1) {
    for (let i = 1; i <= ch; i++) {
      opts.push({ value: `mono:${i}`, label: `Ch ${i} (Mono)`, mode: "mono", channel: i });
    }
    for (let i = 1; i + 1 <= ch; i += 2) {
      opts.push({ value: `stereo:${i}`, label: `Ch ${i}/${i + 1} (Stereo)`, mode: "stereo", channel: i });
    }
  }
  return opts;
}

function parseChannelOption(val: string): { mode: ChannelSelection; channel: number } {
  const [m, c] = val.split(":");
  const ch = Math.max(1, parseInt(c || "1", 10) || 1);
  if (m === "mono") return { mode: "mono", channel: ch };
  if (m === "stereo") return { mode: "stereo", channel: ch };
  return { mode: "all", channel: 1 };
}

function formatHzShort(hz: number): string {
  return hz >= 1000 ? `${(hz / 1000).toFixed(1)} kHz` : `${Math.round(hz)} Hz`;
}

export function AudioInputsTab({ appState, audioInputMeters, onStateUpdated, onNotify }: Props) {
  const [audioData, setAudioData] = useState<AudioInputStatusPayload | null>(null);
  const [busy, setBusy] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [labelDrafts, setLabelDrafts] = useState<Record<string, string>>({});
  const [deviceChannelPick, setDeviceChannelPick] = useState<Record<string, string>>({});
  const [browserDevices, setBrowserDevices] = useState<BrowserAudioDevice[]>([]);
  const [browserSupported] = useState<boolean>(() => isBrowserAudioSupported());

  const loadAudio = useCallback(async () => {
    try {
      const res = await api.getAudioStatus();
      setAudioData(res);
    } catch (e) {
      onNotify((e as Error).message, "error");
    }
  }, [onNotify]);

  const refreshBrowserDevices = useCallback(async (askPermission = false) => {
    if (!browserSupported) return;
    try {
      const list = await listBrowserAudioInputs(askPermission);
      setBrowserDevices(list);
    } catch {
      // ignore if user declined permission
    }
  }, [browserSupported]);

  useEffect(() => {
    void loadAudio();
    void refreshBrowserDevices(false);
  }, [loadAudio, refreshBrowserDevices]);

  const meterById = new Map<string, AudioInputMeterReading>();
  for (const m of audioInputMeters ?? []) {
    meterById.set(m.source_id, m);
  }

  const getMeter = (src: AudioInputSourceView): AudioInputMeterReading =>
    meterById.get(src.id) ?? src.meter;

  const handleRescan = async () => {
    setScanning(true);
    try {
      const res = await api.rescanAudioDevices();
      setAudioData(res.audio);
      onStateUpdated(res.state);
      await refreshBrowserDevices(false);
      onNotify(`Found ${res.audio.available_inputs.length} system audio input device(s).`);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setScanning(false);
    }
  };

  const handleEnableLocalMic = async () => {
    setBusy(true);
    try {
      const res = await api.enableLocalMic();
      setAudioData(res.audio);
      onStateUpdated(res.state);
      onNotify(`Local microphone enabled (${res.audio.default_input_name ?? "Default Mic"}).`);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setBusy(false);
    }
  };

  const handleAddSystemDevice = async (dev: AudioDeviceInfo) => {
    setBusy(true);
    try {
      const pick = deviceChannelPick[dev.id] ?? "all:1";
      const { mode, channel } = parseChannelOption(pick);
      const res = await api.addAudioSource({
        kind: "system_device",
        device_id: dev.id,
        device_name: dev.name,
        channel_mode: mode,
        channel,
        enabled: true,
        role: dev.category === "Local Mic" ? "room_mic" : "channel_input",
      });
      setAudioData(res.audio);
      onStateUpdated(res.state);
      onNotify(`Added audio input "${res.source.label}".`);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setBusy(false);
    }
  };

  const handleAddBrowserMic = async (dev?: BrowserAudioDevice) => {
    setBusy(true);
    try {
      const initialLabel = dev?.label || "Browser Mic";
      const created = await api.addAudioSource({
        label: initialLabel,
        kind: "browser_input",
        device_id: dev?.deviceId || "default",
        device_name: initialLabel,
        channel_mode: "all",
        channel: 1,
        enabled: true,
        role: "room_mic",
      });
      setAudioData(created.audio);
      onStateUpdated(created.state);

      try {
        const started = await startBrowserCapture(created.source.id, dev?.deviceId);
        // Update stored label/device_name if browser revealed a better friendly name after permission grant
        if (started.label && started.label !== initialLabel) {
          const upd = await api.updateAudioSource(created.source.id, {
            label: started.label,
            device_name: started.label,
            device_id: started.deviceId,
          });
          setAudioData(upd.audio);
          onStateUpdated(upd.state);
        }
        await refreshBrowserDevices(false);
        onNotify(`Browser microphone "${started.label}" is now live!`);
      } catch (micErr) {
        await api.deleteAudioSource(created.source.id);
        await loadAudio();
        throw micErr;
      }
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setBusy(false);
    }
  };

  const handleResumeBrowserSource = async (src: AudioInputSourceView) => {
    setBusy(true);
    try {
      await startBrowserCapture(src.id, src.device_id);
      if (!src.enabled) {
        const res = await api.updateAudioSource(src.id, { enabled: true });
        setAudioData(res.audio);
        onStateUpdated(res.state);
      }
      onNotify(`Started browser capture for "${src.label}".`);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setBusy(false);
    }
  };

  const handleUpdateSource = async (
    id: string,
    patch: Parameters<typeof api.updateAudioSource>[1],
    toast?: string,
  ) => {
    try {
      if (patch.enabled === false) {
        stopBrowserCapture(id);
      }
      const res = await api.updateAudioSource(id, patch);
      setAudioData(res.audio);
      onStateUpdated(res.state);
      if (toast) onNotify(toast);
    } catch (e) {
      onNotify((e as Error).message, "error");
    }
  };

  const handleDeleteSource = async (src: AudioInputSourceView) => {
    setBusy(true);
    try {
      stopBrowserCapture(src.id);
      const res = await api.deleteAudioSource(src.id);
      setAudioData(res.audio);
      onStateUpdated(res.state);
      onNotify(`Removed audio input "${src.label}".`);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setBusy(false);
    }
  };

  const handleCreateTrack = async (src: AudioInputSourceView) => {
    setBusy(true);
    try {
      const res = await api.createTrackFromAudioSource(src.id);
      setAudioData(res.audio);
      onStateUpdated(res.state);
      onNotify(`Patched "${src.label}" onto Sound Board channel "${res.track_name}".`);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setBusy(false);
    }
  };

  const handleMonitorUpdate = async (patch: Parameters<typeof api.updateAudioSettings>[0], toast?: string) => {
    setBusy(true);
    try {
      const res = await api.updateAudioSettings(patch);
      setAudioData(res.audio);
      onStateUpdated(res.state);
      if (toast) onNotify(toast);
    } catch (e) {
      onNotify((e as Error).message, "error");
    } finally {
      setBusy(false);
    }
  };

  if (!audioData) {
    return (
      <div className="settings-panel">
        <div className="muted-copy" style={{ padding: 12 }}>
          Scanning local microphones and audio interfaces…
        </div>
      </div>
    );
  }

  const liveActiveCount = audioData.sources.filter((s) => getMeter(s).active).length;
  const anyClipping = audioData.sources.some((s) => getMeter(s).clipping);

  return (
    <div className="settings-panel">
      {/* Top Status Strip + Quick Actions */}
      <div className="ai-active-strip" style={{ flexWrap: "wrap", gap: 10 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 9 }}>
          <span
            className={`lamp ${
              anyClipping ? "red" : liveActiveCount > 0 ? "green" : audioData.sources.length > 0 ? "amber" : ""
            }`}
          />
          <div>
            <div style={{ fontSize: 13.5, fontWeight: 700 }}>
              {liveActiveCount > 0
                ? `${liveActiveCount} Live Audio Input${liveActiveCount === 1 ? "" : "s"} Capturing`
                : `Audio Engine Ready (${audioData.host_name})`}
            </div>
            <div className="muted-copy" style={{ fontSize: 12 }}>
              {audioData.available_inputs.length} OS device{audioData.available_inputs.length === 1 ? "" : "s"} detected
              {audioData.default_input_name ? ` · Default Mic: ${audioData.default_input_name}` : ""}
            </div>
          </div>
        </div>

        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          <button
            type="button"
            className="btn btn-sm btn-primary"
            disabled={busy || audioData.available_inputs.length === 0}
            onClick={() => void handleEnableLocalMic()}
          >
            + Enable Local Mic
          </button>
          {browserSupported && (
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy}
              onClick={() => void handleAddBrowserMic()}
              title="Capture a microphone or USB input directly through your browser (also works on remote devices)"
            >
              + Add Browser Mic
            </button>
          )}
          <button type="button" className="btn btn-sm" disabled={scanning} onClick={() => void handleRescan()}>
            {scanning ? "Scanning…" : "↻ Rescan Devices"}
          </button>
        </div>
      </div>

      {/* Active Configured Sources Rack */}
      <div className="console-form-card">
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
          <div>
            <div style={{ fontWeight: 700, fontSize: 13.5 }}>
              Active Audio Input Sources ({audioData.sources.length})
            </div>
            <div className="muted-copy" style={{ fontSize: 12 }}>
              Run as many simultaneous inputs as you need — local mic, USB audio interfaces, mixer USB multitrack, line-in, virtual loopbacks, and browser mics.
            </div>
          </div>
        </div>

        {audioData.sources.length === 0 ? (
          <div className="audio-empty-card">
            <div style={{ fontWeight: 600, marginBottom: 4 }}>No audio inputs enabled yet</div>
            <div className="muted-copy" style={{ fontSize: 12.5 }}>
              Click <strong>+ Enable Local Mic</strong> above for instant room/mic listening, or add any USB audio interface, digital mixer USB feed, line-in, or virtual loopback device from the list below.
            </div>
          </div>
        ) : (
          <div className="audio-source-list">
            {audioData.sources.map((src) => {
              const m = getMeter(src);
              const litSegs = Math.round(Math.min(1, m.peak) * METER_SEGS);
              const chanOpts = buildChannelOptions(src.device_channels);
              const chanVal =
                src.channel_mode === "all"
                  ? "all:1"
                  : `${src.channel_mode}:${src.channel}`;
              const browserNeedsStart =
                src.kind === "browser_input" && src.enabled && !isBrowserSourceCapturing(src.id) && !m.active;

              const statusLamp = m.error
                ? "red"
                : m.clipping
                  ? "red"
                  : m.active && !src.muted
                    ? "green"
                    : src.enabled
                      ? "amber"
                      : "";

              const statusText = m.error
                ? "Error"
                : !src.enabled
                  ? "Paused"
                  : src.muted
                    ? "Muted"
                    : m.clipping
                      ? "CLIP"
                      : m.active
                        ? `${m.peak_dbfs.toFixed(1)} dBFS`
                        : "Waiting";

              const bands: [string, number][] = [
                ["Sub", m.spectrum.sub],
                ["Low", m.spectrum.low],
                ["Mid", m.spectrum.low_mid],
                ["Pres", m.spectrum.high_mid],
                ["Air", m.spectrum.high],
              ];

              return (
                <div key={src.id} className={`audio-source-card ${m.clipping ? "clipping" : ""}`}>
                  <div className="audio-source-head">
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flex: 1, minWidth: 180 }}>
                      <span className={`lamp ${statusLamp}`} />
                      <input
                        type="text"
                        className="audio-label-input"
                        value={labelDrafts[src.id] ?? src.label}
                        aria-label="Source label"
                        onChange={(e) => setLabelDrafts((d) => ({ ...d, [src.id]: e.target.value }))}
                        onBlur={() => {
                          const next = (labelDrafts[src.id] ?? "").trim();
                          if (next && next !== src.label) {
                            void handleUpdateSource(src.id, { label: next });
                          }
                          setLabelDrafts((d) => {
                            const copy = { ...d };
                            delete copy[src.id];
                            return copy;
                          });
                        }}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                        }}
                      />
                      <span className="cli-pill">{src.category}</span>
                      <span className="muted-copy mono" style={{ fontSize: 11.5 }}>
                        {src.device_name} · {Math.round(src.sample_rate / 1000)} kHz
                      </span>
                    </div>

                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      {browserNeedsStart && (
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          disabled={busy}
                          onClick={() => void handleResumeBrowserSource(src)}
                        >
                          Start Browser Mic
                        </button>
                      )}
                      <button
                        type="button"
                        className={`ms-btn ${src.muted ? "mute-on" : ""}`}
                        style={{ padding: "4px 9px" }}
                        onClick={() => void handleUpdateSource(src.id, { muted: !src.muted })}
                      >
                        {src.muted ? "Muted" : "Mute"}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => {
                          if (src.kind === "browser_input" && !src.enabled) {
                            void handleResumeBrowserSource(src);
                          } else {
                            void handleUpdateSource(src.id, { enabled: !src.enabled });
                          }
                        }}
                      >
                        {src.enabled ? "Pause" : "Resume"}
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        disabled={busy}
                        title={`Remove ${src.label}`}
                        onClick={() => void handleDeleteSource(src)}
                      >
                        ✕
                      </button>
                    </div>
                  </div>

                  {/* Live LED Meter + 5-Band Mini Spectrum */}
                  <div className="audio-meter-row">
                    <div className="audio-led-bar" aria-label={`${src.label} level meter`}>
                      {Array.from({ length: METER_SEGS }).map((_, i) => {
                        const lit = i < litSegs;
                        const cls = !lit
                          ? ""
                          : i >= METER_SEGS - 2
                            ? "lit-red"
                            : i >= METER_SEGS - 5
                              ? "lit-amber"
                              : "lit-green";
                        return <div key={i} className={`audio-led-seg ${cls}`} />;
                      })}
                    </div>

                    <span
                      className={`mono audio-db-pill ${m.clipping ? "clip" : m.active ? "live" : ""}`}
                    >
                      {statusText}
                    </span>

                    <div className="audio-spec-mini" title="Real-time 5-band frequency balance (Sub / Low / Mid / Presence / Air)">
                      {bands.map(([lbl, val]) => (
                        <div key={lbl} className="audio-spec-col">
                          <div className="audio-spec-track">
                            <div
                              className="audio-spec-fill"
                              style={{ height: `${Math.min(100, Math.round(val * 100))}%` }}
                            />
                          </div>
                          <span>{lbl}</span>
                        </div>
                      ))}
                    </div>

                    {m.ringing_hz && (
                      <span className="audio-ring-badge mono" title="Narrowband resonance / feedback detected">
                        ⚠ Ring ~{formatHzShort(m.ringing_hz)}
                      </span>
                    )}
                  </div>

                  {m.error && (
                    <div
                      className="ai-notice"
                      style={{
                        borderColor: "rgba(239,68,68,0.45)",
                        color: "#fca5a5",
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        flexWrap: "wrap",
                      }}
                    >
                      <span>{m.error}</span>
                      {browserSupported && m.error.toLowerCase().includes("permission") && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => void handleAddBrowserMic()}
                        >
                          Use Browser Mic Instead
                        </button>
                      )}
                    </div>
                  )}

                  {/* Per-Source Controls Grid */}
                  <div className="audio-controls-grid">
                    <label className="field-col">
                      <span>
                        Input Trim ({src.gain_db >= 0 ? "+" : ""}
                        {src.gain_db.toFixed(1)} dB)
                      </span>
                      <input
                        type="range"
                        min={-24}
                        max={24}
                        step={0.5}
                        value={src.gain_db}
                        style={{ accentColor: "#e59a32" }}
                        onDoubleClick={() => void handleUpdateSource(src.id, { gain_db: 0 })}
                        onChange={(e) =>
                          void handleUpdateSource(src.id, { gain_db: parseFloat(e.target.value) })
                        }
                      />
                    </label>

                    {src.kind === "system_device" && (
                      <label className="field-col">
                        <span>Device Channels</span>
                        <select
                          className="select-dark"
                          value={chanVal}
                          onChange={(e) => {
                            const { mode, channel } = parseChannelOption(e.target.value);
                            void handleUpdateSource(src.id, { channel_mode: mode, channel });
                          }}
                        >
                          {chanOpts.map((opt) => (
                            <option key={opt.value} value={opt.value}>
                              {opt.label}
                            </option>
                          ))}
                        </select>
                      </label>
                    )}

                    <label className="field-col">
                      <span>Role</span>
                      <select
                        className="select-dark"
                        value={src.role}
                        onChange={(e) =>
                          void handleUpdateSource(src.id, { role: e.target.value as AudioInputRole })
                        }
                      >
                        {ROLE_OPTIONS.map((r) => (
                          <option key={r.value} value={r.value}>
                            {r.label}
                          </option>
                        ))}
                      </select>
                    </label>

                    <label className="field-col">
                      <span>Route to Sound Board</span>
                      <div style={{ display: "flex", gap: 5 }}>
                        <select
                          className="select-dark"
                          style={{ flex: 1, minWidth: 110 }}
                          value={src.route_to_track ?? ""}
                          onChange={(e) =>
                            void handleUpdateSource(
                              src.id,
                              { route_to_track: e.target.value || null },
                              e.target.value
                                ? `Patched "${src.label}" -> ${e.target.value}`
                                : `Unpatched "${src.label}" (Room/Reference only)`,
                            )
                          }
                        >
                          <option value="">Room / Reference Only</option>
                          {appState.live.tracks.map((tr) => (
                            <option key={tr.index} value={tr.name}>
                              {tr.index + 1}. {tr.name}
                            </option>
                          ))}
                        </select>
                        {!src.route_to_track && (
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={busy}
                            title="Create a new mixer channel strip for this audio input"
                            onClick={() => void handleCreateTrack(src)}
                          >
                            + Strip
                          </button>
                        )}
                      </div>
                    </label>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Detected Native OS Audio Input Devices */}
      <div className="console-form-card">
        <div style={{ fontWeight: 700, fontSize: 13.5, marginBottom: 4 }}>
          Detected Audio Inputs on This Computer ({audioData.available_inputs.length})
        </div>
        <div className="muted-copy" style={{ fontSize: 12, marginBottom: 10 }}>
          Supports built-in microphones, USB mics, multi-channel USB/Thunderbolt audio interfaces, digital console USB cards (X32/SQ/Yamaha), Line-In, Dante, Continuity iPhone mics, and virtual loopbacks (BlackHole, Loopback, Teams). Add any device or multiple channels from the same interface!
        </div>

        {audioData.available_inputs.length === 0 ? (
          <div className="muted-copy" style={{ fontSize: 12.5 }}>
            No native OS audio input devices found. Plug in a USB mic/interface and click <strong>Rescan Devices</strong>.
          </div>
        ) : (
          <div className="audio-device-grid">
            {audioData.available_inputs.map((dev) => {
              const chanOpts = buildChannelOptions(dev.channels);
              const selectedChan = deviceChannelPick[dev.id] ?? "all:1";
              const usedCount = audioData.sources.filter(
                (s) =>
                  s.kind === "system_device" &&
                  (s.device_id === dev.id || s.device_name.toLowerCase() === dev.name.toLowerCase()),
              ).length;

              return (
                <div key={dev.id} className="audio-device-card">
                  <div className="console-card-top">
                    <span className="console-brand">{dev.category}</span>
                    <div style={{ display: "flex", gap: 4, alignItems: "center" }}>
                      {dev.is_default && <span className="audio-default-pill">Default</span>}
                      {usedCount > 0 && <span className="audio-used-pill">{usedCount} active</span>}
                    </div>
                  </div>
                  <div className="console-card-title">{dev.name}</div>
                  <div className="muted-copy mono" style={{ fontSize: 11.5 }}>
                    {dev.channels} ch · {Math.round(dev.sample_rate / 1000)} kHz · {dev.sample_format}
                    {dev.manufacturer ? ` · ${dev.manufacturer}` : ""}
                  </div>
                  <div style={{ display: "flex", gap: 6, marginTop: 6, alignItems: "center" }}>
                    {dev.channels > 1 && (
                      <select
                        className="select-dark"
                        style={{ flex: 1, fontSize: 12 }}
                        value={selectedChan}
                        onChange={(e) =>
                          setDeviceChannelPick((p) => ({ ...p, [dev.id]: e.target.value }))
                        }
                      >
                        {chanOpts.map((o) => (
                          <option key={o.value} value={o.value}>
                            {o.label}
                          </option>
                        ))}
                      </select>
                    )}
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      style={dev.channels === 1 ? { width: "100%" } : undefined}
                      disabled={busy}
                      onClick={() => void handleAddSystemDevice(dev)}
                    >
                      + Add Input
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Browser / Remote Client Audio Inputs */}
      <div className="console-form-card">
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, marginBottom: 6 }}>
          <div>
            <div style={{ fontWeight: 700, fontSize: 13.5 }}>Browser &amp; Remote Device Audio Inputs</div>
            <div className="muted-copy" style={{ fontSize: 12 }}>
              Capture mics or USB audio interfaces attached directly to this browser (useful as an instant fallback or from a mobile device).
            </div>
          </div>
          {browserSupported && (
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void refreshBrowserDevices(true)}
            >
              ↻ List Browser Mics
            </button>
          )}
        </div>

        {!browserSupported ? (
          <div className="muted-copy" style={{ fontSize: 12 }}>
            Browser microphone capture is unavailable on non-HTTPS LAN pages. Native OS audio inputs above still run directly on the sound booth computer.
          </div>
        ) : browserDevices.length === 0 ? (
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
            <span className="muted-copy" style={{ fontSize: 12 }}>
              Click <strong>List Browser Mics</strong> or <strong>+ Add Browser Mic</strong> to grant browser access.
            </span>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy}
              onClick={() => void handleAddBrowserMic()}
            >
              + Add Browser Mic
            </button>
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            {browserDevices.map((d) => (
              <div key={d.deviceId} className="other-row">
                <div>
                  <strong style={{ fontSize: 12.5 }}>{d.label}</strong>
                  <div className="muted-copy" style={{ fontSize: 11.5 }}>
                    Web Audio API · Raw uncompressed capture (no voice AGC)
                  </div>
                </div>
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={busy}
                  onClick={() => void handleAddBrowserMic(d)}
                >
                  + Add
                </button>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* Optional Safe Live Monitor Output */}
      <div className="console-form-card">
        <div style={{ fontWeight: 700, fontSize: 13.5, marginBottom: 4 }}>
          Optional Live Output Monitoring (Feedback-Safe)
        </div>
        <div className="muted-copy" style={{ fontSize: 12, marginBottom: 10 }}>
          Off by default to prevent laptop mic/speaker feedback loops. Enable only when wearing headphones or feeding an isolated PA / audio interface output.
        </div>

        <div className="form-grid-2" style={{ alignItems: "end" }}>
          <label className="checkbox-row">
            <input
              type="checkbox"
              disabled={busy}
              checked={audioData.monitor_enabled}
              onChange={(e) =>
                void handleMonitorUpdate(
                  { monitor_enabled: e.target.checked },
                  e.target.checked
                    ? "Enabled live audio output monitoring (soft limiter active)."
                    : "Disabled live audio output monitoring.",
                )
              }
            />
            <span>Monitor active system inputs to audio output</span>
          </label>

          <label className="field-col">
            <span>Output Device</span>
            <select
              className="select-dark"
              disabled={busy}
              value={audioData.monitor_output_device ?? ""}
              onChange={(e) =>
                void handleMonitorUpdate({ monitor_output_device: e.target.value || null })
              }
            >
              <option value="">
                System Default ({audioData.default_output_name ?? "Speakers"})
              </option>
              {audioData.available_outputs.map((out) => (
                <option key={out.id} value={out.id}>
                  {out.name} ({out.channels}ch · {out.category})
                </option>
              ))}
            </select>
          </label>
        </div>

        {audioData.monitor_enabled && (
          <label className="field-col" style={{ marginTop: 10 }}>
            <span>Monitor Volume ({audioData.monitor_volume_db.toFixed(1)} dB)</span>
            <input
              type="range"
              min={-48}
              max={0}
              step={1}
              value={audioData.monitor_volume_db}
              style={{ accentColor: "#38bdf8" }}
              onChange={(e) =>
                void handleMonitorUpdate({ monitor_volume_db: parseFloat(e.target.value) })
              }
            />
          </label>
        )}
      </div>
    </div>
  );
}
