import { useState } from "react";
import type { AppStatePayload, MeterReading } from "../types";

interface Props {
  state: AppStatePayload;
  masterMeter: MeterReading;
  onPlayToggle: () => void;
  onTempoChange: (bpm: number) => void;
  onUndo: () => void;
  onOpenHelp: () => void;
}

export function HeaderBar({
  state,
  masterMeter,
  onPlayToggle,
  onTempoChange,
  onUndo,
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

  const rigLabel = !live.connected
    ? "Rig Offline"
    : live.backend === "simulated"
      ? "Practice Rig"
      : live.backend === "ableton"
        ? "Ableton Live"
        : "X32 Console";

  return (
    <header className="header-bar">
      <div className="brand-group">
        <div className="brand-mark" aria-hidden="true">
          <svg width="16" height="16" viewBox="0 0 16 16" fill="none">
            <rect x="2" y="7" width="2.4" height="7" rx="1.2" fill="currentColor" />
            <rect x="6.8" y="2.5" width="2.4" height="11.5" rx="1.2" fill="currentColor" />
            <rect x="11.6" y="5" width="2.4" height="9" rx="1.2" fill="currentColor" />
          </svg>
        </div>
        <div>
          <div className="brand-title">HolySound</div>
        </div>
        <span
          className="status-pill"
          title={
            live.backend_error ??
            (live.backend === "simulated"
              ? "Safe practice rig — try anything freely before connecting Ableton or your mixer."
              : `Connected to ${rigLabel}`)
          }
        >
          <span className={`lamp ${live.connected ? "green" : "red"}`} />
          {rigLabel}
        </span>
      </div>

      <div className="transport-group">
        <button
          type="button"
          className={`btn btn-transport ${live.is_playing ? "btn-playing" : "btn-play-idle"}`}
          onClick={onPlayToggle}
          disabled={!live.connected}
        >
          {live.is_playing ? (
            <>
              <span>■</span> Stop{playingSong ? ` · ${playingSong.name}` : ""}
            </>
          ) : (
            <>
              <span>▶</span> Play
            </>
          )}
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

        <button
          type="button"
          className="btn btn-ghost btn-sm"
          onClick={onUndo}
          disabled={!live.connected}
          title="Undo the last change on the sound board"
        >
          ↺ Undo
        </button>

        <button
          type="button"
          className="btn btn-ghost btn-icon"
          onClick={onOpenHelp}
          aria-label="How HolySound works"
          title="Quick guide"
        >
          ?
        </button>
      </div>
    </header>
  );
}
