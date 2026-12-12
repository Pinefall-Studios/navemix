//! Conversational Sunday Sound Tech assistant, tool definitions, session context builder, and SSE reply feed.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast};
use uuid::Uuid;

use crate::actions::{actions_to_rigspec, parse_and_validate_actions};
use crate::ai::{EventCallback, LlmProvider, TokenUsage};
use crate::audio::analyze_song_stems;
use crate::audio_input::AudioInputManager;
use crate::eq::{describe_eq, diagnose_eq, diagnose_session};
use crate::error::{NaveMixError, Result};
use crate::models::{
    ChatEntry, ProposalRecord, ProposalStatus, ProposalStepView, SessionSnapshot, StepStatus,
    format_level, format_pan, utc_now_iso,
};
use crate::storage::{ImportMemory, RoomMemory, SongMixMemory};

const MAX_STEPS: usize = 6;
const FIX_ATTEMPTS: usize = 2;

pub const SYSTEM_PROMPT: &str = "\
You are NaveMix, a calm, trustworthy Sunday-morning church sound technician assistant.\n\
Your job is to help church volunteers (often non-experts) set up, troubleshoot, and balance their live worship rig safely.\n\
\n\
Core rules:\n\
1. Speak in plain, friendly English. Describe fader levels as percentages (0–100%, where 80% is unity) or plain terms like 'a little louder' — avoid heavy jargon unless asked.\n\
2. NEVER apply changes directly. Whenever you recommend changing the mix, routing, EQ, effects, monitoring, setlist, or importing stems, you MUST call the `propose_changes` tool so the volunteer gets a clear Change Slip to review and approve.\n\
3. Never promise or claim you made/will make a mix change in plain text without calling `propose_changes` in that same turn.\n\
4. Sunday safety first:\n\
   - Click, Guide, Cue, and SMPTE tracks MUST NEVER go to Main speakers (route Click/Guide to Band IEM Ext. Out 3/4, keep SMPTE muted).\n\
   - Live microphones (Pastor Mic, Lead Vocal, etc.) on Ext. In need monitoring set to 'in' (Live On) so the congregation can hear them.\n\
   - Keep EQ moves musical and restrained (gentle 80–120 Hz low cuts on vocals/acoustic, cuts before boosts, avoid > +5 dB spikes).\n\
   - Transposing a song should never pitch Click, Guide, or Drums (NaveMix automatically protects tracks with keeps_key=true).\n\
5. When the volunteer tells you a lasting fact about their sanctuary, soundboard, mics, or outputs (e.g. 'Remember drummer click is on Output 5/6'), call `remember` so it persists in Room Memory.\n\
6. If asked why a song sounds muddy, crowded, or unbalanced and clips have file paths on disk, you may call `listen_to_stems` to measure loudness and masking before proposing changes. If live audio inputs (local mic, USB interfaces, room mic, line-in, or browser mics) are active, you may call `listen_to_live_inputs` to inspect real-time levels, clipping, 5-band tonal balance, and ringing/feedback frequencies.\n\
7. Keep responses concise (2–5 sentences) and explain *why* each proposed step helps Sunday worship.";

pub fn assistant_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "propose_changes",
            "description": "Propose a Change Slip of safe, typed rig actions for the volunteer to review and apply. Required whenever changing levels, EQ, routing, monitoring, effects, songs, or importing stems.",
            "input_schema": {
                "type": "object",
                "required": ["actions"],
                "properties": {
                    "actions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 150,
                        "description": "Ordered list of typed action objects. Each object requires an `action` field: add_track, add_return, rename_track, delete_track, set_volume (track, db OR by_db, optional song), set_pan (track, pan -1..1, optional song), set_mute (track, on, optional song), set_solo (track, on), set_monitoring (track, mode: in|auto|off), set_record_arm (track, on), set_input (track, input), set_output (track, output: {destination: Master|Ext. Out|Sends Only, channel}), set_send (track, to_return, db OR by_db, optional song), add_device (track, device: {device, preset?}), remove_device (track, device), set_effect_macro (track, device, dry_wet_pct?, decay_s?, delay_sync?, feedback_pct?, intensity?), set_eq (track, flat_first?, bands: [{band 1..8, on, type, freq_hz?, gain_db?, q?}]), set_tempo (bpm), add_song (name, bpm?, position?), move_song (song, position), update_song (song, new_name?, bpm?, key?), transpose_song (song, semitones -12..12), delete_song (song), start_song (song), next_song, transport (playing), set_color (track, color), move_to_folder (track, folder: vocals|instruments|playback|other), import_part (part, files, song, gain_db?), set_clip_gain (track, song, db), save_checkpoint (label, song?), restore_checkpoint (label, song?), listen (song?, seconds?).",
                        "items": {
                            "type": "object",
                            "required": ["action"],
                            "properties": {
                                "action": { "type": "string" }
                            }
                        }
                    }
                }
            }
        }),
        json!({
            "name": "remember",
            "description": "Save lasting facts about this church's sanctuary, outputs, microphones, or preferences to persistent Room Memory (or forget outdated fact IDs).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "facts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Short, concrete facts to remember."
                    },
                    "forget": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Fact IDs to remove."
                    }
                }
            }
        }),
        json!({
            "name": "listen_to_stems",
            "description": "Measure real audio loudness, quiet/loud stem balance, and frequency masking across a song's audio files on disk.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "song": { "type": "string", "description": "Song name (defaults to active song)." },
                    "question": { "type": "string", "description": "What to listen for." }
                }
            }
        }),
        json!({
            "name": "listen_to_live_inputs",
            "description": "Read real-time live audio levels (peak/RMS dBFS, clipping, 5-band spectrum, and ringing/feedback frequency detection) from all active local microphones, USB audio interfaces, virtual loopbacks, and browser/remote audio inputs.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "question": { "type": "string", "description": "What to listen for on the live audio inputs." }
                }
            }
        }),
    ]
}

fn promise_without_tool_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(i(?:'ll| will| have|'ve) (?:move|turn|set|adjust|mute|unmute|raise|lower|boost|cut|fix|route|add|remove|transpose|flatten|shape|enable|change)|let me (?:move|turn|set|adjust|fix|route|add|transpose)|here(?:'s| is) the change slip|press apply)\b")
            .expect("valid regex")
    })
}

pub fn build_session_notes(
    snapshot: &SessionSnapshot,
    room: &RoomMemory,
    mixes: &SongMixMemory,
    imports: &ImportMemory,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Audio Rig: {} ({}) | Tempo: {:.1} BPM ({}/{}) | Transport: {}",
        snapshot.backend,
        if snapshot.connected { "connected" } else { "offline" },
        snapshot.tempo,
        snapshot.time_sig_num,
        snapshot.time_sig_den,
        if snapshot.is_playing { "PLAYING" } else { "stopped" }
    ));

    let active_song = mixes.current_song().or_else(|| {
        snapshot
            .active_scene_index
            .and_then(|idx| snapshot.scenes.get(idx).map(|s| s.name.clone()))
    });
    if let Some(ref cur) = active_song {
        lines.push(format!("Active Song Mix: {cur}"));
    }

    lines.push(format!(
        "Available Inputs: {} | Available Outputs: {}",
        snapshot.available_inputs.join(", "),
        snapshot.available_outputs.join(", ")
    ));

    lines.push(String::new());
    lines.push("Setlist:".into());
    if snapshot.scenes.is_empty() {
        lines.push("  (no songs yet)".into());
    } else {
        for (i, sc) in snapshot.scenes.iter().enumerate() {
            let mut tags = Vec::new();
            if let Some(bpm) = sc.bpm {
                tags.push(format!("{bpm:.0} BPM"));
            }
            if let Some(ref k) = sc.key {
                tags.push(format!("Key {k}"));
            }
            if let Some(tr) = sc.transpose
                && tr != 0
            {
                tags.push(format!("transposed {tr:+} st"));
            }
            if sc.is_playing {
                tags.push("PLAYING".into());
            }
            let cps = mixes.list_checkpoints(&sc.name);
            if !cps.is_empty() {
                tags.push(format!("{} snapshot(s)", cps.len()));
            }
            let meta = if tags.is_empty() {
                String::new()
            } else {
                format!(" ({})", tags.join(", "))
            };
            lines.push(format!("  {}. {}{meta}", i + 1, sc.name));
        }
    }

    lines.push(String::new());
    lines.push("Channels:".into());
    for tr in &snapshot.tracks {
        let mut flags = Vec::new();
        if tr.mute {
            flags.push("MUTED".to_string());
        }
        if tr.solo {
            flags.push("SOLO".to_string());
        }
        if tr.record_arm {
            flags.push("ARMED".to_string());
        }
        if tr.meter.clipping {
            flags.push("CLIPPING".to_string());
        }
        let flag_str = if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(", "))
        };
        let inp = if tr.input.route_type == "No Input" {
            "No Input".to_string()
        } else {
            format!("{} {}", tr.input.route_type, tr.input.channel)
                .trim()
                .to_string()
        };
        let out = if tr.output.route_type == "Master" {
            "Master".to_string()
        } else {
            format!("{} {}", tr.output.route_type, tr.output.channel)
                .trim()
                .to_string()
        };
        let devs: Vec<String> = tr
            .devices
            .iter()
            .map(|d| match &d.preset {
                Some(p) => format!("{} ({p})", d.name),
                None => d.name.clone(),
            })
            .collect();
        let sends: Vec<String> = tr
            .sends
            .iter()
            .filter(|s| s.level_db > -69.0)
            .map(|s| format!("{} {}", s.return_name, format_level(s.level_db)))
            .collect();
        let eq_desc = describe_eq(tr.eq.as_ref());
        let eq_issues = diagnose_eq(tr.eq.as_ref(), &tr.name);
        let eq_warn = if eq_issues.is_empty() {
            String::new()
        } else {
            format!(" | EQ PROBLEMS: {}", eq_issues.join("; "))
        };
        lines.push(format!(
            "  {}. {} [{}] | vol {} ({:+.1} dB) | pan {} | in: {} (mon {}) -> out: {}{} | sends: {} | devices: {} | EQ: {}{}",
            tr.index + 1,
            tr.name,
            tr.folder.as_str(),
            format_level(tr.volume_db),
            tr.volume_db,
            format_pan(tr.pan),
            inp,
            tr.monitoring.as_str(),
            out,
            flag_str,
            if sends.is_empty() { "none".into() } else { sends.join(", ") },
            if devs.is_empty() { "none".into() } else { devs.join(", ") },
            eq_desc,
            eq_warn
        ));
    }

    if !snapshot.returns.is_empty() {
        lines.push(String::new());
        lines.push("Shared Effects (Returns):".into());
        for ret in &snapshot.returns {
            let devs: Vec<String> = ret
                .devices
                .iter()
                .map(|d| {
                    if d.macros.is_empty() {
                        d.name.clone()
                    } else {
                        let m: Vec<String> =
                            d.macros.iter().map(|(k, v)| format!("{k}={v}")).collect();
                        format!("{} [{}]", d.name, m.join(", "))
                    }
                })
                .collect();
            lines.push(format!(
                "  {}. {} | vol {} ({:+.1} dB){} | devices: {}",
                ret.letter,
                ret.name,
                format_level(ret.volume_db),
                ret.volume_db,
                if ret.mute { " [MUTED]" } else { "" },
                if devs.is_empty() { "none".into() } else { devs.join(", ") }
            ));
        }
    }

    lines.push(format!(
        "\nMain Output (Master): {} ({:+.1} dB){}",
        format_level(snapshot.master.volume_db),
        snapshot.master.volume_db,
        if snapshot.master.meter.clipping { " [CLIPPING]" } else { "" }
    ));

    let diags = diagnose_session(snapshot);
    lines.push(String::new());
    if diags.is_empty() {
        lines.push("Automated Diagnostics: All Sunday safety checks passed.".into());
    } else {
        lines.push(format!("Automated Diagnostics ({} issue(s)):", diags.len()));
        for d in &diags {
            lines.push(format!(
                "  - [{} / {}] {}: {}",
                d.severity.to_uppercase(),
                d.code,
                d.track,
                d.message
            ));
        }
    }

    lines.push(String::new());
    lines.push(room.notes());

    let imp_folders = imports.folders();
    if !imp_folders.is_empty() {
        lines.push(String::new());
        let parts: Vec<String> = imp_folders
            .iter()
            .map(|(k, n)| format!("{k} ({n} files)"))
            .collect();
        lines.push(format!("Imported stem folders ready: {}", parts.join(", ")));
    }

    lines.join("\n")
}

/// Broadcast SSE reply feed supporting multiple concurrent browser tabs safely.
pub struct ReplyFeed {
    tx: broadcast::Sender<Value>,
    busy: AtomicBool,
}

impl Default for ReplyFeed {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplyFeed {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            tx,
            busy: AtomicBool::new(false),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.tx.subscribe()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn emit(&self, event_type: &str, data: Value) {
        let _ = self.tx.send(json!({
            "type": event_type,
            "data": data,
            "ts": utc_now_iso(),
        }));
    }

    pub fn start_guard(self: &Arc<Self>, label: &str) -> FeedBusyGuard {
        self.busy.store(true, Ordering::SeqCst);
        self.emit("start", json!({ "label": label }));
        FeedBusyGuard {
            feed: Arc::clone(self),
        }
    }
}

pub struct FeedBusyGuard {
    feed: Arc<ReplyFeed>,
}

impl Drop for FeedBusyGuard {
    fn drop(&mut self) {
        self.feed.busy.store(false, Ordering::SeqCst);
        self.feed.emit("end", json!({}));
    }
}

#[derive(Default)]
struct ConversationData {
    history: Vec<Value>,
    chat: Vec<ChatEntry>,
    proposals: HashMap<String, ProposalRecord>,
    proposal_order: Vec<String>,
    usage: TokenUsage,
}

pub struct Conversation {
    provider: RwLock<Arc<dyn LlmProvider>>,
    provider_error: RwLock<Option<String>>,
    room: Arc<RoomMemory>,
    mixes: Arc<SongMixMemory>,
    imports: Arc<ImportMemory>,
    audio_inputs: RwLock<Option<Arc<AudioInputManager>>>,
    feed: Arc<ReplyFeed>,
    turn_lock: Mutex<()>,
    data: RwLock<ConversationData>,
}

impl Conversation {
    pub fn new(
        provider: Arc<dyn LlmProvider>,
        room: Arc<RoomMemory>,
        mixes: Arc<SongMixMemory>,
        imports: Arc<ImportMemory>,
    ) -> Self {
        Self {
            provider: RwLock::new(provider),
            provider_error: RwLock::new(None),
            room,
            mixes,
            imports,
            audio_inputs: RwLock::new(None),
            feed: Arc::new(ReplyFeed::new()),
            turn_lock: Mutex::new(()),
            data: RwLock::new(ConversationData::default()),
        }
    }

    pub fn feed(&self) -> Arc<ReplyFeed> {
        Arc::clone(&self.feed)
    }

    pub fn set_audio_inputs(&self, audio_inputs: Arc<AudioInputManager>) {
        *self.audio_inputs.write().unwrap_or_else(|e| e.into_inner()) = Some(audio_inputs);
    }

    pub fn is_busy(&self) -> bool {
        self.feed.is_busy()
    }

    pub fn provider(&self) -> Arc<dyn LlmProvider> {
        Arc::clone(&self.provider.read().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn set_provider(&self, provider: Arc<dyn LlmProvider>, error: Option<String>) {
        *self.provider.write().unwrap_or_else(|e| e.into_inner()) = provider;
        *self.provider_error.write().unwrap_or_else(|e| e.into_inner()) = error;
    }

    pub fn ai_info(&self) -> Value {
        let mut info = self.provider().info();
        if let Some(ref err) = *self.provider_error.read().unwrap_or_else(|e| e.into_inner())
            && let Some(obj) = info.as_object_mut()
        {
            obj.insert("error".into(), json!(err));
        }
        info
    }

    pub fn chat_entries(&self) -> Vec<ChatEntry> {
        self.data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .chat
            .clone()
    }

    pub fn proposals_map(&self) -> HashMap<String, ProposalRecord> {
        self.data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .proposals
            .clone()
    }

    pub fn proposal_order(&self) -> Vec<String> {
        self.data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .proposal_order
            .clone()
    }

    pub fn get_proposal(&self, id: &str) -> Option<ProposalRecord> {
        self.data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .proposals
            .get(id)
            .cloned()
    }

    pub fn usage_summary(&self) -> Value {
        let u = &self.data.read().unwrap_or_else(|e| e.into_inner()).usage;
        json!({
            "input": u.input_tokens,
            "output": u.output_tokens,
            "cache_read": u.cache_read_tokens,
        })
    }

    pub fn add_usage(&self, u: &TokenUsage) {
        let mut d = self.data.write().unwrap_or_else(|e| e.into_inner());
        d.usage.input_tokens += u.input_tokens;
        d.usage.output_tokens += u.output_tokens;
        d.usage.cache_read_tokens += u.cache_read_tokens;
        let summary = json!({
            "input": d.usage.input_tokens,
            "output": d.usage.output_tokens,
            "cache_read": d.usage.cache_read_tokens,
        });
        drop(d);
        self.feed.emit("usage", summary);
    }

    pub fn add_chat_entry(
        &self,
        role: &str,
        text: &str,
        agent: Option<String>,
        thinking: Option<String>,
        proposal_id: Option<String>,
    ) -> ChatEntry {
        let entry = ChatEntry {
            id: Uuid::new_v4().simple().to_string()[..12].to_string(),
            role: role.to_string(),
            text: text.to_string(),
            agent,
            thinking,
            proposal_id,
            created_at: utc_now_iso(),
        };
        self.data
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .chat
            .push(entry.clone());
        entry
    }

    pub fn create_proposal(
        &self,
        raw_actions: &[Value],
        summary: &str,
        agent: Option<String>,
        tempo: f64,
    ) -> Result<ProposalRecord> {
        let actions = parse_and_validate_actions(raw_actions)?;
        let canonical_actions: Vec<Value> = actions
            .iter()
            .map(|a| serde_json::to_value(a).unwrap_or(Value::Null))
            .collect();
        let (rig, export_notes) = actions_to_rigspec(&actions, tempo);
        let steps: Vec<ProposalStepView> = actions
            .iter()
            .enumerate()
            .map(|(i, act)| ProposalStepView {
                index: i,
                action: act.action_name().to_string(),
                text: act.describe(),
                risk: act.risk(),
                destructive: act.is_destructive(),
                audible: act.is_audible(),
                status: StepStatus::Waiting,
                result_text: None,
                detail: None,
            })
            .collect();

        let id = format!("prop_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let record = ProposalRecord {
            id: id.clone(),
            created_at: utc_now_iso(),
            status: ProposalStatus::Pending,
            agent,
            summary: if summary.trim().is_empty() {
                format!("{} proposed change{}", steps.len(), if steps.len() == 1 { "" } else { "s" })
            } else {
                summary.trim().to_string()
            },
            actions: canonical_actions,
            steps,
            exportable: rig.is_some(),
            export_notes,
        };

        let mut d = self.data.write().unwrap_or_else(|e| e.into_inner());
        for existing in d.proposals.values_mut() {
            if existing.status == ProposalStatus::Pending {
                existing.status = ProposalStatus::Superseded;
            }
        }
        d.proposals.insert(id.clone(), record.clone());
        d.proposal_order.push(id);
        Ok(record)
    }

    pub fn update_proposal_status(&self, id: &str, status: ProposalStatus) -> Option<ProposalRecord> {
        let mut d = self.data.write().unwrap_or_else(|e| e.into_inner());
        let p = d.proposals.get_mut(id)?;
        p.status = status;
        Some(p.clone())
    }

    pub fn update_proposal_step(
        &self,
        id: &str,
        step_idx: usize,
        status: StepStatus,
        result_text: Option<String>,
        detail: Option<String>,
    ) {
        let mut d = self.data.write().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = d.proposals.get_mut(id)
            && let Some(step) = p.steps.get_mut(step_idx)
        {
            step.status = status;
            if result_text.is_some() {
                step.result_text = result_text;
            }
            if detail.is_some() {
                step.detail = detail;
            }
        }
    }

    pub fn record_outcome(&self, proposal_id: &str, outcomes: &[String], applied: bool) {
        let summary = if applied {
            format!("Applied Change Slip ({proposal_id}):\n{}", outcomes.join("\n"))
        } else {
            format!("Volunteer dismissed Change Slip ({proposal_id}).")
        };
        let mut d = self.data.write().unwrap_or_else(|e| e.into_inner());
        d.history.push(json!({ "role": "user", "content": summary }));
        if d.history.len() > 40 {
            let drain = d.history.len() - 40;
            d.history.drain(0..drain);
        }
    }

    pub fn reset(&self) {
        let mut d = self.data.write().unwrap_or_else(|e| e.into_inner());
        d.history.clear();
        d.chat.clear();
        d.proposals.clear();
        d.proposal_order.clear();
        d.usage = TokenUsage::default();
    }

    pub async fn send(
        &self,
        user_message: &str,
        extra_context: Option<&str>,
        snapshot: &SessionSnapshot,
    ) -> Result<Option<ProposalRecord>> {
        let _turn_guard = self.turn_lock.lock().await;
        let _busy_guard = self.feed.start_guard("Thinking…");

        let clean_msg = user_message.trim();
        if clean_msg.is_empty() && extra_context.is_none() {
            return Err(NaveMixError::Validation("Message cannot be empty.".into()));
        }

        if !clean_msg.is_empty() {
            self.add_chat_entry("user", clean_msg, None, None, None);
        }

        let mut notes = build_session_notes(snapshot, &self.room, &self.mixes, &self.imports);
        if let Some(ref ai) = *self.audio_inputs.read().unwrap_or_else(|e| e.into_inner())
            && let Some(live_sec) = ai.session_notes_section()
        {
            notes.push_str("\n\n");
            notes.push_str(&live_sec);
        }
        let mut turn_prompt = format!("[CURRENT SESSION]\n{notes}");
        if let Some(extra) = extra_context
            && !extra.trim().is_empty()
        {
            turn_prompt.push_str("\n\n[ATTACHED REPORT]\n");
            turn_prompt.push_str(extra.trim());
        }
        turn_prompt.push_str("\n\nThe volunteer says: ");
        turn_prompt.push_str(if clean_msg.is_empty() {
            "Please review the attached report and propose safe changes."
        } else {
            clean_msg
        });

        let mut working_messages = {
            let d = self.data.read().unwrap_or_else(|e| e.into_inner());
            let mut h = d.history.clone();
            h.push(json!({ "role": "user", "content": turn_prompt }));
            h
        };

        let provider = self.provider();
        let tools = assistant_tools();
        let feed_cb: EventCallback = {
            let feed = Arc::clone(&self.feed);
            Arc::new(move |ev: &str, data: Value| {
                feed.emit(ev, data);
            })
        };

        let mut fix_attempts = 0usize;
        let mut nudged_promise = false;
        let mut created_proposal: Option<ProposalRecord> = None;
        let mut final_text = String::new();
        let mut final_thinking = String::new();

        for step in 0..MAX_STEPS {
            self.feed.emit("step", json!({ "step": step + 1, "max": MAX_STEPS }));
            let reply = provider
                .create(SYSTEM_PROMPT, &tools, &working_messages, Some(Arc::clone(&feed_cb)))
                .await?;
            self.add_usage(&reply.usage);

            let mut step_text = Vec::new();
            let mut step_thinking = Vec::new();
            let mut tool_calls = Vec::new();

            for blk in &reply.content {
                match blk["type"].as_str().unwrap_or("") {
                    "text" => {
                        if let Some(t) = blk["text"].as_str()
                            && !t.trim().is_empty()
                        {
                            step_text.push(t.trim().to_string());
                        }
                    }
                    "thinking" => {
                        if let Some(t) = blk["thinking"].as_str()
                            && !t.trim().is_empty()
                        {
                            step_thinking.push(t.trim().to_string());
                        }
                    }
                    "tool_use" => {
                        tool_calls.push(blk.clone());
                    }
                    _ => {}
                }
            }

            if !step_text.is_empty() {
                final_text = step_text.join("\n\n");
            }
            if !step_thinking.is_empty() {
                if !final_thinking.is_empty() {
                    final_thinking.push('\n');
                }
                final_thinking.push_str(&step_thinking.join("\n"));
            }

            working_messages.push(json!({
                "role": "assistant",
                "content": reply.content,
            }));

            if tool_calls.is_empty() {
                // Guardrail: if model promised a change without calling propose_changes, nudge once
                if !nudged_promise
                    && created_proposal.is_none()
                    && promise_without_tool_re().is_match(&final_text)
                {
                    nudged_promise = true;
                    working_messages.push(json!({
                        "role": "user",
                        "content": "Reminder: you described making changes, but you didn't call `propose_changes` yet. Please call `propose_changes` with the exact typed actions now so the volunteer gets a Change Slip to approve."
                    }));
                    continue;
                }
                break;
            }

            let mut tool_results: Vec<Value> = Vec::new();
            let mut should_stop = false;

            for tc in &tool_calls {
                let tc_id = tc["id"].as_str().unwrap_or("tool_call").to_string();
                let tc_name = tc["name"].as_str().unwrap_or("");
                let tc_input = &tc["input"];

                match tc_name {
                    "propose_changes" => {
                        let raw_acts = tc_input["actions"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                        match self.create_proposal(
                            &raw_acts,
                            &final_text,
                            Some(provider.name().to_string()),
                            snapshot.tempo,
                        ) {
                            Ok(prop) => {
                                tool_results.push(json!({
                                    "type": "tool_result",
                                    "tool_use_id": tc_id,
                                    "content": format!("Change Slip {} created with {} step(s). Waiting for volunteer approval.", prop.id, prop.steps.len()),
                                }));
                                created_proposal = Some(prop);
                                should_stop = true;
                            }
                            Err(e) => {
                                fix_attempts += 1;
                                tool_results.push(json!({
                                    "type": "tool_result",
                                    "tool_use_id": tc_id,
                                    "is_error": true,
                                    "content": format!("Validation error: {e}. Fix the action JSON and call propose_changes again."),
                                }));
                                if fix_attempts > FIX_ATTEMPTS {
                                    should_stop = true;
                                }
                            }
                        }
                    }
                    "remember" => {
                        let facts: Vec<String> = tc_input["facts"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let forget: Vec<u32> = tc_input["forget"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_u64().map(|n| n as u32))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let added = self.room.add(&facts);
                        let removed = self.room.remove(&forget);
                        let msg = format!(
                            "Room Memory updated: saved {} fact(s), removed {} fact(s).",
                            added.len(),
                            removed.len()
                        );
                        tool_results.push(json!({
                            "type": "tool_result",
                            "tool_use_id": tc_id,
                            "content": msg,
                        }));
                    }
                    "listen_to_stems" => {
                        let req_song = tc_input["song"]
                            .as_str()
                            .map(str::to_string)
                            .or_else(|| self.mixes.current_song())
                            .or_else(|| snapshot.scenes.first().map(|s| s.name.clone()))
                            .unwrap_or_else(|| "Current song".into());
                        let scene_idx = snapshot
                            .scenes
                            .iter()
                            .find(|s| s.name.eq_ignore_ascii_case(&req_song))
                            .map(|s| s.index)
                            .or(snapshot.active_scene_index)
                            .unwrap_or(0);
                        let mut stem_paths: Vec<(String, std::path::PathBuf)> = Vec::new();
                        for tr in &snapshot.tracks {
                            if let Some(clip) = tr.clips.iter().find(|c| c.scene_index == scene_idx)
                                && let Some(ref fp) = clip.file_path
                            {
                                let p = std::path::PathBuf::from(fp);
                                if p.exists() {
                                    stem_paths.push((tr.name.clone(), p));
                                }
                            }
                        }
                        let report = if stem_paths.is_empty() {
                            format!("No local WAV/AIFF clip files found on disk for \"{req_song}\". Use the channel levels and diagnostics above instead.")
                        } else {
                            analyze_song_stems(&stem_paths)
                        };
                        self.add_chat_entry(
                            "heard",
                            &format!("Listened to {} stem(s) for \"{req_song}\".", stem_paths.len()),
                            None,
                            None,
                            None,
                        );
                        tool_results.push(json!({
                            "type": "tool_result",
                            "tool_use_id": tc_id,
                            "content": report,
                        }));
                    }
                    "listen_to_live_inputs" => {
                        let report = self
                            .audio_inputs
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_ref()
                            .and_then(|ai| ai.session_notes_section())
                            .unwrap_or_else(|| {
                                "No live audio input sources are configured yet. Tell the volunteer they can enable their Local Mic or add USB/virtual audio interfaces under Settings -> Audio Inputs.".into()
                            });
                        self.add_chat_entry(
                            "heard",
                            "Checked live microphone & audio input meters and spectrum.",
                            None,
                            None,
                            None,
                        );
                        tool_results.push(json!({
                            "type": "tool_result",
                            "tool_use_id": tc_id,
                            "content": report,
                        }));
                    }
                    other => {
                        tool_results.push(json!({
                            "type": "tool_result",
                            "tool_use_id": tc_id,
                            "is_error": true,
                            "content": format!("Unknown tool '{other}'. Available tools: propose_changes, remember, listen_to_stems."),
                        }));
                    }
                }
            }

            working_messages.push(json!({
                "role": "user",
                "content": tool_results,
            }));

            if should_stop {
                break;
            }
        }

        if final_text.is_empty() {
            final_text = if let Some(ref prop) = created_proposal {
                format!(
                    "Prepared a Change Slip with {} step{}. Review and press Apply when ready.",
                    prop.steps.len(),
                    if prop.steps.len() == 1 { "" } else { "s" }
                )
            } else {
                "Done.".into()
            };
        }

        // Persist compact user/assistant turn into conversation history
        {
            let mut d = self.data.write().unwrap_or_else(|e| e.into_inner());
            d.history.push(json!({
                "role": "user",
                "content": if clean_msg.is_empty() { "[Stem import review]" } else { clean_msg },
            }));
            d.history.push(json!({
                "role": "assistant",
                "content": final_text,
            }));
            if d.history.len() > 40 {
                let drain = d.history.len() - 40;
                d.history.drain(0..drain);
            }
        }

        self.add_chat_entry(
            "assistant",
            &final_text,
            Some(provider.name().to_string()),
            if final_thinking.is_empty() { None } else { Some(final_thinking) },
            created_proposal.as_ref().map(|p| p.id.clone()),
        );

        Ok(created_proposal)
    }
}
