import { useRef, useState } from "react";
import { dbToPercent, formatLevel, percentToDb } from "../api";
import type { DiagnosticItem, MeterReading, ReturnState, TrackState } from "../types";

interface Props {
  id: string;
  groupName: string;
  strip: TrackState | ReturnState;
  isReturn: boolean;
  colorHex: string;
  meter: MeterReading;
  liveInputLabel?: string;
  liveInputActive?: boolean;
  selected: boolean;
  touched: boolean;
  issue?: DiagnosticItem;
  onSelect: () => void;
  onVolume: (db: number, preview: boolean) => Promise<void>;
  onMute: (on: boolean) => void;
  onSolo?: (on: boolean) => void;
}

const ticks = [6, 0, -5, -10, -20, -30, -40, -70];
const warnings: Record<string, string> = {
  click_on_main: "In room", live_mic_silent: "Mic off", eq_problem: "Tone",
};

export function ChannelStrip({
  id, groupName, strip, isReturn, colorHex, meter, liveInputLabel, liveInputActive,
  selected, touched, issue, onSelect, onVolume, onMute, onSolo,
}: Props) {
  const [editing, setEditing] = useState(false);
  const [local, setLocal] = useState<number | null>(null);
  const drag = useRef<number | null>(null);
  const lastSent = useRef(0);
  const inFlight = useRef(false);
  const queued = useRef<number | null>(null);
  const db = local ?? strip.volume_db;
  const pct = dbToPercent(db);
  const name = isReturn ? strip.name.replace(/^[A-Z]-/, "") : strip.name;
  const label = `${id} ${name}`;

  let status = groupName === "Click & Playback" ? "Playback" : groupName;
  let tone = "";
  if (meter.clipping) {
    status = "Clip";
    tone = "warn";
  } else if (issue) {
    status = warnings[issue.code] ?? "Check";
    tone = "warn";
  } else if (touched) {
    status = "Updated";
    tone = "changed";
  } else if (strip.output.type === "Ext. Out") {
    status = "In-ears";
    tone = "iem";
  } else if (liveInputLabel) {
    status = liveInputLabel;
    tone = liveInputActive ? "live-in" : "";
  } else if ("input" in strip && strip.input.type === "Ext. In") {
    status = `Mic ${strip.input.channel}`;
  }

  // Keep the last committed position behind any outstanding glide, even on a slow LAN.
  async function send(value: number, preview = false) {
    setLocal(value);
    if (inFlight.current) {
      if (!preview) queued.current = value;
      return;
    }
    inFlight.current = true;
    try {
      await onVolume(value, preview);
      while (queued.current !== null) {
        const final = queued.current;
        queued.current = null;
        await onVolume(final, false);
      }
    } finally {
      inFlight.current = false;
      if (drag.current === null) setLocal(null);
    }
  }

  function finishDrag() {
    if (drag.current === null) return;
    const value = drag.current;
    drag.current = null;
    void send(value);
  }

  return (
    <div className={`strip${selected ? " selected" : ""}${strip.mute ? " muted" : ""}`}>
      <button className="scribble-strip" style={{ borderColor: colorHex }} onClick={onSelect}
        title={`Tone and routing · ${label} · ${groupName}`} aria-label={`Settings for ${label}`} aria-expanded={selected}>
        <span className="channel-id mono">{id}</span>
        <span className="channel-name">{name}</span>
      </button>
      <span className={`strip-pill ${tone}`} title={issue?.message ?? status}>{status}</span>
      <div className="strip-buttons">
        <button className="ms-btn" aria-pressed={strip.mute} aria-label={`Mute ${label}`} onClick={() => onMute(!strip.mute)}>Mute</button>
        <button className="ms-btn" disabled={!onSolo} title={onSolo ? undefined : "Use solo on the desk"} aria-pressed={strip.solo} aria-label={`Solo ${label}`} onClick={() => onSolo?.(!strip.solo)}>Solo</button>
      </div>

      <div className="fader-zone">
        <div className="fader-track-wrap">
          {ticks.map((tick) => (
            <span aria-hidden="true" className={`tick${tick === 0 ? " unity" : ""}`}
              key={tick} style={{ bottom: `${dbToPercent(tick)}%` }}>
              {tick === -70 ? "−∞" : tick === 6 ? "+6" : tick}
            </span>
          ))}
          <div className="fader-slot"><div className="fader-fill" style={{ height: `${pct}%` }} /></div>
          <div className="fader-cap" style={{ bottom: `${pct}%` }} />
          <input type="range" className="fader-input-overlay" min={0} max={100} step="any" value={pct}
            aria-label={`${label} volume`} aria-orientation="vertical" aria-valuetext={formatLevel(db)}
            title="Double-click for 0 dB. Arrows adjust 0.1 dB, Shift + arrows adjust 1 dB."
            onDoubleClick={() => void send(0)}
            onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
            onChange={(e) => {
              const next = Math.round(percentToDb(e.target.valueAsNumber) * 10) / 10;
              drag.current = next;
              setLocal(next);
              const now = performance.now();
              if (now - lastSent.current >= 65) {
                lastSent.current = now;
                void send(next, true);
              }
            }}
            onLostPointerCapture={finishDrag} onPointerUp={finishDrag} onPointerCancel={finishDrag} onBlur={finishDrag}
            onKeyDown={(e) => {
              const step = e.shiftKey ? 1 : 0.1;
              const moves: Record<string, number> = {
                ArrowUp: db + step, ArrowRight: db + step, ArrowLeft: db - step, ArrowDown: db - step,
                Home: -70, End: 6, PageUp: db + 5, PageDown: db - 5,
              };
              if (!Object.hasOwn(moves, e.key)) return;
              e.preventDefault();
              void send(Math.min(6, Math.max(-70, Math.round(moves[e.key] * 10) / 10)));
            }}
          />
        </div>
        <div className="v-meter" aria-hidden="true">
          <div style={{ clipPath: `inset(${100 - Math.max(0, Math.min(1, meter.peak)) * 100}% 0 0)` }} />
        </div>
      </div>

      {editing ? (
        <input className="strip-readout mono" type="number" min={-70} max={6} step={0.1} required
          aria-label={`Set ${label} in dB`} defaultValue={db.toFixed(1)} autoFocus
          onFocus={(e) => e.target.select()} onBlur={() => setEditing(false)}
          onKeyDown={(e) => {
            if (e.key === "Escape") setEditing(false);
            if (e.key === "Enter" && e.currentTarget.reportValidity()) {
              void send(e.currentTarget.valueAsNumber);
              setEditing(false);
            }
          }}/>
      ) : (
        <button className="strip-readout mono" aria-label={`Edit ${label} level, ${formatLevel(db)}`}
          title={`${Math.round(pct)}% · Enter −70 to +6 dB, then press Enter`} onClick={() => setEditing(true)}>
          {formatLevel(db)}
        </button>
      )}
    </div>
  );
}
