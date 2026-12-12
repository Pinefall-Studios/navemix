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
  status: "pending" | "applying" | "incomplete" | "applied" | "dismissed" | "exported" | "superseded";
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

export interface ConsoleSettings {
  backend: string;
  host: string;
  port: number;
  channels: number;
}

export interface MidiConnection {
  saved_input: string | null;
  saved_output: string | null;
  connected_input: string | null;
  connected_output: string | null;
  input_error: string | null;
  output_error: string | null;
  profile: string;
}

export interface AppStatePayload {
  setup_needed: boolean;
  live: SessionSnapshot;
  diagnostics: DiagnosticItem[];
  ai: {
    provider: string;
    model: string;
    ready: boolean;
    is_demo?: boolean;
    mode?: "subscription" | "api" | "local";
    label?: string;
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
  console?: ConsoleSettings;
  midi: MidiConnection;
  audio_inputs?: AudioInputsSummary;
}

export interface AudioInputSpectrum {
  sub: number;
  low: number;
  low_mid: number;
  high_mid: number;
  high: number;
}

export interface AudioInputMeterReading {
  source_id: string;
  active: boolean;
  peak: number;
  average: number;
  peak_dbfs: number;
  rms_dbfs: number;
  clipping: boolean;
  spectrum: AudioInputSpectrum;
  ringing_hz?: number | null;
  error?: string | null;
}

export interface LiveMetersFrame {
  fresh: boolean;
  tracks?: MeterReading[];
  returns?: MeterReading[];
  master?: MeterReading;
  audio_inputs?: AudioInputMeterReading[];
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

export interface AIProviderEntry {
  id: string;
  ecosystem: "claude" | "chatgpt" | "google" | "other";
  mode: "subscription" | "api" | "local";
  label: string;
  subtitle: string;
  env_var?: string;
  default_model: string;
  models: { id: string; label: string }[];
  install_cmd?: string;
  login_cmd?: string;
  logout_cmd?: string;
  status: {
    installed: boolean;
    logged_in: boolean;
    detail: string;
    source?: string;
    hint?: string;
  };
}

export interface AIAccountsPayload {
  active: AppStatePayload["ai"];
  configured_provider: string;
  configured_model: string;
  gloo_tradition: string;
  terms_notice?: string;
  providers: AIProviderEntry[];
}

export interface ConsoleCatalogEntry {
  id: string;
  brand: string;
  label: string;
  subtitle: string;
  protocol: string;
  default_host: string;
  default_port: number;
  default_channels: number;
  needs_network: boolean;
}

export interface ConsoleConfigPayload {
  catalog: ConsoleCatalogEntry[];
  config: ConsoleSettings;
  active_backend: string;
  connected: boolean;
  error: string | null;
}

export interface ConsoleProbeResult {
  reachable: boolean;
  backend: string;
  host: string;
  port: number;
  latency_ms: number;
  protocol: string;
  detail: string;
}

export interface DiscoveredConsole {
  channels: number;
  backend: string;
  label: string;
  host: string;
  port: number;
  detail: string;
}

export type MidiMsgKind = "cc" | "note" | "pitch_bend" | "program_change";
export type MidiTargetAction =
  | "set_volume"
  | "set_mute"
  | "set_solo"
  | "set_pan"
  | "fire_scene"
  | "next_song"
  | "play_stop";

export interface MidiMapping {
  id: string;
  label: string;
  channel: number;
  kind: MidiMsgKind;
  number: number;
  action: MidiTargetAction;
  track_index?: number | null;
  scene_index?: number | null;
}

export interface MidiActivityEvent {
  direction: "in" | "out";
  channel: number;
  kind: MidiMsgKind;
  number: number;
  value: number;
  summary: string;
  ts: string;
}

export interface MidiStatusPayload extends MidiConnection {
  scan_error: string | null;
  available_inputs: string[];
  available_outputs: string[];
  mirror_output: boolean;
  mappings: MidiMapping[];
  learning: {
    label: string;
    action: MidiTargetAction;
    track_index?: number | null;
    scene_index?: number | null;
  } | null;
  activity: MidiActivityEvent[];
  profiles: { id: string; label: string; subtitle: string }[];
}

export interface NetworkInfoPayload {
  desktop?: "host" | "remote";
  bind_host: string;
  port: number;
  lan_exposed: boolean;
  local_url: string;
  lan_ips: string[];
  lan_urls: string[];
  pin_enabled: boolean;
  pin: string;
  lan_command: string;
}

export type AudioSourceKind = "system_device" | "browser_input";
export type ChannelSelection = "all" | "mono" | "stereo";
export type AudioInputRole = "channel_input" | "room_mic" | "broadcast_feed" | "aux_line";

export interface AudioDeviceInfo {
  id: string;
  name: string;
  manufacturer: string | null;
  is_default: boolean;
  is_input: boolean;
  is_output: boolean;
  channels: number;
  sample_rate: number;
  sample_format: string;
  interface_type: string;
  device_type: string;
  category: string;
}

export interface AudioInputSourceView {
  id: string;
  label: string;
  kind: AudioSourceKind;
  device_id: string | null;
  device_name: string;
  channel_mode: ChannelSelection;
  channel: number;
  gain_db: number;
  enabled: boolean;
  muted: boolean;
  role: AudioInputRole;
  route_to_track: string | null;
  device_channels: number;
  sample_rate: number;
  category: string;
  meter: AudioInputMeterReading;
}

export interface AudioInputStatusPayload {
  host_name: string;
  default_input_id: string | null;
  default_input_name: string | null;
  default_output_id: string | null;
  default_output_name: string | null;
  available_inputs: AudioDeviceInfo[];
  available_outputs: AudioDeviceInfo[];
  sources: AudioInputSourceView[];
  active_count: number;
  clipping: boolean;
  monitor_enabled: boolean;
  monitor_output_device: string | null;
  monitor_volume_db: number;
}

export interface AudioInputsSummarySource {
  id: string;
  label: string;
  kind: AudioSourceKind;
  device_name: string;
  channel_mode: ChannelSelection;
  channel: number;
  enabled: boolean;
  muted: boolean;
  role: AudioInputRole;
  route_to_track: string | null;
  active: boolean;
  peak: number;
  peak_dbfs: number;
  clipping: boolean;
  ringing_hz?: number | null;
}

export interface AudioInputsSummary {
  host_name: string;
  detected_count: number;
  default_mic: string | null;
  total_count: number;
  enabled_count: number;
  active_count: number;
  max_peak: number;
  clipping: boolean;
  monitor_enabled: boolean;
  sources: AudioInputsSummarySource[];
}

export type SettingsTabId = "ai" | "console" | "audio" | "midi" | "network";
