import { useState } from "react";
import { waitingForMidi } from "../connections";
import { Brand } from "./Brand";
import type { AppStatePayload, AudioInputMeterReading, MeterReading, SettingsTabId } from "../types";

interface Props {
  state: AppStatePayload;
  masterMeter: MeterReading;
  audioInputMeters?: AudioInputMeterReading[];
  midiPulse: boolean;
  onPlayToggle: () => void;
  onTempoChange: (bpm: number) => void;
  onUndo: () => void;
  onOpenGear: () => void;
  onOpenSettings: (tab: SettingsTabId) => void;
  onOpenHelp: () => void;
}

const BACKEND_LABELS: Record<string, string> = {
  simulated: "Practice Rig",
  ableton: "Ableton Live",
  x32: "Behringer X32 / M32",
  xair: "Behringer X-Air",
  wing: "Behringer WING",
  yamaha_rcp: "Yamaha Console",
  ah_sq: "Allen & Heath SQ",
  ah_qu: "Allen & Heath Qu",
  ah_avantis: "Allen & Heath Avantis",
  soundcraft_ui: "Soundcraft Ui",
  osc_generic: "OSC Console",
};

export function HeaderBar({
  state,
  masterMeter,
  audioInputMeters,
  midiPulse,
  onPlayToggle,
  onTempoChange,
  onUndo,
  onOpenSettings,
  onOpenGear,
  onOpenHelp,
}: Props) {
  const { live } = state;
  const [bpmDraft, setBpmDraft] = useState<string | null>(null);
  const playingSong = live.scenes.find((s) => s.is_playing);

  const commitBpm = () => {
    if (bpmDraft === null) return;
    const parsed = parseFloat(bpmDraft);
    setBpmDraft(null);
    if (!Number.isNaN(parsed) && parsed >= 20 && parsed <= 300) {
      onTempoChange(parsed);
    }
  };

  const baseName = BACKEND_LABELS[live.backend] ?? live.backend;
  const rigLabel = live.connected ? baseName : `${baseName} (Offline)`;
  const retryMidi = waitingForMidi(state.midi);
  const midiConnected = Boolean(state.midi?.connected_input || state.midi?.connected_output);

  const audioSummary = state.audio_inputs;
  const liveAudioCount = audioInputMeters
    ? audioInputMeters.filter((m) => m.active).length
    : (audioSummary?.active_count ?? 0);
  const totalAudioCount = audioSummary?.total_count ?? 0;
  const audioPeak = audioInputMeters
    ? audioInputMeters.reduce((acc, m) => Math.max(acc, m.peak), 0)
    : (audioSummary?.max_peak ?? 0);
  const audioClipping = audioInputMeters
    ? audioInputMeters.some((m) => m.clipping)
    : Boolean(audioSummary?.clipping);
  const audioLamp = audioClipping
    ? "red"
    : liveAudioCount > 0
      ? "green"
      : totalAudioCount > 0
        ? "amber"
        : "";
  const audioPillLabel =
    liveAudioCount > 0
      ? liveAudioCount === 1
        ? "Audio In Live"
        : `Audio In (${liveAudioCount})`
      : totalAudioCount > 0
        ? `Audio In (${totalAudioCount})`
        : "Audio In";

  return (
    <header className="header-bar">
      <Brand />
      <div className="connections">
        <button
          type="button"
          className="status-pill status-pill-btn"
          onClick={live.backend === "simulated" || !live.connected ? onOpenGear : () => onOpenSettings("console")}
          title={
            live.backend_error ??
            (live.backend === "simulated"
              ? "Safe practice rig — click to connect Behringer, Yamaha, Allen & Heath, Soundcraft, or Ableton."
              : `Connected to ${baseName} — click to configure console`)
          }
        >
          <span className={`lamp ${live.connected ? "green" : "red"}`} />
          <span className="rig-name">{rigLabel}</span>
        </button>

        <button
          type="button"
          className="status-pill status-pill-btn"
          aria-label={audioPillLabel}
          onClick={() => onOpenSettings("audio")}
          title={
            liveAudioCount > 0
              ? `${liveAudioCount} live audio input(s) active — click to manage local mic, USB interfaces, and virtual audio inputs`
              : audioSummary?.default_mic
                ? `Local mic ready (${audioSummary.default_mic}) — click to enable live audio inputs`
                : "Configure local microphone, USB audio interfaces, virtual loopback, or browser audio inputs"
          }
        >
          <span className={`lamp ${audioLamp}`} />
          <span className="input-name">{audioPillLabel}</span>
          <span className="input-short">Audio {liveAudioCount || totalAudioCount || ""}</span>
          {liveAudioCount > 0 && (
            <span className="pill-mini-meter" aria-hidden="true">
              <span
                className={`pill-mini-fill ${audioClipping ? "clip" : ""}`}
                style={{ width: `${Math.min(100, Math.round(audioPeak * 100))}%` }}
              />
            </span>
          )}
        </button>

        <button
          type="button"
          className={`status-pill status-pill-btn ${midiPulse ? "midi-active-flash" : ""}`}
          aria-label={retryMidi ? "Retrying MIDI connection" : midiConnected ? "MIDI connected" : "MIDI off"}
          onClick={retryMidi || !midiConnected ? onOpenGear : () => onOpenSettings("midi")}
          title={
            retryMidi ? "Check saved MIDI ports" : midiConnected
              ? `MIDI connected (${state.midi?.connected_input || state.midi?.connected_output}) — click to configure`
              : "Connect a MIDI fader controller or USB-MIDI console"
          }
        >
          <span className={`lamp ${retryMidi || midiPulse ? "amber" : midiConnected ? "green" : ""}`} />
          MIDI{retryMidi ? " retrying" : !midiConnected && <span className="midi-off">Off</span>}
        </button>
      </div>

      <div className="transport-group">
        <button
          type="button"
          className={`btn btn-transport ${live.is_playing ? "btn-playing" : "btn-play-idle"}`}
          title={live.is_playing && playingSong ? "Stop " + playingSong.name : undefined}
          onClick={onPlayToggle}
          disabled={!live.connected}
        >
          <svg width="12" height="12" viewBox="0 0 12 12" fill="currentColor" aria-hidden="true">
            {live.is_playing ? <rect x="1" y="1" width="10" height="10" rx="1" /> : <path d="M2 1 11 6 2 11Z" />}
          </svg>
          {live.is_playing ? "Stop" : "Play"}
          {live.is_playing && playingSong && <span className="transport-song">{playingSong.name}</span>}
        </button>

        <div className="bpm-box" title="Song tempo (beats per minute)">
          <input
            aria-label="Tempo BPM"
            className="bpm-input"
            value={bpmDraft ?? String(Math.round(live.tempo))}
            onChange={(e) => setBpmDraft(e.target.value)}
            onBlur={commitBpm}
            onKeyDown={(e) => e.key === "Enter" && commitBpm()}
          />
          <span className="bpm-label">BPM</span>
        </div>

        <div className="master-meter-mini" title="Main sanctuary speaker output level">
          <span className="meter-caption">ROOM</span>
          <div className="meter-bar-horiz">
            <div
              className="meter-fill-horiz"
              style={{ width: `${Math.min(100, Math.round(masterMeter.peak * 100))}%` }}
            />
          </div>
          {masterMeter.clipping && <span className="lamp red" title="Main speakers clipping!" />}
        </div>
      </div>

      <div className="header-actions">
        <button
          type="button"
          className="btn btn-ghost btn-sm"
          onClick={onUndo}
          disabled={!live.connected}
          title="Undo the last change on the sound board"
        >
          <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M5.5 2 2 5.5 5.5 9M2 5.5h8a4 4 0 0 1 0 8H7"/>
          </svg>
          Undo
        </button>

        <button
          type="button"
          className="btn btn-sm"
          onClick={() => onOpenSettings("ai")}
          title="Settings: AI Accounts, Sound Console, MIDI & Church Wi-Fi"
        >
          <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
            <path d="M2 5h3m4 0h5M2 11h6m4 0h2"/>
            <circle cx="7" cy="5" r="2"/><circle cx="10" cy="11" r="2"/>
          </svg>
          Settings
        </button>

        <button
          type="button"
          className="btn btn-ghost btn-icon"
          onClick={onOpenHelp}
          aria-label="How NaveMix works"
          title="Quick guide"
        >
          ?
        </button>
      </div>
    </header>
  );
}
