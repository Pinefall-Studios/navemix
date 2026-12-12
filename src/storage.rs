//! Crash-safe atomic JSON & JSONL persistence for NaveMix state and credentials.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use chrono::Local;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::{NaveMixError, Result};
use crate::models::{
    CheckpointRecord, EqState, FolderKey, RoomFact, SessionSnapshot, SongMixData, TrackMixValues,
    utc_now_iso,
};
use crate::parts::{classify_folder, default_keeps_key};

pub fn user_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn configured_home(override_dir: Option<&Path>) -> Option<PathBuf> {
    override_dir.map(Path::to_path_buf).or_else(|| {
        let value = crate::config_var("HOME").ok()?;
        let path = value.trim();
        (!path.is_empty()).then(|| PathBuf::from(path))
    })
}

// Keep existing paths in place. Stored sessions may reference files by absolute path.
fn preferred_dir(current: PathBuf, legacy: PathBuf) -> PathBuf {
    if !current.exists() && legacy.is_dir() { legacy } else { current }
}

pub fn storage_home(override_dir: Option<&Path>) -> PathBuf {
    configured_home(override_dir).unwrap_or_else(|| {
        let home = user_home_dir();
        preferred_dir(home.join(".navemix"), home.join(".holysound"))
    })
}

pub fn parts_directory(override_home: Option<&Path>) -> PathBuf {
    let dir = if let Some(home) = configured_home(override_home) {
        home.join("Parts")
    } else {
        let music = user_home_dir().join("Music");
        preferred_dir(music.join("NaveMix/Parts"), music.join("Holy Sound/Parts"))
    };
    let _ = fs::create_dir_all(&dir);
    dir
}

fn write_atomic_json<T: Serialize>(path: &Path, payload: &T, restricted_perms: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_string_pretty(payload)
        .map_err(|e| NaveMixError::Storage(format!("Failed to serialize {}: {e}", path.display())))?;
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = restricted_perms;
    #[cfg(unix)]
    if restricted_perms {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn read_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> T {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<T>(&s).ok())
        .unwrap_or_default()
}

// --- RoomMemory ---

#[derive(Debug, Default, Serialize, Deserialize)]
struct RoomFile {
    #[serde(default)]
    facts: Vec<RoomFact>,
}

pub struct RoomMemory {
    path: PathBuf,
    state: RwLock<(Vec<RoomFact>, u32)>,
}

impl RoomMemory {
    const MAX_FACTS: usize = 60;
    const MAX_LEN: usize = 220;

    pub fn new(path: PathBuf) -> Self {
        let file: RoomFile = read_json_or_default(&path);
        let next_id = file.facts.iter().map(|f| f.id).max().unwrap_or(0) + 1;
        Self {
            path,
            state: RwLock::new((file.facts, next_id)),
        }
    }

    pub fn facts(&self) -> Vec<RoomFact> {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.0.clone()
    }

    pub fn add(&self, texts: &[String]) -> Vec<RoomFact> {
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        let mut added = Vec::new();
        let today = Local::now().format("%Y-%m-%d").to_string();

        for raw in texts {
            if guard.0.len() >= Self::MAX_FACTS {
                break;
            }
            let clean: String = raw
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(Self::MAX_LEN)
                .collect();
            if clean.is_empty() {
                continue;
            }
            if guard.0.iter().any(|f| f.text.eq_ignore_ascii_case(&clean)) {
                continue;
            }
            let id = guard.1;
            guard.1 += 1;
            let fact = RoomFact {
                id,
                text: clean,
                added: today.clone(),
            };
            guard.0.push(fact.clone());
            added.push(fact);
        }

        if !added.is_empty() {
            let _ = write_atomic_json(&self.path, &RoomFile { facts: guard.0.clone() }, false);
        }
        added
    }

    pub fn remove(&self, ids: &[u32]) -> Vec<RoomFact> {
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        let mut removed = Vec::new();
        guard.0.retain(|f| {
            if ids.contains(&f.id) {
                removed.push(f.clone());
                false
            } else {
                true
            }
        });
        if !removed.is_empty() {
            let _ = write_atomic_json(&self.path, &RoomFile { facts: guard.0.clone() }, false);
        }
        removed
    }

    pub fn notes(&self) -> String {
        let facts = self.facts();
        if facts.is_empty() {
            return "What you remember about this church: nothing saved yet.".into();
        }
        let mut lines = vec!["What you remember about this church (Room Memory):".to_string()];
        for f in facts {
            lines.push(format!("  #{}. {}", f.id, f.text));
        }
        lines.join("\n")
    }
}

// --- FolderMemory ---

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct FolderFile {
    #[serde(default)]
    moved: HashMap<String, FolderKey>,
    #[serde(default)]
    follows_key: HashMap<String, bool>,
}

pub struct FolderMemory {
    path: PathBuf,
    data: RwLock<FolderFile>,
}

impl FolderMemory {
    pub fn new(path: PathBuf) -> Self {
        let data: FolderFile = read_json_or_default(&path);
        Self {
            path,
            data: RwLock::new(data),
        }
    }

    pub fn folder_for(&self, track_name: &str) -> FolderKey {
        let guard = self.data.read().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = guard.moved.get(&track_name.to_ascii_lowercase()) {
            return *f;
        }
        classify_folder(track_name)
    }

    pub fn move_track(&self, track_name: &str, folder: Option<FolderKey>) {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        let key = track_name.to_ascii_lowercase();
        match folder {
            Some(f) => {
                guard.moved.insert(key, f);
            }
            None => {
                guard.moved.remove(&key);
            }
        }
        let _ = write_atomic_json(&self.path, &*guard, false);
    }

    pub fn keeps_key(&self, track_name: &str) -> bool {
        let guard = self.data.read().unwrap_or_else(|e| e.into_inner());
        if let Some(&follows) = guard.follows_key.get(&track_name.to_ascii_lowercase()) {
            return !follows;
        }
        default_keeps_key(track_name)
    }

    pub fn set_follows_key(&self, track_name: &str, follows: bool) {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        guard
            .follows_key
            .insert(track_name.to_ascii_lowercase(), follows);
        let _ = write_atomic_json(&self.path, &*guard, false);
    }

    pub fn rename(&self, old_name: &str, new_name: &str) {
        let old_k = old_name.to_ascii_lowercase();
        let new_k = new_name.to_ascii_lowercase();
        if old_k == new_k {
            return;
        }
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        if let Some(v) = guard.moved.remove(&old_k) {
            guard.moved.insert(new_k.clone(), v);
            changed = true;
        }
        if let Some(v) = guard.follows_key.remove(&old_k) {
            guard.follows_key.insert(new_k, v);
            changed = true;
        }
        if changed {
            let _ = write_atomic_json(&self.path, &*guard, false);
        }
    }

    pub fn skip_track_indices(&self, snapshot: &SessionSnapshot) -> Vec<usize> {
        snapshot
            .tracks
            .iter()
            .filter(|tr| self.keeps_key(&tr.name))
            .map(|tr| tr.index)
            .collect()
    }
}

// --- SongMixMemory ---

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct SongMixFile {
    current_song: Option<String>,
    #[serde(default)]
    mixes: BTreeMap<String, SongMixData>,
    #[serde(default)]
    checkpoints: BTreeMap<String, Vec<CheckpointRecord>>,
}

pub struct SongMixMemory {
    path: PathBuf,
    data: RwLock<SongMixFile>,
}

impl SongMixMemory {
    const MAX_CHECKPOINTS: usize = 20;

    pub fn new(path: PathBuf) -> Self {
        let data: SongMixFile = read_json_or_default(&path);
        Self {
            path,
            data: RwLock::new(data),
        }
    }

    pub fn current_song(&self) -> Option<String> {
        self.data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .current_song
            .clone()
    }

    pub fn set_current_song(&self, song: Option<String>) {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        guard.current_song = song;
        let _ = write_atomic_json(&self.path, &*guard, false);
    }

    pub fn extract_from_snapshot(snapshot: &SessionSnapshot) -> SongMixData {
        let mut tracks = BTreeMap::new();
        for tr in &snapshot.tracks {
            let sends = tr
                .sends
                .iter()
                .map(|s| (s.return_name.clone(), s.level_db))
                .collect();
            tracks.insert(
                tr.name.to_ascii_lowercase(),
                TrackMixValues {
                    volume_db: tr.volume_db,
                    pan: tr.pan,
                    mute: tr.mute,
                    sends,
                    eq: tr.eq.clone(),
                },
            );
        }
        SongMixData { tracks }
    }

    pub fn save_song_mix(&self, song_name: &str, mix: SongMixData) {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        guard.mixes.insert(song_name.to_ascii_lowercase(), mix);
        let _ = write_atomic_json(&self.path, &*guard, false);
    }

    pub fn get_song_mix(&self, song_name: &str) -> Option<SongMixData> {
        self.data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mixes
            .get(&song_name.to_ascii_lowercase())
            .cloned()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_track_in_song(
        &self,
        song_name: &str,
        track_name: &str,
        volume_db: Option<f64>,
        pan: Option<f64>,
        mute: Option<bool>,
        send_update: Option<(String, f64)>,
        eq: Option<EqState>,
        fallback_snapshot: Option<&SessionSnapshot>,
    ) {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        let skey = song_name.to_ascii_lowercase();
        let tkey = track_name.to_ascii_lowercase();
        let mix = guard.mixes.entry(skey).or_insert_with(|| {
            fallback_snapshot
                .map(Self::extract_from_snapshot)
                .unwrap_or_default()
        });
        let tv = mix.tracks.entry(tkey).or_default();
        if let Some(v) = volume_db {
            tv.volume_db = v;
        }
        if let Some(p) = pan {
            tv.pan = p;
        }
        if let Some(m) = mute {
            tv.mute = m;
        }
        if let Some((rname, sdb)) = send_update {
            tv.sends.insert(rname, sdb);
        }
        if let Some(e) = eq {
            tv.eq = Some(e);
        }
        let _ = write_atomic_json(&self.path, &*guard, false);
    }

    pub fn save_checkpoint(&self, song_name: &str, label: &str, mix: SongMixData) -> CheckpointRecord {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        let clean: String = label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(80)
            .collect();
        let cp = CheckpointRecord {
            id: Uuid::new_v4().simple().to_string()[..10].to_string(),
            label: if clean.is_empty() { "Saved mix".into() } else { clean },
            created_at: utc_now_iso(),
            mix,
        };
        let list = guard
            .checkpoints
            .entry(song_name.to_ascii_lowercase())
            .or_default();
        list.insert(0, cp.clone());
        list.truncate(Self::MAX_CHECKPOINTS);
        let _ = write_atomic_json(&self.path, &*guard, false);
        cp
    }

    pub fn list_checkpoints(&self, song_name: &str) -> Vec<CheckpointRecord> {
        self.data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .checkpoints
            .get(&song_name.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default()
    }

    pub fn find_checkpoint(&self, song_name: &str, label_or_id: &str) -> Option<CheckpointRecord> {
        let q = label_or_id.trim().to_ascii_lowercase();
        let cps = self.list_checkpoints(song_name);
        if let Some(exact) = cps
            .iter()
            .find(|c| c.id.to_ascii_lowercase() == q || c.label.to_ascii_lowercase() == q)
        {
            return Some(exact.clone());
        }
        cps.into_iter()
            .find(|c| c.label.to_ascii_lowercase().contains(&q))
    }

    pub fn delete_checkpoint(&self, song_name: &str, cp_id: &str) -> bool {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = guard.checkpoints.get_mut(&song_name.to_ascii_lowercase()) {
            let before = list.len();
            list.retain(|c| c.id != cp_id);
            if list.len() != before {
                let _ = write_atomic_json(&self.path, &*guard, false);
                return true;
            }
        }
        false
    }

    pub fn summary_for_song(&self, song_name: &str) -> Value {
        let cps: Vec<Value> = self
            .list_checkpoints(song_name)
            .into_iter()
            .map(|c| json!({ "id": c.id, "label": c.label, "created_at": c.created_at }))
            .collect();
        json!({
            "has_saved_mix": self.get_song_mix(song_name).is_some(),
            "checkpoints": cps,
        })
    }
}

// --- ImportMemory ---

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct ImportFile {
    #[serde(default)]
    folders: BTreeMap<String, usize>,
    #[serde(default)]
    files: BTreeMap<String, String>,
}

pub struct ImportMemory {
    path: PathBuf,
    data: RwLock<ImportFile>,
}

impl ImportMemory {
    pub fn new(path: PathBuf) -> Self {
        let data: ImportFile = read_json_or_default(&path);
        Self {
            path,
            data: RwLock::new(data),
        }
    }

    pub fn register(&self, folder_name: &str, file_map: &BTreeMap<String, String>) {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        guard.folders.insert(folder_name.to_string(), file_map.len());
        for (k, v) in file_map {
            guard.files.insert(k.clone(), v.clone());
        }
        let _ = write_atomic_json(&self.path, &*guard, false);
    }

    pub fn folders(&self) -> BTreeMap<String, usize> {
        self.data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .folders
            .clone()
    }

    pub fn files(&self) -> BTreeMap<String, String> {
        self.data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .files
            .clone()
    }

    pub fn resolve(&self, file_id: &str) -> Option<PathBuf> {
        let guard = self.data.read().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = guard.files.get(file_id) {
            return Some(PathBuf::from(p));
        }
        let target = file_id.trim().to_ascii_lowercase();
        guard
            .files
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == target)
            .map(|(_, v)| PathBuf::from(v))
    }
}

// --- AISettingsStore ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AISettings {
    #[serde(default = "default_auto")]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_keys: BTreeMap<String, String>,
    #[serde(default)]
    pub gloo_tradition: String,
}

fn default_auto() -> String {
    "auto".to_string()
}

impl Default for AISettings {
    fn default() -> Self {
        Self {
            provider: "auto".to_string(),
            model: String::new(),
            api_keys: BTreeMap::new(),
            gloo_tradition: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MaskedKeyInfo {
    pub configured: bool,
    pub source: String,
    pub hint: String,
}

pub struct AISettingsStore {
    path: PathBuf,
    data: RwLock<AISettings>,
}

impl AISettingsStore {
    pub fn new(path: PathBuf) -> Self {
        let data: AISettings = read_json_or_default(&path);
        Self {
            path,
            data: RwLock::new(data),
        }
    }

    pub fn get(&self) -> AISettings {
        self.data.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn update(
        &self,
        provider: Option<String>,
        model: Option<String>,
        api_key_updates: Option<HashMap<String, Option<String>>>,
        gloo_tradition: Option<String>,
    ) -> AISettings {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = provider {
            let clean = p.trim().to_ascii_lowercase();
            guard.provider = if clean.is_empty() { "auto".into() } else { clean };
        }
        if let Some(m) = model {
            guard.model = m.trim().to_string();
        }
        if let Some(t) = gloo_tradition {
            guard.gloo_tradition = t.trim().to_string();
        }
        if let Some(updates) = api_key_updates {
            for (k, v) in updates {
                match v {
                    Some(val) if !val.trim().is_empty() => {
                        guard.api_keys.insert(k, val.trim().to_string());
                    }
                    _ => {
                        guard.api_keys.remove(&k);
                    }
                }
            }
        }
        let _ = write_atomic_json(&self.path, &*guard, true);
        guard.clone()
    }

    pub fn masked_keys(&self) -> BTreeMap<String, MaskedKeyInfo> {
        let env_map: HashMap<String, String> = std::env::vars().collect();
        self.masked_keys_with_env(&env_map)
    }

    pub fn masked_keys_with_env(&self, env: &HashMap<String, String>) -> BTreeMap<String, MaskedKeyInfo> {
        let saved = self.get().api_keys;
        let key_names = [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
            "OPENROUTER_API_KEY",
            "GLOO_API_KEY",
        ];
        let mut out = BTreeMap::new();
        for name in key_names {
            let (val, source) = if let Some(v) = saved.get(name) {
                (v.as_str(), "saved")
            } else if let Some(v) = env.get(name).filter(|s| !s.trim().is_empty()) {
                (v.as_str(), "env")
            } else {
                ("", "none")
            };
            let hint = if val.len() >= 8 {
                format!("{}…{}", &val[..4], &val[val.len() - 4..])
            } else if !val.is_empty() {
                "••••".to_string()
            } else {
                String::new()
            };
            out.insert(
                name.to_string(),
                MaskedKeyInfo {
                    configured: !val.is_empty(),
                    source: source.to_string(),
                    hint,
                },
            );
        }
        out
    }
}

// --- SessionAuditLog ---

pub struct SessionAuditLog {
    sessions_dir: PathBuf,
    lock: RwLock<()>,
}

impl SessionAuditLog {
    pub fn new(sessions_dir: PathBuf) -> Self {
        Self {
            sessions_dir,
            lock: RwLock::new(()),
        }
    }

    pub fn log(&self, event_type: &str, payload: Value) {
        let _guard = self.lock.write().unwrap_or_else(|e| e.into_inner());
        let _ = fs::create_dir_all(&self.sessions_dir);
        let path = self
            .sessions_dir
            .join(format!("{}.jsonl", Local::now().format("%Y-%m-%d")));
        let mut record = match payload {
            Value::Object(map) => map,
            other => {
                let mut m = serde_json::Map::new();
                m.insert("data".into(), other);
                m
            }
        };
        record.insert("ts".into(), Value::String(utc_now_iso()));
        record.insert("event".into(), Value::String(event_type.to_string()));
        if let Ok(line) = serde_json::to_string(&Value::Object(record))
            && let Ok(mut fh) = OpenOptions::new().create(true).append(true).open(&path)
        {
            let _ = writeln!(fh, "{line}");
        }
    }

    pub fn recent(&self, limit: usize) -> Vec<Value> {
        let _guard = self.lock.read().unwrap_or_else(|e| e.into_inner());
        let path = self
            .sessions_dir
            .join(format!("{}.jsonl", Local::now().format("%Y-%m-%d")));
        let Ok(content) = fs::read_to_string(&path) else {
            return Vec::new();
        };
        let lines: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
        let start = lines.len().saturating_sub(limit);
        lines[start..]
            .iter()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect()
    }
}

// --- ConsoleSettingsStore ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsoleSettings {
    #[serde(default = "default_console_backend")]
    pub backend: String, // "auto" | "simulated" | "ableton" | "x32" | "wing" | "xair" | "yamaha_rcp" | "ah_sq" | "ah_qu" | "ah_avantis" | "soundcraft_ui" | "osc_generic"
    #[serde(default = "default_console_host")]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default = "default_console_channels")]
    pub channels: usize,
}

fn default_console_backend() -> String { "auto".into() }
fn default_console_host() -> String { "127.0.0.1".into() }
fn default_console_channels() -> usize { 16 }

impl Default for ConsoleSettings {
    fn default() -> Self {
        Self {
            backend: default_console_backend(),
            host: default_console_host(),
            port: 0,
            channels: default_console_channels(),
        }
    }
}

pub struct ConsoleSettingsStore {
    path: PathBuf,
    data: RwLock<ConsoleSettings>,
}

impl ConsoleSettingsStore {
    pub fn new(path: PathBuf) -> Self {
        let data: ConsoleSettings = read_json_or_default(&path);
        Self { path, data: RwLock::new(data) }
    }

    pub fn get(&self) -> ConsoleSettings {
        self.data.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn update(&self, next: ConsoleSettings) -> ConsoleSettings {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        *guard = next;
        let _ = write_atomic_json(&self.path, &*guard, false);
        guard.clone()
    }
}

// --- NetworkSettingsStore ---

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NetworkSettings {
    #[serde(default)]
    pub pin_enabled: bool,
    #[serde(default)]
    pub pin: String,
}

pub struct NetworkSettingsStore {
    path: PathBuf,
    data: RwLock<NetworkSettings>,
}

impl NetworkSettingsStore {
    pub fn new(path: PathBuf) -> Self {
        let data: NetworkSettings = read_json_or_default(&path);
        Self { path, data: RwLock::new(data) }
    }

    pub fn get(&self) -> NetworkSettings {
        self.data.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn update(&self, pin_enabled: Option<bool>, pin: Option<String>) -> NetworkSettings {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        if let Some(en) = pin_enabled {
            guard.pin_enabled = en;
        }
        if let Some(p) = pin {
            guard.pin = p.trim().chars().take(16).collect();
        }
        let _ = write_atomic_json(&self.path, &*guard, true);
        guard.clone()
    }
}

// --- MidiSettingsStore ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiMsgKind {
    Cc,
    Note,
    PitchBend,
    ProgramChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiTargetAction {
    SetVolume,
    SetMute,
    SetSolo,
    SetPan,
    FireScene,
    NextSong,
    PlayStop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MidiMapping {
    pub id: String,
    pub label: String,
    pub channel: u8, // 1..=16
    pub kind: MidiMsgKind,
    pub number: u8, // CC#, Note#, or Program# (0 for PitchBend)
    pub action: MidiTargetAction,
    #[serde(default)]
    pub track_index: Option<usize>,
    #[serde(default)]
    pub scene_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MidiSettings {
    #[serde(default)]
    pub input_port: Option<String>,
    #[serde(default)]
    pub output_port: Option<String>,
    #[serde(default = "default_midi_profile")]
    pub profile: String, // "mackie_xtouch" | "yamaha_midi" | "allen_heath_midi" | "custom_cc"
    #[serde(default = "default_true_val")]
    pub mirror_output: bool,
    #[serde(default)]
    pub mappings: Vec<MidiMapping>,
}

fn default_midi_profile() -> String { "mackie_xtouch".into() }
fn default_true_val() -> bool { true }

impl Default for MidiSettings {
    fn default() -> Self {
        Self {
            input_port: None,
            output_port: None,
            profile: default_midi_profile(),
            mirror_output: true,
            mappings: Vec::new(),
        }
    }
}

pub struct MidiSettingsStore {
    path: PathBuf,
    data: RwLock<MidiSettings>,
}

impl MidiSettingsStore {
    pub fn new(path: PathBuf) -> Self {
        let data: MidiSettings = read_json_or_default(&path);
        Self { path, data: RwLock::new(data) }
    }

    pub fn get(&self) -> MidiSettings {
        self.data.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn save(&self, next: MidiSettings) -> MidiSettings {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        *guard = next;
        let _ = write_atomic_json(&self.path, &*guard, false);
        guard.clone()
    }
}

// --- AudioInputSettingsStore ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioSourceKind {
    #[default]
    SystemDevice,
    BrowserInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChannelSelection {
    #[default]
    All,
    Mono,
    Stereo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioInputRole {
    #[default]
    ChannelInput,
    RoomMic,
    BroadcastFeed,
    AuxLine,
}

impl AudioInputRole {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ChannelInput => "Channel Input",
            Self::RoomMic => "Sanctuary Room Mic",
            Self::BroadcastFeed => "Board / Broadcast Feed",
            Self::AuxLine => "Aux / Line-In",
        }
    }
}

fn default_channel_one() -> u16 {
    1
}

fn default_monitor_vol() -> f64 {
    -6.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioInputSourceConfig {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub kind: AudioSourceKind,
    #[serde(default)]
    pub device_id: Option<String>,
    pub device_name: String,
    #[serde(default)]
    pub channel_mode: ChannelSelection,
    #[serde(default = "default_channel_one")]
    pub channel: u16,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default = "default_true_val")]
    pub enabled: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub role: AudioInputRole,
    #[serde(default)]
    pub route_to_track: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioInputSettings {
    #[serde(default)]
    pub sources: Vec<AudioInputSourceConfig>,
    #[serde(default)]
    pub monitor_enabled: bool,
    #[serde(default)]
    pub monitor_output_device: Option<String>,
    #[serde(default = "default_monitor_vol")]
    pub monitor_volume_db: f64,
}

impl Default for AudioInputSettings {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            monitor_enabled: false,
            monitor_output_device: None,
            monitor_volume_db: default_monitor_vol(),
        }
    }
}

pub struct AudioInputSettingsStore {
    path: PathBuf,
    data: RwLock<AudioInputSettings>,
}

impl AudioInputSettingsStore {
    pub fn new(path: PathBuf) -> Self {
        let data: AudioInputSettings = read_json_or_default(&path);
        Self {
            path,
            data: RwLock::new(data),
        }
    }

    pub fn get(&self) -> AudioInputSettings {
        self.data.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn save(&self, next: AudioInputSettings) -> AudioInputSettings {
        let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
        *guard = next;
        let _ = write_atomic_json(&self.path, &*guard, false);
        guard.clone()
    }
}
