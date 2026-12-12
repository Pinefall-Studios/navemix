import { useRef, useState } from "react";
import type { EqBand, EqFilterType, EqState } from "../types";

interface Props {
  eq: EqState | null;
  backend?: string;
  onUpdateBand: (band: number, patch: Partial<EqBand>) => void;
  onFlatten: () => void;
}

const MIN_HZ = 20;
const MAX_HZ = 20000;
const MIN_DB = -15;
const MAX_DB = 15;
const W = 440;
const H = 136;
const PAD_X = 16;
const PAD_Y = 14;

function freqToX(hz: number): number {
  const frac = Math.log10(Math.max(MIN_HZ, Math.min(MAX_HZ, hz)) / MIN_HZ) / Math.log10(MAX_HZ / MIN_HZ);
  return PAD_X + frac * (W - PAD_X * 2);
}

function xToFreq(x: number): number {
  const frac = Math.max(0, Math.min(1, (x - PAD_X) / (W - PAD_X * 2)));
  return Math.round(MIN_HZ * Math.pow(MAX_HZ / MIN_HZ, frac));
}

function dbToY(db: number): number {
  const frac = (MAX_DB - Math.max(MIN_DB, Math.min(MAX_DB, db))) / (MAX_DB - MIN_DB);
  return PAD_Y + frac * (H - PAD_Y * 2);
}

function yToDb(y: number): number {
  const frac = Math.max(0, Math.min(1, (y - PAD_Y) / (H - PAD_Y * 2)));
  return Math.round((MAX_DB - frac * (MAX_DB - MIN_DB)) * 10) / 10;
}

function bandResponseDb(b: EqBand, hz: number): number {
  if (!b.on || hz <= 0 || b.freq_hz <= 0) return 0;
  const ratio = hz / b.freq_hz;
  if (b.type === "bell") {
    const oct = Math.log2(ratio);
    const bw = Math.max(0.15, 1.4 / Math.max(b.q, 0.2));
    return b.gain_db / (1 + Math.pow(oct / (bw * 0.5), 2));
  }
  if (b.type === "notch") {
    const oct = Math.log2(ratio);
    const bw = Math.max(0.08, 0.8 / Math.max(b.q, 0.5));
    return -24 / (1 + Math.pow(oct / (bw * 0.35), 2));
  }
  if (b.type === "low shelf") {
    const x = Math.log2(ratio) * Math.max(1.2, b.q * 2);
    return b.gain_db / (1 + Math.exp(Math.max(-30, Math.min(30, x))));
  }
  if (b.type === "high shelf") {
    const x = Math.log2(ratio) * Math.max(1.2, b.q * 2);
    return b.gain_db / (1 + Math.exp(Math.max(-30, Math.min(30, -x))));
  }
  if (b.type === "low cut" || b.type === "low cut 48") {
    if (ratio >= 1) return 0;
    const slope = b.type === "low cut 48" ? 48 : 12;
    return Math.max(-30, -slope * -Math.log2(ratio));
  }
  if (b.type === "high cut" || b.type === "high cut 48") {
    if (ratio <= 1) return 0;
    const slope = b.type === "high cut 48" ? 48 : 12;
    return Math.max(-30, -slope * Math.log2(ratio));
  }
  return 0;
}

const FILTER_LABELS: [EqFilterType, string][] = [
  ["low cut", "Low Cut (Rumble)"],
  ["low shelf", "Bass Shelf"],
  ["bell", "Tone Bell"],
  ["high shelf", "Treble Shelf"],
  ["high cut", "High Cut"],
  ["notch", "Narrow Cut"],
  ["low cut 48", "Steep Low Cut"],
  ["high cut 48", "Steep High Cut"],
];

export function EqCurveEditor({ eq, backend, onUpdateBand, onFlatten }: Props) {
  const ui = backend === "soundcraft_ui";
  const fourBands = ui || backend === "x32";
  const svgRef = useRef<SVGSVGElement>(null);
  const [selectedBand, setSelectedBand] = useState<number>(1);
  const [dragging, setDragging] = useState<number | null>(null);
  const [localPos, setLocalPos] = useState<{ band: number; freq_hz: number; gain_db: number } | null>(null);

  const bands: EqBand[] = (eq?.bands || []).map((b) =>
    localPos && localPos.band === b.band ? { ...b, freq_hz: localPos.freq_hz, gain_db: localPos.gain_db, on: true } : b
  );

  const pts: string[] = [];
  for (let i = 0; i <= 90; i++) {
    const x = PAD_X + (i / 90) * (W - PAD_X * 2);
    const hz = xToFreq(x);
    const totalDb = bands.reduce((acc, b) => acc + bandResponseDb(b, hz), 0);
    pts.push(`${i === 0 ? "M" : "L"}${x.toFixed(1)},${dbToY(totalDb).toFixed(1)}`);
  }
  const curvePath = pts.join(" ");
  const zeroY = dbToY(0);
  const fillPath = `${curvePath} L${W - PAD_X},${zeroY.toFixed(1)} L${PAD_X},${zeroY.toFixed(1)} Z`;
  const activeBand = bands.find((b) => b.band === selectedBand) || bands[0];

  const coordsFromPointer = (clientX: number, clientY: number) => {
    const svg = svgRef.current;
    if (!svg) return null;
    const rect = svg.getBoundingClientRect();
    const x = ((clientX - rect.left) / rect.width) * W;
    const y = ((clientY - rect.top) / rect.height) * H;
    return { freq_hz: xToFreq(x), gain_db: Math.max(-12, Math.min(9, yToDb(y))) };
  };

  return (
    <div>
      {/* One-tap volunteer tone fixes */}
      <div className="tone-presets">
        {!ui && <button
          type="button"
          className="tone-chip"
          onClick={() => onUpdateBand(1, { on: true, type: "low cut", freq_hz: 100 })}
        >
          Cut Rumble
        </button>}
        <button
          type="button"
          className="tone-chip"
          onClick={() => onUpdateBand(3, { on: true, type: "bell", freq_hz: 280, gain_db: -2.5, q: 1.3 })}
        >
          Fix Muddy
        </button>
        <button
          type="button"
          className="tone-chip"
          onClick={() => onUpdateBand(fourBands ? 4 : 5, { on: true, type: "bell", freq_hz: 3000, gain_db: -2.0, q: 1.6 })}
        >
          Less Harsh
        </button>
        <button
          type="button"
          className="tone-chip"
          onClick={() => onUpdateBand(fourBands ? 4 : 6, { on: true, type: "bell", freq_hz: 3800, gain_db: 2.0, q: 1.2 })}
        >
          More Clarity
        </button>
        <button type="button" className="tone-chip" onClick={onFlatten} style={{ color: "var(--ink-secondary)" }}>
          Reset Flat
        </button>
      </div>

      <div className="eq-box">
        <svg
          ref={svgRef}
          className="eq-svg"
          viewBox={`0 0 ${W} ${H}`}
          onPointerMove={(e) => {
            if (dragging === null) return;
            const pos = coordsFromPointer(e.clientX, e.clientY);
            if (pos) setLocalPos({ band: dragging, ...pos });
          }}
          onPointerUp={() => {
            if (dragging !== null && localPos) {
              onUpdateBand(dragging, { on: true, freq_hz: localPos.freq_hz, gain_db: localPos.gain_db });
            }
            setDragging(null);
            setLocalPos(null);
          }}
        >
          {/* Plain-English frequency zones */}
          {[
            [80, "Bass"],
            [300, "Warmth"],
            [1200, "Mid"],
            [3500, "Clarity"],
            [10000, "Air"],
          ].map(([hz, label]) => (
            <g key={hz as number}>
              <line
                x1={freqToX(hz as number)}
                y1={PAD_Y}
                x2={freqToX(hz as number)}
                y2={H - PAD_Y - 4}
                stroke="rgba(255,255,255,0.06)"
                strokeWidth="1"
              />
              <text x={freqToX(hz as number)} y={H - 2} fill="#6f7b8b" fontSize="9.5" textAnchor="middle">
                {label}
              </text>
            </g>
          ))}

          <line
            x1={PAD_X}
            y1={zeroY}
            x2={W - PAD_X}
            y2={zeroY}
            stroke="rgba(255,255,255,0.16)"
            strokeWidth="1"
            strokeDasharray="3 3"
          />

          <path d={fillPath} fill="rgba(245, 176, 65, 0.12)" />
          <path d={curvePath} fill="none" stroke="#f5b041" strokeWidth="2.2" />

          {bands.map((b) => {
            const cx = freqToX(b.freq_hz);
            const cy = b.type.includes("cut") ? zeroY : dbToY(b.gain_db);
            const isSel = b.band === selectedBand;
            return (
              <g
                key={b.band}
                style={{ cursor: "grab", opacity: b.on || isSel ? 1 : 0.45 }}
                onPointerDown={(e) => {
                  (e.target as Element).setPointerCapture(e.pointerId);
                  setSelectedBand(b.band);
                  setDragging(b.band);
                  setLocalPos({ band: b.band, freq_hz: b.freq_hz, gain_db: b.gain_db });
                }}
              >
                <circle
                  cx={cx}
                  cy={cy}
                  r={isSel ? 8.5 : 6.5}
                  fill={b.on ? "#f5b041" : "#232b37"}
                  stroke={isSel ? "#fff" : "#9ba5b5"}
                  strokeWidth={isSel ? 2 : 1.2}
                />
                <text
                  x={cx}
                  y={cy + 3.2}
                  textAnchor="middle"
                  fontSize="8.5"
                  fontWeight="700"
                  fill={b.on ? "#14171d" : "#a1acb9"}
                  pointerEvents="none"
                >
                  {b.band}
                </text>
              </g>
            );
          })}
        </svg>

        {activeBand && (
          <div style={{ display: "flex", gap: 10, alignItems: "center", flexWrap: "wrap", marginTop: 6, fontSize: 12 }}>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 5, cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={activeBand.on}
                onChange={(e) => onUpdateBand(activeBand.band, { on: e.target.checked })}
              />
              Band {activeBand.band} On
            </label>
            {ui ? <span>Bell</span> : <select
              className="select-dark"
              style={{ padding: "3px 7px", fontSize: 12 }}
              value={activeBand.type}
              onChange={(e) => onUpdateBand(activeBand.band, { on: true, type: e.target.value as EqFilterType })}
            >
              {FILTER_LABELS.filter(([val]) => backend !== "x32" || (val !== "notch" && !val.endsWith("48"))).map(([val, label]) => (
                <option key={val} value={val}>
                  {label}
                </option>
              ))}
            </select>}
            <span className="mono" style={{ color: "var(--ink-secondary)" }}>
              {activeBand.freq_hz >= 1000
                ? `${(activeBand.freq_hz / 1000).toFixed(1)} kHz`
                : `${Math.round(activeBand.freq_hz)} Hz`}
            </span>
            {!activeBand.type.includes("cut") && (
              <span className="mono" style={{ color: "var(--ink-secondary)" }}>
                {activeBand.gain_db >= 0 ? "+" : ""}
                {activeBand.gain_db.toFixed(1)} dB
              </span>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
