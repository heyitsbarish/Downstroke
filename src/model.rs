use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MUTED_STRING: u8 = 0x11;
pub const STOPPED_STRING: u8 = 0x12;

/// Standard open-string MIDI pitches in TabIt v0x6B+ (index 0 = lowest string).
pub const OPEN_STRING_TO_MIDI_NOTE: [i16; 8] = [0x28, 0x2D, 0x32, 0x37, 0x3B, 0x40, 0x00, 0x00];
pub const OPEN_STRING_TO_MIDI_NOTE_LE6A: [i16; 6] = [0x40, 0x3B, 0x37, 0x32, 0x2D, 0x28];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstrumentKind {
    Bass4,
    Bass5,
    Banjo5,
    Guitar6,
    Drums6,
    Guitar7,
}

impl InstrumentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bass4 => "4 - Bass",
            Self::Bass5 => "5 - Bass",
            Self::Banjo5 => "5 - Banjo",
            Self::Guitar6 => "6 - Guitar",
            Self::Drums6 => "6 - Drums",
            Self::Guitar7 => "7 - Guitar",
        }
    }

    pub fn string_count(self) -> u8 {
        match self {
            Self::Bass4 => 4,
            Self::Bass5 | Self::Banjo5 => 5,
            Self::Guitar6 | Self::Drums6 => 6,
            Self::Guitar7 => 7,
        }
    }

    pub fn is_drum(self) -> bool {
        matches!(self, Self::Drums6)
    }

    pub fn default_program(self) -> u8 {
        match self {
            Self::Bass4 | Self::Bass5 => 34,
            Self::Banjo5 => 105,
            Self::Drums6 => 0,
            Self::Guitar6 | Self::Guitar7 => 27,
        }
    }

    pub fn default_tuning(self) -> [i8; 8] {
        tuning_presets_for(self)[0].offsets
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StringEffectMeta {
    pub code: u8,
    pub symbol: char,
    pub label: &'static str,
}

pub const STRING_EFFECTS: &[StringEffectMeta] = &[
    StringEffectMeta { code: 0x28, symbol: '(', label: "Soft (85% Velocity)" },
    StringEffectMeta { code: 0x68, symbol: 'h', label: "Hammer On" },
    StringEffectMeta { code: 0x70, symbol: 'p', label: "Pull Off" },
    StringEffectMeta { code: 0x62, symbol: 'b', label: "Bend" },
    StringEffectMeta { code: 0x5E, symbol: '^', label: "Bend Up" },
    StringEffectMeta { code: 0x72, symbol: 'r', label: "Release Bend" },
    StringEffectMeta { code: 0x2F, symbol: '/', label: "Slide Up" },
    StringEffectMeta { code: 0x5C, symbol: '\\', label: "Slide Down" },
    StringEffectMeta { code: 0x7E, symbol: '~', label: "Vibrato" },
    StringEffectMeta { code: 0x3C, symbol: '<', label: "Harmonic" },
    StringEffectMeta { code: 0x73, symbol: 's', label: "Slap" },
    StringEffectMeta { code: 0x74, symbol: 't', label: "Tap" },
    StringEffectMeta { code: 0x77, symbol: 'w', label: "Whammy Bar Bend" },
    StringEffectMeta { code: 0x7B, symbol: '{', label: "Tremolo" },
];

pub fn string_effect_from_char(ch: char) -> Option<u8> {
    STRING_EFFECTS.iter().find(|e| e.symbol == ch).map(|e| e.code)
}

pub mod track_fx {
    pub const STROKE_DOWN: u16 = 1;
    pub const STROKE_UP: u16 = 2;
    pub const TEMPO: u16 = 3;
    pub const INSTRUMENT: u16 = 4;
    pub const VOLUME: u16 = 5;
    pub const PAN: u16 = 6;
    pub const CHORUS: u16 = 7;
    pub const REVERB: u16 = 8;
    pub const MODULATION: u16 = 9;
    pub const PITCH_BEND: u16 = 10;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackEffectChange {
    pub id: u16,
    pub value: u16,
}

impl TrackEffectChange {
    pub fn letter(self) -> char {
        match self.id {
            track_fx::STROKE_DOWN => 'D',
            track_fx::STROKE_UP => 'U',
            track_fx::TEMPO => 'T',
            track_fx::INSTRUMENT => 'I',
            track_fx::VOLUME => 'V',
            track_fx::PAN => 'P',
            track_fx::CHORUS => 'C',
            track_fx::REVERB => 'R',
            track_fx::MODULATION => 'M',
            track_fx::PITCH_BEND => 'B',
            _ => '?',
        }
    }

    pub fn describe(self) -> String {
        match self.id {
            track_fx::STROKE_DOWN => "Stroke Down".to_string(),
            track_fx::STROKE_UP => "Stroke Up".to_string(),
            track_fx::TEMPO => format!("Tempo: {} BPM", self.value),
            track_fx::INSTRUMENT => {
                let bank_flag = (self.value & 0x8000) != 0;
                let bank = (self.value >> 8) & 0x7F;
                let dont_ring = (self.value & 0x80) != 0;
                let prog = (self.value & 0x7F) as u8;
                let emoji = gm_instrument_emoji(prog);
                let name = GM_INSTRUMENTS.get(prog as usize).copied().unwrap_or("Instrument");
                format!(
                    "Instrument: {emoji} {prog} - {name}{}{}",
                    if bank_flag { format!(" (Bank {bank})") } else { String::new() },
                    if dont_ring { " [Stop Prev]" } else { "" }
                )
            }
            track_fx::VOLUME => format!("Volume (Velocity): {}", self.value & 0xFF),
            track_fx::PAN => format!("Pan: {}", self.value & 0xFF),
            track_fx::CHORUS => format!("Chorus: {}", self.value & 0xFF),
            track_fx::REVERB => format!("Reverb: {}", self.value & 0xFF),
            track_fx::MODULATION => format!("Modulation: {}", self.value & 0xFF),
            track_fx::PITCH_BEND => format!("Pitch Bend: {} cents", self.value as i16),
            _ => format!("Effect #{} = {}", self.id, self.value),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarLine {
    pub is_double_bar: bool,
    pub is_open_repeat: bool,
    pub is_close_repeat: bool,
    pub repeat_count: u8,
}

impl Default for BarLine {
    fn default() -> Self {
        Self {
            is_double_bar: false,
            is_open_repeat: false,
            is_close_repeat: false,
            repeat_count: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtrRatio {
    pub den: u8,
    pub num: u8,
}

impl Default for AtrRatio {
    fn default() -> Self {
        Self { den: 1, num: 1 }
    }
}

impl AtrRatio {
    pub fn is_normal(self) -> bool {
        self.den == 1 && self.num == 1
    }

    pub fn factor(self) -> f64 {
        (self.den.max(1) as f64) / (self.num.max(1) as f64)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackSpace {
    pub notes: [u8; 8],
    pub effects: [u8; 8],
    pub top_text: Option<u8>,
    pub bottom_text: Option<u8>,
    pub atr: Option<AtrRatio>,
}

impl Default for TrackSpace {
    fn default() -> Self {
        Self {
            notes: [0; 8],
            effects: [0; 8],
            top_text: None,
            bottom_text: None,
            atr: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Track {
    pub uid: u64,
    pub string_count: u8,
    pub instrument_kind: InstrumentKind,
    pub dont_let_ring: bool,
    pub clean_program: u8,
    pub muted_program: u8,
    pub volume: u8,
    pub modulation: u8,
    pub pitch_bend: i16,
    pub transpose_half_steps: i8,
    pub midi_bank: u8,
    pub reverb: u8,
    pub chorus: u8,
    pub pan: u8,
    pub highest_note: u8,
    pub display_midi_notes: bool,
    pub midi_channel_cfg: i8,
    pub show_top_line_text: bool,
    pub show_bottom_line_text: bool,
    pub tuning: [i8; 8],
    pub is_drum: bool,
    pub spaces: Vec<TrackSpace>,
    pub track_effects: BTreeMap<usize, Vec<TrackEffectChange>>,
    // UI-only non-destructive mixer/view state
    pub ui_muted: bool,
    pub ui_solo: bool,
    pub ui_hide_text: bool,
    pub ui_collapsed: bool,
}

impl Track {
    pub fn new(kind: InstrumentKind, space_count: usize, uid: u64) -> Self {
        let is_drum = kind.is_drum();
        let prog = kind.default_program();
        Self {
            uid,
            string_count: kind.string_count(),
            instrument_kind: kind,
            dont_let_ring: false,
            clean_program: prog,
            muted_program: prog,
            volume: 96,
            modulation: 0,
            pitch_bend: 0,
            transpose_half_steps: 0,
            midi_bank: 0,
            reverb: 0,
            chorus: 0,
            pan: 64,
            highest_note: if is_drum { 99 } else { 24 },
            display_midi_notes: is_drum,
            midi_channel_cfg: if is_drum { 9 } else { -1 },
            show_top_line_text: false,
            show_bottom_line_text: false,
            tuning: kind.default_tuning(),
            is_drum,
            spaces: vec![TrackSpace::default(); space_count],
            track_effects: BTreeMap::new(),
            ui_muted: false,
            ui_solo: false,
            ui_hide_text: false,
            ui_collapsed: false,
        }
    }

    pub fn open_string_midi(&self, logical_string: usize) -> i16 {
        let base = OPEN_STRING_TO_MIDI_NOTE.get(logical_string).copied().unwrap_or(0);
        let off = self.tuning.get(logical_string).copied().unwrap_or(0) as i16;
        base + off
    }

    pub fn string_label(&self, logical_string: usize) -> String {
        let pitch = self.open_string_midi(logical_string).clamp(0, 127) as u8;
        if self.display_midi_notes {
            pitch.to_string()
        } else {
            midi_note_name(pitch, false).0.to_string()
        }
    }

    /// Returns `(open_note_or_midi_label, tabit_octave_offset)` for TabIt-style tuning rows.
    /// TabIt shows the actual open-string note name and its octave offset relative to
    /// standard guitar middle-low octaves (`E2..B2 -> 0`, `C3..B3 -> +1`, `C0 -> -3`, `G10 -> +7`).
    pub fn tuning_display_pair(&self, logical_string: usize) -> (String, i8) {
        let pitch = self.open_string_midi(logical_string).clamp(0, 127) as u8;
        if self.display_midi_notes {
            (pitch.to_string(), 0)
        } else {
            let name = midi_note_name(pitch, false).0.to_string();
            let oct_offset = ((i32::from(pitch) / 12) - 3) as i8;
            (name, oct_offset)
        }
    }

    pub fn format_cell_note_label(&self, space_idx: usize, ls: usize) -> Option<String> {
        let sp = self.spaces.get(space_idx)?;
        let note = *sp.notes.get(ls)?;
        if note == 0 {
            return None;
        }
        if note == MUTED_STRING {
            return Some("Muted (x)".to_string());
        }
        if note == STOPPED_STRING {
            return Some("Stop Ring (*)".to_string());
        }
        if note < 0x80 {
            return None;
        }
        let fret = note - 0x80;
        let midi = (self.open_string_midi(ls) + fret as i16).clamp(0, 127) as u8;
        if self.is_drum {
            let drum_name = GM_DRUM_KEYS
                .iter()
                .find(|&&(k, _)| k == midi)
                .map_or("Percussion", |&(_, name)| name);
            Some(format!("Drum {midi} · {drum_name}"))
        } else {
            let (sharp, oct) = midi_note_name(midi, false);
            let (flat, _) = midi_note_name(midi, true);
            if sharp == flat {
                Some(format!("{sharp} {oct}"))
            } else {
                Some(format!("{flat} / {sharp} {oct}"))
            }
        }
    }

    pub fn format_cell_tooltip(&self, space_idx: usize, ls: usize) -> Option<String> {
        let sp = self.spaces.get(space_idx)?;
        let note = *sp.notes.get(ls)?;
        let eff = *sp.effects.get(ls)?;
        if note == 0 && eff == 0 {
            return None;
        }
        if note == MUTED_STRING {
            return Some("Muted String (x)".to_string());
        }
        if note == STOPPED_STRING {
            return Some("Stop Ring (*)".to_string());
        }
        if note >= 0x80 {
            let fret = note - 0x80;
            let midi = (self.open_string_midi(ls) + fret as i16).clamp(0, 127) as u8;
            if self.is_drum {
                let drum_name = GM_DRUM_KEYS
                    .iter()
                    .find(|&&(k, _)| k == midi)
                    .map_or("Percussion", |&(_, name)| name);
                return Some(format!("Drum Key {midi} ({drum_name})"));
            }
            let (sharp, oct) = midi_note_name(midi, false);
            let (flat, _) = midi_note_name(midi, true);
            let pitch = if sharp == flat {
                format!("{sharp}{oct}")
            } else {
                format!("{flat}{oct} / {sharp}{oct}")
            };
            let eff_txt = if eff == 0x28 {
                " · Soft (85% vel)".to_string()
            } else if (32..=126).contains(&eff) {
                format!(" · '{}'", eff as char)
            } else {
                String::new()
            };
            return Some(format!("{pitch} · Fret {fret} · MIDI {midi}{eff_txt}"));
        }
        None
    }

    /// Computes `(plain_start, plain_factor)` for every space on this track, preserving exact ATR fractions.
    pub fn space_plain_positions(&self) -> Vec<(f64, f64)> {
        let mut out = Vec::with_capacity(self.spaces.len());
        let mut acc = 0.0f64;
        for sp in &self.spaces {
            let factor = sp.atr.map_or(1.0, |a| a.factor());
            out.push((acc, factor));
            acc += factor;
        }
        out
    }

    pub fn plain_to_track_space(&self, target_plain: usize) -> usize {
        let mut acc = 0.0f64;
        for (i, sp) in self.spaces.iter().enumerate() {
            if (acc + 1e-6).floor() as usize >= target_plain {
                return i;
            }
            acc += sp.atr.map_or(1.0, |a| a.factor());
        }
        self.spaces.len().saturating_sub(1)
    }

    pub fn track_space_to_plain(&self, sp_idx: usize) -> usize {
        let mut acc = 0.0f64;
        for sp in self.spaces.iter().take(sp_idx) {
            acc += sp.atr.map_or(1.0, |a| a.factor());
        }
        (acc + 1e-6).floor() as usize
    }

    pub fn track_space_to_plain_exact(&self, sp_idx: usize) -> f64 {
        let mut acc = 0.0f64;
        for sp in self.spaces.iter().take(sp_idx) {
            acc += sp.atr.map_or(1.0, |a| a.factor());
        }
        acc
    }

    pub fn build_plain_to_track_index(&self) -> BTreeMap<usize, Vec<usize>> {
        let mut map: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut acc = 0.0f64;
        for (i, sp) in self.spaces.iter().enumerate() {
            let p = (acc + 1e-6).floor() as usize;
            map.entry(p).or_default().push(i);
            acc += sp.atr.map_or(1.0, |a| a.factor());
        }
        map
    }
}

#[derive(Clone, Debug, Default)]
pub struct Metadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub transcribed_by: String,
    pub comment: String,
}

#[derive(Clone, Debug)]
pub struct Song {
    pub version_number: u8,
    pub initial_tempo: u16,
    pub metadata: Metadata,
    pub bar_lines: BTreeMap<usize, BarLine>,
    pub plain_space_count: usize,
    pub tracks: Vec<Track>,
}

impl Song {
    pub fn blank(spaces_per_bar: usize, num_bars: usize) -> Self {
        let total_spaces = spaces_per_bar * num_bars;
        let mut bar_lines = BTreeMap::new();
        for b in 0..=num_bars {
            bar_lines.insert(b * spaces_per_bar, BarLine::default());
        }
        Self {
            version_number: 0x72,
            initial_tempo: 120,
            metadata: Metadata::default(),
            bar_lines,
            plain_space_count: total_spaces,
            tracks: vec![Track::new(InstrumentKind::Guitar6, total_spaces, 1)],
        }
    }

    pub fn sorted_bar_starts(&self) -> Vec<usize> {
        self.bar_lines
            .keys()
            .copied()
            .filter(|&k| k < self.plain_space_count)
            .collect()
    }

    pub fn is_effectively_blank(&self) -> bool {
        if !self.metadata.title.trim().is_empty()
            || !self.metadata.artist.trim().is_empty()
            || !self.metadata.album.trim().is_empty()
            || !self.metadata.transcribed_by.trim().is_empty()
            || !self.metadata.comment.trim().is_empty()
        {
            return false;
        }
        if self.tracks.len() != 1 {
            return false;
        }
        let tr = &self.tracks[0];
        if !tr.track_effects.is_empty() {
            return false;
        }
        for sp in &tr.spaces {
            if sp.notes.iter().any(|&n| n != 0)
                || sp.effects.iter().any(|&e| e != 0)
                || sp.top_text.is_some()
                || sp.bottom_text.is_some()
                || sp.atr.is_some_and(|a| !a.is_normal())
            {
                return false;
            }
        }
        true
    }

    pub fn bar_number_for_plain(&self, plain_space: usize) -> usize {
        let mut bar = 1usize;
        for (idx, pos) in self.sorted_bar_starts().into_iter().enumerate() {
            if pos <= plain_space {
                bar = idx + 1;
            } else {
                break;
            }
        }
        bar
    }

    pub fn compute_midi_channel_map(&self) -> Vec<u8> {
        let mut available: Vec<u8> = vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15];
        let mut map = vec![0u8; self.tracks.len()];
        for (idx, tr) in self.tracks.iter().enumerate() {
            if tr.midi_channel_cfg >= 0 && tr.midi_channel_cfg <= 15 {
                let ch = tr.midi_channel_cfg as u8;
                map[idx] = ch;
                available.retain(|&c| c != ch);
            }
        }
        for (idx, tr) in self.tracks.iter().enumerate() {
            if tr.midi_channel_cfg >= 0 && tr.midi_channel_cfg <= 15 {
                continue;
            }
            if tr.is_drum {
                map[idx] = 9;
            } else if !available.is_empty() {
                map[idx] = available.remove(0);
            } else {
                map[idx] = 0;
            }
        }
        map
    }

    pub fn build_plain_playback_spaces(&self, ignore_repeats: bool) -> Vec<usize> {
        if ignore_repeats {
            return (0..self.plain_space_count).collect();
        }
        let mut out = Vec::new();
        let mut last_open = 0usize;
        let mut remaining: BTreeMap<usize, u8> = BTreeMap::new();
        let mut sp = 0usize;
        let mut guard = 0usize;
        while sp < self.plain_space_count && guard < 250_000 {
            guard += 1;
            if let Some(bl) = self.bar_lines.get(&sp) {
                if bl.is_open_repeat || bl.is_close_repeat {
                    last_open = sp;
                }
            }
            out.push(sp);
            sp += 1;
            if let Some(next_bl) = self.bar_lines.get(&sp) {
                if next_bl.is_close_repeat {
                    let rem = remaining
                        .get(&sp)
                        .copied()
                        .unwrap_or_else(|| next_bl.repeat_count.max(1));
                    if rem > 0 {
                        remaining.insert(sp, rem - 1);
                        sp = last_open;
                    } else {
                        remaining.remove(&sp);
                    }
                }
            }
        }
        out
    }

    fn collect_tempo_events_by_plain(&self) -> BTreeMap<usize, Vec<(f64, u16)>> {
        let mut map: BTreeMap<usize, Vec<(f64, u16)>> = BTreeMap::new();
        for tr in &self.tracks {
            let mut acc = 0.0f64;
            for (sp, space) in tr.spaces.iter().enumerate() {
                if let Some(effs) = tr.track_effects.get(&sp) {
                    let bucket = (acc + 1e-6).floor() as usize;
                    let frac = (acc - (bucket as f64)).clamp(0.0, 0.999_999);
                    for e in effs {
                        if e.id == track_fx::TEMPO {
                            map.entry(bucket)
                                .or_default()
                                .push((frac, e.value.clamp(30, 500)));
                        }
                    }
                }
                acc += space.atr.map_or(1.0, |a| a.factor());
            }
        }
        for list in map.values_mut() {
            list.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        map
    }

    pub fn time_at_cursor_ms(&self, target_plain_exact: f64, ignore_repeats: bool) -> u64 {
        let target = target_plain_exact.max(0.0);
        if target <= 1e-6 {
            return 0;
        }
        let seq = self.build_plain_playback_spaces(ignore_repeats);
        let tempo_map = self.collect_tempo_events_by_plain();

        let target_floor = (target + 1e-6).floor() as usize;
        let target_frac = (target - (target_floor as f64)).clamp(0.0, 1.0);

        let mut bpm = self.initial_tempo.clamp(30, 500);
        let mut total_sec = 0.0f64;

        for sp in seq {
            if sp > target_floor {
                break;
            }
            if sp == target_floor && target_frac <= 1e-6 {
                break;
            }
            let span_end = if sp == target_floor { target_frac } else { 1.0 };
            let mut cur_frac = 0.0f64;
            if let Some(evs) = tempo_map.get(&sp) {
                for &(ev_frac, ev_bpm) in evs {
                    if ev_frac >= span_end {
                        if sp < target_floor {
                            // Apply remaining tempo events only after finishing the target span
                        } else {
                            break;
                        }
                    } else {
                        if ev_frac > cur_frac {
                            let df = ev_frac - cur_frac;
                            total_sec += df * (60.0 / (bpm as f64) / 4.0);
                            cur_frac = ev_frac;
                        }
                        bpm = ev_bpm;
                    }
                }
            }
            if span_end > cur_frac {
                total_sec += (span_end - cur_frac) * (60.0 / (bpm as f64) / 4.0);
            }
            if sp == target_floor {
                break;
            }
            if let Some(evs) = tempo_map.get(&sp) {
                if let Some(&(_, last_bpm)) = evs.last() {
                    bpm = last_bpm;
                }
            }
        }
        (total_sec * 1000.0).round() as u64
    }

    pub fn song_duration_ms(&self, ignore_repeats: bool) -> u64 {
        self.time_at_cursor_ms(self.plain_space_count as f64, ignore_repeats)
    }

    pub fn tempo_at_cursor(&self, target_plain_exact: f64, ignore_repeats: bool) -> u16 {
        let target = target_plain_exact.max(0.0);
        let seq = self.build_plain_playback_spaces(ignore_repeats);
        let tempo_map = self.collect_tempo_events_by_plain();

        let target_floor = (target + 1e-6).floor() as usize;
        let target_frac = (target - (target_floor as f64)).clamp(0.0, 1.0);

        let mut bpm = self.initial_tempo.clamp(30, 500);
        for sp in seq {
            if sp > target_floor {
                break;
            }
            if let Some(evs) = tempo_map.get(&sp) {
                for &(ev_frac, ev_bpm) in evs {
                    if sp < target_floor || ev_frac <= target_frac + 1e-6 {
                        bpm = ev_bpm;
                    }
                }
            }
            if sp == target_floor {
                break;
            }
        }
        bpm.clamp(30, 500)
    }
}

pub fn midi_note_name(midi: u8, prefer_flat: bool) -> (&'static str, i32) {
    const SHARPS: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    const FLATS: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"];
    let pc = (midi % 12) as usize;
    let oct = (midi as i32 / 12) - 1;
    let name = if prefer_flat { FLATS[pc] } else { SHARPS[pc] };
    (name, oct)
}

pub struct TuningPreset {
    pub name: &'static str,
    pub offsets: [i8; 8],
}

pub fn tuning_presets_for(kind: InstrumentKind) -> &'static [TuningPreset] {
    match kind {
        InstrumentKind::Guitar6 => &[
            TuningPreset { name: "(Standard)", offsets: [0, 0, 0, 0, 0, 0, 0, 0] },
            TuningPreset { name: "Dropped D", offsets: [-2, 0, 0, 0, 0, 0, 0, 0] },
            TuningPreset { name: "Open A", offsets: [0, 0, 2, 2, 2, 0, 0, 0] },
            TuningPreset { name: "Open C", offsets: [-4, -2, -2, 0, 1, 0, 0, 0] },
            TuningPreset { name: "Open D", offsets: [-2, 0, 0, -1, -2, -2, 0, 0] },
            TuningPreset { name: "Open E", offsets: [0, 2, 2, 1, 0, 0, 0, 0] },
            TuningPreset { name: "Open G", offsets: [-2, -2, 0, 0, 0, -2, 0, 0] },
            TuningPreset { name: "D Standard", offsets: [-2, -2, -2, -2, -2, -2, 0, 0] },
        ],
        InstrumentKind::Guitar7 => &[
            TuningPreset { name: "(Standard)", offsets: [-5, -5, -5, -5, -4, -5, 64, 0] },
            TuningPreset { name: "Dropped A", offsets: [-7, -5, -5, -5, -4, -5, 64, 0] },
        ],
        InstrumentKind::Bass4 => &[
            TuningPreset { name: "(Standard)", offsets: [-12, -12, -12, -12, 0, 0, 0, 0] },
            TuningPreset { name: "Dropped D", offsets: [-14, -12, -12, -12, 0, 0, 0, 0] },
            TuningPreset { name: "Half-Step Down", offsets: [-13, -13, -13, -13, 0, 0, 0, 0] },
        ],
        InstrumentKind::Bass5 => &[
            TuningPreset { name: "(Standard)", offsets: [-17, -17, -17, -17, -16, 0, 0, 0] },
            TuningPreset { name: "Drop A", offsets: [-19, -17, -17, -17, -16, 0, 0, 0] },
        ],
        InstrumentKind::Banjo5 => &[
            TuningPreset { name: "(Open G)", offsets: [10, -2, 0, 0, 2, 0, 0, 0] },
            TuningPreset { name: "Double C", offsets: [10, -4, -2, 0, 2, 0, 0, 0] },
        ],
        InstrumentKind::Drums6 => &[
            TuningPreset { name: "(All Zero / GM Keys)", offsets: [-40, -45, -50, -55, -59, -64, 0, 0] },
            TuningPreset { name: "Standard Kit (36/38/42/46/49/51)", offsets: [-4, -7, -8, -9, -10, -13, 0, 0] },
        ],
    }
}

pub struct ChordTemplate {
    pub name: &'static str,
    /// Intervals in semitones from root (0, 4, 7, etc.)
    pub intervals: &'static [i16],
}

pub const CHORD_TEMPLATES: &[ChordTemplate] = &[
    ChordTemplate { name: "Major", intervals: &[0, 4, 7] },
    ChordTemplate { name: "Minor", intervals: &[0, 3, 7] },
    ChordTemplate { name: "Power (5)", intervals: &[0, 7, 12] },
    ChordTemplate { name: "Major 7", intervals: &[0, 4, 7, 11] },
    ChordTemplate { name: "Minor 7", intervals: &[0, 3, 7, 10] },
    ChordTemplate { name: "Dominant 7", intervals: &[0, 4, 7, 10] },
    ChordTemplate { name: "Sus2", intervals: &[0, 2, 7] },
    ChordTemplate { name: "Sus4", intervals: &[0, 5, 7] },
    ChordTemplate { name: "Add9", intervals: &[0, 4, 7, 14] },
];

pub struct ScaleTemplate {
    pub name: &'static str,
    pub intervals: &'static [i16],
}

pub const SCALE_TEMPLATES: &[ScaleTemplate] = &[
    ScaleTemplate { name: "Major (Ionian)", intervals: &[0, 2, 4, 5, 7, 9, 11, 12] },
    ScaleTemplate { name: "Natural Minor (Aeolian)", intervals: &[0, 2, 3, 5, 7, 8, 10, 12] },
    ScaleTemplate { name: "Minor Pentatonic", intervals: &[0, 3, 5, 7, 10, 12] },
    ScaleTemplate { name: "Major Pentatonic", intervals: &[0, 2, 4, 7, 9, 12] },
    ScaleTemplate { name: "Blues", intervals: &[0, 3, 5, 6, 7, 10, 12] },
    ScaleTemplate { name: "Dorian", intervals: &[0, 2, 3, 5, 7, 9, 10, 12] },
    ScaleTemplate { name: "Mixolydian", intervals: &[0, 2, 4, 5, 7, 9, 10, 12] },
    ScaleTemplate { name: "Harmonic Minor", intervals: &[0, 2, 3, 5, 7, 8, 11, 12] },
];

pub const GM_INSTRUMENTS: &[&str] = &[
    "Acoustic Grand Piano", "Bright Acoustic Piano", "Electric Grand Piano", "Honky-tonk Piano",
    "Electric Piano 1", "Electric Piano 2", "Harpsichord", "Clavinet",
    "Celesta", "Glockenspiel", "Music Box", "Vibraphone",
    "Marimba", "Xylophone", "Tubular Bells", "Dulcimer",
    "Drawbar Organ", "Percussive Organ", "Rock Organ", "Church Organ",
    "Reed Organ", "Accordion", "Harmonica", "Tango Accordion",
    "Acoustic Guitar (nylon)", "Acoustic Guitar (steel)", "Electric Guitar (jazz)", "Electric Guitar (clean)",
    "Electric Guitar (muted)", "Overdriven Guitar", "Distortion Guitar", "Guitar Harmonics",
    "Acoustic Bass", "Electric Bass (finger)", "Electric Bass (pick)", "Fretless Bass",
    "Slap Bass 1", "Slap Bass 2", "Synth Bass 1", "Synth Bass 2",
    "Violin", "Viola", "Cello", "Contrabass",
    "Tremolo Strings", "Pizzicato Strings", "Orchestral Harp", "Timpani",
    "String Ensemble 1", "String Ensemble 2", "SynthStrings 1", "SynthStrings 2",
    "Choir Aahs", "Voice Oohs", "Synth Voice", "Orchestra Hit",
    "Trumpet", "Trombone", "Tuba", "Muted Trumpet",
    "French Horn", "Brass Section", "SynthBrass 1", "SynthBrass 2",
    "Soprano Sax", "Alto Sax", "Tenor Sax", "Baritone Sax",
    "Oboe", "English Horn", "Bassoon", "Clarinet",
    "Piccolo", "Flute", "Recorder", "Pan Flute",
    "Blown Bottle", "Shakuhachi", "Whistle", "Ocarina",
    "Lead 1 (square)", "Lead 2 (sawtooth)", "Lead 3 (calliope)", "Lead 4 (chiff)",
    "Lead 5 (charang)", "Lead 6 (voice)", "Lead 7 (fifths)", "Lead 8 (bass + lead)",
    "Pad 1 (new age)", "Pad 2 (warm)", "Pad 3 (polysynth)", "Pad 4 (choir)",
    "Pad 5 (bowed)", "Pad 6 (metallic)", "Pad 7 (halo)", "Pad 8 (sweep)",
    "FX 1 (rain)", "FX 2 (soundtrack)", "FX 3 (crystal)", "FX 4 (atmosphere)",
    "FX 5 (brightness)", "FX 6 (goblins)", "FX 7 (echoes)", "FX 8 (sci-fi)",
    "Sitar", "Banjo", "Shamisen", "Koto",
    "Kalimba", "Bagpipe", "Fiddle", "Shanai",
    "Tinkle Bell", "Agogo", "Steel Drums", "Woodblock",
    "Taiko Drum", "Melodic Tom", "Synth Drum", "Reverse Cymbal",
    "Guitar Fret Noise", "Breath Noise", "Seashore", "Bird Tweet",
    "Telephone Ring", "Helicopter", "Applause", "Gunshot",
];

pub const GM_DRUM_KEYS: &[(u8, &str)] = &[
    (35, "Acoustic Bass Drum"), (36, "Bass Drum 1"), (37, "Side Stick"),
    (38, "Acoustic Snare"), (39, "Hand Clap"), (40, "Electric Snare"),
    (41, "Low Floor Tom"), (42, "Closed Hi-Hat"), (43, "High Floor Tom"),
    (44, "Pedal Hi-Hat"), (45, "Low Tom"), (46, "Open Hi-Hat"),
    (47, "Low-Mid Tom"), (48, "Hi-Mid Tom"), (49, "Crash Cymbal 1"),
    (50, "High Tom"), (51, "Ride Cymbal 1"), (52, "Chinese Cymbal"),
    (53, "Ride Bell"), (54, "Tambourine"), (55, "Splash Cymbal"),
    (56, "Cowbell"), (57, "Crash Cymbal 2"), (58, "Vibraslap"),
    (59, "Ride Cymbal 2"), (60, "Hi Bongo"), (61, "Low Bongo"),
    (62, "Mute Hi Conga"), (63, "Open Hi Conga"), (64, "Low Conga"),
    (65, "High Timbale"), (66, "Low Timbale"), (67, "High Agogo"),
    (68, "Low Agogo"), (69, "Cabasa"), (70, "Maracas"),
    (71, "Short Whistle"), (72, "Long Whistle"), (73, "Short Guiro"),
    (74, "Long Guiro"), (75, "Claves"), (76, "Hi Wood Block"),
    (77, "Low Wood Block"), (78, "Mute Cuica"), (79, "Open Cuica"),
    (80, "Mute Triangle"), (81, "Open Triangle"),
];

pub const GM_DRUM_KITS: &[(u8, &str)] = &[
    (0, "Standard Kit"),
    (1, "Standard 2 Kit"),
    (8, "Room Kit"),
    (16, "Power Kit"),
    (24, "Electronic Kit"),
    (25, "TR-808 Kit"),
    (32, "Jazz Kit"),
    (40, "Brush Kit"),
    (48, "Orchestra Kit"),
    (56, "SFX Kit"),
];

pub fn gm_drum_kit_name(program: u8) -> Option<&'static str> {
    GM_DRUM_KITS
        .iter()
        .find(|&&(p, _)| p == program)
        .map(|&(_, name)| name)
}

// Instrument icons missing from the emoji font bundled with egui. Windows falls back to
// Segoe UI Emoji; macOS has no outline emoji font, so it uses Phosphor icons instead.
#[cfg(not(target_os = "macos"))]
mod instrument_icons {
    pub const ICON_MIXER: &str = "🎛️";
    pub const ICON_DRUM: &str = "🥁";
    pub const ICON_WOOD: &str = "🪵";
    pub const ICON_ACCORDION: &str = "🪗";
    pub const ICON_RAIN: &str = "🌧️";
}
#[cfg(target_os = "macos")]
mod instrument_icons {
    use egui_phosphor::regular;
    pub const ICON_MIXER: &str = regular::SLIDERS;
    pub const ICON_DRUM: &str = regular::CYLINDER;
    pub const ICON_WOOD: &str = regular::MUSIC_NOTES;
    pub const ICON_ACCORDION: &str = regular::PIANO_KEYS;
    pub const ICON_RAIN: &str = regular::CLOUD_RAIN;
}
use instrument_icons::*;

pub fn gm_drum_kit_emoji(program: u8) -> &'static str {
    match program {
        24 | 25 => ICON_MIXER,
        56 => "💥",
        _ => ICON_DRUM,
    }
}

pub fn gm_instrument_emoji(program: u8) -> &'static str {
    match program {
        // 0..=7 Piano
        0..=7 => "🎹",
        // 8..=15 Chromatic Percussion
        8 | 9 | 14 => "🔔",
        10 | 11 => "🎶",
        12 | 13 => ICON_WOOD,
        15 => "🎵",
        // 16..=23 Organ
        16..=20 => "🎹",
        21 | 23 => ICON_ACCORDION,
        22 => "👄",
        // 24..=31 Guitar (paired emoji format)
        24 => "🎸",
        25 => "🎸✨",
        26 => "🎸🎷",
        27 => "🎸💎",
        28 => "🎸🔇",
        29 => "🎸🔥",
        30 => "🎸⚡",
        31 => "🎸🔔",
        // 32..=39 Bass
        32 => "🎻",
        33..=37 => "🎸",
        38 | 39 => ICON_MIXER,
        // 40..=47 Strings
        40..=45 => "🎻",
        46 => "🎶",
        47 => ICON_DRUM,
        // 48..=55 Ensemble
        48..=51 => "🎻",
        52..=54 => "🎤",
        55 => "💥",
        // 56..=63 Brass
        56..=63 => "🎺",
        // 64..=71 Reed
        64..=67 => "🎷",
        68..=71 => "🎵",
        // 72..=79 Pipe
        72..=79 => "🎶",
        // 80..=87 Synth Lead
        80..=87 => ICON_MIXER,
        // 88..=95 Synth Pad
        88..=95 => "🌌",
        // 96..=103 Synth Effects
        96 => ICON_RAIN,
        97 => "🎬",
        98 => "💎",
        99 => "☁️",
        100 => "✨",
        101 => "👺",
        102 => "🔊",
        103 => "🚀",
        // 104..=111 Ethnic
        104..=108 => "🎶",
        109 => "🐑",
        110 => "🎻",
        111 => "🎵",
        // 112..=119 Percussive
        112 | 113 | 119 => "🔔",
        114..=118 => ICON_DRUM,
        // 120..=127 Sound Effects
        120 => "🎸",
        121 => "💨",
        122 => "🌊",
        123 => "🐦",
        124 => "☎️",
        125 => "🚁",
        126 => "👏",
        127 => "🔫",
        _ => "🎵",
    }
}

pub fn track_instrument_emoji(tr: &Track, is_ch10: bool) -> &'static str {
    if is_ch10 || tr.is_drum {
        gm_drum_kit_emoji(tr.clean_program)
    } else {
        gm_instrument_emoji(tr.clean_program)
    }
}

pub fn track_instrument_name(tr: &Track, is_ch10: bool) -> &'static str {
    if is_ch10 || tr.is_drum {
        gm_drum_kit_name(tr.clean_program).unwrap_or("Drum Kit")
    } else {
        GM_INSTRUMENTS
            .get(tr.clean_program as usize)
            .copied()
            .unwrap_or("Instrument")
    }
}
