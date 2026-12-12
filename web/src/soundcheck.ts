import { renderTestTrack, trackRate } from "./testTrack.ts";

// Limits are calibrated for the practice instrumental, not a live room.
export const bands = [
  { name: "Bass", label: "80 Hz", hz: 80, q: 0.91, lo: 45, hi: 122, threshold: -29 },
  { name: "Low mids", label: "280 Hz", hz: 280, q: 1.08, lo: 180, hi: 400, threshold: -33 },
  { name: "Presence", label: "3.2 kHz", hz: 3200, q: 1.15, lo: 2000, hi: 4500, threshold: -43 },
];

export const db = (amplitude: number) => 20 * Math.log10(Math.max(1e-5, amplitude));
export const frequencyX = (hz: number) => Math.log10(hz / 20) / 3;
export const points = 180;
export const frequencies = Float32Array.from({ length: points + 1 }, (_, i) => 20 * 1000 ** (i / points));

// Accumulate linear power over ~650 ms so a single drum hit won't steer the mix.
// Read upstream of the EQ to avoid reacting to our own corrections.
export class Balance {
  private powers = [0, 0, 0, 0];

  measure(spectrum: Float32Array, binHz: number, seconds: number) {
    const power = [0, 0, 0, 0];
    for (let i = 1; i < spectrum.length; i++) {
      const hz = i * binHz;
      const p = 10 ** (spectrum[i] / 10);
      power[3] += p;
      for (let b = 0; b < bands.length; b++) {
        if (hz >= bands[b].lo && hz < bands[b].hi) power[b] += p;
      }
    }
    const weight = 1 - Math.exp(-Math.min(seconds, 0.2) / 0.65);
    return power.map((p, i) => {
      this.powers[i] += weight * (p - this.powers[i]);
      const excess = 10 * Math.log10(this.powers[i]) - (bands[i]?.threshold ?? -24);
      return -Math.min(i === 3 ? 4 : 6, Math.max(0, excess * 0.85));
    });
  }
}

export const emptyFrame = () => ({
  elapsed: 0, gains: [0, 0, 0, 0], peaks: [-100, -100],
  spectrum: new Float32Array(points + 1).fill(-100),
  curve: new Float32Array(points + 1),
});

let music: Float32Array<ArrayBuffer> | undefined;

export class Soundcheck {
  private context = new AudioContext();
  private input = this.context.createAnalyser();
  private output = this.context.createAnalyser();
  private source = this.context.createBufferSource();
  private filters = bands.map(b => new BiquadFilterNode(this.context, {
    type: "peaking", frequency: b.hz, Q: b.q, gain: 0,
  }));
  private trim = this.context.createGain();
  private monitor = this.context.createGain();
  private balance = new Balance();
  private startTime = 0;
  private last = 0;
  private bins = new Float32Array(2048);
  private samples = new Float32Array(4096);
  private magnitude = new Float32Array(points + 1);
  private phase = new Float32Array(points + 1);
  private bypass = false;

  async play(level: number, bypass: boolean) {
    const ctx = this.context;
    await ctx.resume();
    music ??= renderTestTrack();
    const buffer = ctx.createBuffer(1, music.length, trackRate);
    buffer.copyToChannel(music, 0);
    this.source.buffer = buffer;
    this.source.loop = true;
    this.input.fftSize = this.output.fftSize = this.samples.length;
    this.input.smoothingTimeConstant = 0;
    this.output.smoothingTimeConstant = 0.65;
    this.monitor.gain.value = level;
    this.bypass = bypass;
    let tail: AudioNode = this.source.connect(this.input);
    for (const filter of this.filters) tail = tail.connect(filter);
    tail.connect(this.trim).connect(this.output).connect(this.monitor).connect(ctx.destination);
    this.last = this.startTime = ctx.currentTime;
    this.source.start();
  }

  setVolume(level: number) {
    this.monitor.gain.setTargetAtTime(level, this.context.currentTime, 0.02);
  }

  setBypass(bypass: boolean) {
    this.bypass = bypass;
    if (bypass) this.apply([0, 0, 0, 0], 0.015);
  }

  private apply(gains: number[], smoothing: number) {
    const now = this.context.currentTime;
    this.filters.forEach((f, i) => f.gain.setTargetAtTime(gains[i], now, smoothing));
    this.trim.gain.setTargetAtTime(10 ** (gains[3] / 20), now, smoothing);
  }

  private peak(node: AnalyserNode) {
    node.getFloatTimeDomainData(this.samples);
    let max = 0;
    for (const x of this.samples) max = Math.max(max, Math.abs(x));
    return db(max);
  }

  read() {
    const now = this.context.currentTime;
    const result = emptyFrame();
    result.elapsed = now - this.startTime;
    const binHz = this.context.sampleRate / this.input.fftSize;
    this.input.getFloatFrequencyData(this.bins);
    const targets = this.balance.measure(this.bins, binHz, now - this.last);
    this.last = now;
    if (!this.bypass && result.elapsed >= 2) this.apply(targets, 0.36);

    result.peaks = [this.peak(this.input), this.peak(this.output)];
    result.gains = [...this.filters.map(f => f.gain.value), db(this.trim.gain.value)];
    for (const filter of this.filters) {
      filter.getFrequencyResponse(frequencies, this.magnitude, this.phase);
      for (let i = 0; i <= points; i++) result.curve[i] += db(this.magnitude[i]);
    }
    this.output.getFloatFrequencyData(this.bins);
    for (let i = 0; i <= points; i++) {
      const first = Math.round(frequencies[i] / binHz);
      const end = Math.ceil((frequencies[i + 1] ?? 20000) / binHz);
      for (let k = first; k <= Math.min(end, this.bins.length - 1); k++) {
        result.spectrum[i] = Math.max(result.spectrum[i], this.bins[k]);
      }
    }
    return result;
  }

  pause() { return this.context.suspend(); }
  resume() { return this.context.resume(); }
  close() { void this.context.close(); }
}
