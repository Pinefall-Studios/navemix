import { dbToPercent, formatLevel, formatPan, percentToDb } from "../api";
import type {
  AppStatePayload,
  AudioInputMeterReading,
  EqBand,
  MonitorMode,
  ReturnState,
  TrackState,
} from "../types";
import { EqCurveEditor } from "./EqCurveEditor";

interface Props {
  state: AppStatePayload;
  strip: TrackState | ReturnState;
  isReturn: boolean;
  audioInputMeters?: AudioInputMeterReading[];
  onCmd: (cmd: string, args: Record<string, unknown>) => void;
  onMoveFolder: (track: string, folder: string) => void;
  onSetTrackKey: (track: string, follows: boolean) => void;
  onOpenAudioSettings: () => void;
  onClose: () => void;
}

export function ChannelDrawer({
  state,
  strip,
  isReturn,
  audioInputMeters,
  onCmd,
  onMoveFolder,
  onSetTrackKey,
  onOpenAudioSettings,
  onClose,
}: Props) {
  const track = !isReturn ? (strip as TrackState) : null;
  const idx = strip.index;
  const deskEq = state.live.backend === "yamaha_rcp" || state.live.backend.startsWith("ah_");
  const deskRouting = deskEq || state.live.backend === "soundcraft_ui";
  const configuredSources = state.audio_inputs?.sources ?? [];
  const patchedSource = track
    ? configuredSources.find((s) => s.route_to_track?.toLowerCase() === track.name.toLowerCase())
    : undefined;
  const patchedMeter = patchedSource
    ? audioInputMeters?.find((m) => m.source_id === patchedSource.id)
    : undefined;
  const sourceSelectValue = patchedSource
    ? `src:${patchedSource.id}`
    : track && track.input.type === "Ext. In"
      ? `hw:${track.input.channel}`
      : "none";
  const defaultIem =
    state.live.available_outputs.find((o) => o.toLowerCase().includes("iem") || o.includes("3/4")) ||
    state.live.available_outputs[1] ||
    "3/4 (Band IEM)";

  const updateBand = (band: number, patch: Partial<EqBand>) => {
    onCmd("set_eq_band", { track_index: idx, is_return: isReturn, band, ...patch });
  };

  return (
    <div className="channel-drawer" aria-label={`${strip.name} settings`}>
      <div className="drawer-header">
        <div className="drawer-title">
          <span className="mono">{"letter" in strip ? `FX ${strip.letter}` : `#${idx + 1}`}</span>
          <strong style={{ fontSize: 16 }}>{isReturn ? strip.name.replace(/^[A-Z]-/, "") : strip.name}</strong>
          <span className="status-pill mono">{formatLevel(strip.volume_db)}</span>
        </div>
        <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
          Done ✕
        </button>
      </div>

      <div className="drawer-grid">
        {/* Column 1: Plain-English Routing, Mic On/Off & Balance */}
        <div className="drawer-section">
          <h4>Where It Plays &amp; Input</h4>

          {track && (
            <>
              {deskRouting ? (
                <p>Set main and monitor routing on the desk.</p>
              ) : <div className="field-row">
                <span>Send to</span>
                <div className="segmented">
                  <button
                    type="button"
                    className={track.output.type === "Master" ? "active" : ""}
                    onClick={() => onCmd("set_output", { track_index: idx, type: "Master", channel: "" })}
                  >
                    Main Speakers
                  </button>
                  <button
                    type="button"
                    className={track.output.type === "Ext. Out" ? "active-blue" : ""}
                    onClick={() => onCmd("set_output", { track_index: idx, type: "Ext. Out", channel: defaultIem })}
                  >
                    In-Ears
                  </button>
                </div>
              </div>}

              {!deskRouting && track.output.type === "Ext. Out" && (
                <div className="field-row">
                  <span>In-Ear Output</span>
                  <select
                    className="select-dark"
                    value={track.output.channel}
                    onChange={(e) => onCmd("set_output", { track_index: idx, type: "Ext. Out", channel: e.target.value })}
                  >
                    {state.live.available_outputs.map((o) => (
                      <option key={o} value={o}>
                        {o}
                      </option>
                    ))}
                  </select>
                </div>
              )}

              <div className="field-row">
                <span>Source</span>
                <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
                  <select
                    className="select-dark"
                    style={{ maxWidth: 162 }}
                    value={sourceSelectValue}
                    onChange={(e) => {
                      const val = e.target.value;
                      if (val === "none") {
                        onCmd("set_input", { track_index: idx, type: "No Input", channel: "" });
                      } else if (val.startsWith("src:")) {
                        const sid = val.slice(4);
                        const found = configuredSources.find((s) => s.id === sid);
                        onCmd("set_input", {
                          track_index: idx,
                          type: "Ext. In",
                          channel: found?.label || "Audio In",
                          source_id: sid,
                        });
                      } else if (val.startsWith("hw:")) {
                        onCmd("set_input", { track_index: idx, type: "Ext. In", channel: val.slice(3) });
                      }
                    }}
                  >
                    <option value="none">Backing Track (No Mic)</option>
                    {configuredSources.length > 0 && (
                      <optgroup label="Live Audio Inputs (Mic / Interfaces)">
                        {configuredSources.map((src) => (
                          <option key={src.id} value={`src:${src.id}`}>
                            {src.label}
                          </option>
                        ))}
                      </optgroup>
                    )}
                    <optgroup label="Console Hardware Inputs">
                      {state.live.available_inputs.map((ch) => (
                        <option key={ch} value={`hw:${ch}`}>
                          Live Mic / Input {ch}
                        </option>
                      ))}
                    </optgroup>
                  </select>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    onClick={onOpenAudioSettings}
                    title="Configure local mic, USB interfaces, and audio input sources"
                  >
                    ⚙
                  </button>
                </div>
              </div>

              {patchedSource && (
                <div className="drawer-live-input-strip">
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6, fontSize: 11.5 }}>
                    <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                      <span
                        className={`lamp ${
                          patchedMeter?.clipping
                            ? "red"
                            : (patchedMeter?.active ?? patchedSource.active)
                              ? "green"
                              : "amber"
                        }`}
                      />
                      <strong>{patchedSource.device_name}</strong>
                    </span>
                    <span className="mono muted-copy">
                      {(patchedMeter?.active ?? patchedSource.active)
                        ? `${(patchedMeter?.peak_dbfs ?? patchedSource.peak_dbfs).toFixed(1)} dBFS`
                        : patchedSource.enabled
                          ? "Listening…"
                          : "Paused"}
                    </span>
                  </div>
                  <div className="meter-bar-horiz" style={{ width: "100%", height: 5, marginTop: 4 }}>
                    <div
                      className={`meter-fill-horiz ${patchedMeter?.clipping ? "clip" : ""}`}
                      style={{
                        width: `${Math.min(100, Math.round((patchedMeter?.peak ?? patchedSource.peak) * 100))}%`,
                      }}
                    />
                  </div>
                </div>
              )}

              {track.input.type === "Ext. In" && (
                <div className="field-row">
                  <span>Live Mic</span>
                  <div className="segmented">
                    {(
                      [
                        ["in", "On"],
                        ["auto", "Auto"],
                        ["off", "Off"],
                      ] as [MonitorMode, string][]
                    ).map(([mode, label]) => (
                      <button
                        key={mode}
                        type="button"
                        className={track.monitoring === mode ? "active" : ""}
                        onClick={() => onCmd("set_monitoring", { track_index: idx, mode })}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>
              )}

              <div className="field-row">
                <span>Group</span>
                <select
                  className="select-dark"
                  value={track.folder}
                  onChange={(e) => onMoveFolder(track.name, e.target.value)}
                >
                  {state.folders.map((f) => (
                    <option key={f.key} value={f.key}>
                      {f.label}
                    </option>
                  ))}
                </select>
              </div>
            </>
          )}

          <div className="field-row" style={{ marginTop: 10 }}>
            <span>Balance ({formatPan(strip.pan)})</span>
            <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
              <input
                type="range"
                min={-1}
                max={1}
                step={0.05}
                value={strip.pan}
                style={{ width: 96, accentColor: "#e59a32" }}
                onChange={(e) => onCmd("set_pan", { track_index: idx, pan: parseFloat(e.target.value), is_return: isReturn })}
              />
              {Math.abs(strip.pan) >= 0.03 && (
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  onClick={() => onCmd("set_pan", { track_index: idx, pan: 0, is_return: isReturn })}
                >
                  Center
                </button>
              )}
            </div>
          </div>

          {track && (
            <label className="field-row" style={{ cursor: "pointer" }}>
              <span>Follow song key changes</span>
              <input
                type="checkbox"
                checked={!track.keeps_key}
                onChange={(e) => onSetTrackKey(track.name, e.target.checked)}
              />
            </label>
          )}
        </div>

        {/* Column 2: One-Tap Tone Fixes + Interactive EQ Curve */}
        <div className="drawer-section">
          <h4>Tone &amp; Clarity</h4>
          {deskEq ? (
            <p>Adjust EQ on the console. NaveMix can control levels, pan, mutes and sends.</p>
          ) : (
            <EqCurveEditor
              eq={strip.eq}
              backend={state.live.backend}
              onUpdateBand={updateBand}
              onFlatten={() => onCmd("reset_eq", { track_index: idx, is_return: isReturn })}
            />
          )}
        </div>

        {/* Column 3: Room Reverb, Delay & Effects */}
        <div className="drawer-section">
          {track && track.sends.length > 0 && (
            <>
              <h4>{state.live.backend === "yamaha_rcp" ? "Mix Sends" : "Room Reverb & Delay"}</h4>
              {track.sends.map((s) => {
                const spct = Math.round(dbToPercent(s.level_db));
                return (
                  <div key={s.return_index} className="field-row">
                    <span>{s.return_name.replace(/^[A-Z]-/, "")}</span>
                    <div style={{ display: "flex", alignItems: "center", gap: 7 }}>
                      <input
                        type="range"
                        min={0}
                        max={100}
                        value={spct}
                        style={{ width: 100, accentColor: "#38bdf8" }}
                        onChange={(e) =>
                          onCmd("set_send", {
                            track_index: idx,
                            return_index: s.return_index,
                            db: percentToDb(Number(e.target.value)),
                          })
                        }
                      />
                      <span className="mono" style={{ width: 34, textAlign: "right", fontSize: 12 }}>
                        {spct === 0 ? "Off" : `${spct}%`}
                      </span>
                    </div>
                  </div>
                );
              })}
            </>
          )}

          <h4 style={{ marginTop: track ? 12 : 0 }}>Active Effects</h4>
          {strip.devices.length === 0 ? (
            <div className="muted-copy">No effects on this channel.</div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
              {strip.devices.map((dev, i) => (
                <div
                  key={`${dev.name}-${i}`}
                  style={{
                    background: "var(--bg-chassis)",
                    border: "1px solid var(--border-subtle)",
                    borderRadius: 7,
                    padding: "7px 10px",
                    fontSize: 12.5,
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <strong>
                      {dev.name}
                      {dev.preset ? ` · ${dev.preset}` : ""}
                    </strong>
                    {dev.name !== "EQ Eight" && (
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        title={`Remove ${dev.name}`}
                        onClick={() =>
                          onCmd("remove_device", { track_index: idx, device_name: dev.name, is_return: isReturn })
                        }
                      >
                        ✕
                      </button>
                    )}
                  </div>
                  {dev.macros && ("decay_s" in dev.macros || "delay_sync" in dev.macros) && (
                    <div style={{ marginTop: 6, display: "flex", gap: 8, flexWrap: "wrap", color: "var(--ink-secondary)" }}>
                      {"decay_s" in dev.macros && (
                        <label style={{ fontSize: 12, display: "inline-flex", alignItems: "center", gap: 5 }}>
                          Length
                          <input
                            type="number"
                            step={0.2}
                            min={0.4}
                            max={10}
                            value={Number(dev.macros.decay_s)}
                            className="text-input"
                            style={{ width: 58, padding: "2px 6px", fontSize: 12 }}
                            onChange={(e) =>
                              onCmd("set_effect_macro", {
                                track_index: idx,
                                is_return: isReturn,
                                device_name: dev.name,
                                macro_name: "decay_s",
                                value: parseFloat(e.target.value) || 2.0,
                              })
                            }
                          />
                          sec
                        </label>
                      )}
                      {"delay_sync" in dev.macros && (
                        <label style={{ fontSize: 12, display: "inline-flex", alignItems: "center", gap: 5 }}>
                          Rhythm
                          <select
                            className="select-dark"
                            style={{ padding: "2px 6px", fontSize: 12 }}
                            value={String(dev.macros.delay_sync)}
                            onChange={(e) =>
                              onCmd("set_effect_macro", {
                                track_index: idx,
                                is_return: isReturn,
                                device_name: dev.name,
                                macro_name: "delay_sync",
                                value: e.target.value,
                              })
                            }
                          >
                            <option value="1/4">Quarter note</option>
                            <option value="dotted 1/8">Worship dotted 1/8</option>
                            <option value="1/8">Eighth note</option>
                            <option value="1/16">Sixteenth note</option>
                          </select>
                        </label>
                      )}
                    </div>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
