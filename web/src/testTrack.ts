// An original 12-bar instrumental. Different sections bring the pad, low bass
// and bright mallets forward so the analyser has a changing signal to work on.
export const trackSeconds = 32;
export const trackRate = 24000;

export function renderTestTrack() {
  const mix = new Float32Array(trackSeconds * trackRate);
  const beat = 60 / 90;
  let seed = 17;
  const noise = () => (seed = seed * 16807 % 2147483647) / 1073741824 - 1;
  const add = (start: number, length: number, sample: (t: number) => number) => {
    const offset = Math.round(start * trackRate * beat);
    for (let i = 0; i < length * trackRate; i++) {
      mix[(offset + i) % mix.length] += sample(i / trackRate);
    }
  };
  const pitch = (note: number) => 2 * Math.PI * 440 * 2 ** ((note - 69) / 12);
  const { sin, exp } = Math;
  const key = (at: number, note: number, gain: number, bright: boolean) => {
    const w = pitch(note);
    add(at, 2.3, t => {
      const x = w * t;
      const body = sin(x + 1.1 * exp(-7 * t) * sin(2 * x)) + 0.26 * sin(2.002 * x);
      const strike = bright ? 0.85 * sin(x * 4.99) * exp(-5 * t) : 0;
      return gain * (1 - exp(-320 * t)) * (body * exp(-2.7 * t) + strike);
    });
  };
  const chords = [
    [38, 54, 57, 61, 64], [33, 52, 57, 59, 61],
    [35, 54, 57, 62, 66], [31, 50, 54, 59, 62],
  ];
  const melody = [[69, 73, 76, 78], [76, 73, 71, 69], [66, 69, 73, 74], [71, 69, 66, 64]];
  for (let bar = 0; bar < 12; bar++) {
    const start = bar * 4;
    const [root, ...chord] = chords[bar % 4];
    const warm = bar < 4 || bar >= 10;
    const bright = bar >= 4 && bar < 9;
    chord.forEach((n, i) => {
      key(start + i * 0.022, n, 0.074, false);
      const w = pitch(n);
      add(start, beat * 4.6, t => {
        const envelope = Math.min(1, t * 3, (beat * 4.6 - t) * 2);
        return (warm ? 0.068 : 0.015) * envelope * (sin(w * t) + 0.7 * sin(w * 1.004 * t));
      });
    });
    melody[bar % 4].forEach((note, i) => {
      const at = start + [0.5, 1.5, 2, 3.25][i];
      key(at, note, bright ? 0.16 : 0.102, bright);
      key(at + 0.75, note, 0.035, bright);
    });
    for (const step of [0, 1.75, 2.5]) {
      const w = pitch(root + (step === 1.75 ? 12 : 0));
      add(start + step, step === 1.75 ? 0.46 : 0.96, t => {
        const envelope = Math.min(1, 80 * t, ((step === 1.75 ? 0.46 : 0.96) - t) * 16);
        return (bar >= 7 ? 0.38 : 0.14) * envelope * exp(-1.8 * t) * (sin(w * t) + 0.24 * sin(2 * w * t));
      });
    }
    for (const step of [0, 2.5]) {
      add(start + step, 0.45, t => 0.37 * sin(340 * t + 13 * (1 - exp(-60 * t))) * exp(-12 * t));
    }
    for (const step of [1, 3]) {
      add(start + step, 0.26, t => (0.13 * sin(1210 * t) + 0.12 * noise()) * exp(-21 * t));
    }
    for (let i = 0; i < 8; i++) {
      add(start + i / 2, 0.09, t => (i % 2 ? 0.08 : 0.034) * noise() * exp(-48 * t));
    }
  }
  let peak = 0;
  for (const v of mix) peak = Math.max(peak, Math.abs(v));
  for (let i = 0; i < mix.length; i++) mix[i] *= 0.88 / peak;
  return mix;
}
