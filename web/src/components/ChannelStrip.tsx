import { useRef, useState } from "react";
import { dbToPercent, formatLevel, percentToDb } from "../api";
import type { DiagnosticItem, MeterReading, ReturnState, TrackState } from "../types";

interface Props {
  strip: TrackState | ReturnState;
  isReturn?: boolean;
  colorHex: string;
  meter: MeterReading;
  liveInputLabel?: string | null;
  liveInputActive?: boolean;
  selected: boolean;
  touched: boolean;
  issue?: DiagnosticItem;
  onSelect: () => void;
  onVolume: (db: number) => void;
  onMute: (on: boolean) => void;
  onSolo: (on: boolean) => void;
}

const SEGMENTS = 14;

export function ChannelStrip({
  strip,
  isReturn = false,
  colorHex,
  meter,
  liveInputLabel = null,
  liveInputActive = false,
  selected,
  touched,
  issue,
  onSelect,
  onVolume,
  onMute,
  onSolo,
}: Props) {
  const [dragPct, setDragPct] = useState<number | null>(null);
  const lastSentAt = useRef<number>(0);
  const pct = dragPct ?? dbToPercent(strip.volume_db);
  const litSegs = Math.round(Math.min(1, meter.peak) * SEGMENTS);

  const track = !isReturn ? (strip as TrackState) : null;

  let pillText = "";
  let pillClass = "";
  if (touched) {
    pillText = "Updated";
    pillClass = "changed";
  } else if (issue) {
    pillClass = "warn";
    if (issue.code === "click_on_main") pillText = "⚠ In Room";
    else if (issue.code === "live_mic_silent") pillText = "⚠ Mic Off";
    else if (issue.code === "eq_problem") pillText = "⚠ Tone";
    else pillText = "⚠ Check";
  } else if (isReturn) {
    pillText = "Effect";
  } else if (track?.output.type === "Ext. Out") {
    pillText = "In-Ears";
    pillClass = "iem";
  } else if (liveInputLabel) {
    pillText = liveInputActive ? `● ${liveInputLabel}` : liveInputLabel;
    pillClass = liveInputActive ? "live-in" : "";
  } else if (track?.input.type === "Ext. In") {
    pillText = `Mic ${track.input.channel}`;
  } else {
    pillText = "Track";
  }

  const displayName = isReturn ? strip.name.replace(/^[A-Z]-/, "") : strip.name;

  const handleDragChange = (nextPct: number) => {
    setDragPct(nextPct);
    // Live throttled hardware glide (~15 Hz) so real Behringer/Yamaha/Ableton faders move smoothly in real time
    const now = performance.now();
    if (now - lastSentAt.current >= 65) {
      lastSentAt.current = now;
      onVolume(percentToDb(nextPct));
    }
  };

  const commitDrag = (finalPct: number) => {
    lastSentAt.current = performance.now();
    onVolume(percentToDb(finalPct));
    setDragPct(null);
  };

  return (
    <div
      className={`strip ${selected ? "selected" : ""} ${touched ? "touched" : ""} ${
        strip.mute ? "muted" : ""
      } ${strip.solo ? "soloed" : ""}`}
    >
      <div className="strip-status-row">
        <span className={`strip-pill ${pillClass}`} title={issue?.message ?? pillText}>
          {pillText}
        </span>
      </div>

      <div className="strip-buttons">
        <button
          type="button"
          className={`ms-btn ${strip.mute ? "mute-on" : ""}`}
          aria-pressed={strip.mute}
          onClick={() => onMute(!strip.mute)}
          title={strip.mute ? `Unmute ${displayName}` : `Mute ${displayName}`}
        >
          Mute
        </button>
        <button
          type="button"
          className={`ms-btn ${strip.solo ? "solo-on" : ""}`}
          aria-pressed={strip.solo}
          onClick={() => onSolo(!strip.solo)}
          title={strip.solo ? `Turn off Solo on ${displayName}` : `Listen to only ${displayName}`}
        >
          Solo
        </button>
      </div>

      <div className="fader-zone">
        <div
          className="fader-track-wrap"
          onDoubleClick={() => commitDrag(80)}
          title="Drag fader smoothly — double-click to snap to 80% (unity)"
        >
          <div className="fader-slot">
            <div
              className="fader-fill"
              style={{
                height: `${pct}%`,
                transition: dragPct !== null ? "none" : undefined,
              }}
            />
          </div>
          <div className="fader-unity-tick" />
          <div
            className="fader-cap"
            style={{
              bottom: `${Math.max(4, Math.min(96, pct))}%`,
              transition: dragPct !== null ? "none" : undefined,
            }}
          />
          <input
            type="range"
            min={0}
            max={100}
            step={1}
            value={pct}
            aria-label={`${displayName} volume`}
            className="fader-input-overlay"
            onChange={(e) => handleDragChange(Number(e.target.value))}
            onPointerUp={(e) => commitDrag(Number((e.target as HTMLInputElement).value))}
            onKeyUp={(e) => commitDrag(Number((e.target as HTMLInputElement).value))}
          />
        </div>

        <div className="v-meter" aria-hidden="true">
          {Array.from({ length: SEGMENTS }).map((_, i) => {
            const lit = i < litSegs;
            const cls = !lit ? "" : i >= SEGMENTS - 2 ? "lit-red" : i >= SEGMENTS - 4 ? "lit-amber" : "lit-green";
            return <div key={i} className={`v-seg ${cls}`} />;
          })}
        </div>
      </div>

      <div className="strip-readout mono">
        {dragPct !== null ? (dragPct === 0 ? "Off" : `${dragPct}%`) : formatLevel(strip.volume_db)}
      </div>

      <button
        type="button"
        className="scribble-strip"
        style={{ background: colorHex }}
        onClick={onSelect}
        title={`Tap to adjust ${displayName} tone, balance, reverb, or routing`}
      >
        {displayName}
      </button>
    </div>
  );
}
