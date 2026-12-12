import type {
  AIAccountsPayload,
  AppStatePayload,
  AudioInputRole,
  AudioInputSpectrum,
  AudioInputStatusPayload,
  AudioSourceKind,
  ChannelSelection,
  ConsoleConfigPayload,
  ConsoleProbeResult,
  ConsoleSettings,
  DiscoveredConsole,
  FolderListing,
  MidiMapping,
  MidiStatusPayload,
  MidiTargetAction,
  NetworkInfoPayload,
} from "./types";

const FADER_LAW: [number, number][] = [
  [-70, 0],
  [-50, 8],
  [-40, 16],
  [-30, 28],
  [-20, 42],
  [-10, 60],
  [-5, 70],
  [0, 80],
  [6, 100],
];

export function dbToPercent(db: number): number {
  if (db <= -70) return 0;
  if (db >= 6) return 100;
  for (let i = 0; i < FADER_LAW.length - 1; i++) {
    const [d0, p0] = FADER_LAW[i];
    const [d1, p1] = FADER_LAW[i + 1];
    if (db >= d0 && db <= d1) {
      return p0 + ((db - d0) / (d1 - d0)) * (p1 - p0);
    }
  }
  return 80;
}

export function percentToDb(pct: number): number {
  if (pct <= 0) return -70;
  if (pct >= 100) return 6;
  for (let i = 0; i < FADER_LAW.length - 1; i++) {
    const [d0, p0] = FADER_LAW[i];
    const [d1, p1] = FADER_LAW[i + 1];
    if (pct >= p0 && pct <= p1) {
      return Math.round((d0 + ((pct - p0) / (p1 - p0)) * (d1 - d0)) * 100) / 100;
    }
  }
  return 0;
}

export function formatLevel(db: number): string {
  return db <= -70 ? "Off" : `${db > 0 ? "+" : ""}${db.toFixed(1)} dB`;
}

export function formatPan(pan: number): string {
  if (Math.abs(pan) < 0.03) return "Centre";
  const pct = Math.round(Math.abs(pan) * 100);
  return pan < 0 ? `${pct}% L` : `${pct}% R`;
}

export function boothPin(): string | null {
  return localStorage.getItem("navemix-pin") ?? localStorage.getItem("holysound-pin");
}

export function saveBoothPin(pin: string) {
  localStorage.setItem("navemix-pin", pin);
  localStorage.removeItem("holysound-pin");
}

function pinHeader(): Record<string, string> {
  const pin = boothPin();
  return pin ? { "X-NaveMix-Pin": pin } : {};
}

export class ApiError extends Error {
  status: number;
  constructor(message: string, status: number) {
    super(message);
    this.status = status;
  }
}

async function req<T>(path: string, body?: unknown): Promise<T> {
  const init: RequestInit = body !== undefined
    ? {
        method: "POST",
        headers: { "Content-Type": "application/json", ...pinHeader() },
        body: JSON.stringify(body),
      }
    : { method: "GET", headers: pinHeader() };

  const res = await fetch(path, init);
  if (!res.ok) {
    let msg = `Request failed (${res.status})`;
    try {
      const data = await res.json();
      if (data?.error) msg = data.error;
    } catch {
      // keep fallback
    }
    throw new ApiError(msg, res.status);
  }
  return res.json();
}

export const api = {
  finishSetup: () => req<{ ok: boolean }>("/api/setup/finish", {}),
  getState: () => req<AppStatePayload>("/api/state"),
  chat: (message: string) => req<AppStatePayload>("/api/chat", { message }),
  applyProposal: (id: string) => req<AppStatePayload>(`/api/proposals/${id}/apply`, {}),
  dismissProposal: (id: string) => req<AppStatePayload>(`/api/proposals/${id}/dismiss`, {}),
  runExpert: (goal = "") =>
    req<AppStatePayload & { expert: { ok: boolean; applied: number; summary: string } }>("/api/expert", { goal }),
  liveCmd: (cmd: string, args: Record<string, unknown> = {}) =>
    req<{ result: unknown; state?: AppStatePayload }>("/api/live", { cmd, args }),
  songMix: (payload: { op: string; song?: string | null; label?: string; checkpoint_id?: string }) =>
    req<AppStatePayload>("/api/song-mix", payload),
  updateRoom: (payload: { add?: string[]; remove?: number[] }) => req<AppStatePayload>("/api/room", payload),
  moveFolder: (track: string, folder: string) => req<AppStatePayload>("/api/track-folder", { track, folder }),
  setTrackKey: (track: string, follows: boolean) => req<AppStatePayload>("/api/track-key", { track, follows }),
  browseFolders: (path?: string) =>
    req<FolderListing>(path ? `/api/folders?path=${encodeURIComponent(path)}` : "/api/folders"),
  importFolder: (folder: string, note = "") => req<{ state: AppStatePayload }>("/api/import", { folder, note }),
  resetChat: () => req<AppStatePayload>("/api/reset", {}),

  // AI Accounts & Official CLI Subscriptions
  getAIAccounts: (refresh = false) =>
    req<AIAccountsPayload>(refresh ? "/api/ai/accounts?refresh=1" : "/api/ai/accounts"),
  updateAIConfig: (payload: {
    provider?: string;
    model?: string;
    api_keys?: Record<string, string | null>;
    gloo_tradition?: string;
  }) => req<{ accounts: AIAccountsPayload; state: AppStatePayload }>("/api/ai/config", payload),
  launchAILogin: (provider: string) =>
    req<{ started: boolean; message: string; command: string }>("/api/ai/login", { provider }),
  logoutAI: (provider: string) =>
    req<{ result: { ok: boolean; message: string }; accounts: AIAccountsPayload; state: AppStatePayload }>(
      "/api/ai/logout",
      { provider },
    ),
  testAIConnection: () =>
    req<{ ok: boolean; provider: string; model: string; elapsed_ms: number; reply: string }>("/api/ai/test", {}),

  // Sound Console & Discovery
  getConsoleConfig: () => req<ConsoleConfigPayload>("/api/console/config"),
  updateConsoleConfig: (payload: ConsoleSettings, fromPractice = false) =>
    req<{ console: ConsoleConfigPayload; state: AppStatePayload }>("/api/console/config", { ...payload, require_connection: true, from_practice: fromPractice }),
  testConsoleConnection: (payload: { backend: string; host: string; port: number }) =>
    req<ConsoleProbeResult>("/api/console/test", payload),
  scanNetworkConsoles: () => req<{ discovered: DiscoveredConsole[] }>("/api/console/scan", {}),

  // MIDI Controller & Hardware Bridge
  getMidiStatus: () => req<MidiStatusPayload>("/api/midi/status"),
  updateMidiConfig: (payload: {
    only_if_unset?: boolean;
    input_port?: string | null;
    output_port?: string | null;
    profile?: string;
    mirror_output?: boolean;
    mappings?: MidiMapping[];
    reset_profile_mappings?: boolean;
  }) => req<{ midi: MidiStatusPayload; state: AppStatePayload }>("/api/midi/config", payload),
  midiLearn: (
    payload:
      | { cancel: true }
      | { label: string; action: MidiTargetAction; track_index?: number | null; scene_index?: number | null },
  ) => req<MidiStatusPayload>("/api/midi/learn", payload),
  testMidiOutput: () => req<{ ok: boolean; message: string }>("/api/midi/test", {}),

  // Church Wi-Fi / LAN Remote Access
  getNetworkInfo: () => req<NetworkInfoPayload>("/api/network/info"),
  updateNetworkConfig: (payload: { pin_enabled?: boolean; pin?: string; regenerate_pin?: boolean; sharing?: boolean }) =>
    req<NetworkInfoPayload>("/api/network/config", payload),

  // Multi-Source Live Audio Inputs (Local Mic, USB Interfaces, Virtual/Loopback, Browser)
  getAudioStatus: () => req<AudioInputStatusPayload>("/api/audio/status"),
  rescanAudioDevices: () =>
    req<{ audio: AudioInputStatusPayload; state: AppStatePayload }>("/api/audio/rescan", {}),
  enableLocalMic: (route_to_track?: string) =>
    req<{ source: unknown; audio: AudioInputStatusPayload; state: AppStatePayload }>(
      "/api/audio/sources/quick-mic",
      route_to_track ? { route_to_track } : {},
    ),
  addAudioSource: (payload: {
    label?: string;
    kind?: AudioSourceKind;
    device_id?: string | null;
    device_name?: string;
    channel_mode?: ChannelSelection;
    channel?: number;
    gain_db?: number;
    enabled?: boolean;
    role?: AudioInputRole;
    route_to_track?: string | null;
  }) =>
    req<{ source: { id: string; label: string }; audio: AudioInputStatusPayload; state: AppStatePayload }>(
      "/api/audio/sources",
      payload,
    ),
  updateAudioSource: (
    id: string,
    patch: {
      label?: string;
      device_id?: string | null;
      device_name?: string;
      channel_mode?: ChannelSelection;
      channel?: number;
      gain_db?: number;
      enabled?: boolean;
      muted?: boolean;
      role?: AudioInputRole;
      route_to_track?: string | null;
    },
  ) =>
    req<{ source: unknown; audio: AudioInputStatusPayload; state: AppStatePayload }>(
      `/api/audio/sources/${encodeURIComponent(id)}`,
      patch,
    ),
  deleteAudioSource: (id: string) =>
    req<{ audio: AudioInputStatusPayload; state: AppStatePayload }>(
      `/api/audio/sources/${encodeURIComponent(id)}/delete`,
      {},
    ),
  createTrackFromAudioSource: (id: string) =>
    req<{ track_index: number; track_name: string; audio: AudioInputStatusPayload; state: AppStatePayload }>(
      `/api/audio/sources/${encodeURIComponent(id)}/create-track`,
      {},
    ),
  ingestBrowserAudio: (
    frames: {
      source_id: string;
      peak: number;
      average: number;
      peak_dbfs: number;
      rms_dbfs: number;
      clipping: boolean;
      spectrum: AudioInputSpectrum;
      ringing_hz: number | null;
    }[],
  ) => req<{ ok: boolean; updated: number }>("/api/audio/browser-ingest", { frames }),
  updateAudioSettings: (payload: {
    monitor_enabled?: boolean;
    monitor_output_device?: string | null;
    monitor_volume_db?: number;
  }) =>
    req<{ audio: AudioInputStatusPayload; state: AppStatePayload }>("/api/audio/settings", payload),
};
