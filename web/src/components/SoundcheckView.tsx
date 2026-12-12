import { useEffect, useRef, useState } from "react";
import { bands, emptyFrame, frequencyX, points, Soundcheck } from "../soundcheck";
import { trackSeconds } from "../testTrack";
import { Brand } from "./Brand";
import "../styles/soundcheck.css";

const ticks = [20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000];
const y = (gain: number) => 20 - gain * 10;
const fmt = (gain: number) => Math.abs(gain) < 0.05 ? "0.0" : gain.toFixed(1).replace("-", "−");
const controls = [...bands, { name: "Level trim", label: "Full mix" }];

function Plot({ frame }: { frame: ReturnType<typeof emptyFrame> }) {
  const path = (a: Float32Array, position: (value: number) => number) =>
    Array.from(a, (v, i) => (i ? "L" : "M") + (1000 * i / points).toFixed(1) + " " + position(v).toFixed(2)).join("");
  return (
    <div className="sc-plot" role="img" aria-label="Live output spectrum and applied EQ response from 20 Hz to 20 kHz">
      <svg viewBox="0 0 1000 100" preserveAspectRatio="none">
        <defs>
          <linearGradient id="sc-fill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" stopColor="#56c2fa" stopOpacity=".55"/>
            <stop offset="1" stopColor="#56c2fa" stopOpacity=".04"/>
          </linearGradient>
        </defs>
        {ticks.map(f => <line key={f} x1={frequencyX(f)*1000} x2={frequencyX(f)*1000} y2="100" />)}
        {[0, -2, -4, -6].map(g => <line key={g} x2="1000" y1={y(g)} y2={y(g)} />)}
        <path d={path(frame.spectrum, v => Math.min(100, Math.max(0, -v * 1.12))) + "L1000 101H0Z"}
          stroke="#5eb8ed" fill="url(#sc-fill)" strokeWidth="1.4" vectorEffect="non-scaling-stroke" />
        <path d={path(frame.curve, y)} stroke="var(--accent-bright)" fill="none" strokeWidth="3" vectorEffect="non-scaling-stroke"/>
      </svg>
      {[0, -2, -4, -6].map(g => <span key={g} className="sc-db" style={{ top: y(g) + "%" }}>{g} dB</span>)}
      {ticks.map(f => <span key={f} className="sc-hz" style={{ left: frequencyX(f)*100 + "%" }}>{f >= 1000 ? f/1000 + "k" : f}</span>)}
      {bands.map(b => {
        const x = frequencyX(b.hz);
        return <span key={b.hz} className="sc-point" style={{ left: x*100 + "%", top: y(frame.curve[Math.round(x*points)]) + "%" }}>{b.label}</span>;
      })}
    </div>
  );
}

export function SoundcheckView({ onClose }: { onClose: () => void }) {
  const engine = useRef<Soundcheck | null>(null);
  const [frame, setFrame] = useState(emptyFrame);
  const [mode, setMode] = useState<"ready" | "starting" | "playing" | "paused">("ready");
  const [bypass, setBypass] = useState(false);
  const [volume, setVolume] = useState(35);
  const [error, setError] = useState("");
  const playing = mode === "playing";
  const elapsed = frame.elapsed % trackSeconds;
  const max = Math.min(...frame.gains);
  const main = controls[frame.gains.indexOf(max)];
  const headline = error || (mode === "ready" ? "Play the track to hear the mix change."
    : mode === "starting" ? "Preparing the track…"
    : mode === "paused" ? "Playback paused"
    : bypass ? "Original mix · EQ and trim bypassed"
    : frame.elapsed < 2 ? "Listening to the original mix…"
    : max > -0.3 ? "Balanced · listening for changes"
    : main === controls[3] ? "Lowering the mix for more headroom"
    : ["Tightening the bass", "Clearing the low mids", "Softening bright keys"][controls.indexOf(main)]);

  const stop = () => {
    engine.current?.close();
    engine.current = null;
    setFrame(emptyFrame());
    setMode("ready");
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") onClose(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  useEffect(() => () => {
    engine.current?.close();
    engine.current = null;
  }, []);

  useEffect(() => {
    if (!playing) return;
    const timer = window.setInterval(() => {
      if (engine.current) setFrame(engine.current.read());
    }, 50);
    return () => clearInterval(timer);
  }, [playing]);

  const toggle = async () => {
    setError("");
    try {
      const current = engine.current;
      if (!current) {
        setMode("starting");
        const next = new Soundcheck();
        engine.current = next;
        await next.play(volume / 100, bypass);
        if (engine.current === next) setMode("playing");
      } else {
        if (playing) await current.pause();
        else await current.resume();
        if (engine.current === current) setMode(playing ? "paused" : "playing");
      }
    } catch {
      stop();
      setError("Playback failed. Check this device’s audio output and try again.");
    }
  };

  return (
    <main className="soundcheck">
      <header><Brand/><span>Practice Rig</span><button className="btn btn-sm" onClick={onClose}>Back to board</button></header>
      <div className="sc-body">
        <div className="sc-title">
          <div><h1>Live EQ</h1><p role="status">{headline}</p></div>
          <div className="sc-switch" role="group" aria-label="Compare sound">
            {["Original", "Auto EQ"].map((label, i) =>
              <button key={label} disabled={mode === "starting" || mode === "paused"} aria-pressed={bypass === (i === 0)}
                onClick={() => { setBypass(i === 0); engine.current?.setBypass(i === 0); }}>{label}</button>)}
          </div>
        </div>
        <div className="sc-panel">
          <div className="sc-legend"><span>Output spectrum</span><span>EQ curve</span><small>{playing ? "Live" : mode === "paused" ? "Paused" : "Ready"}</small></div>
          <Plot frame={frame} />
          <div className="sc-bands">
            {controls.map((b, i) => (
              <div key={b.name}>
                <div>{b.name} <small>{b.label}</small></div>
                <strong>{fmt(frame.gains[i])} <small>dB</small></strong>
                <div className="sc-rail"><div style={{ width: Math.min(100, -frame.gains[i] / (i === 3 ? 4 : 6) * 100) + "%" }} /></div>
              </div>
            ))}
          </div>
        </div>
        <div className="sc-player">
          <button className="btn btn-primary" disabled={mode === "starting"} onClick={toggle}>
            <svg width="14" height="14" viewBox="0 0 14 14" fill="currentColor" aria-hidden="true">
              <path d={playing ? "M2 1h4v12H2ZM9 1h4v12H9Z" : "M2 1 13 7 2 13Z"} />
            </svg>
            {playing ? "Pause" : mode === "paused" ? "Resume" : "Play test track"}
          </button>
          <button className="btn" disabled={!engine.current || mode === "starting"} onClick={stop}>Stop</button>
          <div className="sc-track">
            <div><b>First Light</b><span>90 BPM · Loop</span><time>0:{String(Math.floor(elapsed)).padStart(2, "0")} / 0:{trackSeconds}</time></div>
            <div className="sc-rail"><div style={{ width: elapsed / trackSeconds * 100 + "%" }} /></div>
          </div>
          <label>Volume <input type="range" min="0" max="100" value={volume} onChange={e => {
            const v = Number(e.target.value);
            setVolume(v);
            engine.current?.setVolume(v / 100);
          }} /></label>
        </div>
        <footer>
          <span>Local audio only · No changes to the board</span>
          <span className="mono">{["In", "Out"].map((label, i) => <span key={label}>{label} {frame.peaks[i] < -90 ? "−∞" : fmt(frame.peaks[i])} dBFS</span>)}</span>
        </footer>
      </div>
    </main>
  );
}
