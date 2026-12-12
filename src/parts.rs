//! Canonical church part tracks, stem classification, stereo L/R pairing, and folder heuristics.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

use crate::models::{FolderKey, round_n};

struct PartRule {
    name: &'static str,
    regex: Regex,
}

fn part_rules() -> &'static [PartRule] {
    static RULES: OnceLock<Vec<PartRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let specs: &[(&str, &str)] = &[
            ("Click", r"(?i)\b(click|metronome)\b"),
            ("Guide", r"(?i)\b(guide|cues?|count[\s_-]*in|md)\b"),
            ("SMPTE", r"(?i)\b(smpte|time[\s_-]*code|ltc)\b"),
            ("Loops", r"(?i)\b(drum\s*loop|loops?|perc\s*loop|seq(uence)?)\b"),
            ("Drums", r"(?i)\b(drums?|kick|snare|tom|hat|hihat|cymbal|overhead|oh|kit|clap|ride|crash)\b"),
            ("Perc", r"(?i)\b(perc(ussion)?|shaker|tamb(ourine)?|cajon|conga|bongo|timpani)\b"),
            ("Synth Bass", r"(?i)\b(synth\s*bass|sub\s*bass|moog\s*bass|808|bass\s*synth)\b"),
            ("Bass", r"(?i)\b(bass|ebass|upright)\b"),
            ("Acoustic", r"(?i)\b(acoustic|ag\d*|ac\s*gtr|nylon|mandolin|ukulele|banjo)\b"),
            ("Electric", r"(?i)\b(electric|eg\d*|el\s*gtr|gtr|guitar|lead\s*gtr|rhythm\s*gtr|baritone)\b"),
            ("Piano", r"(?i)\b(piano|grand|upright\s*piano|felt|rhodes|wurli|epiano|e-?piano)\b"),
            ("Organ", r"(?i)\b(organ|b3|hammond)\b"),
            ("Keys", r"(?i)\b(keys?|keyboard|nord|pad|pads|atmos|shimmer|drone)\b"),
            ("Strings", r"(?i)\b(strings?|violin|viola|cello|orchestra|orch)\b"),
            ("Horns", r"(?i)\b(horns?|brass|trumpet|sax|trombone|flute)\b"),
            ("Synths", r"(?i)\b(synth|arp|lead\s*synth|poly|pluck|bell)\b"),
            ("FX", r"(?i)\b(fx|sfx|riser|swell|impact|reverse|sweep)\b"),
            ("Lead Vocal", r"(?i)\b(lead\s*vox|lead\s*vocal|main\s*vox|main\s*vocal|lv)\b"),
            ("Choir", r"(?i)\b(choir|gang\s*vox|congregation)\b"),
            ("BGVs", r"(?i)\b(bgv|bv|backing\s*vox|backing\s*vocal|harm(ony|onies)?|soprano|alto|tenor|vox|vocal)\b"),
            ("Crowd", r"(?i)\b(crowd|room\s*mic|audience|applause)\b"),
        ];
        specs
            .iter()
            .map(|(name, pat)| PartRule {
                name,
                regex: Regex::new(pat).expect("valid part regex"),
            })
            .collect()
    })
}

fn folder_rules() -> &'static [(FolderKey, Regex)] {
    static RULES: OnceLock<Vec<(FolderKey, Regex)>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            (
                FolderKey::Playback,
                Regex::new(r"(?i)\b(click|guide|cue|count|loops?|playback|stems?|smpte|timecode|ltc|backing\s*track|tracks?|sequence|metronome|crowd|fx)\b")
                    .expect("valid regex"),
            ),
            (
                FolderKey::Vocals,
                Regex::new(r"(?i)\b(vox|vocal|voc|bgv|bv|choir|singer|harmon|lead\s*v|mic|speech|pastor|preacher|soprano|alto|tenor|announce)\b")
                    .expect("valid regex"),
            ),
            (
                FolderKey::Instruments,
                Regex::new(r"(?i)\b(drums?|kick|snare|toms?|hats?|overhead|perc|cajon|bass|gtr|guitar|acoustic|electric|eg\d*|ag\d*|keys?|piano|organ|synth|pad|rhodes|strings?|horns?|brass|nord|banjo|uke)\b")
                    .expect("valid regex"),
            ),
        ]
    })
}

fn keeps_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(click|guide|cue|count|smpte|timecode|ltc|metronome|drums?|kick|snare|perc|crowd|speech|pastor)\b")
            .expect("valid regex")
    })
}

fn smpte_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(smpte|time[\s_-]*code|ltc)\b").expect("valid regex"))
}

fn lr_suffix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(.*?)[\s._-]+(L|R|Left|Right)$").expect("valid regex"))
}

fn num_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d+[\s._-]+").expect("valid regex"))
}

fn take_suffix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\s._-]+\d+$").expect("valid regex"))
}

pub fn folder_color(folder: FolderKey) -> &'static str {
    match folder {
        FolderKey::Vocals => "coral",
        FolderKey::Instruments => "cobalt",
        FolderKey::Playback => "teal",
        FolderKey::Other => "slate",
    }
}

pub fn classify_folder(name: &str) -> FolderKey {
    for (key, re) in folder_rules() {
        if re.is_match(name) {
            return *key;
        }
    }
    FolderKey::Other
}

pub fn is_timecode_name(name: &str) -> bool {
    smpte_re().is_match(name)
}

pub fn default_keeps_key(name: &str) -> bool {
    keeps_key_re().is_match(name)
}

pub fn clean_stem_name(filename: &str) -> String {
    let raw_stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    let stripped = num_prefix_re().replace(raw_stem, "").trim().to_string();
    if stripped.is_empty() {
        raw_stem.to_string()
    } else {
        stripped
    }
}

pub fn part_for(stem_name: &str) -> Option<&'static str> {
    let cleaned = clean_stem_name(stem_name);
    for rule in part_rules() {
        if rule.regex.is_match(&cleaned) {
            return Some(rule.name);
        }
    }
    None
}

pub fn part_order(name: &str) -> usize {
    part_rules()
        .iter()
        .position(|r| r.name.eq_ignore_ascii_case(name))
        .unwrap_or(999)
}

/// Detect matched L/R stereo stem pairs and return pan side (-1 left, +1 right, 0 centre).
pub fn detect_stereo_pairs(file_ids: &[String]) -> HashMap<String, i8> {
    let mut sides: HashMap<String, i8> = file_ids.iter().map(|f| (f.clone(), 0i8)).collect();
    let mut by_base: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();

    for fid in file_ids {
        let stem = clean_stem_name(fid);
        if let Some(caps) = lr_suffix_re().captures(&stem) {
            let base = caps[1].trim().to_ascii_lowercase();
            let side_tok = caps[2].to_ascii_lowercase();
            let parent = Path::new(fid)
                .parent()
                .and_then(|p| p.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let entry = by_base.entry(format!("{parent}::{base}")).or_default();
            if side_tok.starts_with('l') {
                entry.0 = Some(fid.clone());
            } else {
                entry.1 = Some(fid.clone());
            }
        }
    }

    for (_k, (left, right)) in by_base {
        if let (Some(l), Some(r)) = (left, right) {
            sides.insert(l, -1);
            sides.insert(r, 1);
        }
    }
    sides
}

/// Group a song's stem file IDs into ordered canonical church part tracks.
pub fn plan_parts(file_ids: &[String]) -> Vec<(String, Vec<String>)> {
    let mut grouped: HashMap<String, Vec<String>> = HashMap::new();
    for fid in file_ids {
        let part = if let Some(p) = part_for(fid) {
            p.to_string()
        } else {
            let mut stem = clean_stem_name(fid);
            if let Some(caps) = lr_suffix_re().captures(&stem) {
                stem = caps[1].trim().to_string();
            }
            let trimmed = take_suffix_re().replace(&stem, "").trim().to_string();
            if trimmed.is_empty() {
                clean_stem_name(fid)
            } else {
                trimmed
            }
        };
        grouped.entry(part).or_default().push(fid.clone());
    }

    let mut ordered: Vec<(String, Vec<String>)> = grouped.into_iter().collect();
    ordered.sort_by(|(a, _), (b, _)| {
        part_order(a)
            .cmp(&part_order(b))
            .then_with(|| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()))
    });
    ordered
}

/// Choose a headroom-safe starting fader so N simultaneous part tracks don't clip Main.
pub fn starting_fader_db(part_count: usize) -> f64 {
    let n = part_count.max(1) as f64;
    let db = -10.0 * n.log10() - 2.0;
    round_n(db.clamp(-18.0, -4.0), 1)
}
