import { api } from "./api";
import type { AudioInputSpectrum } from "./types";

export interface BrowserAudioDevice {
  deviceId: string;
  label: string;
}

interface CaptureNode {
  sourceId: string;
  deviceId: string;
  label: string;
  stream: MediaStream;
  ctx: AudioContext;
  analyser: AnalyserNode;
  timeData: Float32Array<ArrayBuffer>;
  freqData: Float32Array<ArrayBuffer>;
  clipUntil: number;
}

const captures = new Map<string, CaptureNode>();
let pumpTimer: number | null = null;
let inflight = false;

export function isBrowserAudioSupported(): boolean {
  return Boolean(
    typeof window !== "undefined" &&
      navigator.mediaDevices &&
      typeof navigator.mediaDevices.getUserMedia === "function",
  );
}

export async function listBrowserAudioInputs(requestPermission = false): Promise<BrowserAudioDevice[]> {
  if (!isBrowserAudioSupported()) return [];

  if (requestPermission) {
    try {
      const tmp = await navigator.mediaDevices.getUserMedia({ audio: true });
      tmp.getTracks().forEach((t) => t.stop());
    } catch {
      // Fall through — enumerateDevices may still return anonymous devices
    }
  }

  const devices = await navigator.mediaDevices.enumerateDevices();
  let idx = 0;
  return devices
    .filter((d) => d.kind === "audioinput")
    .map((d) => {
      idx += 1;
      return {
        deviceId: d.deviceId,
        label: d.label?.trim() || (d.deviceId === "default" ? "Browser Default Mic" : `Browser Audio Input ${idx}`),
      };
    });
}

function linToDbfs(lin: number): number {
  if (!Number.isFinite(lin) || lin <= 1e-5) return -90;
  return Math.max(-90, Math.min(0, 20 * Math.log10(lin)));
}

function dbfsToMeter(db: number): number {
  if (!Number.isFinite(db) || db <= -60) return 0;
  return Math.max(0, Math.min(1, (db + 60) / 60));
}

function analyzeNode(node: CaptureNode) {
  const { analyser, timeData, freqData, ctx } = node;
  analyser.getFloatTimeDomainData(timeData);
  analyser.getFloatFrequencyData(freqData);

  let peak = 0;
  let sumSq = 0;
  for (let i = 0; i < timeData.length; i++) {
    const s = timeData[i];
    const a = Math.abs(s);
    if (a > peak) peak = a;
    sumSq += s * s;
  }
  const rms = Math.sqrt(sumSq / Math.max(1, timeData.length));
  const now = performance.now();
  if (peak >= 0.985) node.clipUntil = now + 1200;

  const peakDbfs = Math.round(linToDbfs(peak) * 10) / 10;
  const rmsDbfs = Math.round(linToDbfs(rms) * 10) / 10;

  const binHz = ctx.sampleRate / analyser.fftSize;
  const bandMax = [-90, -90, -90, -90, -90];
  for (let k = 1; k < freqData.length; k++) {
    const hz = k * binHz;
    const db = freqData[k];
    if (!Number.isFinite(db)) continue;
    let b = -1;
    if (hz >= 20 && hz < 80) b = 0;
    else if (hz >= 80 && hz < 250) b = 1;
    else if (hz >= 250 && hz < 800) b = 2;
    else if (hz >= 800 && hz < 4000) b = 3;
    else if (hz >= 4000 && hz <= 16000) b = 4;
    if (b >= 0 && db > bandMax[b]) bandMax[b] = db;
  }

  const spectrum: AudioInputSpectrum = {
    sub: Math.round(dbfsToMeter(bandMax[0]) * 1000) / 1000,
    low: Math.round(dbfsToMeter(bandMax[1]) * 1000) / 1000,
    low_mid: Math.round(dbfsToMeter(bandMax[2]) * 1000) / 1000,
    high_mid: Math.round(dbfsToMeter(bandMax[3]) * 1000) / 1000,
    high: Math.round(dbfsToMeter(bandMax[4]) * 1000) / 1000,
  };

  let ringingHz: number | null = null;
  if (rmsDbfs > -42) {
    const minBin = Math.max(3, Math.ceil(120 / binHz));
    const maxBin = Math.min(freqData.length - 4, Math.floor(12000 / binHz));
    let bestProm = 0;
    let bestBin = 0;
    for (let k = minBin; k <= maxBin; k++) {
      const v = freqData[k];
      if (v < -38 || v < freqData[k - 1] || v < freqData[k + 1]) continue;
      let sum = 0;
      let cnt = 0;
      for (let off = 4; off <= 16; off++) {
        if (k > off) {
          sum += freqData[k - off];
          cnt += 1;
        }
        if (k + off < freqData.length) {
          sum += freqData[k + off];
          cnt += 1;
        }
      }
      if (cnt > 0) {
        const prom = v - sum / cnt;
        if (prom > bestProm) {
          bestProm = prom;
          bestBin = k;
        }
      }
    }
    if (bestProm >= 15 && bestBin > 0) {
      ringingHz = Math.round(bestBin * binHz);
    }
  }

  return {
    source_id: node.sourceId,
    peak: Math.round(peak * 1000) / 1000,
    average: Math.round(rms * 1000) / 1000,
    peak_dbfs: peakDbfs,
    rms_dbfs: rmsDbfs,
    clipping: now <= node.clipUntil || peak >= 0.985,
    spectrum,
    ringing_hz: ringingHz,
  };
}

function ensurePump() {
  if (pumpTimer !== null) return;
  pumpTimer = window.setInterval(() => {
    if (captures.size === 0) {
      if (pumpTimer !== null) {
        window.clearInterval(pumpTimer);
        pumpTimer = null;
      }
      return;
    }
    if (inflight) return;
    const frames = Array.from(captures.values()).map(analyzeNode);
    if (frames.length === 0) return;
    inflight = true;
    void api
      .ingestBrowserAudio(frames)
      .catch(() => {
        // tolerate transient network hiccups
      })
      .finally(() => {
        inflight = false;
      });
  }, 100);
}

export async function startBrowserCapture(
  sourceId: string,
  deviceId?: string | null,
): Promise<BrowserAudioDevice> {
  if (!isBrowserAudioSupported()) {
    throw new Error(
      "Browser microphone capture requires localhost or HTTPS. Use Native OS Audio Inputs above instead.",
    );
  }
  stopBrowserCapture(sourceId);

  const audioConstraints: MediaTrackConstraints = {
    echoCancellation: false,
    noiseSuppression: false,
    autoGainControl: false,
    ...(deviceId && deviceId !== "default" ? { deviceId: { exact: deviceId } } : {}),
  };

  const stream = await navigator.mediaDevices.getUserMedia({ audio: audioConstraints, video: false });
  const track = stream.getAudioTracks()[0];
  const resolvedLabel = track?.label?.trim() || "Browser Microphone";
  const resolvedId = track?.getSettings?.().deviceId || deviceId || "default";

  const AudioCtx = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
  const ctx = new AudioCtx();
  if (ctx.state === "suspended") {
    await ctx.resume();
  }
  const srcNode = ctx.createMediaStreamSource(stream);
  const analyser = ctx.createAnalyser();
  analyser.fftSize = 1024;
  analyser.smoothingTimeConstant = 0.5;
  srcNode.connect(analyser);

  const node: CaptureNode = {
    sourceId,
    deviceId: resolvedId,
    label: resolvedLabel,
    stream,
    ctx,
    analyser,
    timeData: new Float32Array(new ArrayBuffer(analyser.fftSize * 4)),
    freqData: new Float32Array(new ArrayBuffer(analyser.frequencyBinCount * 4)),
    clipUntil: 0,
  };
  captures.set(sourceId, node);
  ensurePump();

  // If the OS/browser ends the track (e.g. USB mic unplugged), clean up gracefully
  if (track) {
    track.onended = () => {
      stopBrowserCapture(sourceId);
    };
  }

  return { deviceId: resolvedId, label: resolvedLabel };
}

export function stopBrowserCapture(sourceId: string): void {
  const existing = captures.get(sourceId);
  if (!existing) return;
  captures.delete(sourceId);
  existing.stream.getTracks().forEach((t) => t.stop());
  void existing.ctx.close().catch(() => {});
  if (captures.size === 0 && pumpTimer !== null) {
    window.clearInterval(pumpTimer);
    pumpTimer = null;
  }
}

export function isBrowserSourceCapturing(sourceId: string): boolean {
  return captures.has(sourceId);
}

export function syncActiveBrowserCaptures(validEnabledIds: Set<string>): void {
  for (const id of Array.from(captures.keys())) {
    if (!validEnabledIds.has(id)) {
      stopBrowserCapture(id);
    }
  }
}
