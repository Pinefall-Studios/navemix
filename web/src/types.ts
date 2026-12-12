export type FolderKey = "vocals" | "instruments" | "playback" | "other";
export type MonitorMode = "in" | "auto" | "off";
export type EqFilterType =
  | "low cut 48"
  | "low cut"
  | "low shelf"
  | "bell"
  | "notch"
  | "high shelf"
  | "high cut"
  | "high cut 48";

export interface EqBand {
  band: number;
  on: boolean;
  type: EqFilterType;
  freq_hz: number;
  gain_db: number;
  q: number;
}

export interface EqState {
  on: boolean;
  bands: EqBand[];
}

export interface DeviceState {
  name: string;
  preset: string | null;
  enabled: boolean;
  macros: Record<string, string | number | boolean>;
}

export interface RoutingSide {
  type: string;
  channel: string;
}

export interface SendLevel {
  return_index: number;
  return_name: string;
  level_db: number;
}

export interface ClipInfo {
  scene_index: number;
  name: string;
  file_path: string | null;
  length_sec: number;
  gain_db: number;
  active: boolean;
  pitch_semitones: number;
  warped: boolean;
  is_playing: boolean;
  loud_dbfs: number | null;
}

export interface MeterReading {
  peak: number;
  average: number;
  clipping: boolean;
}

export interface TrackState {
  index: number;
  name: string;
  kind: "audio" | "midi";
  folder: FolderKey;
  color: string;
  color_rgb: number;
  volume_db: number;
  pan: number;
  mute: boolean;
  solo: boolean;
  record_arm: boolean;
  monitoring: MonitorMode;
  input: RoutingSide;
  output: RoutingSide;
  sends: SendLevel[];
  devices: DeviceState[];
  eq: EqState | null;
  clips: ClipInfo[];
  meter: MeterReading;
  keeps_key: boolean;
  is_live_input: boolean;
}

export interface ReturnState {
  index: number;
  letter: string;
  name: string;
  color: string;
  volume_db: number;
  pan: number;
  mute: boolean;
  solo: boolean;
  output: RoutingSide;
  devices: DeviceState[];
  eq: EqState | null;
  meter: MeterReading;
}

export interface SongScene {
  index: number;
  name: string;
  bpm: number | null;
  key: string | null;
  transpose: number | null;
  is_playing: boolean;
  sections: [string, number][];
}

export interface SessionSnapshot {
  backend: string;
  connected: boolean;
  backend_error: string | null;
  tempo: number;
  time_sig_num: number;
  time_sig_den: number;
  is_playing: boolean;
  active_scene_index: number | null;
  tracks: TrackState[];
  returns: ReturnState[];
  master: { volume_db: number; meter: MeterReading };
  scenes: SongScene[];
  available_inputs: string[];
  available_outputs: string[];
  stock_devices: Record<string, string[]>;
}

export interface DiagnosticItem {
  severity: "critical" | "warning";
  track: string;
  code: string;
  message: string;
}

export interface ProposalStep {
  index: number;
  action: string;
  text: string;
  risk: "safe" | "audible" | "destructive";
  destructive: boolean;
  audible: boolean;
  status: "waiting" | "working" | "done" | "check" | "failed";
  result_text: string | null;
  detail: string | null;
}

export interface ProposalRecord {
  id: string;
  created_at: string;
  status: "pending" | "applying" | "applied" | "dismissed" | "exported" | "superseded";
  agent: string | null;
  summary: string;
  steps: ProposalStep[];
  exportable: boolean;
  export_notes: string[];
}

export interface ChatEntry {
  id: string;
  role: "user" | "assistant" | "expert" | "note" | "heard";
  text: string;
  agent: string | null;
  thinking: string | null;
  proposal_id: string | null;
  created_at: string;
}

export interface RoomFact {
  id: number;
  text: string;
  added: string;
}

export interface CheckpointSummary {
  id: string;
  label: string;
  created_at: string;
}

export interface AppStatePayload {
  live: SessionSnapshot;
  diagnostics: DiagnosticItem[];
  ai: {
    provider: string;
    model: string;
    ready: boolean;
    is_demo?: boolean;
    note?: string;
    error?: string;
  };
  busy: boolean;
  usage: { input: number; output: number; cache_read: number };
  chat: ChatEntry[];
  proposals: Record<string, ProposalRecord>;
  proposal_order: string[];
  applying: { proposal_id: string; states: string[] } | null;
  touched: string[];
  folders: { key: FolderKey; label: string; color: string }[];
  colors: Record<string, string>;
  room: RoomFact[];
  song_mix: {
    song: string | null;
    scene_index: number | null;
    songs: Record<string, { has_saved_mix: boolean; checkpoints: CheckpointSummary[] }>;
  };
  imports: Record<string, number>;
}

export interface LiveMetersFrame {
  fresh: boolean;
  tracks?: MeterReading[];
  returns?: MeterReading[];
  master?: MeterReading;
}

export interface FolderListing {
  path: string;
  display: string;
  name: string;
  parent: string | null;
  roots: { label: string; path: string }[];
  folders: { name: string; path: string; audio: number }[];
  audio: string[];
}
