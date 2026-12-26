// Temporary allow until MIDI import & cross-track paste UI are wired in.
#![allow(dead_code)]

// midi2tab.rs
// Standalone MIDI-to-tablature and cross-track note-retargeting module
// built on `midly` and `crate::tbt`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};

use crate::model::{
    track_fx, AtrRatio, BarLine, InstrumentKind, Metadata, Song, Track, TrackEffectChange,
    TrackSpace, GM_INSTRUMENTS, MUTED_STRING, OPEN_STRING_TO_MIDI_NOTE, STOPPED_STRING,
};
use crate::tbt::write_tbt_file;
use crate::theme::{
    AppOptions, MidiImportTuningMode, MidiImportUserTuningMode, UserTuningPreset,
};

// ============================================================================
// Tunable Boundaries & Safety Limits (edit here as needed)
// ============================================================================

/// Clamp range for user-supplied transposition in semitones.
pub const MAX_TRANSPOSE_SEMITONES: i32 = 36;

/// Maximum chord candidate shapes kept per time group before DP optimization.
pub const MAX_SHAPE_CANDIDATES: usize = 96;

/// Default maximum number of grouped note events emitted.
pub const DEFAULT_MAX_EVENTS: usize = 2_000;

/// Hard upper cap on event groups to prevent excessive memory/CPU on huge files.
pub const HARD_MAX_EVENTS: usize = 100_000;

/// Hard upper cap on bars enumerated in Flow Mode to guard against huge/bad ticks.
pub const MAX_FLOW_BARS: usize = 200_000;

/// Maximum bars packed onto a single Flow Mode staff line.
pub const FLOW_MAX_BARS_PER_LINE: usize = 4;

/// Approximate character width budget per Flow Mode staff line.
pub const FLOW_MAX_LINE_WIDTH: usize = 180;

/// Minimum and maximum events per staff when Flow Mode is disabled.
pub const MIN_EVENTS_PER_STAFF: usize = 4;
pub const MAX_EVENTS_PER_STAFF: usize = 40;

/// Default fret bounds if not overridden.
pub const DEFAULT_MIN_FRET: i32 = 0;
pub const DEFAULT_MAX_FRET: i32 = 24;

/// Matches `tbt.rs` space resolution (192 ticks/beat, 48 ticks/space = 4 spaces/beat).
pub const TBT_TICKS_PER_BEAT: f64 = 192.0;
pub const TBT_TICKS_PER_SPACE: f64 = 48.0;

/// Maximum string slots supported in `.tbt` tracks (`v0x6b+`).
pub const MAX_TBT_STRINGS: usize = 8;

/// Maximum `.tbt` fret offset before `0x80 + fret` exceeds `u8::MAX` (`0xFF`).
pub const MAX_TBT_FRET: i32 = 127;

// ============================================================================
// Public Status Codes, Types & Entry Points
// ============================================================================

/// Numeric status codes returned to the host app:
/// - `0` (`Success`): All notes converted cleanly within fret bounds.
/// - `1` (`OutOfFretBounds`): Notes converted, but at least one note fell outside `[min_fret, max_fret]`
///   or needed fret clamping.
/// - `2` (`PartialDiscarded`): Too many simultaneous notes for the available strings; lowest-pitched
///   notes were discarded first to prioritize higher pitches.
/// - `3` (`HardFail`): Conversion could not complete; see `status_message` for details.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ConversionStatus {
    Success = 0,
    OutOfFretBounds = 1,
    PartialDiscarded = 2,
    HardFail = 3,
}

impl ConversionStatus {
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// Combines two statuses by taking the higher severity (`0 < 1 < 2 < 3`).
    pub fn escalate(&mut self, other: Self) {
        if (other as u8) > (*self as u8) {
            *self = other;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteSpelling {
    Sharp,
    Flat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    AllPositions,
    PositionPasses,
    Lowest,
    Unique,
}

/// Specifies which MIDI tracks from the source file are included.
/// When multiple tracks are selected, they are emitted in their selection/MIDI order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackSelection {
    All,
    Single(usize),
    Include(Vec<usize>),
    Exclude(Vec<usize>),
}

impl TrackSelection {
    fn includes(&self, track_index: usize) -> bool {
        match self {
            Self::All => true,
            Self::Single(idx) => track_index == *idx,
            Self::Include(list) => list.contains(&track_index),
            Self::Exclude(list) => !list.contains(&track_index),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Ascii,
    TbtFile,
}

/// Defines the string count and open-string MIDI pitch (ordered low -> high)
/// for a target instrument or track.
/// Examples:
/// - 4-string ukulele (G4 C4 E4 A4): `[67, 60, 64, 69]`
/// - 6-string standard guitar (E2 A2 D3 G3 B3 E4): `[40, 45, 50, 55, 59, 64]`
/// - 6-string drop D guitar (D2 A2 D3 G3 B3 E4): `[38, 45, 50, 55, 59, 64]`
/// - 4-string bass (E1 A1 D2 G2): `[28, 33, 38, 43]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackInstrumentConfig {
    /// Ordered from lowest-pitched string (`index 0`) to highest-pitched string.
    pub open_notes_low_to_high: Vec<i32>,
    pub instrument_kind: Option<InstrumentKind>,
    pub is_drum: Option<bool>,
}

impl TrackInstrumentConfig {
    pub fn from_midi_notes(open_notes_low_to_high: &[i32]) -> Self {
        Self {
            open_notes_low_to_high: open_notes_low_to_high.to_vec(),
            instrument_kind: None,
            is_drum: None,
        }
    }

    pub fn string_count(&self) -> usize {
        self.open_notes_low_to_high.len()
    }

    pub fn to_tuning_strings(&self) -> Vec<TuningString> {
        self.open_notes_low_to_high
            .iter()
            .enumerate()
            .map(|(low_index, &open_note)| TuningString {
                low_index,
                open_note,
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversionPayload {
    AsciiTab(String),
    TbtBytes(Vec<u8>),
    None,
}

/// Result returned by `convert_smf_to_tab` containing both the numeric status code
/// (`status.code()` -> `0..=3`), an optional human/developer message, and the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionResult {
    pub status: ConversionStatus,
    pub status_message: Option<String>,
    pub payload: ConversionPayload,
}

impl ConversionResult {
    pub fn status_code(&self) -> u8 {
        self.status.code()
    }

    fn hard_fail(msg: impl Into<String>) -> Self {
        Self {
            status: ConversionStatus::HardFail,
            status_message: Some(msg.into()),
            payload: ConversionPayload::None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TuningString {
    /// 0 = lowest-pitched string, `len - 1` = highest-pitched string.
    pub low_index: usize,
    pub open_note: i32,
}

impl TuningString {
    pub fn from_midi_notes(notes: &[i32]) -> Vec<Self> {
        notes
            .iter()
            .enumerate()
            .map(|(low_index, &open_note)| Self {
                low_index,
                open_note,
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct TabOptions {
    /// Default instrument tuning (ordered lowest-pitched string -> highest-pitched string).
    /// Used for ASCII output and as fallback when a MIDI track has no explicit entry in
    /// `per_track_instruments`.
    pub tuning: Vec<TuningString>,
    /// Optional per-source-MIDI-track instrument definitions keyed by source MIDI track index.
    /// Example: When converting tracks `[1, 2, 4]`, each can have its own string count and tuning,
    /// and the resulting .tbt will contain 3 tracks in that exact order (`1->1, 2->2, 4->3`).
    pub per_track_instruments: HashMap<usize, TrackInstrumentConfig>,
    pub min_fret: i32,
    pub max_fret: i32,
    pub target_fret: Option<i32>,
    pub preferred_string: Option<usize>,
    pub transpose: i32,
    /// Select All, a single track, a specific ordered list of tracks, or exclude tracks.
    pub tracks: TrackSelection,
    pub event_start: usize,
    pub event_end: Option<usize>,
    pub note_low: i32,
    pub note_high: i32,
    pub excluded_notes: HashSet<i32>,
    pub group_tolerance_ticks: u32,
    pub collapse_repeats: bool,
    pub include_unplayable: bool,
    pub open_in_all_bands: bool,
    pub include_percussion: bool,
    pub flow_mode: bool,
    pub flow_grid_denom: u32,
    pub events_per_staff: usize,
    pub max_events: usize,
    pub position_starts: Vec<i32>,
    pub position_width: i32,
    pub output_mode: OutputMode,
    pub output_format: OutputFormat,
    pub spelling: NoteSpelling,
    pub source_name: Option<String>,
    pub song_title: Option<String>,
    pub song_artist: Option<String>,
}

impl Default for TabOptions {
    fn default() -> Self {
        Self {
            // Standard 6-string guitar low -> high: E2(40), A2(45), D3(50), G3(55), B3(59), E4(64)
            tuning: TuningString::from_midi_notes(&[40, 45, 50, 55, 59, 64]),
            per_track_instruments: HashMap::new(),
            min_fret: DEFAULT_MIN_FRET,
            max_fret: DEFAULT_MAX_FRET,
            target_fret: None,
            preferred_string: None,
            transpose: 0,
            tracks: TrackSelection::All,
            event_start: 0,
            event_end: None,
            note_low: 0,
            note_high: 127,
            excluded_notes: HashSet::new(),
            group_tolerance_ticks: 0,
            collapse_repeats: false,
            include_unplayable: true,
            open_in_all_bands: true,
            include_percussion: false,
            flow_mode: true,
            flow_grid_denom: 16,
            events_per_staff: 16,
            max_events: DEFAULT_MAX_EVENTS,
            position_starts: vec![0, 5, 9, 12, 17],
            position_width: 5,
            output_mode: OutputMode::AllPositions,
            output_format: OutputFormat::Ascii,
            spelling: NoteSpelling::Sharp,
            source_name: None,
            song_title: None,
            song_artist: None,
        }
    }
}

/// A single placed note on a target instrument's string/fret grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacedFretNote {
    /// Target string index (`0` = lowest-pitched string on target instrument).
    pub string_index: usize,
    /// Fret number on that string (`0` = open string).
    pub fret: i32,
    /// Resulting MIDI pitch that will sound on this string & fret.
    pub sounding_midi_note: i32,
}

/// Result of retargeting a set of simultaneous notes onto a target instrument
/// (e.g., when copying/pasting notes from one track to another with a different
/// string count or tuning).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetargetResult {
    pub status: ConversionStatus,
    pub status_message: Option<String>,
    /// Notes successfully mapped onto strings of the target instrument.
    pub placed: Vec<PlacedFretNote>,
    /// MIDI pitches that could not fit even after priority pruning (lowest pitches dropped first).
    pub discarded_notes: Vec<i32>,
}

/// Primary entry point: converts selected tracks of a `midly::Smf` into either
/// ASCII tablature text or an ephemeral `.tbt` binary buffer, returning a
/// `ConversionResult` with status code `0..=3`.
pub fn convert_smf_to_tab(smf: &Smf<'_>, opts: &TabOptions) -> ConversionResult {
    if opts.tuning.is_empty() && opts.per_track_instruments.is_empty() {
        return ConversionResult::hard_fail("Tuning must contain at least one string.");
    }
    if opts.min_fret > opts.max_fret {
        return ConversionResult::hard_fail(format!(
            "Invalid fret range: min_fret ({}) > max_fret ({}).",
            opts.min_fret, opts.max_fret
        ));
    }

    let ppq = match smf.header.timing {
        Timing::Metrical(ticks_per_beat) => u32::from(u16::from(ticks_per_beat)).max(1),
        Timing::Timecode(_, _) => {
            return ConversionResult::hard_fail(
                "SMPTE timecode MIDI is not supported; use metrical (PPQ) MIDI.",
            );
        }
    };

    let extracted = extract_midi_data(smf);
    let transpose = opts
        .transpose
        .clamp(-MAX_TRANSPOSE_SEMITONES, MAX_TRANSPOSE_SEMITONES);
    let target_fret = opts
        .target_fret
        .map(|tf| tf.clamp(opts.min_fret, opts.max_fret));

    let mut status = ConversionStatus::Success;
    let mut notes_list: Vec<String> = Vec::new();

    match opts.output_format {
        OutputFormat::Ascii => {
            if opts.tuning.is_empty() {
                return ConversionResult::hard_fail(
                    "Default tuning is empty for ASCII tab output.",
                );
            }
            let events = select_events(&extracted.notes, opts, transpose, None);
            let max_events = opts.max_events.clamp(1, HARD_MAX_EVENTS);
            let groups = group_events(&events, opts, max_events);

            // Check whether any notes fall outside playable string/fret bounds.
            check_groups_fret_bounds(&groups, &opts.tuning, opts.min_fret, opts.max_fret, &mut status, &mut notes_list);

            let mode_body = match opts.output_mode {
                OutputMode::AllPositions => all_positions_output(&groups, &extracted, ppq, opts),
                OutputMode::PositionPasses => {
                    match position_passes_output(&groups, &extracted, ppq, opts) {
                        Ok(s) => s,
                        Err(msg) => return ConversionResult::hard_fail(msg),
                    }
                }
                OutputMode::Lowest => lowest_output(&groups, &extracted, ppq, opts, target_fret),
                OutputMode::Unique => unique_output(&groups, opts),
            };

            let mut out = String::new();
            out.push_str(&render_header(
                opts,
                target_fret,
                transpose,
                groups.len(),
                events.len(),
            ));
            out.push_str(&all_notes_mapping_output(&events, opts));
            out.push('\n');
            out.push_str(&sequential_lowest_fret_output(
                &events,
                &extracted,
                ppq,
                opts,
                target_fret.unwrap_or(0),
            ));
            out.push('\n');
            out.push_str(&mode_body);

            let message = if notes_list.is_empty() {
                None
            } else {
                Some(notes_list.join("; "))
            };

            ConversionResult {
                status,
                status_message: message,
                payload: ConversionPayload::AsciiTab(out),
            }
        }
        OutputFormat::TbtFile => {
            match build_ephemeral_tbt(
                &extracted,
                ppq,
                opts,
                target_fret.unwrap_or(0),
                transpose,
                &mut status,
                &mut notes_list,
            ) {
                Ok(bytes) => {
                    let message = if notes_list.is_empty() {
                        None
                    } else {
                        Some(notes_list.join("; "))
                    };
                    ConversionResult {
                        status,
                        status_message: message,
                        payload: ConversionPayload::TbtBytes(bytes),
                    }
                }
                Err(msg) => ConversionResult::hard_fail(msg),
            }
        }
    }
}

/// Converts a slice of MIDI note pitches (e.g., a chord or step being copied/pasted from
/// another track or instrument) onto `target_instrument` within `[min_fret, max_fret]`.
///
/// Key behaviors:
/// 1. **Same sounding pitch across different tunings/string counts:** For a note `n` and
///    string with open MIDI note `open_note`, `fret = n - open_note` produces the exact same
///    sounding MIDI pitch `open_note + fret`.
/// 2. **High-note priority on overflow:** If there are more simultaneous notes than strings
///    (or fewer playable string slots), lowest-pitched notes are dropped first so higher
///    melody/lead notes are retained.
/// 3. **Wide fret stretches allowed:** We do NOT reject a placement just because frets on
///    different strings are far apart; the user can refine awkward stretches in the editor.
pub fn retarget_notes_for_track(
    notes: &[i32],
    target_instrument: &TrackInstrumentConfig,
    min_fret: i32,
    max_fret: i32,
    target_fret: Option<i32>,
) -> RetargetResult {
    if target_instrument.open_notes_low_to_high.is_empty() {
        return RetargetResult {
            status: ConversionStatus::HardFail,
            status_message: Some("Target instrument has 0 strings.".to_string()),
            placed: Vec::new(),
            discarded_notes: notes.to_vec(),
        };
    }
    if min_fret > max_fret {
        return RetargetResult {
            status: ConversionStatus::HardFail,
            status_message: Some(format!(
                "Invalid fret range: min_fret ({min_fret}) > max_fret ({max_fret})."
            )),
            placed: Vec::new(),
            discarded_notes: notes.to_vec(),
        };
    }

    let tuning = target_instrument.to_tuning_strings();
    let str_count = tuning.len().min(MAX_TBT_STRINGS);
    let tf = target_fret.unwrap_or(min_fret).clamp(min_fret, max_fret);

    // Deduplicate while keeping track of pitches.
    let mut unique_notes: Vec<i32> = notes.to_vec();
    unique_notes.sort_unstable();
    unique_notes.dedup();

    let mut status = ConversionStatus::Success;
    let mut reasons: Vec<String> = Vec::new();
    let mut discarded: Vec<i32> = Vec::new();

    // Separate notes that have at least one valid fret position in `[min_fret, max_fret]`
    // from notes that are out of range on all strings of the target instrument.
    let mut playable_notes: Vec<i32> = Vec::new();
    for &n in &unique_notes {
        let pos = positions_for(n, &tuning[..str_count], min_fret, max_fret);
        if pos.is_empty() {
            status.escalate(ConversionStatus::OutOfFretBounds);
            discarded.push(n);
        } else {
            playable_notes.push(n);
        }
    }

    if !discarded.is_empty() && status == ConversionStatus::OutOfFretBounds {
        reasons.push(format!(
            "Notes outside fret bounds [{min_fret}..={max_fret}] on target tuning: {:?}",
            discarded
        ));
    }

    // If there are more playable pitches than available strings, drop the lowest-pitched
    // notes first so higher-pitched notes are preserved.
    if playable_notes.len() > str_count {
        // `playable_notes` is sorted ascending (lowest first).
        let drop_count = playable_notes.len() - str_count;
        let dropped_low: Vec<i32> = playable_notes.drain(..drop_count).collect();
        discarded.extend(dropped_low.iter().copied());
        status.escalate(ConversionStatus::PartialDiscarded);
        reasons.push(format!(
            "Too many simultaneous notes ({}) for {} strings; dropped lowest notes {:?} to keep higher pitches.",
            playable_notes.len() + drop_count,
            str_count,
            dropped_low
        ));
    }

    // Use `shape_candidates` (which intentionally keeps wide spans rather than discarding
    // awkward stretches, and prefers minimal missing notes + proximity to `tf`).
    let candidates = shape_candidates(&playable_notes, &tuning[..str_count], min_fret, max_fret, tf, None);
    let mut placed = Vec::new();

    if let Some(best) = candidates.first() {
        let mut assigned_notes: HashSet<i32> = HashSet::new();
        for (&low_idx, &fret) in &best.chosen {
            if low_idx < str_count {
                let open_note = tuning[low_idx].open_note;
                let sounding = open_note + fret;
                assigned_notes.insert(sounding);
                placed.push(PlacedFretNote {
                    string_index: low_idx,
                    fret,
                    sounding_midi_note: sounding,
                });
            }
        }
        placed.sort_by_key(|p| p.string_index);

        for &n in &playable_notes {
            if !assigned_notes.contains(&n) {
                discarded.push(n);
                status.escalate(ConversionStatus::PartialDiscarded);
                reasons.push(format!(
                    "Could not assign non-overlapping string for MIDI note {n}."
                ));
            }
        }
    } else if !playable_notes.is_empty() {
        discarded.extend(playable_notes);
        status.escalate(ConversionStatus::PartialDiscarded);
        reasons.push("No valid string shape found for notes.".to_string());
    }

    let status_message = if reasons.is_empty() {
        None
    } else {
        Some(reasons.join(" | "))
    };

    RetargetResult {
        status,
        status_message,
        placed,
        discarded_notes: discarded,
    }
}

// ============================================================================
// Ephemeral .TBT Builder (Per Selected MIDI Track in Order)
// ============================================================================

/// Resolves the `TrackInstrumentConfig` for a given source MIDI track index.
/// Falls back to `opts.tuning` if no per-track instrument was specified.
fn instrument_for_track(opts: &TabOptions, midi_track_idx: usize) -> TrackInstrumentConfig {
    if let Some(cfg) = opts.per_track_instruments.get(&midi_track_idx) {
        if !cfg.open_notes_low_to_high.is_empty() {
            return cfg.clone();
        }
    }
    TrackInstrumentConfig {
        open_notes_low_to_high: opts.tuning.iter().map(|s| s.open_note).collect(),
        instrument_kind: None,
        is_drum: None,
    }
}

/// Determines the ordered list of source MIDI track indices to convert.
/// Preserves the explicit order in `TrackSelection::Include(list)`, or ascending
/// MIDI track index order for `All` / `Single` / `Exclude`.
fn ordered_selected_tracks(extracted: &ExtractedMidi, selection: &TrackSelection) -> Vec<usize> {
    match selection {
        TrackSelection::Single(idx) => vec![*idx],
        TrackSelection::Include(list) => {
            // Preserve the caller's requested track order (`1, 2, 4` -> `1->1, 2->2, 4->3`),
            // deduplicating while keeping first occurrence.
            let mut seen = HashSet::new();
            let mut ordered = Vec::new();
            for &idx in list {
                if seen.insert(idx) {
                    ordered.push(idx);
                }
            }
            ordered
        }
        TrackSelection::All | TrackSelection::Exclude(_) => {
            let mut ids: Vec<usize> = extracted
                .notes
                .iter()
                .map(|n| n.track_index)
                .filter(|&ti| selection.includes(ti))
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        }
    }
}

/// Builds a single ephemeral `.tbt` file containing all selected MIDI tracks in order.
/// Each track uses its own string count and tuning (e.g., 4-string ukulele, 6-string
/// standard, drop D, or bass) and maps MIDI note pitches onto matching string/fret
/// positions so the resulting `.tbt` plays the intended pitches.
fn build_ephemeral_tbt(
    extracted: &ExtractedMidi,
    ppq: u32,
    opts: &TabOptions,
    target_fret: i32,
    transpose: i32,
    status: &mut ConversionStatus,
    notes_list: &mut Vec<String>,
) -> Result<Vec<u8>, String> {
    let max_events = opts.max_events.clamp(1, HARD_MAX_EVENTS);
    let selected_track_ids = ordered_selected_tracks(extracted, &opts.tracks);

    if selected_track_ids.is_empty() {
        return Err("No MIDI tracks matched the current TrackSelection.".to_string());
    }

    let mut per_track_groups: Vec<(usize, Vec<NoteGroup>)> =
        Vec::with_capacity(selected_track_ids.len());
    let mut max_tick: u32 = 0;

    for &ti in &selected_track_ids {
        let evs = select_events(&extracted.notes, opts, transpose, Some(ti));
        let grps = group_events(&evs, opts, max_events);
        for g in &grps {
            if g.tick > max_tick {
                max_tick = g.tick;
            }
        }
        per_track_groups.push((ti, grps));
    }

    // Compute total `.tbt` spaces (48 TBT ticks per space; 192 TBT ticks per beat).
    let total_spaces = if max_tick == 0 && per_track_groups.iter().all(|(_, g)| g.is_empty()) {
        16usize
    } else {
        let approx_tbt_ticks = ((max_tick as f64) * (TBT_TICKS_PER_BEAT / (ppq as f64))).ceil();
        ((approx_tbt_ticks / TBT_TICKS_PER_SPACE) as usize + 16).min(MAX_FLOW_BARS * 16)
    };

    // Place default bar lines every 16 spaces (4 beats at 4 spaces/beat).
    let mut bar_lines: BTreeMap<usize, BarLine> = BTreeMap::new();
    bar_lines.insert(0, BarLine::default());
    let spaces_per_bar = 16usize;
    let mut sp_cursor = spaces_per_bar;
    while sp_cursor < total_spaces {
        bar_lines.insert(sp_cursor, BarLine::default());
        sp_cursor += spaces_per_bar;
    }

    let mut tbt_tracks: Vec<Track> = Vec::with_capacity(per_track_groups.len());

    // Iterate in exact selected track order so output `.tbt` track index `idx + 1`
    // corresponds 1-to-1 with the `idx`-th selected MIDI track.
    for (out_idx, (midi_track_idx, groups)) in per_track_groups.into_iter().enumerate() {
        let inst_cfg = instrument_for_track(opts, midi_track_idx);
        let tuning = inst_cfg.to_tuning_strings();
        let str_count = tuning.len().clamp(1, MAX_TBT_STRINGS);

        // `.tbt` stores per-string tuning offsets relative to `OPEN_STRING_TO_MIDI_NOTE[s]`.
        // When `export_midi_bytes` runs in `tbt.rs`, sounding note is:
        // `(on as i16) - 0x80 + tuning[s] + OPEN_STRING_TO_MIDI_NOTE[s]`.
        // Since `on = 0x80 + fret`, setting `tuning[s] = open_note - OPEN_STRING_TO_MIDI_NOTE[s]`
        // guarantees `open_note + fret` is reproduced accurately.
        let mut tuning_offsets = [0i8; MAX_TBT_STRINGS];
        for s in 0..str_count {
            let open_midi = tuning[s].open_note;
            let base_default = OPEN_STRING_TO_MIDI_NOTE[s] as i32;
            tuning_offsets[s] = (open_midi - base_default).clamp(-128, 127) as i8;
        }

        let mut spaces = vec![
            TrackSpace {
                notes: [0u8; MAX_TBT_STRINGS],
                effects: [0u8; MAX_TBT_STRINGS],
                top_text: None,
                bottom_text: None,
                atr: None,
            };
            total_spaces
        ];

        // Sequence-level DP across this track's note groups. Note that `shape_candidates`
        // intentionally allows wide fret stretches rather than rejecting awkward hand spans,
        // letting the user edit positions later in the app.
        let placements = arrange_playable_sequence_with_tuning(
            &groups,
            &tuning[..str_count],
            opts.min_fret,
            opts.max_fret,
            target_fret,
            opts.preferred_string,
        );

        for (gi, g) in groups.iter().enumerate() {
            let tbt_tick = (g.tick as f64) * (TBT_TICKS_PER_BEAT / (ppq as f64));
            let space_idx =
                ((tbt_tick / TBT_TICKS_PER_SPACE).round() as usize).min(total_spaces - 1);
            let cand = &placements[gi];

            // Track out-of-bounds pitches on this track's tuning.
            for &note_pitch in &g.notes {
                let valid_pos = positions_for(note_pitch, &tuning[..str_count], opts.min_fret, opts.max_fret);
                if valid_pos.is_empty() {
                    status.escalate(ConversionStatus::OutOfFretBounds);
                }
            }

            // If a group has more distinct pitches than strings, drop lowest-pitched notes
            // first so higher-pitched notes win string slots.
            let mut prioritized_notes = g.notes.clone();
            prioritized_notes.sort_unstable();
            prioritized_notes.dedup();
            if prioritized_notes.len() > str_count {
                let drop_n = prioritized_notes.len() - str_count;
                let dropped: Vec<i32> = prioritized_notes.drain(..drop_n).collect();
                status.escalate(ConversionStatus::PartialDiscarded);
                notes_list.push(format!(
                    "Track {} (TBT track {}): dropped lowest notes {:?} at tick {} (exceeded {} strings)",
                    midi_track_idx + 1,
                    out_idx + 1,
                    dropped,
                    g.tick,
                    str_count
                ));
            }

            let mut any_placed = false;
            for (&low_idx, &fret) in &cand.chosen {
                if low_idx < str_count {
                    if fret < 0 || fret > MAX_TBT_FRET {
                        status.escalate(ConversionStatus::OutOfFretBounds);
                    }
                    let clamped_fret = fret.clamp(0, MAX_TBT_FRET) as u8;
                    // In `.tbt` format, fretted/open attacks are encoded as `0x80 + fret`.
                    spaces[space_idx].notes[low_idx] = 0x80 | clamped_fret;
                    any_placed = true;
                }
            }

            if cand.assigned < prioritized_notes.len() {
                status.escalate(ConversionStatus::PartialDiscarded);
                if !any_placed && opts.include_unplayable {
                    spaces[space_idx].notes[0] = MUTED_STRING;
                }
            }
        }

        let program = extracted
            .track_programs
            .get(&midi_track_idx)
            .copied()
            .unwrap_or(24)
            & 0x7F;
        let is_drum = inst_cfg
            .is_drum
            .unwrap_or_else(|| extracted.drum_tracks.contains(&midi_track_idx));

        let instrument_kind = inst_cfg.instrument_kind.unwrap_or_else(|| {
            if is_drum {
                InstrumentKind::Drums6
            } else {
                match str_count {
                    4 => InstrumentKind::Bass4,
                    5 => InstrumentKind::Bass5,
                    7 => InstrumentKind::Guitar7,
                    8 => InstrumentKind::Guitar8,
                    _ => InstrumentKind::Guitar6,
                }
            }
        });

        let _ = GM_INSTRUMENTS;

        tbt_tracks.push(Track {
            uid: (out_idx as u64) + 1,
            string_count: str_count as u8,
            instrument_kind,
            dont_let_ring: false,
            clean_program: program,
            muted_program: program,
            volume: 100,
            modulation: 0,
            pitch_bend: 0,
            transpose_half_steps: 0,
            midi_bank: 0,
            reverb: 0,
            chorus: 0,
            pan: 64,
            highest_note: opts.max_fret.clamp(1, 127) as u8,
            display_midi_notes: false,
            midi_channel_cfg: -1,
            show_top_line_text: false,
            show_bottom_line_text: false,
            tuning: tuning_offsets,
            is_drum,
            spaces,
            track_effects: BTreeMap::new(),
            ui_muted: false,
            ui_solo: false,
            ui_hide_text: false,
            ui_collapsed: false,
            ext_title: None,
            ext_subtitle: None,
            ext_color: None,
            capo: None,
            initial_cc7: None,
            initial_cc11: None,
            ext_cc7: BTreeMap::new(),
            ext_cc11: BTreeMap::new(),
            ext_delay: BTreeMap::new(),
            ext_titles: BTreeMap::new(),
            ext_colors: BTreeMap::new(),
            ext_unknown: serde_json::Map::new(),
        });
    }

    let initial_tempo = extracted
        .initial_mpqn
        .map(|mpqn| ((60_000_000.0_f64 / (mpqn.max(1) as f64)).round() as u16).clamp(30, 500))
        .unwrap_or(120);

    let title = opts
        .song_title
        .clone()
        .or_else(|| opts.source_name.clone())
        .unwrap_or_else(|| "MIDI Import".to_string());
    let artist = opts.song_artist.clone().unwrap_or_default();

    let song = Song {
        version_number: 0x72,
        initial_tempo,
        metadata: Metadata {
            title,
            artist,
            album: String::new(),
            transcribed_by: "midi2tab".to_string(),
            comment: String::new(),
            ext_meta: Default::default(),
        },
        bar_lines,
        plain_space_count: total_spaces,
        tracks: tbt_tracks,
        sections: Vec::new(),
        ext_integrity_status: crate::rbt_ext::IntegrityStatus::None,
        ext_warnings: Vec::new(),
        ext_schema_version: crate::rbt_ext::SCHEMA_VERSION,
        ext_unknown_top: serde_json::Map::new(),
    };

    write_tbt_file(&song)
}

fn check_groups_fret_bounds(
    groups: &[NoteGroup],
    tuning: &[TuningString],
    min_fret: i32,
    max_fret: i32,
    status: &mut ConversionStatus,
    notes_list: &mut Vec<String>,
) {
    let mut out_of_range_count = 0usize;
    for g in groups {
        for &n in &g.notes {
            if positions_for(n, tuning, min_fret, max_fret).is_empty() {
                out_of_range_count += 1;
            }
        }
    }
    if out_of_range_count > 0 {
        status.escalate(ConversionStatus::OutOfFretBounds);
        notes_list.push(format!(
            "{out_of_range_count} note(s) outside fret range [{min_fret}..={max_fret}]"
        ));
    }
}

// ============================================================================
// Internal MIDI Extraction, Filtering & Grouping
// ============================================================================

#[derive(Debug, Clone)]
struct RawNoteEvent {
    tick: u32,
    note: i32,
    channel: u8,
    track_index: usize,
}

#[derive(Debug, Clone)]
struct TimeSigEvent {
    tick: u32,
    numerator: u32,
    denominator: u32,
}

struct ExtractedMidi {
    notes: Vec<RawNoteEvent>,
    time_signatures: Vec<TimeSigEvent>,
    track_programs: HashMap<usize, u8>,
    drum_tracks: HashSet<usize>,
    initial_mpqn: Option<u32>,
}

fn extract_midi_data(smf: &Smf<'_>) -> ExtractedMidi {
    let mut notes = Vec::new();
    let mut time_signatures = Vec::new();
    let mut track_programs = HashMap::new();
    let mut drum_tracks = HashSet::new();
    let mut initial_mpqn: Option<u32> = None;

    for (track_index, track) in smf.tracks.iter().enumerate() {
        let mut tick: u32 = 0;
        for event in track {
            tick = tick.saturating_add(u32::from(event.delta));
            match event.kind {
                TrackEventKind::Midi { channel, message } => {
                    let ch = u8::from(channel);
                    if ch == 9 {
                        drum_tracks.insert(track_index);
                    }
                    match message {
                        MidiMessage::NoteOn { key, vel } => {
                            if u8::from(vel) > 0 {
                                notes.push(RawNoteEvent {
                                    tick,
                                    note: i32::from(u8::from(key)),
                                    channel: ch,
                                    track_index,
                                });
                            }
                        }
                        MidiMessage::ProgramChange { program } => {
                            track_programs
                                .entry(track_index)
                                .or_insert(u8::from(program) & 0x7F);
                        }
                        _ => {}
                    }
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(num, denom_pow, _, _)) => {
                    let denominator = 1_u32.checked_shl(u32::from(denom_pow)).unwrap_or(4).max(1);
                    time_signatures.push(TimeSigEvent {
                        tick,
                        numerator: u32::from(num).max(1),
                        denominator,
                    });
                }
                TrackEventKind::Meta(MetaMessage::Tempo(mpqn)) => {
                    if initial_mpqn.is_none() {
                        initial_mpqn = Some(u32::from(mpqn));
                    }
                }
                _ => {}
            }
        }
    }

    time_signatures.sort_by_key(|ts| ts.tick);
    ExtractedMidi {
        notes,
        time_signatures,
        track_programs,
        drum_tracks,
        initial_mpqn,
    }
}

fn select_events(
    raw_notes: &[RawNoteEvent],
    opts: &TabOptions,
    transpose: i32,
    forced_track: Option<usize>,
) -> Vec<RawNoteEvent> {
    let mut events: Vec<RawNoteEvent> = raw_notes
        .iter()
        .filter(|e| match forced_track {
            Some(ti) => e.track_index == ti,
            None => opts.tracks.includes(e.track_index),
        })
        .filter(|e| opts.include_percussion || e.channel != 9)
        .filter(|e| !opts.excluded_notes.contains(&e.note))
        .map(|e| RawNoteEvent {
            tick: e.tick,
            note: e.note + transpose,
            channel: e.channel,
            track_index: e.track_index,
        })
        .filter(|e| e.note >= opts.note_low && e.note <= opts.note_high)
        .collect();

    events.sort_by(|a, b| {
        a.tick
            .cmp(&b.tick)
            .then_with(|| a.track_index.cmp(&b.track_index))
            .then_with(|| a.note.cmp(&b.note))
    });

    let start = opts.event_start.min(events.len());
    let end = opts.event_end.unwrap_or(events.len()).min(events.len());
    if start < end {
        events[start..end].to_vec()
    } else {
        Vec::new()
    }
}

#[derive(Debug, Clone)]
struct NoteGroup {
    tick: u32,
    notes: Vec<i32>,
}

fn group_events(events: &[RawNoteEvent], opts: &TabOptions, max_events: usize) -> Vec<NoteGroup> {
    let tolerance = opts.group_tolerance_ticks;
    let mut buckets: Vec<(u32, Vec<i32>)> = Vec::new();

    for e in events {
        match buckets.last_mut() {
            Some((anchor_tick, notes)) if e.tick.saturating_sub(*anchor_tick) <= tolerance => {
                notes.push(e.note);
            }
            _ => {
                buckets.push((e.tick, vec![e.note]));
            }
        }
    }

    let mut normalized: Vec<NoteGroup> = Vec::with_capacity(buckets.len());
    for (tick, mut notes) in buckets {
        notes.sort_unstable();
        notes.dedup();
        if opts.collapse_repeats {
            if let Some(prev) = normalized.last() {
                if prev.notes == notes {
                    continue;
                }
            }
        }
        normalized.push(NoteGroup { tick, notes });
        if normalized.len() >= max_events {
            break;
        }
    }

    normalized
}

// ============================================================================
// Fretboard Candidates & DP Sequence Solver
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct FretPos {
    low_index: usize,
    fret: i32,
}

fn positions_for(
    note: i32,
    tuning: &[TuningString],
    min_fret: i32,
    max_fret: i32,
) -> Vec<FretPos> {
    tuning
        .iter()
        .filter_map(|s| {
            let fret = note - s.open_note;
            if fret >= min_fret && fret <= max_fret {
                Some(FretPos {
                    low_index: s.low_index,
                    fret,
                })
            } else {
                None
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
struct ShapeCandidate {
    chosen: HashMap<usize, i32>,
    assigned: usize,
    center: f64,
    shape_cost: f64,
}

/// Generates candidate non-overlapping string/fret shapes for a group of simultaneous notes.
/// When more distinct notes exist than available strings, lowest-pitched notes are pruned
/// first so higher-pitched notes retain string assignments. Wide fret spans are NOT
/// rejected—only mildly weighted—so unusual/stretchable placements remain available for editing.
fn shape_candidates(
    notes: &[i32],
    tuning: &[TuningString],
    min_fret: i32,
    max_fret: i32,
    target_fret: i32,
    preferred_string: Option<usize>,
) -> Vec<ShapeCandidate> {
    let mut ordered: Vec<i32> = notes.iter().copied().collect();
    ordered.sort_unstable();
    ordered.dedup();

    // Prioritize higher pitches when `ordered.len() > tuning.len()` by dropping the
    // lowest pitches first.
    if ordered.len() > tuning.len() {
        let drop_count = ordered.len() - tuning.len();
        ordered.drain(..drop_count);
    }

    let mut pos_counts: HashMap<i32, usize> = HashMap::with_capacity(ordered.len());
    let mut options: Vec<Vec<FretPos>> = Vec::with_capacity(ordered.len());
    for &n in &ordered {
        let p = positions_for(n, tuning, min_fret, max_fret);
        pos_counts.insert(n, p.len());
        options.push(p);
    }

    let mut indices: Vec<usize> = (0..ordered.len()).collect();
    indices.sort_by(|&a, &b| {
        let ca = pos_counts[&ordered[a]];
        let cb = pos_counts[&ordered[b]];
        ca.cmp(&cb).then_with(|| ordered[a].cmp(&ordered[b]))
    });
    let ordered_opts: Vec<Vec<FretPos>> = indices.into_iter().map(|i| options[i].clone()).collect();

    let mut raw: Vec<HashMap<usize, i32>> = Vec::new();
    let mut max_assigned: usize = 0;
    let mut current: HashMap<usize, i32> = HashMap::new();

    fn backtrack(
        step: usize,
        ordered_opts: &[Vec<FretPos>],
        used_mask: u64,
        current: &mut HashMap<usize, i32>,
        max_assigned: &mut usize,
        raw: &mut Vec<HashMap<usize, i32>>,
    ) {
        if step == ordered_opts.len() {
            let assigned = current.len();
            if assigned < *max_assigned {
                return;
            }
            if assigned > *max_assigned {
                *max_assigned = assigned;
                raw.clear();
            }
            raw.push(current.clone());
            return;
        }

        for p in &ordered_opts[step] {
            if p.low_index < 64 && (used_mask & (1_u64 << p.low_index)) != 0 {
                continue;
            }
            let next_mask = if p.low_index < 64 {
                used_mask | (1_u64 << p.low_index)
            } else {
                used_mask
            };
            current.insert(p.low_index, p.fret);
            backtrack(step + 1, ordered_opts, next_mask, current, max_assigned, raw);
            current.remove(&p.low_index);
        }

        backtrack(step + 1, ordered_opts, used_mask, current, max_assigned, raw);
    }

    backtrack(0, &ordered_opts, 0, &mut current, &mut max_assigned, &mut raw);

    let total_notes = ordered_opts.len();
    let mut scored: Vec<ShapeCandidate> = raw
        .into_iter()
        .map(|chosen| {
            let frets: Vec<i32> = chosen.values().copied().collect();
            let fretted: Vec<i32> = frets.iter().copied().filter(|&f| f > 0).collect();

            let (span, center) = if !fretted.is_empty() {
                let lo = *fretted.iter().min().unwrap_or(&0);
                let hi = *fretted.iter().max().unwrap_or(&0);
                let sum: i32 = fretted.iter().sum();
                ((hi - lo) as f64, sum as f64 / fretted.len() as f64)
            } else {
                (0.0, 0.0)
            };

            let hi_all = frets.iter().copied().max().unwrap_or(0);
            let assigned = chosen.len();
            let missing = total_notes.saturating_sub(assigned) as f64;
            let off_string = match preferred_string {
                Some(pref) => chosen.keys().filter(|&&k| k != pref).count() as f64,
                None => 0.0,
            };
            let target_pen: f64 = frets
                .iter()
                .map(|&f| ((f - target_fret).abs() as f64) * 0.2)
                .sum();

            let shape_cost = missing * 100_000.0
                + off_string * 1_000.0
                + span * 8.0
                + ((hi_all - target_fret).abs() as f64) * 2.0
                + target_pen;

            ShapeCandidate {
                chosen,
                assigned,
                center,
                shape_cost,
            }
        })
        .collect();

    scored.sort_by(|a, b| {
        a.shape_cost
            .partial_cmp(&b.shape_cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    scored.truncate(MAX_SHAPE_CANDIDATES);
    scored
}

fn arrange_playable_sequence_with_tuning(
    groups: &[NoteGroup],
    tuning: &[TuningString],
    min_fret: i32,
    max_fret: i32,
    target_fret: i32,
    preferred_string: Option<usize>,
) -> Vec<ShapeCandidate> {
    if groups.is_empty() {
        return Vec::new();
    }

    let candidates: Vec<Vec<ShapeCandidate>> = groups
        .iter()
        .map(|g| {
            shape_candidates(
                &g.notes,
                tuning,
                min_fret,
                max_fret,
                target_fret,
                preferred_string,
            )
        })
        .collect();

    let mut costs: Vec<Vec<f64>> = Vec::with_capacity(candidates.len());
    let mut parents: Vec<Vec<isize>> = Vec::with_capacity(candidates.len());

    costs.push(candidates[0].iter().map(|c| c.shape_cost).collect());
    parents.push(vec![-1; candidates[0].len()]);

    for i in 1..candidates.len() {
        let prev_cands = &candidates[i - 1];
        let cur_cands = &candidates[i];
        let prev_costs = &costs[i - 1];

        let mut cur_costs = Vec::with_capacity(cur_cands.len());
        let mut cur_parents = Vec::with_capacity(cur_cands.len());

        for cur in cur_cands {
            let mut best_val = f64::INFINITY;
            let mut best_parent: isize = 0;

            for (k, prev) in prev_cands.iter().enumerate() {
                let movement = (cur.center - prev.center).abs() * 4.0;
                let val = prev_costs[k] + movement + cur.shape_cost;
                if val < best_val {
                    best_val = val;
                    best_parent = k as isize;
                }
            }

            cur_costs.push(best_val);
            cur_parents.push(best_parent);
        }

        costs.push(cur_costs);
        parents.push(cur_parents);
    }

    let mut result = vec![
        ShapeCandidate {
            chosen: HashMap::new(),
            assigned: 0,
            center: 0.0,
            shape_cost: 0.0,
        };
        groups.len()
    ];

    let last_costs = &costs[costs.len() - 1];
    let mut idx = 0_usize;
    for (i, &val) in last_costs.iter().enumerate() {
        if val < last_costs[idx] {
            idx = i;
        }
    }

    for i in (0..groups.len()).rev() {
        result[i] = candidates[i][idx].clone();
        let p = parents[i][idx];
        idx = if p >= 0 { p as usize } else { 0 };
    }

    result
}

fn arrange_playable_sequence(
    groups: &[NoteGroup],
    opts: &TabOptions,
    target_fret: i32,
) -> Vec<ShapeCandidate> {
    arrange_playable_sequence_with_tuning(
        groups,
        &opts.tuning,
        opts.min_fret,
        opts.max_fret,
        target_fret,
        opts.preferred_string,
    )
}

fn best_assignment(
    notes: &[i32],
    opts: &TabOptions,
    band: Option<(i32, i32)>,
    target_fret: Option<i32>,
) -> (HashMap<usize, i32>, usize) {
    let open_in_bands = band.is_some() && opts.open_in_all_bands;
    let mut ordered: Vec<i32> = notes.to_vec();
    ordered.sort_by(|a, b| b.cmp(a));

    let options: Vec<Vec<FretPos>> = ordered
        .iter()
        .map(|&note| {
            positions_for(note, &opts.tuning, opts.min_fret, opts.max_fret)
                .into_iter()
                .filter(|p| match band {
                    None => true,
                    Some((b_start, b_end)) => {
                        (p.fret >= b_start && p.fret <= b_end) || (open_in_bands && p.fret == 0)
                    }
                })
                .collect()
        })
        .collect();

    let mut best_chosen: HashMap<usize, i32> = HashMap::new();
    let mut best_assigned: usize = 0;
    let mut best_score: f64 = f64::INFINITY;
    let mut current: HashMap<usize, i32> = HashMap::new();

    fn search(
        step: usize,
        options: &[Vec<FretPos>],
        used_mask: u64,
        current: &mut HashMap<usize, i32>,
        assigned: usize,
        score: f64,
        band: Option<(i32, i32)>,
        target_fret: Option<i32>,
        min_fret: i32,
        best_chosen: &mut HashMap<usize, i32>,
        best_assigned: &mut usize,
        best_score: &mut f64,
    ) {
        if step == options.len() {
            if assigned > *best_assigned
                || (assigned == *best_assigned && score < *best_score)
            {
                *best_assigned = assigned;
                *best_score = score;
                *best_chosen = current.clone();
            }
            return;
        }

        search(
            step + 1,
            options,
            used_mask,
            current,
            assigned,
            score + 1000.0,
            band,
            target_fret,
            min_fret,
            best_chosen,
            best_assigned,
            best_score,
        );

        let target = match band {
            None => target_fret.unwrap_or(min_fret) as f64,
            Some((b_start, b_end)) => (b_start + b_end) as f64 / 2.0,
        };

        for p in &options[step] {
            if p.low_index < 64 && (used_mask & (1_u64 << p.low_index)) != 0 {
                continue;
            }
            let next_mask = if p.low_index < 64 {
                used_mask | (1_u64 << p.low_index)
            } else {
                used_mask
            };
            current.insert(p.low_index, p.fret);
            search(
                step + 1,
                options,
                next_mask,
                current,
                assigned + 1,
                score + ((p.fret as f64) - target).abs(),
                band,
                target_fret,
                min_fret,
                best_chosen,
                best_assigned,
                best_score,
            );
            current.remove(&p.low_index);
        }
    }

    search(
        0,
        &options,
        0,
        &mut current,
        0,
        0.0,
        band,
        target_fret,
        opts.min_fret,
        &mut best_chosen,
        &mut best_assigned,
        &mut best_score,
    );

    (best_chosen, best_assigned)
}

// ============================================================================
// Formatting & ASCII Tab Output Renderers
// ============================================================================

const SHARPS: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];
const FLATS: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
];

fn pitch_class_name(midi_note: i32, spelling: NoteSpelling) -> &'static str {
    let idx = midi_note.rem_euclid(12) as usize;
    match spelling {
        NoteSpelling::Sharp => SHARPS[idx],
        NoteSpelling::Flat => FLATS[idx],
    }
}

fn note_name(midi_note: i32, spelling: NoteSpelling) -> String {
    let pc = pitch_class_name(midi_note, spelling);
    let octave = midi_note.div_euclid(12) - 1;
    format!("{pc}{octave}")
}

fn center_text(text: &str, width: usize, fill: char) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() >= width {
        return chars.into_iter().take(width).collect();
    }
    let left = (width - chars.len()) / 2;
    let right = width - chars.len() - left;
    let mut s = String::with_capacity(width);
    for _ in 0..left {
        s.push(fill);
    }
    for c in chars {
        s.push(c);
    }
    for _ in 0..right {
        s.push(fill);
    }
    s
}

fn fret_cell(text: &str, width: usize) -> String {
    center_text(text, width, '-')
}

fn event_label(group: &NoteGroup, spelling: NoteSpelling) -> String {
    group
        .notes
        .iter()
        .map(|&n| note_name(n, spelling))
        .collect::<Vec<_>>()
        .join("+")
}

fn musical_position(tick: u32, time_sigs: &[TimeSigEvent], ppq: u32) -> (u32, u32) {
    let ts = time_sigs
        .iter()
        .rev()
        .find(|x| x.tick <= tick)
        .cloned()
        .unwrap_or(TimeSigEvent {
            tick: 0,
            numerator: 4,
            denominator: 4,
        });

    let beat_ticks = (ppq as f64) * 4.0 / (ts.denominator as f64);
    let measure_ticks = (beat_ticks * (ts.numerator as f64)).max(1.0);
    let local = tick.saturating_sub(ts.tick) as f64;
    let bar = (local / measure_ticks).floor() as u32 + 1;
    let beat = ((local % measure_ticks) / beat_ticks).floor() as u32 + 1;
    (bar, beat)
}

struct BarSlice {
    start_tick: u32,
    cells: usize,
    bar: u32,
    slots: Vec<isize>,
}

fn bar_info_at(tick: u32, time_sigs: &[TimeSigEvent], ppq: u32) -> (u32, u32) {
    let ts = time_sigs
        .iter()
        .rev()
        .find(|x| x.tick <= tick)
        .cloned()
        .unwrap_or(TimeSigEvent {
            tick: 0,
            numerator: 4,
            denominator: 4,
        });

    let beat_ticks = (ppq as f64) * 4.0 / (ts.denominator as f64);
    let measure_ticks = (beat_ticks * (ts.numerator as f64)).round().max(1.0) as u32;
    let local = tick.saturating_sub(ts.tick);
    let bar_start = ts.tick.saturating_add((local / measure_ticks) * measure_ticks);
    (bar_start, measure_ticks)
}

fn render_header(
    opts: &TabOptions,
    target_fret: Option<i32>,
    transpose: i32,
    group_count: usize,
    event_count: usize,
) -> String {
    let mut s = String::new();
    s.push_str("# MIDI FRETBOARD TAB\n");
    if let Some(ref name) = opts.source_name {
        let _ = writeln!(s, "# File: {name}");
    }
    let track_label = match &opts.tracks {
        TrackSelection::All => "All note tracks".to_string(),
        TrackSelection::Single(i) => format!("Track {}", i + 1),
        TrackSelection::Include(list) => {
            let names: Vec<String> = list.iter().map(|i| format!("Track {}", i + 1)).collect();
            names.join(", ")
        }
        TrackSelection::Exclude(list) => {
            let names: Vec<String> = list.iter().map(|i| format!("Track {}", i + 1)).collect();
            format!("All except {}", names.join(", "))
        }
    };
    if transpose != 0 {
        let sign = if transpose > 0 { "+" } else { "" };
        let _ = writeln!(s, "# Track: {track_label} (transposed {sign}{transpose} semitones)");
    } else {
        let _ = writeln!(s, "# Track: {track_label}");
    }

    let tuning_str: Vec<String> = opts
        .tuning
        .iter()
        .map(|st| note_name(st.open_note, opts.spelling))
        .collect();
    let _ = writeln!(s, "# Tuning low -> high: {}", tuning_str.join("  "));

    match target_fret {
        Some(tf) if tf != 0 => {
            let _ = writeln!(
                s,
                "# Fret range: {}-{} (target fret {tf})",
                opts.min_fret, opts.max_fret
            );
        }
        _ => {
            let _ = writeln!(s, "# Fret range: {}-{}", opts.min_fret, opts.max_fret);
        }
    }

    let _ = writeln!(
        s,
        "# {event_count} note attacks -> {group_count} grouped events. Attack order only; durations are not transcribed.\n"
    );
    s
}

fn render_staff<F>(
    groups: &[NoteGroup],
    time_sigs: &[TimeSigEvent],
    ppq: u32,
    opts: &TabOptions,
    get_cells: &F,
    title: &str,
) -> String
where
    F: Fn(&NoteGroup, usize) -> HashMap<usize, String>,
{
    if groups.is_empty() {
        return format!("{title}\n(no events)\n");
    }

    let high_to_low: Vec<&TuningString> = opts.tuning.iter().rev().collect();
    let label_width = high_to_low
        .iter()
        .map(|s| note_name(s.open_note, opts.spelling).len())
        .max()
        .unwrap_or(2)
        + 1;

    struct EventCol {
        tick: u32,
        label: String,
        contents: Vec<String>,
        width: usize,
    }

    let cols: Vec<EventCol> = groups
        .iter()
        .enumerate()
        .map(|(idx, g)| {
            let map = get_cells(g, idx);
            let label = event_label(g, opts.spelling);
            let contents: Vec<String> = high_to_low
                .iter()
                .map(|s| map.get(&s.low_index).cloned().unwrap_or_default())
                .collect();
            let max_cell_len = contents.iter().map(|c| c.len()).max().unwrap_or(0);
            let width = 6.max(label.len() + 2).max(max_cell_len + 2);
            EventCol {
                tick: g.tick,
                label,
                contents,
                width,
            }
        })
        .collect();

    let mut out = String::new();
    let _ = writeln!(out, "{title}");

    for (row, st) in high_to_low.iter().enumerate() {
        let name = note_name(st.open_note, opts.spelling);
        let _ = write!(out, "{:>width$}|", name, width = label_width);
        for col in &cols {
            out.push_str(&fret_cell(&col.contents[row], col.width));
        }
        out.push_str("|\n");
    }

    out.push_str(&" ".repeat(label_width + 1));
    for col in &cols {
        out.push_str(&center_text(&col.label, col.width, ' '));
    }
    out.push('\n');

    out.push_str(&" ".repeat(label_width + 1));
    for col in &cols {
        let (bar, beat) = musical_position(col.tick, time_sigs, ppq);
        out.push_str(&center_text(&format!("{bar}:{beat}"), col.width, ' '));
    }
    out.push_str("\n\n");

    out
}

fn chunked_staff_output<F, T>(
    groups: &[NoteGroup],
    time_sigs: &[TimeSigEvent],
    ppq: u32,
    opts: &TabOptions,
    get_cells: F,
    title_for_chunk: T,
) -> String
where
    F: Fn(&NoteGroup, usize) -> HashMap<usize, String>,
    T: Fn(usize, usize) -> String,
{
    if opts.flow_mode {
        return flow_staff_output(groups, time_sigs, ppq, opts, get_cells, title_for_chunk);
    }

    let n = opts
        .events_per_staff
        .clamp(MIN_EVENTS_PER_STAFF, MAX_EVENTS_PER_STAFF);
    let mut chunks = Vec::new();
    let mut i = 0;
    while i < groups.len() {
        let end = (i + n).min(groups.len());
        let chunk = &groups[i..end];
        let title = title_for_chunk(i, end);
        chunks.push(render_staff(
            chunk,
            time_sigs,
            ppq,
            opts,
            &|g, j| get_cells(g, i + j),
            &title,
        ));
        i += n;
    }
    chunks.join("\n")
}

fn flow_staff_output<F, T>(
    groups: &[NoteGroup],
    time_sigs: &[TimeSigEvent],
    ppq: u32,
    opts: &TabOptions,
    get_cells: F,
    title_for_chunk: T,
) -> String
where
    F: Fn(&NoteGroup, usize) -> HashMap<usize, String>,
    T: Fn(usize, usize) -> String,
{
    if groups.is_empty() {
        return format!("{}\n(no events)\n", title_for_chunk(0, 0));
    }

    let grid_den = opts.flow_grid_denom.clamp(1, 64);
    let cell_ticks = (((ppq as f64) * 4.0) / (grid_den as f64)).round().max(1.0) as u32;

    let high_to_low: Vec<&TuningString> = opts.tuning.iter().rev().collect();
    let label_width = high_to_low
        .iter()
        .map(|s| note_name(s.open_note, opts.spelling).len())
        .max()
        .unwrap_or(2)
        + 1;

    let group_maps: Vec<HashMap<usize, String>> = groups
        .iter()
        .enumerate()
        .map(|(gi, g)| get_cells(g, gi))
        .collect();

    let max_w = group_maps
        .iter()
        .flat_map(|m| m.values())
        .map(|v| v.chars().count())
        .max()
        .unwrap_or(1)
        .max(1);
    let cell_w = max_w + 1;

    let first_tick = groups[0].tick;
    let last_tick = groups[groups.len() - 1].tick;
    let (mut cur_tick, _) = bar_info_at(first_tick, time_sigs, ppq);
    let mut bars: Vec<BarSlice> = Vec::new();

    while cur_tick <= last_tick && bars.len() < MAX_FLOW_BARS {
        let (_, measure_ticks) = bar_info_at(cur_tick, time_sigs, ppq);
        let cells = ((measure_ticks as f64) / (cell_ticks as f64))
            .round()
            .max(1.0) as usize;
        let (bar_num, _) = musical_position(cur_tick, time_sigs, ppq);
        bars.push(BarSlice {
            start_tick: cur_tick,
            cells,
            bar: bar_num,
            slots: vec![-1; cells],
        });
        cur_tick = cur_tick.saturating_add(measure_ticks);
    }

    if bars.is_empty() {
        bars.push(BarSlice {
            start_tick: first_tick,
            cells: 1,
            bar: 1,
            slots: vec![-1],
        });
    }

    let mut bi: usize = 0;
    for (gi, g) in groups.iter().enumerate() {
        while bi + 1 < bars.len() && bars[bi + 1].start_tick <= g.tick {
            bi += 1;
        }
        let b = &mut bars[bi];
        let raw_cell = (((g.tick.saturating_sub(b.start_tick)) as f64) / (cell_ticks as f64))
            .round() as usize;
        let mut cell = raw_cell.min(b.cells.saturating_sub(1));
        while cell < b.cells && b.slots[cell] != -1 {
            cell += 1;
        }
        let target_slot = cell.min(b.cells.saturating_sub(1));
        b.slots[target_slot] = gi as isize;
    }

    let mut lines: Vec<Vec<BarSlice>> = Vec::new();
    let mut cur_line: Vec<BarSlice> = Vec::new();
    let mut cur_width: usize = 0;

    for b in bars {
        let bw = b.cells * cell_w + 1;
        if !cur_line.is_empty()
            && (cur_line.len() >= FLOW_MAX_BARS_PER_LINE || cur_width + bw > FLOW_MAX_LINE_WIDTH)
        {
            lines.push(cur_line);
            cur_line = Vec::new();
            cur_width = 0;
        }
        cur_width += bw;
        cur_line.push(b);
    }
    if !cur_line.is_empty() {
        lines.push(cur_line);
    }

    let mut out = String::new();
    for ln in lines {
        let mut first_gi: Option<usize> = None;
        let mut last_gi: usize = 0;
        for b in &ln {
            for &slot in &b.slots {
                if slot >= 0 {
                    let gi = slot as usize;
                    first_gi = Some(first_gi.map_or(gi, |f| f.min(gi)));
                    last_gi = last_gi.max(gi);
                }
            }
        }
        let title = match first_gi {
            Some(f) => title_for_chunk(f, last_gi + 1),
            None => title_for_chunk(0, 0),
        };
        let _ = writeln!(out, "{title}");

        let mut ruler = String::new();
        ruler.push_str(&" ".repeat(label_width + 1));
        for b in &ln {
            let bar_str = b.bar.to_string();
            let span = b.cells * cell_w;
            ruler.push_str(&bar_str);
            if span > bar_str.len() {
                ruler.push_str(&" ".repeat(span - bar_str.len()));
            }
            ruler.push(' ');
        }
        let _ = writeln!(out, "{}", ruler.trim_end());

        for st in &high_to_low {
            let name = note_name(st.open_note, opts.spelling);
            let _ = write!(out, "{:>width$}|", name, width = label_width);
            for b in &ln {
                for &slot in &b.slots {
                    let cell_txt = if slot >= 0 {
                        group_maps[slot as usize]
                            .get(&st.low_index)
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    out.push_str(&fret_cell(&cell_txt, cell_w));
                }
                out.push('|');
            }
            out.push('\n');
        }
        out.push('\n');
    }

    out
}

fn all_notes_mapping_output(events: &[RawNoteEvent], opts: &TabOptions) -> String {
    let pitch_classes: HashSet<i32> = events.iter().map(|e| e.note.rem_euclid(12)).collect();
    let high_to_low: Vec<&TuningString> = opts.tuning.iter().rev().collect();
    let label_width = high_to_low
        .iter()
        .map(|s| pitch_class_name(s.open_note, opts.spelling).len())
        .max()
        .unwrap_or(1);
    let cell_width = 4.max(opts.max_fret.to_string().len() + 2);

    let mut lines = vec![
        "ALL NOTES MAPPING — combined MIDI pitch classes across the fretboard".to_string()
    ];
    for st in high_to_low {
        let mut line = format!(
            "{:>width$}-|",
            pitch_class_name(st.open_note, opts.spelling),
            width = label_width
        );
        for fret in opts.min_fret..=opts.max_fret {
            let pc = (st.open_note + fret).rem_euclid(12);
            if pitch_classes.contains(&pc) {
                line.push_str(&center_text(&fret.to_string(), cell_width, '-'));
            } else {
                line.push_str(&"-".repeat(cell_width));
            }
        }
        line.push('|');
        lines.push(line);
    }
    lines.push(String::new());
    lines.join("\n")
}

fn sequential_lowest_fret_output(
    events: &[RawNoteEvent],
    midi: &ExtractedMidi,
    ppq: u32,
    opts: &TabOptions,
    target_fret: i32,
) -> String {
    let mut groups: Vec<NoteGroup> = Vec::new();
    for e in events {
        match groups.last_mut() {
            Some(last) if last.tick == e.tick => {
                if !last.notes.contains(&e.note) {
                    last.notes.push(e.note);
                }
            }
            _ => {
                groups.push(NoteGroup {
                    tick: e.tick,
                    notes: vec![e.note],
                });
            }
        }
    }

    let assignments = arrange_playable_sequence(&groups, opts, target_fret);
    chunked_staff_output(
        &groups,
        &midi.time_signatures,
        ppq,
        opts,
        |g, index| {
            let assignment = &assignments[index];
            let mut map: HashMap<usize, String> = assignment
                .chosen
                .iter()
                .map(|(&k, &v)| (k, v.to_string()))
                .collect();
            if opts.include_unplayable && assignment.assigned < g.notes.len() {
                if let Some(unused) = opts.tuning.iter().find(|s| !map.contains_key(&s.low_index)) {
                    map.insert(unused.low_index, "x".to_string());
                }
            }
            map
        },
        |a, b| {
            format!(
                "SEQUENTIAL PLAYABLE TAB — time positions {}-{}\nExact MIDI pitches in chronological order; simultaneous notes form compact vertical shapes.",
                a + 1,
                b
            )
        },
    )
}

fn all_positions_output(
    groups: &[NoteGroup],
    midi: &ExtractedMidi,
    ppq: u32,
    opts: &TabOptions,
) -> String {
    chunked_staff_output(
        groups,
        &midi.time_signatures,
        ppq,
        opts,
        |g, _| {
            let mut map: HashMap<usize, String> = HashMap::new();
            for s in &opts.tuning {
                let frets: Vec<String> = g
                    .notes
                    .iter()
                    .filter_map(|&n| {
                        let f = n - s.open_note;
                        if f >= opts.min_fret && f <= opts.max_fret {
                            Some(f.to_string())
                        } else {
                            None
                        }
                    })
                    .collect();
                if !frets.is_empty() {
                    map.insert(s.low_index, frets.join("/"));
                }
            }
            if opts.include_unplayable && map.is_empty() {
                if let Some(first) = opts.tuning.first() {
                    map.insert(first.low_index, "x".to_string());
                }
            }
            map
        },
        |a, b| {
            format!(
                "ALL PLAYABLE POSITIONS — events {}-{}\nVertical repeats are alternate locations for the same MIDI pitch, not a chord.",
                a + 1,
                b
            )
        },
    )
}

fn lowest_output(
    groups: &[NoteGroup],
    midi: &ExtractedMidi,
    ppq: u32,
    opts: &TabOptions,
    target_fret: Option<i32>,
) -> String {
    let label_prefix = match target_fret {
        Some(tf) if tf != 0 => format!("FRET-{tf} CANDIDATE"),
        _ => "LOW-FRET CANDIDATE".to_string(),
    };

    chunked_staff_output(
        groups,
        &midi.time_signatures,
        ppq,
        opts,
        |g, _| {
            let (chosen, assigned) = best_assignment(&g.notes, opts, None, target_fret);
            let mut map: HashMap<usize, String> = chosen
                .into_iter()
                .map(|(k, v)| (k, v.to_string()))
                .collect();
            if opts.include_unplayable && assigned < g.notes.len() && map.is_empty() {
                if let Some(first) = opts.tuning.first() {
                    map.insert(first.low_index, "x".to_string());
                }
            }
            map
        },
        |a, b| {
            format!(
                "{label_prefix} — events {}-{}\nOne possible location per pitch; not optimized for performance.",
                a + 1,
                b
            )
        },
    )
}

fn position_passes_output(
    groups: &[NoteGroup],
    midi: &ExtractedMidi,
    ppq: u32,
    opts: &TabOptions,
) -> Result<String, String> {
    let mut starts: Vec<i32> = opts
        .position_starts
        .iter()
        .map(|&s| s.max(0))
        .collect();
    starts.sort_unstable();
    starts.dedup();

    if starts.is_empty() {
        return Err("Enter at least one fret-position start.".to_string());
    }

    let width = opts.position_width.clamp(1, 12);
    let open_note = if opts.open_in_all_bands {
        ", plus open strings"
    } else {
        ""
    };

    let mut sections = Vec::new();
    for start in starts {
        let end = opts.max_fret.min(start + width - 1);
        if end < opts.min_fret || start > opts.max_fret {
            continue;
        }
        let actual_start = start.max(opts.min_fret);
        let pos_name = if actual_start == 0 {
            "OPEN / LOW".to_string()
        } else {
            format!("{actual_start}th-FRET")
        };

        sections.push(chunked_staff_output(
            groups,
            &midi.time_signatures,
            ppq,
            opts,
            |g, _| {
                let (chosen, assigned) =
                    best_assignment(&g.notes, opts, Some((actual_start, end)), None);
                let mut map: HashMap<usize, String> = chosen
                    .into_iter()
                    .map(|(k, v)| (k, v.to_string()))
                    .collect();
                if opts.include_unplayable && assigned < g.notes.len() && map.is_empty() {
                    if let Some(first) = opts.tuning.first() {
                        map.insert(first.low_index, "x".to_string());
                    }
                }
                map
            },
            |a, b| {
                let band_extra = if actual_start == 0 { "" } else { open_note };
                format!(
                    "{pos_name} POSITION ({actual_start}-{end}) — events {}-{}\nOnly locations inside this fret band{band_extra} are shown; x means none fit.",
                    a + 1,
                    b
                )
            },
        ));
    }

    Ok(sections.join("\n"))
}

fn unique_output(groups: &[NoteGroup], opts: &TabOptions) -> String {
    let mut notes: Vec<i32> = groups.iter().flat_map(|g| g.notes.iter().copied()).collect();
    notes.sort_unstable();
    notes.dedup();

    let mut lines = vec!["UNIQUE-NOTE FRETBOARD INDEX".to_string()];
    for n in notes {
        let pos = positions_for(n, &opts.tuning, opts.min_fret, opts.max_fret);
        if pos.is_empty() && !opts.include_unplayable {
            continue;
        }
        let rhs = if pos.is_empty() {
            "OUT OF RANGE".to_string()
        } else {
            pos.into_iter()
                .rev()
                .map(|p| {
                    let open_midi = opts.tuning[p.low_index].open_note;
                    format!("{}:{}", note_name(open_midi, opts.spelling), p.fret)
                })
                .collect::<Vec<_>>()
                .join("   ")
        };
        lines.push(format!("{:<5} {rhs}", note_name(n, opts.spelling)));
    }
    lines.push(String::new());
    lines.join("\n")
}

// ============================================================================
// Rabit Native MIDI Import & Cross-Track Clipboard Retargeting
// ============================================================================

pub const MAX_RABIT_TRACKS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiImportSettings {
    // General & Timing
    pub tuning_mode: MidiImportTuningMode,
    pub user_tuning_mode: MidiImportUserTuningMode,
    pub user_tunings: Vec<UserTuningPreset>,
    pub freeform_8strings: bool,
    pub octave_shift: bool,
    pub collision_fallback: bool,
    pub split_and_consolidate: bool,
    pub detect_atrs: bool,
    pub smart_rhythm_dp: bool,
    pub cluster_strums: bool,
    pub sustain_pedal: bool,
    pub place_stops: bool,
    pub skip_stop_within_spaces: Option<usize>,
    pub soft_velocity: bool,

    // Guitar & Fingering (automatically bypassed on non-guitar / raw Free-Form tracks)
    pub sustain_aware_strings: bool,
    pub time_weighted_shifts: bool,
    pub ergonomic_stretch: bool,
    pub minimize_string_skips: bool,
    pub detect_non_ringing: bool,
    pub detect_muted_strings: bool,
    pub infer_strums: bool,
    pub infer_guitar_articulations: bool,
}

impl Default for MidiImportSettings {
    fn default() -> Self {
        Self {
            tuning_mode: MidiImportTuningMode::Smart,
            user_tuning_mode: MidiImportUserTuningMode::Off,
            user_tunings: Vec::new(),
            freeform_8strings: true,
            octave_shift: true,
            collision_fallback: true,
            split_and_consolidate: true,
            detect_atrs: true,
            smart_rhythm_dp: true,
            cluster_strums: true,
            sustain_pedal: true,
            place_stops: true,
            skip_stop_within_spaces: None,
            soft_velocity: true,
            sustain_aware_strings: true,
            time_weighted_shifts: true,
            ergonomic_stretch: true,
            minimize_string_skips: true,
            detect_non_ringing: true,
            detect_muted_strings: false,
            infer_strums: true,
            infer_guitar_articulations: true,
        }
    }
}

impl MidiImportSettings {
    pub fn from_options(opts: &AppOptions) -> Self {
        let user_mode = if opts.midi_import_user_tuning_mode != MidiImportUserTuningMode::Off {
            opts.midi_import_user_tuning_mode
        } else if opts.midi_import_try_user_tunings {
            MidiImportUserTuningMode::PreferZeroDrop
        } else {
            MidiImportUserTuningMode::Off
        };
        Self {
            tuning_mode: opts.midi_import_tuning_mode,
            user_tuning_mode: user_mode,
            user_tunings: opts.user_tunings.clone(),
            freeform_8strings: opts.midi_import_freeform_8strings,
            octave_shift: opts.midi_import_octave_shift,
            collision_fallback: opts.midi_import_collision_fallback,
            split_and_consolidate: opts.midi_import_split_and_consolidate,
            detect_atrs: opts.midi_import_detect_atrs,
            smart_rhythm_dp: opts.midi_import_smart_rhythm_dp,
            cluster_strums: opts.midi_import_cluster_strums,
            sustain_pedal: opts.midi_import_sustain_pedal,
            place_stops: opts.midi_import_place_stops,
            skip_stop_within_spaces: if opts.midi_import_skip_close_stops {
                Some(usize::from(opts.midi_import_stop_gap_spaces.clamp(1, 3)))
            } else {
                None
            },
            soft_velocity: opts.midi_import_soft_velocity,
            sustain_aware_strings: opts.midi_import_sustain_aware_strings,
            time_weighted_shifts: opts.midi_import_time_weighted_shifts,
            ergonomic_stretch: opts.midi_import_ergonomic_stretch,
            minimize_string_skips: opts.midi_import_minimize_string_skips,
            detect_non_ringing: opts.midi_import_detect_non_ringing,
            detect_muted_strings: opts.midi_import_detect_muted_strings,
            infer_strums: opts.midi_import_infer_strums,
            infer_guitar_articulations: opts.midi_import_infer_guitar_articulations,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SmfTrackInfo {
    pub smf_track_idx: usize,
    pub midi_channel: u8,
    pub name: String,
    pub program: u8,
    pub is_drum: bool,
    pub note_count: usize,
    pub min_note: u8,
    pub max_note: u8,
    pub suggested_kind: InstrumentKind,
}

#[derive(Clone, Debug)]
pub struct TrackImportOutput {
    pub status: ConversionStatus,
    pub spaces: Vec<TrackSpace>,
    pub track_effects: BTreeMap<usize, Vec<TrackEffectChange>>,
    pub out_of_bounds_count: usize,
    pub discarded_count: usize,
    pub details: Vec<String>,
    pub overflow_groups: Vec<OverflowNoteGroup>,
}

#[derive(Clone, Debug)]
pub struct OverflowNoteGroup {
    pub tick: u32,
    pub items: Vec<OverflowNoteItem>,
}

#[derive(Clone, Copy, Debug)]
pub struct OverflowNoteItem {
    pub note: i32,
    pub end_tick: u32,
    pub closed: bool,
    pub is_soft: bool,
}

#[derive(Clone, Debug)]
pub struct SongImportOutput {
    pub song: Song,
    pub status: ConversionStatus,
    pub out_of_bounds_count: usize,
    pub discarded_count: usize,
    pub details: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ClipboardRetargetOutput {
    pub status: ConversionStatus,
    pub spaces: Vec<TrackSpace>,
    pub out_of_bounds_count: usize,
    pub discarded_count: usize,
    pub details: Vec<String>,
}

/// Inspects a parsed Standard MIDI File and returns one entry per active
/// `(smf_track_idx, midi_channel)` stream that actually contains note events.
/// Multi-channel Type 0 tracks are automatically split by MIDI channel.
pub fn inspect_smf_tracks(smf: &Smf<'_>) -> Vec<SmfTrackInfo> {
    let mut out = Vec::new();
    let mut global_chan_prog: [Option<u8>; 16] = [None; 16];
    for track in &smf.tracks {
        for ev in track {
            if let TrackEventKind::Midi {
                channel,
                message: MidiMessage::ProgramChange { program },
            } = ev.kind
            {
                let ch = (u8::from(channel) as usize).min(15);
                if global_chan_prog[ch].is_none() {
                    global_chan_prog[ch] = Some(u8::from(program) & 0x7F);
                }
            }
        }
    }

    for (ti, track) in smf.tracks.iter().enumerate() {
        let mut track_name: Option<String> = None;
        let mut first_prog: [Option<u8>; 16] = [None; 16];
        let mut counts: [usize; 16] = [0; 16];
        let mut min_notes: [i32; 16] = [127; 16];
        let mut max_notes: [i32; 16] = [0; 16];

        for ev in track {
            match ev.kind {
                TrackEventKind::Meta(MetaMessage::TrackName(bytes)) => {
                    if track_name.is_none() {
                        let s = String::from_utf8_lossy(bytes).trim().to_string();
                        if !s.is_empty() {
                            track_name = Some(s);
                        }
                    }
                }
                TrackEventKind::Midi { channel, message } => {
                    let ch = (u8::from(channel) as usize).min(15);
                    match message {
                        MidiMessage::ProgramChange { program } => {
                            if first_prog[ch].is_none() {
                                first_prog[ch] = Some(u8::from(program) & 0x7F);
                            }
                        }
                        MidiMessage::NoteOn { key, vel } if u8::from(vel) > 0 => {
                            let k = i32::from(u8::from(key));
                            counts[ch] += 1;
                            min_notes[ch] = min_notes[ch].min(k);
                            max_notes[ch] = max_notes[ch].max(k);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        let active_channels: Vec<usize> = (0..16).filter(|&c| counts[c] > 0).collect();
        let multi_channel = active_channels.len() > 1;

        for ch in active_channels {
            let is_drum = ch == 9;
            let program = if is_drum {
                first_prog[ch].or(global_chan_prog[ch]).unwrap_or(0)
            } else {
                first_prog[ch].or(global_chan_prog[ch]).unwrap_or(24)
            };
            let min_n = min_notes[ch];
            let max_n = max_notes[ch];
            let suggested_kind = if is_drum {
                InstrumentKind::Drums6
            } else if (32..=39).contains(&program) || (max_n <= 58 && min_n < 40) {
                if min_n < 28 {
                    InstrumentKind::Bass5
                } else {
                    InstrumentKind::Bass4
                }
            } else if program == 105 {
                InstrumentKind::Banjo5
            } else if min_n < 34 && max_n > 58 {
                InstrumentKind::Guitar8
            } else if min_n < 40 && max_n > 58 {
                InstrumentKind::Guitar7
            } else {
                InstrumentKind::Guitar6
            };

            let base_name = track_name
                .clone()
                .unwrap_or_else(|| format!("MIDI Track {}", ti + 1));
            let name = if multi_channel {
                format!("{base_name} (Ch {})", ch + 1)
            } else {
                base_name
            };

            out.push(SmfTrackInfo {
                smf_track_idx: ti,
                midi_channel: ch as u8,
                name,
                program,
                is_drum,
                note_count: counts[ch],
                min_note: min_n.clamp(0, 127) as u8,
                max_note: max_n.clamp(0, 127) as u8,
                suggested_kind,
            });
        }
    }

    out
}

pub fn smf_ppq(smf: &Smf<'_>) -> Result<u32, String> {
    match smf.header.timing {
        Timing::Metrical(ticks_per_beat) => Ok(u32::from(u16::from(ticks_per_beat)).max(1)),
        Timing::Timecode(_, _) => Err(
            "SMPTE timecode MIDI files are not supported yet; export as metrical (PPQ) MIDI."
                .to_string(),
        ),
    }
}

fn collect_sorted_smf_tempo_events(smf: &Smf<'_>) -> Vec<(u32, u16)> {
    let mut raw: Vec<(u32, u8, usize, u16)> = Vec::new();
    for (ti, track) in smf.tracks.iter().enumerate() {
        let mut tick: u32 = 0;
        let prio: u8 = if ti == 0 { 1 } else { 0 };
        for (ei, ev) in track.iter().enumerate() {
            tick = tick.saturating_add(u32::from(ev.delta));
            if let TrackEventKind::Meta(MetaMessage::Tempo(mpqn)) = ev.kind {
                let bpm = ((60_000_000.0_f64 / (u32::from(mpqn).max(1) as f64)).round() as u16)
                    .clamp(30, 500);
                raw.push((tick, prio, ei, bpm));
            }
        }
    }
    raw.sort_by_key(|&(tick, prio, ei, _)| (tick, prio, ei));
    let mut deduped: Vec<(u32, u16)> = Vec::with_capacity(raw.len());
    for (tick, _, _, bpm) in raw {
        if let Some(last) = deduped.last_mut() {
            if last.0 == tick {
                last.1 = bpm;
                continue;
            }
        }
        deduped.push((tick, bpm));
    }
    deduped
}

pub fn smf_initial_tempo(smf: &Smf<'_>) -> u16 {
    let events = collect_sorted_smf_tempo_events(smf);
    if let Some(&(tick, bpm)) = events.first() {
        if tick == 0 {
            return bpm;
        }
        let ppq = match smf.header.timing {
            Timing::Metrical(t) => u32::from(u16::from(t)).max(1),
            Timing::Timecode(_, _) => 480,
        };
        let first_note_tick = smf
            .tracks
            .iter()
            .filter_map(|tr| {
                let mut t = 0u32;
                for ev in tr {
                    t = t.saturating_add(u32::from(ev.delta));
                    if matches!(
                        ev.kind,
                        TrackEventKind::Midi {
                            message: MidiMessage::NoteOn { vel, .. },
                            ..
                        } if u8::from(vel) > 0
                    ) {
                        return Some(t);
                    }
                }
                None
            })
            .min();
        if tick <= ppq && first_note_tick.is_none_or(|nt| tick <= nt) {
            return bpm;
        }
    }
    120
}

fn collect_time_signatures(smf: &Smf<'_>) -> Vec<TimeSigEvent> {
    let mut time_signatures = Vec::new();
    for track in &smf.tracks {
        let mut tick: u32 = 0;
        for ev in track {
            tick = tick.saturating_add(u32::from(ev.delta));
            if let TrackEventKind::Meta(MetaMessage::TimeSignature(num, denom_pow, _, _)) = ev.kind
            {
                let denominator = 1_u32
                    .checked_shl(u32::from(denom_pow))
                    .unwrap_or(4)
                    .max(1);
                time_signatures.push(TimeSigEvent {
                    tick,
                    numerator: u32::from(num).max(1),
                    denominator,
                });
            }
        }
    }
    time_signatures.sort_by_key(|ts| ts.tick);
    time_signatures
}

pub fn smf_required_plain_spaces_for_tracks(
    smf: &Smf<'_>,
    ppq: u32,
    selected: &[&SmfTrackInfo],
) -> usize {
    let filter_set: HashSet<(usize, u8)> = selected
        .iter()
        .map(|s| (s.smf_track_idx, s.midi_channel))
        .collect();
    let mut max_tick: u32 = 0;
    for (ti, track) in smf.tracks.iter().enumerate() {
        let mut tick: u32 = 0;
        for ev in track {
            tick = tick.saturating_add(u32::from(ev.delta));
            if let TrackEventKind::Midi {
                channel,
                message: MidiMessage::NoteOn { vel, .. },
            } = ev.kind
            {
                if u8::from(vel) > 0 {
                    let ch = u8::from(channel);
                    if filter_set.is_empty() || filter_set.contains(&(ti, ch)) {
                        max_tick = max_tick.max(tick);
                    }
                }
            }
        }
    }
    let approx_tbt_ticks = (max_tick as f64) * (TBT_TICKS_PER_BEAT / (ppq.max(1) as f64));
    ((approx_tbt_ticks / TBT_TICKS_PER_SPACE).round() as usize + 1).clamp(16, MAX_FLOW_BARS * 16)
}

/// Builds TabIt bar lines and total `plain_space_count` from MIDI TimeSignature meta events.
pub fn build_bar_lines_from_smf(
    smf: &Smf<'_>,
    ppq: u32,
    min_spaces: usize,
) -> (BTreeMap<usize, BarLine>, usize) {
    let time_sigs = collect_time_signatures(smf);
    let mut bar_lines = BTreeMap::new();
    bar_lines.insert(0, BarLine::default());

    let target_spaces = min_spaces.clamp(16, MAX_FLOW_BARS * 16);
    let mut cur_plain: usize = 0;
    let mut cur_tick: f64 = 0.0;
    let mut guard = 0usize;

    while cur_plain < target_spaces && guard < MAX_FLOW_BARS {
        guard += 1;
        let t_u32 = cur_tick.round().max(0.0) as u32;
        let ts = time_sigs
            .iter()
            .rev()
            .find(|x| x.tick <= t_u32)
            .cloned()
            .unwrap_or(TimeSigEvent {
                tick: 0,
                numerator: 4,
                denominator: 4,
            });
        let spaces_per_beat = 16.0 / (ts.denominator.max(1) as f64);
        let spaces_per_bar =
            ((ts.numerator.max(1) as f64) * spaces_per_beat).round().clamp(1.0, 64.0) as usize;
        let bar_ticks =
            (ppq.max(1) as f64) * 4.0 * (ts.numerator.max(1) as f64) / (ts.denominator.max(1) as f64);

        cur_plain += spaces_per_bar;
        cur_tick += bar_ticks;
        bar_lines.insert(cur_plain, BarLine::default());
    }

    (bar_lines, cur_plain.max(16))
}

fn push_dedup_fx(
    map: &mut BTreeMap<usize, Vec<TrackEffectChange>>,
    space_idx: usize,
    fx: TrackEffectChange,
) {
    let list = map.entry(space_idx).or_default();
    if let Some(existing) = list.iter_mut().find(|e| e.id == fx.id) {
        existing.value = fx.value;
    } else {
        list.push(fx);
    }
}

fn map_plain_to_space_idx(plain_pos: f64, space_plain_starts: &[f64]) -> usize {
    if space_plain_starts.is_empty() {
        return (plain_pos.round().max(0.0)) as usize;
    }
    let idx = space_plain_starts.partition_point(|&s| s <= plain_pos);
    if idx == 0 {
        0
    } else if idx >= space_plain_starts.len() {
        space_plain_starts.len() - 1
    } else {
        let prev = space_plain_starts[idx - 1];
        let next = space_plain_starts[idx];
        if (plain_pos - prev).abs() <= (next - plain_pos).abs() {
            idx - 1
        } else {
            idx
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_streams_fx(
    smf: &Smf<'_>,
    sources: &[(usize, u8)],
    ppq: u32,
    space_offset: usize,
    max_spaces_len: usize,
    max_plain_len: usize,
    space_plain_starts: Option<&[f64]>,
    include_tempo: bool,
    include_channel_fx: bool,
    initial_program: u8,
    keep_dont_ring: bool,
    skip_initial_tempo: Option<u16>,
    suppressed_pitch_bend_ticks: &HashSet<u32>,
) -> BTreeMap<usize, Vec<TrackEffectChange>> {
    let mut fx_map: BTreeMap<usize, Vec<TrackEffectChange>> = BTreeMap::new();
    let ticks_scale = TBT_TICKS_PER_BEAT / (ppq.max(1) as f64);
    let resolve_rel_sp = |tick: u32| -> Option<usize> {
        let plain_pos = (tick as f64 * ticks_scale) / TBT_TICKS_PER_SPACE;
        if plain_pos >= (max_plain_len as f64) - 1e-4 {
            return None;
        }
        let rel = match space_plain_starts {
            Some(starts) => map_plain_to_space_idx(plain_pos, starts),
            None => plain_pos.round().max(0.0) as usize,
        };
        let sp = space_offset + rel;
        (sp < max_spaces_len).then_some(sp)
    };

    if include_tempo {
        let mut last_tempo = skip_initial_tempo;
        for (tick, bpm) in collect_sorted_smf_tempo_events(smf) {
            if let Some(sp) = resolve_rel_sp(tick) {
                if last_tempo != Some(bpm) {
                    push_dedup_fx(
                        &mut fx_map,
                        sp,
                        TrackEffectChange {
                            id: track_fx::TEMPO,
                            value: bpm,
                        },
                    );
                    last_tempo = Some(bpm);
                }
            }
        }
    }

    if include_channel_fx {
        for &(smf_track_idx, midi_channel) in sources {
            if let Some(track) = smf.tracks.get(smf_track_idx) {
                let mut tick: u32 = 0;
                let mut first_prog_seen = false;
                for ev in track {
                    tick = tick.saturating_add(u32::from(ev.delta));
                    if let TrackEventKind::Midi { channel, message } = ev.kind {
                        if u8::from(channel) != midi_channel {
                            continue;
                        }
                        let Some(sp) = resolve_rel_sp(tick) else {
                            continue;
                        };
                        let rel_sp = sp - space_offset;
                        match message {
                            MidiMessage::ProgramChange { program } => {
                                let p = u8::from(program) & 0x7F;
                                if !first_prog_seen {
                                    first_prog_seen = true;
                                    if p == initial_program && rel_sp == 0 {
                                        continue;
                                    }
                                }
                                let value = u16::from(p) | if keep_dont_ring { 0x80 } else { 0 };
                                push_dedup_fx(
                                    &mut fx_map,
                                    sp,
                                    TrackEffectChange {
                                        id: track_fx::INSTRUMENT,
                                        value,
                                    },
                                );
                            }
                            MidiMessage::Controller { controller, value } => {
                                let cc = u8::from(controller);
                                let val = u16::from(u8::from(value) & 0x7F);
                                let id = match cc {
                                    7 => Some(track_fx::VOLUME),
                                    10 => Some(track_fx::PAN),
                                    1 => Some(track_fx::MODULATION),
                                    91 => Some(track_fx::REVERB),
                                    93 => Some(track_fx::CHORUS),
                                    _ => None,
                                };
                                if let Some(id) = id {
                                    push_dedup_fx(
                                        &mut fx_map,
                                        sp,
                                        TrackEffectChange { id, value: val },
                                    );
                                }
                            }
                            MidiMessage::PitchBend { bend } => {
                                if suppressed_pitch_bend_ticks.contains(&tick) {
                                    continue;
                                }
                                let raw = i32::from(u16::from(bend.0));
                                let cents =
                                    (((raw - 8192) * 2400) / 8192).clamp(-2400, 2400) as i16;
                                push_dedup_fx(
                                    &mut fx_map,
                                    sp,
                                    TrackEffectChange {
                                        id: track_fx::PITCH_BEND,
                                        value: cents as u16,
                                    },
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    fx_map
}

#[allow(clippy::too_many_arguments)]
pub fn extract_smf_track_fx(
    smf: &Smf<'_>,
    smf_track_idx: usize,
    midi_channel: u8,
    ppq: u32,
    space_offset: usize,
    max_spaces_len: usize,
    max_plain_len: usize,
    space_plain_starts: Option<&[f64]>,
    include_tempo: bool,
    include_channel_fx: bool,
    initial_program: u8,
    keep_dont_ring: bool,
    skip_initial_tempo: Option<u16>,
) -> BTreeMap<usize, Vec<TrackEffectChange>> {
    extract_streams_fx(
        smf,
        &[(smf_track_idx, midi_channel)],
        ppq,
        space_offset,
        max_spaces_len,
        max_plain_len,
        space_plain_starts,
        include_tempo,
        include_channel_fx,
        initial_program,
        keep_dont_ring,
        skip_initial_tempo,
        &HashSet::new(),
    )
}

#[derive(Clone, Copy, Debug)]
struct FretSolveMode {
    guitar_ergonomic: bool,
    ergonomic_stretch: bool,
    sustain_aware_strings: bool,
    time_weighted_shifts: bool,
    minimize_string_skips: bool,
}

impl Default for FretSolveMode {
    fn default() -> Self {
        Self {
            guitar_ergonomic: true,
            ergonomic_stretch: false,
            sustain_aware_strings: false,
            time_weighted_shifts: false,
            minimize_string_skips: false,
        }
    }
}

fn tuning_looks_fretted(tuning: &[TuningString], strict_max: i32) -> bool {
    if strict_max > 30 || tuning.len() < 2 {
        return false;
    }
    let mut prev = tuning[0].open_note;
    for s in tuning.iter().skip(1) {
        let gap = (s.open_note - prev).abs();
        if gap > 9 || s.open_note < prev - 14 {
            return false;
        }
        prev = s.open_note;
    }
    true
}

fn is_fretted_program(program: u8) -> bool {
    matches!(program, 24..=39 | 105)
}

#[derive(Debug, Clone)]
struct RichShapeCandidate {
    chosen: HashMap<usize, i32>,
    assigned: usize,
    fretted_center: Option<f64>,
    center: f64,
    shape_cost: f64,
}

fn shape_candidates_rich(
    notes: &[i32],
    tuning: &[TuningString],
    strict_max_fret: i32,
    hard_max_fret: i32,
    target_fret: i32,
    mode: FretSolveMode,
) -> Vec<RichShapeCandidate> {
    let mut ordered: Vec<i32> = notes.to_vec();
    ordered.sort_unstable();
    ordered.dedup();

    if ordered.len() > tuning.len() {
        let drop_count = ordered.len() - tuning.len();
        ordered.drain(..drop_count);
    }

    let mut pos_counts: HashMap<i32, usize> = HashMap::with_capacity(ordered.len());
    let mut options: Vec<Vec<FretPos>> = Vec::with_capacity(ordered.len());
    let note_count = ordered.len().max(1);
    let max_ls = tuning.len().saturating_sub(1).max(1) as f64;

    for (note_rank, &n) in ordered.iter().enumerate() {
        let mut p = positions_for(n, tuning, 0, hard_max_fret);
        let desired_ls = (note_rank as f64) * max_ls / (note_count.saturating_sub(1).max(1) as f64);
        p.sort_by(|a, b| {
            let a_over = if a.fret > strict_max_fret { 1 } else { 0 };
            let b_over = if b.fret > strict_max_fret { 1 } else { 0 };
            if mode.guitar_ergonomic {
                a_over
                    .cmp(&b_over)
                    .then_with(|| (a.fret - target_fret).abs().cmp(&(b.fret - target_fret).abs()))
                    .then_with(|| a.low_index.cmp(&b.low_index))
            } else {
                // Non-guitar / pitch-lane: prioritize fitting inside [0, strict_max_fret], then matching monotonic voice lane
                let da = ((a.low_index as f64) - desired_ls).abs();
                let db = ((b.low_index as f64) - desired_ls).abs();
                a_over
                    .cmp(&b_over)
                    .then_with(|| da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal))
                    .then_with(|| a.fret.cmp(&b.fret))
            }
        });
        pos_counts.insert(n, p.len());
        options.push(p);
    }

    let mut indices: Vec<usize> = (0..ordered.len()).collect();
    indices.sort_by(|&a, &b| {
        let ca = pos_counts[&ordered[a]];
        let cb = pos_counts[&ordered[b]];
        ca.cmp(&cb).then_with(|| ordered[a].cmp(&ordered[b]))
    });
    let ordered_opts: Vec<Vec<FretPos>> = indices.into_iter().map(|i| options[i].clone()).collect();

    let mut raw: Vec<HashMap<usize, i32>> = Vec::new();
    let mut max_assigned: usize = 0;
    let mut current: HashMap<usize, i32> = HashMap::new();

    fn backtrack(
        step: usize,
        ordered_opts: &[Vec<FretPos>],
        used_mask: u64,
        current: &mut HashMap<usize, i32>,
        max_assigned: &mut usize,
        raw: &mut Vec<HashMap<usize, i32>>,
    ) {
        if raw.len() >= 1200 {
            return;
        }
        if step == ordered_opts.len() {
            let assigned = current.len();
            if assigned < *max_assigned {
                return;
            }
            if assigned > *max_assigned {
                *max_assigned = assigned;
                raw.clear();
            }
            raw.push(current.clone());
            return;
        }
        if current.len() + (ordered_opts.len() - step) < *max_assigned {
            return;
        }

        for p in &ordered_opts[step] {
            if p.low_index < 64 && (used_mask & (1_u64 << p.low_index)) != 0 {
                continue;
            }
            let next_mask = if p.low_index < 64 {
                used_mask | (1_u64 << p.low_index)
            } else {
                used_mask
            };
            current.insert(p.low_index, p.fret);
            backtrack(step + 1, ordered_opts, next_mask, current, max_assigned, raw);
            current.remove(&p.low_index);
        }

        backtrack(step + 1, ordered_opts, used_mask, current, max_assigned, raw);
    }

    backtrack(
        0,
        &ordered_opts,
        0,
        &mut current,
        &mut max_assigned,
        &mut raw,
    );

    let total_notes = ordered_opts.len();
    let mut scored: Vec<RichShapeCandidate> = raw
        .into_iter()
        .map(|chosen| {
            let mut string_pitches: Vec<(usize, i32)> = chosen
                .iter()
                .map(|(&ls, &fret)| {
                    let open = tuning.get(ls).map_or(0, |t| t.open_note);
                    (ls, open + fret)
                })
                .collect();
            string_pitches.sort_by_key(|&(ls, _)| ls);

            let frets: Vec<i32> = chosen.values().copied().collect();
            let fretted: Vec<i32> = frets.iter().copied().filter(|&f| f > 0).collect();

            let (span, fretted_center) = if !fretted.is_empty() {
                let lo = *fretted.iter().min().unwrap_or(&0);
                let hi = *fretted.iter().max().unwrap_or(&0);
                let sum: i32 = fretted.iter().sum();
                ((hi - lo) as f64, Some(sum as f64 / fretted.len() as f64))
            } else {
                (0.0, None)
            };
            let center = fretted_center.unwrap_or(0.0);

            let hi_all = frets.iter().copied().max().unwrap_or(0);
            let assigned = chosen.len();
            let missing = total_notes.saturating_sub(assigned) as f64;
            let over_limit_cnt = frets.iter().filter(|&&f| f > strict_max_fret).count() as f64;
            let over_limit_excess: f64 = frets
                .iter()
                .filter(|&&f| f > strict_max_fret)
                .map(|&f| (f - strict_max_fret) as f64)
                .sum();

            let shape_cost = if mode.guitar_ergonomic {
                let target_pen: f64 = frets
                    .iter()
                    .map(|&f| ((f - target_fret).abs() as f64) * 0.25)
                    .sum();
                let mut stretch_pen = span * 8.0;
                if mode.ergonomic_stretch && !fretted.is_empty() {
                    let lo = *fretted.iter().min().unwrap_or(&1);
                    // Low frets (1..4) are wider physically; high frets (12+) are narrow.
                    let pos_scale = 1.25 - (center.clamp(0.0, 15.0) / 25.0);
                    let comfort_max = if lo >= 10 { 6.0 } else if lo >= 5 { 5.0 } else { 4.0 };
                    stretch_pen = span * (8.0 * pos_scale);
                    if span > comfort_max {
                        stretch_pen += (span - comfort_max).powf(1.6) * 45.0;
                    }
                    // 4-finger / barre feasibility check
                    if fretted.len() > 4 {
                        let non_barre_above_lo = fretted.iter().filter(|&&f| f > lo).count();
                        // Even with an index barre across `lo`, remaining fingers <= 3
                        if non_barre_above_lo > 3 {
                            stretch_pen += ((non_barre_above_lo - 3) as f64) * 280.0;
                        } else {
                            // Verify barre is physically feasible (lower muted/unplayed gaps shouldn't jump below lowest barre string, minor penalty)
                            stretch_pen += 12.0;
                        }
                    }
                }
                // Mild preference against pitch inversion between adjacent strings on chords
                let mut inversion_pen = 0.0f64;
                for w in string_pitches.windows(2) {
                    if w[1].1 < w[0].1 {
                        inversion_pen += 18.0;
                    }
                }
                missing * 1_000_000.0
                    + over_limit_cnt * 20_000.0
                    + over_limit_excess * 200.0
                    + stretch_pen
                    + inversion_pen
                    + ((hi_all - target_fret).abs() as f64) * 2.0
                    + target_pen
            } else {
                // Non-guitar / Raw MIDI voice-lane priority:
                // 1) Never drop notes if avoidable, 2) Keep frets clean & low, 3) Monotonic low-to-high string ordering
                let mut inversion_pen = 0.0f64;
                for w in string_pitches.windows(2) {
                    if w[1].1 < w[0].1 {
                        inversion_pen += 120.0;
                    }
                }
                let lane_pen: f64 = chosen
                    .iter()
                    .map(|(&ls, &f)| {
                        let high_fret_pen = if f > 24 {
                            200.0 + (f - 24) as f64 * 12.0
                        } else {
                            (f as f64) * 0.6
                        };
                        let _ = ls;
                        high_fret_pen
                    })
                    .sum();
                missing * 1_000_000.0
                    + over_limit_cnt * 25_000.0
                    + over_limit_excess * 250.0
                    + inversion_pen
                    + lane_pen
            };

            RichShapeCandidate {
                chosen,
                assigned,
                fretted_center,
                center,
                shape_cost,
            }
        })
        .collect();

    scored.sort_by(|a, b| {
        a.shape_cost
            .partial_cmp(&b.shape_cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    scored.truncate(MAX_SHAPE_CANDIDATES);
    if scored.is_empty() {
        scored.push(RichShapeCandidate {
            chosen: HashMap::new(),
            assigned: 0,
            fretted_center: None,
            center: 0.0,
            shape_cost: 0.0,
        });
    }
    scored
}

fn arrange_sequence_v2(
    groups: &[&[i32]],
    group_ticks: Option<&[u32]>,
    group_item_ends: Option<&[Vec<(i32, u32, bool)>]>,
    tuning: &[TuningString],
    strict_max_fret: i32,
    hard_max_fret: i32,
    target_fret: i32,
    ppq: u32,
    mode: FretSolveMode,
) -> Vec<ShapeCandidate> {
    if groups.is_empty() {
        return Vec::new();
    }

    let candidates: Vec<Vec<RichShapeCandidate>> = groups
        .iter()
        .map(|notes| {
            shape_candidates_rich(notes, tuning, strict_max_fret, hard_max_fret, target_fret, mode)
        })
        .collect();

    let n = candidates.len();
    let mut costs: Vec<Vec<f64>> = Vec::with_capacity(n);
    let mut eff_centers: Vec<Vec<f64>> = Vec::with_capacity(n);
    let mut parents: Vec<Vec<isize>> = Vec::with_capacity(n);

    costs.push(candidates[0].iter().map(|c| c.shape_cost).collect());
    eff_centers.push(
        candidates[0]
            .iter()
            .map(|c| c.fretted_center.unwrap_or(target_fret as f64))
            .collect(),
    );
    parents.push(vec![-1; candidates[0].len()]);

    let ppq_f = ppq.max(1) as f64;
    let choke_grace = (ppq.max(1) / 16).max(1);

    for i in 1..n {
        let prev_cands = &candidates[i - 1];
        let cur_cands = &candidates[i];
        let prev_costs = &costs[i - 1];
        let prev_eff_centers = &eff_centers[i - 1];

        let delta_beats = match group_ticks {
            Some(ticks) => ((ticks[i].saturating_sub(ticks[i - 1])) as f64 / ppq_f).clamp(0.125, 4.0),
            None => 0.5,
        };
        let speed_weight = if mode.time_weighted_shifts {
            1.0 / delta_beats.sqrt()
        } else {
            1.0
        };

        // Precompute notes from prev group that are still ringing past current tick
        let cur_tick = group_ticks.map_or(0, |t| t[i]);
        let prev_ringing_notes: Vec<i32> = if mode.guitar_ergonomic && mode.sustain_aware_strings {
            group_item_ends
                .and_then(|all| all.get(i - 1))
                .map(|vec| {
                    vec.iter()
                        .filter(|&&(_, end_t, closed)| {
                            closed && end_t > cur_tick.saturating_add(choke_grace)
                        })
                        .map(|&(pitch, _, _)| pitch)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut cur_costs = Vec::with_capacity(cur_cands.len());
        let mut cur_eff = Vec::with_capacity(cur_cands.len());
        let mut cur_parents = Vec::with_capacity(cur_cands.len());

        for cur in cur_cands {
            let mut best_val = f64::INFINITY;
            let mut best_parent: isize = 0;
            let mut best_eff = cur.fretted_center.unwrap_or(0.0);

            for (k, prev) in prev_cands.iter().enumerate() {
                let prev_center = if mode.time_weighted_shifts {
                    prev_eff_centers[k]
                } else {
                    prev.center
                };
                let cur_eff_c = if mode.time_weighted_shifts {
                    cur.fretted_center.unwrap_or(prev_center)
                } else {
                    cur.center
                };

                let mut transition_cost = if mode.guitar_ergonomic {
                    let shift = if mode.time_weighted_shifts {
                        if cur.fretted_center.is_none() || prev.fretted_center.is_none() && k == 0 && i == 1 {
                            0.0
                        } else {
                            (cur_eff_c - prev_center).abs() * 4.5 * speed_weight
                        }
                    } else {
                        (cur.center - prev.center).abs() * 4.0
                    };

                    // String-choking penalty if current group reuses a string whose previous note is still ringing
                    let mut choke_pen = 0.0f64;
                    if mode.sustain_aware_strings && !prev_ringing_notes.is_empty() {
                        for &cur_ls in cur.chosen.keys() {
                            if let Some(&prev_fret) = prev.chosen.get(&cur_ls) {
                                let prev_pitch = tuning.get(cur_ls).map_or(0, |t| t.open_note) + prev_fret;
                                if prev_ringing_notes.contains(&prev_pitch) {
                                    // Allow unisons/re-articulation of same pitch less harshly than choking a different pitch
                                    let same_pitch = cur.chosen.get(&cur_ls).is_some_and(|&cf| {
                                        tuning.get(cur_ls).map_or(0, |t| t.open_note) + cf == prev_pitch
                                    });
                                    choke_pen += if same_pitch { 40.0 } else { 320.0 };
                                }
                            }
                        }
                    }

                    // Scalar continuity: discourage large string skips in single-note runs
                    let mut skip_pen = 0.0f64;
                    if mode.minimize_string_skips && prev.chosen.len() == 1 && cur.chosen.len() == 1 {
                        if let (Some(&s1), Some(&s2)) =
                            (prev.chosen.keys().next(), cur.chosen.keys().next())
                        {
                            let ls_gap = s1.abs_diff(s2);
                            if ls_gap >= 2 {
                                skip_pen = ((ls_gap - 1) as f64) * 16.0;
                            }
                        }
                    }

                    shift + choke_pen + skip_pen
                } else {
                    // Raw MIDI voice-lane continuity: keep identical pitches on the same string when free
                    let mut continuity = 0.0f64;
                    for (&ls, &f) in &cur.chosen {
                        if let Some(&pf) = prev.chosen.get(&ls) {
                            if pf == f {
                                continuity -= 3.0;
                            }
                        }
                    }
                    let diff = (cur.center - prev.center).abs() * 0.8;
                    diff + continuity
                };

                if transition_cost < -20.0 {
                    transition_cost = -20.0;
                }

                let val = prev_costs[k] + transition_cost + cur.shape_cost;
                if val < best_val {
                    best_val = val;
                    best_parent = k as isize;
                    best_eff = cur_eff_c;
                }
            }
            cur_costs.push(best_val);
            cur_eff.push(best_eff);
            cur_parents.push(best_parent);
        }

        costs.push(cur_costs);
        eff_centers.push(cur_eff);
        parents.push(cur_parents);
    }

    let mut result = vec![
        ShapeCandidate {
            chosen: HashMap::new(),
            assigned: 0,
            center: 0.0,
            shape_cost: 0.0,
        };
        groups.len()
    ];

    let last_costs = &costs[costs.len() - 1];
    let mut idx = 0_usize;
    for (i, &val) in last_costs.iter().enumerate() {
        if val < last_costs[idx] {
            idx = i;
        }
    }

    for i in (0..groups.len()).rev() {
        let rc = &candidates[i][idx];
        result[i] = ShapeCandidate {
            chosen: rc.chosen.clone(),
            assigned: rc.assigned,
            center: rc.center,
            shape_cost: rc.shape_cost,
        };
        let p = parents[i][idx];
        idx = if p >= 0 { p as usize } else { 0 };
    }

    result
}

fn shape_candidates_flexible(
    notes: &[i32],
    tuning: &[TuningString],
    strict_max_fret: i32,
    hard_max_fret: i32,
    target_fret: i32,
) -> Vec<ShapeCandidate> {
    let mode = FretSolveMode {
        guitar_ergonomic: tuning_looks_fretted(tuning, strict_max_fret),
        ergonomic_stretch: false,
        sustain_aware_strings: false,
        time_weighted_shifts: false,
        minimize_string_skips: false,
    };
    shape_candidates_rich(notes, tuning, strict_max_fret, hard_max_fret, target_fret, mode)
        .into_iter()
        .map(|rc| ShapeCandidate {
            chosen: rc.chosen,
            assigned: rc.assigned,
            center: rc.center,
            shape_cost: rc.shape_cost,
        })
        .collect()
}

fn arrange_playable_sequence_flexible(
    groups: &[&[i32]],
    tuning: &[TuningString],
    strict_max_fret: i32,
    hard_max_fret: i32,
    target_fret: i32,
) -> Vec<ShapeCandidate> {
    let mode = FretSolveMode {
        guitar_ergonomic: tuning_looks_fretted(tuning, strict_max_fret),
        ergonomic_stretch: true,
        sustain_aware_strings: false,
        time_weighted_shifts: true,
        minimize_string_skips: true,
    };
    arrange_sequence_v2(
        groups,
        None,
        None,
        tuning,
        strict_max_fret,
        hard_max_fret,
        target_fret,
        480,
        mode,
    )
}

fn tuning_strings_for_track(track: &Track) -> Vec<TuningString> {
    let n = (track.string_count as usize).clamp(1, MAX_TBT_STRINGS);
    (0..n)
        .map(|s| TuningString {
            low_index: s,
            open_note: i32::from(track.open_string_midi(s)) + i32::from(track.transpose_half_steps),
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
struct NoteSpan {
    start_tick: u32,
    end_tick: u32,
    closed: bool,
    note: i32,
    vel: u8,
}

#[derive(Clone, Copy, Debug)]
struct GroupNoteItem {
    note: i32,
    end_tick: u32,
    closed: bool,
    is_muted: bool,
    is_soft: bool,
}

struct RichNoteGroup {
    tick: u32,
    items: Vec<GroupNoteItem>,
    strum_stroke: Option<u16>,
}

struct PlacedAttack {
    sp: usize,
    ls: usize,
    start_tick: u32,
    end_tick: u32,
    fret: i32,
    is_muted: bool,
    is_soft: bool,
}

fn extract_streams_note_spans_ex(
    smf: &Smf<'_>,
    sources: &[(usize, u8)],
    apply_sustain_pedal: bool,
) -> Vec<NoteSpan> {
    let mut spans = Vec::new();

    for &(smf_track_idx, midi_channel) in sources {
        let mut active: [Vec<(u32, u8)>; 128] = std::array::from_fn(|_| Vec::new());
        let mut pedaled: [Vec<(u32, u8)>; 128] = std::array::from_fn(|_| Vec::new());
        let mut sustain_down = false;

        if let Some(track) = smf.tracks.get(smf_track_idx) {
            let mut tick: u32 = 0;
            for ev in track {
                tick = tick.saturating_add(u32::from(ev.delta));
                if let TrackEventKind::Midi { channel, message } = ev.kind {
                    if u8::from(channel) != midi_channel {
                        continue;
                    }
                    match message {
                        MidiMessage::Controller { controller, value } => {
                            if apply_sustain_pedal && u8::from(controller) == 64 {
                                let now_down = u8::from(value) >= 64;
                                if sustain_down && !now_down {
                                    for (k, held_q) in pedaled.iter_mut().enumerate() {
                                        for (st, orig_v) in held_q.drain(..) {
                                            spans.push(NoteSpan {
                                                start_tick: st,
                                                end_tick: tick.max(st),
                                                closed: true,
                                                note: k as i32,
                                                vel: orig_v,
                                            });
                                        }
                                    }
                                }
                                sustain_down = now_down;
                            }
                        }
                        MidiMessage::NoteOn { key, vel } => {
                            let k = usize::from(u8::from(key).min(127));
                            let v = u8::from(vel);
                            if v > 0 {
                                if apply_sustain_pedal && !pedaled[k].is_empty() {
                                    for (st, orig_v) in pedaled[k].drain(..) {
                                        spans.push(NoteSpan {
                                            start_tick: st,
                                            end_tick: tick.max(st),
                                            closed: true,
                                            note: k as i32,
                                            vel: orig_v,
                                        });
                                    }
                                }
                                active[k].push((tick, v));
                            } else if !active[k].is_empty() {
                                let (st, orig_v) = active[k].remove(0);
                                if apply_sustain_pedal && sustain_down {
                                    pedaled[k].push((st, orig_v));
                                } else {
                                    spans.push(NoteSpan {
                                        start_tick: st,
                                        end_tick: tick.max(st),
                                        closed: true,
                                        note: k as i32,
                                        vel: orig_v,
                                    });
                                }
                            }
                        }
                        MidiMessage::NoteOff { key, .. } => {
                            let k = usize::from(u8::from(key).min(127));
                            if !active[k].is_empty() {
                                let (st, orig_v) = active[k].remove(0);
                                if apply_sustain_pedal && sustain_down {
                                    pedaled[k].push((st, orig_v));
                                } else {
                                    spans.push(NoteSpan {
                                        start_tick: st,
                                        end_tick: tick.max(st),
                                        closed: true,
                                        note: k as i32,
                                        vel: orig_v,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        for (k, held_q) in pedaled.into_iter().enumerate() {
            for (st, orig_v) in held_q {
                spans.push(NoteSpan {
                    start_tick: st,
                    end_tick: st,
                    closed: false,
                    note: k as i32,
                    vel: orig_v,
                });
            }
        }
        for (k, queue) in active.into_iter().enumerate() {
            for (st, orig_v) in queue {
                spans.push(NoteSpan {
                    start_tick: st,
                    end_tick: st,
                    closed: false,
                    note: k as i32,
                    vel: orig_v,
                });
            }
        }
    }

    spans.sort_by(|a, b| a.start_tick.cmp(&b.start_tick).then_with(|| a.note.cmp(&b.note)));
    spans
}

fn extract_track_note_spans(
    smf: &Smf<'_>,
    smf_track_idx: usize,
    midi_channel: u8,
) -> Vec<NoteSpan> {
    extract_streams_note_spans_ex(smf, &[(smf_track_idx, midi_channel)], false)
}

fn extract_pitch_bend_curves(
    smf: &Smf<'_>,
    sources: &[(usize, u8)],
) -> Vec<(u32, i16)> {
    let mut events = Vec::new();
    for &(smf_track_idx, midi_channel) in sources {
        if let Some(track) = smf.tracks.get(smf_track_idx) {
            let mut tick = 0u32;
            for ev in track {
                tick = tick.saturating_add(u32::from(ev.delta));
                if let TrackEventKind::Midi { channel, message: MidiMessage::PitchBend { bend } } = ev.kind {
                    if u8::from(channel) == midi_channel {
                        let raw = i32::from(u16::from(bend.0));
                        let cents = (((raw - 8192) * 2400) / 8192).clamp(-2400, 2400) as i16;
                        events.push((tick, cents));
                    }
                }
            }
        }
    }
    events.sort_by_key(|&(t, _)| t);
    events
}

pub fn detect_non_ringing_track(smf: &Smf<'_>, info: &SmfTrackInfo, ppq: u32) -> bool {
    if info.is_drum {
        return false;
    }
    let spans = extract_track_note_spans(smf, info.smf_track_idx, info.midi_channel);
    let closed_count = spans.iter().filter(|s| s.closed).count();
    if closed_count < 4 || closed_count * 2 < spans.len() {
        return false;
    }

    let grace = (ppq.max(1) / 12).max(1);
    let mut i = 0usize;
    let mut has_prev_group = false;
    let mut transitions = 0usize;
    let mut overlaps = 0usize;
    let mut running_max_end: u32 = 0;

    while i < spans.len() {
        if !spans[i].closed {
            i += 1;
            continue;
        }
        let cur_tick = spans[i].start_tick;
        if has_prev_group {
            transitions += 1;
            if running_max_end > cur_tick.saturating_add(grace) {
                overlaps += 1;
            }
        }
        let mut group_max_end = spans[i].end_tick;
        let mut j = i + 1;
        while j < spans.len() && spans[j].start_tick == cur_tick {
            if spans[j].closed {
                group_max_end = group_max_end.max(spans[j].end_tick);
            }
            j += 1;
        }
        running_max_end = running_max_end.max(group_max_end);
        has_prev_group = true;
        i = j;
    }

    transitions >= 3 && (overlaps as f64) <= (transitions as f64) * 0.10
}

fn spans_have_low_polyphony(spans: &[NoteSpan], min_n: u8, max_n: u8, str_count: usize) -> bool {
    if spans.len() < 2 || str_count < 3 {
        return false;
    }
    let lo = i32::from(min_n).clamp(0, 127);
    let hi = i32::from(max_n).clamp(lo, 127);
    let high_open = (hi - 18).max(lo + ((str_count as i32) - 1) * 4).min(127);
    let denom = (str_count - 1).max(1) as i32;
    let s1_open = (lo + (((high_open - lo) + denom / 2) / denom)).clamp(0, 127);
    if s1_open <= lo {
        return false;
    }
    let mut i = 0usize;
    while i < spans.len() {
        let tick = spans[i].start_tick;
        let mut low_count = 0usize;
        let mut prev_note = i32::MIN;
        while i < spans.len() && spans[i].start_tick == tick {
            if spans[i].note < s1_open && spans[i].note != prev_note {
                low_count += 1;
                prev_note = spans[i].note;
            }
            i += 1;
        }
        if low_count >= 2 {
            return true;
        }
    }
    false
}

fn configure_free_form_track(
    tr: &mut Track,
    min_note: u8,
    max_note: u8,
    is_plucked: bool,
    use_8_strings: bool,
    double_low_string: bool,
) {
    if use_8_strings {
        tr.instrument_kind = InstrumentKind::Guitar8;
        tr.string_count = 8;
    } else {
        tr.instrument_kind = InstrumentKind::Guitar7;
        tr.string_count = 7;
    }
    let str_count = tr.string_count as usize;
    let min_n = i32::from(min_note).clamp(0, 127);
    let max_n = i32::from(max_note).clamp(min_n, 127);
    let span = max_n - min_n;

    let std_guitar_span = if use_8_strings { 58 } else { 53 };
    let wide_non_guitar = !is_plucked || span > std_guitar_span;

    tr.highest_note = if wide_non_guitar { 99 } else { 24 };
    tr.tuning = [0; 8];

    if wide_non_guitar {
        // Monotonic overlapping ranges across 7 or 8 strings + highest_note=99 for max MIDI retention
        let low_open = min_n.clamp(0, 108);
        let spread_strings = if double_low_string && str_count >= 3 {
            str_count - 1
        } else {
            str_count
        };
        let high_open = (max_n - 18)
            .max(low_open + ((spread_strings as i32) - 1) * 4)
            .min(127);
        let denom = (spread_strings - 1).max(1) as i32;
        for s in 0..str_count {
            let step_idx = if double_low_string && str_count >= 3 {
                s.saturating_sub(1) as i32
            } else {
                s as i32
            };
            let open_p = (low_open + (((high_open - low_open) * step_idx + denom / 2) / denom))
                .clamp(0, 127);
            let base = i32::from(OPEN_STRING_TO_MIDI_NOTE[s]);
            tr.tuning[s] = (open_p - base).clamp(-128, 127) as i8;
        }
    } else {
        let low_open = (max_n - std_guitar_span).max(0).min(min_n).clamp(0, 98);
        const REL8: [i32; 8] = [0, 5, 10, 15, 20, 24, 29, 34];
        for s in 0..str_count {
            let open_p = (low_open + REL8[s]).clamp(0, 127);
            let base = i32::from(OPEN_STRING_TO_MIDI_NOTE[s]);
            tr.tuning[s] = (open_p - base).clamp(-128, 127) as i8;
        }
    }
}

fn suggest_octave_shift_for_fretted(
    spans: &[NoteSpan],
    std_track: &Track,
) -> i32 {
    let str_count = (std_track.string_count as usize).clamp(1, MAX_TBT_STRINGS);
    let mut min_open = i32::MAX;
    let mut max_open = i32::MIN;
    for s in 0..str_count {
        let o = i32::from(std_track.open_string_midi(s))
            + i32::from(std_track.transpose_half_steps);
        min_open = min_open.min(o);
        max_open = max_open.max(o);
    }
    let hi = max_open + i32::from(std_track.highest_note).clamp(1, 24);
    let eval_oob = |shift: i32| -> usize {
        spans
            .iter()
            .filter(|sp| {
                let n = sp.note + shift;
                n < min_open || n > hi
            })
            .count()
    };
    let oob_0 = eval_oob(0);
    if oob_0 == 0 {
        return 0;
    }
    let mut best_shift = 0;
    let mut best_oob = oob_0;
    for cand in [-12, 12, -24, 24] {
        let oob = eval_oob(cand);
        if oob < best_oob && oob * 3 <= oob_0 {
            best_oob = oob;
            best_shift = cand;
        }
    }
    best_shift
}

fn track_fits_pitch_bounds(info: &SmfTrackInfo, tr: &Track, shift: i32) -> bool {
    let str_count = (tr.string_count as usize).clamp(1, MAX_TBT_STRINGS);
    let mut min_open = i32::MAX;
    let mut max_open = i32::MIN;
    for s in 0..str_count {
        let o = i32::from(tr.open_string_midi(s)) + i32::from(tr.transpose_half_steps);
        min_open = min_open.min(o);
        max_open = max_open.max(o);
    }
    let highest = i32::from(tr.highest_note).clamp(1, 24);
    let min_n = i32::from(info.min_note) + shift;
    let max_n = i32::from(info.max_note) + shift;
    min_n >= min_open && max_n <= max_open + highest
}

fn should_use_free_form(
    info: &SmfTrackInfo,
    std_track: &Track,
    mode: MidiImportTuningMode,
    octave_shift: i32,
) -> bool {
    if std_track.is_drum {
        return false;
    }
    match mode {
        MidiImportTuningMode::Standard => false,
        MidiImportTuningMode::AlwaysFreeForm => true,
        MidiImportTuningMode::Smart => {
            if !is_fretted_program(info.program) {
                return true;
            }
            !track_fits_pitch_bounds(info, std_track, octave_shift)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn try_best_user_tuning_for_track(
    smf: &Smf<'_>,
    info: &SmfTrackInfo,
    ppq: u32,
    base_track: &Track,
    plain_space_count: usize,
    import_fx: bool,
    include_tempo_in_fx: bool,
    skip_initial_tempo: Option<u16>,
    settings: &MidiImportSettings,
    allow_drops: bool,
) -> (Option<(Track, TrackImportOutput)>, usize) {
    let mut tested_count = 0usize;
    let mut best: Option<((usize, usize, u8, usize, usize, u8, String), Track, TrackImportOutput)> =
        None;

    for preset in &settings.user_tunings {
        if preset.instrument_kind.is_drum() {
            continue;
        }
        tested_count += 1;

        let mut cand_tr = Track::new(preset.instrument_kind, plain_space_count, base_track.uid);
        cand_tr.tuning = preset.offsets;
        cand_tr.clean_program = base_track.clean_program;
        cand_tr.muted_program = base_track.muted_program;
        cand_tr.dont_let_ring = base_track.dont_let_ring;
        cand_tr.highest_note = 24;

        let out = convert_smf_track_into_spaces(
            smf,
            info,
            ppq,
            &cand_tr,
            plain_space_count,
            import_fx,
            include_tempo_in_fx,
            skip_initial_tempo,
            settings,
        );
        let overflow_count: usize = out.overflow_groups.iter().map(|g| g.items.len()).sum();
        let total_drops = out.discarded_count + overflow_count;
        if !allow_drops && total_drops > 0 {
            continue;
        }

        let str_lim = (cand_tr.string_count as usize).clamp(1, MAX_TBT_STRINGS);
        let mut max_fret = 0usize;
        let mut sum_fret = 0usize;
        for sp in &out.spaces {
            for &n in &sp.notes[..str_lim] {
                if n >= 0x80 {
                    let f = usize::from(n - 0x80);
                    max_fret = max_fret.max(f);
                    sum_fret += f;
                }
            }
        }

        let score = (
            total_drops,
            out.out_of_bounds_count,
            u8::from(preset.instrument_kind != info.suggested_kind),
            max_fret,
            sum_fret,
            u8::from(!preset.is_default),
            preset.name.clone(),
        );
        let replace = match &best {
            None => true,
            Some((best_score, _, _)) => score < *best_score,
        };
        if replace {
            best = Some((score, cand_tr, out));
        }
    }

    (best.map(|(_, tr, out)| (tr, out)), tested_count)
}

/// Builds a default new `Track` configuration for an imported MIDI track
/// honoring `tuning_mode`, `user_tuning_mode`, `freeform_8strings`, `octave_shift`, and `detect_non_ringing`.
pub fn configure_auto_new_track(
    smf: &Smf<'_>,
    info: &SmfTrackInfo,
    settings: &MidiImportSettings,
) -> Track {
    let kind = if info.is_drum {
        InstrumentKind::Drums6
    } else {
        info.suggested_kind
    };
    let mut tr = Track::new(kind, 16, 0);
    tr.clean_program = info.program & 0x7F;
    tr.muted_program = tr.clean_program;
    if tr.is_drum {
        tr.string_count = if settings.freeform_8strings { 8 } else { 7 };
        tr.highest_note = 99;
        tr.display_midi_notes = true;
        tr.midi_channel_cfg = 9;
        return tr;
    }

    if let Ok(ppq) = smf_ppq(smf) {
        if settings.detect_non_ringing && detect_non_ringing_track(smf, info, ppq) {
            tr.dont_let_ring = true;
        }
        let oct_shift = if settings.octave_shift
            && is_fretted_program(info.program)
            && !matches!(settings.tuning_mode, MidiImportTuningMode::AlwaysFreeForm)
        {
            let spans = extract_track_note_spans(smf, info.smf_track_idx, info.midi_channel);
            suggest_octave_shift_for_fretted(&spans, &tr)
        } else {
            0
        };
        let wants_free_form = should_use_free_form(info, &tr, settings.tuning_mode, oct_shift);
        let require_custom = settings.user_tuning_mode == MidiImportUserTuningMode::RequireBestFit;
        let prefer_custom = settings.user_tuning_mode == MidiImportUserTuningMode::PreferZeroDrop;

        let should_try_custom = !settings.user_tunings.is_empty()
            && ((require_custom && (wants_free_form || !track_fits_pitch_bounds(info, &tr, oct_shift)))
                || (prefer_custom && wants_free_form));

        if should_try_custom {
            let min_spaces = smf_required_plain_spaces_for_tracks(smf, ppq, &[info]);
            let (_, plain_len) = build_bar_lines_from_smf(smf, ppq, min_spaces);
            let (best, _) = try_best_user_tuning_for_track(
                smf,
                info,
                ppq,
                &tr,
                plain_len,
                false,
                false,
                None,
                settings,
                require_custom,
            );
            if let Some((win_tr, _)) = best {
                return win_tr;
            }
        }
        if wants_free_form {
            let spans = extract_track_note_spans(smf, info.smf_track_idx, info.midi_channel);
            let low_poly = spans_have_low_polyphony(
                &spans,
                info.min_note,
                info.max_note,
                if settings.freeform_8strings { 8 } else { 7 },
            );
            configure_free_form_track(
                &mut tr,
                info.min_note,
                info.max_note,
                is_fretted_program(info.program),
                settings.freeform_8strings,
                low_poly,
            );
        }
    }
    tr
}

fn fits_normal_grid(notes: &[f64], w_start: usize, w_len: usize) -> bool {
    let mut used = vec![false; w_len];
    for &p in notes {
        let idx_f = p - (w_start as f64);
        let idx = idx_f.round() as isize;
        if idx < 0 || idx >= w_len as isize {
            return false;
        }
        if (idx_f - (idx as f64)).abs() > 0.16 {
            return false;
        }
        if used[idx as usize] {
            return false;
        }
        used[idx as usize] = true;
    }
    true
}

fn eval_grid_cost(notes: &[f64], w_start: usize, den: u8, num: u8, is_normal: bool) -> Option<f64> {
    if notes.is_empty() {
        return Some(if is_normal { 0.0 } else { 100.0 });
    }
    let step = (den as f64) / (num as f64);
    let max_err = match (den, num) {
        (1, 1) => 0.18,
        (4, 3) => 0.12,
        (4, 5) => 0.08,
        (4, 6) => 0.09,
        (4, 7) => 0.07,
        (2, 3) => 0.10,
        (1, 2) | (1, 3) | (1, 4) => 0.10,
        (6, 4) | (6, 8) | (6, 9) => 0.10,
        _ => 0.09,
    };
    let mut counts = vec![0usize; num as usize];
    let mut err_sum = 0.0f64;
    let mut off_grid = 0usize;

    for &p in notes {
        let rel = p - (w_start as f64);
        let slot_i = (rel / step).round() as isize;
        if slot_i < 0 || slot_i >= num as isize {
            return None;
        }
        let slot = slot_i as usize;
        let target = (w_start as f64) + (slot as f64) * step;
        let err = (p - target).abs();
        if err > max_err {
            return None;
        }
        counts[slot] += 1;
        err_sum += err * err;
        if (target - target.round()).abs() > 0.15 {
            off_grid += 1;
        }
    }

    let collisions: usize = counts.iter().map(|&c| c.saturating_sub(1)).sum();
    if !is_normal && off_grid == 0 && collisions == 0 {
        return None;
    }
    let bias = if is_normal {
        0.0
    } else if (den == 2 && num == 3) || (den == 4 && num == 3) || (den == 1 && num == 2) {
        0.04
    } else if den == 4 && num == 6 {
        0.06
    } else {
        0.09
    };
    Some(err_sum + (collisions as f64) * 5.0 + bias)
}

fn try_fit_atr_window(
    notes: &[f64],
    w_start: usize,
    den: u8,
    num: u8,
    max_err: f64,
    min_notes: usize,
    min_off_grid: usize,
) -> bool {
    if notes.len() < min_notes || notes.len() > num as usize {
        return false;
    }
    let step = (den as f64) / (num as f64);
    let mut used = vec![false; num as usize];
    let mut off_grid = 0usize;
    for &p in notes {
        let rel = p - (w_start as f64);
        let slot_i = (rel / step).round() as isize;
        if slot_i < 0 || slot_i >= num as isize {
            return false;
        }
        let slot = slot_i as usize;
        let target = (w_start as f64) + (slot as f64) * step;
        if (p - target).abs() > max_err {
            return false;
        }
        if used[slot] {
            return false;
        }
        used[slot] = true;
        if (target - target.round()).abs() > 0.15 {
            off_grid += 1;
        }
    }
    off_grid >= min_off_grid
}

fn window_notes<'a>(sorted_plains: &'a [f64], w_start: usize, w_end: usize) -> &'a [f64] {
    let lo = (w_start as f64) - 0.08;
    let hi = (w_end as f64) - 0.08;
    let i0 = sorted_plains.partition_point(|&p| p < lo);
    let i1 = sorted_plains.partition_point(|&p| p < hi);
    if i0 < i1 {
        &sorted_plains[i0..i1]
    } else {
        &[]
    }
}

fn estimate_global_phase_spaces(note_plains: &[f64]) -> f64 {
    if note_plains.len() < 8 {
        return 0.0;
    }
    let mut residuals: Vec<f64> = Vec::new();
    for &p in note_plains.iter().take(256) {
        let res = p - p.round();
        residuals.push(res);
    }
    residuals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let med = residuals[residuals.len() / 2];
    if med.abs() < 0.04 || med.abs() > 0.25 {
        return 0.0;
    }
    let mean_before: f64 = residuals.iter().map(|r| r.abs()).sum::<f64>() / residuals.len() as f64;
    let mean_after: f64 =
        residuals.iter().map(|r| (r - med).abs()).sum::<f64>() / residuals.len() as f64;
    if mean_after <= mean_before * 0.65 && mean_after < 0.06 {
        med
    } else {
        0.0
    }
}

fn detect_spaces_with_atrs_ex(
    groups: &[RichNoteGroup],
    bar_lines: &BTreeMap<usize, BarLine>,
    plain_len: usize,
    ticks_scale: f64,
    smart_rhythm_dp: bool,
    collision_split: bool,
) -> (Vec<TrackSpace>, Vec<f64>, f64) {
    let raw_plains: Vec<f64> = groups
        .iter()
        .filter_map(|g| {
            let p = ((g.tick as f64) * ticks_scale) / TBT_TICKS_PER_SPACE;
            (p < (plain_len as f64)).then_some(p)
        })
        .collect();
    let phase_spaces = if smart_rhythm_dp {
        estimate_global_phase_spaces(&raw_plains)
    } else {
        0.0
    };

    let mut note_plains: Vec<f64> = Vec::with_capacity(groups.len());
    for g in groups {
        let p = ((((g.tick as f64) * ticks_scale) / TBT_TICKS_PER_SPACE) - phase_spaces).max(0.0);
        if p < (plain_len as f64) {
            if let Some(&last) = note_plains.last() {
                if (p - last).abs() < 1e-3 {
                    continue;
                }
            }
            note_plains.push(p);
        }
    }

    let mut boundaries: Vec<usize> = bar_lines
        .keys()
        .copied()
        .filter(|&b| b <= plain_len)
        .collect();
    if boundaries.first().copied() != Some(0) {
        boundaries.insert(0, 0);
    }
    if boundaries.last().copied() != Some(plain_len) {
        boundaries.push(plain_len);
    }

    let mut spaces = Vec::with_capacity(plain_len + 64);
    let mut plain_starts = Vec::with_capacity(plain_len + 64);
    let mut cur_plain_f = 0.0f64;

    for pair in boundaries.windows(2) {
        let b_start = pair[0];
        let b_end = pair[1];
        if b_end <= b_start {
            continue;
        }
        let bar_len = b_end - b_start;

        if smart_rhythm_dp && bar_len <= 64 {
            // Bar-level DP over plain offsets 0..=bar_len
            let mut dp = vec![f64::INFINITY; bar_len + 1];
            let mut choice: Vec<Option<(usize, u8, u8)>> = vec![None; bar_len + 1];
            dp[0] = 0.0;

            for pos in 0..bar_len {
                if !dp[pos].is_finite() {
                    continue;
                }
                let abs_p = b_start + pos;

                // Normal single space (always available)
                {
                    let wn = window_notes(&note_plains, abs_p, abs_p + 1);
                    let mut coll_cnt = 0usize;
                    if wn.len() > 1 {
                        coll_cnt = wn.len() - 1;
                    }
                    let c = if let Some(ok_c) = eval_grid_cost(wn, abs_p, 1, 1, true) {
                        ok_c
                    } else {
                        let err: f64 = wn.iter().map(|&x| (x - (abs_p as f64)).abs().powi(2)).sum();
                        err + (coll_cnt as f64) * 5.0
                    };
                    if dp[pos] + c < dp[pos + 1] {
                        dp[pos + 1] = dp[pos] + c;
                        choice[pos + 1] = Some((1, 1, 1));
                    }
                }

                // Sub-space ATR split on 1 plain space (32nds / 16th-triplets / 64ths)
                {
                    let wn = window_notes(&note_plains, abs_p, abs_p + 1);
                    if !wn.is_empty() && !fits_normal_grid(wn, abs_p, 1) {
                        for num in [2u8, 3u8, 4u8] {
                            if num > 2 && !collision_split {
                                continue;
                            }
                            if let Some(c) = eval_grid_cost(wn, abs_p, 1, num, false) {
                                if dp[pos] + c < dp[pos + 1] {
                                    dp[pos + 1] = dp[pos] + c;
                                    choice[pos + 1] = Some((1, 1, num));
                                }
                            }
                        }
                    }
                }

                // Half-beat (2 spaces): 2:3 16th triplets
                if pos % 2 == 0 && pos + 2 <= bar_len {
                    let wn = window_notes(&note_plains, abs_p, abs_p + 2);
                    if !wn.is_empty() && !fits_normal_grid(wn, abs_p, 2) {
                        if let Some(c) = eval_grid_cost(wn, abs_p, 2, 3, false) {
                            if dp[pos] + c < dp[pos + 2] {
                                dp[pos + 2] = dp[pos] + c;
                                choice[pos + 2] = Some((2, 2, 3));
                            }
                        }
                    }
                }

                // Quarter-beat (4 spaces): 4:3, 4:5, 4:6 sextuplets, 4:7
                if pos % 4 == 0 && pos + 4 <= bar_len {
                    let wn = window_notes(&note_plains, abs_p, abs_p + 4);
                    if !wn.is_empty() && !fits_normal_grid(wn, abs_p, 4) {
                        for num in [3u8, 6u8, 5u8, 7u8] {
                            if let Some(c) = eval_grid_cost(wn, abs_p, 4, num, false) {
                                if dp[pos] + c < dp[pos + 4] {
                                    dp[pos + 4] = dp[pos] + c;
                                    choice[pos + 4] = Some((4, 4, num));
                                }
                            }
                        }
                    }
                }

                // Compound dotted-quarter beat (6 spaces in 6/8, 9/8, 12/8 bars): 6:4 duplets, 6:8 quadruplets
                if bar_len % 6 == 0 && pos % 6 == 0 && pos + 6 <= bar_len {
                    let wn = window_notes(&note_plains, abs_p, abs_p + 6);
                    if !wn.is_empty() && !fits_normal_grid(wn, abs_p, 6) {
                        for num in [4u8, 8u8] {
                            if let Some(c) = eval_grid_cost(wn, abs_p, 6, num, false) {
                                if dp[pos] + c < dp[pos + 6] {
                                    dp[pos + 6] = dp[pos] + c;
                                    choice[pos + 6] = Some((6, 6, num));
                                }
                            }
                        }
                    }
                }
            }

            let mut segs: Vec<(u8, u8)> = Vec::new();
            let mut cur = bar_len;
            while cur > 0 {
                if let Some((step, den, num)) = choice[cur] {
                    segs.push((den, num));
                    cur -= step;
                } else {
                    segs.push((1, 1));
                    cur -= 1;
                }
            }
            segs.reverse();
            for (den, num) in segs {
                if den == 1 && num == 1 {
                    spaces.push(TrackSpace::default());
                    plain_starts.push(cur_plain_f);
                    cur_plain_f += 1.0;
                } else {
                    let ratio = AtrRatio { den, num };
                    let factor = ratio.factor();
                    for _ in 0..num {
                        let mut sp = TrackSpace::default();
                        sp.atr = Some(ratio);
                        spaces.push(sp);
                        plain_starts.push(cur_plain_f);
                        cur_plain_f += factor;
                    }
                }
            }
        } else {
            let mut p = b_start;
            while p < b_end {
                if (p - b_start) % 4 == 0 && p + 4 <= b_end {
                    let wn = window_notes(&note_plains, p, p + 4);
                    if !wn.is_empty() && !fits_normal_grid(wn, p, 4) {
                        let chosen = if try_fit_atr_window(wn, p, 4, 3, 0.11, 2, 1) {
                            Some((4u8, 3u8))
                        } else if try_fit_atr_window(wn, p, 4, 6, 0.09, 4, 2) {
                            Some((4u8, 6u8))
                        } else if try_fit_atr_window(wn, p, 4, 5, 0.08, 4, 3) {
                            Some((4u8, 5u8))
                        } else if try_fit_atr_window(wn, p, 4, 7, 0.07, 5, 4) {
                            Some((4u8, 7u8))
                        } else {
                            None
                        };
                        if let Some((den, num)) = chosen {
                            let ratio = AtrRatio { den, num };
                            let factor = ratio.factor();
                            for _ in 0..num {
                                let mut sp = TrackSpace::default();
                                sp.atr = Some(ratio);
                                spaces.push(sp);
                                plain_starts.push(cur_plain_f);
                                cur_plain_f += factor;
                            }
                            p += 4;
                            continue;
                        }
                    }
                }

                if (p - b_start) % 2 == 0 && p + 2 <= b_end {
                    let wn = window_notes(&note_plains, p, p + 2);
                    if !wn.is_empty()
                        && !fits_normal_grid(wn, p, 2)
                        && try_fit_atr_window(wn, p, 2, 3, 0.09, 2, 1)
                    {
                        let ratio = AtrRatio { den: 2, num: 3 };
                        let factor = ratio.factor();
                        for _ in 0..3 {
                            let mut sp = TrackSpace::default();
                            sp.atr = Some(ratio);
                            spaces.push(sp);
                            plain_starts.push(cur_plain_f);
                            cur_plain_f += factor;
                        }
                        p += 2;
                        continue;
                    }
                }

                let wn = window_notes(&note_plains, p, p + 1);
                if !wn.is_empty()
                    && !fits_normal_grid(wn, p, 1)
                    && try_fit_atr_window(wn, p, 1, 2, 0.09, 1, 1)
                {
                    let ratio = AtrRatio { den: 1, num: 2 };
                    let factor = ratio.factor();
                    for _ in 0..2 {
                        let mut sp = TrackSpace::default();
                        sp.atr = Some(ratio);
                        spaces.push(sp);
                        plain_starts.push(cur_plain_f);
                        cur_plain_f += factor;
                    }
                    p += 1;
                    continue;
                }

                spaces.push(TrackSpace::default());
                plain_starts.push(cur_plain_f);
                cur_plain_f += 1.0;
                p += 1;
            }
        }
    }

    if spaces.is_empty() {
        spaces.push(TrackSpace::default());
        plain_starts.push(0.0);
    }

    (spaces, plain_starts, phase_spaces)
}

fn build_rich_groups_from_spans(
    spans: Vec<NoteSpan>,
    ppq_safe: u32,
    is_drum: bool,
    guitar_context: bool,
    settings: &MidiImportSettings,
    octave_shift: i32,
) -> Vec<RichNoteGroup> {
    let normal_vel: u8 = if (settings.detect_muted_strings || settings.soft_velocity) && !is_drum {
        let mut vels: Vec<u8> = spans
            .iter()
            .filter(|s| s.closed && s.end_tick.saturating_sub(s.start_tick) * 6 > ppq_safe)
            .map(|s| s.vel)
            .collect();
        if vels.is_empty() {
            vels = spans.iter().map(|s| s.vel).collect();
        }
        if vels.is_empty() {
            96
        } else {
            vels.sort_unstable();
            vels[(vels.len() * 3) / 4].max(1)
        }
    } else {
        96
    };

    let cluster_tol: u32 = if !settings.cluster_strums || is_drum {
        0
    } else if guitar_context {
        (ppq_safe / 14).max(1)
    } else {
        (ppq_safe / 24).max(1)
    };

    let mut raw_clusters: Vec<(u32, Vec<(u32, GroupNoteItem)>)> = Vec::new();
    for s in spans {
        let dur = s.end_tick.saturating_sub(s.start_tick);
        let is_muted = settings.detect_muted_strings
            && !is_drum
            && guitar_context
            && s.closed
            && (dur.saturating_mul(8) <= ppq_safe
                || (dur.saturating_mul(5) <= ppq_safe
                    && u16::from(s.vel) * 100 <= u16::from(normal_vel) * 70
                    && s.vel < normal_vel));
        let is_soft = settings.soft_velocity
            && !is_drum
            && !is_muted
            && u16::from(s.vel) * 100 <= u16::from(normal_vel) * 72
            && s.vel <= 78;

        let shifted_note = (s.note + octave_shift).clamp(0, 127);
        let item = GroupNoteItem {
            note: shifted_note,
            end_tick: s.end_tick,
            closed: s.closed,
            is_muted,
            is_soft,
        };

        let merge_into_last = match raw_clusters.last() {
            Some((anchor_tick, entries)) => {
                if s.start_tick == *anchor_tick {
                    true
                } else if cluster_tol > 0 && s.start_tick.saturating_sub(*anchor_tick) <= cluster_tol {
                    // Do NOT merge rapid repeated notes of the exact same pitch (e.g. 32nd tremolo picking)
                    !entries.iter().any(|(_, ex)| ex.note == item.note)
                } else {
                    false
                }
            }
            None => false,
        };

        if merge_into_last {
            if let Some((_, entries)) = raw_clusters.last_mut() {
                if let Some((_, ex)) = entries.iter_mut().find(|(_, i)| i.note == item.note) {
                    if ex.is_muted && !item.is_muted {
                        *ex = item;
                    } else if !ex.closed && item.closed {
                        ex.end_tick = item.end_tick;
                        ex.closed = true;
                    }
                } else {
                    entries.push((s.start_tick, item));
                }
            }
        } else {
            raw_clusters.push((s.start_tick, vec![(s.start_tick, item)]));
        }
        if raw_clusters.len() >= HARD_MAX_EVENTS {
            break;
        }
    }

    let mut groups = Vec::with_capacity(raw_clusters.len());
    for (anchor_tick, entries) in raw_clusters {
        let mut strum_stroke = None;
        if guitar_context && settings.infer_strums && entries.len() >= 3 {
            let min_onset = entries.iter().map(|&(t, _)| t).min().unwrap_or(anchor_tick);
            let max_onset = entries.iter().map(|&(t, _)| t).max().unwrap_or(anchor_tick);
            if max_onset > min_onset {
                if let (Some(low_entry), Some(high_entry)) = (
                    entries.iter().min_by_key(|(_, it)| it.note),
                    entries.iter().max_by_key(|(_, it)| it.note),
                ) {
                    if low_entry.0 < high_entry.0 {
                        strum_stroke = Some(track_fx::STROKE_DOWN);
                    } else if high_entry.0 < low_entry.0 {
                        strum_stroke = Some(track_fx::STROKE_UP);
                    }
                }
            }
        }
        let items: Vec<GroupNoteItem> = entries.into_iter().map(|(_, it)| it).collect();
        groups.push(RichNoteGroup {
            tick: anchor_tick,
            items,
            strum_stroke,
        });
    }
    groups
}

/// Converts pre-grouped MIDI events into `TrackSpace`s & `TrackEffectChange`s.
#[allow(clippy::too_many_arguments)]
fn convert_groups_into_spaces(
    smf: &Smf<'_>,
    sources: &[(usize, u8)],
    display_name: &str,
    program: u8,
    ppq_safe: u32,
    groups: &[RichNoteGroup],
    target_track: &Track,
    spaces_len: usize,
    import_fx: bool,
    include_tempo_in_fx: bool,
    skip_initial_tempo: Option<u16>,
    settings: &MidiImportSettings,
) -> TrackImportOutput {
    let plain_len = spaces_len.max(1);
    let ticks_scale = TBT_TICKS_PER_BEAT / (ppq_safe as f64);
    let (mut spaces, space_plain_starts, phase_spaces) = if settings.detect_atrs {
        let (bar_lines, _) = build_bar_lines_from_smf(smf, ppq_safe, plain_len);
        detect_spaces_with_atrs_ex(
            groups,
            &bar_lines,
            plain_len,
            ticks_scale,
            settings.smart_rhythm_dp,
            settings.collision_fallback,
        )
    } else {
        let s = vec![TrackSpace::default(); plain_len];
        let p: Vec<f64> = (0..plain_len).map(|i| i as f64).collect();
        (s, p, 0.0)
    };
    let len = spaces.len();
    let mut status = ConversionStatus::Success;
    let mut out_of_bounds_count = 0usize;
    let mut discarded_count = 0usize;
    let mut details = Vec::new();
    let mut overflow_groups = Vec::new();
    let mut suppressed_pb_ticks: HashSet<u32> = HashSet::new();

    let str_count = (target_track.string_count as usize).clamp(1, MAX_TBT_STRINGS);
    let strict_max = i32::from(target_track.highest_note).clamp(1, 99);
    let tuning = tuning_strings_for_track(target_track);
    let guitar_context =
        !target_track.is_drum && tuning_looks_fretted(&tuning, strict_max) && is_fretted_program(program);

    let tick_to_plain = |tick: u32| -> f64 {
        ((((tick as f64) * ticks_scale) / TBT_TICKS_PER_SPACE) - phase_spaces).max(0.0)
    };

    let mut strum_fx: Vec<(usize, u16)> = Vec::new();

    if target_track.is_drum {
        for g in groups {
            let plain_pos = tick_to_plain(g.tick);
            let sp_raw = map_plain_to_space_idx(plain_pos, &space_plain_starts);
            let mut sp = sp_raw.min(len - 1);
            if spaces[sp].notes.iter().any(|&v| v != 0)
                && sp + 1 < len
                && spaces[sp + 1].notes.iter().all(|&v| v == 0)
            {
                sp += 1;
            }
            let mut keys: Vec<(i32, bool)> = g.items.iter().map(|it| (it.note, it.is_soft)).collect();
            keys.sort_unstable_by_key(|&(k, _)| k);
            keys.dedup_by_key(|x| x.0);
            for (k, _is_soft) in keys {
                let mut placed = false;
                for s in 0..str_count {
                    if spaces[sp].notes[s] == 0 {
                        let val = k - tuning[s].open_note;
                        if (0..=99).contains(&val) {
                            if val > strict_max {
                                status.escalate(ConversionStatus::OutOfFretBounds);
                                out_of_bounds_count += 1;
                            }
                            spaces[sp].notes[s] = 0x80 | (val as u8);
                            placed = true;
                            break;
                        }
                    }
                }
                if !placed {
                    status.escalate(ConversionStatus::PartialDiscarded);
                    discarded_count += 1;
                }
            }
        }
    } else {
        let note_vecs: Vec<Vec<i32>> = groups
            .iter()
            .map(|g| g.items.iter().map(|it| it.note).collect())
            .collect();
        let group_slices: Vec<&[i32]> = note_vecs.iter().map(|v| v.as_slice()).collect();
        let group_ticks: Vec<u32> = groups.iter().map(|g| g.tick).collect();
        let group_ends: Vec<Vec<(i32, u32, bool)>> = groups
            .iter()
            .map(|g| g.items.iter().map(|it| (it.note, it.end_tick, it.closed)).collect())
            .collect();

        let solve_mode = FretSolveMode {
            guitar_ergonomic: guitar_context,
            ergonomic_stretch: guitar_context && settings.ergonomic_stretch,
            sustain_aware_strings: guitar_context && settings.sustain_aware_strings,
            time_weighted_shifts: guitar_context && settings.time_weighted_shifts,
            minimize_string_skips: guitar_context && settings.minimize_string_skips,
        };
        let placements = arrange_sequence_v2(
            &group_slices,
            Some(&group_ticks),
            Some(&group_ends),
            &tuning,
            strict_max,
            99,
            0,
            ppq_safe,
            solve_mode,
        );

        let mut placed_attacks: Vec<PlacedAttack> = Vec::new();

        for (gi, g) in groups.iter().enumerate() {
            let plain_pos = tick_to_plain(g.tick);
            let sp_raw = map_plain_to_space_idx(plain_pos, &space_plain_starts);
            let mut sp = sp_raw.min(len - 1);
            if spaces[sp].notes.iter().any(|&v| v != 0)
                && sp + 1 < len
                && spaces[sp + 1].notes.iter().all(|&v| v == 0)
            {
                sp += 1;
            }

            if let Some(stroke_id) = g.strum_stroke {
                strum_fx.push((sp, stroke_id));
            }

            let cand = &placements[gi];
            let mut used_items = vec![false; g.items.len()];
            let mut overflow_items: Vec<OverflowNoteItem> = Vec::new();

            for (&ls, &fret) in &cand.chosen {
                if ls < str_count && (0..=99).contains(&fret) {
                    let sounding = tuning[ls].open_note + fret;
                    let matched_idx = g
                        .items
                        .iter()
                        .enumerate()
                        .find(|(idx, it)| !used_items[*idx] && it.note == sounding)
                        .map(|(idx, _)| idx);
                    let item = matched_idx.map(|idx| {
                        used_items[idx] = true;
                        g.items[idx]
                    });
                    let is_muted = item.is_some_and(|it| it.is_muted);
                    let is_soft = item.is_some_and(|it| it.is_soft);

                    // Primary target: planned string at `sp`, or fallback to another free string/space
                    let mut chosen_spot: Option<(usize, usize, i32)> = if spaces[sp].notes[ls] == 0 {
                        Some((sp, ls, fret))
                    } else if settings.collision_fallback {
                        let mut found = None;
                        if let Some(alt_ls) = (0..str_count).find(|&s| {
                            spaces[sp].notes[s] == 0
                                && (0..=99).contains(&(sounding - tuning[s].open_note))
                        }) {
                            found = Some((sp, alt_ls, sounding - tuning[alt_ls].open_note));
                        } else if sp + 1 < len {
                            if spaces[sp + 1].notes[ls] == 0 {
                                found = Some((sp + 1, ls, fret));
                            } else if let Some(alt_ls) = (0..str_count).find(|&s| {
                                spaces[sp + 1].notes[s] == 0
                                    && (0..=99).contains(&(sounding - tuning[s].open_note))
                            }) {
                                found = Some((sp + 1, alt_ls, sounding - tuning[alt_ls].open_note));
                            }
                        }
                        found
                    } else if sp + 1 < len && spaces[sp + 1].notes[ls] == 0 {
                        Some((sp + 1, ls, fret))
                    } else {
                        None
                    };

                    if let Some((actual_sp, actual_ls, actual_fret)) = chosen_spot.take() {
                        if is_muted {
                            spaces[actual_sp].notes[actual_ls] = MUTED_STRING;
                        } else {
                            if actual_fret > strict_max {
                                status.escalate(ConversionStatus::OutOfFretBounds);
                                out_of_bounds_count += 1;
                            }
                            spaces[actual_sp].notes[actual_ls] = 0x80 | (actual_fret as u8);
                            if is_soft && spaces[actual_sp].effects[actual_ls] == 0 {
                                spaces[actual_sp].effects[actual_ls] = 0x28;
                            }
                            if let Some(it) = item {
                                placed_attacks.push(PlacedAttack {
                                    sp: actual_sp,
                                    ls: actual_ls,
                                    start_tick: g.tick,
                                    end_tick: it.end_tick,
                                    fret: actual_fret,
                                    is_muted,
                                    is_soft,
                                });
                            }
                        }
                    } else if let Some(it) = item {
                        if settings.split_and_consolidate {
                            overflow_items.push(OverflowNoteItem {
                                note: it.note,
                                end_tick: it.end_tick,
                                closed: it.closed,
                                is_soft: it.is_soft,
                            });
                        } else {
                            status.escalate(ConversionStatus::PartialDiscarded);
                            discarded_count += 1;
                        }
                    }
                }
            }

            // Rescue any notes left unplaced by DP (e.g. chords wider than unique frets or saturated polyphony)
            for (idx, it) in g.items.iter().enumerate() {
                if used_items[idx] {
                    continue;
                }
                if it.is_muted {
                    if let Some(free_ls) = (0..str_count).find(|&s| spaces[sp].notes[s] == 0) {
                        spaces[sp].notes[free_ls] = MUTED_STRING;
                        continue;
                    }
                } else if settings.collision_fallback {
                    if let Some((best_ls, best_fret)) = (0..str_count)
                        .filter_map(|s| {
                            if spaces[sp].notes[s] == 0 {
                                let f = it.note - tuning[s].open_note;
                                if (0..=99).contains(&f) {
                                    return Some((s, f));
                                }
                            }
                            None
                        })
                        .min_by_key(|&(_, f)| (f > strict_max, f))
                    {
                        if best_fret > strict_max {
                            status.escalate(ConversionStatus::OutOfFretBounds);
                            out_of_bounds_count += 1;
                        }
                        spaces[sp].notes[best_ls] = 0x80 | (best_fret as u8);
                        if it.is_soft && spaces[sp].effects[best_ls] == 0 {
                            spaces[sp].effects[best_ls] = 0x28;
                        }
                        placed_attacks.push(PlacedAttack {
                            sp,
                            ls: best_ls,
                            start_tick: g.tick,
                            end_tick: it.end_tick,
                            fret: best_fret,
                            is_muted: false,
                            is_soft: it.is_soft,
                        });
                        continue;
                    }
                }

                if settings.split_and_consolidate {
                    overflow_items.push(OverflowNoteItem {
                        note: it.note,
                        end_tick: it.end_tick,
                        closed: it.closed,
                        is_soft: it.is_soft,
                    });
                } else {
                    status.escalate(ConversionStatus::PartialDiscarded);
                    discarded_count += 1;
                }
            }

            if !overflow_items.is_empty() {
                overflow_groups.push(OverflowNoteGroup {
                    tick: g.tick,
                    items: overflow_items,
                });
            }
        }

        // Guitar articulations: Bends / Vibrato from PitchBend, and H/P/Slides from legato overlap
        if guitar_context && settings.infer_guitar_articulations && !placed_attacks.is_empty() {
            let pb_events = extract_pitch_bend_curves(smf, sources);
            if !pb_events.is_empty() {
                for att in &placed_attacks {
                    if att.is_muted || !att.end_tick.gt(&att.start_tick) {
                        continue;
                    }
                    let i0 = pb_events.partition_point(|&(t, _)| t < att.start_tick);
                    let i1 = pb_events.partition_point(|&(t, _)| t <= att.end_tick);
                    if i1 > i0 {
                        let slice = &pb_events[i0..i1];
                        let max_c = slice.iter().map(|&(_, c)| c).max().unwrap_or(0);
                        let min_c = slice.iter().map(|&(_, c)| c).min().unwrap_or(0);
                        // Vibrato: bidirectional oscillation >= +-35 cents with >= 3 samples
                        if slice.len() >= 3 && max_c >= 35 && min_c <= -35 && max_c < 180 {
                            if spaces[att.sp].effects[att.ls] == 0 {
                                spaces[att.sp].effects[att.ls] = 0x7E; // '~' Vibrato
                            }
                            for &(t, _) in slice {
                                suppressed_pb_ticks.insert(t);
                            }
                        } else if max_c >= 85 {
                            if spaces[att.sp].effects[att.ls] == 0 {
                                spaces[att.sp].effects[att.ls] = 0x62; // 'b' Bend
                            }
                            for &(t, _) in slice {
                                suppressed_pb_ticks.insert(t);
                            }
                        }
                    }
                }
            }

            // Consecutive same-string legato Hammer-On / Pull-Off / Slides
            let mut by_string: Vec<Vec<&PlacedAttack>> = vec![Vec::new(); str_count];
            for att in &placed_attacks {
                if !att.is_muted && att.ls < str_count {
                    by_string[att.ls].push(att);
                }
            }
            let legato_grace = (ppq_safe / 12).max(1);
            let max_legato_gap_ticks = ppq_safe.saturating_mul(2);
            for str_list in by_string.iter_mut() {
                str_list.sort_by_key(|a| a.sp);
                for w in str_list.windows(2) {
                    let prev = w[0];
                    let cur = w[1];
                    if cur.sp <= prev.sp || cur.start_tick <= prev.start_tick {
                        continue;
                    }
                    let df = cur.fret - prev.fret;
                    if df == 0 {
                        continue;
                    }
                    let dt = cur.start_tick.saturating_sub(prev.start_tick);
                    if dt > max_legato_gap_ticks {
                        continue;
                    }
                    let legato_touch = prev.end_tick.saturating_add(legato_grace) >= cur.start_tick;
                    if !legato_touch {
                        continue;
                    }
                    if spaces[prev.sp].effects[prev.ls] != 0 {
                        continue;
                    }
                    if df >= 3 {
                        spaces[prev.sp].effects[prev.ls] = 0x2F; // '/' Slide Up
                    } else if df <= -3 {
                        spaces[prev.sp].effects[prev.ls] = 0x5C; // '\' Slide Down
                    } else if (1..=2).contains(&df) {
                        spaces[prev.sp].effects[prev.ls] = 0x68; // 'h' Hammer On
                    } else if (-2..=-1).contains(&df) {
                        spaces[prev.sp].effects[prev.ls] = 0x70; // 'p' Pull Off
                    }
                }
            }
        }

        // Duration-matching stop (`*`) placement after all attacks & muted hits have landed.
        if settings.place_stops && !placed_attacks.is_empty() {
            let mut per_str_events: Vec<Vec<usize>> = vec![Vec::new(); str_count];
            let mut all_events: Vec<usize> = Vec::new();
            for (sp_idx, sp_data) in spaces.iter().enumerate() {
                let mut any = false;
                for ls in 0..str_count {
                    if sp_data.notes[ls] != 0 {
                        per_str_events[ls].push(sp_idx);
                        any = true;
                    }
                }
                if any {
                    all_events.push(sp_idx);
                }
            }

            for att in placed_attacks {
                if att.end_tick <= att.start_tick {
                    continue;
                }
                let off_plain = tick_to_plain(att.end_tick);
                if off_plain >= (plain_len as f64) - 1e-4 {
                    continue;
                }
                let raw_off = map_plain_to_space_idx(off_plain, &space_plain_starts);
                let sp_off = raw_off.max(att.sp + 1);
                if sp_off >= len {
                    continue;
                }

                let str_evs = &per_str_events[att.ls];
                let pos = str_evs.partition_point(|&s| s <= att.sp);
                if let Some(&next_sp) = str_evs.get(pos) {
                    if sp_off >= next_sp {
                        continue;
                    }
                    if let Some(gap) = settings.skip_stop_within_spaces {
                        if next_sp - sp_off <= gap {
                            continue;
                        }
                    }
                }

                if target_track.dont_let_ring {
                    let any_pos = all_events.partition_point(|&s| s <= att.sp);
                    if let Some(&next_any_sp) = all_events.get(any_pos) {
                        if sp_off >= next_any_sp {
                            continue;
                        }
                        if let Some(gap) = settings.skip_stop_within_spaces {
                            if next_any_sp - sp_off <= gap {
                                continue;
                            }
                        }
                    }
                }

                if spaces[sp_off].notes[att.ls] == 0 {
                    spaces[sp_off].notes[att.ls] = STOPPED_STRING;
                }
            }
        }
    }

    if out_of_bounds_count > 0 {
        details.push(format!(
            "{} ({}): {} note(s) exceeded track highest fret ({}), so fret bounds were relaxed up to 99.",
            display_name,
            target_track.instrument_kind.label(),
            out_of_bounds_count,
            strict_max
        ));
    }
    if discarded_count > 0 && overflow_groups.is_empty() {
        details.push(format!(
            "{} ({}): {} note(s) could not be mapped cleanly and had to be discarded.",
            display_name,
            target_track.instrument_kind.label(),
            discarded_count
        ));
    }

    let keep_dont_ring = settings.detect_non_ringing && target_track.dont_let_ring;
    let mut track_effects = extract_streams_fx(
        smf,
        sources,
        ppq_safe,
        0,
        len,
        plain_len,
        Some(&space_plain_starts),
        include_tempo_in_fx,
        import_fx,
        target_track.clean_program,
        keep_dont_ring,
        skip_initial_tempo,
        &suppressed_pb_ticks,
    );
    for (sp, stroke_id) in strum_fx {
        push_dedup_fx(
            &mut track_effects,
            sp,
            TrackEffectChange {
                id: stroke_id,
                value: 0,
            },
        );
    }

    TrackImportOutput {
        status,
        spaces,
        track_effects,
        out_of_bounds_count,
        discarded_count,
        details,
        overflow_groups,
    }
}

/// Converts one MIDI `(smf_track_idx, midi_channel)` stream into Rabit `TrackSpace`s
/// matching `target_track`'s exact string count, tuning, transpose, and `is_drum` mode.
#[allow(clippy::too_many_arguments)]
pub fn convert_smf_track_into_spaces(
    smf: &Smf<'_>,
    info: &SmfTrackInfo,
    ppq: u32,
    target_track: &Track,
    spaces_len: usize,
    import_fx: bool,
    include_tempo_in_fx: bool,
    skip_initial_tempo: Option<u16>,
    settings: &MidiImportSettings,
) -> TrackImportOutput {
    let ppq_safe = ppq.max(1);
    let sources = [(info.smf_track_idx, info.midi_channel)];
    let spans = extract_streams_note_spans_ex(smf, &sources, settings.sustain_pedal);
    let str_count = (target_track.string_count as usize).clamp(1, MAX_TBT_STRINGS);
    let strict_max = i32::from(target_track.highest_note).clamp(1, 99);
    let tuning = tuning_strings_for_track(target_track);
    let guitar_context =
        !target_track.is_drum && tuning_looks_fretted(&tuning, strict_max) && is_fretted_program(info.program);

    let octave_shift = if settings.octave_shift
        && guitar_context
        && matches!(settings.tuning_mode, MidiImportTuningMode::Smart | MidiImportTuningMode::Standard)
    {
        suggest_octave_shift_for_fretted(&spans, target_track)
    } else {
        0
    };

    let _ = str_count;
    let groups = build_rich_groups_from_spans(
        spans,
        ppq_safe,
        target_track.is_drum,
        guitar_context,
        settings,
        octave_shift,
    );

    convert_groups_into_spaces(
        smf,
        &sources,
        &info.name,
        info.program,
        ppq_safe,
        &groups,
        target_track,
        spaces_len,
        import_fx,
        include_tempo_in_fx,
        skip_initial_tempo,
        settings,
    )
}

#[derive(Clone)]
struct ConsolidatedTrackStream {
    primary: SmfTrackInfo,
    sources: Vec<(usize, u8)>,
    merged_names: Vec<String>,
}

fn consolidate_streams_to_limit(infos: Vec<SmfTrackInfo>, limit: usize) -> (Vec<ConsolidatedTrackStream>, usize) {
    let mut buckets: Vec<ConsolidatedTrackStream> = infos
        .into_iter()
        .map(|info| {
            let src = (info.smf_track_idx, info.midi_channel);
            let nm = info.name.clone();
            ConsolidatedTrackStream {
                primary: info,
                sources: vec![src],
                merged_names: vec![nm],
            }
        })
        .collect();

    let mut merge_count = 0usize;
    while buckets.len() > limit {
        // Find the smallest pair of non-drum tracks (preferring matching program/family), or smallest pair overall.
        let mut best_pair: Option<(i32, usize, usize)> = None;
        for i in 0..buckets.len() {
            for j in (i + 1)..buckets.len() {
                if buckets[i].primary.is_drum != buckets[j].primary.is_drum {
                    continue;
                }
                let same_prog = buckets[i].primary.program == buckets[j].primary.program;
                let same_fam = (buckets[i].primary.program / 8) == (buckets[j].primary.program / 8);
                let compat_bonus: i32 = if same_prog {
                    0
                } else if same_fam {
                    1_000_000
                } else {
                    4_000_000
                };
                let size_cost = (buckets[i].primary.note_count + buckets[j].primary.note_count)
                    .min(500_000) as i32;
                let score = compat_bonus + size_cost;
                if best_pair.is_none_or(|(bs, _, _)| score < bs) {
                    best_pair = Some((score, i, j));
                }
            }
        }
        let Some((_, keep_i, rem_j)) = best_pair else {
            break;
        };
        let removed = buckets.remove(rem_j);
        let dst = &mut buckets[keep_i];
        dst.sources.extend(removed.sources);
        dst.merged_names.extend(removed.merged_names);
        dst.primary.note_count += removed.primary.note_count;
        dst.primary.min_note = dst.primary.min_note.min(removed.primary.min_note);
        dst.primary.max_note = dst.primary.max_note.max(removed.primary.max_note);
        merge_count += 1;
    }

    (buckets, merge_count)
}

#[allow(clippy::too_many_arguments)]
pub fn build_overflow_track(
    smf: &Smf<'_>,
    ppq: u32,
    base_name: &str,
    prog: u8,
    ov_groups: Vec<OverflowNoteGroup>,
    plain_space_count: usize,
    next_uid: u64,
    settings: &MidiImportSettings,
) -> (Track, TrackImportOutput) {
    let min_n = ov_groups
        .iter()
        .flat_map(|g| g.items.iter().map(|it| it.note))
        .min()
        .unwrap_or(40)
        .clamp(0, 127) as u8;
    let max_n = ov_groups
        .iter()
        .flat_map(|g| g.items.iter().map(|it| it.note))
        .max()
        .unwrap_or(80)
        .clamp(0, 127) as u8;

    let mut ov_tr = Track::new(
        if settings.freeform_8strings {
            InstrumentKind::Guitar8
        } else {
            InstrumentKind::Guitar7
        },
        plain_space_count,
        next_uid,
    );
    ov_tr.clean_program = prog & 0x7F;
    ov_tr.muted_program = ov_tr.clean_program;
    ov_tr.ext_title = Some(format!("{base_name} (Voices 2)"));
    configure_free_form_track(&mut ov_tr, min_n, max_n, false, settings.freeform_8strings, false);

    let rich_ov: Vec<RichNoteGroup> = ov_groups
        .into_iter()
        .map(|g| RichNoteGroup {
            tick: g.tick,
            items: g
                .items
                .into_iter()
                .map(|it| GroupNoteItem {
                    note: it.note,
                    end_tick: it.end_tick,
                    closed: it.closed,
                    is_muted: false,
                    is_soft: it.is_soft,
                })
                .collect(),
            strum_stroke: None,
        })
        .collect();

    let mut ov_settings = settings.clone();
    ov_settings.split_and_consolidate = false;
    let mut ov_out = convert_groups_into_spaces(
        smf,
        &[],
        &format!("{base_name} (Voices 2)"),
        prog,
        ppq.max(1),
        &rich_ov,
        &ov_tr,
        plain_space_count,
        false,
        false,
        None,
        &ov_settings,
    );
    ov_tr.spaces = std::mem::take(&mut ov_out.spaces);
    (ov_tr, ov_out)
}

/// Converts a complete Standard MIDI File into a brand new Rabit `Song`
/// (up to `MAX_RABIT_TRACKS` = 16 tracks).
pub fn convert_smf_to_song(
    smf: &Smf<'_>,
    source_name: &str,
    settings: &MidiImportSettings,
) -> Result<SongImportOutput, String> {
    let ppq = smf_ppq(smf)?;
    let infos = inspect_smf_tracks(smf);
    if infos.is_empty() {
        return Err("This MIDI file contains no note events to import.".to_string());
    }

    let mut status = ConversionStatus::Success;
    let mut out_of_bounds_count = 0usize;
    let mut discarded_count = 0usize;
    let mut details = Vec::new();

    let all_refs: Vec<&SmfTrackInfo> = infos.iter().collect();
    let min_spaces = smf_required_plain_spaces_for_tracks(smf, ppq, &all_refs);

    let mut drum_merge_msg: Option<String> = None;
    let infos_merged = if settings.split_and_consolidate {
        let max_drum_poly = if settings.freeform_8strings { 8 } else { 7 };
        let drum_indices: Vec<usize> = infos
            .iter()
            .enumerate()
            .filter_map(|(i, inf)| if inf.is_drum { Some(i) } else { None })
            .collect();
        if drum_indices.len() >= 2 {
            let mut by_tick: BTreeMap<u32, HashSet<i32>> = BTreeMap::new();
            let mut drum_sources: Vec<(usize, u8)> = Vec::new();
            for &di in &drum_indices {
                drum_sources.push((infos[di].smf_track_idx, infos[di].midi_channel));
            }
            for s in extract_streams_note_spans_ex(smf, &drum_sources, false) {
                by_tick.entry(s.start_tick).or_default().insert(s.note);
            }
            let max_sim_drum = by_tick.values().map(|s| s.len()).max().unwrap_or(1);
            if max_sim_drum <= max_drum_poly {
                let first_di = drum_indices[0];
                let mut merged_primary = infos[first_di].clone();
                let mut merged_names = Vec::with_capacity(drum_indices.len());
                let mut total_notes = 0usize;
                let mut min_d = 127u8;
                let mut max_d = 0u8;
                for &di in &drum_indices {
                    let inf = &infos[di];
                    merged_names.push(inf.name.clone());
                    total_notes += inf.note_count;
                    min_d = min_d.min(inf.min_note);
                    max_d = max_d.max(inf.max_note);
                    if merged_primary.program == 0 && inf.program != 0 {
                        merged_primary.program = inf.program;
                    }
                }
                merged_primary.note_count = total_notes;
                merged_primary.min_note = min_d;
                merged_primary.max_note = max_d;
                merged_primary.name = if merged_primary.name.trim().is_empty() {
                    "Drums (Ch 10)".to_string()
                } else {
                    format!("Drums ({})", merged_primary.name)
                };

                let drum_bucket = ConsolidatedTrackStream {
                    primary: merged_primary,
                    sources: drum_sources,
                    merged_names,
                };
                let merged_cnt = drum_indices.len();
                drum_merge_msg = Some(format!(
                    "Combined {merged_cnt} Ch 10 drum track(s) into 1 Drum track (max {max_sim_drum} simultaneous hit(s))."
                ));

                let mut combined_infos: Vec<SmfTrackInfo> = Vec::with_capacity(infos.len() - merged_cnt + 1);
                let mut inserted = false;
                for (i, inf) in infos.into_iter().enumerate() {
                    if inf.is_drum {
                        if !inserted {
                            combined_infos.push(drum_bucket.primary.clone());
                            inserted = true;
                        }
                    } else {
                        let _ = i;
                        combined_infos.push(inf);
                    }
                }
                (combined_infos, Some(drum_bucket))
            } else {
                (infos, None)
            }
        } else {
            (infos, None)
        }
    } else {
        (infos, None)
    };
    let (mut infos, merged_drum_bucket) = infos_merged;
    if let Some(msg) = drum_merge_msg {
        details.push(msg);
    }

    let streams: Vec<ConsolidatedTrackStream> = if infos.len() > MAX_RABIT_TRACKS {
        if settings.split_and_consolidate {
            let orig_len = infos.len();
            let (mut buckets, merged_cnt) = consolidate_streams_to_limit(infos, MAX_RABIT_TRACKS);
            if let Some(db) = &merged_drum_bucket {
                for b in &mut buckets {
                    if b.primary.is_drum && b.sources.len() == 1 && b.sources[0] == db.sources[0] {
                        b.sources = db.sources.clone();
                        b.merged_names = db.merged_names.clone();
                    }
                }
            }
            details.push(format!(
                "MIDI had {orig_len} active tracks; consolidated {merged_cnt} compatible voice(s) to fit all streams into {MAX_RABIT_TRACKS} tracks."
            ));
            buckets
        } else {
            let skipped = infos.len() - MAX_RABIT_TRACKS;
            infos.truncate(MAX_RABIT_TRACKS);
            status.escalate(ConversionStatus::PartialDiscarded);
            discarded_count += skipped;
            details.push(format!(
                "MIDI contains more than {MAX_RABIT_TRACKS} active tracks; skipped the last {skipped} track(s)."
            ));
            infos
                .into_iter()
                .map(|info| {
                    let src = (info.smf_track_idx, info.midi_channel);
                    let nm = info.name.clone();
                    ConsolidatedTrackStream {
                        primary: info,
                        sources: vec![src],
                        merged_names: vec![nm],
                    }
                })
                .collect()
        }
    } else {
        infos
            .into_iter()
            .map(|info| {
                if info.is_drum {
                    if let Some(db) = &merged_drum_bucket {
                        return db.clone();
                    }
                }
                let src = (info.smf_track_idx, info.midi_channel);
                let nm = info.name.clone();
                ConsolidatedTrackStream {
                    primary: info,
                    sources: vec![src],
                    merged_names: vec![nm],
                }
            })
            .collect()
    };

    let (bar_lines, plain_space_count) = build_bar_lines_from_smf(smf, ppq, min_spaces);
    let initial_tempo = smf_initial_tempo(smf);

    let mut tracks = Vec::with_capacity(MAX_RABIT_TRACKS);
    let mut pending_overflow: Vec<(String, u8, Vec<OverflowNoteGroup>)> = Vec::new();

    for (idx, bucket) in streams.iter().enumerate() {
        let info = &bucket.primary;
        let is_consolidated = bucket.sources.len() > 1;
        let mut tr = Track::new(info.suggested_kind, plain_space_count, (idx as u64) + 1);
        tr.clean_program = info.program & 0x7F;
        tr.muted_program = tr.clean_program;
        if is_consolidated {
            tr.ext_title = Some(format!(
                "{} (+{})",
                info.name,
                bucket.sources.len() - 1
            ));
        }

        if settings.detect_non_ringing
            && !tr.is_drum
            && !is_consolidated
            && detect_non_ringing_track(smf, info, ppq)
        {
            tr.dont_let_ring = true;
        }

        let mut precomputed: Option<TrackImportOutput> = None;
        if tr.is_drum {
            tr.string_count = if settings.freeform_8strings { 8 } else { 7 };
            tr.highest_note = 99;
            tr.display_midi_notes = true;
        } else {
            let spans =
                extract_streams_note_spans_ex(smf, &bucket.sources, settings.sustain_pedal);
            let oct_shift = if settings.octave_shift
                && !is_consolidated
                && is_fretted_program(info.program)
                && !matches!(settings.tuning_mode, MidiImportTuningMode::AlwaysFreeForm)
            {
                suggest_octave_shift_for_fretted(&spans, &tr)
            } else {
                0
            };

            let wants_free_form = is_consolidated
                || should_use_free_form(info, &tr, settings.tuning_mode, oct_shift);
            let require_custom =
                settings.user_tuning_mode == MidiImportUserTuningMode::RequireBestFit;
            let prefer_custom =
                settings.user_tuning_mode == MidiImportUserTuningMode::PreferZeroDrop;
            let should_try_custom = !settings.user_tunings.is_empty()
                && !is_consolidated
                && ((require_custom
                    && (wants_free_form || !track_fits_pitch_bounds(info, &tr, oct_shift)))
                    || (prefer_custom && wants_free_form));

            let mut used_user_tuning = false;
            if should_try_custom {
                let (best, tested_count) = try_best_user_tuning_for_track(
                    smf,
                    info,
                    ppq,
                    &tr,
                    plain_space_count,
                    true,
                    idx == 0,
                    Some(initial_tempo),
                    settings,
                    require_custom,
                );
                if let Some((win_tr, win_out)) = best {
                    tr = win_tr;
                    precomputed = Some(win_out);
                    used_user_tuning = true;
                } else if tested_count > 0 && prefer_custom {
                    details.push(format!(
                        "{}: none of your {tested_count} saved custom tuning(s) could fit without dropping notes, so Free-Form tuning was used.",
                        info.name
                    ));
                }
            }
            if !used_user_tuning && wants_free_form {
                let low_poly = spans_have_low_polyphony(
                    &spans,
                    info.min_note,
                    info.max_note,
                    if settings.freeform_8strings { 8 } else { 7 },
                );
                configure_free_form_track(
                    &mut tr,
                    info.min_note,
                    info.max_note,
                    !is_consolidated && is_fretted_program(info.program),
                    settings.freeform_8strings,
                    low_poly,
                );
            }
        }

        let converted = precomputed.unwrap_or_else(|| {
            if is_consolidated {
                let spans =
                    extract_streams_note_spans_ex(smf, &bucket.sources, settings.sustain_pedal);
                let groups = build_rich_groups_from_spans(
                    spans,
                    ppq.max(1),
                    tr.is_drum,
                    false,
                    settings,
                    0,
                );
                convert_groups_into_spaces(
                    smf,
                    &bucket.sources,
                    &info.name,
                    info.program,
                    ppq.max(1),
                    &groups,
                    &tr,
                    plain_space_count,
                    true,
                    idx == 0,
                    Some(initial_tempo),
                    settings,
                )
            } else {
                convert_smf_track_into_spaces(
                    smf,
                    info,
                    ppq,
                    &tr,
                    plain_space_count,
                    true,
                    idx == 0,
                    Some(initial_tempo),
                    settings,
                )
            }
        });
        status.escalate(converted.status);
        out_of_bounds_count += converted.out_of_bounds_count;
        if converted.overflow_groups.is_empty() {
            discarded_count += converted.discarded_count;
        }
        details.extend(converted.details);
        tr.spaces = converted.spaces;
        tr.track_effects = converted.track_effects;
        if !converted.overflow_groups.is_empty() {
            pending_overflow.push((info.name.clone(), info.program, converted.overflow_groups));
        }
        tracks.push(tr);
    }

    // Spill any >7/8-voice overflow chords onto spare track slots when available
    for (base_name, prog, ov_groups) in pending_overflow {
        if tracks.len() >= MAX_RABIT_TRACKS {
            let unplaced: usize = ov_groups.iter().map(|g| g.items.len()).sum();
            if unplaced > 0 {
                status.escalate(ConversionStatus::PartialDiscarded);
                discarded_count += unplaced;
                details.push(format!(
                    "{base_name}: {unplaced} dense polyphonic note(s) exceeded available strings and no spare track slot remained (16 track limit)."
                ));
            }
            continue;
        }

        let next_uid = (tracks.len() as u64) + 1;
        let (ov_tr, ov_out) = build_overflow_track(
            smf,
            ppq,
            &base_name,
            prog,
            ov_groups,
            plain_space_count,
            next_uid,
            settings,
        );
        status.escalate(ov_out.status);
        out_of_bounds_count += ov_out.out_of_bounds_count;
        discarded_count += ov_out.discarded_count;
        details.push(format!(
            "{base_name}: dense >{}-voice polyphony spilled cleanly onto a second track \"{}\".",
            if settings.freeform_8strings { 8 } else { 7 },
            ov_tr.ext_title.as_deref().unwrap_or(&base_name),
        ));
        details.extend(ov_out.details);
        tracks.push(ov_tr);
    }

    let song = Song {
        version_number: 0x72,
        initial_tempo,
        metadata: Metadata {
            title: source_name.to_string(),
            artist: String::new(),
            album: String::new(),
            transcribed_by: "Downstroke MIDI Import".to_string(),
            comment: String::new(),
            ext_meta: Default::default(),
        },
        bar_lines,
        plain_space_count,
        tracks,
        sections: Vec::new(),
        ext_integrity_status: crate::rbt_ext::IntegrityStatus::None,
        ext_warnings: Vec::new(),
        ext_schema_version: crate::rbt_ext::SCHEMA_VERSION,
        ext_unknown_top: serde_json::Map::new(),
    };

    Ok(SongImportOutput {
        song,
        status,
        out_of_bounds_count,
        discarded_count,
        details,
    })
}

/// Retargets a copied slice of `TrackSpace`s from a source track tuning/string-count
/// onto a destination `Track`, preserving sounding MIDI pitches, string effects,
/// muted/stopped string markers, and top/bottom text.
pub fn retarget_clipboard_spaces(
    src_spaces: &[TrackSpace],
    src_string_count: u8,
    src_tuning: &[i8; 8],
    src_transpose: i8,
    src_is_drum: bool,
    dst_track: &Track,
) -> ClipboardRetargetOutput {
    let dst_str_count = (dst_track.string_count as usize).clamp(1, MAX_TBT_STRINGS);
    let src_str_lim = (src_string_count as usize).clamp(1, MAX_TBT_STRINGS);
    let strict_max = i32::from(dst_track.highest_note).clamp(1, 99);
    let dst_tuning = tuning_strings_for_track(dst_track);

    let mut per_col_notes: Vec<Vec<(usize, i32, u8)>> = Vec::with_capacity(src_spaces.len());
    let mut per_col_specials: Vec<Vec<(usize, u8, u8)>> = Vec::with_capacity(src_spaces.len());

    for sp in src_spaces {
        let mut fretted = Vec::new();
        let mut specials = Vec::new();
        for ls in 0..src_str_lim {
            let n = sp.notes[ls];
            let eff = sp.effects[ls];
            if n >= 0x80 {
                let open_s = i32::from(OPEN_STRING_TO_MIDI_NOTE.get(ls).copied().unwrap_or(0))
                    + i32::from(src_tuning[ls])
                    + i32::from(src_transpose);
                let pitch = open_s + i32::from(n - 0x80);
                fretted.push((ls, pitch, eff));
            } else if n == MUTED_STRING || n == STOPPED_STRING {
                specials.push((ls, n, eff));
            }
        }
        per_col_notes.push(fretted);
        per_col_specials.push(specials);
    }

    let mut status = ConversionStatus::Success;
    let mut out_of_bounds_count = 0usize;
    let mut discarded_count = 0usize;
    let mut out_spaces = Vec::with_capacity(src_spaces.len());

    if dst_track.is_drum {
        for (col_idx, src_sp) in src_spaces.iter().enumerate() {
            let mut dst_sp = TrackSpace::default();
            dst_sp.top_text = src_sp.top_text;
            dst_sp.bottom_text = src_sp.bottom_text;

            let items = &per_col_notes[col_idx];
            if items.len() > dst_str_count {
                status.escalate(ConversionStatus::PartialDiscarded);
                discarded_count += items.len() - dst_str_count;
            }
            for &(_, pitch, eff) in items.iter().take(dst_str_count) {
                let mut placed = false;
                for s in 0..dst_str_count {
                    if dst_sp.notes[s] == 0 {
                        let fret = pitch - dst_tuning[s].open_note;
                        if (0..=99).contains(&fret) {
                            if fret > strict_max {
                                status.escalate(ConversionStatus::OutOfFretBounds);
                                out_of_bounds_count += 1;
                            }
                            dst_sp.notes[s] = 0x80 | (fret as u8);
                            dst_sp.effects[s] = eff;
                            placed = true;
                            break;
                        }
                    }
                }
                if !placed {
                    status.escalate(ConversionStatus::PartialDiscarded);
                    discarded_count += 1;
                }
            }
            out_spaces.push(dst_sp);
        }
    } else {
        // Compute DP sequence across all non-empty pitch columns
        let pitch_vecs: Vec<Vec<i32>> = per_col_notes
            .iter()
            .map(|col| {
                let mut v: Vec<i32> = col.iter().map(|&(_, p, _)| p).collect();
                v.sort_unstable();
                v.dedup();
                v
            })
            .collect();
        let non_empty_indices: Vec<usize> = pitch_vecs
            .iter()
            .enumerate()
            .filter_map(|(i, v)| if v.is_empty() { None } else { Some(i) })
            .collect();
        let non_empty_slices: Vec<&[i32]> = non_empty_indices
            .iter()
            .map(|&i| pitch_vecs[i].as_slice())
            .collect();
        let placements =
            arrange_playable_sequence_flexible(&non_empty_slices, &dst_tuning, strict_max, 99, 0);
        let mut col_placement: HashMap<usize, &ShapeCandidate> = HashMap::new();
        for (pi, &col_i) in non_empty_indices.iter().enumerate() {
            col_placement.insert(col_i, &placements[pi]);
        }

        for (col_idx, src_sp) in src_spaces.iter().enumerate() {
            let mut dst_sp = TrackSpace::default();
            dst_sp.top_text = src_sp.top_text;
            dst_sp.bottom_text = src_sp.bottom_text;

            let src_items = &per_col_notes[col_idx];
            let distinct_count = pitch_vecs[col_idx].len();
            if let Some(cand) = col_placement.get(&col_idx) {
                let dropped = distinct_count.saturating_sub(cand.assigned);
                if dropped > 0 {
                    status.escalate(ConversionStatus::PartialDiscarded);
                    discarded_count += dropped;
                }
                let mut used_src = vec![false; src_items.len()];
                for (&dst_ls, &fret) in &cand.chosen {
                    if dst_ls < dst_str_count && (0..=99).contains(&fret) {
                        if fret > strict_max {
                            status.escalate(ConversionStatus::OutOfFretBounds);
                            out_of_bounds_count += 1;
                        }
                        dst_sp.notes[dst_ls] = 0x80 | (fret as u8);
                        let sounding = dst_tuning[dst_ls].open_note + fret;
                        if let Some(si) = src_items
                            .iter()
                            .enumerate()
                            .find(|(idx, &(_, p, _))| !used_src[*idx] && p == sounding)
                            .map(|(idx, _)| idx)
                        {
                            used_src[si] = true;
                            dst_sp.effects[dst_ls] = src_items[si].2;
                        }
                    }
                }
            }

            // Preserve muted/stopped string hits onto closest free destination string
            for &(src_ls, code, eff) in &per_col_specials[col_idx] {
                let mapped_ls = if src_str_lim <= 1 || dst_str_count <= 1 {
                    0
                } else {
                    ((src_ls * (dst_str_count - 1)) / (src_str_lim - 1)).min(dst_str_count - 1)
                };
                if dst_sp.notes[mapped_ls] == 0 {
                    dst_sp.notes[mapped_ls] = code;
                    dst_sp.effects[mapped_ls] = eff;
                } else if let Some(free) = (0..dst_str_count).find(|&s| dst_sp.notes[s] == 0) {
                    dst_sp.notes[free] = code;
                    dst_sp.effects[free] = eff;
                }
            }

            out_spaces.push(dst_sp);
        }
    }

    let _ = src_is_drum;
    let mut details = Vec::new();
    if out_of_bounds_count > 0 {
        details.push(format!(
            "{} pasted note(s) exceeded track highest fret ({}), so fret boundaries were ignored.",
            out_of_bounds_count, strict_max
        ));
    }
    if discarded_count > 0 {
        details.push(format!(
            "{} pasted note(s) could not fit on the target track's strings/tuning and were discarded.",
            discarded_count
        ));
    }

    ClipboardRetargetOutput {
        status,
        spaces: out_spaces,
        out_of_bounds_count,
        discarded_count,
        details,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeSourceAction {
    RemoveIfSuccessful,
    Keep,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeDestMode {
    Auto,
    NewCustom,
    Existing(usize),
}

#[derive(Clone, Debug)]
pub struct MergeTracksResult {
    pub merged_track: Track,
    pub notes_mapped: usize,
    pub dropped_count: usize,
    pub out_of_bounds_count: usize,
    pub fx_merged_count: usize,
    pub atr_regions_preserved: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Rat {
    num: i64,
    den: i64,
}

impl Rat {
    fn gcd(mut a: i64, mut b: i64) -> i64 {
        a = a.abs();
        b = b.abs();
        while b != 0 {
            let t = a % b;
            a = b;
            b = t;
        }
        a.max(1)
    }

    fn new(num: i64, den: i64) -> Self {
        let d = den.max(1);
        let g = Self::gcd(num, d);
        Self { num: num / g, den: d / g }
    }

    fn int(v: i64) -> Self {
        Self { num: v, den: 1 }
    }

    fn add(self, other: Self) -> Self {
        Self::new(self.num * other.den + other.num * self.den, self.den * other.den)
    }

    fn from_atr(atr: Option<AtrRatio>) -> Self {
        match atr {
            Some(a) if !a.is_normal() => Self::new(i64::from(a.den.max(1)), i64::from(a.num.max(1))),
            _ => Self::int(1),
        }
    }

    fn floor_usize(self) -> usize {
        if self.num <= 0 {
            0
        } else {
            (self.num / self.den) as usize
        }
    }
}

/// Merges `source_indices` (plus the destination track when `dest_mode` is `Existing`)
/// onto a single `Track`, detecting conflicting Alternate-Time Regions (ATRs) before modifying state.
pub fn merge_song_tracks(
    song: &Song,
    source_indices: &[usize],
    dest_mode: &MergeDestMode,
    custom_dest: Option<&Track>,
    merge_fx: bool,
    settings: &MidiImportSettings,
) -> Result<MergeTracksResult, String> {
    let mut participating: Vec<usize> = source_indices.to_vec();
    if let MergeDestMode::Existing(di) = *dest_mode {
        if di >= song.tracks.len() {
            return Err("Selected destination track no longer exists.".to_string());
        }
        if !participating.contains(&di) {
            participating.push(di);
        }
    }
    participating.sort_unstable();
    participating.dedup();

    if participating.is_empty() {
        return Err("Select at least one source track to merge.".to_string());
    }
    for &ti in &participating {
        if ti >= song.tracks.len() {
            return Err(format!("Track {} does not exist.", ti + 1));
        }
    }

    let first_is_drum = song.tracks[participating[0]].is_drum;
    if participating.iter().any(|&ti| song.tracks[ti].is_drum != first_is_drum) {
        return Err(
            "Cannot merge drum tracks (Channel 10 percussion) together with pitched instrument tracks."
                .to_string(),
        );
    }
    if let (MergeDestMode::NewCustom, Some(cd)) = (dest_mode, custom_dest) {
        if cd.is_drum != first_is_drum {
            return Err(
                "Destination track type (Drum vs. Pitched) must match the selected source tracks."
                    .to_string(),
            );
        }
    }

    // 1. Extract per-track rational positions and non-normal ATR spans
    #[derive(Clone, Debug)]
    struct AtrSpan {
        track_idx: usize,
        start: Rat,
        end: Rat,
        ratio: AtrRatio,
        slot_count: usize,
    }

    let mut track_pos: HashMap<usize, Vec<(Rat, usize)>> = HashMap::new();
    let mut all_atr_spans: Vec<AtrSpan> = Vec::new();
    let mut max_plain = song.plain_space_count.max(1);

    for &ti in &participating {
        let tr = &song.tracks[ti];
        let mut t = Rat::int(0);
        let mut positions = Vec::with_capacity(tr.spaces.len());
        let mut i = 0usize;
        while i < tr.spaces.len() {
            let atr = tr.spaces[i].atr.filter(|a| !a.is_normal());
            if let Some(ratio) = atr {
                let run_start = t;
                let mut count = 0usize;
                let step = Rat::from_atr(Some(ratio));
                while i < tr.spaces.len()
                    && tr.spaces[i].atr.filter(|a| !a.is_normal()) == Some(ratio)
                {
                    positions.push((t, i));
                    t = t.add(step);
                    count += 1;
                    i += 1;
                }
                all_atr_spans.push(AtrSpan {
                    track_idx: ti,
                    start: run_start,
                    end: t,
                    ratio,
                    slot_count: count,
                });
            } else {
                positions.push((t, i));
                t = t.add(Rat::int(1));
                i += 1;
            }
        }
        let end_plain = (t.num + t.den - 1) / t.den;
        max_plain = max_plain.max(end_plain.max(1) as usize);
        track_pos.insert(ti, positions);
    }

    // 2. Detect conflicting overlapping non-normal ATR spans
    let mut unique_atr_spans: Vec<AtrSpan> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();

    all_atr_spans.sort_by_key(|s| (s.start, s.end, s.track_idx));
    for span in &all_atr_spans {
        let mut matched_existing = false;
        let mut conflicted = false;
        for u in &unique_atr_spans {
            let overlaps = span.start < u.end && u.start < span.end;
            if overlaps {
                if span.start == u.start
                    && span.end == u.end
                    && span.ratio == u.ratio
                    && span.slot_count == u.slot_count
                {
                    matched_existing = true;
                    break;
                } else {
                    let bar = song.bar_number_for_plain(span.start.floor_usize().max(u.start.floor_usize()));
                    let msg = format!(
                        "Bar {bar}: Track {} ({}:{}) conflicts with Track {} ({}:{})",
                        u.track_idx + 1,
                        u.ratio.num,
                        u.ratio.den,
                        span.track_idx + 1,
                        span.ratio.num,
                        span.ratio.den
                    );
                    if !conflicts.contains(&msg) {
                        conflicts.push(msg);
                    }
                    conflicted = true;
                    break;
                }
            }
        }
        if !matched_existing && !conflicted {
            unique_atr_spans.push(span.clone());
        }
    }

    if !conflicts.is_empty() {
        conflicts.truncate(8);
        return Err(format!(
            "Alternate-Time Region (ATR) conflicts were found between the tracks being merged. Please resolve these conflicts first and try again:\n\n{}",
            conflicts.join("\n")
        ));
    }

    unique_atr_spans.sort_by_key(|s| s.start);

    // 3. Build unified timeline slots preserving compatible non-normal ATR regions
    let mut timeline_slots: Vec<(Rat, Option<AtrRatio>)> = Vec::with_capacity(max_plain + 32);
    let mut slot_by_rat: HashMap<Rat, usize> = HashMap::new();
    let mut cursor = Rat::int(0);
    let end_limit = Rat::int(max_plain as i64);
    let mut span_idx = 0usize;

    while cursor < end_limit {
        while span_idx < unique_atr_spans.len() && unique_atr_spans[span_idx].end <= cursor {
            span_idx += 1;
        }
        if span_idx < unique_atr_spans.len() && unique_atr_spans[span_idx].start == cursor {
            let sp = &unique_atr_spans[span_idx];
            let step = Rat::from_atr(Some(sp.ratio));
            let mut t = sp.start;
            for _ in 0..sp.slot_count {
                let idx = timeline_slots.len();
                slot_by_rat.insert(t, idx);
                timeline_slots.push((t, Some(sp.ratio)));
                t = t.add(step);
            }
            cursor = t;
            span_idx += 1;
        } else {
            let idx = timeline_slots.len();
            slot_by_rat.insert(cursor, idx);
            timeline_slots.push((cursor, None));
            cursor = cursor.add(Rat::int(1));
        }
    }

    let slot_count = timeline_slots.len();
    let mut col_notes: Vec<Vec<(i32, u8)>> = vec![Vec::new(); slot_count];
    let mut col_specials: Vec<Vec<(usize, u8, u8)>> = vec![Vec::new(); slot_count];
    let mut col_top_text: Vec<Option<u8>> = vec![None; slot_count];
    let mut col_bot_text: Vec<Option<u8>> = vec![None; slot_count];
    let mut merged_fx: BTreeMap<usize, Vec<TrackEffectChange>> = BTreeMap::new();
    let mut merged_ext_cc7: BTreeMap<usize, u8> = BTreeMap::new();
    let mut merged_ext_cc11: BTreeMap<usize, u8> = BTreeMap::new();
    let mut merged_ext_delay = BTreeMap::new();
    let mut merged_ext_titles: BTreeMap<usize, String> = BTreeMap::new();
    let mut merged_ext_colors: BTreeMap<usize, String> = BTreeMap::new();
    let mut off_grid_conflicts: Vec<String> = Vec::new();
    let mut fx_merged_count = 0usize;

    let mut min_pitch: Option<i32> = None;
    let mut max_pitch: Option<i32> = None;

    for &ti in &participating {
        let tr = &song.tracks[ti];
        let str_lim = (tr.string_count as usize).clamp(1, MAX_TBT_STRINGS);
        let positions = &track_pos[&ti];
        let include_fx_for_track = merge_fx
            || matches!(dest_mode, MergeDestMode::Existing(di) if *di == ti);

        for &(rat_t, src_sp_idx) in positions {
            let sp = &tr.spaces[src_sp_idx];
            let has_notes_or_text = sp.notes[..str_lim].iter().any(|&n| n != 0)
                || sp.top_text.is_some()
                || sp.bottom_text.is_some();
            let has_fx = include_fx_for_track
                && tr.track_effects.get(&src_sp_idx).is_some_and(|v| !v.is_empty());

            let Some(&dst_slot) = slot_by_rat.get(&rat_t) else {
                if has_notes_or_text || has_fx {
                    let bar = song.bar_number_for_plain(rat_t.floor_usize());
                    let msg = format!(
                        "Bar {bar}: Track {} has notes or effects falling between Alternate-Time Region slots",
                        ti + 1
                    );
                    if !off_grid_conflicts.contains(&msg) {
                        off_grid_conflicts.push(msg);
                    }
                }
                continue;
            };

            if col_top_text[dst_slot].is_none() && sp.top_text.is_some() {
                col_top_text[dst_slot] = sp.top_text;
            }
            if col_bot_text[dst_slot].is_none() && sp.bottom_text.is_some() {
                col_bot_text[dst_slot] = sp.bottom_text;
            }

            for ls in 0..str_lim {
                let n = sp.notes[ls];
                let eff = sp.effects[ls];
                if n >= 0x80 {
                    let pitch = if tr.is_drum {
                        i32::from(n - 0x80)
                    } else {
                        i32::from(OPEN_STRING_TO_MIDI_NOTE.get(ls).copied().unwrap_or(0))
                            + i32::from(tr.tuning[ls])
                            + i32::from(tr.transpose_half_steps)
                            + i32::from(n - 0x80)
                    };
                    if let Some(existing) = col_notes[dst_slot].iter_mut().find(|(p, _)| *p == pitch) {
                        if existing.1 == 0 && eff != 0 {
                            existing.1 = eff;
                        }
                    } else {
                        col_notes[dst_slot].push((pitch, eff));
                        min_pitch = Some(min_pitch.map_or(pitch, |m| m.min(pitch)));
                        max_pitch = Some(max_pitch.map_or(pitch, |m| m.max(pitch)));
                    }
                } else if n == MUTED_STRING || n == STOPPED_STRING {
                    col_specials[dst_slot].push((ls, n, eff));
                }
            }

            if include_fx_for_track {
                if let Some(fxs) = tr.track_effects.get(&src_sp_idx) {
                    let entry = merged_fx.entry(dst_slot).or_default();
                    for &fx in fxs {
                        if fx.id == track_fx::STROKE_UP {
                            entry.retain(|e| e.id != track_fx::STROKE_DOWN);
                        } else if fx.id == track_fx::STROKE_DOWN {
                            entry.retain(|e| e.id != track_fx::STROKE_UP);
                        }
                        if let Some(pos) = entry.iter().position(|e| e.id == fx.id) {
                            entry[pos] = fx;
                        } else {
                            entry.push(fx);
                            fx_merged_count += 1;
                        }
                    }
                }
            }
        }

        if include_fx_for_track {
            for (&k, &v) in &tr.ext_cc7 {
                merged_ext_cc7.insert(k, v);
            }
            for (&k, &v) in &tr.ext_cc11 {
                merged_ext_cc11.insert(k, v);
            }
            for (&k, &v) in &tr.ext_delay {
                merged_ext_delay.insert(k, v);
            }
            for (&k, v) in &tr.ext_titles {
                merged_ext_titles.insert(k, v.clone());
            }
            for (&k, v) in &tr.ext_colors {
                merged_ext_colors.insert(k, v.clone());
            }
        }
    }

    if !off_grid_conflicts.is_empty() {
        off_grid_conflicts.truncate(8);
        return Err(format!(
            "Some events fall strictly between Alternate-Time Region slots on another merged track. Please align or resolve these ATR conflicts first:\n\n{}",
            off_grid_conflicts.join("\n")
        ));
    }

    // 4. Construct destination track
    let first_src = &song.tracks[participating[0]];
    let mut dst_track = match dest_mode {
        MergeDestMode::Existing(di) => {
            let mut t = song.tracks[*di].clone();
            t.track_effects = merged_fx;
            t.ext_cc7 = merged_ext_cc7;
            t.ext_cc11 = merged_ext_cc11;
            t.ext_delay = merged_ext_delay;
            t.ext_titles = merged_ext_titles;
            t.ext_colors = merged_ext_colors;
            t
        }
        MergeDestMode::NewCustom => {
            let mut t = custom_dest
                .cloned()
                .ok_or_else(|| "Custom destination track settings are missing.".to_string())?;
            t.track_effects = merged_fx;
            t.ext_cc7 = merged_ext_cc7;
            t.ext_cc11 = merged_ext_cc11;
            t.ext_delay = merged_ext_delay;
            t.ext_titles = merged_ext_titles;
            t.ext_colors = merged_ext_colors;
            t
        }
        MergeDestMode::Auto => {
            let mut t = if first_is_drum {
                let mut dr = Track::new(InstrumentKind::Drums6, slot_count, 0);
                dr.string_count = if settings.freeform_8strings { 8 } else { 7 };
                dr.highest_note = 99;
                dr.display_midi_notes = true;
                dr.midi_channel_cfg = 9;
                dr.clean_program = first_src.clean_program;
                dr.muted_program = first_src.muted_program;
                dr.volume = first_src.volume;
                dr.pan = first_src.pan;
                dr.reverb = first_src.reverb;
                dr.chorus = first_src.chorus;
                dr
            } else {
                let mut pt = Track::new(first_src.instrument_kind, slot_count, 0);
                pt.clean_program = first_src.clean_program;
                pt.muted_program = first_src.muted_program;
                pt.dont_let_ring = first_src.dont_let_ring;
                pt.volume = first_src.volume;
                pt.pan = first_src.pan;
                pt.reverb = first_src.reverb;
                pt.chorus = first_src.chorus;
                pt.modulation = first_src.modulation;
                pt.midi_bank = first_src.midi_bank;
                pt.midi_channel_cfg = first_src.midi_channel_cfg;
                let mn = min_pitch.unwrap_or(40).clamp(0, 127) as u8;
                let mx = max_pitch.unwrap_or(76).clamp(i32::from(mn), 127) as u8;
                let is_plucked = is_fretted_program(pt.clean_program);
                configure_free_form_track(
                    &mut pt,
                    mn,
                    mx,
                    is_plucked,
                    settings.freeform_8strings,
                    false,
                );
                pt
            };
            t.track_effects = merged_fx;
            t.ext_cc7 = merged_ext_cc7;
            t.ext_cc11 = merged_ext_cc11;
            t.ext_delay = merged_ext_delay;
            t.ext_titles = merged_ext_titles;
            t.ext_colors = merged_ext_colors;
            t
        }
    };

    let dst_str_count = (dst_track.string_count as usize).clamp(1, MAX_TBT_STRINGS);
    let strict_max = i32::from(dst_track.highest_note).clamp(1, 99);
    let dst_tuning = tuning_strings_for_track(&dst_track);

    let mut out_spaces = Vec::with_capacity(slot_count);
    let mut notes_mapped = 0usize;
    let mut dropped_count = 0usize;
    let mut out_of_bounds_count = 0usize;
    let mut has_any_top = col_top_text.iter().any(|c| c.is_some());
    let mut has_any_bot = col_bot_text.iter().any(|c| c.is_some());

    if dst_track.is_drum {
        for (slot_idx, &(_, atr)) in timeline_slots.iter().enumerate() {
            let mut sp = TrackSpace::default();
            sp.atr = atr;
            sp.top_text = col_top_text[slot_idx];
            sp.bottom_text = col_bot_text[slot_idx];

            let mut items = col_notes[slot_idx].clone();
            items.sort_by_key(|&(p, _)| p);
            if items.len() > dst_str_count {
                dropped_count += items.len() - dst_str_count;
            }
            for &(pitch, eff) in items.iter().take(dst_str_count) {
                let mut placed = false;
                for s in 0..dst_str_count {
                    if sp.notes[s] == 0 {
                        let fret = pitch - dst_tuning[s].open_note;
                        if (0..=99).contains(&fret) {
                            if fret > strict_max {
                                out_of_bounds_count += 1;
                            }
                            sp.notes[s] = 0x80 | (fret as u8);
                            sp.effects[s] = eff;
                            notes_mapped += 1;
                            placed = true;
                            break;
                        }
                    }
                }
                if !placed {
                    dropped_count += 1;
                }
            }
            out_spaces.push(sp);
        }
    } else {
        let pitch_vecs: Vec<Vec<i32>> = col_notes
            .iter()
            .map(|col| {
                let mut v: Vec<i32> = col.iter().map(|&(p, _)| p).collect();
                v.sort_unstable();
                v.dedup();
                v
            })
            .collect();
        let non_empty_indices: Vec<usize> = pitch_vecs
            .iter()
            .enumerate()
            .filter_map(|(i, v)| if v.is_empty() { None } else { Some(i) })
            .collect();
        let non_empty_slices: Vec<&[i32]> = non_empty_indices
            .iter()
            .map(|&i| pitch_vecs[i].as_slice())
            .collect();
        let placements =
            arrange_playable_sequence_flexible(&non_empty_slices, &dst_tuning, strict_max, 99, 0);
        let mut col_placement: HashMap<usize, &ShapeCandidate> = HashMap::new();
        for (pi, &col_i) in non_empty_indices.iter().enumerate() {
            col_placement.insert(col_i, &placements[pi]);
        }

        for (slot_idx, &(_, atr)) in timeline_slots.iter().enumerate() {
            let mut sp = TrackSpace::default();
            sp.atr = atr;
            sp.top_text = col_top_text[slot_idx];
            sp.bottom_text = col_bot_text[slot_idx];

            let src_items = &col_notes[slot_idx];
            let distinct_count = pitch_vecs[slot_idx].len();
            if let Some(cand) = col_placement.get(&slot_idx) {
                let dropped = distinct_count.saturating_sub(cand.assigned);
                dropped_count += dropped;
                let mut used_src = vec![false; src_items.len()];
                for (&dst_ls, &fret) in &cand.chosen {
                    if dst_ls < dst_str_count && (0..=99).contains(&fret) {
                        if fret > strict_max {
                            out_of_bounds_count += 1;
                        }
                        sp.notes[dst_ls] = 0x80 | (fret as u8);
                        notes_mapped += 1;
                        let sounding = dst_tuning[dst_ls].open_note + fret;
                        if let Some(si) = src_items
                            .iter()
                            .enumerate()
                            .find(|(idx, &(p, _))| !used_src[*idx] && p == sounding)
                            .map(|(idx, _)| idx)
                        {
                            used_src[si] = true;
                            sp.effects[dst_ls] = src_items[si].1;
                        }
                    }
                }
            }

            for &(_, code, eff) in &col_specials[slot_idx] {
                if let Some(free) = (0..dst_str_count).find(|&s| sp.notes[s] == 0) {
                    sp.notes[free] = code;
                    sp.effects[free] = eff;
                }
            }

            out_spaces.push(sp);
        }
    }

    has_any_top |= dst_track.show_top_line_text;
    has_any_bot |= dst_track.show_bottom_line_text;
    dst_track.show_top_line_text = has_any_top;
    dst_track.show_bottom_line_text = has_any_bot;
    dst_track.spaces = out_spaces;

    Ok(MergeTracksResult {
        merged_track: dst_track,
        notes_mapped,
        dropped_count,
        out_of_bounds_count,
        fx_merged_count,
        atr_regions_preserved: unique_atr_spans.len(),
    })
}

/// Public helper for the Skills engine: configures a track with automatic 7/8-string free-form
/// tuning spanning `[min_note, max_note]`.
pub fn configure_auto_freeform_for_pitches(
    track: &mut Track,
    min_note: u8,
    max_note: u8,
    use_8_strings: bool,
) {
    let is_plucked = is_fretted_program(track.clean_program);
    configure_free_form_track(track, min_note, max_note, is_plucked, use_8_strings, false);
}

/// Public helper for the Skills engine: maps per-space `(midi_pitch, string_effect)` lists
/// onto `track`'s strings/tuning/highest_note using Rabit's DP fretboard solver.
/// Returns `(notes_per_space, effects_per_space, dropped_count, out_of_bounds_count)`.
pub fn remap_pitch_columns_to_track(
    track: &Track,
    cols: &[Vec<(i32, u8)>],
    prefer_low_frets: bool,
    allow_overflow: bool,
) -> (Vec<[u8; 8]>, Vec<[u8; 8]>, usize, usize) {
    let str_count = (track.string_count as usize).clamp(1, MAX_TBT_STRINGS);
    let strict_max = i32::from(track.highest_note).clamp(1, 99);
    let hard_max = if allow_overflow { 99 } else { strict_max };
    let dst_tuning = tuning_strings_for_track(track);

    let mut out_notes = vec![[0u8; 8]; cols.len()];
    let mut out_effects = vec![[0u8; 8]; cols.len()];
    let mut dropped_count = 0usize;
    let mut out_of_bounds_count = 0usize;

    if track.is_drum {
        for (idx, col) in cols.iter().enumerate() {
            let mut items = col.clone();
            items.sort_by_key(|&(p, _)| p);
            if items.len() > str_count {
                dropped_count += items.len() - str_count;
            }
            for &(pitch, eff) in items.iter().take(str_count) {
                let mut placed = false;
                for s in 0..str_count {
                    if out_notes[idx][s] == 0 {
                        let fret = pitch - dst_tuning[s].open_note;
                        if (0..=hard_max).contains(&fret) {
                            if fret > strict_max {
                                out_of_bounds_count += 1;
                            }
                            out_notes[idx][s] = 0x80 | (fret as u8);
                            out_effects[idx][s] = eff;
                            placed = true;
                            break;
                        }
                    }
                }
                if !placed {
                    dropped_count += 1;
                }
            }
        }
        return (out_notes, out_effects, dropped_count, out_of_bounds_count);
    }

    let pitch_vecs: Vec<Vec<i32>> = cols
        .iter()
        .map(|col| {
            let mut v: Vec<i32> = col.iter().map(|&(p, _)| p).collect();
            v.sort_unstable();
            v.dedup();
            v
        })
        .collect();
    let non_empty_indices: Vec<usize> = pitch_vecs
        .iter()
        .enumerate()
        .filter_map(|(i, v)| if v.is_empty() { None } else { Some(i) })
        .collect();
    let non_empty_slices: Vec<&[i32]> = non_empty_indices
        .iter()
        .map(|&i| pitch_vecs[i].as_slice())
        .collect();

    let target_fret = if prefer_low_frets { 0 } else { 5 };
    let placements = arrange_playable_sequence_flexible(
        &non_empty_slices,
        &dst_tuning,
        strict_max,
        hard_max,
        target_fret,
    );
    let mut col_placement: HashMap<usize, &ShapeCandidate> = HashMap::new();
    for (pi, &col_i) in non_empty_indices.iter().enumerate() {
        col_placement.insert(col_i, &placements[pi]);
    }

    for (idx, col) in cols.iter().enumerate() {
        let distinct_count = pitch_vecs[idx].len();
        if let Some(cand) = col_placement.get(&idx) {
            dropped_count += distinct_count.saturating_sub(cand.assigned);
            let mut used_src = vec![false; col.len()];
            for (&dst_ls, &fret) in &cand.chosen {
                if dst_ls < str_count && (0..=hard_max).contains(&fret) {
                    if fret > strict_max {
                        out_of_bounds_count += 1;
                    }
                    out_notes[idx][dst_ls] = 0x80 | (fret as u8);
                    let sounding = dst_tuning[dst_ls].open_note + fret;
                    if let Some(si) = col
                        .iter()
                        .enumerate()
                        .find(|(i, &(p, _))| !used_src[*i] && p == sounding)
                        .map(|(i, _)| i)
                    {
                        used_src[si] = true;
                        out_effects[idx][dst_ls] = col[si].1;
                    }
                }
            }
        }
    }

    (out_notes, out_effects, dropped_count, out_of_bounds_count)
}