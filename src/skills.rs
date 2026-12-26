use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::midi2tab::{
    configure_auto_freeform_for_pitches, remap_pitch_columns_to_track, MAX_RABIT_TRACKS,
};
use crate::model::{
    InstrumentKind, Song, Track, TrackSpace, MUTED_STRING, OPEN_STRING_TO_MIDI_NOTE,
    STOPPED_STRING,
};
use crate::theme::AppOptions;

pub const SKILL_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillScope {
    Selection,
    Track,
    Song,
}

impl Default for SkillScope {
    fn default() -> Self {
        Self::Track
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillOutputMode {
    InPlace,
    NewTrack,
}

impl Default for SkillOutputMode {
    fn default() -> Self {
        Self::InPlace
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SkillParamKind {
    Note { default: String },
    Int {
        default: i32,
        min: i32,
        max: i32,
    },
    Bool { default: bool },
    Choice {
        options: Vec<String>,
        default: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillParamDef {
    pub key: String,
    pub label: String,
    #[serde(flatten)]
    pub kind: SkillParamKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamVal {
    Str(String),
    Int(i32),
    Bool(bool),
}

impl ParamVal {
    fn as_str(&self) -> Option<&str> {
        match self {
            ParamVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_i32(&self) -> Option<i32> {
        match self {
            ParamVal::Int(v) => Some(*v),
            ParamVal::Str(s) => s.trim().parse::<i32>().ok(),
            ParamVal::Bool(b) => Some(if *b { 1 } else { 0 }),
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            ParamVal::Bool(b) => Some(*b),
            ParamVal::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => Some(true),
                "false" | "0" | "no" => Some(false),
                _ => None,
            },
            ParamVal::Int(v) => Some(*v != 0),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_schema_version() -> u32 {
    SKILL_SCHEMA_VERSION
}

fn default_fold_mode() -> ParamVal {
    ParamVal::Str("octave_fold".to_string())
}

fn default_collision_mode() -> ParamVal {
    ParamVal::Str("drop_dupes".to_string())
}

fn default_voice_strategy() -> ParamVal {
    ParamVal::Str("outer".to_string())
}

fn default_false_val() -> ParamVal {
    ParamVal::Bool(false)
}

fn default_true_val() -> ParamVal {
    ParamVal::Bool(true)
}

fn default_one_val() -> ParamVal {
    ParamVal::Int(1)
}

fn default_zero_val() -> ParamVal {
    ParamVal::Int(0)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SkillStep {
    FoldRange {
        min: ParamVal,
        max: ParamVal,
        #[serde(default = "default_fold_mode")]
        mode: ParamVal,
        #[serde(default = "default_collision_mode")]
        collision: ParamVal,
    },
    Transpose {
        semitones: ParamVal,
    },
    SnapScale {
        root: ParamVal,
        scale: ParamVal,
    },
    KeepVoices {
        max_voices: ParamVal,
        #[serde(default = "default_voice_strategy")]
        strategy: ParamVal,
    },
    ConvertPowerChord {
        #[serde(default = "default_false_val")]
        include_octave: ParamVal,
    },
    SimplifyTriad,
    OctaveDouble {
        shift: ParamVal,
    },
    DedupePitches,
    PitchMap {
        #[serde(default)]
        map: BTreeMap<u8, u8>,
        #[serde(default)]
        from_note: Option<ParamVal>,
        #[serde(default)]
        to_note: Option<ParamVal>,
        #[serde(default = "default_false_val")]
        drop_unmapped: ParamVal,
    },
    StripFx {
        #[serde(default = "default_true_val")]
        string_fx: ParamVal,
        #[serde(default = "default_true_val")]
        muted: ParamVal,
        #[serde(default = "default_false_val")]
        stops: ParamVal,
        #[serde(default = "default_false_val")]
        track_fx: ParamVal,
    },
    CleanupStops,
    AccentPattern {
        #[serde(default = "default_one_val")]
        every: ParamVal,
        #[serde(default = "default_zero_val")]
        offset: ParamVal,
        #[serde(default = "default_false_val")]
        strong_soft: ParamVal,
        #[serde(default = "default_true_val")]
        weak_soft: ParamVal,
    },
    SetTuning {
        target: ParamVal,
    },
    RemapToTrack {
        #[serde(default = "default_true_val")]
        prefer_low_frets: ParamVal,
        #[serde(default = "default_true_val")]
        allow_overflow: ParamVal,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSpec {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default_scope: SkillScope,
    #[serde(default = "default_true")]
    pub skip_drums: bool,
    #[serde(default)]
    pub output_mode: SkillOutputMode,
    #[serde(default)]
    pub params: Vec<SkillParamDef>,
    #[serde(default)]
    pub steps: Vec<SkillStep>,
}

#[derive(Clone, Debug)]
pub struct LoadedSkill {
    pub spec: SkillSpec,
    pub built_in: bool,
    pub file_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct SkillReport {
    pub tracks_processed: usize,
    pub tracks_created: usize,
    pub notes_in: usize,
    pub notes_out: usize,
    pub notes_folded: usize,
    pub notes_snapped: usize,
    pub notes_deduped: usize,
    pub notes_dropped: usize,
    pub notes_added: usize,
    pub notes_oob: usize,
    pub fx_stripped: usize,
    pub summary_lines: Vec<String>,
}

impl SkillReport {
    pub fn format_lines(&self, dry_run: bool) -> Vec<String> {
        let mut lines = Vec::new();
        let verb = if dry_run { "Preview" } else { "Applied" };
        lines.push(format!(
            "{verb}: {} track(s) processed · {} → {} note(s).",
            self.tracks_processed, self.notes_in, self.notes_out
        ));
        if self.tracks_created > 0 {
            lines.push(format!("Created {} new track(s).", self.tracks_created));
        }
        if self.notes_folded > 0 {
            lines.push(format!("{} note(s) shifted/folded into range.", self.notes_folded));
        }
        if self.notes_snapped > 0 {
            lines.push(format!("{} note(s) snapped to scale.", self.notes_snapped));
        }
        if self.notes_added > 0 {
            lines.push(format!("{} note(s) added.", self.notes_added));
        }
        if self.notes_deduped > 0 {
            lines.push(format!("{} duplicate pitch(es) removed.", self.notes_deduped));
        }
        if self.fx_stripped > 0 {
            lines.push(format!("{} articulation(s)/marker(s) cleaned.", self.fx_stripped));
        }
        if self.notes_dropped > 0 {
            lines.push(format!(
                "{} note(s) could not fit or were dropped.",
                self.notes_dropped
            ));
        }
        if self.notes_oob > 0 {
            lines.push(format!(
                "{} note(s) exceeded track highest fret (placed beyond limit).",
                self.notes_oob
            ));
        }
        for l in &self.summary_lines {
            lines.push(l.clone());
        }
        lines
    }
}

pub fn default_param_values(spec: &SkillSpec) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for p in &spec.params {
        let v = match &p.kind {
            SkillParamKind::Note { default } => default.clone(),
            SkillParamKind::Int { default, .. } => default.to_string(),
            SkillParamKind::Bool { default } => default.to_string(),
            SkillParamKind::Choice { default, .. } => default.clone(),
        };
        map.insert(p.key.clone(), v);
    }
    map
}

/// Parses a note name like `"C3"`, `"F#4"`, `"Gb4"`, `"Bb2"`, `"C-1"`, or raw MIDI `"48"` (`0..=127`).
/// Standard MIDI convention: `C4 = 60`, `C3 = 48`, `C6 = 84`.
pub fn parse_note_name(input: &str) -> Result<i32, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("Empty note value.".to_string());
    }
    if let Ok(num) = s.parse::<i32>() {
        if (0..=127).contains(&num) {
            return Ok(num);
        }
        return Err(format!("MIDI note {num} is out of range (0..=127)."));
    }

    let mut chars = s.chars().peekable();
    let letter = chars
        .next()
        .ok_or_else(|| format!("Invalid note '{s}'."))?
        .to_ascii_uppercase();
    let base: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(format!("Invalid note letter in '{s}'.")),
    };
    let mut acc = 0i32;
    while let Some(&c) = chars.peek() {
        match c {
            '#' => {
                acc += 1;
                chars.next();
            }
            'b' | 'B' => {
                acc -= 1;
                chars.next();
            }
            _ => break,
        }
    }
    let oct_str: String = chars.collect();
    let oct = oct_str
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("Invalid octave in note '{s}' (try C3, F#4, or 48)."))?;
    let midi = (oct + 1) * 12 + base + acc;
    if !(0..=127).contains(&midi) {
        return Err(format!("Note '{s}' (MIDI {midi}) is out of range 0..=127."));
    }
    Ok(midi)
}

pub fn format_note_name_flat(midi: i32) -> String {
    const NAMES: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"];
    let clamped = midi.clamp(0, 127);
    let oct = (clamped / 12) - 1;
    let pc = (clamped % 12) as usize;
    format!("{}{}", NAMES[pc], oct)
}

fn pitch_class_from_str(s: &str) -> Result<i32, String> {
    let trimmed = s.trim();
    if let Ok(n) = trimmed.parse::<i32>() {
        return Ok(n.rem_euclid(12));
    }
    let mut chars = trimmed.chars();
    let letter = chars
        .next()
        .ok_or_else(|| format!("Invalid root note '{s}'."))?
        .to_ascii_uppercase();
    let base: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(format!("Invalid root note '{s}'.")),
    };
    let mut acc = 0i32;
    for c in chars {
        match c {
            '#' => acc += 1,
            'b' | 'B' => acc -= 1,
            _ => {}
        }
    }
    Ok((base + acc).rem_euclid(12))
}

fn scale_intervals(name: &str) -> Result<&'static [i32], String> {
    match name.trim().to_ascii_lowercase().as_str() {
        "major" | "ionian" => Ok(&[0, 2, 4, 5, 7, 9, 11]),
        "minor" | "natural_minor" | "aeolian" => Ok(&[0, 2, 3, 5, 7, 8, 10]),
        "harmonic_minor" => Ok(&[0, 2, 3, 5, 7, 8, 11]),
        "melodic_minor" => Ok(&[0, 2, 3, 5, 7, 9, 11]),
        "pentatonic_major" | "major_pentatonic" => Ok(&[0, 2, 4, 7, 9]),
        "pentatonic_minor" | "minor_pentatonic" => Ok(&[0, 3, 5, 7, 10]),
        "blues" => Ok(&[0, 3, 5, 6, 7, 10]),
        "dorian" => Ok(&[0, 2, 3, 5, 7, 9, 10]),
        "phrygian" => Ok(&[0, 1, 3, 5, 7, 8, 10]),
        "lydian" => Ok(&[0, 2, 4, 6, 7, 9, 11]),
        "mixolydian" => Ok(&[0, 2, 4, 5, 7, 9, 10]),
        "chromatic" => Ok(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]),
        other => Err(format!("Unknown scale '{other}'.")),
    }
}

fn resolve_string(val: &ParamVal, args: &BTreeMap<String, String>) -> String {
    if let Some(s) = val.as_str() {
        if let Some(key) = s.strip_prefix('$') {
            if let Some(v) = args.get(key) {
                return v.clone();
            }
        }
        return s.to_string();
    }
    match val {
        ParamVal::Int(v) => v.to_string(),
        ParamVal::Bool(b) => b.to_string(),
        ParamVal::Str(s) => s.clone(),
    }
}

fn resolve_i32(val: &ParamVal, args: &BTreeMap<String, String>, label: &str) -> Result<i32, String> {
    if let Some(s) = val.as_str() {
        if let Some(key) = s.strip_prefix('$') {
            let raw = args
                .get(key)
                .ok_or_else(|| format!("Missing parameter '${key}' for {label}."))?;
            return raw
                .trim()
                .parse::<i32>()
                .map_err(|_| format!("Invalid integer '{raw}' for '{key}'."));
        }
        return s
            .trim()
            .parse::<i32>()
            .map_err(|_| format!("Invalid integer '{s}' for {label}."));
    }
    val.as_i32()
        .ok_or_else(|| format!("Expected integer for {label}."))
}

fn resolve_note(val: &ParamVal, args: &BTreeMap<String, String>, label: &str) -> Result<i32, String> {
    let raw = resolve_string(val, args);
    parse_note_name(&raw).map_err(|e| format!("{label}: {e}"))
}

fn resolve_bool(val: &ParamVal, args: &BTreeMap<String, String>) -> bool {
    if let Some(s) = val.as_str() {
        if let Some(key) = s.strip_prefix('$') {
            if let Some(raw) = args.get(key) {
                return matches!(
                    raw.trim().to_ascii_lowercase().as_str(),
                    "true" | "1" | "yes"
                );
            }
        }
    }
    val.as_bool().unwrap_or(false)
}

fn snap_pitch_to_scale(pitch: i32, root_pc: i32, intervals: &[i32]) -> i32 {
    let pc = (pitch - root_pc).rem_euclid(12);
    if intervals.contains(&pc) {
        return pitch;
    }
    let mut best_pitch = pitch;
    let mut best_dist = i32::MAX;
    for d in 1..=6 {
        for cand in [pitch - d, pitch + d] {
            if !(0..=127).contains(&cand) {
                continue;
            }
            let c_pc = (cand - root_pc).rem_euclid(12);
            if intervals.contains(&c_pc) && d < best_dist {
                best_dist = d;
                best_pitch = cand;
            }
        }
        if best_dist < i32::MAX {
            break;
        }
    }
    best_pitch
}

fn apply_target_tuning(
    tr: &mut Track,
    target: &str,
    cols: &[Vec<(i32, u8)>],
) -> Result<(), String> {
    match target.trim() {
        "Guitar 6 Standard" => {
            tr.instrument_kind = InstrumentKind::Guitar6;
            tr.string_count = 6;
            tr.tuning = InstrumentKind::Guitar6.default_tuning();
            tr.highest_note = 24;
            tr.is_drum = false;
        }
        "Guitar 6 Drop D" => {
            tr.instrument_kind = InstrumentKind::Guitar6;
            tr.string_count = 6;
            tr.tuning = [-2, 0, 0, 0, 0, 0, 0, 0];
            tr.highest_note = 24;
            tr.is_drum = false;
        }
        "Guitar 7 Standard" => {
            tr.instrument_kind = InstrumentKind::Guitar7;
            tr.string_count = 7;
            tr.tuning = InstrumentKind::Guitar7.default_tuning();
            tr.highest_note = 24;
            tr.is_drum = false;
        }
        "Guitar 8 Standard" => {
            tr.instrument_kind = InstrumentKind::Guitar8;
            tr.string_count = 8;
            tr.tuning = InstrumentKind::Guitar8.default_tuning();
            tr.highest_note = 24;
            tr.is_drum = false;
        }
        "Bass 4 Standard" => {
            tr.instrument_kind = InstrumentKind::Bass4;
            tr.string_count = 4;
            tr.tuning = InstrumentKind::Bass4.default_tuning();
            tr.highest_note = 24;
            tr.is_drum = false;
        }
        "Bass 5 Standard" => {
            tr.instrument_kind = InstrumentKind::Bass5;
            tr.string_count = 5;
            tr.tuning = InstrumentKind::Bass5.default_tuning();
            tr.highest_note = 24;
            tr.is_drum = false;
        }
        "Banjo 5 Open G" => {
            tr.instrument_kind = InstrumentKind::Banjo5;
            tr.string_count = 5;
            tr.tuning = InstrumentKind::Banjo5.default_tuning();
            tr.highest_note = 24;
            tr.is_drum = false;
        }
        "Auto Free-Form (7 str)" | "Auto Free-Form (8 str)" => {
            let mut mn = 127i32;
            let mut mx = 0i32;
            for col in cols {
                for &(p, _) in col {
                    mn = mn.min(p);
                    mx = mx.max(p);
                }
            }
            if mn > mx {
                mn = 40;
                mx = 76;
            }
            let use_8 = target.contains('8');
            configure_auto_freeform_for_pitches(
                tr,
                mn.clamp(0, 127) as u8,
                mx.clamp(0, 127) as u8,
                use_8,
            );
        }
        other => return Err(format!("Unknown target tuning '{other}'.")),
    }
    Ok(())
}

/// Applies `spec` to `song` (modifying a clone when `dry_run` is true) and returns `(modified_song_opt, report)`.
/// When `scope` is `Selection`, `selection` must provide `(anchor_track, start_space, end_space, all_tracks)`.
pub fn run_skill_on_song(
    song: &Song,
    spec: &SkillSpec,
    scope: SkillScope,
    active_track: usize,
    selection: Option<(usize, usize, usize, bool)>,
    args: &BTreeMap<String, String>,
    next_uid: u64,
    dry_run: bool,
) -> Result<(Option<Song>, SkillReport), String> {
    if spec.steps.is_empty() {
        return Err("This skill has no steps defined.".to_string());
    }

    let mut working = song.clone();
    let mut report = SkillReport::default();
    let mut uid_counter = next_uid;
    let mut new_tracks_to_append: Vec<Track> = Vec::new();

    let target_tracks: Vec<usize> = match scope {
        SkillScope::Song => (0..song.tracks.len()).collect(),
        SkillScope::Track => {
            if active_track < song.tracks.len() {
                vec![active_track]
            } else {
                Vec::new()
            }
        }
        SkillScope::Selection => {
            if let Some((ti, _, _, all_tracks)) = selection {
                if all_tracks {
                    (0..song.tracks.len()).collect()
                } else if ti < song.tracks.len() {
                    vec![ti]
                } else {
                    Vec::new()
                }
            } else if active_track < song.tracks.len() {
                vec![active_track]
            } else {
                Vec::new()
            }
        }
    };

    if target_tracks.is_empty() {
        return Err("No valid tracks found for the selected scope.".to_string());
    }

    let (sel_anchor_tr, sel_plain_start, sel_plain_end) = match (scope, selection) {
        (SkillScope::Selection, Some((ti, s0, s1, _))) if ti < song.tracks.len() => {
            let atr = &song.tracks[ti];
            (
                Some(ti),
                atr.track_space_to_plain(s0),
                atr.track_space_to_plain(s1),
            )
        }
        _ => (None, 0, 0),
    };

    for ti in target_tracks {
        let src_tr = &song.tracks[ti];
        if spec.skip_drums && src_tr.is_drum {
            continue;
        }
        let sp_len = src_tr.spaces.len();
        if sp_len == 0 {
            continue;
        }
        let (r0, r1) = if let Some(anchor_ti) = sel_anchor_tr {
            if let Some((_, s0, s1, _)) = selection {
                if ti == anchor_ti {
                    (s0.min(sp_len - 1), s1.min(sp_len - 1))
                } else {
                    (
                        src_tr.plain_to_track_space(sel_plain_start).min(sp_len - 1),
                        src_tr.plain_to_track_space(sel_plain_end).min(sp_len - 1),
                    )
                }
            } else {
                (0, sp_len - 1)
            }
        } else {
            (0, sp_len - 1)
        };

        let mut dst_tr = src_tr.clone();
        let str_lim = (src_tr.string_count as usize).clamp(1, 8);
        let range_len = r1.saturating_sub(r0) + 1;

        let mut cols: Vec<Vec<(i32, u8)>> = Vec::with_capacity(range_len);
        let mut specials: Vec<Vec<(usize, u8, u8)>> = Vec::with_capacity(range_len);
        let mut plain_offsets: Vec<usize> = Vec::with_capacity(range_len);

        for sp_idx in r0..=r1 {
            let sp = &src_tr.spaces[sp_idx];
            plain_offsets.push(src_tr.track_space_to_plain(sp_idx));
            let mut pitches = Vec::new();
            let mut sp_spec = Vec::new();
            for ls in 0..str_lim {
                let n = sp.notes[ls];
                let eff = sp.effects[ls];
                if n >= 0x80 {
                    let pitch = if src_tr.is_drum {
                        i32::from(n - 0x80)
                    } else {
                        i32::from(OPEN_STRING_TO_MIDI_NOTE.get(ls).copied().unwrap_or(0))
                            + i32::from(src_tr.tuning[ls])
                            + i32::from(src_tr.transpose_half_steps)
                            + i32::from(n - 0x80)
                    };
                    pitches.push((pitch, eff));
                } else if n == MUTED_STRING || n == STOPPED_STRING {
                    sp_spec.push((ls, n, eff));
                }
            }
            report.notes_in += pitches.len();
            cols.push(pitches);
            specials.push(sp_spec);
        }

        let mut prefer_low_frets = false;
        let mut allow_overflow = true;
        let mut needs_remap = spec.output_mode == SkillOutputMode::NewTrack;

        for step in &spec.steps {
            match step {
                SkillStep::FoldRange {
                    min,
                    max,
                    mode,
                    collision,
                } => {
                    let lo = resolve_note(min, args, "min")?;
                    let hi = resolve_note(max, args, "max")?;
                    if lo > hi {
                        return Err(format!(
                            "Minimum note ({}) cannot be higher than maximum note ({}).",
                            format_note_name_flat(lo),
                            format_note_name_flat(hi)
                        ));
                    }
                    let mode_s = resolve_string(mode, args).to_ascii_lowercase();
                    let drop_dupes = resolve_string(collision, args).to_ascii_lowercase() != "keep";
                    for col in &mut cols {
                        let mut out = Vec::with_capacity(col.len());
                        let mut seen = HashSet::new();
                        for &(p, eff) in col.iter() {
                            let new_p = if p >= lo && p <= hi {
                                Some(p)
                            } else {
                                match mode_s.as_str() {
                                    "clamp" => {
                                        report.notes_folded += 1;
                                        Some(p.clamp(lo, hi))
                                    }
                                    "drop" => {
                                        report.notes_dropped += 1;
                                        None
                                    }
                                    _ => {
                                        // octave_fold
                                        let mut np = p;
                                        while np < lo {
                                            np += 12;
                                        }
                                        while np > hi {
                                            np -= 12;
                                        }
                                        if np < lo || np > hi {
                                            np = np.clamp(lo, hi);
                                        }
                                        if np != p {
                                            report.notes_folded += 1;
                                        }
                                        Some(np)
                                    }
                                }
                            };
                            if let Some(np) = new_p {
                                if drop_dupes {
                                    if seen.insert(np) {
                                        out.push((np, eff));
                                    } else {
                                        report.notes_deduped += 1;
                                    }
                                } else {
                                    out.push((np, eff));
                                }
                            }
                        }
                        *col = out;
                    }
                    needs_remap = true;
                }
                SkillStep::Transpose { semitones } => {
                    let delta = resolve_i32(semitones, args, "semitones")?;
                    for col in &mut cols {
                        for item in col.iter_mut() {
                            let np = (item.0 + delta).clamp(0, 127);
                            if np != item.0 {
                                item.0 = np;
                                report.notes_folded += 1;
                            }
                        }
                    }
                    needs_remap = true;
                }
                SkillStep::SnapScale { root, scale } => {
                    let root_s = resolve_string(root, args);
                    let scale_s = resolve_string(scale, args);
                    let root_pc = pitch_class_from_str(&root_s)?;
                    let intervals = scale_intervals(&scale_s)?;
                    for col in &mut cols {
                        let mut seen = HashSet::new();
                        let mut out = Vec::with_capacity(col.len());
                        for &(p, eff) in col.iter() {
                            let np = snap_pitch_to_scale(p, root_pc, intervals);
                            if np != p {
                                report.notes_snapped += 1;
                            }
                            if seen.insert(np) {
                                out.push((np, eff));
                            } else {
                                report.notes_deduped += 1;
                            }
                        }
                        *col = out;
                    }
                    needs_remap = true;
                }
                SkillStep::KeepVoices {
                    max_voices,
                    strategy,
                } => {
                    let k = resolve_i32(max_voices, args, "max_voices")?.max(1) as usize;
                    let strat = resolve_string(strategy, args).to_ascii_lowercase();
                    for col in &mut cols {
                        if col.len() <= k {
                            continue;
                        }
                        let mut sorted = col.clone();
                        sorted.sort_by_key(|&(p, _)| p);
                        let kept: Vec<(i32, u8)> = match strat.as_str() {
                            "lowest" => sorted.into_iter().take(k).collect(),
                            "highest" => {
                                let skip = sorted.len() - k;
                                sorted.into_iter().skip(skip).collect()
                            }
                            "inner" => {
                                let extra = sorted.len() - k;
                                let left = extra / 2;
                                sorted.into_iter().skip(left).take(k).collect()
                            }
                            _ => {
                                // outer: keep bass + melody first, then highest remaining
                                let mut pick = Vec::with_capacity(k);
                                if k == 1 {
                                    pick.push(*sorted.last().unwrap());
                                } else {
                                    pick.push(sorted[0]);
                                    let need_hi = k - 1;
                                    let start = sorted.len() - need_hi;
                                    pick.extend_from_slice(&sorted[start..]);
                                }
                                pick
                            }
                        };
                        report.notes_dropped += col.len().saturating_sub(kept.len());
                        *col = kept;
                    }
                    needs_remap = true;
                }
                SkillStep::ConvertPowerChord { include_octave } => {
                    let add_oct = resolve_bool(include_octave, args);
                    for col in &mut cols {
                        if col.is_empty() {
                            continue;
                        }
                        let root = col.iter().min_by_key(|&&(p, _)| p).copied().unwrap();
                        let mut out = vec![root];
                        let fifth = root.0 + 7;
                        if fifth <= 127 {
                            out.push((fifth, 0));
                            report.notes_added += 1;
                        }
                        if add_oct && root.0 + 12 <= 127 {
                            out.push((root.0 + 12, 0));
                            report.notes_added += 1;
                        }
                        report.notes_dropped += col.len().saturating_sub(1);
                        *col = out;
                    }
                    needs_remap = true;
                }
                SkillStep::SimplifyTriad => {
                    for col in &mut cols {
                        if col.len() <= 3 {
                            continue;
                        }
                        let mut sorted = col.clone();
                        sorted.sort_by_key(|&(p, _)| p);
                        let root = sorted[0];
                        let root_pc = root.0.rem_euclid(12);
                        let mut out = vec![root];
                        let mut kept_pcs = HashSet::new();
                        kept_pcs.insert(0);
                        for &(p, eff) in sorted.iter().skip(1) {
                            let rel = (p - root_pc).rem_euclid(12);
                            if matches!(rel, 3 | 4 | 6 | 7 | 8) && kept_pcs.insert(rel) {
                                out.push((p, eff));
                                if out.len() >= 3 {
                                    break;
                                }
                            }
                        }
                        report.notes_dropped += col.len().saturating_sub(out.len());
                        *col = out;
                    }
                    needs_remap = true;
                }
                SkillStep::OctaveDouble { shift } => {
                    let delta = resolve_i32(shift, args, "shift")?;
                    for col in &mut cols {
                        let mut existing: HashSet<i32> = col.iter().map(|&(p, _)| p).collect();
                        let extras: Vec<(i32, u8)> = col
                            .iter()
                            .filter_map(|&(p, eff)| {
                                let np = p + delta;
                                if (0..=127).contains(&np) && existing.insert(np) {
                                    Some((np, eff))
                                } else {
                                    None
                                }
                            })
                            .collect();
                        report.notes_added += extras.len();
                        col.extend(extras);
                    }
                    needs_remap = true;
                }
                SkillStep::DedupePitches => {
                    for col in &mut cols {
                        let mut seen = HashSet::new();
                        let mut out = Vec::with_capacity(col.len());
                        for &(p, eff) in col.iter() {
                            if seen.insert(p) {
                                out.push((p, eff));
                            } else {
                                report.notes_deduped += 1;
                            }
                        }
                        *col = out;
                    }
                    needs_remap = true;
                }
                SkillStep::PitchMap {
                    map,
                    from_note,
                    to_note,
                    drop_unmapped,
                } => {
                    let mut effective_map: BTreeMap<i32, i32> =
                        map.iter().map(|(&k, &v)| (i32::from(k), i32::from(v))).collect();
                    if let (Some(f), Some(t)) = (from_note, to_note) {
                        let fn_i = resolve_note(f, args, "from_note")?;
                        let tn_i = resolve_note(t, args, "to_note")?;
                        effective_map.insert(fn_i, tn_i);
                    }
                    let drop_un = resolve_bool(drop_unmapped, args);
                    for col in &mut cols {
                        let mut out = Vec::with_capacity(col.len());
                        for &(p, eff) in col.iter() {
                            if let Some(&mapped) = effective_map.get(&p) {
                                if mapped != p {
                                    report.notes_folded += 1;
                                }
                                out.push((mapped.clamp(0, 127), eff));
                            } else if !drop_un {
                                out.push((p, eff));
                            } else {
                                report.notes_dropped += 1;
                            }
                        }
                        *col = out;
                    }
                    needs_remap = true;
                }
                SkillStep::StripFx {
                    string_fx,
                    muted,
                    stops,
                    track_fx,
                } => {
                    let clr_sfx = resolve_bool(string_fx, args);
                    let clr_muted = resolve_bool(muted, args);
                    let clr_stops = resolve_bool(stops, args);
                    let clr_tfx = resolve_bool(track_fx, args);
                    if clr_sfx {
                        for col in &mut cols {
                            for item in col.iter_mut() {
                                if item.1 != 0 {
                                    item.1 = 0;
                                    report.fx_stripped += 1;
                                }
                            }
                        }
                    }
                    if clr_muted || clr_stops {
                        for sp_s in &mut specials {
                            let before = sp_s.len();
                            sp_s.retain(|&(_, code, _)| {
                                !((clr_muted && code == MUTED_STRING)
                                    || (clr_stops && code == STOPPED_STRING))
                            });
                            report.fx_stripped += before.saturating_sub(sp_s.len());
                        }
                    }
                    if clr_tfx {
                        let mut removed = 0usize;
                        dst_tr.track_effects.retain(|&sp, v| {
                            if sp >= r0 && sp <= r1 {
                                removed += v.len();
                                false
                            } else {
                                true
                            }
                        });
                        report.fx_stripped += removed;
                    }
                    needs_remap = true;
                }
                SkillStep::CleanupStops => {
                    for (idx, sp_s) in specials.iter_mut().enumerate() {
                        if !cols[idx].is_empty() {
                            let before = sp_s.len();
                            sp_s.retain(|&(_, code, _)| code != STOPPED_STRING);
                            report.fx_stripped += before.saturating_sub(sp_s.len());
                        } else {
                            // keep at most one stop marker on an otherwise empty space
                            let mut seen_stop = false;
                            let before = sp_s.len();
                            sp_s.retain(|&(_, code, _)| {
                                if code == STOPPED_STRING {
                                    if seen_stop {
                                        false
                                    } else {
                                        seen_stop = true;
                                        true
                                    }
                                } else {
                                    true
                                }
                            });
                            report.fx_stripped += before.saturating_sub(sp_s.len());
                        }
                    }
                    needs_remap = true;
                }
                SkillStep::AccentPattern {
                    every,
                    offset,
                    strong_soft,
                    weak_soft,
                } => {
                    let step_n = resolve_i32(every, args, "every")?.max(1) as usize;
                    let off_n = resolve_i32(offset, args, "offset")?.max(0) as usize;
                    let s_soft = resolve_bool(strong_soft, args);
                    let w_soft = resolve_bool(weak_soft, args);
                    for (idx, col) in cols.iter_mut().enumerate() {
                        let is_strong = (plain_offsets[idx] + off_n) % step_n == 0;
                        let want_soft = if is_strong { s_soft } else { w_soft };
                        for item in col.iter_mut() {
                            if want_soft {
                                if item.1 == 0 {
                                    item.1 = 0x28; // '(' soft note
                                }
                            } else if item.1 == 0x28 {
                                item.1 = 0;
                            }
                        }
                    }
                    needs_remap = true;
                }
                SkillStep::SetTuning { target } => {
                    let target_s = resolve_string(target, args);
                    apply_target_tuning(&mut dst_tr, &target_s, &cols)?;
                    needs_remap = true;
                }
                SkillStep::RemapToTrack {
                    prefer_low_frets: plf,
                    allow_overflow: aov,
                } => {
                    prefer_low_frets = resolve_bool(plf, args);
                    allow_overflow = resolve_bool(aov, args);
                    needs_remap = true;
                }
            }
        }

        let dst_str_count = (dst_tr.string_count as usize).clamp(1, 8);
        let mut out_spaces_slice: Vec<TrackSpace> = (r0..=r1)
            .map(|sp_idx| {
                let mut sp = TrackSpace::default();
                sp.top_text = src_tr.spaces[sp_idx].top_text;
                sp.bottom_text = src_tr.spaces[sp_idx].bottom_text;
                sp.atr = src_tr.spaces[sp_idx].atr;
                sp
            })
            .collect();

        if needs_remap {
            let (mapped_notes, mapped_effs, dropped, oob) =
                remap_pitch_columns_to_track(&dst_tr, &cols, prefer_low_frets, allow_overflow);
            report.notes_dropped += dropped;
            report.notes_oob += oob;
            for (idx, sp) in out_spaces_slice.iter_mut().enumerate() {
                sp.notes = mapped_notes[idx];
                sp.effects = mapped_effs[idx];
                report.notes_out += sp.notes[..dst_str_count]
                    .iter()
                    .filter(|&&n| n >= 0x80)
                    .count();
                for &(_, code, eff) in &specials[idx] {
                    if let Some(free) = (0..dst_str_count).find(|&s| sp.notes[s] == 0) {
                        sp.notes[free] = code;
                        sp.effects[free] = eff;
                    }
                }
            }
        }

        report.tracks_processed += 1;

        if spec.output_mode == SkillOutputMode::NewTrack {
            let mut new_tr = dst_tr.clone();
            new_tr.uid = uid_counter;
            uid_counter += 1;
            new_tr.spaces = vec![TrackSpace::default(); sp_len];
            for (idx, sp) in out_spaces_slice.into_iter().enumerate() {
                new_tr.spaces[r0 + idx] = sp;
            }
            new_tr.track_effects.clear();
            new_tr.ext_cc7.clear();
            new_tr.ext_cc11.clear();
            new_tr.ext_delay.clear();
            new_tr.ext_titles.clear();
            new_tr.ext_colors.clear();
            new_tr.ext_title = Some(format!(
                "{} ({})",
                src_tr
                    .ext_title
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Track"),
                spec.name
            ));
            new_tracks_to_append.push(new_tr);
        } else {
            for (idx, sp) in out_spaces_slice.into_iter().enumerate() {
                dst_tr.spaces[r0 + idx] = sp;
            }
            working.tracks[ti] = dst_tr;
        }
    }

    if report.tracks_processed == 0 {
        return Err(
            "No eligible tracks matched (drum tracks are skipped by default for this skill)."
                .to_string(),
        );
    }

    if !new_tracks_to_append.is_empty() {
        if working.tracks.len() + new_tracks_to_append.len() > MAX_RABIT_TRACKS {
            return Err(format!(
                "Cannot create {} new track(s): song would exceed the {MAX_RABIT_TRACKS}-track limit.",
                new_tracks_to_append.len()
            ));
        }
        report.tracks_created = new_tracks_to_append.len();
        working.tracks.extend(new_tracks_to_append);
    }

    if dry_run {
        Ok((None, report))
    } else {
        Ok((Some(working), report))
    }
}

pub fn builtin_skills() -> Vec<SkillSpec> {
    vec![
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "compress_pitch_range".into(),
            name: "Compress to Pitch Range".into(),
            category: "Game & Range".into(),
            description: "Fold, clamp, or drop notes outside a minimum and maximum pitch (e.g. C3–C6 for in-game instruments).".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![
                SkillParamDef {
                    key: "min_note".into(),
                    label: "Minimum note".into(),
                    kind: SkillParamKind::Note { default: "C3".into() },
                },
                SkillParamDef {
                    key: "max_note".into(),
                    label: "Maximum note".into(),
                    kind: SkillParamKind::Note { default: "C6".into() },
                },
                SkillParamDef {
                    key: "mode".into(),
                    label: "Out-of-range handling".into(),
                    kind: SkillParamKind::Choice {
                        options: vec!["octave_fold".into(), "clamp".into(), "drop".into()],
                        default: "octave_fold".into(),
                    },
                },
                SkillParamDef {
                    key: "collision".into(),
                    label: "Doubled pitch collisions".into(),
                    kind: SkillParamKind::Choice {
                        options: vec!["drop_dupes".into(), "keep".into()],
                        default: "drop_dupes".into(),
                    },
                },
            ],
            steps: vec![
                SkillStep::FoldRange {
                    min: ParamVal::Str("$min_note".into()),
                    max: ParamVal::Str("$max_note".into()),
                    mode: ParamVal::Str("$mode".into()),
                    collision: ParamVal::Str("$collision".into()),
                },
                SkillStep::RemapToTrack {
                    prefer_low_frets: ParamVal::Bool(true),
                    allow_overflow: ParamVal::Bool(true),
                },
            ],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "snap_to_scale".into(),
            name: "Snap to Scale / Key".into(),
            category: "Game & Range".into(),
            description: "Quantizes out-of-key notes to the nearest pitch inside the chosen root and scale.".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![
                SkillParamDef {
                    key: "root".into(),
                    label: "Root key".into(),
                    kind: SkillParamKind::Choice {
                        options: ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"]
                            .iter()
                            .map(|s| s.to_string())
                            .collect(),
                        default: "C".into(),
                    },
                },
                SkillParamDef {
                    key: "scale".into(),
                    label: "Scale".into(),
                    kind: SkillParamKind::Choice {
                        options: [
                            "major",
                            "minor",
                            "pentatonic_major",
                            "pentatonic_minor",
                            "blues",
                            "dorian",
                            "phrygian",
                            "lydian",
                            "mixolydian",
                            "harmonic_minor",
                            "melodic_minor",
                        ]
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                        default: "major".into(),
                    },
                },
            ],
            steps: vec![
                SkillStep::SnapScale {
                    root: ParamVal::Str("$root".into()),
                    scale: ParamVal::Str("$scale".into()),
                },
                SkillStep::RemapToTrack {
                    prefer_low_frets: ParamVal::Bool(true),
                    allow_overflow: ParamVal::Bool(true),
                },
            ],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "limit_polyphony".into(),
            name: "Limit Chord Polyphony".into(),
            category: "Game & Range".into(),
            description: "Caps simultaneous notes per space to fit limited synths or simpler instruments.".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![
                SkillParamDef {
                    key: "max_voices".into(),
                    label: "Max simultaneous notes".into(),
                    kind: SkillParamKind::Int { default: 3, min: 1, max: 8 },
                },
                SkillParamDef {
                    key: "strategy".into(),
                    label: "Keep strategy".into(),
                    kind: SkillParamKind::Choice {
                        options: vec!["outer".into(), "highest".into(), "lowest".into(), "inner".into()],
                        default: "outer".into(),
                    },
                },
            ],
            steps: vec![SkillStep::KeepVoices {
                max_voices: ParamVal::Str("$max_voices".into()),
                strategy: ParamVal::Str("$strategy".into()),
            }],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "monophonic_lead".into(),
            name: "Monophonic Lead (Highest Note)".into(),
            category: "Arrangement".into(),
            description: "Reduces chords to the single highest note per space (useful for NES/Game Boy channels or lead lines).".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![],
            steps: vec![SkillStep::KeepVoices {
                max_voices: ParamVal::Int(1),
                strategy: ParamVal::Str("highest".into()),
            }],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "extract_melody".into(),
            name: "Extract Melody (New Track)".into(),
            category: "Arrangement".into(),
            description: "Copies the highest note of each space onto a brand-new track without changing the original.".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::NewTrack,
            params: vec![],
            steps: vec![SkillStep::KeepVoices {
                max_voices: ParamVal::Int(1),
                strategy: ParamVal::Str("highest".into()),
            }],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "extract_bassline".into(),
            name: "Extract Bassline (New Track)".into(),
            category: "Arrangement".into(),
            description: "Copies the lowest note of each space onto a brand-new track without changing the original.".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::NewTrack,
            params: vec![],
            steps: vec![SkillStep::KeepVoices {
                max_voices: ParamVal::Int(1),
                strategy: ParamVal::Str("lowest".into()),
            }],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "convert_power_chords".into(),
            name: "Convert to Power Chords".into(),
            category: "Guitar & Fretted".into(),
            description: "Turns each note or chord into a root + perfect 5th power chord (optionally with an octave).".into(),
            default_scope: SkillScope::Selection,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![SkillParamDef {
                key: "include_octave".into(),
                label: "Include octave note".into(),
                kind: SkillParamKind::Bool { default: false },
            }],
            steps: vec![SkillStep::ConvertPowerChord {
                include_octave: ParamVal::Str("$include_octave".into()),
            }],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "simplify_triads".into(),
            name: "Simplify Chords to Triads".into(),
            category: "Guitar & Fretted".into(),
            description: "Drops upper extensions (7ths, 9ths, etc.) so chords reduce to at most root, 3rd, and 5th.".into(),
            default_scope: SkillScope::Selection,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![],
            steps: vec![SkillStep::SimplifyTriad],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "restring_track".into(),
            name: "Re-string / Re-tune Track".into(),
            category: "Guitar & Fretted".into(),
            description: "Rewrites the track onto a different string count, tuning, or auto free-form range using the fretboard solver.".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![SkillParamDef {
                key: "target".into(),
                label: "Target tuning".into(),
                kind: SkillParamKind::Choice {
                    options: vec![
                        "Guitar 6 Standard".into(),
                        "Guitar 6 Drop D".into(),
                        "Guitar 7 Standard".into(),
                        "Guitar 8 Standard".into(),
                        "Bass 4 Standard".into(),
                        "Bass 5 Standard".into(),
                        "Banjo 5 Open G".into(),
                        "Auto Free-Form (7 str)".into(),
                        "Auto Free-Form (8 str)".into(),
                    ],
                    default: "Guitar 6 Standard".into(),
                },
            }],
            steps: vec![
                SkillStep::SetTuning {
                    target: ParamVal::Str("$target".into()),
                },
                SkillStep::RemapToTrack {
                    prefer_low_frets: ParamVal::Bool(true),
                    allow_overflow: ParamVal::Bool(true),
                },
            ],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "prefer_open_frets".into(),
            name: "Prefer Lower / Open Frets".into(),
            category: "Guitar & Fretted".into(),
            description: "Re-solves fingerings toward open strings and lower fret positions while preserving sounding pitches.".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![],
            steps: vec![SkillStep::RemapToTrack {
                prefer_low_frets: ParamVal::Bool(true),
                allow_overflow: ParamVal::Bool(false),
            }],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "octave_doubler".into(),
            name: "Octave Doubler".into(),
            category: "Arrangement".into(),
            description: "Duplicates notes an octave (or two) above or below to thicken leads and riffs.".into(),
            default_scope: SkillScope::Selection,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![SkillParamDef {
                key: "shift".into(),
                label: "Interval (semitones)".into(),
                kind: SkillParamKind::Choice {
                    options: vec!["12".into(), "-12".into(), "24".into(), "-24".into()],
                    default: "12".into(),
                },
            }],
            steps: vec![SkillStep::OctaveDouble {
                shift: ParamVal::Str("$shift".into()),
            }],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "strip_articulations".into(),
            name: "Strip Articulations & FX".into(),
            category: "Cleanup".into(),
            description: "Removes selected guitar articulations, muted hits, stop markers, or track effects for clean synth/game drafts.".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![
                SkillParamDef {
                    key: "string_fx".into(),
                    label: "Clear string effects (bends, slides, soft, etc.)".into(),
                    kind: SkillParamKind::Bool { default: true },
                },
                SkillParamDef {
                    key: "muted".into(),
                    label: "Clear muted hits (x)".into(),
                    kind: SkillParamKind::Bool { default: true },
                },
                SkillParamDef {
                    key: "stops".into(),
                    label: "Clear stop markers (*)".into(),
                    kind: SkillParamKind::Bool { default: false },
                },
                SkillParamDef {
                    key: "track_fx".into(),
                    label: "Clear Track Effects in range".into(),
                    kind: SkillParamKind::Bool { default: false },
                },
            ],
            steps: vec![SkillStep::StripFx {
                string_fx: ParamVal::Str("$string_fx".into()),
                muted: ParamVal::Str("$muted".into()),
                stops: ParamVal::Str("$stops".into()),
                track_fx: ParamVal::Str("$track_fx".into()),
            }],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "accent_pattern".into(),
            name: "Dynamic Beat Accent Pattern".into(),
            category: "Cleanup".into(),
            description: "Applies Soft '(' (85% velocity) on weak spaces and clears it on strong beats to give flat imports groove.".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![
                SkillParamDef {
                    key: "every".into(),
                    label: "Strong beat interval (spaces)".into(),
                    kind: SkillParamKind::Int { default: 4, min: 1, max: 32 },
                },
                SkillParamDef {
                    key: "offset".into(),
                    label: "Phase offset (spaces)".into(),
                    kind: SkillParamKind::Int { default: 0, min: 0, max: 31 },
                },
            ],
            steps: vec![SkillStep::AccentPattern {
                every: ParamVal::Str("$every".into()),
                offset: ParamVal::Str("$offset".into()),
                strong_soft: ParamVal::Bool(false),
                weak_soft: ParamVal::Bool(true),
            }],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "cleanup_dupes_stops".into(),
            name: "Clean Up Duplicates & Stops".into(),
            category: "Cleanup".into(),
            description: "Removes duplicate unison pitches on the same space and strips redundant stop '*' markers.".into(),
            default_scope: SkillScope::Track,
            skip_drums: true,
            output_mode: SkillOutputMode::InPlace,
            params: vec![],
            steps: vec![SkillStep::DedupePitches, SkillStep::CleanupStops],
        },
        SkillSpec {
            version: SKILL_SCHEMA_VERSION,
            id: "pitch_remapper".into(),
            name: "Drum / Pitch Remapper".into(),
            category: "Game & Range".into(),
            description: "Remaps one MIDI pitch or drum key to another (export to JSON to define full multi-key lookup tables).".into(),
            default_scope: SkillScope::Track,
            skip_drums: false,
            output_mode: SkillOutputMode::InPlace,
            params: vec![
                SkillParamDef {
                    key: "from_note".into(),
                    label: "From note / drum key".into(),
                    kind: SkillParamKind::Note { default: "38".into() },
                },
                SkillParamDef {
                    key: "to_note".into(),
                    label: "To note / drum key".into(),
                    kind: SkillParamKind::Note { default: "40".into() },
                },
            ],
            steps: vec![SkillStep::PitchMap {
                map: BTreeMap::new(),
                from_note: Some(ParamVal::Str("$from_note".into())),
                to_note: Some(ParamVal::Str("$to_note".into())),
                drop_unmapped: ParamVal::Bool(false),
            }],
        },
    ]
}

/// Loads all built-in skills plus any valid `*.json` files inside `%APPDATA%/rabit/skills/`.
/// Returns `(skills, load_warnings)`.
pub fn load_all_skills() -> (Vec<LoadedSkill>, Vec<String>) {
    let mut out: Vec<LoadedSkill> = builtin_skills()
        .into_iter()
        .map(|spec| LoadedSkill {
            spec,
            built_in: true,
            file_path: None,
        })
        .collect();
    let mut warnings = Vec::new();

    if let Some(dir) = AppOptions::skills_dir() {
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut paths: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                })
                .collect();
            paths.sort();
            for p in paths {
                match std::fs::read_to_string(&p) {
                    Ok(txt) => match serde_json::from_str::<SkillSpec>(&txt) {
                        Ok(spec) => {
                            out.push(LoadedSkill {
                                spec,
                                built_in: false,
                                file_path: Some(p),
                            });
                        }
                        Err(err) => {
                            let fname = p
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| p.display().to_string());
                            warnings.push(format!("{fname}: {err}"));
                        }
                    },
                    Err(err) => {
                        warnings.push(format!("{}: {err}", p.display()));
                    }
                }
            }
        }
    }

    (out, warnings)
}

pub fn save_skill_json(spec: &SkillSpec, dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create skills folder: {e}"))?;
    let safe_id: String = spec
        .id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let base = if safe_id.is_empty() { "custom_skill" } else { &safe_id };
    let mut path = dir.join(format!("{base}.json"));
    if path.exists() {
        path = dir.join(format!("{base}_custom.json"));
    }
    let json = serde_json::to_string_pretty(spec)
        .map_err(|e| format!("Failed to serialize skill JSON: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
    Ok(path)
}

pub fn open_folder_in_os(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create folder: {e}"))?;
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(dir)
            .spawn()
            .map_err(|e| format!("Could not open folder: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(dir)
            .spawn()
            .map_err(|e| format!("Could not open folder: {e}"))?;
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map_err(|e| format!("Could not open folder: {e}"))?;
    }
    Ok(())
}
